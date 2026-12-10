import type { Translator } from '../i18n';
import type { TheftState } from '../theft/api';

interface Props {
  t: Translator;
  alerts: TheftState['alerts'];
  /** Nom du voleur appris en s'opposant : montré à cette personne seulement, jusqu'à fermeture. */
  revealed: { thiefName: string; result: string } | null;
  busy: boolean;
  onReact: (theftId: string) => void;
  onIgnore: (theftId: string) => void;
  onDismissReveal: () => void;
}

/** Notification des témoins : visible même fenêtres fermées. « Réagir » arrête le vol ; « Fermer
 *  les yeux » masque l'alerte pour soi seulement. Le nom du voleur n'apparaît jamais dans l'alerte :
 *  il est montré à part, à celui qui vient de l'arrêter. */
export function TheftAlert({ t, alerts, revealed, busy, onReact, onIgnore, onDismissReveal }: Props) {
  if (alerts.length === 0 && !revealed) return null;
  return (
    <div className="theft-alerts" role="alert" aria-label={t('activity_ui__theft_alerts')}>
      {revealed && (
        <div className="theft-alert revealed">
          <p>{t(revealed.result)}</p>
          {revealed.thiefName && <p className="strong">{t('activity_ui__theft_revealed', { name: revealed.thiefName })}</p>}
          <div className="row">
            <button type="button" className="secondary" onClick={onDismissReveal}>{t('activity_ui__theft_dismiss')}</button>
          </div>
        </div>
      )}
      {alerts.map((a) => (
        // La victime sait que c'est elle ; pour elle, fermer les yeux = laisser faire (consentement).
        <div key={a.id} className={`theft-alert${a.you_are_target ? ' victim' : ''}`}>
          <p className={a.you_are_target ? 'strong' : undefined}>
            {a.you_are_target ? t('activity_ui__theft_alert_victim') : t('activity_ui__theft_alert', { name: a.target_name })}
          </p>
          <div className="row">
            <button type="button" className="danger" disabled={busy} onClick={() => onReact(a.id)}>{t('activity_ui__theft_react')}</button>
            <button
              type="button"
              className="secondary"
              disabled={busy}
              title={a.you_are_target ? t('activity_ui__theft_consent_help') : undefined}
              onClick={() => onIgnore(a.id)}
            >
              {t(a.you_are_target ? 'activity_ui__theft_consent' : 'activity_ui__theft_ignore')}
            </button>
          </div>
        </div>
      ))}
    </div>
  );
}
