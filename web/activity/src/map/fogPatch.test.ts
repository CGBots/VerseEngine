import { describe, expect, it } from 'vitest';
import { MAX_PATCH_PX, wantedPatch } from './fogPatch';

const full = { x: -400, y: -400, width: 2800, height: 1800 };

describe('wantedPatch', () => {
  it('covers the whole map at low resolution when zoomed out', () => {
    const p = wantedPatch({ x: 0, y: 0, width: 2000, height: 1000 }, 2, 1, full, 120, null);
    expect(p.ppu).toBe(0.5);
    expect(p.region).toEqual(full);
  });

  it('sharpens to the screen when zoomed in, on the view only', () => {
    const view = { x: 500, y: 300, width: 200, height: 120 };
    const p = wantedPatch(view, 0.2, 2, full, 120, null);
    expect(p.ppu).toBe(8);
    expect(p.region.width).toBeLessThan(full.width);
    expect(p.region.x).toBeLessThanOrEqual(view.x - p.drift);
    expect(p.drift).toBeLessThan(120);
    expect(Math.max(p.region.width, p.region.height) * p.ppu).toBeLessThanOrEqual(MAX_PATCH_PX);
  });

  it('keeps the current image while the view stays inside it', () => {
    const p = wantedPatch({ x: 500, y: 300, width: 200, height: 120 }, 0.5, 1, full, 50, null);
    expect(wantedPatch({ x: 520, y: 310, width: 200, height: 120 }, 0.5, 1, full, 50, p)).toBe(p);
    // Zoom (autre palier) ou grand déplacement : nouvelle image.
    expect(wantedPatch({ x: 520, y: 310, width: 100, height: 60 }, 0.25, 1, full, 50, p)).not.toBe(p);
    expect(wantedPatch({ x: 1500, y: 300, width: 200, height: 120 }, 0.5, 1, full, 50, p)).not.toBe(p);
  });
});
