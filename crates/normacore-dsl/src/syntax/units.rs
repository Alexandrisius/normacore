//! Биективный словарь единиц СИ (53), физических размерностей (24), 3D-предикатов (10)
//! и полей контекстов `ProjectContext`/`SiteContext` для парсера, форматтера и CNL.

use normacore_core::{PhysicalQuantity as Pq, UnitOfMeasure as Uom};

use crate::ir::{ProjectContextField as Pcf, SiteContextField as Scf, SpatialPredicateKind as Spk};

/// Полная таблица всех 53 единиц СИ: `(UnitOfMeasure, DSL-код, русская метка CNL)`.
pub(crate) const UNIT_TABLE: &[(Uom, &str, &str)] = &[
    // Составные и длинные коды идут первыми для жадного префиксного разбора в лексере.
    (Uom::SquareMeterKelvinPerWatt, "m2K_W", "(м²·К)/Вт"),
    (Uom::WattPerSquareMeterKelvin, "W_m2K", "Вт/(м²·К)"),
    (Uom::WattPerMeterKelvin, "W_mK", "Вт/(м·К)"),
    (Uom::PersonPerSquareMeter, "ppl_m2", "чел/м²"),
    (Uom::KgPerCubicMeter, "kg_m3", "кг/м³"),
    (Uom::CubicMeterPerSecond, "m3_s", "м³/с"),
    (Uom::CubicMeterPerHour, "m3_h", "м³/ч"),
    (Uom::MeterPerMinute, "m_min", "м/мин"),
    (Uom::MeterPerSecond, "m_s", "м/с"),
    (Uom::LiterPerSecond, "L_s", "л/с"),
    (Uom::KilowattHour, "kWh", "кВт·ч"),
    (Uom::SquareMillimeter, "mm2", "мм²"),
    (Uom::SquareCentimeter, "cm2", "см²"),
    (Uom::CubicMillimeter, "mm3", "мм³"),
    (Uom::ArcMinute, "arcmin", "′"),
    (Uom::ArcSecond, "arcsec", "″"),
    (Uom::Permille, "permille", "‰"),
    (Uom::Ratio, "ratio", "ед."),
    (Uom::Grad, "grad", "град"),
    (Uom::Turn, "turn", "об."),
    (Uom::Megapascal, "MPa", "МПа"),
    (Uom::Kilopascal, "kPa", "кПа"),
    (Uom::Bar, "bar", "бар"),
    (Uom::Minute, "min", "мин"),
    (Uom::Degree, "deg", "°"),
    (Uom::Piece, "pcs", "шт."),
    (Uom::Kilonewton, "kN", "кН"),
    (Uom::Kilowatt, "kW", "кВт"),
    (Uom::Pascal, "Pa", "Па"),
    (Uom::KelvinDelta, "dK", "ΔК"),
    (Uom::CelsiusDelta, "dC", "Δ°C"),
    (Uom::Decibel, "dB", "дБ"),
    (Uom::Lux, "lx", "лк"),
    (Uom::Millimeter, "mm", "мм"),
    (Uom::Centimeter, "cm", "см"),
    (Uom::Kilometer, "km", "км"),
    (Uom::SquareMeter, "m2", "м²"),
    (Uom::CubicMeter, "m3", "м³"),
    (Uom::Hectare, "ha", "га"),
    (Uom::Kilogram, "kg", "кг"),
    (Uom::Percent, "%", "%"),
    (Uom::Meter, "m", "м"),
    (Uom::Liter, "L", "л"),
    (Uom::Gram, "g", "г"),
    (Uom::Tonne, "t", "т"),
    (Uom::Second, "s", "с"),
    (Uom::Hour, "h", "ч"),
    (Uom::Kelvin, "K", "К"),
    (Uom::Celsius, "C", "°C"),
    (Uom::Fahrenheit, "F", "°F"),
    (Uom::Newton, "N", "Н"),
    (Uom::Watt, "W", "Вт"),
    (Uom::Joule, "J", "Дж"),
];

/// Возвращает канонический DSL-код единицы измерения `UnitOfMeasure`.
#[must_use]
pub(crate) const fn unit_dsl_code(u: Uom) -> &'static str {
    match u {
        Uom::Ratio => "ratio",
        Uom::Percent => "%",
        Uom::Permille => "permille",
        Uom::Meter => "m",
        Uom::Millimeter => "mm",
        Uom::Centimeter => "cm",
        Uom::Kilometer => "km",
        Uom::SquareMeter => "m2",
        Uom::SquareMillimeter => "mm2",
        Uom::SquareCentimeter => "cm2",
        Uom::Hectare => "ha",
        Uom::CubicMeter => "m3",
        Uom::CubicMillimeter => "mm3",
        Uom::Liter => "L",
        Uom::Degree => "deg",
        Uom::ArcMinute => "arcmin",
        Uom::ArcSecond => "arcsec",
        Uom::Grad => "grad",
        Uom::Turn => "turn",
        Uom::Kilogram => "kg",
        Uom::Gram => "g",
        Uom::Tonne => "t",
        Uom::KgPerCubicMeter => "kg_m3",
        Uom::Second => "s",
        Uom::Minute => "min",
        Uom::Hour => "h",
        Uom::MeterPerSecond => "m_s",
        Uom::MeterPerMinute => "m_min",
        Uom::CubicMeterPerSecond => "m3_s",
        Uom::CubicMeterPerHour => "m3_h",
        Uom::LiterPerSecond => "L_s",
        Uom::Kelvin => "K",
        Uom::Celsius => "C",
        Uom::Fahrenheit => "F",
        Uom::KelvinDelta => "dK",
        Uom::CelsiusDelta => "dC",
        Uom::Pascal => "Pa",
        Uom::Kilopascal => "kPa",
        Uom::Megapascal => "MPa",
        Uom::Bar => "bar",
        Uom::Newton => "N",
        Uom::Kilonewton => "kN",
        Uom::Watt => "W",
        Uom::Kilowatt => "kW",
        Uom::Joule => "J",
        Uom::KilowattHour => "kWh",
        Uom::WattPerMeterKelvin => "W_mK",
        Uom::WattPerSquareMeterKelvin => "W_m2K",
        Uom::SquareMeterKelvinPerWatt => "m2K_W",
        Uom::Lux => "lx",
        Uom::Decibel => "dB",
        Uom::PersonPerSquareMeter => "ppl_m2",
        Uom::Piece => "pcs",
    }
}

/// Возвращает русскую отображаемую единицу измерения для CNL.
#[must_use]
pub(crate) const fn unit_cnl_ru(u: Uom) -> &'static str {
    match u {
        Uom::Ratio => "ед.",
        Uom::Percent => "%",
        Uom::Permille => "‰",
        Uom::Meter => "м",
        Uom::Millimeter => "мм",
        Uom::Centimeter => "см",
        Uom::Kilometer => "км",
        Uom::SquareMeter => "м²",
        Uom::SquareMillimeter => "мм²",
        Uom::SquareCentimeter => "см²",
        Uom::Hectare => "га",
        Uom::CubicMeter => "м³",
        Uom::CubicMillimeter => "мм³",
        Uom::Liter => "л",
        Uom::Degree => "°",
        Uom::ArcMinute => "′",
        Uom::ArcSecond => "″",
        Uom::Grad => "град",
        Uom::Turn => "об.",
        Uom::Kilogram => "кг",
        Uom::Gram => "г",
        Uom::Tonne => "т",
        Uom::KgPerCubicMeter => "кг/м³",
        Uom::Second => "с",
        Uom::Minute => "мин",
        Uom::Hour => "ч",
        Uom::MeterPerSecond => "м/с",
        Uom::MeterPerMinute => "м/мин",
        Uom::CubicMeterPerSecond => "м³/с",
        Uom::CubicMeterPerHour => "м³/ч",
        Uom::LiterPerSecond => "л/с",
        Uom::Kelvin => "К",
        Uom::Celsius => "°C",
        Uom::Fahrenheit => "°F",
        Uom::KelvinDelta => "ΔК",
        Uom::CelsiusDelta => "Δ°C",
        Uom::Pascal => "Па",
        Uom::Kilopascal => "кПа",
        Uom::Megapascal => "МПа",
        Uom::Bar => "бар",
        Uom::Newton => "Н",
        Uom::Kilonewton => "кН",
        Uom::Watt => "Вт",
        Uom::Kilowatt => "кВт",
        Uom::Joule => "Дж",
        Uom::KilowattHour => "кВт·ч",
        Uom::WattPerMeterKelvin => "Вт/(м·К)",
        Uom::WattPerSquareMeterKelvin => "Вт/(м²·К)",
        Uom::SquareMeterKelvinPerWatt => "(м²·К)/Вт",
        Uom::Lux => "лк",
        Uom::Decibel => "дБ",
        Uom::PersonPerSquareMeter => "чел/м²",
        Uom::Piece => "шт.",
    }
}

/// Разбирает единицу измерения по её DSL-коду (включая `‰` как синоним `permille`).
#[must_use]
pub(crate) fn parse_unit_code(code: &str) -> Option<Uom> {
    if code == "‰" {
        return Some(Uom::Permille);
    }
    UNIT_TABLE
        .iter()
        .find(|(_, k, _)| *k == code)
        .map(|(u, _, _)| *u)
}

/// Возвращает канонический DSL-код физической размерности `PhysicalQuantity`.
#[must_use]
pub(crate) const fn quantity_dsl_code(q: Pq) -> &'static str {
    match q {
        Pq::Dimensionless => "dimensionless",
        Pq::Slope => "slope",
        Pq::Length => "length",
        Pq::Area => "area",
        Pq::Volume => "volume",
        Pq::Angle => "angle",
        Pq::Mass => "mass",
        Pq::Density => "density",
        Pq::Time => "time",
        Pq::Velocity => "velocity",
        Pq::VolumeFlowRate => "volume_flow_rate",
        Pq::Temperature => "temperature",
        Pq::TemperatureDelta => "temperature_delta",
        Pq::Pressure => "pressure",
        Pq::Force => "force",
        Pq::Power => "power",
        Pq::Energy => "energy",
        Pq::ThermalConductivity => "thermal_conductivity",
        Pq::ThermalTransmittance => "thermal_transmittance",
        Pq::ThermalResistance => "thermal_resistance",
        Pq::Illuminance => "illuminance",
        Pq::SoundLevel => "sound_level",
        Pq::OccupantDensity => "occupant_density",
        Pq::Count => "count",
    }
}

/// Разбирает физическую размерность `PhysicalQuantity` по DSL-коду.
#[must_use]
pub(crate) fn parse_quantity_code(code: &str) -> Option<Pq> {
    match code {
        "dimensionless" => Some(Pq::Dimensionless),
        "slope" => Some(Pq::Slope),
        "length" => Some(Pq::Length),
        "area" => Some(Pq::Area),
        "volume" => Some(Pq::Volume),
        "angle" => Some(Pq::Angle),
        "mass" => Some(Pq::Mass),
        "density" => Some(Pq::Density),
        "time" => Some(Pq::Time),
        "velocity" => Some(Pq::Velocity),
        "volume_flow_rate" => Some(Pq::VolumeFlowRate),
        "temperature" => Some(Pq::Temperature),
        "temperature_delta" => Some(Pq::TemperatureDelta),
        "pressure" => Some(Pq::Pressure),
        "force" => Some(Pq::Force),
        "power" => Some(Pq::Power),
        "energy" => Some(Pq::Energy),
        "thermal_conductivity" => Some(Pq::ThermalConductivity),
        "thermal_transmittance" => Some(Pq::ThermalTransmittance),
        "thermal_resistance" => Some(Pq::ThermalResistance),
        "illuminance" => Some(Pq::Illuminance),
        "sound_level" => Some(Pq::SoundLevel),
        "occupant_density" => Some(Pq::OccupantDensity),
        "count" => Some(Pq::Count),
        _ => None,
    }
}

/// Возвращает DSL-код и русское описание CNL для 3D-предиката `SpatialPredicateKind`.
#[must_use]
pub(crate) const fn spatial_pred_meta(p: Spk) -> (&'static str, &'static str) {
    match p {
        Spk::ClearDistance => ("clear_distance", "расстояние в свету"),
        Spk::CenterlineDistance => ("centerline_distance", "межосевое расстояние"),
        Spk::Intersects => ("intersects", "пересекается с"),
        Spk::TransitThrough => ("transit_through", "проходит транзитом через"),
        Spk::ContainedIn => ("contained_in", "находится внутри"),
        Spk::ClearHeadroom => ("clear_headroom", "свободная высота прохода"),
        Spk::FreeTurningCircle => ("free_turning_circle", "свободная зона разворота"),
        Spk::DoorSwingClearance => ("door_swing_clearance", "свободная зона открывания двери"),
        Spk::EgressPathLength => ("egress_path_length", "длина пути эвакуации"),
        Spk::EgressExitDispersal => ("egress_exit_dispersal", "рассредоточенность выходов"),
    }
}

/// Разбирает `SpatialPredicateKind` по DSL-имени.
#[must_use]
pub(crate) fn parse_spatial_pred(code: &str) -> Option<Spk> {
    match code {
        "clear_distance" => Some(Spk::ClearDistance),
        "centerline_distance" => Some(Spk::CenterlineDistance),
        "intersects" => Some(Spk::Intersects),
        "transit_through" => Some(Spk::TransitThrough),
        "contained_in" => Some(Spk::ContainedIn),
        "clear_headroom" => Some(Spk::ClearHeadroom),
        "free_turning_circle" => Some(Spk::FreeTurningCircle),
        "door_swing_clearance" => Some(Spk::DoorSwingClearance),
        "egress_path_length" => Some(Spk::EgressPathLength),
        "egress_exit_dispersal" => Some(Spk::EgressExitDispersal),
        _ => None,
    }
}

/// Возвращает DSL-код и русское название CNL для поля `ProjectContextField`.
#[must_use]
pub(crate) const fn project_field_meta(f: Pcf) -> (&'static str, &'static str) {
    match f {
        Pcf::Jurisdiction => ("jurisdiction", "юрисдикция проекта"),
        Pcf::ClimateRegion => ("climate_region", "климатический район"),
        Pcf::ClimateParamClass => ("climate_param_class", "класс параметров климата"),
        Pcf::LatitudeDeg => ("latitude_deg", "географическая широта"),
        Pcf::WindRegion => ("wind_region", "ветровой район"),
        Pcf::SnowRegion => ("snow_region", "снеговой район"),
        Pcf::SeismicIntensity => ("seismic_intensity", "сейсмичность площадки"),
        Pcf::DesignStage => ("design_stage", "стадия проектирования"),
        Pcf::LifecycleScope => ("lifecycle_scope", "вид строительства"),
        Pcf::RegulatoryBaselineDate => ("regulatory_baseline_date", "базовая дата нормативов"),
    }
}

/// Разбирает `ProjectContextField` по DSL-имени.
#[must_use]
pub(crate) fn parse_project_field(code: &str) -> Option<Pcf> {
    match code {
        "jurisdiction" => Some(Pcf::Jurisdiction),
        "climate_region" => Some(Pcf::ClimateRegion),
        "climate_param_class" => Some(Pcf::ClimateParamClass),
        "latitude_deg" => Some(Pcf::LatitudeDeg),
        "wind_region" => Some(Pcf::WindRegion),
        "snow_region" => Some(Pcf::SnowRegion),
        "seismic_intensity" => Some(Pcf::SeismicIntensity),
        "design_stage" => Some(Pcf::DesignStage),
        "lifecycle_scope" => Some(Pcf::LifecycleScope),
        "regulatory_baseline_date" => Some(Pcf::RegulatoryBaselineDate),
        _ => None,
    }
}

/// Возвращает DSL-код и русское название CNL для поля `SiteContextField`.
#[must_use]
pub(crate) const fn site_field_meta(f: Scf) -> (&'static str, &'static str) {
    match f {
        Scf::SiteId => ("site_id", "идентификатор участка"),
        Scf::MinNeighborDistanceM => (
            "min_neighbor_distance_m",
            "минимальное расстояние до соседнего здания",
        ),
        Scf::NeighborCount => ("neighbor_count", "число соседних зданий"),
        Scf::HasFireLanes => ("has_fire_lanes", "наличие пожарных проездов"),
        Scf::HasShadingBuildings => ("has_shading_buildings", "наличие затеняющей застройки"),
    }
}

/// Разбирает `SiteContextField` по DSL-имени.
#[must_use]
pub(crate) fn parse_site_field(code: &str) -> Option<Scf> {
    match code {
        "site_id" => Some(Scf::SiteId),
        "min_neighbor_distance_m" => Some(Scf::MinNeighborDistanceM),
        "neighbor_count" => Some(Scf::NeighborCount),
        "has_fire_lanes" => Some(Scf::HasFireLanes),
        "has_shading_buildings" => Some(Scf::HasShadingBuildings),
        _ => None,
    }
}
