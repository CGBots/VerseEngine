import { useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import { awayApi, type AwaySummary } from '../away/api';
import { awayLines, shouldShowAway } from '../away/model';

/**
 * « Pendant votre absence » (`docs/activity/AWAY_SPEC.md`) : résumé de ce qui est arrivé au
 * joueur depuis sa dernière visite, lu une fois après le chargement (hors mode admin, avec un
 * personnage). Ne bloque jamais la carte ; « OK » le ferme et prévient le serveur.
 */
export function AwayNotice({ t, enabled }: { t: Translator; enabled: boolean }) {
  const [summary, setSummary] = useState<AwaySummary | null>(null);
  const [dismissedUntil, setDismissedUntil] = useState<number | null>(null);
  const [asked, setAsked] = useState(false);

  useEffect(() => {
    if (!enabled || asked) return;
    setAsked(true);
    let alive = true;
    awayApi
      .get()
      .then((s) => {
        if (alive) setSummary(s);
      })
      .catch(() => {
        /* résumé facultatif : une erreur ne gêne pas le jeu */
      });
    return () => {
      alive = false;
    };
  }, [enabled, asked]);

  if (!enabled || !shouldShowAway(summary, dismissedUntil) || !summary) return null;
  const until = summary.until ?? 0;
  const close = () => {
    setDismissedUntil(until);
    void awayApi.seen(until).catch(() => {
      /* déjà fermé ici ; le serveur le remontrera à la prochaine visite au pire */
    });
  };
  return (
    <div className="away-notice" role="status" aria-label={t('activity_ui__away_title')}>
      <p className="away-notice-title">{t('activity_ui__away_title')}</p>
      <ul>
        {awayLines(t, summary.groups).map((l) => (
          <li key={l.kind}>{l.text}</li>
        ))}
      </ul>
      {summary.truncated && <p className="away-notice-muted">{t('activity_ui__away_truncated')}</p>}
      <button type="button" className="small" onClick={close}>{t('activity_ui__away_ok')}</button>
    </div>
  );
}
