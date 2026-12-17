import type { AdminStat, StatBody, StatKind, StatUses, StatValue } from './statsApi';

/**
 * Brouillon de la fiche d'une statistique (champs texte, comme saisis). Mêmes règles que le
 * serveur (`src/stats_admin/logic.rs`), qui revérifie tout : ici, seulement pour guider l'admin.
 */
export interface StatDraft {
  id: string | null;
  name: string;
  kind: StatKind;
  base: string;
  min: string;
  max: string;
  /** `speed` : nom figé, type numérique. */
  protected: boolean;
  /** Type enregistré (`null` à la création) : seuls `int` ↔ `float` peuvent changer. */
  savedKind: StatKind | null;
  /** Cachée aux joueurs. */
  hidden: boolean;
}

export const KINDS: StatKind[] = ['int', 'float', 'text', 'bool'];
export const KIND_KEY: Record<StatKind, string> = {
  int: 'activity_ui__stats_kind_int',
  float: 'activity_ui__stats_kind_float',
  text: 'activity_ui__stats_kind_text',
  bool: 'activity_ui__stats_kind_bool',
};
export const MAX_STAT_NAME = 32;
export const MAX_TEXT_VALUE = 200;

export const isNumeric = (k: StatKind) => k === 'int' || k === 'float';

export function statDraft(s: AdminStat | null): StatDraft {
  if (!s) return { id: null, name: '', kind: 'int', base: '0', min: '', max: '', protected: false, savedKind: null, hidden: false };
  return {
    id: s.id,
    name: s.name,
    kind: s.kind,
    base: String(s.base),
    min: s.min === null ? '' : String(s.min),
    max: s.max === null ? '' : String(s.max),
    protected: s.protected,
    savedKind: s.kind,
    hidden: s.hidden,
  };
}

/** Types proposés : tous à la création (numériques seulement pour `speed`), sinon le type actuel ou `int` ↔ `float`. */
export function allowedKinds(d: StatDraft): StatKind[] {
  const from = d.savedKind;
  if (from === null) return d.protected ? ['int', 'float'] : KINDS;
  return isNumeric(from) ? ['int', 'float'] : [from];
}

/** Nom valide : 1 à 32 caractères, lettres, chiffres, espaces, `_`, `-`, `'` (pas de `:` ni `#`). */
export function validName(name: string): boolean {
  const n = [...name].length;
  return n > 0 && n <= MAX_STAT_NAME && name.trim() === name && /^[\p{L}\p{N} _'-]+$/u.test(name);
}

function number(kind: StatKind, s: string): number | null {
  const t = s.trim().replace(',', '.');
  if (t === '') return null;
  const n = Number(t);
  if (!Number.isFinite(n)) return null;
  if (kind === 'int' && !Number.isInteger(n)) return null;
  return n;
}

/** Corps de la requête, ou la clé Fluent de la première erreur. */
export function statBody(d: StatDraft): { body: StatBody } | { error: string } {
  const name = d.name.trim();
  if (!validName(name)) return { error: 'stat_admin__invalid_name' };
  let base: StatBody['base'];
  let min: number | null = null;
  let max: number | null = null;
  if (isNumeric(d.kind)) {
    const b = number(d.kind, d.base);
    if (b === null) return { error: 'stat_admin__invalid_value' };
    base = b;
    if (d.min.trim() !== '') {
      min = number(d.kind, d.min);
      if (min === null) return { error: 'stat_admin__invalid_value' };
    }
    if (d.max.trim() !== '') {
      max = number(d.kind, d.max);
      if (max === null) return { error: 'stat_admin__invalid_value' };
    }
    if (min !== null && max !== null && min > max) return { error: 'stat_admin__min_above_max' };
    if ((min !== null && b < min) || (max !== null && b > max)) return { error: 'stat_admin__base_out_of_bounds' };
  } else if (d.kind === 'bool') {
    if (d.base !== 'true' && d.base !== 'false') return { error: 'stat_admin__invalid_value' };
    base = d.base === 'true';
  } else {
    base = d.base.trim();
    if ([...base].length > MAX_TEXT_VALUE) return { error: 'stat_admin__invalid_value' };
  }
  return { body: { name, kind: d.kind, base, min, max, hidden: d.hidden } };
}

/** Valeur saisie pour un personnage (type et bornes de la statistique), ou la clé de l'erreur. */
export function characterValue(s: AdminStat, raw: string): { value: StatValue } | { error: string } {
  if (isNumeric(s.kind)) {
    const v = number(s.kind, raw);
    if (v === null) return { error: 'stat_admin__invalid_value' };
    if ((s.min !== null && v < s.min) || (s.max !== null && v > s.max)) return { error: 'stat_admin__value_out_of_bounds' };
    return { value: v };
  }
  if (s.kind === 'bool') return raw === 'true' || raw === 'false' ? { value: raw === 'true' } : { error: 'stat_admin__invalid_value' };
  const text = raw.trim();
  return [...text].length > MAX_TEXT_VALUE ? { error: 'stat_admin__invalid_value' } : { value: text };
}

/** Changement de type : la valeur de base suit (texte → `''`, booléen → `false`). */
export function withKind(d: StatDraft, kind: StatKind): StatDraft {
  if (kind === d.kind) return d;
  if (isNumeric(kind) && isNumeric(d.kind)) {
    const round = (s: string) => {
      const n = number('float', s);
      return n === null ? s : String(kind === 'int' ? Math.round(n) : n);
    };
    return { ...d, kind, base: round(d.base), min: round(d.min), max: round(d.max) };
  }
  return { ...d, kind, base: kind === 'bool' ? 'false' : kind === 'text' ? '' : '0', min: '', max: '' };
}

/** La suppression non forcée serait refusée (même règle que le serveur). */
export function blocking(u: StatUses): boolean {
  const m = u.modifiers;
  return u.items.length > 0 || m.characters + m.places + m.areas + m.roads + m.stats > 0;
}

/** La fiche change ce qui compte pour les personnages (base, type, bornes), pas seulement le nom. */
export function baseChanged(d: StatDraft, saved: AdminStat | null): boolean {
  if (!saved) return false;
  const b = statBody(d);
  if ('error' in b) return false;
  const { kind, base, min, max } = b.body;
  return kind !== saved.kind || base !== saved.base || min !== saved.min || max !== saved.max;
}

/** Valeur lisible d'une ligne de la liste. */
export function showValue(v: AdminStat['base'] | null): string {
  return v === null ? '—' : String(v);
}

/** Nom à écrire dans une formule (`joueur.<clé>`), comme `stat_key` côté moteur : minuscules,
 *  espaces remplacés par `_`. `null` si le nom ne peut pas y être cité (tiret, apostrophe…). */
export function formulaKey(name: string): string | null {
  const key = name.trim().toLowerCase().split(/\s+/).filter(Boolean).join('_');
  return /^[\p{L}_][\p{L}\p{N}_]*$/u.test(key) ? key : null;
}
