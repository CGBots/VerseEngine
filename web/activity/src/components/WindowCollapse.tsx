import { useRef, useState } from 'react';
import type { Translator } from '../i18n';

/** Fenêtres réductibles : celles que l'on déplace par leur en-tête. */
const WINDOW = '.floating-window, .place-lore';

/**
 * Bouton « réduire » d'une fenêtre, à côté de sa croix : la fenêtre ne garde que son en-tête
 * (attribut `data-collapsed`, voir `styles.css`). Le contenu reste monté : saisies, calques et
 * animations continuent. Pratique pour voir la carte, sur téléphone surtout.
 */
export function CollapseButton({ t }: { t: Translator }) {
  const [collapsed, setCollapsed] = useState(false);
  const ref = useRef<HTMLButtonElement>(null);
  const label = t(collapsed ? 'activity_ui__window_expand' : 'activity_ui__window_collapse');
  return (
    <button
      ref={ref}
      type="button"
      className="icon-button window-collapse"
      aria-label={label}
      aria-expanded={!collapsed}
      title={label}
      onClick={(e) => {
        e.stopPropagation();
        const win = ref.current?.closest(WINDOW);
        const next = !collapsed;
        win?.toggleAttribute('data-collapsed', next);
        setCollapsed(next);
      }}
    >
      <span aria-hidden>{collapsed ? '+' : '−'}</span>
    </button>
  );
}
