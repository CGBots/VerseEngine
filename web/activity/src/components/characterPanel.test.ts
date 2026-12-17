import { describe, expect, it } from 'vitest';
import { formatModifier, isNegative, orderStats, statTrend } from './CharacterPanel';

describe('isNegative', () => {
  it('repère les effets qui réduisent une statistique', () => {
    expect(isNegative('multiplier', 0.8)).toBe(true);
    expect(isNegative('multiplier', 1.15)).toBe(false);
    expect(isNegative('flat', -2)).toBe(true);
    expect(isNegative('flat', 3)).toBe(false);
    expect(isNegative('base', 'texte')).toBe(false);
  });
});

describe('formatModifier', () => {
  it('affiche un multiplicateur ou un ajout signé', () => {
    expect(formatModifier('multiplier', 1.5)).toBe('×1.50');
    expect(formatModifier('flat', 3)).toBe('+3');
    expect(formatModifier('flat', -2)).toBe('-2');
    expect(formatModifier('base', 0)).toBe('+0');
  });
});

describe('orderStats', () => {
  it('met la vitesse en tête sans changer l\'ordre des autres', () => {
    const st = (name: string) => ({ id: name, name, value: 1, base: 1, effects: [] });
    expect(orderStats([st('force'), st('speed'), st('agilité')]).map((s) => s.name)).toEqual(['speed', 'force', 'agilité']);
  });
});

describe('statTrend', () => {
  it('compare la valeur finale à la valeur de départ', () => {
    expect(statTrend({ value: 7.5, base: 5 })).toBe('up');
    expect(statTrend({ value: 3, base: 5 })).toBe('down');
    expect(statTrend({ value: 5, base: 5 })).toBeNull();
    expect(statTrend({ value: 'texte', base: 5 })).toBeNull();
  });
});
