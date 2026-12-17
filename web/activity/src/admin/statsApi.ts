import { api } from '../api';

/** Contrat de l'API de l'éditeur de statistiques (`docs/activity/STATS_SPEC.md`, `src/activity/stats_api.rs`). */
export type StatKind = 'int' | 'float' | 'text' | 'bool';
export type StatValue = number | string | boolean;

export interface StatUses {
  /** Objets dont un effet vise la statistique. */
  items: string[];
  /** Modificateurs actifs, par porteur. */
  modifiers: { characters: number; places: number; areas: number; roads: number; stats: number };
  /** Fiches qui ont une copie de la statistique (perdue à la suppression, non bloquant). */
  character_values: number;
}

export interface AdminStat {
  id: string;
  name: string;
  kind: StatKind;
  base: StatValue;
  min: number | null;
  max: number | null;
  /** Lecture seule : jamais utilisée par le jeu. */
  formula: string | null;
  /** `speed` : ni suppression ni renommage, reste numérique. */
  protected: boolean;
  /** Cachée aux joueurs : une variable de leur personnage. */
  hidden: boolean;
  uses: StatUses;
}

export interface AdminStats {
  stats: AdminStat[];
  can_edit: boolean;
  speed: string;
}

export interface StatBody {
  name: string;
  kind: StatKind;
  base: StatValue;
  min: number | null;
  max: number | null;
  hidden: boolean;
}

/** Valeur d'une statistique cachée pour un personnage, avant tout effet. */
export interface CharacterValue {
  user_id: string;
  name: string;
  value: StatValue;
  /** Sa propre valeur ; sinon il suit la base. */
  own: boolean;
}

/** Après une modification de la base, du type ou des bornes : aucun personnage n'est modifié ;
 *  ceux qui ont leur propre valeur ne suivent pas la nouvelle base. */
export interface StatImpact {
  keep: { name: string; value: StatValue; clamped: boolean }[];
  follow: number;
}

const send =<T>(method: string, path: string, body?: unknown) =>
  api<T>(path, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });

export const statsApi = {
  list: () => api<AdminStats>('/admin/stats'),
  create: (body: StatBody) => send<{ id: string; result: string }>('POST', '/admin/stats', body),
  update: (id: string, body: StatBody) => send<{ id: string; result: string; impact: StatImpact | null }>('PUT', `/admin/stats/${encodeURIComponent(id)}`, body),
  values: (id: string) => api<{ values: CharacterValue[] }>(`/admin/stats/${encodeURIComponent(id)}/values`),
  setValue: (id: string, userId: string, value: StatValue) =>
    send<{ result: string }>('PUT', `/admin/stats/${encodeURIComponent(id)}/values/${encodeURIComponent(userId)}`, { value }),
  remove: (id: string, force: boolean) =>
    send<{ name: string; cleaned: { items: number; modifier_holders: number; character_values: number } }>(
      'DELETE',
      `/admin/stats/${encodeURIComponent(id)}?force=${force ? 'true' : 'false'}`,
    ),
};
