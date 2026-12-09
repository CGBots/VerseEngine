import { useState } from 'react';
import { newcomerApi } from '../api';
import { errorKey } from '../admin/AdminWindow';
import type { Translator } from '../i18n';

/** Clé du message affiché après la demande, selon la réponse du serveur. */
export function myDataMessage(key: string): string {
  switch (key) {
    case 'my_data__sent':
      return 'activity_ui__my_data_sent';
    case 'my_data__dm_failed':
      return 'activity_ui__my_data_dm_failed';
    case 'my_data__too_big':
      return 'activity_ui__my_data_too_big';
    default:
      return key;
  }
}

/** « Mes données » : le bot envoie en message privé tout ce qu'il garde sur le joueur. */
export function MyData({ t }: { t: Translator }) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const request = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await newcomerApi.myData();
      setMessage(t(myDataMessage(r.result)));
    } catch (e) {
      setMessage(t(myDataMessage(errorKey(e))));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section>
      <h3>{t('activity_ui__my_data_section')}</h3>
      <p className="muted">{t('activity_ui__my_data_help')}</p>
      <button type="button" className="secondary" disabled={busy} onClick={() => void request()}>
        {t('activity_ui__my_data_request')}
      </button>
      {message && <p className="travel-message" role="status">{message}</p>}
    </section>
  );
}
