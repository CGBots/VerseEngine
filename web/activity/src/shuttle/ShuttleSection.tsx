import type { Translator } from '../i18n';
import { Countdown } from '../components/Countdown';
import type { PlayerShuttles } from './api';
import { VehicleStatus } from './VehicleStatus';
import { freeSeats, KIND_ICON, vehicleKey } from './model';

/**
 * Navettes dans la fenêtre de voyage (`docs/activity/SHUTTLE_SPEC.md`) : à bord, la navette et
 * « Descendre » (à un arrêt) ; sinon, les lignes du lieu, les navettes à quai (« Monter », avec le
 * prix payé par chaque membre du groupe) et les prochains départs.
 */
export function ShuttleSection({ t, state, busy, onBoard, onAlight }: {
  t: Translator;
  state: PlayerShuttles | null;
  busy: boolean;
  onBoard: (lineId: string, run: number) => void;
  onAlight: () => void;
}) {
  if (!state) return null;
  const money = (n: number) => (n === 0 ? t('activity_ui__shuttle_free') : state.currency ? `${n} ${state.currency}` : String(n));
  if (state.ride) {
    const r = state.ride;
    return (
      <section className="shuttle-section" aria-label={t('activity_ui__shuttle_title')}>
        <h3>{KIND_ICON[r.kind]} {t('activity_ui__shuttle_aboard', { line: r.line_name })}</h3>
        {r.vehicle && (
          <p>
            <VehicleStatus t={t} v={r.vehicle} />
          </p>
        )}
        {r.vehicle && <p className="muted small-text">{t('activity_ui__shuttle_terminus', { place: r.vehicle.terminus_name })}</p>}
        <div className="row">
          <button type="button" className="secondary" disabled={busy || !r.can_alight} onClick={onAlight}>{t('activity_ui__shuttle_alight')}</button>
        </div>
        {!r.can_alight && <p className="muted small-text">{t('activity_ui__shuttle_alight_at_stop')}</p>}
      </section>
    );
  }
  if (state.here.length === 0) return null;
  return (
    <section className="shuttle-section" aria-label={t('activity_ui__shuttle_title')}>
      <h3>{t('activity_ui__shuttle_title')}</h3>
      {!state.time_running && <p className="muted">{t('activity_ui__shuttle_time_stopped')}</p>}
      <ul className="group-list shuttle-lines">
        {state.here.map((l) => (
          <li key={l.id} className="shuttle-line">
            <span>
              <span className="name">{KIND_ICON[l.kind]} {l.name}</span>
              <span className="muted"> · {money(l.fare)}</span>
            </span>
            <span className="muted small-text">{l.stops.map((s) => s.name).join(' → ')}</span>
            {l.at_stop.map((v) => (
              <span key={vehicleKey(v)} className="row shuttle-at-stop">
                <span>
                  {t('activity_ui__shuttle_docked', { next: v.next_stop_name ?? '?' })}{' '}
                  {v.departs_at != null && <>· <Countdown until={v.departs_at} /></>}
                  <span className="muted"> · {t('activity_ui__shuttle_free_seats', { count: freeSeats(v) })}</span>
                </span>
                <button type="button" className="small" disabled={busy || freeSeats(v) === 0} onClick={() => onBoard(l.id, v.run)}>
                  {t('activity_ui__shuttle_board')}
                </button>
              </span>
            ))}
            {l.at_stop.length === 0 && l.next.length > 0 && (
              <span className="muted small-text">
                {t('activity_ui__shuttle_next')} {l.next.map((d) => `${d.time} → ${d.next_stop_name}`).join(' · ')}
              </span>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}
