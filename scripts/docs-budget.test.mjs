/**
 * Автоматические тесты стража документации и памяти NormaCore (scripts/docs-budget.mjs).
 * Покрывают YAML frontmatter (block scalars, BOM, многострочные кавычки, пустые поля),
 * fenced и inline код-блоки, регистрочувствительность путей и глубину references/.
 */
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  existsExactCase,
  parseFrontmatter,
  stripFencedCodeBlocks,
  validateDocsBudget,
} from './docs-budget.mjs';

/** Создаёт минимальный валидный фикстурный репозиторий во временной папке. */
function makeTempRepo() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'normacore-docs-budget-'));
  const files = {
    'AGENTS.md': '# AGENTS\n',
    'docs/architecture/invariants.md': '# Invariants\n',
    'docs/process/workflow.md': '# Workflow\n',
    'docs/process/definition-of-done.md': '# DoD\n',
  };
  for (const [rel, content] of Object.entries(files)) {
    const abs = path.join(dir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content, 'utf8');
  }
  return dir;
}

test('parseFrontmatter: BOM, экранированные и многострочные кавычки, block scalars (> / |-)', () => {
  const withBomAndEscapes = `\uFEFF---\nname: sample\ndescription: "Текст с \\"кавычками\\" внутри"\n---\n# Body`;
  const fm1 = parseFrontmatter(withBomAndEscapes);
  assert.equal(fm1.name, 'sample');
  assert.equal(fm1.description, 'Текст с "кавычками" внутри');

  const multilineQuoted = `---\nname: sample\ndescription: "строка 1\n  ${'y'.repeat(420)}"\n---\n`;
  const fmQuoted = parseFrontmatter(multilineQuoted);
  assert.ok(fmQuoted.description.length > 420, 'многострочная строка в кавычках не должна обрезаться на 1-й строке');

  const folded = `---\nname: sample\ndescription: >-\n  Первая строка\n  ${'x'.repeat(410)}\n---\n`;
  const fm2 = parseFrontmatter(folded);
  assert.ok(fm2.description.length > 400);

  const literal = `---\nname: sample\ndescription: |-\n  Строка A\n  Строка B\n---\n`;
  const fm3 = parseFrontmatter(literal);
  assert.equal(fm3.description, 'Строка A\nСтрока B');

  const emptyField = `---\nname: sample\ndescription:\nmodel: inherit\n---\n`;
  const fm5 = parseFrontmatter(emptyField);
  assert.equal(fm5.description, null);
});

test('stripFencedCodeBlocks: вырезает fenced-блоки, но сохраняет однострочные inline triple backticks', () => {
  const md = [
    '```cmd``` — однострочный inline пример с `docs/architecture/invariants.md`.',
    '```md',
    'Фейк `crates/nonexistent/lib.rs`',
    '```',
    'После блока.',
  ].join('\n');
  const stripped = stripFencedCodeBlocks(md);
  assert.ok(stripped.includes('docs/architecture/invariants.md'));
  assert.ok(stripped.includes('После блока.'));
  assert.ok(!stripped.includes('crates/nonexistent/lib.rs'));
});

test('existsExactCase: ловит несовпадение регистра даже на Windows', () => {
  const repo = makeTempRepo();
  try {
    assert.equal(existsExactCase(repo, 'docs/architecture/invariants.md'), true);
    assert.equal(existsExactCase(repo, 'docs/architecture/INVARIANTS.md'), false);
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});

test('validateDocsBudget: позитивный сценарий на валидном репозитории с навыком и references/', () => {
  const repo = makeTempRepo();
  try {
    const skillDir = path.join(repo, '.agents/skills/good-skill');
    fs.mkdirSync(path.join(skillDir, 'references'), { recursive: true });
    fs.mkdirSync(path.join(repo, 'docs/gotchas'), { recursive: true });
    fs.writeFileSync(
      path.join(skillDir, 'SKILL.md'),
      '---\nname: good-skill\ndescription: "Короткое точное описание навыка."\n---\nСм. `references/guide.md` и `docs/architecture/invariants.md`.\n',
      'utf8',
    );
    fs.writeFileSync(path.join(skillDir, 'references/guide.md'), '# Справочник\nСм. `docs/process/workflow.md`.\n', 'utf8');
    fs.writeFileSync(path.join(repo, 'docs/gotchas/host.md'), '# Ловушки\nСм. `AGENTS.md`.\n', 'utf8');

    const res = validateDocsBudget(repo);
    assert.equal(res.ok, true, res.failures.join('\n'));
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});

test('validateDocsBudget: ловит ошибки навыков, регистр skill.md, пробелы в description и ../references/', () => {
  const repo = makeTempRepo();
  try {
    const skillDir = path.join(repo, '.agents/skills/my-skill');
    fs.mkdirSync(path.join(skillDir, 'references/nested'), { recursive: true });
    fs.writeFileSync(
      path.join(skillDir, 'SKILL.md'),
      [
        '---',
        'name: wrong-name',
        'description: "   "',
        '---',
        'См. `references/missing.md`, `docs/architecture/INVARIANTS.md` и `docs/gotchas/<area>.md`.',
        '```rust',
        '// Пример в код-блоке `crates/does-not-exist/src/lib.rs` не должен давать ошибку',
        '```',
      ].join('\n'),
      'utf8',
    );
    fs.writeFileSync(
      path.join(skillDir, 'references/a.md'),
      `Ссылка на [другой](../references/b.md) и \`${'.agents/skills/my-skill/references/c.md'}\`.\n${'z'.repeat(16_000)}`,
      'utf8',
    );
    // Файл с неверным регистром имени skill.md должен быть отклонён.
    const badCaseDir = path.join(repo, '.agents/skills/bad-case');
    fs.mkdirSync(badCaseDir, { recursive: true });
    fs.writeFileSync(path.join(badCaseDir, 'skill.md'), '---\nname: bad-case\ndescription: "ok"\n---\n', 'utf8');

    const res = validateDocsBudget(repo);
    assert.equal(res.ok, false);
    const joined = res.failures.join('\n');
    assert.match(joined, /frontmatter name \(wrong-name\) != имени папки \(my-skill\)/);
    assert.match(joined, /отсутствует непустой description/);
    assert.match(joined, /references\/missing\.md/);
    assert.match(joined, /docs\/architecture\/INVARIANTS\.md/);
    assert.match(joined, /запрещены подкаталоги внутри references/);
    assert.match(joined, /references\/\*\.md ≤ 15 КБ/);
    assert.match(joined, /запрещена ссылка на другой файл references\/ \(\.\.\/references\/b\.md/);
    assert.match(joined, /запрещена ссылка на другой файл references\/ \(\.agents\/skills\/my-skill\/references\/c\.md/);
    assert.match(joined, /bad-case: отсутствует файл SKILL\.md/);
    assert.doesNotMatch(joined, /crates\/does-not-exist/);
    assert.doesNotMatch(joined, /<area>/);
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});

test('validateDocsBudget: отклоняет > MAX_SKILLS_COUNT (8) и description > 400 символов', () => {
  const repo = makeTempRepo();
  try {
    for (let i = 1; i <= 9; i += 1) {
      const dir = path.join(repo, `.agents/skills/skill-${i}`);
      fs.mkdirSync(dir, { recursive: true });
      const desc = i === 1 ? 'д'.repeat(405) : 'Короткое описание.';
      fs.writeFileSync(path.join(dir, 'SKILL.md'), `---\nname: skill-${i}\ndescription: "${desc}"\n---\n# Body\n`, 'utf8');
    }
    const res = validateDocsBudget(repo);
    assert.equal(res.ok, false);
    const joined = res.failures.join('\n');
    assert.match(joined, /\.agents\/skills: 9 > 8/);
    assert.match(joined, /skill-1\/SKILL\.md: description 405 > 400 символов/);
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});
