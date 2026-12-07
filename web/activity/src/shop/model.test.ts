import { describe, expect, it } from 'vitest';
import type { ShopItem } from './api';
import { bound, hasFilters, matches, maxBuy, maxSell, money, NO_FILTERS, priceInput, quantityInput, search, validShopName } from './model';

const item = (name: string, extra: Partial<ShopItem> = {}): ShopItem => ({
  item_id: name, name, usage: 'none', description: null, image: null, stats: [], effects: [], value: 0, ...extra,
});

describe('item search', () => {
  it('matches everything without filters', () => {
    expect(hasFilters(NO_FILTERS)).toBe(false);
    expect(matches(item('Pain'), 3, NO_FILTERS)).toBe(true);
  });

  it('finds names without case or accents', () => {
    const f = { ...NO_FILTERS, name: 'EPEE' };
    expect(matches(item('Grande épée'), 0, f)).toBe(true);
    expect(matches(item('Bouclier'), 0, f)).toBe(false);
  });

  it('filters by effect, usage and price bounds', () => {
    const potion = item('Potion', { usage: 'consumable', stats: ['Force'] });
    expect(matches(potion, 5, { ...NO_FILTERS, stat: 'Force' })).toBe(true);
    expect(matches(potion, 5, { ...NO_FILTERS, stat: 'Vitesse' })).toBe(false);
    expect(matches(potion, 5, { ...NO_FILTERS, usage: 'usable' })).toBe(false);
    const range = { ...NO_FILTERS, min: '5', max: '10' };
    expect(matches(potion, 5, range) && matches(potion, 10, range)).toBe(true);
    expect(matches(potion, 4, range) || matches(potion, 11, range)).toBe(false);
    expect(matches(potion, 4, { ...NO_FILTERS, min: 'abc' })).toBe(true);
    expect(search([potion, item('Pain')], { ...NO_FILTERS, name: 'pot' }, (x) => x.value)).toEqual([potion]);
  });
});

describe('inputs', () => {
  it('reads bounds, prices and quantities', () => {
    expect(bound(' 12 ')).toBe(12);
    expect(bound('-1')).toBeNull();
    expect(priceInput('')).toBeNull();
    expect(priceInput('7')).toBe(7);
    expect(priceInput('2000000000')).toBeUndefined();
    expect(priceInput('1.5')).toBeUndefined();
    expect(quantityInput('0')).toBeNull();
    expect(quantityInput('1000')).toBe(1000);
    expect(quantityInput('1001')).toBeNull();
  });

  it('formats amounts and checks shop names', () => {
    expect(money(12, { name: 'Écus' })).toBe('12 Écus');
    expect(money(3, null)).toBe('3');
    expect(validShopName('Forge naine')).toBe(true);
    expect(validShopName('a:b')).toBe(false);
    expect(validShopName('x'.repeat(51))).toBe(false);
  });
});

describe('max quantities', () => {
  it('buying is limited by money, stock and the per-deal rule', () => {
    expect(maxBuy(4, null, 342)).toBe(85);
    expect(maxBuy(4, 3, 342)).toBe(3);
    expect(maxBuy(120, null, 100)).toBe(0);
    expect(maxBuy(0, null, 0)).toBe(1000);
    expect(maxBuy(0, 7, 0)).toBe(7);
    expect(maxBuy(1, null, 5000)).toBe(1000);
    expect(maxBuy(1, 0, 5000)).toBe(0);
  });
  it('selling is limited by what the player holds', () => {
    expect(maxSell(5)).toBe(5);
    expect(maxSell(0)).toBe(0);
    expect(maxSell(2500)).toBe(1000);
  });
});
