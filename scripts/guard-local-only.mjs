#!/usr/bin/env node
/**
 * Страж приватных коммерческих активов NormaCore (инвариант I12).
 * Блокирует публикацию в публичный git любых файлов из `local-data/` (кроме README.md),
 * обученных весов моделей (*.onnx, *.cbm), дампов БД и реальных IFC вне `golden-datasets/fixtures/`.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import process from 'node:process';

/** Запрещённые префиксы каталогов (в нижнем регистре). */
const BLOCKED_PREFIXES = ['local-data/', '.tmp-audit/'];

/** Явно разрешённые маркерные файлы внутри защищённых каталогов. */
const ALLOWED_FILES = new Set(['local-data/readme.md']);

/** Запрещённые бинарные расширения коммерческих артефактов. */
const BLOCKED_EXTS = ['.onnx', '.cbm', '.parquet', '.rkyv', '.dump', '.sql.gz'];

/** Разрешённый каталог для крошечных синтетических тестовых IFC-фикстур. */
const SYNTHETIC_IFC_PREFIX = 'golden-datasets/fixtures/';

/** Возвращает список файлов-нарушителей из переданного массива путей. */
export function findOffenders(files) {
  const offenders = [];
  for (const raw of files) {
    const norm = raw.replaceAll('\\', '/').replace(/^\/+/, '').toLowerCase();
    if (!norm || ALLOWED_FILES.has(norm)) continue;

    if (BLOCKED_PREFIXES.some((prefix) => norm.startsWith(prefix))) {
      offenders.push({ file: raw, reason: 'защищённый локальный каталог (local-data)' });
      continue;
    }
    if (norm.endsWith('.ifc') && !norm.startsWith(SYNTHETIC_IFC_PREFIX)) {
      offenders.push({ file: raw, reason: 'IFC-файл вне golden-datasets/fixtures/' });
      continue;
    }
    if (BLOCKED_EXTS.some((ext) => norm.endsWith(ext))) {
      offenders.push({ file: raw, reason: 'коммерческий бинарный артефакт модели/дампа' });
    }
  }
  return offenders;
}

/** Читает список файлов из git-индекса (`--staged`) или всех отслеживаемых (`--tracked`). */
function readGitFiles(mode) {
  if (!fs.existsSync('.git')) {
    console.log('ℹ️  Git-репозиторий ещё не инициализирован — проверка git-индекса пропущена.');
    return [];
  }
  const args =
    mode === 'tracked'
      ? ['-c', 'core.quotepath=false', 'ls-files', '-z']
      : ['-c', 'core.quotepath=false', 'diff', '-z', '--cached', '--name-only', '--diff-filter=ACMRT'];
  const raw = execFileSync('git', args, { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
  return raw.split('\0').filter(Boolean);
}

/** Точка входа CLI. */
function main() {
  const mode = process.argv.includes('--tracked') ? 'tracked' : 'staged';
  const files = readGitFiles(mode);
  const offenders = findOffenders(files);

  if (offenders.length > 0) {
    console.error('❌ Остановлено: попытка публикации приватных локальных данных в публичный репозиторий:');
    for (const item of offenders) {
      console.error(`  - ${item.file} (${item.reason})`);
    }
    process.exit(1);
  }
  console.log(`✅ guard-local-only (${mode}): нарушений не найдено.`);
}

main();
