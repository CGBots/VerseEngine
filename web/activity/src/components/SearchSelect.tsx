import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { fold } from '../admin/adminModel';

export interface SearchOption {
  id: string;
  label: string;
  /** Texte secondaire (affiché en gris, cherché aussi). */
  hint?: string;
}

/** Options dont le libellé ou l'indication contient la recherche (sans casse ni accents). */
export function filterOptions(options: SearchOption[], query: string, limit = 50): SearchOption[] {
  const q = fold(query);
  const found = q ? options.filter((o) => fold(o.label).includes(q) || (o.hint ? fold(o.hint).includes(q) : false)) : options;
  return found.slice(0, limit);
}

/**
 * Liste déroulante avec recherche (combobox ARIA) : on tape pour filtrer, flèches et Entrée pour
 * choisir, Échap pour fermer. Pour les longues listes (lieux d'une carte importée).
 */
export function SearchSelect({ options, value, placeholder, label, empty, onChange }: {
  options: SearchOption[];
  /** Identifiant choisi, `''` : aucun. */
  value: string;
  placeholder: string;
  label: string;
  /** Texte quand rien ne correspond. */
  empty: string;
  onChange: (id: string) => void;
}) {
  const selected = options.find((o) => o.id === value) ?? null;
  const [query, setQuery] = useState(selected?.label ?? '');
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const listId = useId();
  const root = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLUListElement>(null);
  // Tant qu'on n'a pas retapé, la liste montre tout (le texte est celui du choix courant).
  const [typed, setTyped] = useState(false);
  const shown = useMemo(() => filterOptions(options, typed ? query : ''), [options, query, typed]);

  useEffect(() => {
    if (!open) setQuery(selected?.label ?? '');
  }, [selected, open]);
  useEffect(() => {
    if (!open) return;
    // En bas d'une fenêtre, la liste dépasserait : on fait défiler jusqu'à elle.
    list.current?.scrollIntoView({ block: 'nearest' });
    const onDown = (e: PointerEvent) => {
      if (root.current && !root.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener('pointerdown', onDown);
    return () => document.removeEventListener('pointerdown', onDown);
  }, [open]);

  const choose = (o: SearchOption) => {
    onChange(o.id);
    setQuery(o.label);
    setTyped(false);
    setOpen(false);
  };

  return (
    <div className="search-select" ref={root}>
      <input
        type="text"
        role="combobox"
        aria-label={label}
        aria-expanded={open}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={open && shown[active] ? `${listId}-${active}` : undefined}
        placeholder={placeholder}
        value={query}
        onFocus={() => {
          setOpen(true);
          setActive(0);
        }}
        onChange={(e) => {
          setQuery(e.target.value);
          setTyped(true);
          setOpen(true);
          setActive(0);
          if (value) onChange('');
        }}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            setOpen(true);
            setActive((a) => Math.min(a + 1, shown.length - 1));
          } else if (e.key === 'ArrowUp') {
            e.preventDefault();
            setActive((a) => Math.max(a - 1, 0));
          } else if (e.key === 'Enter' && open && shown[active]) {
            e.preventDefault();
            choose(shown[active]);
          } else if (e.key === 'Escape' || e.key === 'Tab') {
            setOpen(false);
          }
        }}
      />
      {open && (
        <ul className="search-select-list" ref={list} id={listId} role="listbox" aria-label={label}>
          {shown.length === 0 && <li className="muted search-select-empty">{empty}</li>}
          {shown.map((o, i) => (
            <li
              key={o.id}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={o.id === value}
              className={i === active ? 'active' : undefined}
              onPointerDown={(e) => e.preventDefault()}
              onPointerEnter={() => setActive(i)}
              onClick={() => choose(o)}
            >
              <span>{o.label}</span>
              {o.hint && <span className="muted">{o.hint}</span>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
