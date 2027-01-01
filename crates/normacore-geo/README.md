# `normacore-geo`

Геометрическое ядро на `f64` (инвариант I8): двухконтурный IFC-ingest (`ifc-lite` + fallback `IfcConvert`) → канонический снапшот (`Arrow`/`rkyv` со сдвигом `model_origin`), пространственные индексы (`rstar`), 3D-расстояния (`parry3d-f64`), Generalized Winding Number и пути эвакуации (`rerecast` + `polyanya`).
