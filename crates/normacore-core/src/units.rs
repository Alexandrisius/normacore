//! Единицы измерения СИ, физические размерности и точная рациональная аффинная конвертация (без `f64`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::math::{ExactRational, MathError};

/// Ошибки проверки и конвертации единиц измерения СИ.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UnitError {
    /// Попытка конвертации или сравнения несовместимых физических размерностей.
    #[error("несовместимые физические размерности: {from:?} и {to:?}")]
    IncompatibleQuantities {
        /// Исходная размерность.
        from: PhysicalQuantity,
        /// Целевая размерность.
        to: PhysicalQuantity,
    },
    /// Попытка создать аффинное преобразование с нулевым масштабным множителем.
    #[error("масштабный множитель конвертации единиц не может быть равен нулю")]
    ZeroConversionFactor,
    /// Ошибка точной рациональной арифметики при построении коэффициента.
    #[error("ошибка точной арифметики при конвертации единиц: {0}")]
    Math(#[from] MathError),
}

/// Физическая размерность величины в онтологии и тайпчекере Core IR.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PhysicalQuantity {
    /// Безразмерная доля, процент или коэффициент.
    Dimensionless,
    /// Уклон (пандусы, кровли, трубопроводы; использует безразмерные `Ratio`/`Percent`/`Permille`).
    Slope,
    /// Линейный размер, длина, высота, зазор.
    Length,
    /// Площадь.
    Area,
    /// Объём.
    Volume,
    /// Плоский угол (точная каноническая единица — градус; радианы конвертируются на границе IFC-ingest).
    Angle,
    /// Масса.
    Mass,
    /// Плотность материала.
    Density,
    /// Время (секунды, минуты, часы — в т.ч. пределы огнестойкости).
    Time,
    /// Линейная скорость (в т.ч. скорость движения воздушных и людских потоков).
    Velocity,
    /// Объёмный расход (вентиляция, водоснабжение, дымоудаление).
    VolumeFlowRate,
    /// Абсолютная температура (аффинная шкала: `K`, `°C`, `°F`).
    Temperature,
    /// Перепад температур (линейная шкала без сдвига `+273.15`).
    TemperatureDelta,
    /// Давление и механическое напряжение.
    Pressure,
    /// Сила / нагрузка.
    Force,
    /// Мощность / тепловой поток.
    Power,
    /// Энергия.
    Energy,
    /// Коэффициент теплопроводности `Вт/(м·К)`.
    ThermalConductivity,
    /// Коэффициент теплопередачи `Вт/(м²·К)`.
    ThermalTransmittance,
    /// Сопротивление теплопередаче `(м²·К)/Вт`.
    ThermalResistance,
    /// Освещённость (люкс).
    Illuminance,
    /// Уровень звукового давления (дБ).
    SoundLevel,
    /// Плотность людского потока (чел/м²).
    OccupantDensity,
    /// Счётное количество штук / людей / этажей.
    Count,
}

/// Единица измерения, поддерживаемая точным аффинным преобразованием `ExactRational`.
///
/// Радианы намеренно не включены в точное рациональное ядро из-за трансцендентного числа `π`:
/// преобразование `rad <-> deg` выполняется на границе IFC-ingest в `normacore-geo`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UnitOfMeasure {
    // Безразмерные / доли / уклон
    /// Безразмерное отношение (1:1).
    Ratio,
    /// Процент (`1/100`).
    Percent,
    /// Промилле (`1/1000`).
    Permille,
    // Длина
    /// Метр (каноническая СИ).
    Meter,
    /// Миллиметр (`1/1000 м`).
    Millimeter,
    /// Сантиметр (`1/100 м`).
    Centimeter,
    /// Километр (`1000 м`).
    Kilometer,
    // Площадь
    /// Квадратный метр (каноническая СИ).
    SquareMeter,
    /// Квадратный миллиметр (`10^-6 м²`).
    SquareMillimeter,
    /// Квадратный сантиметр (`10^-4 м²`).
    SquareCentimeter,
    /// Гектар (`10^4 м²`).
    Hectare,
    // Объём
    /// Кубический метр (каноническая СИ).
    CubicMeter,
    /// Кубический миллиметр (`10^-9 м³`).
    CubicMillimeter,
    /// Литр (`10^-3 м³`).
    Liter,
    // Угол (точные рациональные единицы)
    /// Угловой градус (каноническая точная единица в Core IR).
    Degree,
    /// Угловая минута (`1/60°`).
    ArcMinute,
    /// Угловая секунда (`1/3600°`).
    ArcSecond,
    /// Град (`9/10°`).
    Grad,
    /// Полный оборот (`360°`).
    Turn,
    // Масса и плотность
    /// Килограмм (каноническая СИ).
    Kilogram,
    /// Грамм (`1/1000 кг`).
    Gram,
    /// Тонна (`1000 кг`).
    Tonne,
    /// Килограмм на кубический метр (каноническая СИ).
    KgPerCubicMeter,
    // Время
    /// Секунда (каноническая СИ).
    Second,
    /// Минута (`60 с`).
    Minute,
    /// Час (`3600 с`).
    Hour,
    // Скорость и расход
    /// Метр в секунду (каноническая СИ).
    MeterPerSecond,
    /// Метр в минуту (`1/60 м/с`).
    MeterPerMinute,
    /// Кубический метр в секунду (каноническая СИ).
    CubicMeterPerSecond,
    /// Кубический метр в час (`1/3600 м³/с`).
    CubicMeterPerHour,
    /// Литр в секунду (`1/1000 м³/с`).
    LiterPerSecond,
    // Температура (аффинная) и перепад температур (линейный)
    /// Кельвин (каноническая СИ).
    Kelvin,
    /// Градус Цельсия (`K = °C + 27315/100`).
    Celsius,
    /// Градус Фаренгейта (`K = (°F - 32) * 5/9 + 27315/100`).
    Fahrenheit,
    /// Перепад в Кельвинах (каноническая СИ для разности температур).
    KelvinDelta,
    /// Перепад в градусах Цельсия (`1 Δ°C == 1 ΔK`, без сдвига).
    CelsiusDelta,
    // Давление, сила, мощность, энергия
    /// Паскаль (каноническая СИ).
    Pascal,
    /// Килопаскаль (`1000 Па`).
    Kilopascal,
    /// Мегапаскаль (`10^6 Па`).
    Megapascal,
    /// Бар (`10^5 Па`).
    Bar,
    /// Ньютон (каноническая СИ).
    Newton,
    /// Килоньютон (`1000 Н`).
    Kilonewton,
    /// Ватт (каноническая СИ).
    Watt,
    /// Киловатт (`1000 Вт`).
    Kilowatt,
    /// Джоуль (каноническая СИ).
    Joule,
    /// Киловатт-час (`3_600_000 Дж`).
    KilowattHour,
    // Теплотехника, свет, акустика, потоки, счёт
    /// Ватт на метр-кельвин `Вт/(м·К)`.
    WattPerMeterKelvin,
    /// Ватт на квадратный метр-кельвин `Вт/(м²·К)`.
    WattPerSquareMeterKelvin,
    /// Квадратный метр-кельвин на ватт `(м²·К)/Вт`.
    SquareMeterKelvinPerWatt,
    /// Люкс (каноническая СИ).
    Lux,
    /// Децибел.
    Decibel,
    /// Человек на квадратный метр `чел/м²` (для эвакуации СН/СП).
    PersonPerSquareMeter,
    /// Штука / человек / единица счёта.
    Piece,
}

/// Точное аффинное преобразование единицы в каноническую единицу размерности:
/// `canonical = value * factor + offset` (инвариант `factor != 0` защищён инкапсуляцией).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffineConversion {
    /// Строго ненулевой рациональный масштабный множитель.
    factor: ExactRational,
    /// Рациональный сдвиг начала шкалы (ненулевой только для аффинных шкал вроде `°C`/`°F`).
    offset: ExactRational,
}

impl AffineConversion {
    /// Создаёт аффинное преобразование с Fail-Closed проверкой `factor != 0`.
    pub fn new(factor: ExactRational, offset: ExactRational) -> Result<Self, UnitError> {
        if factor.is_zero() {
            return Err(UnitError::ZeroConversionFactor);
        }
        Ok(Self { factor, offset })
    }

    /// Создаёт чисто линейное преобразование (`offset = 0`) с проверкой `num != 0` и `den != 0`.
    pub fn linear(num: i128, den: i128) -> Result<Self, UnitError> {
        let factor = ExactRational::new(num, den)?;
        Self::new(factor, ExactRational::zero())
    }

    /// Внутренний конструктор для заведомо корректных встроенных констант СИ.
    fn builtin_linear(num: i128, den: i128) -> Self {
        Self {
            factor: ExactRational::new(num, den).unwrap_or_else(|_| ExactRational::one()),
            offset: ExactRational::zero(),
        }
    }

    /// Возвращает масштабный множитель `factor` (гарантированно ненулевой).
    #[must_use]
    pub const fn factor(&self) -> &ExactRational {
        &self.factor
    }

    /// Возвращает аддитивный сдвиг `offset`.
    #[must_use]
    pub const fn offset(&self) -> &ExactRational {
        &self.offset
    }

    /// Переводит значение из исходной единицы в каноническую.
    #[must_use]
    pub fn to_canonical(&self, value: &ExactRational) -> ExactRational {
        let scaled = value.checked_mul_exact(&self.factor);
        if self.offset.is_zero() {
            scaled
        } else {
            scaled.checked_add_exact(&self.offset)
        }
    }

    /// Переводит значение из канонической единицы в целевую (Fail-Closed).
    pub fn from_canonical(&self, canonical: &ExactRational) -> Result<ExactRational, UnitError> {
        let shifted = if self.offset.is_zero() {
            canonical.clone()
        } else {
            canonical.checked_add_exact(&(-&self.offset))
        };
        Ok(shifted.checked_div(&self.factor)?)
    }
}

impl PhysicalQuantity {
    /// Возвращает каноническую единицу измерения для данной размерности.
    #[must_use]
    pub const fn canonical_unit(self) -> UnitOfMeasure {
        match self {
            Self::Dimensionless | Self::Slope => UnitOfMeasure::Ratio,
            Self::Length => UnitOfMeasure::Meter,
            Self::Area => UnitOfMeasure::SquareMeter,
            Self::Volume => UnitOfMeasure::CubicMeter,
            Self::Angle => UnitOfMeasure::Degree,
            Self::Mass => UnitOfMeasure::Kilogram,
            Self::Density => UnitOfMeasure::KgPerCubicMeter,
            Self::Time => UnitOfMeasure::Second,
            Self::Velocity => UnitOfMeasure::MeterPerSecond,
            Self::VolumeFlowRate => UnitOfMeasure::CubicMeterPerSecond,
            Self::Temperature => UnitOfMeasure::Kelvin,
            Self::TemperatureDelta => UnitOfMeasure::KelvinDelta,
            Self::Pressure => UnitOfMeasure::Pascal,
            Self::Force => UnitOfMeasure::Newton,
            Self::Power => UnitOfMeasure::Watt,
            Self::Energy => UnitOfMeasure::Joule,
            Self::ThermalConductivity => UnitOfMeasure::WattPerMeterKelvin,
            Self::ThermalTransmittance => UnitOfMeasure::WattPerSquareMeterKelvin,
            Self::ThermalResistance => UnitOfMeasure::SquareMeterKelvinPerWatt,
            Self::Illuminance => UnitOfMeasure::Lux,
            Self::SoundLevel => UnitOfMeasure::Decibel,
            Self::OccupantDensity => UnitOfMeasure::PersonPerSquareMeter,
            Self::Count => UnitOfMeasure::Piece,
        }
    }
}

impl UnitOfMeasure {
    /// Возвращает физическую размерность единицы измерения.
    ///
    /// Для `Ratio`, `Percent` и `Permille` возвращается `PhysicalQuantity::Dimensionless`
    /// (сохраняя инвариант `Dimensionless.canonical_unit().quantity() == Dimensionless`
    /// и двустороннюю совместимость с `PhysicalQuantity::Slope` через `is_compatible_with`).
    #[must_use]
    pub const fn quantity(self) -> PhysicalQuantity {
        match self {
            Self::Ratio | Self::Percent | Self::Permille => PhysicalQuantity::Dimensionless,
            Self::Meter | Self::Millimeter | Self::Centimeter | Self::Kilometer => {
                PhysicalQuantity::Length
            }
            Self::SquareMeter | Self::SquareMillimeter | Self::SquareCentimeter | Self::Hectare => {
                PhysicalQuantity::Area
            }
            Self::CubicMeter | Self::CubicMillimeter | Self::Liter => PhysicalQuantity::Volume,
            Self::Degree | Self::ArcMinute | Self::ArcSecond | Self::Grad | Self::Turn => {
                PhysicalQuantity::Angle
            }
            Self::Kilogram | Self::Gram | Self::Tonne => PhysicalQuantity::Mass,
            Self::KgPerCubicMeter => PhysicalQuantity::Density,
            Self::Second | Self::Minute | Self::Hour => PhysicalQuantity::Time,
            Self::MeterPerSecond | Self::MeterPerMinute => PhysicalQuantity::Velocity,
            Self::CubicMeterPerSecond | Self::CubicMeterPerHour | Self::LiterPerSecond => {
                PhysicalQuantity::VolumeFlowRate
            }
            Self::Kelvin | Self::Celsius | Self::Fahrenheit => PhysicalQuantity::Temperature,
            Self::KelvinDelta | Self::CelsiusDelta => PhysicalQuantity::TemperatureDelta,
            Self::Pascal | Self::Kilopascal | Self::Megapascal | Self::Bar => {
                PhysicalQuantity::Pressure
            }
            Self::Newton | Self::Kilonewton => PhysicalQuantity::Force,
            Self::Watt | Self::Kilowatt => PhysicalQuantity::Power,
            Self::Joule | Self::KilowattHour => PhysicalQuantity::Energy,
            Self::WattPerMeterKelvin => PhysicalQuantity::ThermalConductivity,
            Self::WattPerSquareMeterKelvin => PhysicalQuantity::ThermalTransmittance,
            Self::SquareMeterKelvinPerWatt => PhysicalQuantity::ThermalResistance,
            Self::Lux => PhysicalQuantity::Illuminance,
            Self::Decibel => PhysicalQuantity::SoundLevel,
            Self::PersonPerSquareMeter => PhysicalQuantity::OccupantDensity,
            Self::Piece => PhysicalQuantity::Count,
        }
    }

    /// Проверяет, совместима ли единица с указанной физической размерностью.
    ///
    /// Единицы доли (`Ratio`/`Percent`/`Permille`) совместимы как с `Dimensionless`, так и с `Slope`.
    #[must_use]
    pub const fn is_compatible_with(self, quantity: PhysicalQuantity) -> bool {
        let own = self.quantity();
        matches!(
            (own, quantity),
            (PhysicalQuantity::Slope, PhysicalQuantity::Dimensionless)
                | (PhysicalQuantity::Dimensionless, PhysicalQuantity::Slope)
        ) || (own as u8 == quantity as u8)
    }

    /// Возвращает точное аффинное преобразование данной единицы в каноническую единицу её размерности.
    #[must_use]
    pub fn to_canonical_affine(self) -> AffineConversion {
        match self {
            Self::Ratio
            | Self::Meter
            | Self::SquareMeter
            | Self::CubicMeter
            | Self::Degree
            | Self::Kilogram
            | Self::KgPerCubicMeter
            | Self::Second
            | Self::MeterPerSecond
            | Self::CubicMeterPerSecond
            | Self::Kelvin
            | Self::KelvinDelta
            | Self::CelsiusDelta
            | Self::Pascal
            | Self::Newton
            | Self::Watt
            | Self::Joule
            | Self::WattPerMeterKelvin
            | Self::WattPerSquareMeterKelvin
            | Self::SquareMeterKelvinPerWatt
            | Self::Lux
            | Self::Decibel
            | Self::PersonPerSquareMeter
            | Self::Piece => AffineConversion::builtin_linear(1, 1),

            Self::Percent | Self::Centimeter => AffineConversion::builtin_linear(1, 100),
            Self::Permille | Self::Millimeter | Self::Liter | Self::Gram | Self::LiterPerSecond => {
                AffineConversion::builtin_linear(1, 1_000)
            }
            Self::Kilometer
            | Self::Tonne
            | Self::Kilopascal
            | Self::Kilonewton
            | Self::Kilowatt => AffineConversion::builtin_linear(1_000, 1),
            Self::SquareMillimeter => AffineConversion::builtin_linear(1, 1_000_000),
            Self::SquareCentimeter => AffineConversion::builtin_linear(1, 10_000),
            Self::Hectare => AffineConversion::builtin_linear(10_000, 1),
            Self::CubicMillimeter => AffineConversion::builtin_linear(1, 1_000_000_000),

            Self::ArcMinute | Self::MeterPerMinute => AffineConversion::builtin_linear(1, 60),
            Self::ArcSecond | Self::CubicMeterPerHour => AffineConversion::builtin_linear(1, 3_600),
            Self::Grad => AffineConversion::builtin_linear(9, 10),
            Self::Turn => AffineConversion::builtin_linear(360, 1),

            Self::Minute => AffineConversion::builtin_linear(60, 1),
            Self::Hour => AffineConversion::builtin_linear(3_600, 1),

            // K = C + 273.15 = C + 27315/100
            Self::Celsius => AffineConversion {
                factor: ExactRational::one(),
                offset: ExactRational::new(27_315, 100).unwrap_or_default(),
            },
            // K = (F - 32) * 5/9 + 27315/100 = F * 5/9 + 45967/180
            Self::Fahrenheit => AffineConversion {
                factor: ExactRational::new(5, 9).unwrap_or_else(|_| ExactRational::one()),
                offset: ExactRational::new(45_967, 180).unwrap_or_default(),
            },

            Self::Megapascal => AffineConversion::builtin_linear(1_000_000, 1),
            Self::Bar => AffineConversion::builtin_linear(100_000, 1),
            Self::KilowattHour => AffineConversion::builtin_linear(3_600_000, 1),
        }
    }
}

/// Выполняет точную рациональную конвертацию значения между совместимыми единицами СИ.
///
/// Поддерживает аффинные шкалы температур (`°C <-> K <-> °F`) и отвергает несовместимые
/// размерности (например, `Celsius` и `CelsiusDelta` или `Meter` и `Second`).
pub fn convert_exact(
    value: &ExactRational,
    from: UnitOfMeasure,
    to: UnitOfMeasure,
) -> Result<ExactRational, UnitError> {
    if from.quantity() != to.quantity() {
        return Err(UnitError::IncompatibleQuantities {
            from: from.quantity(),
            to: to.quantity(),
        });
    }
    if from == to {
        return Ok(value.clone());
    }
    let canonical = from.to_canonical_affine().to_canonical(value);
    to.to_canonical_affine().from_canonical(&canonical)
}
