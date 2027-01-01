//! Плотные `u32`/`u16` идентификаторы мега-BIM и структуры федерации моделей (`ADR-0002`).

use std::collections::HashSet;
use std::fmt;

use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Плотный идентификатор класса в T-Box онтологии (совместим с `RoaringBitmap`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ClassId(pub u32);

/// Плотный идентификатор нормативной роли в T-Box онтологии.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct RoleId(pub u32);

/// Плотный идентификатор определения свойства в T-Box и колонках Sparse CSC.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct PropId(pub u32);

/// Плотный идентификатор определения связи в T-Box онтологии.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct RelationId(pub u32);

/// Плотный идентификатор шарда (отдельного IFC-файла) внутри федерации моделей.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ShardId(pub u16);

/// Плотный сквозной индекс элемента внутри объединённой федерации (`0..total_entities`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct EntityId(pub u32);

/// Идентификатор интернированной строки для горячих структур A-Box и VM.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct StringId(pub u32);

/// Стабильный составной ключ элемента внутри федерации: шард и плотный локальный сдвиг.
///
/// Между `EntityId` и `GlobalEntityKey` в `ModelFederation` поддерживается строгая биекция.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct GlobalEntityKey {
    /// Идентификатор шарда (IFC-файла).
    pub shard_id: ShardId,
    /// Плотный локальный индекс элемента внутри шарда (`0..shard.entity_count`).
    pub local_offset: u32,
}

impl fmt::Display for GlobalEntityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "shard#{}:{}", self.shard_id.0, self.local_offset)
    }
}

/// Инженерный раздел (дисциплина) IFC-шарда внутри федеративной BIM-модели.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FederationDiscipline {
    /// Архитектурные решения (АР).
    Architecture,
    /// Конструктивные решения (КР/КЖ/КМ).
    Structure,
    /// Отопление, вентиляция и кондиционирование (ОВ).
    Hvac,
    /// Водоснабжение и канализация (ВК).
    Plumbing,
    /// Силовое электрооборудование и освещение (ЭОМ).
    Electrical,
    /// Слаботочные системы и автоматика (СС/АК).
    LowCurrent,
    /// Пожарная безопасность, АУПТ, АПС, ДУ (ПБ/АПТ).
    FireProtection,
    /// Генеральный план и наружные сети (ГП).
    Site,
    /// Иная дисциплина.
    Other(String),
}

/// Версия схемы IFC исходного шарда.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IfcSchemaVersion {
    /// IFC 2x3 TC1.
    Ifc2x3,
    /// IFC 4 ADD2 TC1.
    Ifc4,
    /// IFC 4.3 ADD2.
    Ifc4x3,
    /// Неизвестная или нестандартная схема.
    Unknown,
}

/// Ошибки построения, десериализации и координатных преобразований федерации моделей.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FederationError {
    /// Переданы неконечные координаты (`NaN` или `Inf`) в Fail-Closed расчёте.
    #[error("неконечные 3D-координаты (NaN/Inf) недопустимы в федерации моделей")]
    NonFiniteCoordinates,
    /// Шард с таким именем уже зарегистрирован в федерации.
    #[error("шард с именем `{0}` уже существует в федерации")]
    DuplicateShardName(String),
    /// Исчерпан лимит шардов (`u16::MAX`).
    #[error("превышен максимальный лимит шардов федерации (u16::MAX)")]
    ShardLimitExceeded,
    /// Суммарное число элементов переполняет `u32`.
    #[error("суммарное число элементов федерации переполняет u32")]
    EntityCountOverflow,
    /// Запрошен несуществующий шард или выход локального сдвига за границы шарда.
    #[error("ключ элемента {0} выходит за границы зарегистрированных шардов")]
    EntityKeyOutOfBounds(GlobalEntityKey),
    /// Нарушен структурный инвариант шардов или `total_entities` при десериализации снапшота.
    #[error("нарушен структурный инвариант федерации: {0}")]
    InconsistentSnapshot(&'static str),
}

/// Параметры регистрации нового шарда в федерации.
#[derive(Debug, Clone, PartialEq)]
pub struct ShardRegistration {
    /// Уникальное имя шарда внутри федерации (например, `AR_Sec1`).
    pub name: String,
    /// Инженерная дисциплина шарда.
    pub discipline: FederationDiscipline,
    /// Версия схемы IFC.
    pub source_schema: IfcSchemaVersion,
    /// Контрольная сумма `xxh3` исходного файла шарда.
    pub content_hash_xxh3: u64,
    /// Количество плотно проиндексированных элементов в шарде.
    pub entity_count: u32,
    /// Сдвиг собственного начала координат шарда относительно `federation_origin` (в метрах, `f64`).
    pub local_origin_offset: DVec3,
}

/// Описание одного проиндексированного IFC-шарда в составе федерации (`ADR-0002`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelShard {
    /// Плотный идентификатор шарда в федерации.
    pub id: ShardId,
    /// Уникальное имя шарда.
    pub name: String,
    /// Инженерная дисциплина.
    pub discipline: FederationDiscipline,
    /// Версия схемы IFC.
    pub source_schema: IfcSchemaVersion,
    /// Хеш содержимого шарда (`xxh3`) для инкрементального `ModelDiff`.
    pub content_hash_xxh3: u64,
    /// Начальный сквозной `EntityId` элементов этого шарда.
    pub entity_offset: u32,
    /// Количество элементов в шарде.
    pub entity_count: u32,
    /// Сдвиг начала координат шарда относительно единого `federation_origin` (`f64`, метры).
    #[schemars(with = "[f64; 3]")]
    pub local_origin_offset: DVec3,
}

impl ModelShard {
    /// Возвращает конечный (не включительный) сквозной индекс элементов шарда.
    #[must_use]
    pub const fn entity_end(&self) -> u32 {
        self.entity_offset.saturating_add(self.entity_count)
    }

    /// Проверяет, принадлежит ли сквозной `EntityId` данному шарду.
    #[must_use]
    pub const fn contains_entity(&self, entity_id: EntityId) -> bool {
        entity_id.0 >= self.entity_offset && entity_id.0 < self.entity_end()
    }
}

/// Непроверенный DTO-снапшот для валидирующей десериализации `ModelFederation`.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "ModelFederation")]
struct RawModelFederation {
    /// Внешний идентификатор федерации (проекта/ревизии).
    federation_id: String,
    /// Единая базовая точка сдвига всех координат федерации (метры, `f64`).
    #[schemars(with = "[f64; 3]")]
    federation_origin: DVec3,
    /// Зарегистрированные шарды в порядке возрастания `ShardId` и `entity_offset`.
    shards: Vec<ModelShard>,
    /// Суммарное число элементов во всех шардах федерации.
    total_entities: u32,
}

/// Федерация нескольких IFC-шардов с единым `federation_origin: DVec3` (`f64`, инвариант I8).
///
/// Все структурные инварианты (конечность `federation_origin` и `local_origin_offset`,
/// плотная нумерация `ShardId(0..n)`, уникальность имён, смежность `entity_offset` без
/// переполнения `u32` и равенство `total_entities`) гарантируются при создании и десериализации.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawModelFederation")]
pub struct ModelFederation {
    /// Внешний идентификатор федерации (проекта/ревизии).
    pub federation_id: String,
    /// Единая базовая точка сдвига всех координат федерации (метры, `f64`).
    #[schemars(with = "[f64; 3]")]
    federation_origin: DVec3,
    /// Зарегистрированные шарды в порядке возрастания `ShardId` и `entity_offset`.
    shards: Vec<ModelShard>,
    /// Суммарное число элементов во всех шардах федерации.
    total_entities: u32,
}

impl TryFrom<RawModelFederation> for ModelFederation {
    type Error = FederationError;

    fn try_from(raw: RawModelFederation) -> Result<Self, Self::Error> {
        if !raw.federation_origin.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        if raw.shards.len() > usize::from(u16::MAX) + 1 {
            return Err(FederationError::ShardLimitExceeded);
        }

        let mut seen_names = HashSet::with_capacity(raw.shards.len());
        let mut running_offset = 0u32;

        for (idx, shard) in raw.shards.iter().enumerate() {
            let expected_id =
                u16::try_from(idx).map_err(|_| FederationError::ShardLimitExceeded)?;
            if shard.id != ShardId(expected_id) {
                return Err(FederationError::InconsistentSnapshot(
                    "несогласованный ShardId относительно позиции шарда",
                ));
            }
            if !shard.local_origin_offset.is_finite() {
                return Err(FederationError::NonFiniteCoordinates);
            }
            if !seen_names.insert(shard.name.as_str()) {
                return Err(FederationError::DuplicateShardName(shard.name.clone()));
            }
            if shard.entity_offset != running_offset {
                return Err(FederationError::InconsistentSnapshot(
                    "нарушена смежность entity_offset между шардами",
                ));
            }
            running_offset = running_offset
                .checked_add(shard.entity_count)
                .ok_or(FederationError::EntityCountOverflow)?;
        }

        if raw.total_entities != running_offset {
            return Err(FederationError::InconsistentSnapshot(
                "total_entities не совпадает с суммой элементов шардов",
            ));
        }

        Ok(Self {
            federation_id: raw.federation_id,
            federation_origin: raw.federation_origin,
            shards: raw.shards,
            total_entities: raw.total_entities,
        })
    }
}

impl ModelFederation {
    /// Создаёт пустую федерацию с проверкой конечности `federation_origin` (Fail-Closed).
    pub fn new(
        federation_id: impl Into<String>,
        federation_origin: DVec3,
    ) -> Result<Self, FederationError> {
        if !federation_origin.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        Ok(Self {
            federation_id: federation_id.into(),
            federation_origin,
            shards: Vec::new(),
            total_entities: 0,
        })
    }

    /// Возвращает неизменяемую единую базовую точку сдвига федерации (`f64`, метры).
    #[must_use]
    pub const fn federation_origin(&self) -> DVec3 {
        self.federation_origin
    }

    /// Регистрирует новый шард и выделяет ему смежный диапазон сквозных `EntityId`.
    pub fn register_shard(&mut self, reg: ShardRegistration) -> Result<ShardId, FederationError> {
        if !reg.local_origin_offset.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        if self.shards.iter().any(|s| s.name == reg.name) {
            return Err(FederationError::DuplicateShardName(reg.name));
        }
        let shard_idx =
            u16::try_from(self.shards.len()).map_err(|_| FederationError::ShardLimitExceeded)?;
        let new_total = self
            .total_entities
            .checked_add(reg.entity_count)
            .ok_or(FederationError::EntityCountOverflow)?;

        let id = ShardId(shard_idx);
        let shard = ModelShard {
            id,
            name: reg.name,
            discipline: reg.discipline,
            source_schema: reg.source_schema,
            content_hash_xxh3: reg.content_hash_xxh3,
            entity_offset: self.total_entities,
            entity_count: reg.entity_count,
            local_origin_offset: reg.local_origin_offset,
        };
        self.shards.push(shard);
        self.total_entities = new_total;
        Ok(id)
    }

    /// Возвращает срез всех зарегистрированных шардов федерации.
    #[must_use]
    pub fn shards(&self) -> &[ModelShard] {
        &self.shards
    }

    /// Возвращает шард по его `ShardId`.
    #[must_use]
    pub fn shard(&self, id: ShardId) -> Option<&ModelShard> {
        self.shards.get(usize::from(id.0))
    }

    /// Возвращает суммарное число элементов в федерации.
    #[must_use]
    pub const fn total_entities(&self) -> u32 {
        self.total_entities
    }

    /// Переводит сквозной `EntityId` в составной ключ `GlobalEntityKey` за $O(\log S)$.
    #[must_use]
    pub fn to_global_key(&self, entity_id: EntityId) -> Option<GlobalEntityKey> {
        if entity_id.0 >= self.total_entities {
            return None;
        }
        // Ищем последний шард с `entity_offset <= entity_id.0`, пропуская пустые шарды.
        let pos = self
            .shards
            .partition_point(|s| s.entity_offset <= entity_id.0);
        let mut idx = pos.checked_sub(1)?;
        while self.shards[idx].entity_count == 0 {
            idx = idx.checked_sub(1)?;
        }
        let shard = &self.shards[idx];
        let local_offset = entity_id.0.checked_sub(shard.entity_offset)?;
        if local_offset < shard.entity_count {
            Some(GlobalEntityKey {
                shard_id: shard.id,
                local_offset,
            })
        } else {
            None
        }
    }

    /// Переводит составной ключ `GlobalEntityKey` в сквозной `EntityId` за $O(1)$.
    pub fn to_entity_id(&self, key: GlobalEntityKey) -> Result<EntityId, FederationError> {
        let shard = self
            .shard(key.shard_id)
            .ok_or(FederationError::EntityKeyOutOfBounds(key))?;
        if key.local_offset >= shard.entity_count {
            return Err(FederationError::EntityKeyOutOfBounds(key));
        }
        let entity_idx = shard
            .entity_offset
            .checked_add(key.local_offset)
            .ok_or(FederationError::EntityKeyOutOfBounds(key))?;
        Ok(EntityId(entity_idx))
    }

    /// Переводит мировые госкоординаты (`f64`, метры) в локальную систему федерации.
    pub fn world_to_local(&self, world: DVec3) -> Result<DVec3, FederationError> {
        if !world.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        let local = world - self.federation_origin;
        if !local.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        Ok(local)
    }

    /// Переводит локальные координаты федерации (`f64`, метры) обратно в мировые госкоординаты.
    pub fn local_to_world(&self, local: DVec3) -> Result<DVec3, FederationError> {
        if !local.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        let world = local + self.federation_origin;
        if !world.is_finite() {
            return Err(FederationError::NonFiniteCoordinates);
        }
        Ok(world)
    }
}
