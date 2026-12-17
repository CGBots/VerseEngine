import { describe, expect, it } from 'vitest';
import type { TravelState } from '../api';
import type { LootItem, TheftState } from './api';
import {
  canTake, clampLoot, isStealing, joinDelay, lootLines, MAX_LOOT_LINES, MIN_DELAY_SECS, splitDelay, nearbyCount, parseBounded, resultToShow, sameTarget,
  setLootAmount, stealPossible, visibleAlerts, visibleTargets,
} from './model';

const mine = (status: 'waiting' | 'open' = 'open') => ({ id: 't', target_name: 'Mirelle', status, opens_at: 10, closes_at: 300 });
const state = (over: Partial<TheftState> = {}): TheftState => ({ mine: null, alerts: [], last: { result: 'theft__failed', at: 100 }, server_time: 120, ...over });
const loot = (item_id: string, amount: number): LootItem => ({ item_id, name: item_id, amount, image_url: null });

describe('parseBounded', () => {
  it('accepte un entier dans les bornes seulement', () => {
    expect(parseBounded('60', 10, 600)).toBe(60);
    expect(parseBounded('9', 10, 600)).toBe(null);
    expect(parseBounded('601', 10, 600)).toBe(null);
    expect(parseBounded('1.5', 10, 600)).toBe(null);
    // Délai d'opposition : 0 permis, pas de maximum.
    expect(parseBounded('0', MIN_DELAY_SECS)).toBe(0);
    expect(parseBounded('864000', MIN_DELAY_SECS)).toBe(864000);
    expect(parseBounded('-1', MIN_DELAY_SECS)).toBe(null);
    expect(parseBounded('-3', 3)).toBe(null);
    expect(parseBounded('', 3)).toBe(null);
    expect(parseBounded('3', 3)).toBe(3);
  });
});

describe('setLootAmount / clampLoot', () => {
  it('borne la quantité à la disponibilité, retire à 0, limite à 20 lignes', () => {
    expect(setLootAmount({}, 'a', 9, 3)).toEqual({ a: 3 });
    expect(setLootAmount({ a: 3 }, 'a', 0, 3)).toEqual({});
    let d = {};
    for (let i = 0; i < MAX_LOOT_LINES; i++) d = setLootAmount(d, `i${i}`, 1, 2);
    expect(setLootAmount(d, 'extra', 1, 2)).toBe(d);
  });
  it('clampLoot retire ce qui a disparu et réduit ce qui a baissé', () => {
    expect(clampLoot({ a: 5, gone: 1 }, [loot('a', 2)])).toEqual({ a: 2 });
    const same = { a: 1 };
    expect(clampLoot(same, [loot('a', 2)])).toBe(same);
    expect(lootLines({ b: 1, a: 2 })).toEqual([{ item_id: 'a', amount: 2 }, { item_id: 'b', amount: 1 }]);
  });
});

describe('canTake', () => {
  it('vol ouvert, au moins une ligne, pas de requête en cours', () => {
    expect(canTake(mine(), { a: 1 }, false)).toBe(true);
    expect(canTake(mine(), {}, false)).toBe(false);
    expect(canTake(mine(), { a: 1 }, true)).toBe(false);
    expect(canTake(mine('waiting'), { a: 1 }, false)).toBe(false);
    expect(canTake(null, { a: 1 }, false)).toBe(false);
  });
});

describe('isStealing / stealPossible / targets', () => {
  it('seul mon vol bloque', () => {
    expect(isStealing(state({ mine: mine('waiting') }))).toBe(true);
    expect(isStealing(state({ alerts: [{ id: 'x', target_name: 'B', status: 'waiting', opens_at: 1 }] }))).toBe(false);
    expect(isStealing(null)).toBe(false);
  });
  it('les contenants protégés ne sont pas des cibles', () => {
    const targets = { players: [], containers: [{ tool_id: 'c1', name: 'Coffre', protected: true }, { tool_id: 'c2', name: 'Sac', protected: false }] };
    expect(visibleTargets(targets).containers.map((c) => c.tool_id)).toEqual(['c2']);
    expect(stealPossible(null, targets)).toBe(true);
    expect(stealPossible(null, { players: [], containers: [targets.containers[0]] })).toBe(false);
    expect(stealPossible(null, null)).toBe(false);
    expect(stealPossible(state({ mine: mine() }), null)).toBe(true);
  });
  it('nearbyCount ignore soi et les groupes en route', () => {
    const travel = { nearby: [{ leader_id: '2', members: [{ user_id: '2', name: 'B' }, { user_id: '1', name: 'Moi' }], moving: false }, { leader_id: '4', members: [{ user_id: '4', name: 'D' }], moving: true }] } as TravelState;
    expect(nearbyCount(travel, '1')).toBe(1);
    expect(nearbyCount(null, '1')).toBe(0);
  });
  it('sameTarget compare le genre et l\'identifiant', () => {
    expect(sameTarget({ kind: 'player', user_id: '1' }, { kind: 'player', user_id: '1' })).toBe(true);
    expect(sameTarget({ kind: 'player', user_id: '1' }, { kind: 'container', tool_id: '1' })).toBe(false);
    expect(sameTarget(null, { kind: 'player', user_id: '1' })).toBe(false);
  });
});

describe('resultToShow / visibleAlerts', () => {
  it('annonce un résultat récent, une seule fois, pas pendant un vol', () => {
    expect(resultToShow(state(), null)?.result).toBe('theft__failed');
    expect(resultToShow(state(), 100)).toBe(null);
    expect(resultToShow(state({ server_time: 300 }), null)).toBe(null);
    expect(resultToShow(state({ mine: mine() }), null)).toBe(null);
    expect(resultToShow(null, null)).toBe(null);
  });
  it('masque les alertes déjà traitées localement', () => {
    const s = state({ alerts: [{ id: 'a', target_name: 'X', status: 'waiting', opens_at: 1 }, { id: 'b', target_name: 'Y', status: 'open', opens_at: 1 }] });
    expect(visibleAlerts(s, new Set(['a'])).map((a) => a.id)).toEqual(['b']);
    expect(visibleAlerts(null, new Set())).toEqual([]);
  });
});


describe('délai en jours/heures/minutes', () => {
  it('découpe et recompose (24 h par défaut), vide = 0, refuse le non entier', () => {
    expect(splitDelay(86400)).toEqual({ d: '1', h: '0', m: '0' });
    expect(splitDelay(83_520)).toEqual({ d: '0', h: '23', m: '12' });
    expect(joinDelay('1', '0', '0')).toBe(86400);
    expect(joinDelay('', '23', '12')).toBe(83_520);
    expect(joinDelay('0', '0', '0')).toBe(0);
    expect(joinDelay('0', '-1', '0')).toBe(null);
    expect(joinDelay('1.5', '0', '0')).toBe(null);
  });
});
