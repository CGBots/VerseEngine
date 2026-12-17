import { describe, expect, it } from 'vitest';
import { barWidth, formatPercent, maxOf, tradedSources } from './dashboardModel';

describe('dashboard model', () => {
  it('sizes bars against the largest value', () => {
    expect(barWidth(50, 100)).toBe(50);
    expect(barWidth(1, 1000)).toBe(2);
    expect(barWidth(0, 10)).toBe(0);
    expect(barWidth(5, 0)).toBe(0);
    expect(barWidth(200, 100)).toBe(100);
  });

  it('finds the largest value', () => {
    expect(maxOf([{ n: 3 }, { n: 9 }, { n: 1 }], (r) => r.n)).toBe(9);
    expect(maxOf([], (r: { n: number }) => r.n)).toBe(0);
  });

  it('formats percentages in the reader language', () => {
    expect(formatPercent(33.3, 'fr')).toBe('33,3');
    expect(formatPercent(100, 'en')).toBe('100');
  });

  it('lists only the sources of an item', () => {
    const item = { name: 'Pain', quantity: 6, operations: 3, sources: { trade: 1, buy: 3, sell: 2, theft: 0 } };
    expect(tradedSources(item).map(([k]) => k)).toEqual(['activity_ui__dashboard_source_trade', 'activity_ui__dashboard_source_buy', 'activity_ui__dashboard_source_sell']);
  });
});
