import { useState } from 'react';
import type { Translator } from '../i18n';

/** Une félicitation plus vieille que ça n'est plus montrée (elle a déjà été vue, ou reçue en
 *  message privé Discord). */
export const MAP_COMPLETE_NOTICE_SECS = 3600;

const storageKey = (universeId: string) => `ve.mapComplete.${universeId}`;

/** La notification est-elle à montrer ? Récente, et pas encore fermée pour ce moment-là. */
export function shouldShowMapComplete(completedAt: number | null | undefined, now: number, dismissed: string | null): boolean {
  if (completedAt == null) return false;
  if (now - completedAt > MAP_COMPLETE_NOTICE_SECS) return false;
  return dismissed !== String(completedAt);
}

function readDismissed(universeId: string): string | null {
  try {
    return localStorage.getItem(storageKey(universeId));
  } catch {
    return null;
  }
}

/**
 * Toute la carte disponible est découverte : félicitations, avec un clin d'œil aux routes
 * secrètes qui restent peut-être à trouver. Fermée une fois, elle ne revient pas.
 */
export function MapCompleteNotice({ t, universeId, universeName, completedAt, now }: { t: Translator; universeId: string; universeName: string; completedAt: number | null | undefined; now: number }) {
  const [dismissed, setDismissed] = useState(() => readDismissed(universeId));
  if (!shouldShowMapComplete(completedAt, now, dismissed)) return null;
  const close = () => {
    const v = String(completedAt);
    try {
      localStorage.setItem(storageKey(universeId), v);
    } catch {
      /* stockage indisponible : fermée pour cette session seulement */
    }
    setDismissed(v);
  };
  return (
    <div className="map-complete" role="status">
      <p className="map-complete-title">{t('activity_ui__map_complete_title')}</p>
      <p>{t('activity_ui__map_complete_message', { universe: universeName })}</p>
      <button type="button" className="small" onClick={close}>{t('activity_ui__map_complete_ok')}</button>
    </div>
  );
}
