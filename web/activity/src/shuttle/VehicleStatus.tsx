import { Countdown } from '../components/Countdown';
import type { Translator } from '../i18n';
import { formatDuration } from '../time';
import type { Vehicle } from './api';
import { tripSeconds } from './model';

/** Où est une navette, en une ligne. */
export function VehicleStatus({ t, v }: { t: Translator; v: Vehicle }) {
  return (
    <span>
      {v.state === 'stop' && (
        <span className="shuttle-docked">
          {t('activity_ui__shuttle_at_place', { place: v.place_name ?? '?' })}
          {v.departs_at != null && <> · {t('activity_ui__shuttle_departs_in')} <Countdown until={v.departs_at} /></>}
        </span>
      )}
      <NextStop t={t} v={v} />
    </span>
  );
}

/** Prochain arrêt, et le temps des routes qui en séparent (à quai : la durée du trajet, hors attente). */
export function NextStop({ t, v }: { t: Translator; v: Vehicle }) {
  const trip = tripSeconds(v);
  return (
    <span>
      {t('activity_ui__shuttle_next_stop', { next: v.next_stop_name ?? '?' })}
      {v.state === 'stop'
        ? trip != null && <> · <span className="countdown-text">{t('activity_ui__shuttle_trip', { time: formatDuration(trip) })}</span></>
        : v.next_stop_at != null && <> · {t('activity_ui__shuttle_arrives_in')} <Countdown until={v.next_stop_at} /></>}
    </span>
  );
}
