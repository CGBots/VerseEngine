import { openExternal } from '../discord';
import type { Translator } from '../i18n';

/** Mêmes adresses que `/licence` (`src/license.rs`). */
export const SOURCE_URL = 'https://github.com/CGBots/VerseEngine';
export const LICENSE_URL = 'https://polyformproject.org/licenses/shield/1.0.0';

/** Section « Licence » des paramètres. */
export function License({ t }: { t: Translator }) {
  return (
    <section>
      <h3>{t('activity_ui__license_section')}</h3>
      <p className="muted">{t('activity_ui__license_text')}</p>
      <div className="link-row">
        <button type="button" className="secondary" onClick={() => void openExternal(SOURCE_URL)}>
          {t('activity_ui__license_source')}
        </button>
        <button type="button" className="secondary" onClick={() => void openExternal(LICENSE_URL)}>
          {t('activity_ui__license_read')}
        </button>
      </div>
    </section>
  );
}
