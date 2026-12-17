import { describe, expect, it } from 'vitest';
import type { AdminStat } from './statsApi';
import { allowedKinds, baseChanged, blocking, characterValue, statBody, statDraft, validName, withKind, formulaKey } from './statsModel';

const speed: AdminStat = {
  id: 's',
  name: 'speed',
  kind: 'int',
  base: 3,
  min: 0,
  max: 999,
  formula: null,
  protected: true,
  hidden: false,
  uses: { items: [], modifiers: { characters: 0, places: 0, areas: 0, roads: 0, stats: 0 }, character_values: 4 },
};

describe('stats admin model', () => {
  it('checks names like the server', () => {
    expect(validName('Points de vie')).toBe(true);
    expect(validName("L'esprit")).toBe(true);
    expect(validName('Agilité')).toBe(true);
    expect(validName('For:ce')).toBe(false);
    expect(validName('#PV')).toBe(false);
    expect(validName(' PV')).toBe(false);
    expect(validName('a'.repeat(33))).toBe(false);
  });

  it('builds a typed body, removing the speed cap', () => {
    const d = { ...statDraft(speed), max: '' };
    expect(statBody(d)).toEqual({ body: { name: 'speed', kind: 'int', base: 3, min: 0, max: null, hidden: false } });
    expect(statBody({ ...d, base: '2.5' })).toEqual({ error: 'stat_admin__invalid_value' });
    expect(statBody({ ...d, kind: 'float', base: '2,5' })).toEqual({ body: { name: 'speed', kind: 'float', base: 2.5, min: 0, max: null, hidden: false } });
    expect(statBody({ ...d, min: '5', max: '1' })).toEqual({ error: 'stat_admin__min_above_max' });
    expect(statBody({ ...d, min: '5' })).toEqual({ error: 'stat_admin__base_out_of_bounds' });
  });

  it('handles text and boolean stats without bounds', () => {
    const title = { ...statDraft(null), name: 'Titre', kind: 'text' as const, base: ' Écuyer ' };
    expect(statBody(title)).toEqual({ body: { name: 'Titre', kind: 'text', base: 'Écuyer', min: null, max: null, hidden: false } });
    const flag = withKind({ ...statDraft(null), name: 'Noble', min: '1' }, 'bool');
    expect(statBody(flag)).toEqual({ body: { name: 'Noble', kind: 'bool', base: false, min: null, max: null, hidden: false } });
  });

  it('only offers numeric type changes', () => {
    expect(allowedKinds(statDraft(null))).toEqual(['int', 'float', 'text', 'bool']);
    expect(allowedKinds(statDraft(speed))).toEqual(['int', 'float']);
    expect(allowedKinds(statDraft({ ...speed, kind: 'text', base: 'x', min: null, max: null, protected: false }))).toEqual(['text']);
    expect(withKind(statDraft({ ...speed, base: 3, min: 0, max: 10 }), 'float')).toMatchObject({ kind: 'float', base: '3', min: '0', max: '10' });
    expect(withKind({ ...statDraft(speed), kind: 'float', base: '2.6' }, 'int')).toMatchObject({ base: '3' });
  });

  it('detects changes that matter for character sheets', () => {
    const d = statDraft(speed);
    expect(baseChanged(d, speed)).toBe(false);
    expect(baseChanged({ ...d, base: '4' }, speed)).toBe(true);
    expect(baseChanged({ ...d, max: '' }, speed)).toBe(true);
    expect(baseChanged(withKind(d, 'float'), speed)).toBe(true);
    expect(baseChanged({ ...d, base: 'x' }, speed)).toBe(false);
    expect(baseChanged(d, null)).toBe(false);
  });

  it('knows when a deletion needs to be forced', () => {
    expect(blocking(speed.uses)).toBe(false);
    expect(blocking({ ...speed.uses, items: ['Potion'] })).toBe(true);
    expect(blocking({ ...speed.uses, modifiers: { ...speed.uses.modifiers, roads: 1 } })).toBe(true);
  });

  it('checks the value of a hidden stat for a character', () => {
    const karma: AdminStat = { ...speed, protected: false, hidden: true, min: -5, max: 5 };
    expect(statBody(statDraft(karma))).toMatchObject({ body: { hidden: true } });
    expect(characterValue(karma, ' -5 ')).toEqual({ value: -5 });
    expect(characterValue(karma, '6')).toEqual({ error: 'stat_admin__value_out_of_bounds' });
    expect(characterValue(karma, '1.5')).toEqual({ error: 'stat_admin__invalid_value' });
    expect(characterValue({ ...karma, kind: 'bool' }, 'true')).toEqual({ value: true });
    expect(characterValue({ ...karma, kind: 'text' }, ' a ')).toEqual({ value: 'a' });
  });
});

describe('formulaKey', () => {
  it('suit le moteur et refuse les signes', () => {
    expect(formulaKey('Flux  énergie')).toBe('flux_énergie');
    expect(formulaKey(' Force ')).toBe('force');
    expect(formulaKey("Main d'or")).toBeNull();
    expect(formulaKey('Anti-magie')).toBeNull();
    expect(formulaKey('2 mains')).toBeNull();
  });
});
