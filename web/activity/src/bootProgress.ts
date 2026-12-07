/**
 * Progression du démarrage de l'activité, affichée par la barre de l'écran de chargement.
 *
 * Étapes réelles, dans l'ordre : Discord prêt, autorisation, ouverture de la session, traductions,
 * puis données de l'univers (personnage, carte, voyages…, une part par chargement terminé).
 * Pendant une étape, la barre glisse lentement vers la fin de sa part sans l'atteindre : elle ne
 * reste jamais figée, et n'arrive au bout que lorsque tout est chargé.
 */
export type BootStep = 'discord' | 'authorize' | 'session' | 'texts' | 'universe' | 'done';

export interface BootProgress {
  step: BootStep;
  /** Étape `universe` : chargements terminés sur `total`. */
  done?: number;
  total?: number;
}

/** Part de la barre (0–1) couverte par chaque étape. */
const RANGES: Record<BootStep, [number, number]> = {
  discord: [0.04, 0.18],
  authorize: [0.18, 0.34],
  session: [0.34, 0.5],
  texts: [0.5, 0.6],
  universe: [0.6, 1],
  done: [1, 1],
};

/** Remplissage de la barre affiché avant le script (`index.html`), repris au montage. */
export const BOOT_START = RANGES.discord[0];

/** Part de l'étape vers laquelle la barre avance en attendant la fin de l'étape. */
const CREEP = 0.85;

/** Remplissage visé (0–1) pour un état du démarrage. Toujours croissant d'une étape à la suivante. */
export function barTarget(p: BootProgress): number {
  const [from, to] = RANGES[p.step];
  if (p.step !== 'universe' || !p.total) return from + (to - from) * CREEP;
  const done = Math.min(Math.max(p.done ?? 0, 0), p.total);
  const slice = (to - from) / p.total;
  const start = from + slice * done;
  return done === p.total ? to : start + slice * CREEP;
}

/** Texte affiché sous la barre (clés écrites en entier : le test des traductions les retrouve). */
const BOOT_TEXT_KEYS: Record<BootStep, string> = {
  discord: 'activity_ui__boot_discord',
  authorize: 'activity_ui__boot_authorize',
  session: 'activity_ui__boot_session',
  texts: 'activity_ui__boot_texts',
  universe: 'activity_ui__boot_universe',
  done: 'activity_ui__boot_universe',
};

export function bootTextKey(step: BootStep): string {
  return BOOT_TEXT_KEYS[step];
}
