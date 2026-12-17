import { useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import { auditApi } from '../audit/api';
import { errorKey } from './AdminWindow';
import { CloseIcon } from '../components/icons/Icons';
import { movable } from '../windowMove';
import { flattenRaw } from '../audit/model';

/**
 * Données brutes d'une opération du journal : le document tel qu'enregistré en base (identifiants
 * Discord, lieux, objets, détails), sans mise en forme ni noms résolus. Pour vérifier un litige.
 */
export function AuditRawDialog({ t, entryId, locale, onClose }: { t: Translator; entryId: string; locale: string; onClose: () => void }) {
  const [lines, setLines] = useState<[string, string][] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    let alive = true;
    auditApi
      .raw(entryId)
      .then((raw) => alive && setLines(flattenRaw(raw, locale)))
      .catch((e) => alive && setError(t(errorKey(e))));
    return () => {
      alive = false;
    };
  }, [entryId, t, locale]);
  const text = lines ? lines.map(([k, v]) => `${k}: ${v}`).join('\n') : null;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  const copy = async () => {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // Presse-papiers refusé (cadre de Discord) : le texte reste sélectionnable à la main.
    }
  };
  return (
    <div className="dialog-backdrop" onClick={onClose}>
      <div ref={movable('audit-raw')} className="dialog audit-raw" role="dialog" aria-modal="true" aria-labelledby="audit-raw-title" onClick={(e) => e.stopPropagation()}>
        <header>
          <h2 id="audit-raw-title">{t('activity_ui__audit_raw_title')}</h2>
          <button type="button" className="icon-button" aria-label={t('activity_ui__close')} onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        {error && <p className="travel-message" role="alert">{error}</p>}
        {!text && !error && <p className="muted">{t('activity_ui__loading')}</p>}
        {text && (
          <>
            <dl className="audit-raw-fields" tabIndex={0}>
              {lines!.map(([k, v]) => (
                <div key={k}>
                  <dt>{k}</dt>
                  <dd>{v}</dd>
                </div>
              ))}
            </dl>
            <div className="row">
              <button type="button" className="secondary small" onClick={() => void copy()}>
                {t(copied ? 'activity_ui__audit_raw_copied' : 'activity_ui__audit_raw_copy')}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
