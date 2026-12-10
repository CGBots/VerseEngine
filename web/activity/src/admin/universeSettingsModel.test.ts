import { describe, expect, it } from 'vitest';
import { timeOfDay } from '../universeClock';
import { clockFor, fromDateTimeInputs, parseSpeed, realDaySecs, toDateTimeInputs } from './universeSettingsModel';

describe('universe settings', () => {
  it('computes the clock like the bot', () => {
    expect(clockFor(100, 10)).toEqual({ origin: 10, phase_duration_secs: 21_600 });
    expect(clockFor(200, 0)?.phase_duration_secs).toBe(10_800);
    expect(clockFor(0, 0)).toBeNull();
    expect(realDaySecs(400)).toBe(21_600);
  });

  it('counts days from time zero', () => {
    // Vitesse 200 % : une journée de l'univers = 12 h réelles ; 18 h après le zéro, il est midi.
    const c = clockFor(200, 1_000_000)!;
    expect(timeOfDay(1_000_000 + 18 * 3600, c)).toMatchObject({ hours: 12, minutes: 0 });
  });

  it('parses percentages within bounds', () => {
    expect(parseSpeed('150', [1, 10_000])).toBe(150);
    expect(parseSpeed('150 %', [1, 10_000])).toBe(150);
    expect(parseSpeed('12,6', [1, 10_000])).toBe(13);
    expect(parseSpeed('0', [1, 10_000])).toBeNull();
    expect(parseSpeed('10001', [1, 10_000])).toBeNull();
    expect(parseSpeed('-5', [1, 10_000])).toBeNull();
    expect(parseSpeed('abc', [1, 10_000])).toBeNull();
  });

  it('round-trips date and time inputs', () => {
    const secs = 1_800_000_000 - (1_800_000_000 % 60);
    const { date, time } = toDateTimeInputs(secs);
    expect(fromDateTimeInputs(date, time)).toBe(secs);
    expect(fromDateTimeInputs('', '10:00')).toBeNull();
    expect(fromDateTimeInputs('2026-01-01', '')).toBeNull();
  });
});
