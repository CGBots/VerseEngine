//! Lecture d'une sauvegarde Azgaar (`.map`), le format que l'administrateur importe.
//!
//! Format (Azgaar 1.158, `services/io/save.ts` / `load.ts`) : un texte dont chaque « ligne »
//! (séparateur `\r\n`) est une donnée. Le fichier peut être compressé en gzip (versions
//! récentes) ou encodé en base64 + URI (anciennes versions). Lignes utilisées :
//!
//! | Ligne | Contenu |
//! |------:|---------|
//! | 0 | `version|licence|date|graine|largeur|hauteur|identifiant` |
//! | 1 | réglages (JSON) : `units.distance.scale`, `units.distance.unit`, `lore.name` |
//! | 5 | dessin de la carte (SVG) — Azgaar annonce sa suppression dans une version future |
//! | 6 | grille (JSON) : `points` des cellules |
//! | 7 | hauteur de chaque cellule de la grille (`h`, 0–100, séparées par des virgules) |
//! | 15 | bourgs (JSON, comme `pack.burgs` de l'export JSON) |
//! | 37 | routes (JSON, comme `pack.routes`) : `points: [[x, y, cellule], …]` |
//!
//! Le rendu façon Azgaar (biomes, rivières, États…) lit d'autres lignes : voir `azgaar_style`.

use std::io::Read;

use base64::Engine;
use serde_json::Value;

use super::azgaar::{num, parse_burg, parse_route, replace_lone_surrogates, AzgaarError, AzgaarMap};

/// Taille maximale du texte décompressé : la plus grande carte d'Azgaar (100 000 cellules) fait
/// une quinzaine de Mo ; au-delà, c'est une « bombe » de compression. Appliquée pendant la lecture.
pub const MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Limites d'une sauvegarde, vérifiées **avant** de construire quoi que ce soit (audits n°3, A2,
/// et n°5, C3) : mémoire des lignes JSON une fois lues, estimée par `json_memory`. Une carte
/// Azgaar de 10 000 cellules en prend 45 Mio au plus.
pub const MAX_JSON_MEMORY: usize = 384 * 1024 * 1024;
/// Cellules de la grille (Azgaar : 100 000 au plus).
pub const MAX_GRID_POINTS: usize = 150_000;
/// Valeurs d'une ligne de nombres (grille ou pack : le pack a au plus deux fois la grille).
pub const MAX_CSV_VALUES: usize = 2 * MAX_GRID_POINTS;
/// Bourgs (une grande carte d'Azgaar en a quelques milliers).
pub const MAX_BURGS: usize = 10_000;
/// Routes, et points de toutes les routes.
pub const MAX_ROUTES: usize = 20_000;
pub const MAX_ROUTE_POINTS: usize = 500_000;
/// Plus grand côté de la carte (pixels ; Azgaar : quelques milliers).
pub const MAX_MAP_SIDE: f64 = 1_000_000.0;

/// Lignes lues en JSON (ici, dans `azgaar_style` et `relief`) et lignes de nombres.
const JSON_RECORDS: [usize; 10] = [1, 3, 6, 13, 14, 15, 32, 36, 37, 49];
const CSV_RECORDS: [usize; 7] = [7, 8, 9, 10, 11, 16, 25];

fn too_large(what: impl Into<String>) -> AzgaarError {
    AzgaarError::TooLarge(what.into())
}

/// Vérifie les tailles avant toute lecture : mémoire de toutes les lignes JSON lues, et valeurs
/// des lignes de nombres. Linéaire, sans allocation.
fn check_records(records: &[&str]) -> Result<(), AzgaarError> {
    let mut memory = 0usize;
    for i in JSON_RECORDS {
        if let Some(r) = records.get(i).filter(|r| r.trim_start().starts_with(['[', '{'])) {
            memory += super::azgaar::json_memory(r.as_bytes());
        }
    }
    if memory > MAX_JSON_MEMORY {
        return Err(too_large(format!("JSON: {memory} bytes in memory")));
    }
    for i in CSV_RECORDS {
        let n = records.get(i).map_or(0, |r| r.bytes().filter(|&b| b == b',').count() + 1);
        if n > MAX_CSV_VALUES {
            return Err(too_large(format!("record {i}: {n} values")));
        }
    }
    Ok(())
}

/// Une ligne JSON d'une sauvegarde déjà en base (renommage, route ajoutée) : bornée comme à l'envoi.
fn bounded_record(record: &str) -> Result<Value, AzgaarError> {
    if super::azgaar::json_memory(record.as_bytes()) > MAX_JSON_MEMORY {
        return Err(too_large("record"));
    }
    serde_json::from_str(&replace_lone_surrogates(record)).map_err(|e| AzgaarError::InvalidJson(e.to_string()))
}

const SEP: &str = "\r\n";

/// Sauvegarde lue : les données de la carte et, si présent, son dessin SVG.
#[derive(Debug, Clone)]
pub struct MapFile {
    pub version: String,
    pub map: AzgaarMap,
    pub svg: Option<String>,
}

/// Texte de la sauvegarde : décompresse le gzip, décode l'ancien base64.
pub fn decode(bytes: &[u8]) -> Result<String, AzgaarError> {
    let text = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes)
            .take(MAX_DECOMPRESSED_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| AzgaarError::InvalidJson(format!("gzip: {e}")))?;
        if out.len() as u64 > MAX_DECOMPRESSED_BYTES {
            return Err(too_large("decompressed file"));
        }
        String::from_utf8(out).map_err(|_| AzgaarError::InvalidJson("not UTF-8".into()))?
    } else {
        String::from_utf8(bytes.to_vec()).map_err(|_| AzgaarError::InvalidJson("not UTF-8".into()))?
    };
    // Format interne : la première ligne contient des « | ». Sinon : ancien base64 de l'URI.
    if text.chars().take(10).any(|c| c == '|') {
        return Ok(text);
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(text.trim().as_bytes())
        .map_err(|_| AzgaarError::InvalidJson("not an Azgaar .map file".into()))?;
    let uri = String::from_utf8(raw).map_err(|_| AzgaarError::InvalidJson("not UTF-8".into()))?;
    urlencoding::decode(&uri).map(|c| c.into_owned()).map_err(|_| AzgaarError::InvalidJson("bad URI encoding".into()))
}

/// Comme Azgaar : des fins de ligne `\r\n` à l'intérieur du SVG casseraient le découpage.
fn protect_svg(text: &str) -> std::borrow::Cow<'_, str> {
    let Some(start) = text.find("<svg") else { return text.into() };
    let Some(rel_end) = text[start..].find("</svg>") else { return text.into() };
    let end = start + rel_end + "</svg>".len();
    if !text[start..end].contains(SEP) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..start]);
    out.push_str(&text[start..end].replace(SEP, "\n"));
    out.push_str(&text[end..]);
    out.into()
}

fn json(record: Option<&&str>) -> Value {
    record.and_then(|r| serde_json::from_str(&replace_lone_surrogates(r)).ok()).unwrap_or(Value::Null)
}

/// Lit une sauvegarde `.map`.
pub fn parse_map_file(bytes: &[u8]) -> Result<MapFile, AzgaarError> {
    let text = decode(bytes)?;
    let text = protect_svg(&text);
    let records: Vec<&str> = text.split(SEP).collect();
    let params: Vec<&str> = records.first().map(|r| r.split('|').collect()).unwrap_or_default();
    let version = params.first().copied().unwrap_or("").to_string();
    if version.is_empty() || records.len() < 16 {
        return Err(AzgaarError::InvalidJson("not an Azgaar .map file".into()));
    }
    check_records(&records)?;
    let size = |i: usize| params.get(i).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0);

    let settings = json(records.get(1));
    let burgs: Vec<_> = json(records.get(15)).as_array().map(|a| a.iter().filter_map(parse_burg).collect()).unwrap_or_default();
    if burgs.is_empty() {
        return Err(AzgaarError::NoBurgs);
    }
    if burgs.len() > MAX_BURGS {
        return Err(too_large(format!("{} burgs", burgs.len())));
    }
    let routes: Vec<_> = json(records.get(37)).as_array().map(|a| a.iter().filter_map(parse_route).collect()).unwrap_or_default();
    let route_points: usize = routes.iter().map(|r: &super::azgaar::Route| r.points.len()).sum();
    if routes.len() > MAX_ROUTES || route_points > MAX_ROUTE_POINTS {
        return Err(too_large(format!("{} routes, {route_points} points", routes.len())));
    }

    // Hauteurs : cellules de la grille (points de la ligne 6, hauteurs de la ligne 7). La grille
    // lue est rendue avant le rendu, qui la relit.
    let cells: Vec<(f64, f64, u8)> = {
        let grid = json(records.get(6));
        let points = grid.get("points").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        if points.len() > MAX_GRID_POINTS {
            return Err(too_large(format!("{} grid points", points.len())));
        }
        let heights: Vec<u8> = records.get(7).map(|r| r.split(',').map(|h| h.trim().parse::<f64>().unwrap_or(0.0).clamp(0.0, 100.0) as u8).collect()).unwrap_or_default();
        points
            .iter()
            .zip(heights.iter())
            .filter_map(|(p, h)| {
                let a = p.as_array()?;
                Some((super::azgaar::coord(a.first())?, super::azgaar::coord(a.get(1))?, *h))
            })
            .collect()
    };

    let units = settings.pointer("/units/distance");
    let width = size(4).unwrap_or_else(|| burgs.iter().map(|b| b.x).fold(1.0, f64::max));
    let height = size(5).unwrap_or_else(|| burgs.iter().map(|b| b.y).fold(1.0, f64::max));
    if width > MAX_MAP_SIDE || height > MAX_MAP_SIDE {
        return Err(too_large(format!("{width}×{height}")));
    }
    let svg = records.get(5).filter(|r| r.trim_start().starts_with("<svg")).map(|r| r.to_string());
    let style = super::azgaar_style::build_style(&records, width, height);

    Ok(MapFile {
        version,
        svg,
        map: AzgaarMap {
            name: settings.pointer("/lore/name").and_then(Value::as_str).map(str::to_owned),
            width,
            height,
            distance_scale: num(units.and_then(|u| u.get("scale"))).filter(|s| *s > 0.0),
            distance_unit: units.and_then(|u| u.get("unit")).and_then(Value::as_str).map(str::to_owned),
            burgs,
            cells,
            routes,
            style,
        },
    })
}

/// Renomme des bourgs dans une sauvegarde `.map` (ligne 15), sans toucher au reste : sert à
/// garder la sauvegarde de l'univers cohérente avec les noms des lieux (`MAP_EDIT_SPEC.md`).
/// `None` si rien ne change (bourgs absents, supprimés, ou déjà à ce nom) : la sauvegarde est
/// alors gardée octet pour octet. Le résultat est du texte (non compressé), qu'Azgaar lit aussi.
pub fn rename_burgs(bytes: &[u8], renames: &std::collections::HashMap<u64, String>) -> Result<Option<Vec<u8>>, AzgaarError> {
    if renames.is_empty() {
        return Ok(None);
    }
    let text = decode(bytes)?;
    let text = protect_svg(&text);
    let mut records: Vec<String> = text.split(SEP).map(str::to_string).collect();
    let Some(record) = records.get(15) else { return Err(AzgaarError::InvalidJson("not an Azgaar .map file".into())) };
    let mut burgs: Value = bounded_record(record)?;
    let mut changed = false;
    for b in burgs.as_array_mut().into_iter().flatten() {
        let Some(obj) = b.as_object_mut() else { continue };
        if obj.get("removed").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(new) = obj.get("i").and_then(Value::as_u64).and_then(|i| renames.get(&i)) else { continue };
        if obj.get("name").and_then(Value::as_str) != Some(new.as_str()) {
            obj.insert("name".into(), Value::String(new.clone()));
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    records[15] = serde_json::to_string(&burgs).map_err(|e| AzgaarError::InvalidJson(e.to_string()))?;
    Ok(Some(records.join(SEP).into_bytes()))
}

/// Champ qui marque, dans un bourg Azgaar, le lieu de l'univers (catégorie) pour lequel
/// l'activité l'a créé (lieu créé à la main, `MAP_EDIT_SPEC.md`, M16).
pub const UNIVERSE_PLACE_FIELD: &str = "verseengine_place";

/// Bourgs créés pour des lieux de l'univers (marqués [`UNIVERSE_PLACE_FIELD`]) : lieu → bourg.
/// Les bourgs supprimés sont ignorés ; une sauvegarde illisible n'en a aucun.
pub fn placed_burgs(bytes: &[u8]) -> std::collections::HashMap<u64, u64> {
    let Ok(text) = decode(bytes) else { return Default::default() };
    let text = protect_svg(&text);
    let Some(record) = text.split(SEP).nth(15) else { return Default::default() };
    let Ok(burgs) = bounded_record(record) else { return Default::default() };
    burgs
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| !b.get("removed").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|b| {
            let place = b.get(UNIVERSE_PLACE_FIELD).and_then(Value::as_str)?.parse::<u64>().ok()?;
            Some((place, b.get("i").and_then(Value::as_u64)?))
        })
        .collect()
}

/// Champ qui marque, dans une route Azgaar, une route de l'univers ajoutée à la main (salon de la
/// route) : elle n'existait pas dans la carte, le bot l'y a écrite (`MAP_EDIT_SPEC.md`, M14).
pub const UNIVERSE_ROAD_FIELD: &str = "verseengine_road";

/// Ajoute à une sauvegarde `.map` une route Azgaar entre deux bourgs : une ligne directe d'un
/// bourg à l'autre (deux points, sur les cellules des bourgs), groupe `roads`, nommée comme la
/// route de l'univers et marquée par [`UNIVERSE_ROAD_FIELD`], avec ses liens de cellules (ligne
/// 36) comme Azgaar les construit (`buildLinks`). `None` : rien à faire (bourg absent, supprimé
/// ou sans cellule, ou route déjà écrite pour ce salon).
pub fn add_universe_road(bytes: &[u8], burg_a: u64, burg_b: u64, channel_id: u64, name: &str) -> Result<Option<Vec<u8>>, AzgaarError> {
    let text = decode(bytes)?;
    let text = protect_svg(&text);
    let mut records: Vec<String> = text.split(SEP).map(str::to_string).collect();
    if records.len() < 38 {
        records.resize(38, String::new());
    }
    let parse = |r: &str| -> Result<Value, AzgaarError> {
        if r.trim().is_empty() {
            return Ok(Value::Null);
        }
        bounded_record(r)
    };
    let burgs = parse(&records[15])?;
    let point = |id: u64| -> Option<(f64, f64, u64)> {
        let b = burgs.as_array()?.iter().find(|b| b.get("i").and_then(Value::as_u64) == Some(id))?;
        if b.get("removed").and_then(Value::as_bool).unwrap_or(false) {
            return None;
        }
        Some((num(b.get("x"))?, num(b.get("y"))?, b.get("cell").and_then(Value::as_u64)?))
    };
    let (Some(a), Some(b)) = (point(burg_a), point(burg_b)) else { return Ok(None) };
    let mut routes = parse(&records[37])?;
    if routes.is_null() {
        routes = Value::Array(vec![]);
    }
    let Some(list) = routes.as_array_mut() else { return Err(AzgaarError::InvalidJson("routes are not a list".into())) };
    let marker = channel_id.to_string();
    if list.iter().any(|r| r.get(UNIVERSE_ROAD_FIELD).and_then(Value::as_str) == Some(marker.as_str())) {
        return Ok(None);
    }
    let id = list.iter().filter_map(|r| r.get("i").and_then(Value::as_u64)).max().map_or(0, |m| m + 1);
    // Masse de terre : celle d'une route qui passe déjà par la cellule du premier bourg.
    let touches = |r: &Value, cell: u64| r.get("points").and_then(Value::as_array).is_some_and(|ps| ps.iter().any(|p| p.get(2).and_then(Value::as_u64) == Some(cell)));
    let feature = list.iter().find(|r| touches(r, a.2) || touches(r, b.2)).and_then(|r| r.get("feature").cloned()).unwrap_or(Value::from(0));
    list.push(serde_json::json!({
        "i": id,
        "group": "roads",
        "feature": feature,
        "name": name,
        "points": [[a.0, a.1, a.2], [b.0, b.1, b.2]],
        UNIVERSE_ROAD_FIELD: marker,
    }));
    let mut links = parse(&records[36])?;
    if !links.is_object() {
        links = Value::Object(Default::default());
    }
    if a.2 != b.2 {
        let obj = links.as_object_mut().expect("object");
        for (from, to) in [(a.2, b.2), (b.2, a.2)] {
            let entry = obj.entry(from.to_string()).or_insert_with(|| Value::Object(Default::default()));
            if let Some(e) = entry.as_object_mut() {
                e.insert(to.to_string(), Value::from(id));
            }
        }
    }
    let to_text = |v: &Value| serde_json::to_string(v).map_err(|e| AzgaarError::InvalidJson(e.to_string()));
    records[37] = to_text(&routes)?;
    records[36] = to_text(&links)?;
    Ok(Some(records.join(SEP).into_bytes()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// Sauvegarde minimale au format d'Azgaar 1.158 (lignes inutilisées vides).
    pub(crate) fn sample_map_text() -> String {
        let mut records = vec![String::new(); 56];
        records[0] = "1.158.0|File can be loaded in azgaar.github.io/Fantasy-Map-Generator|2026-11-19|424242|1600|1000|1795000000000".into();
        records[1] = r#"{"units":{"distance":{"scale":3,"unit":"mi"}},"lore":{"name":"Intreaulet"}}"#.into();
        // SVG contenant une fin de ligne CRLF (Azgaar la protège au chargement).
        records[5] = "<svg id=\"map\" width=\"1600\" height=\"1000\"><text>a\r\nb</text></svg>".into();
        records[6] = r#"{"spacing":10,"cellsX":2,"cellsY":1,"points":[[100,100],[900,500]]}"#.into();
        records[7] = "5,60".into();
        records[15] = r#"[{},{"i":1,"name":"Harwick","x":120.5,"y":80,"cell":1,"capital":1},{"i":2,"name":"Westham","x":130,"y":300,"cell":3},{"i":3,"name":"Ruine","x":1,"y":1,"removed":true}]"#.into();
        records[37] = r#"[{"i":0,"group":"roads","points":[[120.5,80,1],[140,150,2],[130,300,3]]}]"#.into();
        records.join("\r\n")
    }

    #[test]
    fn burgs_are_renamed_in_the_save_and_nothing_else_changes() {
        let renames: std::collections::HashMap<u64, String> = [(2, "Westham-sur-Mer".to_string()), (3, "Ruine relevée".to_string())].into_iter().collect();
        let out = rename_burgs(sample_map_text().as_bytes(), &renames).unwrap().expect("a burg was renamed");
        let f = parse_map_file(&out).unwrap();
        assert_eq!(f.map.burgs.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), vec!["Harwick", "Westham-sur-Mer"], "a removed burg stays removed");
        // Comparé au texte tel qu'Azgaar le lit (fins de ligne du SVG protégées).
        let (before, after) = (sample_map_text(), String::from_utf8(out).unwrap());
        let before = protect_svg(&before);
        let (b, a): (Vec<&str>, Vec<&str>) = (before.split(SEP).collect(), after.split(SEP).collect());
        assert_eq!(b.len(), a.len());
        assert!(b.iter().zip(&a).enumerate().all(|(i, (x, y))| i == 15 || x == y), "only the burgs record changes");
        // Rien à changer : la sauvegarde est gardée telle quelle.
        let same: std::collections::HashMap<u64, String> = [(1, "Harwick".to_string())].into_iter().collect();
        assert_eq!(rename_burgs(sample_map_text().as_bytes(), &same).unwrap(), None);
    }

    #[test]
    fn burgs_created_for_universe_places_are_found() {
        let text = sample_map_text().replace(
            r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true}]"#,
            r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true,"verseengine_place":"8"},{"i":4,"name":"Manuel","x":600,"y":400,"cell":7,"verseengine_place":"1100433828931194931"}]"#,
        );
        assert_eq!(placed_burgs(text.as_bytes()), [(1100433828931194931, 4)].into_iter().collect(), "removed burgs are ignored");
        assert!(placed_burgs(sample_map_text().as_bytes()).is_empty());
        assert!(placed_burgs(b"garbage").is_empty());
    }

    #[test]
    fn a_hand_made_road_is_written_into_the_save_once() {
        let mut text = sample_map_text();
        // Troisième bourg, sans route.
        text = text.replace(r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true}]"#, r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true},{"i":4,"name":"Isolé","x":600,"y":400,"cell":7}]"#);
        let before = parse_map_file(text.as_bytes()).unwrap();
        assert!(crate::activity::map::network::road_candidates(&before.map, &[1, 4], &Default::default(), false, 0.0).is_empty());
        let out = add_universe_road(text.as_bytes(), 1, 4, 555, "Harwick-Isolé").unwrap().expect("road written");
        let f = parse_map_file(&out).unwrap();
        assert_eq!(f.map.routes.len(), 2);
        let r = &f.map.routes[1];
        assert_eq!((r.id, r.group.as_deref(), r.points.len()), (Some(1), Some("roads"), 2));
        assert_eq!((r.points[0].cell, r.points[1].cell), (Some(1), Some(7)));
        // La route relie les deux bourgs comme une route importée (même appariement par bourgs).
        let c = crate::activity::map::network::road_candidates(&f.map, &[1, 4], &Default::default(), false, 0.0);
        assert_eq!(c.iter().map(|c| (c.burg_a.min(c.burg_b), c.burg_a.max(c.burg_b))).collect::<Vec<_>>(), vec![(1, 4)]);
        let after = String::from_utf8(out.clone()).unwrap();
        let records: Vec<&str> = after.split(SEP).collect();
        let links: Value = serde_json::from_str(records[36]).unwrap();
        assert_eq!((links["1"]["7"].as_u64(), links["7"]["1"].as_u64()), (Some(1), Some(1)));
        let routes: Value = serde_json::from_str(records[37]).unwrap();
        assert_eq!(routes[1][UNIVERSE_ROAD_FIELD], "555");
        assert_eq!(routes[1]["name"], "Harwick-Isolé");
        // Déjà écrite, ou bourg absent : rien à faire.
        assert_eq!(add_universe_road(&out, 1, 4, 555, "x").unwrap(), None);
        assert_eq!(add_universe_road(text.as_bytes(), 1, 3, 556, "x").unwrap(), None, "removed burg");
        assert_eq!(add_universe_road(text.as_bytes(), 1, 99, 557, "x").unwrap(), None, "unknown burg");
    }

    #[test]
    fn a_plain_save_is_read() {
        let f = parse_map_file(sample_map_text().as_bytes()).unwrap();
        assert_eq!(f.version, "1.158.0");
        assert_eq!((f.map.width, f.map.height), (1600.0, 1000.0));
        assert_eq!(f.map.name.as_deref(), Some("Intreaulet"));
        assert_eq!((f.map.distance_scale, f.map.distance_unit.as_deref()), (Some(3.0), Some("mi")));
        assert_eq!(f.map.burgs.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), vec!["Harwick", "Westham"], "removed burgs are skipped");
        assert_eq!(f.map.routes.len(), 1);
        assert_eq!(f.map.routes[0].points.len(), 3);
        assert_eq!(f.map.cells, vec![(100.0, 100.0, 5), (900.0, 500.0, 60)]);
        let svg = f.svg.unwrap();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>") && svg.contains("a\nb"), "CRLF inside the svg does not split records");
    }

    #[test]
    fn a_gzip_save_is_read() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(sample_map_text().as_bytes()).unwrap();
        let f = parse_map_file(&gz.finish().unwrap()).unwrap();
        assert_eq!(f.map.burgs.len(), 2);
    }

    #[test]
    fn an_old_base64_save_is_read() {
        let encoded = urlencoding::encode(&sample_map_text()).into_owned();
        let b64 = base64::engine::general_purpose::STANDARD.encode(encoded.as_bytes());
        assert_eq!(parse_map_file(b64.as_bytes()).unwrap().map.routes.len(), 1);
    }

    #[test]
    fn the_route_network_of_a_save_gives_road_candidates() {
        let f = parse_map_file(sample_map_text().as_bytes()).unwrap();
        let c = crate::activity::map::network::road_candidates(&f.map, &[1, 2], &Default::default(), false, 0.0);
        assert_eq!(c.len(), 1);
        // 3 mi par pixel, deux tronçons : (120,5 ; 80) → (140 ; 150) → (130 ; 300).
        let px = (19.5f64.powi(2) + 70f64.powi(2)).sqrt() + (10f64.powi(2) + 150f64.powi(2)).sqrt();
        assert!((c[0].distance_km - px * 3.0 * 1.609_344).abs() < 1e-6, "{}", c[0].distance_km);
    }

    #[test]
    fn other_files_are_refused() {
        assert!(parse_map_file(b"{\"info\":{}}").is_err());
        assert!(parse_map_file(b"\x89PNG\r\n\x1a\n").is_err());
        assert!(parse_map_file(b"").is_err());
        let mut no_burgs = sample_map_text();
        no_burgs = no_burgs.replace("Harwick", "").replace("Westham", "");
        assert!(matches!(parse_map_file(no_burgs.as_bytes()), Err(AzgaarError::NoBurgs)));
    }

    #[test]
    fn a_compression_bomb_is_refused() {
        // 300 Mo de zéros compressés en quelques centaines de Ko.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let chunk = vec![b'0'; 1 << 20];
        for _ in 0..300 {
            gz.write_all(&chunk).unwrap();
        }
        let bomb = gz.finish().unwrap();
        assert!(bomb.len() < 2 << 20);
        assert!(parse_map_file(&bomb).is_err());
    }

    /// Audit n°3 (activite A2) : 16 Mio de `0,` dans une ligne JSON (16 Ko compressés) faisaient
    /// monter la mémoire à près de 2 Gio. Refusé maintenant avant toute lecture, de même qu'une
    /// ligne de nombres démesurée ; la petite sauvegarde témoin passe.
    #[test]
    fn a_json_amplification_is_refused_before_reading() {
        for (record, bomb) in [(1usize, format!("[{}0]", "0,".repeat(8 << 20))), (1, format!("[{}0]", r#"{"":0},"#.repeat(2 << 20))), (7, "0,".repeat(MAX_CSV_VALUES + 1))] {
            let mut records: Vec<String> = protect_svg(&sample_map_text()).split(SEP).map(str::to_string).collect();
            records[record] = bomb;
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            gz.write_all(records.join(SEP).as_bytes()).unwrap();
            let bytes = gz.finish().unwrap();
            assert!(bytes.len() < 100_000);
            let start = std::time::Instant::now();
            let r = parse_map_file(&bytes).map(|f| f.version);
            assert!(matches!(r, Err(AzgaarError::TooLarge(_))), "record {record}: {r:?}");
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
        }
        assert!(parse_map_file(sample_map_text().as_bytes()).is_ok());
    }

    /// Audit n°3 (carte M6) : des nombres non finis dans le fichier ne font pas paniquer la lecture.
    #[test]
    fn infinite_numbers_are_ignored() {
        let text = sample_map_text()
            .replace("|1600|1000|", "|inf|1000|")
            .replace(r#""points":[[100,100],[900,500]]"#, r#""points":[["inf",100],[900,"NaN"],[1,1],[5,9],[1e300,2]],"spacing":"inf""#)
            .replace(r#""x":130,"y":300"#, r#""x":"inf","y":300"#);
        let f = parse_map_file(text.as_bytes()).unwrap();
        assert!(f.map.width.is_finite() && f.map.burgs.len() == 1);
        assert!(f.map.cells.iter().all(|c| c.0.is_finite() && c.1.is_finite()));
    }

    /// Vraie sauvegarde `.map` (fichier fourni par `AZGAAR_MAP_FILE`). Avec `AZGAAR_FULL_JSON`
    /// (export JSON « Full » de la même carte), vérifie que les deux donnent les mêmes données.
    #[test]
    #[ignore = "integration test: needs AZGAAR_MAP_FILE (a real Azgaar .map save)"]
    fn a_real_map_save_is_read() {
        let path = std::env::var("AZGAAR_MAP_FILE").expect("set AZGAAR_MAP_FILE");
        let f = parse_map_file(&std::fs::read(&path).unwrap()).expect("the save is read");
        assert!(f.map.width > 0.0 && f.map.height > 0.0);
        assert!(f.map.burgs.len() > 5 && !f.map.routes.is_empty() && !f.map.cells.is_empty());
        assert!(f.svg.as_deref().is_some_and(|s| s.starts_with("<svg") && s.ends_with("</svg>")), "svg record");
        let ids: Vec<u64> = f.map.burgs.iter().take(12).map(|b| b.id).collect();
        let roads = crate::activity::map::network::road_candidates(&f.map, &ids, &Default::default(), false, 6.0);
        assert!(roads.iter().all(|r| r.path.len() >= 2), "every road has a path");

        if let Ok(json) = std::env::var("AZGAAR_FULL_JSON") {
            let j = crate::activity::map::azgaar::parse(&std::fs::read_to_string(json).unwrap()).unwrap();
            assert_eq!((f.map.width, f.map.height), (j.width, j.height));
            assert_eq!(f.map.burgs, j.burgs, "same burgs");
            assert_eq!(f.map.routes.len(), j.routes.len(), "same routes");
            assert_eq!((f.map.distance_scale, f.map.distance_unit.clone()), (j.distance_scale, j.distance_unit.clone()));
            let jr = crate::activity::map::network::road_candidates(&j, &ids, &Default::default(), false, 6.0);
            assert_eq!(roads.len(), jr.len(), "same road candidates");
        }
        eprintln!(
            "{} {}: {}×{}, {} bourgs, {} routes, {} cellules, svg {} Ko, {} routes candidates pour 12 bourgs",
            f.map.name.as_deref().unwrap_or("?"), f.version, f.map.width, f.map.height, f.map.burgs.len(), f.map.routes.len(),
            f.map.cells.len(), f.svg.as_ref().map_or(0, |s| s.len() / 1024), roads.len()
        );
        // Densité du réseau complet : sert à dimensionner la répartition sur plusieurs serveurs.
        let all: Vec<u64> = f.map.burgs.iter().map(|b| b.id).collect();
        for sea in [false, true] {
            let full = crate::activity::map::network::road_candidates(&f.map, &all, &Default::default(), sea, 6.0);
            let linked: std::collections::HashSet<u64> = full.iter().flat_map(|r| [r.burg_a, r.burg_b]).collect();
            eprintln!(
                "réseau complet (maritime : {sea}) : {} routes, {} bourgs desservis, {:.2} routes par bourg desservi",
                full.len(), linked.len(), 2.0 * full.len() as f64 / linked.len().max(1) as f64
            );
        }
    }
}
