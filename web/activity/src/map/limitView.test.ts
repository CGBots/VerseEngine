import { describe, expect, it } from 'vitest';
import { explorableArea, limitView, wheelFactor } from '../components/MapView2D';

describe('limitView', () => {
  it('never zooms out past the whole map, and centers it then', () => {
    // Carte 2000 × 1000 sur un écran 2:1 : au plus 2000 de large.
    const v = limitView({ x: -3000, y: -1500, w: 8000, h: 4000 }, 2000, 1000, 2);
    expect(v).toEqual({ x: 0, y: 0, w: 2000, h: 1000 });
    // Écran plus haut que la carte : la hauteur visible borne aussi (1000 × 1 = 1000 de haut, 2000 de large).
    const tall = limitView({ x: 0, y: 0, w: 5000, h: 5000 }, 2000, 1000, 1);
    expect(Math.max(tall.w, tall.h)).toBeCloseTo(2000);
  });
  it('keeps the view center on the map, and leaves normal zooms alone', () => {
    const v = limitView({ x: 5000, y: 5000, w: 200, h: 100 }, 2000, 1000, 2);
    expect(v.x + v.w / 2).toBe(2000);
    expect(v.y + v.h / 2).toBe(1000);
    const ok = { x: 100, y: 100, w: 400, h: 200 };
    expect(limitView(ok, 2000, 1000, 2)).toEqual(ok);
  });
});

describe('explorable area', () => {
  it('stops the zoom out at the area and keeps the view inside it', () => {
    const area = { x: 1000, y: 200, w: 400, h: 300 };
    const v = limitView({ x: 0, y: 0, w: 2000, h: 1000 }, 2000, 1000, 2, area);
    expect(v).toEqual({ x: 900, y: 200, w: 600, h: 300 });
    const far = limitView({ x: 0, y: 0, w: 100, h: 50 }, 2000, 1000, 2, area);
    expect([far.x + far.w / 2, far.y + far.h / 2]).toEqual([1000, 200]);
  });
  it('is the fog focus, else the imported zone, else the whole map, with a margin', () => {
    const map = { width: 2000, height: 1000, zone: { polygon: [[1000, 200], [1400, 200], [1400, 500]] as [number, number][], outside: 'grey' as const } };
    expect(explorableArea(map, null)).toEqual({ x: 976, y: 176, w: 448, h: 348 });
    expect(explorableArea(map, { x: 0, y: 0, w: 100, h: 100 })).toEqual({ x: 0, y: 0, w: 106, h: 106 });
    expect(explorableArea({ ...map, zone: null }, null)).toEqual({ x: 0, y: 0, w: 2000, h: 1000 });
  });
});

describe('wheelFactor', () => {
  it('zooms about 8 % per mouse notch, symmetrically', () => {
    expect(wheelFactor(100, 0)).toBeCloseTo(1.083, 3);
    expect(wheelFactor(-100, 0) * wheelFactor(100, 0)).toBeCloseTo(1, 9);
  });
  it('is gentle for small touchpad steps and bounded for huge ones', () => {
    expect(wheelFactor(4, 0)).toBeLessThan(1.004);
    expect(wheelFactor(5000, 0)).toBe(wheelFactor(300, 0));
  });
  it('converts line and page modes to pixels', () => {
    expect(wheelFactor(3, 1)).toBeCloseTo(wheelFactor(48, 0), 9);
    expect(wheelFactor(1, 2)).toBe(wheelFactor(300, 0));
  });
});
