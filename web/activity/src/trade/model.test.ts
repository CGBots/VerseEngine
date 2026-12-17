import { describe, expect, it } from 'vitest';
import type { InventoryView, TravelState } from '../api';
import type { TradeState, TradeView } from './api';
import { canValidate, clampDraft, draftLines, draftOf, endedToShow, isDirty, isTrading, MAX_OFFER_LINES, ownedItems, setAmount, tradePartners, validationsReset } from './model';

const card = (item_id: string, name: string, quantity: number) => ({
  inventory_id: `i-${item_id}-${quantity}`, item_id, name, description: null, secret: null, usage: 'none' as const, effects: [], quantity,
});
const inv = (items: ReturnType<typeof card>[]): InventoryView => ({ items, server_time: 0 });

const view = (over: Partial<TradeView> = {}, meItems = 1, partnerItems = 0): TradeView => ({
  id: 't', status: 'open', i_am_initiator: true, version: 1, expires_at: null,
  me: { user_id: '1', name: 'A', validated: false, items: Array.from({ length: meItems }, (_, i) => ({ item_id: `m${i}`, name: 'x', amount: 1, image_url: null })) },
  partner: { user_id: '2', name: 'B', validated: false, items: Array.from({ length: partnerItems }, (_, i) => ({ item_id: `p${i}`, name: 'y', amount: 1, image_url: null })) },
  ...over,
});

describe('ownedItems', () => {
  it('regroupe les lignes du même objet, ignore les quantités nulles et trie par nom', () => {
    const o = ownedItems(inv([card('b', 'Pain', 2), card('a', 'Arc', 1), card('b', 'Pain', 3), card('c', 'Zéro', 0)]));
    expect(o).toEqual([
      { item_id: 'a', name: 'Arc', quantity: 1 },
      { item_id: 'b', name: 'Pain', quantity: 5 },
    ]);
    expect(ownedItems(null)).toEqual([]);
  });
});

describe('setAmount', () => {
  it('borne la quantité à ce qu\'on possède et retire à 0', () => {
    expect(setAmount({}, 'a', 9, 3)).toEqual({ a: 3 });
    expect(setAmount({ a: 3 }, 'a', 0, 3)).toEqual({});
    expect(setAmount({}, 'a', -2, 3)).toEqual({});
    expect(setAmount({}, 'a', 2.9, 3)).toEqual({ a: 2 });
    expect(setAmount({}, 'a', Number.NaN, 3)).toEqual({});
    expect(setAmount({}, 'a', 1, 0)).toEqual({});
  });

  it('refuse une ligne de plus que le maximum, mais modifie une ligne existante', () => {
    let d = {};
    for (let i = 0; i < MAX_OFFER_LINES; i++) d = setAmount(d, `i${i}`, 1, 5);
    expect(Object.keys(d)).toHaveLength(MAX_OFFER_LINES);
    expect(setAmount(d, 'extra', 1, 5)).toBe(d);
    expect((setAmount(d, 'i0', 4, 5) as Record<string, number>).i0).toBe(4);
  });
});

describe('draft', () => {
  it('lignes triées et comparaison avec l\'offre enregistrée', () => {
    const saved = [{ item_id: 'b', amount: 2 }, { item_id: 'a', amount: 1 }];
    const d = draftOf(saved);
    expect(draftLines(d)).toEqual([{ item_id: 'a', amount: 1 }, { item_id: 'b', amount: 2 }]);
    expect(isDirty(d, saved)).toBe(false);
    expect(isDirty(setAmount(d, 'a', 2, 5), saved)).toBe(true);
    expect(isDirty({}, saved)).toBe(true);
    expect(isDirty({}, [])).toBe(false);
  });

  it('clampDraft retire ce qu\'on ne possède plus', () => {
    const o = [{ item_id: 'a', name: 'A', quantity: 2 }];
    expect(clampDraft({ a: 5, gone: 1 }, o)).toEqual({ a: 2 });
    const same = { a: 1 };
    expect(clampDraft(same, o)).toBe(same);
  });
});

describe('canValidate', () => {
  it('seulement si ouvert, offre envoyée, non vide, pas déjà validé', () => {
    expect(canValidate(view(), false, false)).toBe(true);
    expect(canValidate(view(), true, false)).toBe(false);
    expect(canValidate(view(), false, true)).toBe(false);
    expect(canValidate(view({ status: 'pending' }), false, false)).toBe(false);
    expect(canValidate(view({}, 0, 0), false, false)).toBe(false);
    expect(canValidate(view({}, 0, 2), false, false)).toBe(true);
    const v = view();
    v.me.validated = true;
    expect(canValidate(v, false, false)).toBe(false);
    expect(canValidate(null, false, false)).toBe(false);
  });
});

describe('validationsReset', () => {
  it('détecte une version nouvelle qui efface une validation', () => {
    const prev = view();
    prev.partner.validated = true;
    expect(validationsReset(prev, view({ version: 2 }))).toBe(true);
    expect(validationsReset(prev, view({ version: 1 }))).toBe(false);
    expect(validationsReset(view(), view({ version: 2 }))).toBe(false);
    expect(validationsReset(null, view({ version: 2 }))).toBe(false);
    expect(validationsReset(prev, view({ id: 'autre', version: 2 }))).toBe(false);
  });
});

describe('tradePartners', () => {
  it('liste les joueurs à la même position, sans soi ni doublon, hors groupes en route', () => {
    const travel = {
      nearby: [
        { leader_id: '2', members: [{ user_id: '2', name: 'Bob' }, { user_id: '1', name: 'Moi' }], moving: false },
        { leader_id: '3', members: [{ user_id: '3', name: 'Cléo' }, { user_id: '2', name: 'Bob' }], moving: false },
        { leader_id: '4', members: [{ user_id: '4', name: 'Dan' }], moving: true },
      ],
    } as TravelState;
    expect(tradePartners(travel, '1').map((p) => p.name)).toEqual(['Bob', 'Cléo']);
    expect(tradePartners(null, '1')).toEqual([]);
  });
});

describe('endedToShow / isTrading', () => {
  const state = (over: Partial<TradeState>): TradeState => ({ trade: null, invitations: [], last: { id: 'x', status: 'done', at: 100 }, server_time: 120, ...over });
  it('annonce un échange fini récent, une seule fois', () => {
    expect(endedToShow(state({}), null)?.status).toBe('done');
    expect(endedToShow(state({}), 'x')).toBe(null);
    expect(endedToShow(state({ server_time: 200 }), null)).toBe(null);
    expect(endedToShow(state({ trade: view() }), null)).toBe(null);
    expect(endedToShow(null, null)).toBe(null);
  });
  it('seul un échange ouvert bloque', () => {
    expect(isTrading(state({ trade: view() }))).toBe(true);
    expect(isTrading(state({ trade: view({ status: 'pending' }) }))).toBe(false);
    expect(isTrading(null)).toBe(false);
  });
});
