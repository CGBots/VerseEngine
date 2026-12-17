import { describe, expect, it } from 'vitest';
import type { AuditEntryView } from './api';
import { dayLabel, groupByDay, valueText } from './model';

const e = (id: string, at: number): AuditEntryView => ({ id, at, kind: 'trade.done', actor: 'A', place: null, target: null, items: [], details: [] });

describe('journal display', () => {
  it('groups entries by local day, newest first', () => {
    const day = 86_400;
    const base = Math.floor(new Date(2026, 10, 26, 12, 0, 0).getTime() / 1000);
    const groups = groupByDay([e('a', base), e('b', base - 3600), e('c', base - day)]);
    expect(groups.map((g) => g.entries.map((x) => x.id))).toEqual([['a', 'b'], ['c']]);
    expect(dayLabel(base, base)).toBe('today');
    expect(dayLabel(base - day, base)).toBe('yesterday');
    expect(dayLabel(base - 3 * day, base)).toBe('date');
  });
  it('translates booleans and underscores', () => {
    expect(valueText('false → true', 'oui', 'non')).toBe('non → oui');
    expect(valueText('true', 'oui', 'non')).toBe('oui');
    expect(valueText('no_delay', 'oui', 'non')).toBe('no delay');
  });
});

describe('flattenRaw', async () => {
  const { flattenRaw } = await import('./model');
  it('turns a stored document into field: value lines', () => {
    const lines = flattenRaw({
      _id: { $oid: 'abc' },
      at: { $date: '2026-11-26T10:14:00Z' },
      kind: 'theft.done',
      place: { id: '9', name: 'Valombre' },
      items: [{ name: 'Pain', amount: { $numberLong: '2' } }],
      details: {},
    }, 'fr');
    expect(lines.map(([k]) => k)).toEqual(['_id', 'at', 'kind', 'place.id', 'place.name', 'items.1.name', 'items.1.amount', 'details']);
    expect(lines[0][1]).toBe('abc');
    expect(lines[1][1]).toMatch(/2026/);
    expect(lines[6][1]).toBe('2');
    expect(lines[7][1]).toBe('—');
  });
});
