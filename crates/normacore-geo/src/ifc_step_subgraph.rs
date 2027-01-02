//! Извлечение минимального самодостаточного `STEP`-подграфа для внешнего перетесселятора Tier C.

use std::collections::{HashMap, VecDeque};
use std::hash::BuildHasher;
use std::sync::Arc;

use ifc_lite_core::step_encoding::step_string_literal_end;
use ifc_lite_core::{ColumnarEntityIndex, declared_schema_bounded};

use crate::types::GeoError;

/// Абстракция поиска байтового среза `(start, end)` `STEP`-сущности по `#id`.
/// Поддерживает `HashMap` (`SipHash`) и компактный `ColumnarEntityIndex` без `FxHashMap`/`HashDoS`.
pub trait StepSpanLookup {
    /// Возвращает байтовый срез `(start, end)` для `step_id`, если сущность присутствует.
    fn span_of(&self, step_id: u32) -> Option<(usize, usize)>;
}

impl<S: BuildHasher> StepSpanLookup for HashMap<u32, (usize, usize), S> {
    fn span_of(&self, step_id: u32) -> Option<(usize, usize)> {
        self.get(&step_id).copied()
    }
}

impl StepSpanLookup for ColumnarEntityIndex {
    fn span_of(&self, step_id: u32) -> Option<(usize, usize)> {
        self.lookup(step_id)
    }
}

impl<T: StepSpanLookup + ?Sized> StepSpanLookup for &T {
    fn span_of(&self, step_id: u32) -> Option<(usize, usize)> {
        (**self).span_of(step_id)
    }
}

impl<T: StepSpanLookup + ?Sized> StepSpanLookup for Arc<T> {
    fn span_of(&self, step_id: u32) -> Option<(usize, usize)> {
        (**self).span_of(step_id)
    }
}

/// Верхняя граница сканирования секции `HEADER` при определении `FILE_SCHEMA` (8 КБ).
const MAX_HEADER_SCAN_BYTES: usize = 8 * 1024;
/// Белый список допустимых канонических имён схем `IFC` для заголовка `FILE_SCHEMA`.
const ALLOWED_SCHEMAS: [&str; 7] = [
    "IFC2X3",
    "IFC4X3_ADD2",
    "IFC4X3_ADD1",
    "IFC4X3",
    "IFC4X2",
    "IFC4X1",
    "IFC4",
];
/// Префикс заголовка минимального `ISO-10303-21` файла до имени схемы в `FILE_SCHEMA`.
const STEP_HEADER_PREFIX: &[u8] = b"ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('NormaCore Tier C subgraph'),'2;1');\nFILE_NAME('subgraph.ifc','2026-01-01T00:00:00',(''),(''),'NormaCore','','');\nFILE_SCHEMA(('";
/// Суффикс заголовка минимального `ISO-10303-21` файла после имени схемы в `FILE_SCHEMA`.
const STEP_HEADER_SUFFIX: &[u8] = b"'));\nENDSEC;\nDATA;\n";
/// Завершающая секция минимального `ISO-10303-21` файла.
const STEP_FOOTER: &[u8] = b"ENDSEC;\nEND-ISO-10303-21;\n";

/// Состояние `BFS`-обхода при сборке минимального `STEP`-подграфа с контролем бюджета.
struct SubgraphBfs<'a, L: StepSpanLookup + ?Sized> {
    /// Исходные байты `IFC`-файла.
    content: &'a [u8],
    /// Источник байтовых срезов всех `STEP`-сущностей `step_id -> (start, end)`.
    spans: &'a L,
    /// Кэш проверенных байтовых срезов `(start, end)` включённых `STEP`-сущностей (1 вызов `span_of`).
    visited: HashMap<u32, (usize, usize)>,
    /// Очередь проверенных срезов для обхода транзитивных `#id`-ссылок без повторных поисков.
    queue: VecDeque<(usize, usize)>,
    /// Накопленная оценка размера итогового буфера в байтах.
    est_bytes: usize,
    /// Жёсткий лимит размера итогового `STEP`-подграфа в байтах.
    max_bytes: usize,
}

impl<L: StepSpanLookup + ?Sized> SubgraphBfs<'_, L> {
    /// Добавляет `STEP`-сущность в очередь `BFS`, однократно валидируя срез и лимит `max_bytes`.
    fn push_step_ref(&mut self, step_id: u32) -> Result<(), GeoError> {
        if self.visited.contains_key(&step_id) {
            return Ok(());
        }
        let Some((start, end)) = self.spans.span_of(step_id) else {
            return Ok(());
        };
        if start > end || end > self.content.len() {
            return Err(GeoError::InvalidGeometry("некорректный срез STEP-записи"));
        }
        let record_len = self.content[start..end].trim_ascii_end().len();
        self.est_bytes = self.est_bytes.saturating_add(record_len.saturating_add(1));
        if self.est_bytes > self.max_bytes {
            return Err(GeoError::BudgetExceeded("STEP-подграф превышает max_bytes"));
        }
        self.visited.insert(step_id, (start, end));
        self.queue.push_back((start, end));
        Ok(())
    }
}

/// Определяет каноническую схему `IFC` из секции `HEADER` (до `ENDSEC;` или первых 8 КБ)
/// по строгому белому списку; при отсутствии или неизвестном значении возвращает `"IFC4"`.
#[must_use]
pub(crate) fn detect_file_schema(content: &[u8]) -> &'static str {
    let header_window = &content[..content.len().min(MAX_HEADER_SCAN_BYTES)];
    let Some(raw_schema) = declared_schema_bounded(header_window) else {
        return "IFC4";
    };
    let trimmed = raw_schema.trim();
    for canonical in ALLOWED_SCHEMAS {
        if trimmed.eq_ignore_ascii_case(canonical) {
            return canonical;
        }
    }
    "IFC4"
}

/// Посещает все `#digits`-ссылки внутри сырой `STEP`-записи, пропуская `'...'` и `/* ... */`.
fn visit_step_refs(
    rec: &[u8],
    mut on_ref: impl FnMut(u32) -> Result<(), GeoError>,
) -> Result<(), GeoError> {
    let (mut pos, len) = (0usize, rec.len());
    while pos < len {
        match rec[pos] {
            b'\'' => {
                pos = step_string_literal_end(rec, pos).unwrap_or(len);
            }
            b'/' if rec.get(pos + 1) == Some(&b'*') => {
                pos += 2;
                while pos + 1 < len && !(rec[pos] == b'*' && rec[pos + 1] == b'/') {
                    pos += 1;
                }
                pos = (pos + 2).min(len);
            }
            b'#' => {
                let start = pos + 1;
                pos = start;
                while pos < len && rec[pos].is_ascii_digit() {
                    pos += 1;
                }
                if let Ok(digits) = std::str::from_utf8(&rec[start..pos])
                    && let Ok(ref_id) = digits.parse::<u32>()
                    && ref_id > 0
                {
                    on_ref(ref_id)?;
                }
            }
            _ => pos += 1,
        }
    }
    Ok(())
}

/// Извлекает минимальный валидный `ISO-10303-21` `STEP`-подграф для продукта `root_product_id`
/// и контекста `project_id` с жёстким контролем бюджета `max_bytes`.
pub fn extract_minimal_step_subgraph<L: StepSpanLookup + ?Sized>(
    content: &[u8],
    root_product_id: u32,
    project_id: Option<u32>,
    spans: &L,
    max_bytes: usize,
) -> Result<Arc<[u8]>, GeoError> {
    let schema = detect_file_schema(content);
    let header_len = STEP_HEADER_PREFIX
        .len()
        .saturating_add(schema.len())
        .saturating_add(STEP_HEADER_SUFFIX.len());
    let base_bytes = header_len.saturating_add(STEP_FOOTER.len());
    if base_bytes > max_bytes {
        return Err(GeoError::BudgetExceeded(
            "лимит max_bytes меньше заголовка STEP",
        ));
    }
    let mut bfs = SubgraphBfs {
        content,
        spans,
        visited: HashMap::new(),
        queue: VecDeque::new(),
        est_bytes: base_bytes,
        max_bytes,
    };
    bfs.push_step_ref(root_product_id)?;
    if !bfs.visited.contains_key(&root_product_id) {
        return Err(GeoError::InvalidGeometry(
            "root_product_id отсутствует в spans",
        ));
    }
    if let Some(pid) = project_id {
        bfs.push_step_ref(pid)?;
    }
    while let Some((start, end)) = bfs.queue.pop_front() {
        visit_step_refs(&content[start..end], |ref_id| bfs.push_step_ref(ref_id))?;
    }
    let mut records: Vec<(u32, (usize, usize))> = bfs.visited.into_iter().collect();
    records.sort_unstable_by_key(|&(id, _)| id);
    let mut out = Vec::with_capacity(bfs.est_bytes);
    out.extend_from_slice(STEP_HEADER_PREFIX);
    out.extend_from_slice(schema.as_bytes());
    out.extend_from_slice(STEP_HEADER_SUFFIX);
    for (_, (start, end)) in records {
        out.extend_from_slice(content[start..end].trim_ascii_end());
        out.push(b'\n');
    }
    out.extend_from_slice(STEP_FOOTER);
    if out.len() > max_bytes {
        return Err(GeoError::BudgetExceeded("STEP-подграф превышает max_bytes"));
    }
    Ok(Arc::from(out))
}
