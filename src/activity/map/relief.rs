//! Icônes de relief (montagnes, collines, arbres…) calculées par Azgaar : lues dans la
//! sauvegarde (`pack.relief`, ou le SVG des anciennes versions) et gardées en forme compacte.

use serde_json::Value;

/// Types d'icônes et nombre de variantes (ordre = identifiant envoyé au client).
pub const RELIEF_TYPES: [(&str, u8); 14] = [
    ("mount", 6),
    ("mountSnow", 6),
    ("vulcan", 3),
    ("hill", 4),
    ("dune", 1),
    ("deciduous", 2),
    ("conifer", 1),
    ("coniferSnow", 1),
    ("acacia", 1),
    ("palm", 1),
    ("grass", 1),
    ("swamp", 2),
    ("cactus", 3),
    ("deadTree", 2),
];

/// Octets par icône : cellule u32, type u8, variante u8, taille u16 (centièmes), x f32, y f32.
pub const ICON_BYTES: usize = 16;
/// Icônes gardées au plus (3,2 Mo) : une carte d'Azgaar de 100 000 cellules en a quelques
/// dizaines de milliers ; au-delà, le reste est ignoré.
pub const MAX_ICONS: usize = 200_000;

/// Icône placée : coin haut-gauche et côté (avant le multiplicateur de taille du thème).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReliefIcon {
    pub cell: u32,
    pub kind: u8,
    pub variant: u8,
    pub x: f32,
    pub y: f32,
    pub s: f32,
}

pub fn encode(icons: &[ReliefIcon]) -> Vec<u8> {
    let mut out = Vec::with_capacity(icons.len() * ICON_BYTES);
    for i in icons {
        out.extend_from_slice(&i.cell.to_le_bytes());
        out.push(i.kind);
        out.push(i.variant);
        out.extend_from_slice(&((i.s * 100.0).round().clamp(0.0, 65535.0) as u16).to_le_bytes());
        out.extend_from_slice(&i.x.to_le_bytes());
        out.extend_from_slice(&i.y.to_le_bytes());
    }
    out
}

pub fn decode(bytes: &[u8]) -> Vec<ReliefIcon> {
    let f = |c: &[u8]| f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    bytes
        .chunks_exact(ICON_BYTES)
        .map(|c| ReliefIcon {
            cell: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
            kind: c[4],
            variant: c[5],
            s: u16::from_le_bytes([c[6], c[7]]) as f32 / 100.0,
            x: f(&c[8..12]),
            y: f(&c[12..16]),
        })
        .collect()
}

fn type_index(name: &str) -> Option<u8> {
    RELIEF_TYPES.iter().position(|(t, _)| *t == name).map(|i| i as u8)
}

/// Icône lue (type, variante, x, y, côté), avant le rattachement à sa cellule.
type Raw = (u8, u8, f64, f64, f64);

fn raw(kind: &str, variant: u64, x: f64, y: f64, s: f64) -> Option<Raw> {
    let k = type_index(kind)?;
    let max = RELIEF_TYPES[k as usize].1 as u64;
    (x.is_finite() && y.is_finite() && s.is_finite() && s > 0.0 && s < 1000.0).then_some((k, variant.clamp(1, max) as u8, x, y, s))
}

/// `pack.relief` (ligne 49, Azgaar récent) : `{type, variant?, set?, x, y, s}` ; les icônes de la
/// bibliothèque (`{icon}`) sont ignorées.
fn from_record(record: Option<&&str>) -> Vec<Raw> {
    let v = super::json(record);
    let Some(arr) = v.as_array() else { return vec![] };
    arr.iter()
        .filter_map(|i| {
            let n = |k: &str| i.get(k).and_then(Value::as_f64);
            raw(i.get("type")?.as_str()?, i.get("variant").and_then(Value::as_u64).unwrap_or(1), n("x")?, n("y")?, n("s")?)
        })
        .take(MAX_ICONS)
        .collect()
}

/// Anciennes versions : icônes dessinées dans le SVG, `<use href="#relief-mount-1" x y width>`
/// dans le groupe `terrain`.
fn from_svg(record: Option<&&str>) -> Vec<Raw> {
    let Some(svg) = record else { return vec![] };
    let Some(start) = svg.find("id=\"terrain\"") else { return vec![] };
    let Some(open_end) = svg[start..].find('>').map(|e| start + e) else { return vec![] };
    if svg[..open_end].ends_with('/') {
        return vec![];
    }
    let end = svg[open_end..].find("</g>").map_or(svg.len(), |e| open_end + e);
    let attr = |tag: &str, name: &str| -> Option<String> {
        let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        Some(tag[at..at + tag[at..].find('"')?].to_string())
    };
    svg[open_end..end]
        .split("<use")
        .skip(1)
        .filter_map(|t| {
            let tag = &t[..t.find('>').unwrap_or(t.len())];
            let href = attr(tag, "href").or_else(|| attr(tag, "xlink:href"))?;
            let (kind, variant) = href.strip_prefix("#relief-")?.rsplit_once('-')?;
            let num = |n: &str| attr(tag, n)?.parse::<f64>().ok();
            raw(kind, variant.parse().ok()?, num("x")?, num("y")?, num("width")?)
        })
        .take(MAX_ICONS)
        .collect()
}

/// Icônes de relief de la sauvegarde, dans l'ordre de dessin d'Azgaar, chacune rattachée à la
/// cellule du pack sous son centre (`cell_at`). Les sauvegardes faites par l'activité les ont
/// toujours (le pont les fait calculer par Azgaar avant l'export) ; un `.map` envoyé à la main
/// dont le calque n'a jamais été affiché n'en a pas.
pub(super) fn read(records: &[&str], cell_at: impl Fn(f64, f64) -> Option<usize>) -> Vec<ReliefIcon> {
    let mut icons = from_record(records.get(49));
    if icons.is_empty() {
        icons = from_svg(records.get(5));
    }
    icons
        .into_iter()
        .enumerate()
        .take_while(|(k, _)| !k.is_multiple_of(4096) || !crate::activity::heavy::over_budget())
        .filter_map(|(_, (kind, variant, x, y, s))| {
            let cell = cell_at(x + s / 2.0, y + s / 2.0)?;
            Some(ReliefIcon { cell: cell as u32, kind, variant, x: x as f32, y: y as f32, s: s as f32 })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_round_trip_through_bytes() {
        let i = ReliefIcon { cell: 70000, kind: 3, variant: 2, x: 12.5, y: -3.25, s: 20.84 };
        let back = decode(&encode(&[i]));
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].cell, back[0].kind, back[0].variant, back[0].x, back[0].y), (70000, 3, 2, 12.5, -3.25));
        assert!((back[0].s - 20.84).abs() < 0.006);
    }

    #[test]
    fn icons_are_read_from_the_save_or_the_old_svg() {
        let mut recs = vec![""; 50];
        recs[49] = r#"[{"type":"mount","variant":3,"x":10,"y":20,"s":30},{"type":"hill","x":1,"y":2,"s":8,"set":"gray"},{"icon":"🌲","x":1,"y":1,"s":5},{"type":"magic","x":1,"y":1,"s":5},{"type":"palm","variant":9,"x":5,"y":5,"s":10}]"#;
        let icons = read(&recs, |x, _| Some(if x < 15.0 { 1 } else { 2 }));
        let got: Vec<_> = icons.iter().map(|i| (i.cell, RELIEF_TYPES[i.kind as usize].0, i.variant, i.x, i.s)).collect();
        assert_eq!(got, vec![(2, "mount", 3, 10.0, 30.0), (1, "hill", 1, 1.0, 8.0), (1, "palm", 1, 5.0, 10.0)]);
        // Centre hors de toute cellule : icône ignorée.
        assert!(read(&recs, |_, _| None).is_empty());

        let mut old = vec![""; 50];
        old[5] = r##"<svg><g id="terrain" set="simple"><use href="#relief-deciduous-2" x="4" y="5" width="16" height="16"/><use xlink:href="#relief-mountSnow-1" x="1.5" y="2" width="30"/></g><g id="x"><use href="#relief-hill-1" x="0" y="0" width="5"/></g></svg>"##;
        let icons = read(&old, |_, _| Some(0));
        assert_eq!(icons.iter().map(|i| (i.kind, i.variant, i.x, i.s)).collect::<Vec<_>>(), vec![(5, 2, 4.0, 16.0), (1, 1, 1.5, 30.0)]);
        old[5] = r##"<svg><g id="terrain" set="simple"/><use href="#relief-hill-1" x="0" y="0" width="5"/></svg>"##;
        assert!(read(&old, |_, _| Some(0)).is_empty());
    }
}

/// Relevé sur de vraies sauvegardes : `AZGAAR_MAP_DIR=<dossier> cargo test relief_survey -- --ignored --nocapture`.
#[cfg(test)]
mod survey {
    #[test]
    #[ignore]
    fn relief_survey() {
        // Outil lancé à la main : sans `AZGAAR_MAP_DIR` (CI), il ne fait rien.
        let Ok(dir) = std::env::var("AZGAAR_MAP_DIR") else { return eprintln!("AZGAAR_MAP_DIR absent : outil ignoré") };
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "map")).collect();
        files.sort();
        for f in files {
            let t = std::time::Instant::now();
            let m = crate::activity::map::azgaar_file::parse_map_file(&std::fs::read(&f).unwrap()).unwrap();
            let ms = t.elapsed().as_millis();
            let pack = m.map.style.as_ref().and_then(|s| s.pack.as_ref());
            let icons = pack.map(|p| super::decode(&p.relief)).unwrap_or_default();
            let mut by = [0usize; 14];
            for i in &icons {
                by[i.kind as usize] += 1;
            }
            println!("{:?}: {} icônes ({} Ko), parse {} ms, par type {:?}", f.file_name().unwrap(), icons.len(), icons.len() * super::ICON_BYTES / 1024, ms, by);
        }
    }
}
