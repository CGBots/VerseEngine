import type { AuditEntryView } from './api';

/** Icône d'un domaine du journal. */
export const DOMAIN_ICONS: Record<string, string> = {
  travel: '🧭', teleport: '✨', trade: '🤝', theft: '🗡️', craft: '🔨', farm: '🌿',
  item: '🎒', character: '👤', settings: '⚙️', music: '🎵', map: '🗺️',
};

export const domainOf = (kind: string) => kind.split('.')[0];

/** Clé de jour locale (AAAA-MM-JJ) d'un instant. */
function dayKey(secs: number): string {
  const d = new Date(secs * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** Entrées groupées par jour (ordre conservé : la plus récente d'abord). */
export function groupByDay(entries: AuditEntryView[]): { day: string; at: number; entries: AuditEntryView[] }[] {
  const out: { day: string; at: number; entries: AuditEntryView[] }[] = [];
  for (const e of entries) {
    const day = dayKey(e.at);
    const last = out[out.length - 1];
    if (last && last.day === day) last.entries.push(e);
    else out.push({ day, at: e.at, entries: [e] });
  }
  return out;
}

/** « aujourd'hui », « hier » ou la date. */
export function dayLabel(at: number, now: number): 'today' | 'yesterday' | 'date' {
  if (dayKey(at) === dayKey(now)) return 'today';
  if (dayKey(at) === dayKey(now - 86_400)) return 'yesterday';
  return 'date';
}

/** Valeur d'un détail : vrai / faux traduits (y compris dans « avant → après »). */
export function valueText(value: string, yes: string, no: string): string {
  return value.replace(/\btrue\b/g, yes).replace(/\bfalse\b/g, no).replace(/_/g, ' ');
}

/**
 * Données brutes à plat : une ligne `champ: valeur` par donnée, champs imbriqués en chemin
 * (`place.name`, `items.1.amount`). Les valeurs typées de MongoDB sont dépliées : identifiant
 * (`$oid`) → texte, date (`$date`) → date locale, nombres longs → nombre.
 */
export function flattenRaw(raw: unknown, locale?: string): [string, string][] {
  const out: [string, string][] = [];
  const scalar = (v: unknown): string | null => {
    if (v === null || v === undefined) return '';
    if (typeof v !== 'object') return String(v);
    const o = v as Record<string, unknown>;
    if (typeof o.$oid === 'string') return o.$oid;
    if (o.$date !== undefined) {
      const d = typeof o.$date === 'object' && o.$date !== null ? (o.$date as Record<string, unknown>).$numberLong : o.$date;
      const date = new Date(typeof d === 'string' && /^\d+$/.test(d) ? Number(d) : (d as string | number));
      return Number.isNaN(date.getTime()) ? String(d) : date.toLocaleString(locale);
    }
    for (const k of ['$numberLong', '$numberInt', '$numberDouble', '$numberDecimal']) if (o[k] !== undefined) return String(o[k]);
    return null;
  };
  const walk = (v: unknown, path: string) => {
    const s = scalar(v);
    if (s !== null) {
      out.push([path, s]);
      return;
    }
    if (Array.isArray(v)) {
      if (v.length === 0) out.push([path, '—']);
      v.forEach((x, i) => walk(x, `${path}.${i + 1}`));
      return;
    }
    const entries = Object.entries(v as Record<string, unknown>);
    if (entries.length === 0) out.push([path, '—']);
    for (const [k, x] of entries) walk(x, path ? `${path}.${k}` : k);
  };
  walk(raw, '');
  return out;
}
