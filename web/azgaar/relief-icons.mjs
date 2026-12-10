// Génère web/activity/public/relief/<jeu>.json : les icônes de relief d'Azgaar (licence MIT),
// une entrée par case type-variante, comme `aliasSlots` (une variante absente reprend l'art du
// même type, sinon celui de son repli : volcan → montagne, cactus → dune…).
//
// Lancer depuis la racine du dépôt :
//   docker run --rm -v "$PWD":/w -w /w node:22-bookworm-slim node web/azgaar/relief-icons.mjs

import fs from 'node:fs';
import path from 'node:path';

const SRC = 'web/azgaar/.work/src/assets/icons/relief';
const OUT = 'web/activity/public/relief';
const TYPES = [
  ['mount', 6], ['mountSnow', 6, 'mount'], ['vulcan', 3, 'mount'], ['hill', 4], ['dune', 1],
  ['deciduous', 2], ['conifer', 1], ['coniferSnow', 1, 'conifer'], ['acacia', 1], ['palm', 1],
  ['grass', 1], ['swamp', 2], ['cactus', 3, 'dune'], ['deadTree', 2, 'dune'],
];

function resolve(type, variant, art) {
  const seen = new Set();
  for (let t = type; t && !seen.has(t); t = TYPES.find((e) => e[0] === t)?.[2]) {
    seen.add(t);
    const c = art.filter((k) => k.startsWith(t + '-')).sort((a, b) => +a.split('-').pop() - +b.split('-').pop());
    if (c.length) return c[(variant - 1) % c.length];
  }
  throw new Error(`pas d'icône pour ${type}-${variant}`);
}

fs.mkdirSync(OUT, { recursive: true });
for (const set of fs.readdirSync(SRC).sort()) {
  const files = fs.readdirSync(path.join(SRC, set)).filter((f) => f.endsWith('.svg'));
  const art = {};
  for (const f of files) {
    const text = fs.readFileSync(path.join(SRC, set, f), 'utf8').replace(/<\?xml[^>]*>/, '').trim();
    const m = text.match(/^<svg([^>]*)>([\s\S]*)<\/svg>$/);
    if (!m) throw new Error('svg illisible : ' + f);
    const attrs = {};
    for (const [, k, v] of m[1].matchAll(/([\w:-]+)="([^"]*)"/g)) attrs[k] = v;
    const keep = Object.entries(attrs).filter(([k]) => !['xmlns', 'viewBox', 'width', 'height'].includes(k) && !k.startsWith('xmlns:'));
    art[f.slice(0, -4)] = { v: attrs.viewBox, a: Object.fromEntries(keep), b: m[2].replace(/\s+/g, ' ').trim() };
  }
  const slots = {};
  for (const [type, variants] of TYPES) for (let v = 1; v <= variants; v++) slots[`${type}-${v}`] = resolve(type, v, Object.keys(art));
  fs.writeFileSync(path.join(OUT, set + '.json'), JSON.stringify({ art, slots }));
  console.log(set, Object.keys(art).length, 'icônes', fs.statSync(path.join(OUT, set + '.json')).size, 'octets');
}
fs.copyFileSync('web/azgaar/.work/LICENSE', path.join(OUT, 'LICENSE-azgaar.txt'));
