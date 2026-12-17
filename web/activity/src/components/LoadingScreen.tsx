import { useEffect, useState } from 'react';
import { BOOT_START, barTarget, type BootProgress } from '../bootProgress';

/**
 * Écran de chargement (démarrage de l'activité, parties chargées à part) : un emblème animé, une
 * ligne de texte et, au démarrage, la barre de progression. Aux couleurs du style de carte choisi
 * (jetons de `themes.css`).
 */
export function LoadingScreen({ text, progress }: { text: string; progress?: BootProgress }) {
  return (
    <div className="loading-screen" role="status" aria-live="polite">
      <LoadingEmblem />
      <p className="loading-title">VerseEngine</p>
      {progress && <LoadingBar progress={progress} label={text} />}
      <p className="loading-text">{text}</p>
    </div>
  );
}

/**
 * Barre de progression du démarrage. Elle part du remplissage de la barre d'`index.html` (même
 * place, même dessin) et glisse vers la cible de l'étape (transition CSS, voir `barTarget`).
 */
function LoadingBar({ progress, label }: { progress: BootProgress; label: string }) {
  const target = barTarget(progress);
  const [shown, setShown] = useState(BOOT_START);
  useEffect(() => {
    // Une image plus tard : la transition part de la valeur déjà affichée.
    const id = requestAnimationFrame(() => setShown(target));
    return () => cancelAnimationFrame(id);
  }, [target]);
  const full = progress.step === 'done';
  return (
    <div
      className={`loading-bar${full ? ' full' : ''}`}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(target * 100)}
      aria-valuetext={label}
    >
      <div className="loading-bar-fill" style={{ transform: `scaleX(${shown})` }} />
    </div>
  );
}

/**
 * Emblème de chargement neutre : une boussole dont une lueur parcourt l'aiguille, pointe qui bat
 * doucement. Aussi recopié dans `index.html` (avant le chargement du script).
 */
export function LoadingEmblem() {
  return (
    <svg className="loading-emblem" viewBox="0 0 32 32" aria-hidden="true">
      <circle cx="16" cy="16" r="13" fill="#0e1117" stroke="#9aa3b2" strokeWidth="2" />
      <path d="M9 23 16 16l7-7" fill="none" stroke="#c9ced8" strokeWidth="2.6" strokeLinecap="round" />
      <path className="loading-trail" pathLength={1} d="M9 23 16 16l7-7" fill="none" stroke="#ffffff" strokeWidth="1.4" strokeLinecap="round" />
      <circle cx="16" cy="16" r="2.2" fill="#c9ced8" />
      <path className="loading-goal" d="m23 6.2 2.8 2.8-2.8 2.8-2.8-2.8z" fill="#7fa7d9" stroke="#0e1117" strokeWidth="1" strokeLinejoin="round" />
    </svg>
  );
}
