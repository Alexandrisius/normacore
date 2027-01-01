#!/usr/bin/env node
/**
 * Единый локальный гейт NormaCore (`pnpm gate:verify`) со штампом на точный HEAD.
 * Исполнитель гоняет проверки один раз; `code-reviewer` сверяет штамп за <1 сек через `--check`.
 */
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';

const STAMP_FILE = 'normacore-gate-stamp.json';
const STAMP_VERSION = 1;

/** Выполняет read-only git-команду. */
function git(args) {
  return execFileSync('git', ['-c', 'core.quotepath=false', ...args], { encoding: 'utf8' }).trim();
}

/** Возвращает путь штампа в `.git/` (изолирован для каждого worktree). */
function getStampPath() {
  return path.resolve(git(['rev-parse', '--git-dir']), STAMP_FILE);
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

/** Формирует минимально достаточный набор шагов проверки. */
function buildSteps() {
  return [
    { id: 'guard-local', label: 'Защита local-data/ и приватных IFC', cmd: process.execPath, args: ['scripts/guard-local-only.mjs', '--tracked'] },
    { id: 'docs-budget', label: 'Бюджет размеров системных доков', cmd: process.execPath, args: ['scripts/docs-budget.mjs'] },
    { id: 'rust-fmt', label: 'Форматирование Rust (cargo fmt)', cmd: 'cargo', args: ['fmt', '--all', '--', '--check'] },
    { id: 'rust-clippy', label: 'Линтер Rust (clippy -D warnings)', cmd: 'cargo', args: ['clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'] },
    { id: 'rust-test', label: 'Тесты Rust workspace (cargo test)', cmd: 'cargo', args: ['test', '--workspace'] },
  ];
}

/** Точка входа CLI (`--check`, `--plan`). */
function main() {
  const isCheck = process.argv.includes('--check');
  const isPlan = process.argv.includes('--plan');
  const steps = buildSteps();

  if (isPlan) {
    console.log('План pnpm gate:verify:');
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
    if (!isClean || stamp.commitSha !== headSha || stamp.treeSha !== treeSha || !stamp.allPassed) {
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
