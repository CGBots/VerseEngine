/**
 * Export et import d'univers (`docs/activity/EXPORT_SPEC.md`) : appels à l'API.
 * Tenu à part de `api.ts` : seules la session et `ApiError` sont partagées.
 */
import { ApiError, api, getSessionToken, type UploadedMap } from '../api';

/** Résumé d'un fichier d'univers, renvoyé à l'envoi (`universe_file`). */
export interface UniverseFileSummary {
  name: string;
  format_version: number;
  exported_at: number;
  time_modifier: number;
  fog_enabled: boolean;
  counts: {
    places: number;
    roads: number;
    stats: number;
    items: number;
    recipes: number;
    loot_tables: number;
    areas: number;
    shops: number;
  };
  has_map_source: boolean;
  /** Routes secrètes (paires de bourgs), imposées par le serveur. */
  secret: [number, number][];
  /** Zones et tables d'un salon ajouté à la main, rattachées au salon générique. */
  moved_to_central: number;
  /** … ignorées (salon générique déjà pris). */
  dropped: number;
  /** Sections d'un autre bot que celui-ci ne sait pas lire (ignorées à l'import). */
  ignored_extensions?: string[];
}

export type UploadedUniverseFile = UploadedMap & { universe_file: UniverseFileSummary };

/** Taille max d'un fichier envoyé (comme une carte). */
export const MAX_UNIVERSE_FILE_BYTES = 32 * 1024 * 1024;

const authHeaders = (extra: Record<string, string> = {}) => {
  const headers = new Headers(extra);
  const token = getSessionToken();
  if (token) headers.set('Authorization', `Bearer ${token}`);
  return headers;
};

/** Envoie un fichier d'univers : il devient la carte en attente de l'assistant d'import. */
export async function uploadUniverseFile(bytes: ArrayBuffer): Promise<UploadedUniverseFile> {
  const res = await fetch('/api/admin/import/universe-file', {
    method: 'POST',
    headers: authHeaders({ Accept: 'application/json', 'Content-Type': 'application/octet-stream' }),
    body: bytes,
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new ApiError(res.status, typeof body.error === 'string' ? body.error : 'activity__internal_error');
  return body as UploadedUniverseFile;
}

/** Télécharge l'export : le fichier et son nom (lu dans `Content-Disposition`). */
export async function downloadUniverseExport(mapSource: boolean): Promise<{ blob: Blob; name: string }> {
  const res = await fetch(`/api/admin/universe/export?map_source=${mapSource}`, { headers: authHeaders() });
  if (!res.ok) {
    const body = await res.json().catch(() => ({}));
    throw new ApiError(res.status, typeof body.error === 'string' ? body.error : 'activity__internal_error');
  }
  const header = res.headers.get('Content-Disposition') ?? '';
  const match = /filename="([^"]+)"/.exec(header);
  return { blob: await res.blob(), name: match?.[1] ?? 'univers.verseengine.json.gz' };
}

/** Envoie l'export en message privé (marche aussi quand le client bloque les téléchargements). */
export const sendUniverseExport = (mapSource: boolean) =>
  api<{ result: string }>('/admin/universe/export/send', { method: 'POST', body: JSON.stringify({ map_source: mapSource }) });
