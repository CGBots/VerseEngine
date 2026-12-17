import { describe, expect, it } from 'vitest';
import { banDuration, banText, MAX_BAN_SECS } from './banModel';

const t = (key: string, args?: Record<string, unknown>) => (args ? `${key} ${JSON.stringify(args)}` : key);

describe('durée de bannissement', () => {
  it('convertit le nombre saisi selon l’unité', () => {
    expect(banDuration('2', 'hours')).toBe(7200);
    expect(banDuration('1,5', 'days')).toBe(129_600);
    expect(banDuration('1', 'weeks')).toBe(604_800);
  });
  it('refuse les durées vides, nulles ou hors bornes', () => {
    expect(banDuration('', 'days')).toBeNull();
    expect(banDuration('0', 'days')).toBeNull();
    expect(banDuration('-3', 'hours')).toBeNull();
    expect(banDuration('abc', 'hours')).toBeNull();
    expect(banDuration('0.001', 'hours')).toBeNull();
    expect(banDuration(String(MAX_BAN_SECS / 604_800 + 1), 'weeks')).toBeNull();
  });
  it('décrit un bannissement définitif ou temporaire', () => {
    expect(banText(t, { until: null, reason: '', created_at: 0 }, 'fr')).toBe('activity_ui__ban_permanent');
    expect(banText(t, { until: 1_700_000_000, reason: '', created_at: 0 }, 'fr')).toMatch(/^activity_ui__ban_until /);
  });
});
