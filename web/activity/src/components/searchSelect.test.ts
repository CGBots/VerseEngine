import { describe, expect, it } from 'vitest';
import { filterOptions } from './SearchSelect';

const places = [
  { id: '1', label: 'Port-Sablon' },
  { id: '2', label: 'Val-Brume', hint: 'Nord' },
  { id: '3', label: 'Éclat-de-Lune' },
];

describe('filterOptions', () => {
  it('shows everything without a query', () => {
    expect(filterOptions(places, '  ')).toHaveLength(3);
  });
  it('matches labels and hints without case or accents', () => {
    expect(filterOptions(places, 'ECLAT').map((o) => o.id)).toEqual(['3']);
    expect(filterOptions(places, 'nord').map((o) => o.id)).toEqual(['2']);
    expect(filterOptions(places, 'zzz')).toEqual([]);
  });
  it('caps long lists', () => {
    const many = Array.from({ length: 300 }, (_, i) => ({ id: String(i), label: `Lieu ${i}` }));
    expect(filterOptions(many, 'lieu')).toHaveLength(50);
  });
});
