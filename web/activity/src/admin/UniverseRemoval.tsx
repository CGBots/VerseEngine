import { useState } from 'react';
import { ApiError, universeApi } from '../api';
import type { Translator } from '../i18n';

/** Texte d'une clé de résultat du bot : son `.message` s'il en a un (messages des commandes), sinon sa valeur. */
export function resultText(t: Translator, key: string): string {
  const message = t(`${key}.message`);
  return message === `${key}.message` ? t(key) : message;
}

/**
 * Retrait du serveur et suppression de l'univers (créateur seulement), comme
 * `/univers retirer_serveur` et `/univers supprimer`. Après succès, le bot prévient les activités
 * ouvertes, qui repartent sur l'écran sans univers.
 */
export function UniverseRemoval({ t, universeName }: { t: Translator; universeName: string }) {
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [typed, setTyped] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const run = async (f: () => Promise<{ result: string }>) => {
    setBusy(true);
    setMessage(null);
    try {
      setMessage(resultText(t, (await f()).result));
    } catch (e) {
      setMessage(resultText(t, e instanceof ApiError ? e.key : 'activity__internal_error'));
    } finally {
      setBusy(false);
      setConfirmRemove(false);
    }
  };
  const nameMatches = typed.trim() !== '' && typed.trim() === universeName.trim();
  return (
    <section className="admin-section">
      <h3>{t('activity_ui__universe_removal_section')}</h3>
      <p className="muted">{t('activity_ui__remove_server_help')}</p>
      <div className="admin-toolbar">
        {confirmRemove ? (
          <>
            <button type="button" className="danger" disabled={busy} onClick={() => void run(universeApi.removeServer)}>
              {t('activity_ui__remove_server_confirm')}
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => setConfirmRemove(false)}>
              {t('activity_ui__cancel')}
            </button>
          </>
        ) : (
          <button type="button" className="secondary" disabled={busy} onClick={() => setConfirmRemove(true)}>
            {t('activity_ui__remove_server_button')}
          </button>
        )}
      </div>
      <p className="muted">{t('activity_ui__universe_delete_help')}</p>
      <label className="field">
        <span>{t('activity_ui__universe_delete_name')}</span>
        <input type="text" value={typed} disabled={busy} placeholder={universeName} onChange={(e) => setTyped(e.target.value)} />
      </label>
      <div className="admin-toolbar">
        <button type="button" className="danger" disabled={busy || !nameMatches} onClick={() => void run(() => universeApi.deleteUniverse(typed))}>
          {busy ? t('activity_ui__working') : t('activity_ui__universe_delete_button')}
        </button>
      </div>
      {message && <p className="travel-message" role="status">{message}</p>}
    </section>
  );
}
