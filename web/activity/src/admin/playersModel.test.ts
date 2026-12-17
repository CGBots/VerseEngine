import { describe, expect, it } from 'vitest';
import { initialStats, positionText } from './playersModel';

const t = (key: string, args?: Record<string, unknown>) => (args ? `${key}${JSON.stringify(args)}` : key);

describe('players window', () => {
  it('starts the stats form from the base values', () => {
    expect(initialStats([{ name: 'Force', value: '10' }, { name: 'Race', value: 'Elfe' }])).toEqual({ Force: '10', Race: 'Elfe' });
  });

  it('writes where a player is', () => {
    const base = { user_id: '1', name: 'Aria', moving: false, group_size: 1, ban: null };
    expect(positionText(t, { ...base, location: { kind: 'place', id: '5', name: 'Port' } })).toBe('Port');
    expect(positionText(t, { ...base, location: { kind: 'road', id: '6', name: 'Col' } })).toBe('activity_ui__admin_on_road{"road":"Col"}');
    expect(positionText(t, { ...base, location: null, group_size: 3 })).toBe('activity_ui__admin_nowhere · activity_ui__group_size{"count":3}');
  });
});
