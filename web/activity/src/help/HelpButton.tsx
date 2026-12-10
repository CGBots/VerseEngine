import { useRef, useState } from 'react';
import { CollapseButton } from '../components/WindowCollapse';
import { createPortal } from 'react-dom';
import type { Translator } from '../i18n';
import { CloseIcon } from '../components/icons/Icons';
import { movable } from '../windowMove';
import { helpPage, type HelpBlock, type HelpTopic } from './pages';

/** Bouton « ? » qui ouvre la page d'aide d'un champ à syntaxe. */
export function HelpButton({ t, topic }: { t: Translator; topic: HelpTopic }) {
  // Fenêtre où afficher l'aide : à côté des autres fenêtres, ou dans la modale qui l'ouvre.
  const [host, setHost] = useState<Element | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const open = () => {
    const b = button.current;
    const owner = b?.closest('.dialog-backdrop') ?? b?.closest('[data-movable]')?.parentElement ?? null;
    setHost(owner ?? document.body);
  };
  return (
    <>
      <button
        ref={button}
        type="button"
        className="help-button"
        aria-label={t('activity_ui__help_open')}
        title={t('activity_ui__help_open')}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          if (host) setHost(null);
          else open();
        }}
      >
        ?
      </button>
      {host && createPortal(<HelpPage t={t} topic={topic} onClose={() => setHost(null)} />, host)}
    </>
  );
}

function Block({ b }: { b: HelpBlock }) {
  if ('p' in b) return <p>{b.p}</p>;
  if ('example' in b)
    return (
      <figure className="help-example">
        <pre>{b.example}</pre>
        {b.note && <figcaption>{b.note}</figcaption>}
      </figure>
    );
  if ('list' in b)
    return (
      <ul>
        {b.list.map((l) => (
          <li key={l}>{l}</li>
        ))}
      </ul>
    );
  return (
    <table className="help-table">
      {b.head && (
        <thead>
          <tr>
            <th>{b.head[0]}</th>
            <th>{b.head[1]}</th>
          </tr>
        </thead>
      )}
      <tbody>
        {b.table.map(([a, c]) => (
          <tr key={a}>
            <td>
              <code>{a}</code>
            </td>
            <td>{c}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** Page d'aide en fenêtre déplaçable, ouverte à côté du formulaire qu'elle explique ; elle se
 *  ferme avec lui (elle vit dans son bouton). */
export function HelpPage({ t, topic, onClose }: { t: Translator; topic: HelpTopic; onClose: () => void }) {
  const page = helpPage(topic, t('activity_ui__help_lang') === 'en' ? 'en' : 'fr');
  return (
    <article
      ref={movable(`help-${topic}`)}
      className="floating-window help-window"
      role="dialog"
      aria-label={page.title}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return;
        e.stopPropagation();
        onClose();
      }}
    >
      <header className="window-header">
        <h2>📖 {page.title}</h2>
        <CollapseButton t={t} />
        <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
          <CloseIcon size={18} />
        </button>
      </header>
      <div className="help-page">
        <p className="help-intro">{page.intro}</p>
        {page.sections.map((s) => (
          <section key={s.title}>
            <h3>{s.title}</h3>
            {s.blocks.map((b, i) => (
              <Block key={i} b={b} />
            ))}
          </section>
        ))}
      </div>
    </article>
  );
}
