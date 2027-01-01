#!/usr/bin/env node
/**
 * Быстрый pre-commit сканер секретов для staged-файлов.
 * Использует gitleaks, если установлен в PATH, и дополнительно проверяет базовые паттерны ключей.
 */
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import process from 'node:process';

/** Базовые регулярные выражения на случай отсутствия gitleaks в локальном PATH. */
const SECRET_PATTERNS = [
  { name: 'OpenAI / OpenRouter key', re: /\bsk-(?:or-v1-|proj-)?[A-Za-z0-9_-]{24,}\b/ },
  { name: 'GitHub PAT', re: /\b(?:ghp|gho|ghu|ghs)_[A-Za-z0-9]{30,}\b/ },
  { name: 'Private key block', re: /-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----/ },
  { name: 'AWS Access Key', re: /\bAKIA[0-9A-Z]{16}\b/ },
];

/** Запускает gitleaks, если бинарь доступен в системе. */
function tryGitleaks() {
  const check = spawnSync('gitleaks', ['version'], { stdio: 'ignore', shell: false });
  if (check.status !== 0) return null;
  const run = spawnSync('gitleaks', ['protect', '--staged', '--config', '.gitleaks.toml', '--redact'], {
    stdio: 'inherit',
    shell: false,
  });
  return run.status ?? 1;
}

/** Резервная regex-проверка staged-диффа. */
function runFallbackScan() {
  if (!fs.existsSync('.git')) return 0;
  const diff = execFileSync('git', ['diff', '--cached', '--unified=0', '--no-color'], {
    encoding: 'utf8',
    maxBuffer: 20 * 1024 * 1024,
  });
  const hits = [];
  for (const line of diff.split(/\r?\n/)) {
    if (!line.startsWith('+') || line.startsWith('+++')) continue;
    for (const pat of SECRET_PATTERNS) {
      if (pat.re.test(line)) hits.push(pat.name);
    }
  }
  if (hits.length > 0) {
    console.error(`❌ Найдены вероятные секреты в staged-изменениях: ${[...new Set(hits)].join(', ')}`);
    return 1;
  }
  return 0;
}

/** Точка входа CLI. */
function main() {
  const gitleaksCode = tryGitleaks();
  if (gitleaksCode !== null) process.exit(gitleaksCode);
  const fallbackCode = runFallbackScan();
  if (fallbackCode !== 0) process.exit(fallbackCode);
  console.log('✅ secret-scan: подозрительных ключей не обнаружено (полная проверка gitleaks — в CI).');
}

main();
