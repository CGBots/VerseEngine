import { useState } from 'react';
import { newcomerApi } from '../api';
import { errorKey } from '../admin/AdminWindow';
import type { Translator } from '../i18n';

/**
 * Suppression du personnage, en deux confirmations : l'avertissement (irréversible) à accepter, puis
 * le nom du personnage à retaper. Le serveur vérifie le nom.
 */
export function DeleteCharacter({ t, name, onDeleted }: { t: Translator; name: string; onDeleted: () => void }) {
  const [step, setStep] = useState<'closed' | 'warning' | 'name'>('closed');
  const [typed, setTyped] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const cancel = () => {
    setStep('closed');
    setTyped('');
    setError(null);
  };
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await newcomerApi.deleteCharacter(typed);
      onDeleted();
    } catch (e) {
      setError(t(errorKey(e)));
      setBusy(false);
    }
  };
  return (
    <section className="delete-character">
      <h3>{t('activity_ui__character_section')}</h3>
      {step === 'closed' ? (
        <button type="button" className="danger" onClick={() => setStep('warning')}>{t('activity_ui__character_delete')}</button>
      ) : (
        <form
          className="delete-character-box"
          role="alert"
          onSubmit={(e) => {
            e.preventDefault();
            if (step === 'name' && typed.trim() === name.trim() && !busy) void remove();
          }}
        >
          <p><strong>⚠️ {t('activity_ui__character_delete_warning', { name })}</strong></p>
          <p>{t('activity_ui__character_delete_details')}</p>
          {step === 'name' && (
            <label>
              {t('activity_ui__character_delete_type', { name })}
              <input value={typed} autoFocus autoComplete="off" onChange={(e) => setTyped(e.target.value)} />
            </label>
          )}
          {error && <p className="travel-message">{error}</p>}
          <div className="row">
            <button type="button" className="secondary" disabled={busy} onClick={cancel}>{t('activity_ui__cancel')}</button>
            {step === 'warning' ? (
              <button key="continue" type="button" className="danger" onClick={() => setStep('name')}>{t('activity_ui__character_delete_continue')}</button>
            ) : (
              <button key="final" type="submit" className="danger" disabled={busy || typed.trim() !== name.trim()}>{t('activity_ui__character_delete_final')}</button>
            )}
          </div>
        </form>
      )}
    </section>
  );
}
