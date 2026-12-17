/** Au-delà, un morceau n'est pas gardé d'avance (ambiances de plusieurs heures). */
export const MAX_KEPT_BYTES = 32 * 1024 * 1024;

/**
 * Fichier entier d'un morceau, lu par plages comme le ferait le lecteur (le serveur borne chaque
 * réponse), en adresse `blob:` qui se joue sans le serveur. `null` : trop gros.
 */
export async function downloadTrack(url: string, get: typeof fetch = (...a) => fetch(...a)): Promise<string | null> {
  const parts: Blob[] = [];
  let size = 0;
  let total = Infinity;
  let type = '';
  while (size < total) {
    const res = await get(url, { headers: { Range: `bytes=${size}-` }, priority: 'low' });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const range = /\/(\d+)$/.exec(res.headers.get('Content-Range') ?? '');
    total = range ? Number(range[1]) : Number(res.headers.get('Content-Length') || Infinity);
    if (total > MAX_KEPT_BYTES) {
      void res.body?.cancel();
      return null;
    }
    type = res.headers.get('Content-Type') ?? '';
    const part = await res.blob();
    if (part.size === 0) throw new Error('empty part');
    parts.push(part);
    size += part.size;
  }
  return URL.createObjectURL(new Blob(parts, { type }));
}
