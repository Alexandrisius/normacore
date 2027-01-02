//! Синтетические генераторы валидных `IFC4`-файлов (`ISO-10303-21`) и реэкспорт генератора
//! мега-BIM федераций для открытых тестов и бенчмарков `normacore-geo` (инварианты `I4`, `I8`, `I12`).

use std::f64::consts::FRAC_PI_2;
use std::fmt::{self, Write as _};

use glam::DVec3;

pub use crate::synthetic_mega::generate_mega_bim_federation;
use crate::types::GeoError;

/// Параметры заголовка синтетических `IFC4`-файлов: `[имя_файла, тег_GUID, проект, префикс_СИ]`.
const CLEAN_HDR: [&str; 4] = ["clean-office-floor.ifc", "Clean0", "Офисный этаж", "$"];
const DIRTY_HDR: [&str; 4] = [
    "dirty-revit-aggregates.ifc",
    "Dirty0",
    "Агрегаты мм",
    ".MILLI.",
];

/// Форматирует конечное `f64` в канонический литерал `STEP REAL` с обязательной точкой.
struct StepReal(f64);
impl fmt::Display for StepReal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Прибавление `0.0` нормализует `-0.0` к `+0.0` без сравнения с плавающей точкой.
        let raw = format!("{}", self.0 + 0.0);
        match raw.find(['.', 'e', 'E']) {
            Some(p) if raw.as_bytes()[p] == b'.' => f.write_str(&raw),
            Some(p) => write!(f, "{}.E{}", &raw[..p], &raw[p + 1..]),
            None => write!(f, "{raw}."),
        }
    }
}

/// Форматирует строку в 7-bit ASCII литерал `STEP` (`ISO-10303-21:2002 '2;1'`, `\X2\...\X0\`).
struct StepStr<'a>(&'a str);
impl fmt::Display for StepStr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('\'')?;
        let (mut in_x2, mut u16_buf) = (false, [0u16; 2]);
        for ch in self.0.chars() {
            if matches!(ch, ' '..='~') {
                if std::mem::take(&mut in_x2) {
                    f.write_str("\\X0\\")?;
                }
                match ch {
                    '\'' => f.write_str("''")?,
                    '\\' => f.write_str("\\\\")?,
                    _ => f.write_char(ch)?,
                }
            } else {
                if !std::mem::replace(&mut in_x2, true) {
                    f.write_str("\\X2\\")?;
                }
                for unit in ch.encode_utf16(&mut u16_buf) {
                    write!(f, "{unit:04X}")?;
                }
            }
        }
        if in_x2 {
            f.write_str("\\X0\\")?;
        }
        f.write_char('\'')
    }
}

/// Построитель валидного `STEP`-файла `IFC4` с последовательными `#id` без висячих ссылок.
struct IfcWriter {
    /// Буфер текста (`LF`), следующий `#id` (после скелета `#1..#23`) и 6-симв. тег `GlobalId`.
    out: String,
    next_id: u32,
    tag: &'static str,
}

impl IfcWriter {
    /// Создаёт `IfcWriter` и записывает канонический скелет `#1..#23` (`#4`=(0,0,0), `#5`=`Axis3D`,
    /// `#6`=Context `Model`, `#7`=`Dir(+Z)`, `#15`=размещение Этажа 1, `#16`=Этаж 1).
    fn skeleton(mm: bool, orig: [f64; 3], z2: f64) -> Self {
        let [file, tag, title, pref] = if mm { DIRTY_HDR } else { CLEAN_HDR };
        let mut out = String::with_capacity(8_192);
        let (ox, oy, oz) = (StepReal(orig[0]), StepReal(orig[1]), StepReal(orig[2]));
        let (rz2, sf, st) = (StepReal(z2), StepStr(file), StepStr(title));
        let (s_site, s_bldg) = (StepStr("Участок"), StepStr("Корпус 1"));
        let (s_st1, s_st2) = (StepStr("Этаж 1"), StepStr("Этаж 2"));
        let _ = write!(
            out,
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n\
             FILE_NAME({sf},'2026-01-01T00:00:00',('NormaCore'),('NormaCore'),\
             'normacore-geo::synthetic','NormaCore','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n\
             #1=IFCSIUNIT(*,.LENGTHUNIT.,{pref},.METRE.);\n#2=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);\n\
             #3=IFCUNITASSIGNMENT((#1,#2));\n#4=IFCCARTESIANPOINT((0.,0.,0.));\n#5=IFCAXIS2PLACEMENT3D(#4,$,$);\n\
             #6=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#5,$);\n#7=IFCDIRECTION((0.,0.,1.));\n\
             #8=IFCPROJECT('0NormaCore{tag}000008',$,{st},$,$,$,$,(#6),#3);\n\
             #9=IFCCARTESIANPOINT(({ox},{oy},{oz}));\n#10=IFCAXIS2PLACEMENT3D(#9,$,$);\n#11=IFCLOCALPLACEMENT($,#10);\n\
             #12=IFCSITE('0NormaCore{tag}000012',$,{s_site},$,$,#11,$,$,.ELEMENT.,$,$,$,$,$);\n\
             #13=IFCLOCALPLACEMENT(#11,#5);\n#14=IFCBUILDING('0NormaCore{tag}000014',$,{s_bldg},$,$,#13,$,$,.ELEMENT.,$,$,$);\n\
             #15=IFCLOCALPLACEMENT(#13,#5);\n#16=IFCBUILDINGSTOREY('0NormaCore{tag}000016',$,{s_st1},$,$,#15,$,$,.ELEMENT.,0.);\n\
             #17=IFCCARTESIANPOINT((0.,0.,{rz2}));\n#18=IFCAXIS2PLACEMENT3D(#17,$,$);\n#19=IFCLOCALPLACEMENT(#13,#18);\n\
             #20=IFCBUILDINGSTOREY('0NormaCore{tag}000020',$,{s_st2},$,$,#19,$,$,.ELEMENT.,{rz2});\n\
             #21=IFCRELAGGREGATES('0NormaCore{tag}000021',$,$,$,#8,(#12));\n#22=IFCRELAGGREGATES('0NormaCore{tag}000022',$,$,$,#12,(#14));\n\
             #23=IFCRELAGGREGATES('0NormaCore{tag}000023',$,$,$,#14,(#16,#20));\n"
        );
        Self {
            out,
            next_id: 24,
            tag,
        }
    }
    /// Выделяет следующий `#id` и записывает строку `#{id}={body};`.
    fn add(&mut self, body: fmt::Arguments<'_>) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let _ = writeln!(self.out, "#{id}={body};");
        id
    }
    /// Записывает наследника `IfcRoot` с детерминированным 22-символьным `GlobalId`.
    fn root(&mut self, kind: &str, rest: fmt::Arguments<'_>) -> u32 {
        let (tag, id) = (self.tag, self.next_id);
        self.add(format_args!("{kind}('0NormaCore{tag}{id:06}',$,{rest})"))
    }
    /// Записывает `IFCLOCALPLACEMENT` в точке `loc` относительно `rel`.
    fn pl(&mut self, rel: u32, loc: [f64; 3]) -> u32 {
        let (x, y, z) = (StepReal(loc[0]), StepReal(loc[1]), StepReal(loc[2]));
        let pt = self.add(format_args!("IFCCARTESIANPOINT(({x},{y},{z}))"));
        let ax = self.add(format_args!("IFCAXIS2PLACEMENT3D(#{pt},$,$)"));
        self.add(format_args!("IFCLOCALPLACEMENT(#{rel},#{ax})"))
    }
    /// Оборачивает `solid` в `IFCSHAPEREPRESENTATION(#6,'Body',ty)` и `IFCPRODUCTDEFINITIONSHAPE`.
    fn body(&mut self, ty: &str, s: u32) -> u32 {
        let rep = format!("IFCSHAPEREPRESENTATION(#6,'Body',{},(#{s}))", StepStr(ty));
        let r = self.add(format_args!("{rep}"));
        self.add(format_args!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{r}))"))
    }
    /// Создаёт `IFCPRODUCTDEFINITIONSHAPE` прямоугольной экструзии `[x_dim, y_dim, depth]` вдоль `#7`.
    fn rect(&mut self, d: [f64; 3]) -> u32 {
        let (dx, dy, dep) = (StepReal(d[0]), StepReal(d[1]), StepReal(d[2]));
        let pr = self.add(format_args!("IFCRECTANGLEPROFILEDEF(.AREA.,$,$,{dx},{dy})"));
        let sol = self.add(format_args!("IFCEXTRUDEDAREASOLID(#{pr},$,#7,{dep})"));
        self.body("SweptSolid", sol)
    }
    /// Записывает 9-атрибутный продукт `IFC4` (с геометрией или `Representation = $`).
    fn prod(&mut self, kind: &str, nm: &str, pl: u32, sh: Option<u32>) -> u32 {
        let rep = sh.map_or_else(|| "$".to_owned(), |r| format!("#{r}"));
        let s_nm = StepStr(nm);
        self.root(kind, format_args!("{s_nm},$,$,#{pl},{rep},$,.NOTDEFINED."))
    }
    /// Создаёт 9-атрибутный продукт с прямоугольной экструзией (`p = [x,y,z,dx,dy,h]`).
    fn bx(&mut self, rel: u32, p: [f64; 6], k: &str, nm: &str) -> (u32, u32) {
        let pl = self.pl(rel, [p[0], p[1], p[2]]);
        let sh = self.rect([p[3], p[4], p[5]]);
        (self.prod(k, nm, pl, Some(sh)), pl)
    }
    /// Создаёт прямую трубу `IFCPIPESEGMENT` (`IFCSWEPTDISKSOLID` по 2-точечной `IFCPOLYLINE`).
    fn pipe(&mut self, rel: u32, loc: [f64; 3], len: f64, rad: f64, nm: &str) -> (u32, u32) {
        let pl = self.pl(rel, loc);
        let (rl, rr) = (StepReal(len), StepReal(rad));
        let p1 = self.add(format_args!("IFCCARTESIANPOINT(({rl},0.,0.))"));
        let poly = self.add(format_args!("IFCPOLYLINE((#4,#{p1}))"));
        let sol = self.add(format_args!("IFCSWEPTDISKSOLID(#{poly},{rr},$,$,$)"));
        let sh = self.body("AdvancedSweptSolid", sol);
        (self.prod("IFCPIPESEGMENT", nm, pl, Some(sh)), pl)
    }
    /// Записывает списочную связь `IFC4` (`IFCRELAGGREGATES` при `parent_first`, иначе список первым).
    fn rel(&mut self, kind: &str, list: &[u32], one: u32, parent_first: bool, mid: &str) {
        let refs: Vec<_> = list.iter().map(|i| format!("#{i}")).collect();
        let j = refs.join(",");
        let body = if parent_first {
            format!("$,$,#{one},({j})")
        } else {
            format!("$,$,({j}){mid},#{one}")
        };
        self.root(kind, format_args!("{body}"));
    }
    /// Завершает секцию `DATA` и закрывает файл `ISO-10303-21`.
    fn finish(mut self) -> String {
        self.out.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
        self.out
    }
}

/// Генерирует валидный синтетический `IFC4`-файл чистого офисного этажа в метрах (`METRE` + `RADIAN`),
/// сдвинутый в глобальную точку `origin` (включая госкоординаты `(500_000, 6_000_000, 150)`).
pub fn generate_clean_office_floor_ifc(origin: DVec3) -> Result<String, GeoError> {
    if !origin.is_finite() {
        return Err(GeoError::InvalidGeometry("origin должен быть конечным"));
    }
    let mut w = IfcWriter::skeleton(false, origin.to_array(), 3.3);
    // Плита, перегородка #1 с проёмом и дверью (`IFCRELVOIDSELEMENT` + `IFCRELFILLSELEMENT`).
    let (slab, _) = w.bx(15, [5.0, 3.0, -0.2, 10.0, 6.0, 0.2], "IFCSLAB", "Плита-П1");
    let (w1_id, w1) = w.bx(15, [5.0, 4.0, 0.0, 10.0, 0.2, 3.3], "IFCWALL", "Стена-1");
    let op_p = [0.0, 0.0, 0.0, 0.9, 0.4, 2.1];
    let (op_id, op) = w.bx(w1, op_p, "IFCOPENINGELEMENT", "Проём");
    w.root("IFCRELVOIDSELEMENT", format_args!("$,$,#{w1_id},#{op_id}"));
    let (dpl, dsh) = (w.pl(op, [0.0; 3]), w.rect([0.9, 0.06, 2.1]));
    let dt = "$,2.1,0.9,.DOOR.,.SINGLE_SWING_LEFT.,$";
    let d_nm = StepStr("Дверь-Д1");
    let door = w.root("IFCDOOR", format_args!("{d_nm},$,$,#{dpl},#{dsh},{dt}"));
    w.root("IFCRELFILLSELEMENT", format_args!("$,$,#{op_id},#{door}"));
    // Глухая стена #2 (`Cuboid`), круглая колонна (`Cylinder`, `Z ∈ [0.0, 2.9]` под балкой) и балка.
    let (w2_id, _) = w.bx(15, [5.0, 0.0, 0.0, 10.0, 0.3, 3.3], "IFCWALL", "Стена-2");
    let col_pl = w.pl(15, [2.0, 2.0, 0.0]);
    let col_prof = w.add(format_args!("IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.25)"));
    let col_sol = w.add(format_args!("IFCEXTRUDEDAREASOLID(#{col_prof},$,#7,2.9)"));
    let col_sh = w.body("SweptSolid", col_sol);
    let col = w.prod("IFCCOLUMN", "Колонна-К1", col_pl, Some(col_sh));
    let (beam, _) = w.bx(15, [5.0, 2.0, 2.9, 6.0, 0.3, 0.4], "IFCBEAM", "Балка-Б1");
    // Помещения `'Кабинет 1'` и `'Коридор'` + `IFCRELSPACEBOUNDARY` (`INTERNAL` и `EXTERNAL`).
    let mut sp = [0u32; 2];
    let sp_defs = [
        ("Кабинет 1", [5.0, 2.025, 0.0], [9.6, 3.75, 3.3]),
        ("Коридор", [5.0, 5.05, 0.0], [9.6, 1.9, 3.3]),
    ];
    for (idx, (nm, loc, dim)) in sp_defs.into_iter().enumerate() {
        let (pl, sh, s_nm) = (w.pl(15, loc), w.rect(dim), StepStr(nm));
        let st = ".ELEMENT.,.INTERNAL.,0.";
        sp[idx] = w.root("IFCSPACE", format_args!("{s_nm},$,$,#{pl},#{sh},$,{st}"));
    }
    w.rel("IFCRELAGGREGATES", &sp, 16, true, "");
    let bnds = [
        (sp[0], w1_id, "INTERNAL"),
        (sp[1], w1_id, "INTERNAL"),
        (sp[0], w2_id, "EXTERNAL"),
    ];
    for (sid, wl, k) in bnds {
        let body = format!("$,$,#{sid},#{wl},$,.PHYSICAL.,.{k}.");
        w.root("IFCRELSPACEBOUNDARY", format_args!("{body}"));
    }
    // Прямая труба (`Tier A Cylinder`) и дуговой отвод (`Tier B + AnalyticRefineSource::SweptArc`).
    let (pipe1, pipe1_pl) = w.pipe(15, [1.0, 5.0, 2.6], 4.0, 0.05, "Труба-В1-1");
    let elb_pl = w.pl(15, [5.0, 5.5, 2.6]);
    let r_dir = w.add(format_args!("IFCDIRECTION((0.,-1.,0.))"));
    let ax = w.add(format_args!("IFCAXIS2PLACEMENT3D(#4,#7,#{r_dir})"));
    let circ = w.add(format_args!("IFCCIRCLE(#{ax},0.5)"));
    let ang = StepReal(FRAC_PI_2);
    let te = format!("(IFCPARAMETERVALUE(0.)),(IFCPARAMETERVALUE({ang})),.T.,.PARAMETER.");
    let trim = w.add(format_args!("IFCTRIMMEDCURVE(#{circ},{te})"));
    let elb_sol = w.add(format_args!("IFCSWEPTDISKSOLID(#{trim},0.05,$,$,$)"));
    let elb_sh = w.body("AdvancedSweptSolid", elb_sol);
    let pipe2 = w.prod("IFCPIPESEGMENT", "Отвод-В1-2", elb_pl, Some(elb_sh));
    // Инженерная система `'В1'` и явная стыковка портов через `IFCRELNESTS` + `IFCRELCONNECTSPORTS`.
    let sys_v1 = w.root("IFCSYSTEM", format_args!("{},$,$", StepStr("В1")));
    w.rel("IFCRELASSIGNSTOGROUP", &[pipe1, pipe2], sys_v1, false, ",$");
    let mut pts = [0u32; 2];
    let port_defs = [
        (pipe1, pipe1_pl, [4.0, 0.0, 0.0], "Порт-1", "SOURCE"),
        (pipe2, elb_pl, [0.0, -0.5, 0.0], "Порт-2", "SINK"),
    ];
    for (idx, (own, rel, loc, nm, fl)) in port_defs.into_iter().enumerate() {
        let (pl, s_nm) = (w.pl(rel, loc), StepStr(nm));
        let body = format!("{s_nm},$,$,#{pl},$,.{fl}.,.PIPE.,.DOMESTICCOLDWATER.");
        let port = w.root("IFCDISTRIBUTIONPORT", format_args!("{body}"));
        w.root("IFCRELNESTS", format_args!("$,$,#{own},(#{port})"));
        pts[idx] = port;
    }
    w.root(
        "IFCRELCONNECTSPORTS",
        format_args!("$,$,#{},#{},$", pts[0], pts[1]),
    );
    let all = [slab, w1_id, w2_id, door, col, beam, pipe1, pipe2];
    w.rel("IFCRELCONTAINEDINSPATIALSTRUCTURE", &all, 16, false, "");
    Ok(w.finish())
}

/// Генерирует валидный синтетический `IFC4`-файл в миллиметрах (`unit_scale = 0.001`),
/// моделирующий агрегаты без собственной геометрии и геометрический fallback стыковки труб (`5 мм`).
pub fn generate_dirty_revit_aggregates_ifc() -> Result<String, GeoError> {
    let mut w = IfcWriter::skeleton(true, [0.0; 3], 3_000.0);
    // `IFCSTAIR` без геометрии (`Representation = $`), агрегирующий 2 `IFCSTAIRFLIGHT`.
    let st_pl = w.pl(15, [1_000.0, 1_000.0, 0.0]);
    let stair = w.prod("IFCSTAIR", "Лестница-Л1", st_pl, None);
    let mut fls = [0u32; 2];
    let f_defs = [
        ("Марш-1", [1_200.0, 600.0, 0.0]),
        ("Марш-2", [1_200.0, 2_000.0, 1_500.0]),
    ];
    for (idx, (nm, loc)) in f_defs.into_iter().enumerate() {
        let (pl, sh) = (w.pl(st_pl, loc), w.rect([2_400.0, 1_200.0, 200.0]));
        let (s_nm, tail) = (StepStr(nm), "10,9,150.,300.,.STRAIGHT.");
        let body = format!("{s_nm},$,$,#{pl},#{sh},$,{tail}");
        fls[idx] = w.root("IFCSTAIRFLIGHT", format_args!("{body}"));
    }
    w.rel("IFCRELAGGREGATES", &fls, stair, true, "");
    // `IFCCURTAINWALL` без геометрии (`Representation = $`), агрегирующий 2 `IFCMEMBER`.
    let cw_pl = w.pl(15, [6_000.0, 0.0, 0.0]);
    let cw = w.prod("IFCCURTAINWALL", "Витраж-ВТ1", cw_pl, None);
    let m1_p = [0.0, 0.0, 0.0, 100.0, 150.0, 3_000.0];
    let m2_p = [1_500.0, 0.0, 0.0, 100.0, 150.0, 3_000.0];
    let (m1, _) = w.bx(cw_pl, m1_p, "IFCMEMBER", "Стойка-1");
    let (m2, _) = w.bx(cw_pl, m2_p, "IFCMEMBER", "Стойка-2");
    w.rel("IFCRELAGGREGATES", &[m1, m2], cw, true, "");
    // Стена `4000 × 200 × 3000 мм` с проёмом `1000 × 400 × 2100 мм` (`IFCRELVOIDSELEMENT`).
    let w_p = [2_000.0, 5_000.0, 0.0, 4_000.0, 200.0, 3_000.0];
    let o_p = [0.0, 0.0, 0.0, 1_000.0, 400.0, 2_100.0];
    let (wall, wp) = w.bx(15, w_p, "IFCWALL", "Стена-мм");
    let (open, _) = w.bx(wp, o_p, "IFCOPENINGELEMENT", "Проём-мм");
    w.root("IFCRELVOIDSELEMENT", format_args!("$,$,#{wall},#{open}"));
    // Две прямых трубы одной системы `'Т1'` без портов, торцы разнесены на `5 мм` (`0.005 м`).
    let (p1, _) = w.pipe(15, [500.0, 2_000.0, 2_500.0], 2_000.0, 50.0, "Труба-Т1-1");
    let (p2, _) = w.pipe(15, [2_505.0, 2_000.0, 2_500.0], 2_000.0, 50.0, "Труба-Т1-2");
    let sys_t1 = w.root("IFCSYSTEM", format_args!("{},$,$", StepStr("Т1")));
    w.rel("IFCRELASSIGNSTOGROUP", &[p1, p2], sys_t1, false, ",$");
    let cont = [stair, cw, wall, p1, p2];
    w.rel("IFCRELCONTAINEDINSPATIALSTRUCTURE", &cont, 16, false, "");
    Ok(w.finish())
}
