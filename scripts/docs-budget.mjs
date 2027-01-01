#!/usr/bin/env node
/**
 * Страж бюджета размера системной документации NormaCore (инвариант I13).
 * Не допускает разрастания AGENTS.md за лимит 24 КБ и превращения доков в простыни.
 */
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';

/** Жёсткие лимиты размеров в байтах UTF-8 для системных файлов. */
const FILE_LIMITS = [
  { relPath: 'AGENTS.md', maxBytes: 18_432, label: 'AGENTS.md (≤ 18 КБ)' },
  { relPath: 'docs/architecture/invariants.md', maxBytes: 10_240, label: 'invariants.md (≤ 10 КБ)' },
  { relPath: 'docs/process/workflow.md', maxBytes: 18_432, label: 'workflow.md (≤ 18 КБ)' },
  { relPath: 'docs/process/definition-of-done.md', maxBytes: 12_288, label: 'definition-of-done.md (≤ 12 КБ)' },
];

/** Лимиты для каталогов с повторяющимися файлами (навыки, роли, gotchas). */
const DIR_LIMITS = [
  { dir: '.agents/agents', ext: '.md', maxBytes: 12_288, label: 'Роли субагентов (≤ 12 КБ)' },
  { dir: '.agents/skills', exactName: 'SKILL.md', maxBytes: 15_360, label: 'SKILL.md (≤ 15 КБ)' },
  { dir: 'docs/gotchas', ext: '.md', maxBytes: 25_600, label: 'Gotchas по области (≤ 25 КБ)' },
];

/** Рекурсивно собирает все файлы в каталоге, если он существует. */
function walkFiles(dirPath) {
  if (!fs.existsSync(dirPath)) return [];
  const result = [];
  for (const entry of fs.readdirSync(dirPath, { withFileTypes: true })) {
    const full = path.join(dirPath, entry.name);
    if (entry.isDirectory()) result.push(...walkFiles(full));
    else if (entry.isFile()) result.push(full);
  }
  return result;
}

/** Точка входа проверки бюджетов размеров. */
function main() {
  const root = process.cwd();
  const failures = [];
  const report = [];

  for (const rule of FILE_LIMITS) {
    const abs = path.join(root, rule.relPath);
    if (!fs.existsSync(abs)) {
      failures.push(`Отсутствует обязательный системный файл: ${rule.relPath}`);
      continue;
    }
    const size = fs.statSync(abs).size;
    const kb = (size / 1024).toFixed(1);
    const maxKb = (rule.maxBytes / 1024).toFixed(0);
    report.push(`  ${size <= rule.maxBytes ? '✓' : '✗'} ${rule.relPath}: ${kb} КБ / ${maxKb} КБ`);
    if (size > rule.maxBytes) {
      failures.push(`${rule.label}: ${kb} КБ > ${maxKb} КБ — сократи дубли и вынеси детали в docs/`);
    }
  }

  for (const rule of DIR_LIMITS) {
    const files = walkFiles(path.join(root, rule.dir)).filter((f) => {
      if (rule.exactName) return path.basename(f) === rule.exactName;
      return rule.ext ? f.endsWith(rule.ext) : true;
    });
    for (const abs of files) {
      const rel = path.relative(root, abs).replaceAll('\\', '/');
      const size = fs.statSync(abs).size;
      const kb = (size / 1024).toFixed(1);
      const maxKb = (rule.maxBytes / 1024).toFixed(0);
      report.push(`  ${size <= rule.maxBytes ? '✓' : '✗'} ${rel}: ${kb} КБ / ${maxKb} КБ`);
      if (size > rule.maxBytes) {
        failures.push(`${rel}: ${kb} КБ > ${maxKb} КБ (${rule.label})`);
      }
    }
  }

  console.log('Проверка бюджетов документации NormaCore:');
  for (const line of report) console.log(line);

  if (failures.length > 0) {
    console.error('\n❌ Превышен бюджет размеров документации:');
    for (const err of failures) console.error(`  - ${err}`);
    process.exit(1);
  }
  console.log('\n✅ Все лимиты размеров документации соблюдены.');
}

main();
