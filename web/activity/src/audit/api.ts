import { api } from '../api';

/** Une ligne du journal des opérations (`/api/admin/audit`, `activity/audit_api.rs`). */
export interface AuditEntryView {
  id: string;
  /** Secondes UNIX. */
  at: number;
  /** `<domaine>.<action>`, ex. `trade.done`. */
  kind: string;
  /** Nom de qui agit ; `null` : le bot (expiration, balayage). */
  actor: string | null;
  place: string | null;
  target: { kind: string; name: string } | null;
  items: { name: string; amount: number; dir: 'in' | 'out' | null }[];
  /** `[clé, valeur]`, noms déjà résolus, « avant → après » déjà mis en forme. */
  details: [string, string][];
}

export interface AuditPage {
  entries: AuditEntryView[];
  page: number;
  pages: number;
  total: number;
  /** Fin figée de la période : à renvoyer pour les pages suivantes. */
  until: number;
  domains: string[];
}

/** Filtres du journal (tous facultatifs ; `depuis` : `1h`, `24h`, `7j`…). */
export interface AuditFilters {
  joueur?: string;
  type?: string;
  depuis?: string;
  lieu?: string;
}

/** Paramètres de requête : seulement les filtres renseignés. */
export function auditQuery(f: AuditFilters, page = 0, until?: number): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(f)) if (v) q.set(k, v);
  if (page > 0) q.set('page', String(page));
  if (until !== undefined) q.set('jusqu', String(until));
  const s = q.toString();
  return s ? `?${s}` : '';
}

export const auditApi = {
  page: (f: AuditFilters, page = 0, until?: number) => api<AuditPage>(`/admin/audit${auditQuery(f, page, until)}`),
  /** Une entrée telle qu'enregistrée (JSON étendu MongoDB, identifiants bruts). */
  raw: (id: string) => api<unknown>(`/admin/audit/${encodeURIComponent(id)}`),
  /** Le fichier CSV est envoyé en message privé (un téléchargement n'est pas fiable dans Discord). */
  export: (f: AuditFilters) => api<{ result: string; count: number }>(`/admin/audit/export${auditQuery(f)}`, { method: 'POST' }),
};
