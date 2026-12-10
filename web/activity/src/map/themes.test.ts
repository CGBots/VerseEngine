import { describe, expect, it } from 'vitest';
import { MAP_THEME_IDS } from './mapTheme';
import { THEMES as MAP_THEMES } from './themes';

// Pas de @types/node dans ce projet : `import.meta.glob` liste les fichiers réellement présents.
const TEXTURES = Object.keys(import.meta.glob('../../public/themes/textures/*')).map((f) => f.split('/').pop());
const HEX = /^#[0-9a-f]{6}$/;

function colors(t: (typeof MAP_THEMES)[keyof typeof MAP_THEMES]): string[] {
  return [
    t.ocean.base, t.ocean.bands.color, t.ocean.bands.shore, t.land.fill, t.coast.stroke, t.lakes.fill,
    t.lakes.stroke, t.rivers.fill, t.borders.stroke, t.labels.fill, t.labels.halo, t.burgs.fill,
    t.burgs.stroke, t.routes.stroke, t.fog.fill, ...(t.vignette ? [t.vignette.fill] : []),
  ];
}

describe('MAP_THEMES', () => {
  it('définit chaque style avec son identifiant', () => {
    expect(Object.keys(MAP_THEMES).sort()).toEqual([...MAP_THEME_IDS].sort());
    for (const id of MAP_THEME_IDS) expect(MAP_THEMES[id].id).toBe(id);
  });

  it.each(MAP_THEME_IDS)('%s : couleurs #rrggbb, opacités dans [0,1], polices génériques', (id) => {
    const t = MAP_THEMES[id];
    for (const c of colors(t)) expect(c).toMatch(HEX);
    const ops = [
      t.ocean.bands.opacity, t.biomes.opacity, t.states.opacity, t.coast.opacity, t.lakes.opacity,
      t.rivers.opacity, t.borders.opacity, t.relief.opacity, t.labels.haloOpacity, t.routes.opacity,
      ...(t.texture ? [t.texture.opacity] : []), ...(t.vignette ? [t.vignette.opacity] : []),
    ];
    for (const o of ops) {
      expect(o).toBeGreaterThanOrEqual(0);
      expect(o).toBeLessThanOrEqual(1);
    }
    expect(t.labels.font).toMatch(/(serif|sans-serif|monospace|cursive)$/);
    expect(typeof t.borders.dash).toBe('string');
  });

  it('les textures référencées existent', () => {
    for (const id of MAP_THEME_IDS) {
      const tex = MAP_THEMES[id].texture;
      if (!tex) continue;
      expect(tex.href).toMatch(/^themes\/textures\/[^/]+$/);
      expect(TEXTURES, tex.href).toContain(tex.href.split('/').pop());
    }
  });

  it('reprend les valeurs des préréglages Azgaar', () => {
    expect(MAP_THEMES.ancient.land.fill).toBe('#e3dfce');
    expect(MAP_THEMES.atlas.borders.dash).toBe('4 2 0 2');
    expect(MAP_THEMES.monochrome.filter).toBe('grayscale');
    expect(MAP_THEMES.default.ocean.base).toBe('#466eab');
    expect(MAP_THEMES.default.rivers.fill).toBe('#5d97bb');
    expect(MAP_THEMES.cyberpunk.dark).toBe(true);
    expect(MAP_THEMES.ancient.dark).toBe(false);
    expect(MAP_THEMES.ancient.texture).toMatchObject({ href: 'themes/textures/antique-small.jpg', opacity: 0.6, over: 'all' });
    expect(MAP_THEMES.night.texture?.over).toBe('water');
    expect(MAP_THEMES.clean.ocean.bands.render).toBe(false);
    expect(MAP_THEMES.clean.biomes.blur).toBe(7);
  });
});
