import { describe, expect, it } from 'vitest';
import { exportRequest, loadRequest, mapBytes, MAX_MAP_BYTES, needsPlacement, parseAzgaarMessage, placeRequest } from './azgaarBridge';

const frame = { name: 'azgaar' };

describe('Azgaar messages', () => {
  it('only accepts messages from the Azgaar frame', () => {
    expect(parseAzgaarMessage({ source: frame, data: { type: 'verseengine:ready' } }, frame)).toEqual({ kind: 'ready' });
    expect(parseAzgaarMessage({ source: {}, data: { type: 'verseengine:ready' } }, frame)).toBeNull();
    expect(parseAzgaarMessage({ source: null, data: { type: 'verseengine:ready' } }, null)).toBeNull();
  });

  it('reads a map or an error answering a request', () => {
    expect(parseAzgaarMessage({ source: frame, data: { type: 'verseengine:map', id: 3, data: '1.158|x' } }, frame)).toEqual({ kind: 'map', id: 3, data: '1.158|x' });
    const long = 'x'.repeat(500);
    expect(parseAzgaarMessage({ source: frame, data: { type: 'verseengine:error', id: 3, message: long } }, frame)).toEqual({ kind: 'error', id: 3, message: long.slice(0, 200) });
  });

  it('ignores anything else', () => {
    for (const data of [null, 'verseengine:map', 42, { type: 'verseengine:map', id: '3', data: 'x' }, { type: 'verseengine:map', id: 1.5, data: 'x' }, { type: 'verseengine:map', id: 3, data: {} }, { type: 'session', id: 1 }]) {
      expect(parseAzgaarMessage({ source: frame, data }, frame)).toBeNull();
    }
  });

  it('builds the request', () => {
    expect(exportRequest(7)).toEqual({ type: 'verseengine:export-request', id: 7 });
  });

  it('asks Azgaar to place the hand-made places and counts its answer', () => {
    const empty = { places: [], roads: [], burgs: {} };
    expect(needsPlacement(empty)).toBe(false);
    expect(needsPlacement(null)).toBe(false);
    const p = { places: [{ place_id: '1100433828931194931', name: 'Manuel', points: [[1, 2]] as [number, number][] }], roads: [], burgs: {} };
    expect(needsPlacement(p)).toBe(true);
    expect(placeRequest(4, p)).toEqual({ type: 'verseengine:place-request', id: 4, data: p });
    const answer = { type: 'verseengine:placed', id: 4, placed: { '1100433828931194931': 12 }, failed: ['2'] };
    expect(parseAzgaarMessage({ source: frame, data: answer }, frame)).toEqual({ kind: 'placed', id: 4, placed: 1, failed: 1 });
  });

  it('asks Azgaar to load the stored map and reads its answer', () => {
    const data = new ArrayBuffer(4);
    expect(loadRequest(8, data)).toEqual({ type: 'verseengine:load-request', id: 8, data });
    expect(parseAzgaarMessage({ source: frame, data: { type: 'verseengine:loaded', id: 8 } }, frame)).toEqual({ kind: 'loaded', id: 8 });
    expect(parseAzgaarMessage({ source: {}, data: { type: 'verseengine:loaded', id: 8 } }, frame)).toBeNull();
    expect(parseAzgaarMessage({ source: frame, data: { type: 'verseengine:loaded' } }, frame)).toBeNull();
  });
});

describe('map bytes', () => {
  it('encodes the map as UTF-8', () => {
    expect(Array.from(mapBytes('é')!)).toEqual([0xc3, 0xa9]);
  });
  it('refuses an empty or oversized map', () => {
    expect(mapBytes('')).toBeNull();
    expect(mapBytes('x'.repeat(MAX_MAP_BYTES + 1))).toBeNull();
    expect(mapBytes('é'.repeat(MAX_MAP_BYTES / 2 + 1))).toBeNull();
  });
});
