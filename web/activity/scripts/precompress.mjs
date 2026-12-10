// Prépare les versions compressées (.br et .gz) des fichiers texte du build, servies telles quelles
// par le bot (`ServeDir::precompressed_br/gzip`) : rien n'est compressé à la volée.
// Usage : node scripts/precompress.mjs [dossier=dist]
import { readdirSync, readFileSync, statSync, writeFileSync, rmSync } from 'node:fs';
import { join, extname } from 'node:path';
import { brotliCompressSync, gzipSync, constants } from 'node:zlib';

const ROOT = process.argv[2] ?? 'dist';
const TEXT = new Set(['.js', '.mjs', '.css', '.html', '.svg', '.json', '.txt', '.xml', '.ftl', '.wasm', '.ttf', '.otf']);
const MIN_BYTES = 1024;

let files = 0;
let before = 0;
let after = 0;
function walk(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    const st = statSync(path);
    if (st.isDirectory()) {
      walk(path);
      continue;
    }
    if (name.endsWith('.br') || name.endsWith('.gz')) continue;
    // Anciennes versions d'un fichier trop petit ou non textuel : supprimées.
    if (!TEXT.has(extname(name)) || st.size < MIN_BYTES) {
      rmSync(`${path}.br`, { force: true });
      rmSync(`${path}.gz`, { force: true });
      continue;
    }
    const raw = readFileSync(path);
    const br = brotliCompressSync(raw, { params: { [constants.BROTLI_PARAM_QUALITY]: 11, [constants.BROTLI_PARAM_SIZE_HINT]: raw.length } });
    const gz = gzipSync(raw, { level: 9 });
    writeFileSync(`${path}.br`, br);
    writeFileSync(`${path}.gz`, gz);
    files += 1;
    before += raw.length;
    after += br.length;
  }
}
walk(ROOT);
console.log(`précompression : ${files} fichiers, ${(before / 1e6).toFixed(1)} Mo → ${(after / 1e6).toFixed(1)} Mo (brotli)`);
