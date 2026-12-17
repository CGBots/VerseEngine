import { describe, expect, it } from 'vitest';
import type { MapView } from '../api';
import type { Vehicle } from './api';
import { bodyOf, emptyForm, formError, formatTime, moveStop, parseDepartures, parseTime, refreshDelayMs, roadFraction, sequence, tripSeconds, vehicleMotion } from './model';

const vehicle = (over: Partial<Vehicle> = {}): Vehicle => ({
  line_id: 'l1',
  line_name: 'Ligne 1',
  kind: 'land',
  run: 1000,
  state: 'road',
  place_id: null,
  place_name: null,
  arrived_at: null,
  departs_at: null,
  next_stop_id: '2',
  next_stop_name: 'B',
  next_stop_at: 1300,
  terminus_name: 'A',
  road_id: '12',
  from_id: '1',
  to_id: '2',
  entered_at: 1000,
  exits_at: 1100,
  road_km: 10,
  real_speed_kmh: 360,
  riders: 0,
  capacity: 4,
  ...over,
});

const map = {
  width: 100,
  height: 100,
  places: [
    { id: '1', name: 'A', x: 0, y: 0 },
    { id: '2', name: 'B', x: 100, y: 0 },
  ],
  roads: [{ id: '12', name: '', from: '1', to: '2', distance_km: 10, secret: false, path: null }],
} as unknown as MapView;

describe('navettes : saisie', () => {
  it('lit les heures comme le serveur', () => {
    expect(parseTime('08:05')).toBe(485);
    expect(parseTime('8h05')).toBe(485);
    expect(parseTime('8h')).toBe(480);
    expect(parseTime('24:00')).toBeNull();
    expect(parseTime('7:60')).toBeNull();
    expect(formatTime(485)).toBe('08:05');
    expect(parseDepartures('14:00, 8h;8:00 20')).toEqual([480, 840, 1200]);
    expect(parseDepartures('8:00, x')).toBeNull();
  });

  it('refuse une ligne incomplète et accepte une ligne valide', () => {
    const f = { ...emptyForm(), name: 'Bac', stops: ['1', '2'] };
    expect(formError(f, false)).toBeNull();
    expect(formError({ ...f, name: ' ' }, false)).toBe('shuttle__invalid_name');
    expect(formError({ ...f, stops: ['1'] }, false)).toBe('shuttle__invalid_stops');
    expect(formError({ ...f, stops: ['1', '1'] }, false)).toBe('shuttle__repeated_stop');
    expect(formError({ ...f, mode: 'loop', stops: ['1', '2', '1'] }, false)).toBe('shuttle__repeated_stop');
    expect(formError({ ...f, departures: '25:00' }, false)).toBe('shuttle__invalid_time');
    expect(formError({ ...f, departures: '' }, false)).toBe('shuttle__invalid_departures');
    expect(formError({ ...f, dwell: '0' }, false)).toBe('shuttle__invalid_dwell');
    expect(formError({ ...f, speed: '-3' }, false)).toBe('shuttle__invalid_speed');
    expect(formError({ ...f, capacity: '0' }, false)).toBe('shuttle__invalid_capacity');
    expect(formError({ ...f, fare: '2' }, false)).toBe('shuttle__no_currency');
    expect(formError({ ...f, fare: '2' }, true)).toBeNull();
    expect(bodyOf({ ...f, departures: '14h, 8:00', speed: '12,5', avoidSecret: true })).toMatchObject({ avoid_secret: true, departures: ['08:00', '14:00'], speed_kmh: 12.5, stops: ['1', '2'] });
  });

  it('réordonne les arrêts et déroule la course', () => {
    expect(moveStop(['a', 'b', 'c'], 2, -1)).toEqual(['a', 'c', 'b']);
    expect(moveStop(['a', 'b'], 0, -1)).toEqual(['a', 'b']);
    expect(sequence(['a', 'b', 'c'], 'round_trip')).toEqual(['a', 'b', 'c', 'b', 'a']);
    expect(sequence(['a', 'b', 'c'], 'loop')).toEqual(['a', 'b', 'c', 'a']);
  });
});

describe('navettes : carte', () => {
  it('place une navette le long de sa route', () => {
    expect(roadFraction(vehicle(), 1025)).toBe(0.25);
    expect(roadFraction(vehicle(), 2000)).toBe(1);
    const m = vehicleMotion(map, vehicle(), 1050);
    expect(m?.kind).toBe('road');
    if (m?.kind === 'road') {
      expect(m.traveledKm).toBe(5);
      expect(m.moving).toBe(true);
    }
  });

  it('place une navette à quai sur le lieu, et rien si le lieu est caché', () => {
    expect(vehicleMotion(map, vehicle({ state: 'stop', place_id: '2' }), 0)).toEqual({ kind: 'place', at: { x: 100, y: 0 } });
    expect(vehicleMotion(map, vehicle({ state: 'stop', place_id: '9' }), 0)).toBeNull();
    expect(vehicleMotion(map, vehicle({ to_id: '9' }), 0)).toBeNull();
  });

  it('relit au prochain arrêt, dans des bornes raisonnables', () => {
    expect(refreshDelayMs(null, 0)).toBe(300_000);
    expect(refreshDelayMs(100, 100)).toBe(2_000);
    expect(refreshDelayMs(110, 100)).toBe(10_500);
    expect(refreshDelayMs(100_000, 0)).toBe(300_000);
  });
});

describe('tripSeconds', () => {
  it('counts the roads up to the next stop, without the wait at the stop', () => {
    expect(tripSeconds(vehicle({ state: 'stop', departs_at: 1100, next_stop_at: 1400 }))).toBe(300);
    expect(tripSeconds(vehicle({ next_stop_at: null }))).toBeNull();
  });
});
