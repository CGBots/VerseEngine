import { describe, expect, it } from 'vitest';
import type { PropertyState, PropertyView } from './api';
import { canBuy, canEnter, candidateOptions, MAX_AUTHORIZED, offerable, parsePrice, parseSecs, statusKey, visibleAlerts, withAuthorized, withoutAuthorized } from './model';

const prop = (over: Partial<PropertyView> = {}): PropertyView => ({
  id: 'p1',
  name: 'Maison',
  place_id: '10',
  place_name: 'Bourg',
  owner: null,
  price: 40,
  for_sale: true,
  mine: false,
  has_key: false,
  entry_secs: 0,
  authorized: [],
  ...over,
});

const state = (over: Partial<PropertyState> = {}): PropertyState => ({
  place_id: '10',
  currency: { id: 'c', name: 'Écu' },
  balance: 50,
  here: [],
  mine: [],
  inside: null,
  occupants: [],
  intrusion: null,
  alerts: [],
  server_time: 0,
  ...over,
});

describe('propriétés', () => {
  it('donne le statut de chaque propriété', () => {
    expect(statusKey(prop())).toBe('activity_ui__property_status_for_sale');
    expect(statusKey(prop({ for_sale: false, price: null }))).toBe('activity_ui__property_status_unlisted');
    expect(statusKey(prop({ owner: { user_id: '1', name: 'Olga' }, for_sale: false }))).toBe('activity_ui__property_status_owned');
    expect(statusKey(prop({ owner: { user_id: '1', name: 'Olga' }, mine: true, for_sale: false }))).toBe('activity_ui__property_status_mine');
  });

  it("n'achète qu'au lieu, à vendre, avec assez de monnaie", () => {
    expect(canBuy(prop(), state())).toBe(true);
    expect(canBuy(prop(), state({ balance: 39 }))).toBe(false);
    expect(canBuy(prop({ price: 0 }), state({ balance: 0, currency: null }))).toBe(true);
    expect(canBuy(prop(), state({ place_id: '11' }))).toBe(false);
    expect(canBuy(prop({ for_sale: false }), state())).toBe(false);
    expect(canBuy(prop(), null)).toBe(false);
  });

  it("entre seulement au lieu, sans effraction en cours, s'il n'y est pas déjà", () => {
    expect(canEnter(prop(), state())).toBe(true);
    expect(canEnter(prop(), state({ inside: { property_id: 'p1', name: 'Maison', mode: 'resident' } }))).toBe(false);
    expect(canEnter(prop(), state({ intrusion: { id: 'i', property_id: 'p2', property_name: 'X', ends_at: 1 } }))).toBe(false);
    expect(canEnter(prop(), state({ place_id: null }))).toBe(false);
  });

  it('gère la liste des autorisés sans doublon et bornée', () => {
    expect(withAuthorized(['1'], '2')).toEqual(['1', '2']);
    expect(withAuthorized(['1'], '1')).toEqual(['1']);
    expect(withAuthorized(['1'], '')).toEqual(['1']);
    const full = Array.from({ length: MAX_AUTHORIZED }, (_, i) => String(i));
    expect(withAuthorized(full, 'x')).toBeNull();
    expect(withoutAuthorized(['1', '2'], '1')).toEqual(['2']);
    const options = candidateOptions([{ user_id: '1', name: 'A' }, { user_id: '2', name: 'B' }], [{ user_id: '1', name: 'A' }]);
    expect(options).toEqual([{ id: '2', label: 'B' }]);
  });

  it('masque les alertes fermées', () => {
    const s = state({ alerts: [{ id: 'a', property_id: 'p', property_name: 'X', ends_at: 1, my_property: false }, { id: 'b', property_id: 'p', property_name: 'X', ends_at: 1, my_property: true }] });
    expect(visibleAlerts(s, new Set(['a'])).map((a) => a.id)).toEqual(['b']);
    expect(visibleAlerts(null, new Set())).toEqual([]);
  });

  it('lit les saisies de l’admin', () => {
    expect(parsePrice('')).toBeNull();
    expect(parsePrice(' 12 ')).toBe(12);
    expect(parsePrice('-1')).toBeUndefined();
    expect(parsePrice('1000000001')).toBeUndefined();
    expect(parseSecs('')).toBe(0);
    expect(parseSecs('90')).toBe(90);
    expect(parseSecs('1.5')).toBeUndefined();
  });

  it("propose à l'échange les propriétés pas encore offertes", () => {
    const mine = [prop({ id: 'a', mine: true }), prop({ id: 'b', mine: true })];
    expect(offerable(mine, ['a']).map((p) => p.id)).toEqual(['b']);
  });
});
