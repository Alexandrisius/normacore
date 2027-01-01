#!/usr/bin/env node
/**
 * Страж бюджета и целостности системной документации NormaCore (инвариант I13 + «Зеркало»).
 * Проверяет лимиты размеров, количество навыков, YAML frontmatter (name/description),
 * глубину/размер references/ и точное (с учётом регистра) существование упомянутых путей.
 */
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

/** Жёсткие лимиты размеров в байтах UTF-8 для системных файлов. */
export const FILE_LIMITS = [
  { relPath: 'AGENTS.md', maxBytes: 18_432, label: 'AGENTS.md (≤ 18 КБ)' },
  { relPath: 'docs/architecture/invariants.md', maxBytes: 10_240, label: 'invariants.md (≤ 10 КБ)' },
  { relPath: 'docs/process/workflow.md', maxBytes: 18_432, label: 'workflow.md (≤ 18 КБ)' },
  { relPath: 'docs/process/definition-of-done.md', maxBytes: 12_288, label: 'definition-of-done.md (≤ 12 КБ)' },
];

/** Лимиты для каталогов с повторяющимися файлами (навыки, роли, gotchas). */
export const DIR_LIMITS = [
  { dir: '.agents/agents', ext: '.md', maxBytes: 12_288, label: 'Роли субагентов (≤ 12 КБ)' },
  { dir: '.agents/skills', exactName: 'SKILL.md', maxBytes: 15_360, label: 'SKILL.md (≤ 15 КБ)' },
  { dir: 'docs/gotchas', ext: '.md', maxBytes: 25_600, label: 'Gotchas по области (≤ 25 КБ)' },
];

/** Максимум проектных навыков, длина description и лимит размера каждого файла references/*.md. */
export const MAX_SKILLS_COUNT = 8;
export const MAX_SKILL_DESCRIPTION_CHARS = 400;
export const MAX_SKILL_REFERENCE_BYTES = 15_360;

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

/** Удаляет fenced code blocks (``` или ~~~), не срабатывая на однострочные inline-бэктики. */
export function stripFencedCodeBlocks(content) {
  const lines = content.split(/\r?\n/);
  const kept = [];
  let fenceChar = null;
  let fenceLen = 0;

  for (const line of lines) {
    if (!fenceChar) {
      // По CommonMark info-строка бэктикового fence не может содержать символ '`'.
      const btOpen = line.match(/^[ \t]*(`{3,})[^`]*$/);
      const tildeOpen = line.match(/^[ \t]*(~{3,})[^~]*$/);
      const openMatch = btOpen ?? tildeOpen;
      if (openMatch) {
        fenceChar = openMatch[1][0];
        fenceLen = openMatch[1].length;
        continue;
      }
      kept.push(line);
      continue;
    }
    const closeRe = new RegExp(`^[ \\t]*${fenceChar}{${fenceLen},}[ \\t]*$`);
    if (closeRe.test(line)) {
      fenceChar = null;
      fenceLen = 0;
    }
  }
  return kept.join('\n');
}

/** Проверяет, закрыта ли кавычка в строке YAML (учитывая экранирование). */
function hasClosingQuote(str, quote) {
  if (quote === '"') {
    for (let i = 1; i < str.length; i += 1) {
      if (str[i] === '\\') {
        i += 1;
        continue;
      }
      if (str[i] === '"') return true;
    }
    return false;
  }
  for (let i = 1; i < str.length; i += 1) {
    if (str[i] === "'" && str[i + 1] === "'") {
      i += 1;
      continue;
    }
    if (str[i] === "'") return true;
  }
  return false;
}

/** Разбирает строковое значение в кавычках или plain-строку YAML с корректным экранированием. */
function parseYamlInlineValue(raw) {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  if (trimmed.startsWith('"')) {
    let out = '';
    for (let i = 1; i < trimmed.length; i += 1) {
      const ch = trimmed[i];
      if (ch === '\\' && i + 1 < trimmed.length) {
        const next = trimmed[i + 1];
        if (next === 'n') out += '\n';
        else if (next === 't') out += '\t';
        else out += next;
        i += 1;
      } else if (ch === '"') {
        return out;
      } else {
        out += ch;
      }
    }
    return out;
  }
  if (trimmed.startsWith("'")) {
    let out = '';
    for (let i = 1; i < trimmed.length; i += 1) {
      if (trimmed[i] === "'" && trimmed[i + 1] === "'") {
        out += "'";
        i += 1;
      } else if (trimmed[i] === "'") {
        return out;
      } else {
        out += trimmed[i];
      }
    }
    return out;
  }
  return trimmed;
}

/** Построчно разбирает YAML frontmatter (BOM, block scalars >/|, многострочные кавычки и отступы). */
export function parseFrontmatter(content) {
  const clean = content.replace(/^\uFEFF/, '');
  const lines = clean.split(/\r?\n/);
  if (lines[0]?.trim() !== '---') return null;

  let endIdx = -1;
  for (let i = 1; i < lines.length; i += 1) {
    if (lines[i].trim() === '---') {
      endIdx = i;
      break;
    }
  }
  if (endIdx === -1) return null;

  const result = {};
  const fmLines = lines.slice(1, endIdx);

  for (let i = 0; i < fmLines.length; i += 1) {
    const line = fmLines[i];
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const keyMatch = line.match(/^([A-Za-z0-9_-]+):[ \t]*(.*)$/);
    if (!keyMatch) continue;

    const key = keyMatch[1];
    const rest = keyMatch[2].trim();

    // Поддержка YAML block scalars: >, >-, >+, |, |-, |+.
    if (/^[>|][+-]?$/.test(rest)) {
      const folded = rest.startsWith('>');
      const blockLines = [];
      let baseIndent = null;
      while (i + 1 < fmLines.length) {
        const nextLine = fmLines[i + 1];
        if (!nextLine.trim()) {
          blockLines.push('');
          i += 1;
          continue;
        }
        const indentMatch = nextLine.match(/^([ \t]+)/);
        if (!indentMatch) break;
        const indent = indentMatch[1].length;
        if (baseIndent === null) baseIndent = indent;
        if (indent < baseIndent) break;
        blockLines.push(nextLine.slice(baseIndent));
        i += 1;
      }
      const joined = folded ? blockLines.join(' ').replace(/\s+/g, ' ').trim() : blockLines.join('\n').trim();
      result[key] = joined || null;
      continue;
    }

    // Пустое значение на строке ключа: проверяем многострочное продолжение с отступом.
    if (!rest) {
      const contLines = [];
      while (i + 1 < fmLines.length) {
        const nextLine = fmLines[i + 1];
        if (!nextLine.trim()) {
          i += 1;
          continue;
        }
        if (!/^[ \t]+/.test(nextLine)) break;
        contLines.push(nextLine.trim());
        i += 1;
      }
      const combined = contLines.join(' ').trim();
      result[key] = combined ? parseYamlInlineValue(combined) : null;
      continue;
    }

    // Многострочные значения в кавычках ("..." или '...').
    if (rest.startsWith('"') || rest.startsWith("'")) {
      const quote = rest[0];
      let combined = rest;
      while (!hasClosingQuote(combined, quote) && i + 1 < fmLines.length) {
        const nextLine = fmLines[i + 1];
        if (!nextLine.trim()) {
          combined += '\n';
          i += 1;
          continue;
        }
        if (!/^[ \t]+/.test(nextLine)) break;
        combined += ` ${nextLine.trim()}`;
        i += 1;
      }
      result[key] = parseYamlInlineValue(combined);
      continue;
    }

    // Plain scalar (с опциональным переносом на строки с отступом).
    const parts = [rest];
    while (i + 1 < fmLines.length) {
      const nextLine = fmLines[i + 1];
      if (!/^[ \t]+\S/.test(nextLine)) break;
      parts.push(nextLine.trim());
      i += 1;
    }
    result[key] = parts.join(' ').trim();
  }

  return result;
}

/** Проверяет существование относительного пути с точным совпадением регистра на всех ОС (включая Windows). */
export function existsExactCase(root, relPath) {
  const normalized = relPath.replaceAll('\\', '/').replace(/^\/+|\/+$/g, '');
  if (!normalized) return false;
  const segments = normalized.split('/');
  let current = root;
  for (const segment of segments) {
    if (!fs.existsSync(current)) return false;
    let entries;
    try {
      entries = fs.readdirSync(current);
    } catch {
      return false;
    }
    if (!entries.includes(segment)) return false;
    current = path.join(current, segment);
  }
  return true;
}

/** Проверяет существование упомянутых в backticks путей проекта (вне fenced-блоков, с точным регистром). */
export function checkLiveRepoPaths(root, absFile, failures) {
  const relFile = path.relative(root, absFile).replaceAll('\\', '/');
  const content = stripFencedCodeBlocks(fs.readFileSync(absFile, 'utf8'));
  const checked = new Set();

  for (const match of content.matchAll(/`([^`\r\n]+)`/g)) {
    const raw = match[1].trim();
    if (!/^(?:crates|docs|scripts|contracts|\.agents)\//.test(raw)) continue;
    if (/[*<>]|\.\.\.|\s/.test(raw)) continue;

    const candidate = raw.replace(/:[0-9]+(?:-[0-9]+)?$/, '').replace(/\/$/, '');
    if (checked.has(candidate)) continue;
    checked.add(candidate);

    if (!existsExactCase(root, candidate)) {
      failures.push(`${relFile}: мёртвая или неверная по регистру ссылка \`${candidate}\` — актуализируй по правилу зеркала`);
    }
  }
}

/** Проверяет, указывает ли путь внутри references/ на другой файл в том же каталоге references/. */
function isCrossRefInsideReferences(root, refsDir, selfPath, rawTarget) {
  if (/^https?:\/\//i.test(rawTarget) || !/\.md$/i.test(rawTarget)) return false;
  const resolved = /^(?:\.agents|docs|crates|scripts|contracts)\//.test(rawTarget)
    ? path.resolve(root, rawTarget)
    : rawTarget.startsWith('references/')
      ? path.resolve(path.dirname(refsDir), rawTarget)
      : path.resolve(refsDir, rawTarget);
  const relToRefs = path.relative(refsDir, resolved);
  const insideRefs = relToRefs !== '' && !relToRefs.startsWith('..') && !path.isAbsolute(relToRefs);
  return insideRefs && path.resolve(resolved) !== path.resolve(selfPath);
}

/** Проверяет инварианты системы навыков (.agents/skills/) и целостность ссылок. */
function checkSkillsIntegrity(root, failures, report) {
  const skillsRoot = path.join(root, '.agents/skills');
  if (fs.existsSync(skillsRoot)) {
    const skillDirs = fs
      .readdirSync(skillsRoot, { withFileTypes: true })
      .filter((e) => e.isDirectory())
      .map((e) => e.name)
      .sort();
    report.push(`  ${skillDirs.length <= MAX_SKILLS_COUNT ? '✓' : '✗'} Навыки (.agents/skills): ${skillDirs.length} / ${MAX_SKILLS_COUNT}`);
    if (skillDirs.length > MAX_SKILLS_COUNT) {
      failures.push(`.agents/skills: ${skillDirs.length} > ${MAX_SKILLS_COUNT} — объедини или удали неиспользуемые навыки`);
    }

    for (const dirName of skillDirs) {
      const skillDir = path.join(skillsRoot, dirName);
      if (!existsExactCase(skillDir, 'SKILL.md')) {
        failures.push(`.agents/skills/${dirName}: отсутствует файл SKILL.md (регистр важен)`);
        continue;
      }
      const skillFile = path.join(skillDir, 'SKILL.md');

      const rawContent = fs.readFileSync(skillFile, 'utf8');
      const fm = parseFrontmatter(rawContent);
      if (!fm) {
        failures.push(`.agents/skills/${dirName}/SKILL.md: отсутствует валидный YAML frontmatter`);
      } else {
        if (fm.name !== dirName) {
          failures.push(`.agents/skills/${dirName}/SKILL.md: frontmatter name (${fm.name ?? 'отсутствует'}) != имени папки (${dirName})`);
        }
        const desc = typeof fm.description === 'string' ? fm.description.trim() : '';
        if (!desc) {
          failures.push(`.agents/skills/${dirName}/SKILL.md: отсутствует непустой description в YAML frontmatter`);
        } else if (desc.length > MAX_SKILL_DESCRIPTION_CHARS) {
          failures.push(
            `.agents/skills/${dirName}/SKILL.md: description ${desc.length} > ${MAX_SKILL_DESCRIPTION_CHARS} символов — сократи триггер`,
          );
        }
      }

      checkLiveRepoPaths(root, skillFile, failures);

      // Проверяем ссылки на references/*.md из SKILL.md (вне fenced-блоков).
      const strippedSkill = stripFencedCodeBlocks(rawContent);
      const refRefs = new Set();
      for (const m of strippedSkill.matchAll(/(?:`|\()(?:\.\/)?(references\/[A-Za-z0-9_./-]+\.md)(?:`|\)|#)/g)) {
        refRefs.add(m[1]);
      }
      for (const relRef of refRefs) {
        if (relRef.includes('*') || relRef.includes('<')) continue;
        if (!existsExactCase(skillDir, relRef)) {
          failures.push(`.agents/skills/${dirName}/SKILL.md: ссылка на несуществующий файл \`${relRef}\``);
        }
      }

      // Проверяем каталог references/: ровно 1 уровень (без подпапок), лимит ≤ 15 КБ, без перекрёстных ссылок.
      if (existsExactCase(skillDir, 'references')) {
        const refsDir = path.join(skillDir, 'references');
        for (const entry of fs.readdirSync(refsDir, { withFileTypes: true })) {
          const entryPath = path.join(refsDir, entry.name);
          const entryRel = path.relative(root, entryPath).replaceAll('\\', '/');
          if (entry.isDirectory()) {
            failures.push(`${entryRel}: запрещены подкаталоги внутри references/ (макс. глубина = 1)`);
            continue;
          }
          if (!entry.isFile() || !entry.name.endsWith('.md')) continue;

          const size = fs.statSync(entryPath).size;
          const kb = (size / 1024).toFixed(1);
          const maxKb = (MAX_SKILL_REFERENCE_BYTES / 1024).toFixed(0);
          report.push(`  ${size <= MAX_SKILL_REFERENCE_BYTES ? '✓' : '✗'} ${entryRel}: ${kb} КБ / ${maxKb} КБ`);
          if (size > MAX_SKILL_REFERENCE_BYTES) {
            failures.push(`${entryRel}: ${kb} КБ > ${maxKb} КБ (references/*.md ≤ 15 КБ)`);
          }

          const refStripped = stripFencedCodeBlocks(fs.readFileSync(entryPath, 'utf8'));
          for (const linkMatch of refStripped.matchAll(/\[[^\]]*\]\(([^)\s#]+)(?:#[^)]*)?\)/g)) {
            const target = linkMatch[1];
            if (isCrossRefInsideReferences(root, refsDir, entryPath, target)) {
              failures.push(`${entryRel}: запрещена ссылка на другой файл references/ (${target}, макс. глубина = 1)`);
            }
          }
          for (const btMatch of refStripped.matchAll(/`([^`\r\n]+\.md)`/g)) {
            const target = btMatch[1].trim();
            if (isCrossRefInsideReferences(root, refsDir, entryPath, target)) {
              failures.push(`${entryRel}: запрещена ссылка на другой файл references/ (${target}, макс. глубина = 1)`);
            }
          }

          checkLiveRepoPaths(root, entryPath, failures);
        }
      }
    }
  }

  // Проверка живых путей в каталоге ловушек docs/gotchas/*.md.
  const gotchasDir = path.join(root, 'docs/gotchas');
  for (const gotchaFile of walkFiles(gotchasDir).filter((f) => f.endsWith('.md'))) {
    checkLiveRepoPaths(root, gotchaFile, failures);
  }
}

/** Выполняет полную проверку бюджетов и целостности памяти для указанного корня репозитория. */
export function validateDocsBudget(root) {
  const failures = [];
  const report = [];

  for (const rule of FILE_LIMITS) {
    if (!existsExactCase(root, rule.relPath)) {
      failures.push(`Отсутствует обязательный системный файл (или неверен регистр): ${rule.relPath}`);
      continue;
    }
    const abs = path.join(root, rule.relPath);
    const size = fs.statSync(abs).size;
    const kb = (size / 1024).toFixed(1);
    const maxKb = (rule.maxBytes / 1024).toFixed(0);
    report.push(`  ${size <= rule.maxBytes ? '✓' : '✗'} ${rule.relPath}: ${kb} КБ / ${maxKb} КБ`);
    if (size > rule.maxBytes) {
      failures.push(`${rule.label}: ${kb} КБ > ${maxKb} КБ — сократи дубли и вынеси детали в docs/`);
    }
  }

  for (const rule of DIR_LIMITS) {
    const files = walkFiles(path.join(root, rule.dir))
      .filter((f) => {
        if (rule.exactName) return path.basename(f) === rule.exactName;
        return rule.ext ? f.endsWith(rule.ext) : true;
      })
      .sort();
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

  checkSkillsIntegrity(root, failures, report);
  return { ok: failures.length === 0, failures, report };
}

/** Точка входа CLI-запуска стража документации. */
function main() {
  const root = path.resolve(import.meta.dirname, '..');
  const { ok, failures, report } = validateDocsBudget(root);

  console.log('Проверка бюджетов и целостности документации NormaCore:');
  for (const line of report) console.log(line);

  if (!ok) {
    console.error('\n❌ Нарушены лимиты или целостность документации:');
    for (const err of failures) console.error(`  - ${err}`);
    process.exit(1);
  }
  console.log('\n✅ Все лимиты и инварианты памяти соблюдены.');
}

const isDirectRun = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirectRun) {
  main();
}
