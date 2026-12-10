import { useState } from 'react';
import { ApiError } from '../api';
import type { Translator } from '../i18n';
import { downloadUniverseExport, sendUniverseExport } from './universeFileApi';

/**
 * Export de l'univers (`docs/activity/EXPORT_SPEC.md`) : un fichier unique (carte, objets,
 * recettes, réglages…), sans les joueurs. Téléchargement, ou message privé quand le client
 * Discord bloque les téléchargements.
 */
export function UniverseExportBox({ t }: { t: Translator }) {
  const [mapSource, setMapSource] = useState(true);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const run = async (f: () => Promise<string>) => {
    setBusy(true);
    setMessage(null);
    try {
      setMessage(t(await f()));
    } catch (e) {
      setMessage(t(e instanceof ApiError ? e.key : 'activity__internal_error'));
    } finally {
      setBusy(false);
    }
  };
  const download = () =>
    run(async () => {
      const { blob, name } = await downloadUniverseExport(mapSource);
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = name;
      document.body.appendChild(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
      return 'activity_ui__universe_export_downloaded';
    });
  const send = () => run(async () => (await sendUniverseExport(mapSource)).result);
  return (
    <section className="admin-section">
      <h3>{t('activity_ui__universe_export_section')}</h3>
      <p className="muted">{t('activity_ui__universe_export_help')}</p>
      <label className="check">
        <input type="checkbox" checked={mapSource} disabled={busy} onChange={(e) => setMapSource(e.target.checked)} />
        {t('activity_ui__universe_export_map_source')}
      </label>
      <div className="admin-toolbar">
        <button type="button" disabled={busy} onClick={() => void download()}>
          {busy ? t('activity_ui__working') : t('activity_ui__universe_export_download')}
        </button>
        <button type="button" className="secondary" disabled={busy} onClick={() => void send()}>
          {t('activity_ui__universe_export_send')}
        </button>
      </div>
      {message && <p className="travel-message" role="status">{message}</p>}
    </section>
  );
}
