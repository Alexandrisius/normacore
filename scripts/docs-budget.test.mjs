/**
 * Автоматические тесты стража документации и памяти NormaCore (scripts/docs-budget.mjs).
 * Покрывают YAML frontmatter (block scalars, BOM, кавычки, пустые поля), fenced-блоки,
 * регистрочувствительность путей на Windows и 1-уровневую глубину references/.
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

test('parseFrontmatter: обрабатывает BOM, экранированные кавычки и block scalars (> / |-)', () => {
  const withBomAndEscapes = `\uFEFF---\nname: sample\ndescription: "Текст с \\"кавычками\\" внутри"\n---\n# Body`;
  const fm1 = parseFrontmatter(withBomAndEscapes);
  assert.equal(fm1.name, 'sample');
  assert.equal(fm1.description, 'Текст с "кавычками" внутри');

  const folded = `---\nname: sample\ndescription: >-\n  Первая строка\n  ${'x'.repeat(410)}\n---\n`;
  const fm2 = parseFrontmatter(folded);
  assert.ok(fm2.description.length > 400, 'folded scalar должен возвращать полную длину, а не ">"');

  const literal = `---\nname: sample\ndescription: |-\n  Строка A\n  Строка B\n---\n`;
  const fm3 = parseFrontmatter(literal);
  assert.equal(fm3.description, 'Строка A\nСтрока B');

  const multilineIndented = `---\nname: sample\ndescription:\n  часть 1\n  часть 2\n---\n`;
  const fm4 = parseFrontmatter(multilineIndented);
  assert.equal(fm4.description, 'часть 1 часть 2');

  const emptyField = `---\nname: sample\ndescription:\nmodel: inherit\n---\n`;
  const fm5 = parseFrontmatter(emptyField);
  assert.equal(fm5.description, null, 'пустой description не должен съедать следующий ключ');
});

test('stripFencedCodeBlocks: вырезает примеры кода и сохраняет основной текст', () => {
  const md = 'Живая ссылка `docs/ok.md`.\n```md\nФейк `crates/nonexistent/lib.rs`\n```\nПосле блока.';
  const stripped = stripFencedCodeBlocks(md);
  assert.ok(stripped.includes('docs/ok.md'));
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

test('validateDocsBudget: ловит ошибки навыков, references/ глубину, размер и мёртвые пути', () => {
  const repo = makeTempRepo();
  try {
    const skillDir = path.join(repo, '.agents/skills/my-skill');
    fs.mkdirSync(path.join(skillDir, 'references/nested'), { recursive: true });
    fs.writeFileSync(
      path.join(skillDir, 'SKILL.md'),
      [
        '---',
        'name: wrong-name',
        `description: >`,
        `  ${'а'.repeat(420)}`,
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
      `Ссылка на [другой файл](b.md) и нормальная ссылка на [док](../../../docs/architecture/invariants.md).\n${'z'.repeat(16_000)}`,
      'utf8',
    );

    const res = validateDocsBudget(repo);
    assert.equal(res.ok, false);
    const joined = res.failures.join('\n');
    assert.match(joined, /frontmatter name \(wrong-name\) != имени папки \(my-skill\)/);
    assert.match(joined, /description .* > 400 символов/);
    assert.match(joined, /references\/missing\.md/);
    assert.match(joined, /docs\/architecture\/INVARIANTS\.md/);
    assert.match(joined, /запрещены подкаталоги внутри references/);
    assert.match(joined, /references\/\*\.md ≤ 15 КБ/);
    assert.match(joined, /запрещена ссылка на другой файл references\/ \(b\.md/);
    assert.doesNotMatch(joined, /crates\/does-not-exist/);
    assert.doesNotMatch(joined, /<area>/);
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});
