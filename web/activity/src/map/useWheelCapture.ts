import { useEffect, type RefObject } from 'react';

/**
 * La molette sur l'élément zoome la carte sans faire défiler la page ou la fenêtre autour. React
 * pose ses écouteurs `wheel` en passif (`preventDefault` sans effet) : on en ajoute un actif.
 */
export function useWheelCapture(ref: RefObject<Element | null>): void {
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const stop = (e: Event) => e.preventDefault();
    el.addEventListener('wheel', stop, { passive: false });
    return () => el.removeEventListener('wheel', stop);
  }, [ref]);
}
