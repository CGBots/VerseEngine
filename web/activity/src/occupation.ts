import type { CraftState, FarmState, TravelState } from './api';
import type { TheftState } from './theft/api';
import type { TradeState } from './trade/api';

/**
 * Ce que fait le joueur. Voyage, craft, farm et échange ouvert s'excluent : le serveur le garantit
 * (`src/occupation.rs`), l'interface ne fait que refléter son état relu par l'API.
 */
export type Occupation = 'travel' | 'craft' | 'farm' | 'trade' | 'theft' | null;

/** Occupation en cours d'après l'état serveur. Un groupe arrêté sur une route ne voyage pas. */
export function currentOccupation(travel: TravelState | null, craft: CraftState | null, farm: FarmState | null, trade: TradeState | null = null, theft: TheftState | null = null, riding = false): Occupation {
  // À bord d'une navette, on voyage (même à quai) : rien d'autre n'est permis (`SHUTTLE_SPEC.md`).
  if (travel?.travel?.in_move || riding) return 'travel';
  if (craft?.craft) return 'craft';
  if (farm?.farm) return 'farm';
  // Seul un échange ouvert bloque : une proposition en attente ne bloque rien.
  if (trade?.trade?.status === 'open') return 'trade';
  // Un vol en cours (attente ou choix) bloque comme un échange ouvert.
  if (theft?.mine) return 'theft';
  return null;
}

export interface Availability {
  /** Ouvrir la fenêtre de voyage (grisé pendant le voyage, le craft et le farm). */
  travel: boolean;
  /** Ouvrir le livre de recettes (reste ouvert pendant un craft, pour le suivre). */
  craft: boolean;
  /** Consulter l'inventaire : toujours permis (simple lecture, même en voyage, craft ou farm). */
  inventory: boolean;
  /** Lancer un farm. */
  farm: boolean;
  /** Lancer une recette depuis le livre. */
  startCraft: boolean;
  /** Ouvrir la fenêtre d'échange (reste ouverte pendant un échange, pour le suivre). */
  trade: boolean;
  /** Ouvrir la fenêtre de vol (reste ouverte pendant un vol, pour le mener). */
  theft: boolean;
  /** Utiliser ou consommer un objet (refusé pendant un échange ouvert ou un vol). */
  useItem: boolean;
}

/** Boutons utilisables. `busy` : une requête est en cours (pas de double clic). */
export function availability(occupation: Occupation, busy: boolean): Availability {
  const free = occupation === null && !busy;
  return {
    travel: free,
    craft: occupation === null || occupation === 'craft',
    inventory: true,
    farm: free,
    startCraft: free,
    trade: occupation === null || occupation === 'trade',
    theft: occupation === null || occupation === 'theft',
    useItem: occupation !== 'trade' && occupation !== 'theft',
  };
}

/** Avancement entre `start` et `end` (secondes serveur), borné à [0, 1]. */
export function progress(start: number, end: number, now: number): number {
  if (!(end > start)) return now >= end ? 1 : 0;
  return Math.min(1, Math.max(0, (now - start) / (end - start)));
}

/** Quantité saisie ramenée dans [1, max] (entier). `max` ≤ 0 : rien n'est faisable. */
export function clampQuantity(value: number, max: number): number {
  if (max < 1) return 0;
  if (!Number.isFinite(value)) return 1;
  return Math.min(max, Math.max(1, Math.floor(value)));
}
