import { describe, expect, it } from 'vitest';
import { isStaleChunk, parseRelease } from './liveUpdate';

describe('parseRelease', () => {
  it('reads the entry script and stylesheets of a build', () => {
    const html = `<!doctype html><html><head>
      <script type="module" crossorigin src="/assets/index-AbC123.js"></script>
      <link rel="modulepreload" crossorigin href="/assets/vendor-X.js">
      <link rel="stylesheet" crossorigin href="/assets/index-Def456.css">
      </head><body><div id="root"></div></body></html>`;
    expect(parseRelease(html)).toEqual({ script: '/assets/index-AbC123.js', styles: ['/assets/index-Def456.css'] });
  });
  it('ignores the development page', () => {
    expect(parseRelease('<script type="module" src="/src/main.tsx"></script>')).toBeNull();
    expect(parseRelease('')).toBeNull();
  });
});

describe('isStaleChunk', () => {
  it('recognises a missing window file in every browser', () => {
    expect(isStaleChunk(new TypeError('Failed to fetch dynamically imported module: https://x/assets/ItemEditor-DCL.js'))).toBe(true);
    expect(isStaleChunk(new TypeError('Importing a module script failed.'))).toBe(true);
    expect(isStaleChunk(new Error('error loading dynamically imported module'))).toBe(true);
    expect(isStaleChunk(new Error('Cannot read properties of undefined'))).toBe(false);
  });
});
