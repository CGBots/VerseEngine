import { useCallback, useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import { errorKey } from '../admin/AdminWindow';
import { Countdown } from '../components/Countdown';
import { explain } from '../shop/model';
import { propertyApi, type PropertyState } from './api';
import { visibleAlerts } from './model';

/**
 * Propriétés, visible même fenêtres fermées (`docs/activity/PROPERTY_SPEC.md`) :
 * - **alerte d'effraction** pour les présents au lieu et les détenteurs de la clé : « Arrêter »
 *   (le nom de l'intrus n'est montré qu'à qui l'arrête) ou « Fermer » (masque l'alerte) ;
 * - **mon effraction** : compte à rebours, « Renoncer » ;
 * - **je suis dans une propriété** : « Sortir » ; résident, la liste des présents avec
 *   « Expulser » pour les autres (seul un résident présent dans la propriété le peut).
 */
export function PropertyLayer({ t, version }: { t: Translator; version: number }) {
  const [state, setState] = useState<PropertyState | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState<Set<string>>(() => new Set());
  const [revealed, setRevealed] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      setState(await propertyApi.state());
    } catch {
      setState(null);
    }
  }, []);
  useEffect(() => {
    void reload();
  }, [reload, version]);

  const act = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await action();
      if (r && typeof r === 'object' && 'here' in r) setState(r as PropertyState);
    } catch (e) {
      setMessage(explain(t, errorKey(e)));
    } finally {
      setBusy(false);
      void reload();
    }
  };

  if (!state) return null;
  const alerts = visibleAlerts(state, dismissed);
  const { inside, intrusion } = state;
  if (alerts.length === 0 && !inside && !intrusion && !revealed && !message) return null;

  return (
    <div className="theft-alerts property-layer" role="region" aria-label={t('activity_ui__property_title')}>
      {revealed !== null && (
        <div className="theft-alert revealed" role="status">
          <p>{t('activity_ui__property_stopped')}</p>
          {revealed && <p className="strong">{t('activity_ui__property_revealed', { name: revealed })}</p>}
          <div className="row">
            <button type="button" className="secondary" onClick={() => setRevealed(null)}>{t('activity_ui__property_dismiss')}</button>
          </div>
        </div>
      )}
      {alerts.map((a) => (
        <div key={a.id} className={`theft-alert${a.my_property ? ' victim' : ''}`} role="alert">
          <p className={a.my_property ? 'strong' : undefined}>
            {t(a.my_property ? 'activity_ui__property_alert_mine' : 'activity_ui__property_alert', { name: a.property_name })}
          </p>
          <p className="muted">{t('activity_ui__property_alert_until')} <Countdown until={a.ends_at} onElapsed={() => void reload()} /></p>
          <div className="row">
            <button
              type="button"
              className="danger"
              disabled={busy}
              onClick={() =>
                void act(async () => {
                  const r = await propertyApi.stop(a.id);
                  setRevealed(r.intruder_name);
                })
              }
            >
              {t('activity_ui__property_stop')}
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => setDismissed(new Set([...dismissed, a.id]))}>
              {t('activity_ui__property_dismiss')}
            </button>
          </div>
        </div>
      ))}
      {intrusion && (
        <div className="theft-alert" role="status">
          <p className="strong">{t('activity_ui__property_intruding', { name: intrusion.property_name })}</p>
          <p className="muted">{t('activity_ui__property_intrusion_left')} <Countdown until={intrusion.ends_at} onElapsed={() => void reload()} /></p>
          <div className="row">
            <button type="button" className="secondary" disabled={busy} onClick={() => void act(() => propertyApi.abort())}>{t('activity_ui__property_abort')}</button>
          </div>
        </div>
      )}
      {inside && (
        <div className="theft-alert property-inside" role="status">
          <p className="strong">
            {t(inside.mode === 'intruder' ? 'activity_ui__property_inside_intruder' : 'activity_ui__property_inside', { name: inside.name })}
          </p>
          {inside.mode === 'resident' && state.occupants.length > 1 && (
            <ul className="group-list" aria-label={t('activity_ui__property_occupants')}>
              {state.occupants.map((o) => (
                <li key={o.user_id}>
                  <span className="name">{o.name}{o.intruder && <span className="muted"> · {t('activity_ui__property_intruder')}</span>}</span>
                  {o.intruder && (
                    <button type="button" className="small danger" disabled={busy} onClick={() => void act(() => propertyApi.expel(inside.property_id, o.user_id))}>
                      {t('activity_ui__property_expel')}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
          <div className="row">
            <button type="button" className="secondary" disabled={busy} onClick={() => void act(() => propertyApi.leave())}>{t('activity_ui__property_leave')}</button>
          </div>
        </div>
      )}
      {message && (
        <div className="theft-alert" role="status">
          <p>{message}</p>
          <div className="row">
            <button type="button" className="secondary" onClick={() => setMessage(null)}>{t('activity_ui__property_dismiss')}</button>
          </div>
        </div>
      )}
    </div>
  );
}
