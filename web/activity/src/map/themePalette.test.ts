import { describe, expect, it } from 'vitest';
import { DEFAULT_PALETTE } from './azgaarStyle';
import type { MapTheme } from './mapTheme';
import { paletteOf } from './themePalette';

const theme = (over: Partial<MapTheme>): MapTheme => ({
  id: 'ancient', dark: false,
  ocean: { base: '#000000', bands: { render: true, count: 2, color: '#000000', shore: '#ffffff', opacity: 1 } },
  land: { fill: '#e3dfce' }, biomes: { opacity: 0.5, blur: 0 }, states: { opacity: 0.4 },
  coast: { stroke: '#112233', width: 1, opacity: 1 }, lakes: { fill: '#445566', stroke: '#000000', opacity: 1 },
  rivers: { fill: '#0000ff', opacity: 1 }, borders: { stroke: '#000000', width: 1, dash: '', opacity: 1, linecap: 'butt' },
  relief: { opacity: 1, set: 'simple', size: 1, stroke: '#5c5c70' }, labels: { font: 'serif', fill: '#000000', halo: '#ffffff', haloOpacity: 1 },
  burgs: { fill: '#ffffff', stroke: '#000000' }, routes: { stroke: '#000000', width: 1, dash: '', opacity: 1 },
  fog: { fill: '#30426f' }, texture: null, vignette: null, filter: null, ...over,
});

describe('paletteOf', () => {
  it('keeps the historic colors for the default style', () => {
    expect(paletteOf(undefined)).toBe(DEFAULT_PALETTE);
    expect(paletteOf(theme({ id: 'default' }))).toBe(DEFAULT_PALETTE);
  });

  it('paints the shore bands then the open sea', () => {
    const p = paletteOf(theme({}));
    expect(p.ocean(1)).toEqual([255, 255, 255]);
    expect(p.ocean(4)).toEqual([127.5, 127.5, 127.5]);
    expect(p.ocean(50)).toEqual([0, 0, 0]);
    const flat = paletteOf(theme({ ocean: { base: '#102030', bands: { render: false, count: 5, color: '#000000', shore: '#ffffff', opacity: 1 } } }));
    expect(flat.ocean(0)).toEqual([16, 32, 48]);
  });

  it('lays biomes over the land color with the style opacity', () => {
    const p = paletteOf(theme({}));
    expect(p.land([0, 0, 0])).toEqual([227 / 2, 223 / 2, 206 / 2]);
    expect(p.lake).toEqual([68, 85, 102]);
    expect(p.coast).toEqual([17, 34, 51]);
  });
});

describe('readableLabel', async () => {
  const { readableLabel, contrast } = await import('./themePalette');
  const { THEMES: MAP_THEMES } = await import('./themes');
  it('keeps every style readable', () => {
    for (const t of Object.values(MAP_THEMES)) {
      const l = readableLabel(t.labels);
      expect(contrast(l.fill, l.halo), t.id).toBeGreaterThanOrEqual(4.5);
      expect(l.haloOpacity, t.id).toBeGreaterThanOrEqual(0.85);
    }
  });
  it('gives white text a dark halo', () => {
    expect(readableLabel({ font: 'serif', fill: '#ffffff', halo: '#ffffff', haloOpacity: 0.8 }).halo).toBe('#14141c');
  });
});
