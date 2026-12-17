import { useEffect, useRef } from 'react';
import type { Translator } from '../i18n';
import { CloseIcon } from './icons/Icons';

/** Liste des personnes d'une épingle, près du clic ; défile à la molette si elle est longue. */
export function PresenceList({ t, names, x, y, onClose }: { t: Translator; names: string[]; x: number; y: number; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    const onDown = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose();
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('pointerdown', onDown, true);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('pointerdown', onDown, true);
    };
  }, [onClose]);
  // Gardée dans l'écran : à gauche ou au-dessus du clic près des bords.
  const left = Math.max(8, Math.min(x + 12, window.innerWidth - 248));
  const top = Math.max(8, Math.min(y - 12, window.innerHeight - 288));
  return (
    <div ref={ref} className="presence-list" role="dialog" aria-label={t('activity_ui__map_people', { count: names.length })} style={{ left, top }}>
      <header>
        <strong>{t('activity_ui__map_people', { count: names.length })}</strong>
        <button type="button" className="icon-button" aria-label={t('activity_ui__close')} onClick={onClose}>
          <CloseIcon size={16} />
        </button>
      </header>
      <ul onWheel={(e) => e.stopPropagation()}>
        {names.map((n, i) => (
          <li key={`${n}-${i}`}>{n}</li>
        ))}
      </ul>
    </div>
  );
}
