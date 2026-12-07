import { describe, expect, it } from 'vitest';
import type { MapView } from '../api';
import { motionOf } from './motion';

const map = { places: [{ id: 'a', name: 'A', x: 0, y: 0 }, { id: 'b', name: 'B', x: 10, y: 0 }], roads: [] } as unknown as MapView;
const travel = { in_move: true, rolling: true, step_end_timestamp: null, eta_timestamp: null, remaining_km: 6, traveled_km: 4, speed_kmh: 5, final_step: false };

describe('motionOf', () => {
  it('places a group at its place, or on its road between both ends', () => {
    expect(motionOf(map, { kind: 'place', id: 'b', name: 'B', source_id: null, destination_id: null, destination_name: null }, null, 0)).toEqual({ kind: 'place', at: { x: 10, y: 0 } });
    const road = motionOf(map, { kind: 'road', id: 'r', name: 'R', source_id: 'a', destination_id: 'b', destination_name: 'B' }, travel, 100);
    expect(road).toMatchObject({ kind: 'road', traveledKm: 4, roadKm: 10, refTime: 100, moving: true });
    const aboard = motionOf(map, { kind: 'road', id: 'r', name: 'R', source_id: 'a', destination_id: 'b', destination_name: 'B' }, { ...travel, in_move: false }, 100);
    expect(aboard, 'aboard a shuttle').toMatchObject({ kind: 'road', moving: true });
  });
  it('gives nothing when a place is missing from the map', () => {
    expect(motionOf(map, { kind: 'place', id: 'zz', name: null, source_id: null, destination_id: null, destination_name: null }, null, 0)).toBeNull();
    expect(motionOf(map, null, null, 0)).toBeNull();
  });
  it('keeps the pin on the known end of a road when the other end is not on the map yet', () => {
    const road = (source: string, destination: string) => ({ kind: 'road' as const, id: 'r', name: 'R', source_id: source, destination_id: destination, destination_name: null });
    expect(motionOf(map, road('a', 'unknown'), travel, 0)).toEqual({ kind: 'place', at: { x: 0, y: 0 } });
    expect(motionOf(map, road('unknown', 'b'), travel, 0)).toEqual({ kind: 'place', at: { x: 10, y: 0 } });
    expect(motionOf(map, road('x', 'y'), travel, 0)).toBeNull();
  });
});
