import { describe, expect, it } from 'vitest';
import { reliefZoomFactor, slotOf, symbolsMarkup } from './reliefIcons';

describe('relief icons', () => {
  it('reads the server code as type and variant', () => {
    expect(slotOf(0 * 8 + 3)).toBe('mount-3');
    expect(slotOf(13 * 8 + 2)).toBe('deadTree-2');
    expect(slotOf(14 * 8 + 1)).toBeNull();
  });

  it('turns an icon set into symbols', () => {
    const m = symbolsMarkup({ art: { 'hill-1': { v: '0 0 10 10', a: { fill: 'none' }, b: '<path d="M0 0"/>' } }, slots: { 'hill-1': 'hill-1' } }, 'x"');
    expect(m).toBe('<symbol id="x&quot;-hill-1" viewBox="0 0 10 10" overflow="visible"><g fill="none"><path d="M0 0"/></g></symbol>');
  });
});

describe('relief size by zoom', () => {
  it('is 1 on the whole map, then grows as the square root of the zoom, by steps', () => {
    expect(reliefZoomFactor(2, 2)).toBe(1);
    expect(reliefZoomFactor(5, 2)).toBe(1);
    // 16 fois plus près : 1/4 en unités de carte, soit 4 fois plus grand à l'écran.
    expect(reliefZoomFactor(2 / 16, 2)).toBeCloseTo(1 / 4, 9);
    const f = reliefZoomFactor(1.3, 2);
    expect(Math.log2(f) * 4).toBeCloseTo(Math.round(Math.log2(f) * 4), 9);
  });
});
