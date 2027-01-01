#!/usr/bin/env node
/**
 * Детерминированный диспетчер валидации NormaCore (`pnpm review:plan`).
 * По `git diff` (файлы + контент изменённых строк) определяет бюджет PR и точный
 * состав обязательных профильных субагентов-валидаторов из `.agents/agents/`.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import process from 'node:process';

/** Лимиты бюджета размера PR под эффективный контекст AI-валидаторов (люди PR не ревьюят). */
const PR_BUDGET_MAX_FILES = 60;
const PR_BUDGET_MAX_LINES = 5000;

/** Классификаторы файлов и контент-маркеров поверхностей риска. */
const RULES = {
  docsOnly: /^(?:docs\/|README\.md$|LICENSE$)|\.md$/,
  processCanon: /^(?:AGENTS\.md|docs\/process\/|docs\/architecture\/invariants\.md|\.agents\/)/,
  testFile:
    /(?:^|\/)(?:tests|__tests__|benches|examples|golden-datasets)\/|\.(?:test|spec)\.[cm]?[jt]sx?$|_test\.rs$/,

  rustGeoPerfPath: /^crates\/normacore-(?:geo|engine)\//,
  rustGeoPerfContent:
    /\bunsafe\b|rayon|par_iter|parry3d|rstar|rerecast|polyanya|ifc_lite|IfcConvert|f32\b|winding|RoaringBitmap|ScaledI64|ModelFederation|BlasStore/i,

  formalDslPath: /^crates\/normacore-(?:dsl|formal|ai)\/|^golden-datasets\//,
  formalDslContent:
    /\bz3\b|cvc5|smt-?lib|unsat|remus|marco|ascent|SmartTable|CoreIr|Deontic|DisjointWith|ExactRational|RuleSelector|RegulatoryScope/i,

  dataSecurityPath:
    /^crates\/normacore-(?:api|worker|mcp)\/|(?:^|\/)Cargo\.toml$|^Cargo\.lock$|^deny\.toml$|^clippy\.toml$|^lefthook\.yml$|^\.gitleaks\.toml$|^\.gitignore$|Dockerfile|compose|\.github\/workflows\/|^scripts\//,
  dataSecurityContent:
    /sqlx::query|SELECT\s+|INSERT\s+|UPDATE\s+|DELETE\s+|JWT|Command::new|reqwest|presigned|s3/i,

  frontendPath: /^apps\/web\/src\/.*\.[cm]?[jt]sx?$/,
};

/** Разбирает вывод `git diff --numstat`. */
function parseNumstat(raw) {
  if (!raw.trim()) return [];
  return raw
    .split(/\r?\n/)
    .filter(Boolean)
    .map((line) => {
      const [add, del, ...rest] = line.split('\t');
      return {
        path: rest.join('\t').replaceAll('\\', '/'),
        additions: add === '-' ? 0 : Number.parseInt(add, 10) || 0,
        deletions: del === '-' ? 0 : Number.parseInt(del, 10) || 0,
      };
    });
}

/** Разбирает добавленные/удалённые строки `git diff --unified=0` по файлам. */
function parsePatch(raw) {
  const byFile = new Map();
  let current = null;
  for (const line of raw.split(/\r?\n/)) {
    if (line.startsWith('diff --git ')) {
      const match = line.match(/^diff --git a\/.+? b\/(.+)$/);
      current = match ? match[1].replaceAll('\\', '/') : null;
      if (current && !byFile.has(current)) byFile.set(current, []);
      continue;
    }
    if (!current || line.startsWith('+++') || line.startsWith('---')) continue;
    if (line.startsWith('+') || line.startsWith('-')) byFile.get(current).push(line.slice(1));
  }
  return byFile;
}

/** Строит детерминированный план валидации. */
export function buildReviewPlan(entries, contentByFile) {
  const hasMarker = (file, re) => (contentByFile.get(file) ?? []).some((line) => re.test(line));
  const paths = entries.map((e) => e.path);
  const productEntries = entries.filter((e) => !RULES.docsOnly.test(e.path) && !RULES.testFile.test(e.path));
  const productPaths = productEntries.map((e) => e.path);
  const productLines = productEntries.reduce((s, e) => s + e.additions + e.deletions, 0);

  const hasProcessCanon = paths.some((p) => RULES.processCanon.test(p));
  const needCode = entries.some((e) => !RULES.docsOnly.test(e.path)) || hasProcessCanon;
  const geoHits = productPaths.filter((p) => RULES.rustGeoPerfPath.test(p) || hasMarker(p, RULES.rustGeoPerfContent));
  // Формальный валидатор смотрит кодовые файлы + golden-datasets (без ложных срабатываний на произвольные .md).
  const formalCandidates = paths.filter((p) => !RULES.docsOnly.test(p) || p.startsWith('golden-datasets/'));
  const formalHits = formalCandidates.filter((p) => RULES.formalDslPath.test(p) || hasMarker(p, RULES.formalDslContent));
  const secHits = productPaths.filter((p) => RULES.dataSecurityPath.test(p) || hasMarker(p, RULES.dataSecurityContent));
  const webHits = productPaths.filter((p) => RULES.frontendPath.test(p));

  const reviewers = [];
  const add = (name, enabled, reason, files) => {
    if (enabled) reviewers.push({ name, reason, sampleFiles: files.slice(0, 5) });
  };

  add('nc-code-reviewer', needCode, 'скоуп, контракты, тесты, штамп gate:verify и документация', paths);
  add('nc-rust-geo-perf-reviewer', geoHits.length > 0, `геометрия, IFC, Rust-производительность (${geoHits.length} ф.)`, geoHits);
  add('nc-formal-dsl-reviewer', formalHits.length > 0, `Rule DSL, Z3/SMT, AI-конвейер или Golden Evals (${formalHits.length} ф.)`, formalHits);
  add('nc-data-security-reviewer', secHits.length > 0, `БД/SQLx, API, зависимости, Docker/CI или безопасность (${secHits.length} ф.)`, secHits);
  add('nc-frontend-state-reviewer', webHits.length > 0, `логика UI apps/web (${webHits.length} ф.)`, webHits);

  return {
    productFileCount: productEntries.length,
    productLines,
    exceedsBudget: productEntries.length > PR_BUDGET_MAX_FILES || productLines > PR_BUDGET_MAX_LINES,
    reviewers,
  };
}

/** Точка входа CLI. */
function main() {
  if (!fs.existsSync('.git')) {
    console.log('ℹ️  Git-репозиторий ещё не инициализирован — запусти `git init` после переноса папки.');
    return;
  }
  const baseIdx = process.argv.indexOf('--base');
  const base = baseIdx !== -1 && process.argv[baseIdx + 1] ? process.argv[baseIdx + 1] : 'main';
  const range = process.argv.includes('--staged') ? ['--cached'] : [`${base}...HEAD`];
  const opts = { encoding: 'utf8', maxBuffer: 20 * 1024 * 1024 };

  const numstat = execFileSync('git', ['-c', 'core.quotepath=false', 'diff', '--no-renames', '--numstat', ...range], opts);
  const patch = execFileSync('git', ['-c', 'core.quotepath=false', 'diff', '--no-renames', '--unified=0', '--no-color', ...range], opts);
  const plan = buildReviewPlan(parseNumstat(numstat), parsePatch(patch));

  console.log(`План валидации NormaCore (${range[0]}): прод-файлов=${plan.productFileCount}, прод-строк=${plan.productLines}`);
  if (plan.exceedsBudget) {
    console.log(`[!] Превышен бюджет PR (> ${PR_BUDGET_MAX_FILES} ф. или > ${PR_BUDGET_MAX_LINES} строк) — разбей задачу на последовательные PR.`);
  }
  console.log(`Обязательные субагенты (${plan.reviewers.length}, запускать ПАРАЛЛЕЛЬНО в чистых сессиях):`);
  for (const rev of plan.reviewers) {
    const sample = rev.sampleFiles.length ? ` [${rev.sampleFiles.join(', ')}]` : '';
    console.log(`  - ${rev.name} — ${rev.reason}${sample}`);
  }
}

main();
