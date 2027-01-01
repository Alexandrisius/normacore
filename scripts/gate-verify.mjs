#!/usr/bin/env node
/**
 * Быстрый scoped-гейт NormaCore (`pnpm gate:verify`) со штампом на точный HEAD.
 * Автоматически определяет затронутые крейты по `git diff`, проверяет компиляцию всего
 * workspace (`cargo check --workspace --all-targets`) и гоняет clippy/test по затронутым крейтам
 * (полный `--workspace` — при правке корня `Cargo.toml`/`clippy.toml`/`normacore-core` или `--full`).
 * Субагент `nc-code-reviewer` сверяет штамп за <1 сек через `--check`.
 */
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';

const STAMP_FILE = 'normacore-gate-stamp.json';
const STAMP_VERSION = 3;

/** Выполняет read-only git-команду. */
function git(args) {
  return execFileSync('git', ['-c', 'core.quotepath=false', ...args], { encoding: 'utf8' }).trim();
}

/** Возвращает путь штампа в `.git/` (изолирован для каждого worktree). */
function getStampPath() {
  return path.resolve(git(['rev-parse', '--git-dir']), STAMP_FILE);
}

/** Выбирает базу сравнения (`origin/main` если существует, иначе локальный `main`). */
function resolveBaseRef() {
  for (const candidate of ['origin/main', 'main']) {
    const res = spawnSync('git', ['rev-parse', '--verify', '--quiet', candidate], { stdio: 'ignore' });
    if (res.status === 0) return candidate;
  }
  return 'main';
}

/** Возвращает список изменённых файлов относительно базы (включая рабочее дерево). */
function getChangedFiles() {
  if (!fs.existsSync('.git')) return null;
  try {
    const base = resolveBaseRef();
    const raw = execFileSync(
      'git',
      ['-c', 'core.quotepath=false', 'diff', '-z', '--name-only', base],
      { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 },
    );
    return raw.split('\0').filter(Boolean);
  } catch {
    return null;
  }
}

/** Прямые обратные зависимости крейтов по DAG (`docs/architecture/modules.md`) для scoped-тестов. */
const REVERSE_DAG = {
  'normacore-geo': ['normacore-engine'],
  'normacore-dsl': ['normacore-engine', 'normacore-formal'],
  'normacore-engine': ['normacore-formal'],
  'normacore-formal': ['normacore-ai'],
};

/** Определяет затронутые крейты (`null` = полный `--workspace`, `[]` = Rust не затронут). */
function detectScope(files, forceFull) {
  if (forceFull || files === null || files.length === 0) {
    return { touchedCrates: null, needDeny: true };
  }
  const needDeny = files.some((f) => f === 'Cargo.toml' || f.endsWith('/Cargo.toml') || f === 'Cargo.lock' || f === 'deny.toml');
  if (
    files.some(
      (f) =>
        f === 'Cargo.toml' ||
        f === 'Cargo.lock' ||
        f === 'clippy.toml' ||
        f.startsWith('crates/normacore-core/') ||
        f.startsWith('golden-datasets/'),
    )
  ) {
    return { touchedCrates: null, needDeny };
  }
  const crates = new Set();
  for (const f of files) {
    const m = f.match(/^crates\/([^/]+)\//);
    if (m) crates.add(m[1]);
  }
  // Транзитивно добавляем зависимые библиотечные крейты по DAG, чтобы ловить семантические регрессии и DRT.
  const queue = [...crates];
  while (queue.length > 0) {
    const curr = queue.pop();
    for (const dep of REVERSE_DAG[curr] ?? []) {
      if (!crates.has(dep)) {
        crates.add(dep);
        queue.push(dep);
      }
    }
  }
  return { touchedCrates: crates.size > 0 ? [...crates].sort() : [], needDeny };
}

/** Проверяет доступность `cargo-deny` в PATH. */
function hasCargoDeny() {
  const res = spawnSync('cargo', ['deny', '--version'], { stdio: 'ignore', shell: false });
  return res.status === 0;
}

/** Запускает шаг плана и возвращает результат с длительностью. */
function runStep(step) {
  const started = Date.now();
  console.log(`\n▶ [${step.id}] ${step.label}`);
  const res = spawnSync(step.cmd, step.args, { stdio: 'inherit', shell: false });
  const exitCode = res.status ?? 1;
  return {
    id: step.id,
    label: step.label,
    status: exitCode === 0 ? 'pass' : 'fail',
    exitCode,
    durationSec: Number(((Date.now() - started) / 1000).toFixed(2)),
  };
}

/** Формирует минимально достаточный набор проверок по затронутым слоям. */
function buildSteps({ touchedCrates, needDeny }) {
  const steps = [
    { id: 'guard-local', label: 'Защита local-data/ и приватных IFC', cmd: process.execPath, args: ['scripts/guard-local-only.mjs', '--tracked'] },
    { id: 'docs-budget', label: 'Бюджет размеров системных доков', cmd: process.execPath, args: ['scripts/docs-budget.mjs'] },
    { id: 'docs-budget-test', label: 'Тесты стража документации', cmd: process.execPath, args: ['--test', 'scripts/docs-budget.test.mjs'] },
  ];

  if (needDeny) {
    if (hasCargoDeny()) {
      steps.push({
        id: 'cargo-deny',
        label: 'Аудит лицензий и банов (cargo-deny)',
        cmd: 'cargo',
        args: ['deny', 'check', 'licenses', 'bans', 'sources'],
      });
    } else {
      console.warn('⚠️  cargo-deny не найден в PATH — шаг cargo-deny будет проверен в CI.');
    }
  }

  // Если Rust-файлы не затронуты (docs-only / scripts / deny-only), не тратим время на cargo clippy/test.
  if (Array.isArray(touchedCrates) && touchedCrates.length === 0) {
    return steps;
  }

  const pkgArgs = touchedCrates ? touchedCrates.flatMap((c) => ['-p', c]) : ['--workspace'];
  const scopeLabel = touchedCrates ? touchedCrates.join(', ') : 'весь workspace';

  steps.push({ id: 'rust-fmt', label: 'Форматирование Rust (cargo fmt)', cmd: 'cargo', args: ['fmt', '--all', '--', '--check'] });

  // При scoped-прогоне проверяем компиляцию всего workspace, чтобы не сломать зависимые крейты по DAG.
  if (touchedCrates) {
    steps.push({
      id: 'rust-check-ws',
      label: 'Проверка компиляции всех крейтов (DAG)',
      cmd: 'cargo',
      args: ['check', '--workspace', '--all-targets'],
    });
  }

  steps.push(
    { id: 'rust-clippy', label: `Линтер Rust (${scopeLabel})`, cmd: 'cargo', args: ['clippy', ...pkgArgs, '--all-targets', '--', '-D', 'warnings'] },
    { id: 'rust-test', label: `Тесты Rust (${scopeLabel})`, cmd: 'cargo', args: ['test', ...pkgArgs] },
  );
  return steps;
}

/** Точка входа CLI (`--check`, `--plan`, `--full`). */
function main() {
  const isCheck = process.argv.includes('--check');
  const isPlan = process.argv.includes('--plan');
  const forceFull = process.argv.includes('--full');
  const scope = detectScope(getChangedFiles(), forceFull);
  const steps = buildSteps(scope);

  if (isPlan) {
    const label = scope.touchedCrates ? (scope.touchedCrates.join(', ') || 'docs/scripts only') : 'full workspace';
    console.log(`План pnpm gate:verify (scope: ${label}):`);
    for (const s of steps) console.log(`  - [${s.id}] ${s.label}`);
    return;
  }

  const hasGit = fs.existsSync('.git');
  if (isCheck) {
    if (!hasGit) {
      console.error('❌ Штамп невалиден: git не инициализирован.');
      process.exit(1);
    }
    const stampPath = getStampPath();
    if (!fs.existsSync(stampPath)) {
      console.error('❌ Штамп gate:verify отсутствует — выполни `pnpm gate:verify` после коммита.');
      process.exit(1);
    }
    const stamp = JSON.parse(fs.readFileSync(stampPath, 'utf8'));
    const headSha = git(['rev-parse', 'HEAD']);
    const treeSha = git(['rev-parse', 'HEAD^{tree}']);
    const isClean = git(['status', '--porcelain']) === '';
    if (!isClean || stamp.version !== STAMP_VERSION || stamp.commitSha !== headSha || stamp.treeSha !== treeSha || !stamp.allPassed) {
      console.error('❌ Штамп устарел или рабочее дерево не чистое — перепрогони `pnpm gate:verify`.');
      process.exit(1);
    }
    console.log(`✅ Штамп gate:verify валиден (${headSha.slice(0, 9)}, ${stamp.createdAt}):`);
    for (const c of stamp.checks) console.log(`  ✓ [${c.id}] ${c.label} (${c.durationSec}с)`);
    return;
  }

  const checks = [];
  for (const step of steps) {
    const result = runStep(step);
    checks.push(result);
    if (result.status !== 'pass') {
      console.error(`\n❌ gate:verify провален на шаге [${step.id}] — штамп не записан.`);
      process.exit(1);
    }
  }

  if (!hasGit) {
    console.log('\n✅ Все проверки зелёные (git ещё не инициализирован, штамп не записывался).');
    return;
  }
  const isClean = git(['status', '--porcelain']) === '';
  if (!isClean) {
    console.warn('\n⚠️  Проверки зелёные, но в дереве есть незакоммиченные правки — закоммить и повтори для записи штампа.');
    return;
  }
  const stamp = {
    version: STAMP_VERSION,
    commitSha: git(['rev-parse', 'HEAD']),
    treeSha: git(['rev-parse', 'HEAD^{tree}']),
    createdAt: new Date().toISOString(),
    allPassed: true,
    checks,
  };
  fs.writeFileSync(getStampPath(), `${JSON.stringify(stamp, null, 2)}\n`, 'utf8');
  console.log(`\n✅ Все проверки зелёные, штамп записан на HEAD ${stamp.commitSha.slice(0, 9)}.`);
}

main();
