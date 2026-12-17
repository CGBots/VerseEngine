import { describe, expect, it } from 'vitest';
import { stackAtSameSpot, type Placed } from './presence';

const at = (x: number, y: number) => ({ kind: 'place' as const, at: { x, y } });
const road = (moving: boolean, km = 2) => ({ kind: 'road' as const, from: { x: 0, y: 0 }, to: { x: 10, y: 0 }, path: [], traveledKm: km, roadKm: 10, speedKmh: 4, refTime: 0, moving });

describe('stackAtSameSpot', () => {
  it('puts everyone at the same place on one pin', () => {
    const groups: Placed[] = [
      { key: 'a', names: ['Zoé'], motion: at(1, 1) },
      { key: 'b', names: ['Bran', 'Aria'], motion: at(1, 1) },
      { key: 'c', names: ['Cyl'], motion: at(5, 5) },
    ];
    const out = stackAtSameSpot(groups);
    expect(out.map((g) => g.names)).toEqual([['Aria', 'Bran', 'Zoé'], ['Cyl']]);
    expect(out[0].key).toBe('a+b');
    // Les entrées ne sont pas modifiées.
    expect(groups[0].names).toEqual(['Zoé']);
  });

  it('keeps moving groups apart, stacks stopped ones', () => {
    const out = stackAtSameSpot([
      { key: 'a', names: ['A'], motion: road(true) },
      { key: 'b', names: ['B'], motion: road(true) },
      { key: 'c', names: ['C'], motion: road(false) },
      { key: 'd', names: ['D'], motion: road(false) },
      { key: 'e', names: ['E'], motion: road(false, 3) },
    ]);
    expect(out.map((g) => g.names.join())).toEqual(['A', 'B', 'C,D', 'E']);
  });
});
