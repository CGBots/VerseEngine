import { useEffect } from 'react';
import { openExternal } from '../discord';
import type { Translator } from '../i18n';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';
import { DeleteCharacter } from './DeleteCharacter';
import { MyData } from './MyData';
import { License } from './License';
import { MapThemePicker } from './MapThemePicker';

/** Paramètres. Le brouillard de l'univers est réglé en mode admin (`UniverseSettingsWindow`). */
export function SettingsPanel({ t, characterName, onCharacterDeleted, onClose }: { t: Translator; characterName: string | null; onCharacterDeleted: () => void; onClose: () => void }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <div className="dialog-backdrop" onClick={onClose}>
      <div ref={movable('settings')} className="dialog" role="dialog" aria-modal="true" aria-labelledby="settings-title" onClick={(e) => e.stopPropagation()}>
        <header>
          <h2 id="settings-title">{t('activity_ui__settings')}</h2>
          <button type="button" className="icon-button" aria-label={t('activity_ui__close')} onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        <section>
          <h3>{t('activity_ui__display_section')}</h3>
          <MapThemePicker t={t} />
          <p className="muted">{t('activity_ui__map_theme_help')}</p>
        </section>
        <section>
          <h3>{t('activity_ui__help_title')}</h3>
          <p className="muted">{t('activity_ui__help_text')}</p>
          <button type="button" className="secondary" onClick={() => void openExternal(t('support_server'))}>
            {t('activity_ui__help_server')}
          </button>
        </section>
        <MyData t={t} />
        <License t={t} />
        {characterName && <DeleteCharacter t={t} name={characterName} onDeleted={onCharacterDeleted} />}
      </div>
    </div>
  );
}
