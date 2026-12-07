import { describe, expect, it } from 'vitest';
import type { FluentVariable } from '@fluent/bundle';
import type { AwayGroup, AwaySummary } from './api';
import { awayLines, formatItems, formatNames, shouldShowAway } from './model';

/** Traducteur factice : `clé{arg=valeur,…}`, pour vérifier clés et arguments. */
const t = (key: string, args?: Record<string, FluentVariable>) =>
  args ? `${key}{${Object.entries(args).map(([k, v]) => `${k}=${String(v)}`).join(',')}}` : key;

const summary = (over: Partial<AwaySummary> = {}): AwaySummary => ({
  away: true, since: 10, until: 100, truncated: false, server_time: 100,
  groups: [{ kind: 'arrivals', count: 1, places: { names: ['Port'], more: 0 } }],
  ...over,
});

describe('formatNames / formatItems', () => {
  it('joint les noms et signale la troncature', () => {
    expect(formatNames(t, { names: ['A', 'B'], more: 0 })).toBe('A, B');
    expect(formatNames(t, { names: ['A'], more: 3 })).toBe('A activity_ui__away_more{count=3}');
    expect(formatNames(t, { names: [], more: 0 })).toBe('');
  });
  it('affiche les quantités, ou « rien »', () => {
    expect(formatItems(t, [{ name: 'Pain', amount: 3 }, { name: 'Bois', amount: 1 }])).toBe('3× Pain, 1× Bois');
    expect(formatItems(t, [])).toBe('activity_ui__away_nothing');
  });
});

describe('shouldShowAway', () => {
  it('montre un résumé non vide une seule fois par onglet', () => {
    expect(shouldShowAway(summary(), null)).toBe(true);
    expect(shouldShowAway(summary(), 100)).toBe(false);
    expect(shouldShowAway(summary(), 50)).toBe(true);
  });
  it('ignore un résumé vide ou absent', () => {
    expect(shouldShowAway(null, null)).toBe(false);
    expect(shouldShowAway(summary({ away: false }), null)).toBe(false);
    expect(shouldShowAway(summary({ groups: [] }), null)).toBe(false);
    expect(shouldShowAway(summary({ until: null }), null)).toBe(false);
  });
});

describe('awayLines', () => {
  it('donne une ligne par groupe, avec ses arguments', () => {
    const groups: AwayGroup[] = [
      { kind: 'arrivals', count: 3, places: { names: ['Port', 'Val'], more: 0 } },
      { kind: 'craft_done', count: 2, items: [{ name: 'Pain', amount: 2 }] },
      { kind: 'trades_done', count: 1, partners: { names: ['Bob'], more: 0 }, received: [{ name: 'Or', amount: 5 }], given: [] },
      { kind: 'thefts_failed', stopped: 1, expired: 2 },
    ];
    expect(awayLines(t, groups)).toEqual([
      { kind: 'arrivals', text: 'activity_ui__away_arrivals{count=3,places=Port, Val}' },
      { kind: 'craft_done', text: 'activity_ui__away_craft_done{count=2,items=2× Pain}' },
      { kind: 'trades_done', text: 'activity_ui__away_trades_done{count=1,names=Bob,received=5× Or,given=activity_ui__away_nothing}' },
      { kind: 'thefts_failed', text: 'activity_ui__away_thefts_failed{count=3,stopped=1,expired=2}' },
    ]);
  });
  it('ne donne à la victime que le lieu et les objets', () => {
    const [line] = awayLines(t, [{ kind: 'thefts_suffered', count: 1, places: { names: ['Port'], more: 0 }, items: [{ name: 'Or', amount: 7 }] }]);
    expect(line.text).toBe('activity_ui__away_thefts_suffered{count=1,places=Port,items=7× Or}');
  });
  it('couvre chaque type de groupe', () => {
    const n = { names: ['X'], more: 0 };
    const all: AwayGroup[] = [
      { kind: 'arrivals', count: 1, places: n },
      { kind: 'teleported', count: 1, places: n },
      { kind: 'group_joined', count: 1, names: n },
      { kind: 'group_left', count: 1, names: n },
      { kind: 'group_invites', count: 1, names: n },
      { kind: 'craft_done', count: 1, items: [] },
      { kind: 'farm_done', count: 1, items: [] },
      { kind: 'trades_done', count: 1, partners: n, received: [], given: [] },
      { kind: 'trade_proposals', count: 1, names: n },
      { kind: 'shop_bought', count: 1, items: [], paid: [] },
      { kind: 'shop_sold', count: 1, items: [], earned: [] },
      { kind: 'thefts_suffered', count: 1, places: n, items: [] },
      { kind: 'thefts_stopped', count: 1, names: n },
      { kind: 'thefts_done', count: 1, targets: n, items: [] },
      { kind: 'thefts_failed', stopped: 1, expired: 0 },
    ];
    const lines = awayLines(t, all);
    expect(lines.map((l) => l.kind)).toEqual(all.map((g) => g.kind));
    // Clé = `…away_<kind>` (préfixe non écrit en entier : le test des traductions le prendrait pour une clé).
    for (const l of lines) expect(l.text.split('{')[0].endsWith(`__away_${l.kind}`)).toBe(true);
  });
});
