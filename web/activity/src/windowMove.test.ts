import { describe, expect, it } from 'vitest';
import { clampOffset, KEEP_X, KEEP_Y } from './windowMove';

const area = { left: 300, top: 48, width: 900, height: 700 };
const base = { left: 312, top: 60, width: 560, height: 676 };

describe('window move', () => {
  it('moves freely inside the map', () => {
    expect(clampOffset({ x: 100, y: 50 }, base, area)).toEqual({ x: 100, y: 50 });
  });
  it('never loses the header: top stays inside, a strip stays visible on each side', () => {
    const far = clampOffset({ x: 9999, y: 9999 }, base, area);
    expect(base.left + far.x).toBe(area.left + area.width - KEEP_X);
    expect(base.top + far.y).toBe(area.top + area.height - KEEP_Y);
    const near = clampOffset({ x: -9999, y: -9999 }, base, area);
    expect(base.left + base.width + near.x).toBe(area.left + KEEP_X);
    expect(base.top + near.y).toBe(area.top);
  });
});
