import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ApiError, travelApi, type CharacterView, type PresentPerson, type StatView } from '../api';
import { initials } from '../map/player';
import { openExternal } from '../discord';
import type { Translator } from '../i18n';
import { Countdown } from './Countdown';

function fmt(v: unknown): string {
  if (typeof v === 'number') return Number.isInteger(v) ? String(v) : v.toFixed(2);
  return String(v);
}

/** Valeur d'un effet telle qu'affichée : `×1.5` pour un multiplicateur, `= 10` / `= ✓` pour une
 *  valeur imposée, `+2` / `-1` sinon. */
export function formatModifier(modifierType: string, value: unknown): string {
  if (modifierType === 'multiplier') return `×${fmt(value)}`;
  if (modifierType === 'set' || typeof value === 'boolean' || typeof value === 'string') {
    return `= ${typeof value === 'boolean' ? (value ? '✓' : '✗') : fmt(value)}`;
  }
  const sign = value != null && Number(value) >= 0 ? '+' : '';
  return `${sign}${fmt(value)}`;
}

interface Props {
  character: CharacterView;
  avatarUrl: string | null;
  t: Translator;
  /** Boutons d'action (farm, craft, voyage), en bas du panneau. */
  actions?: ReactNode;
  onResync: () => void;
  /** Prochain arrêt de la navette, à bord. */
  ride?: ReactNode;
  /** Personnages présents au même endroit (`TravelState.present`). */
  present?: PresentPerson[];
}

/** Bulles des présents : photo (ou initiales) ; le nom paraît au survol (souris) ou au toucher. */
function PresentBubbles({ people, t }: { people: PresentPerson[]; t: Translator }) {
  const [open, setOpen] = useState<string | null>(null);
  const [hover, setHover] = useState<string | null>(null);
  const [broken, setBroken] = useState<Set<string>>(() => new Set());
  if (people.length === 0) return <p className="present-here muted">{t('activity_ui__present_here')} {t('activity_ui__present_nobody')}</p>;
  return (
    <div className="present-here">
      <span className="muted">{t('activity_ui__present_here')}</span>
      <ul className="present-bubbles">
        {people.map((p) => (
          <li key={p.user_id}>
            <button
              type="button"
              className={`present-bubble${open === p.user_id ? ' open' : ''}`}
              aria-label={p.name}
              aria-expanded={open === p.user_id}
              onClick={() => setOpen((o) => (o === p.user_id ? null : p.user_id))}
              onBlur={() => setOpen((o) => (o === p.user_id ? null : o))}
              onPointerEnter={(e) => e.pointerType === 'mouse' && setHover(p.user_id)}
              onPointerLeave={() => setHover((h) => (h === p.user_id ? null : h))}
            >
              {p.avatar && !broken.has(p.user_id) ? (
                <img src={p.avatar} alt="" onError={() => setBroken((b) => new Set(b).add(p.user_id))} />
              ) : (
                <span className="present-initials" aria-hidden>{initials(p.name)}</span>
              )}
            </button>
          </li>
        ))}
      </ul>
      {/* Sous les bulles plutôt qu'en info-bulle : le profil coupe ce qui dépasse. */}
      <p className="present-caption" aria-live="polite">{people.find((p) => p.user_id === (hover ?? open))?.name ?? '\u00a0'}</p>
    </div>
  );
}

/** Bouton « Aller au salon » : le lien est demandé au clic (le bot cherche le salon du lieu). */
function ChannelButton({ t }: { t: Translator }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const open = async () => {
    setBusy(true);
    setError(null);
    try {
      const { url } = await travelApi.channel();
      await openExternal(url);
    } catch (e) {
      setError(e instanceof ApiError ? e.key : 'activity__internal_error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <button type="button" className="secondary small channel-button" disabled={busy} onClick={() => void open()}>{t('activity_ui__go_to_channel')}</button>
      {error && <p className="muted small-text" role="alert">{t(error)}</p>}
    </>
  );
}

/** Un effet est négatif s'il réduit la statistique (multiplicateur < 1, ajout < 0). */
export function isNegative(modifierType: string, value: unknown): boolean {
  const v = Number(value);
  if (!Number.isFinite(v)) return false;
  if (modifierType === 'set') return false;
  return modifierType === 'multiplier' ? v < 1 : v < 0;
}

/**
 * Bloc replié sur sa première ligne (texte ou rangée d'étiquettes), avec un chevron pour le
 * dérouler en entier puis le replier. Sans chevron quand il tient déjà sur une ligne.
 */
function Foldable({ id, as: Tag, className, more, less, t, children }: {
  id: string;
  as: 'p' | 'ul';
  className: string;
  /** Clés des libellés du chevron (déplier, replier). */
  more: string;
  less: string;
  t: Translator;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(false);
  const ref = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || open) return;
    // Replié, il dépasse si son contenu est plus haut que la ligne affichée, ou si une étiquette
    // est coupée en largeur ; mesuré à nouveau quand le panneau change de largeur.
    const measure = () =>
      setLong(el.scrollHeight > el.clientHeight + 1 || Array.from(el.children).some((c) => c.scrollWidth > c.clientWidth + 1));
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [children, open]);
  const toggle = () => long && setOpen((o) => !o);
  const label = t(open ? less : more);
  return (
    <div className="fold-row">
      <Tag
        id={id}
        ref={ref as never}
        className={`${className}${open ? '' : ' clamped'}${long ? ' expandable' : ''}`}
        onClick={toggle}
      >
        {children}
      </Tag>
      {long && (
        <button
          type="button"
          className={`icon-button fold-toggle${open ? ' open' : ''}`}
          aria-expanded={open}
          aria-controls={id}
          aria-label={label}
          title={label}
          onClick={toggle}
        >
          <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
            <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
        </button>
      )}
    </div>
  );
}

/** Nom de la statistique de vitesse côté serveur (`SPEED_STAT`, src/database/stats.rs). */
export const SPEED_STAT = 'speed';

/** La vitesse d'abord (affichée en km/h), puis les autres dans l'ordre de l'univers. */
export function orderStats(stats: StatView[]): StatView[] {
  return [...stats.filter((s) => s.name === SPEED_STAT), ...stats.filter((s) => s.name !== SPEED_STAT)];
}

/** Sens de l'écart entre la valeur finale et la valeur de départ. */
export function statTrend(stat: Pick<StatView, 'value' | 'base'>): 'up' | 'down' | null {
  const v = Number(stat.value);
  const b = Number(stat.base);
  if (!Number.isFinite(v) || !Number.isFinite(b) || Math.abs(v - b) < 1e-9) return null;
  return v > b ? 'up' : 'down';
}

const LEVEL_KEYS = {
  area: 'activity_ui__effect_level_area',
  place: 'activity_ui__effect_level_place',
  universe: 'activity_ui__effect_level_universe',
} as const;

/** Une statistique : nom et valeur finale (valeur de départ en sourdine si les effets la changent),
 *  puis les effets qui l'ont modifiée. */
function StatRow({ stat, t, onResync }: { stat: StatView; t: Translator; onResync: () => void }) {
  const speed = stat.name === SPEED_STAT;
  const show = (v: unknown) =>
    typeof v === 'boolean' ? t(v ? 'activity_ui__stat_true' : 'activity_ui__stat_false') : speed ? t('activity_ui__speed_value', { speed: fmt(v) }) : fmt(v);
  const trend = statTrend(stat);
  return (
    <li className="stat-row">
      <div className="stat-line">
        <span className="stat-name">{speed ? t('activity_ui__speed') : stat.name}</span>
        <span className={`stat-value${trend ? ` ${trend}` : ''}`}>
          {trend && <span className="muted stat-base">{t('activity_ui__stat_base', { value: show(stat.base) })}</span>}
          {show(stat.value)}
        </span>
      </div>
      {stat.effects.length > 0 && (
        <ul className="statuses stat-effects">
          {stat.effects.map((e, i) => (
            <li key={`${e.source}-${i}`} className={isNegative(e.modifier_type, e.value) ? 'negative' : undefined}>
              <strong>{formatModifier(e.modifier_type, e.value)}</strong>
              {e.level !== 'player' && <span className="muted">{t(LEVEL_KEYS[e.level])}</span>}
              {e.end_timestamp && (
                <span className="muted">· {t('activity_ui__expires', { time: '' })}<Countdown until={e.end_timestamp} onElapsed={onResync} /></span>
              )}
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

/** Menu vertical gauche, à la manière d'un profil Discord : identité, position, vitesse,
 *  description, statistiques avec leurs effets (repliées sur leur première ligne), puis les actions (farm, craft, voyage). */
export function CharacterPanel({ character, avatarUrl, t, actions, onResync, ride, present = [] }: Props) {
  const image = character.image_url ?? avatarUrl;
  const travel = character.travel;
  const loc = character.location;
  return (
    <aside className="side-panel" aria-label={t('activity_ui__character')}>
      <div className="profile">
        <div className="profile-banner" aria-hidden />
        <header className="identity">
          {image ? <img className="portrait" src={image} alt="" /> : <div className="portrait placeholder" aria-hidden />}
          <h1>{character.name}</h1>
        </header>
        <div className="profile-body">

      {loc && (
        <section>
          <h2>{t('activity_ui__location')}</h2>
          {loc.kind === 'road' ? (
            <p>{t('activity_ui__on_road', { road: loc.name ?? '?', destination: loc.destination_name ?? '?' })}</p>
          ) : (
            <p>{loc.name ?? loc.id}</p>
          )}
          {ride && <p className="eta">{ride}</p>}
          {travel?.in_move && travel.eta_timestamp && (
            <p className="eta">
              {t('activity_ui__remaining', { time: '' })} <Countdown until={travel.eta_timestamp} onElapsed={onResync} />
            </p>
          )}
          <PresentBubbles people={present} t={t} />
          <ChannelButton t={t} />
        </section>
      )}

      <section>
        <h2>{t('activity_ui__description')}</h2>
        {character.description ? (
          <Foldable id="character-description" as="p" className="description" more="activity_ui__description_more" less="activity_ui__description_less" t={t}>
            {character.description}
          </Foldable>
        ) : (
          <p className="description">—</p>
        )}
      </section>

      <section>
        <h2>{t('activity_ui__stats')}</h2>
        {character.stats.length === 0 ? (
          <p className="muted">—</p>
        ) : (
          <Foldable id="character-stats" as="ul" className="stat-list" more="activity_ui__stats_more" less="activity_ui__stats_less" t={t}>
            {orderStats(character.stats).map((st) => (
              <StatRow key={st.id} stat={st} t={t} onResync={onResync} />
            ))}
          </Foldable>
        )}
      </section>
        </div>
      </div>

      {actions}
    </aside>
  );
}
