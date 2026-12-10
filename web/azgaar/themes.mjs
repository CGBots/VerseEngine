// Génère web/activity/src/map/themes.generated.ts à partir des préréglages de style d'Azgaar.
//
// Lancer depuis la racine du dépôt (il n'y a pas de node dans WSL) :
//   docker run --rm -v "$PWD":/w -w /w node:22-bookworm-slim node web/azgaar/themes.mjs
//
// Sources :
//  - 14 préréglages : web/activity/public/azgaar/styles/*.json ;
//  - « default » : ce n'est pas un fichier JSON mais l'objet `defaults` intégré au build d'Azgaar
//    (web/activity/public/azgaar/styles-*.js, littéral `{biomes:{attrs:...}...}`), extrait ici tel quel ;
//  - un attribut ABSENT d'un préréglage reprend la valeur du « default » ;
//    un attribut `null` signifie « Azgaar retire l'attribut » : valeur du navigateur (opacité 1,
//    pas de pointillé, `butt`), sauf pour les couleurs où l'on reprend celle du « default ».
// Textures : les images référencées doivent exister dans web/activity/public/themes/textures/
// (copiées à la main, les deux plus lourdes réduites) ; le script avertit si l'une manque.
//
// Règle `dark` : luminance relative (sRGB) moyenne de la mer (ocean.base) et des terres (land.fill)
// < 0.30 => interface sombre. (cyberpunk, night, monochrome ; les autres restent clairs.)

import fs from 'node:fs';
import path from 'node:path';

const ROOT = process.cwd();
const AZGAAR = path.join(ROOT, 'web/activity/public/azgaar');
const OUT = path.join(ROOT, 'web/activity/src/map/themes.generated.ts');
const TEX_DIR = path.join(ROOT, 'web/activity/public/themes/textures');

const IDS = ['default', 'ancient', 'atlas', 'cinderwood', 'clean', 'cyberpunk', 'darkSeas', 'frostbite', 'gloom', 'ink', 'light', 'monochrome', 'night', 'pale', 'watercolor'];

// ---- Valeurs par défaut d'Azgaar (extraites du bundle) -------------------------------------
function loadDefaults() {
  const file = fs.readdirSync(AZGAAR).filter((f) => /^styles-.*\.js$/.test(f) && !f.startsWith('styles-legacy')).find((f) => /\w=\{biomes:\{attrs:/.test(fs.readFileSync(path.join(AZGAAR, f), 'utf8')));
  if (!file) throw new Error('defaults d\'Azgaar introuvables dans ' + AZGAAR);
  const text = fs.readFileSync(path.join(AZGAAR, file), 'utf8');
  const start = text.indexOf('{', text.search(/\w=\{biomes:\{attrs:/));
  let depth = 0;
  let quote = null;
  let end = start;
  for (; end < text.length; end++) {
    const c = text[end];
    if (quote) {
      if (c === '\\') end++;
      else if (c === quote) quote = null;
      continue;
    }
    if (c === '`' || c === '"' || c === "'") quote = c;
    else if (c === '{') depth++;
    else if (c === '}' && --depth === 0) break;
  }
  // Littéral pur (aucun appel de fonction : vérifié), évalué isolément.
  return new Function('return ' + text.slice(start, end + 1))();
}

const defaults = loadDefaults();
const presets = { default: defaults };
for (const id of IDS.filter((i) => i !== 'default')) {
  presets[id] = JSON.parse(fs.readFileSync(path.join(AZGAAR, 'styles', id + '.json'), 'utf8'));
}

// ---- Outils ----------------------------------------------------------------------------------
const get = (o, p) => p.split('.').reduce((a, k) => (a && typeof a === 'object' ? a[k] : undefined), o);

/** Valeur d'un attribut : absent => « default » ; null => `whenNull` (valeur du navigateur). */
function val(id, p, whenNull) {
  let v = get(presets[id], p);
  if (v === undefined) v = get(defaults, p);
  return v === null || v === undefined ? whenNull : v;
}
/** Comme `val`, mais null => valeur du « default » (couleurs, épaisseurs). */
function valD(id, p, fallback) {
  let v = get(presets[id], p);
  if (v === undefined || v === null) v = get(defaults, p);
  return v === null || v === undefined ? fallback : v;
}

const NAMED = { white: '#ffffff', black: '#000000' };
function hex(c) {
  if (typeof c !== 'string') throw new Error('couleur invalide : ' + c);
  let s = c.trim().toLowerCase();
  if (NAMED[s]) return NAMED[s];
  if (/^#[0-9a-f]{3}$/.test(s)) s = '#' + [...s.slice(1)].map((x) => x + x).join('');
  if (!/^#[0-9a-f]{6}$/.test(s)) throw new Error('couleur non gérée : ' + c);
  return s;
}
const num = (v) => Math.round(Number(v) * 1000) / 1000;
const dash = (v) => {
  if (v === null || v === undefined) return '';
  const s = String(v).trim();
  return s.split(/[\s,]+/).every((t) => Number(t) === 0) ? '' : s;
};
function lum(h) {
  const f = (i) => {
    const c = parseInt(h.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(1) + 0.7152 * f(3) + 0.0722 * f(5);
}
function blur(f) {
  if (!f) return 0;
  const m = /url\(#blur(\d+(?:\.\d+)?)\)/.exec(f) || /blur\((\d+(?:\.\d+)?)px\)/.exec(f);
  if (m) return Number(m[1]);
  return /splotch|blur/i.test(f) ? 3 : 0; // #splotch, #bluredSplotch, #blurFilter : flou léger
}

const SERIF = ['Almendra SC', 'Cinzel', 'Eagle Lake', 'IM Fell English', 'UnifrakturMaguntia', 'Pirata One', 'Georgia', 'Times New Roman', 'Snowburst One'];
const SANS = ['Arial', 'Arima Madurai', 'Comfortaa', 'Iceberg', 'Orbitron'];
const MONO = ['Courier New'];
const CURSIVE = ['Gloria Hallelujah', 'Great Vibes', 'Lugrasimo', 'Tapestry', 'Underdog'];
function fontStack(name) {
  const q = `"${name}"`;
  if (SERIF.includes(name)) return name === 'Georgia' ? 'Georgia, serif' : name === 'Times New Roman' ? `${q}, Times, serif` : `${q}, Georgia, serif`;
  if (SANS.includes(name)) return name === 'Arial' ? 'Arial, Helvetica, sans-serif' : `${q}, Arial, sans-serif`;
  if (MONO.includes(name)) return `${q}, monospace`;
  if (CURSIVE.includes(name)) return `${q}, "Comic Sans MS", cursive`;
  throw new Error('police inconnue : ' + name);
}

function texture(id) {
  const href = get(presets[id], 'texture.options.href') ?? get(defaults, 'texture.options.href');
  // « default » : le calque est éteint dans les préréglages de couches d'Azgaar et son opacité n'est
  // pas définie (donc 1, une marbrure opaque qui masquerait les terres) : on n'en pose pas.
  if (id === 'default' || !href) return null;
  const file = path.basename(href);
  if (!fs.existsSync(path.join(TEX_DIR, file))) console.warn(`ATTENTION : texture absente ${file}`);
  const mask = get(presets[id], 'texture.attrs.mask');
  const over = mask === 'url(#land)' ? 'land' : mask === 'url(#water)' ? 'water' : 'all';
  return { href: 'themes/textures/' + file, opacity: num(val(id, 'texture.attrs.opacity', 1)), over };
}

function labels(id) {
  const g = 'labels.groups.city.attrs.';
  const stroke = get(presets[id], g + 'stroke');
  const sw = Number(get(presets[id], g + 'stroke-width') ?? get(defaults, g + 'stroke-width') ?? 0);
  const shadow = get(presets[id], g + 'style') ?? get(defaults, g + 'style') ?? '';
  const sh = /#[0-9a-f]{3,6}\b|\b(?:white|black)\b/i.exec(shadow);
  let halo = '#ffffff';
  let haloOpacity = 0;
  if (stroke && sw > 0) {
    halo = hex(stroke);
    haloOpacity = 1;
  } else if (sh) {
    halo = hex(sh[0]);
    haloOpacity = 0.8;
  }
  const family = val(id, g + 'font-family', 'Georgia');
  return { font: fontStack(family), fill: hex(valD(id, g + 'fill', '#3e3e4b')), halo, haloOpacity };
}

function theme(id) {
  const base = hex(valD(id, 'ocean.groups.base.attrs.fill'));
  const land = hex(valD(id, 'landmass.attrs.fill'));
  const b = 'ocean.options.bands.';
  const bi = 'burgIcons.groups.city.groups.icons.attrs.';
  const bd = 'borders.groups.stateBorders.attrs.';
  const rd = 'routes.groups.roads.attrs.';
  const vOp = Number(val(id, 'vignette.attrs.opacity', 1));
  return {
    id,
    dark: (lum(base) + lum(land)) / 2 < 0.3,
    ocean: {
      base,
      bands: { render: !!valD(id, b + 'render', false), count: Number(valD(id, b + 'count', 5)), color: hex(valD(id, b + 'color')), shore: hex(valD(id, b + 'shore')), opacity: num(val(id, b + 'opacity', 1)) },
    },
    land: { fill: land },
    biomes: { opacity: num(val(id, 'biomes.attrs.opacity', 1)), blur: blur(val(id, 'biomes.attrs.filter', null)) },
    states: { opacity: num(val(id, 'states.groups.statesBody.attrs.opacity', 1)) },
    coast: { stroke: hex(valD(id, 'coastline.groups.sea_island.attrs.stroke')), width: num(valD(id, 'coastline.groups.sea_island.attrs.stroke-width', 0.3)), opacity: num(val(id, 'coastline.groups.sea_island.attrs.opacity', 1)) },
    lakes: { fill: hex(valD(id, 'lakes.groups.freshwater.attrs.fill')), stroke: hex(valD(id, 'lakes.groups.freshwater.attrs.stroke')), opacity: num(val(id, 'lakes.groups.freshwater.attrs.opacity', 1)) },
    rivers: { fill: hex(valD(id, 'rivers.groups.regular.attrs.fill')), opacity: num(val(id, 'rivers.groups.regular.attrs.opacity', 1)) },
    borders: { stroke: hex(valD(id, bd + 'stroke')), width: num(valD(id, bd + 'stroke-width', 1)), dash: dash(val(id, bd + 'stroke-dasharray', null)), opacity: num(val(id, bd + 'opacity', 1)), linecap: val(id, bd + 'stroke-linecap', 'butt') },
    relief: { opacity: num(val(id, 'relief.attrs.opacity', 1)), set: valD(id, 'relief.options.set', 'simple'), size: num(valD(id, 'relief.options.size', 1)), stroke: hex(valD(id, 'relief.attrs.stroke', '#5c5c70')) },
    labels: labels(id),
    burgs: { fill: hex(valD(id, bi + 'fill')), stroke: hex(valD(id, bi + 'stroke')) },
    routes: { stroke: hex(valD(id, rd + 'stroke')), width: num(valD(id, rd + 'stroke-width', 0.7)), dash: dash(val(id, rd + 'stroke-dasharray', null)), opacity: num(val(id, rd + 'opacity', 1)) },
    fog: { fill: hex(valD(id, 'fogging.attrs.fill')) },
    texture: texture(id),
    vignette: vOp > 0 ? { fill: hex(valD(id, 'vignette.attrs.fill')), opacity: num(vOp) } : null,
    filter: /grayscale/.test(val(id, 'map.attrs.filter', '') || '') ? 'grayscale' : null,
  };
}

const themes = Object.fromEntries(IDS.map((id) => [id, theme(id)]));
const ts = `// Fichier GÉNÉRÉ par web/azgaar/themes.mjs : ne pas modifier à la main.
// Valeurs issues des préréglages de style d'Azgaar Fantasy Map Generator (MIT).
/* eslint-disable */
import type { AzgaarThemeId, MapTheme } from './mapTheme';

export const MAP_THEMES: Record<AzgaarThemeId, MapTheme> = ${JSON.stringify(themes, null, 2)};
`;
fs.writeFileSync(OUT, ts);
for (const id of IDS) console.log(id.padEnd(11), themes[id].dark ? 'dark ' : 'light', themes[id].texture?.href ?? '-');
