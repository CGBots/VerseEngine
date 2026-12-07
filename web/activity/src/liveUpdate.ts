/**
 * Mise à jour de l'activité sans recharger la page.
 *
 * Dans Discord, la poignée de main de l'Embedded App SDK ne se fait qu'une fois par page : un
 * rechargement reste bloqué sur « Réveil du sceau ». Pour passer à une nouvelle version du front
 * (fichiers hachés de l'ancienne supprimés par le build), on démonte l'application, on charge le
 * nouveau script d'entrée lu dans `index.html`, et la nouvelle version reprend le SDK déjà prêt
 * (gardé sur `window`, voir `discord.ts`).
 */
import type { Root } from 'react-dom/client';

export interface LiveState {
  /** Application montée par la version en cours. */
  root?: Root;
  /** Remonte l'application de la version en cours (même code, état neuf). */
  remount?: () => void;
  /** Script d'entrée de la version en cours (`/assets/index-….js`). */
  entry?: string;
  /** Écran de démarrage d'`index.html`, remis le temps du changement. */
  bootHtml?: string;
  /** Poignée de main du SDK, partagée entre les versions (une seule par page). */
  sdk?: Promise<unknown>;
  activeSdk?: unknown;
  authenticated?: boolean;
  /** Connexion à Discord en cours, partagée : une seule autorisation à la fois. */
  connecting?: Promise<unknown>;
  errorsHooked?: boolean;
  /** [`liveReload`] de la version en cours (aussi pratique depuis la console). */
  reload?: () => Promise<void>;
}

declare global {
  interface Window {
    __verse?: LiveState;
  }
}

export function live(): LiveState {
  window.__verse ??= {};
  return window.__verse;
}

export interface Release {
  script: string;
  styles: string[];
}

/** Lit `index.html` lui-même : `null` hors build (développement, script `/src/main.tsx`). */
export function parseRelease(html: string): Release | null {
  const tags = html.match(/<(script|link)\b[^>]*>/gi) ?? [];
  const attr = (tag: string, name: string) => tag.match(new RegExp(`\\b${name}\\s*=\\s*["']([^"']+)["']`, 'i'))?.[1];
  const script = tags.filter((t) => /^<script/i.test(t) && attr(t, 'type') === 'module').map((t) => attr(t, 'src')).find((src) => src?.includes('/assets/'));
  if (!script) return null;
  const styles = tags
    .filter((t) => /^<link/i.test(t) && attr(t, 'rel') === 'stylesheet')
    .map((t) => attr(t, 'href'))
    .filter((h): h is string => !!h && h.includes('/assets/'));
  return { script, styles };
}

export async function latestRelease(): Promise<Release | null> {
  try {
    const res = await fetch(window.location.pathname, { cache: 'no-store', headers: { Accept: 'text/html' } });
    if (!res.ok) return null;
    return parseRelease(await res.text());
  } catch {
    return null;
  }
}

function samePath(a: string, b: string): boolean {
  return new URL(a, window.location.href).pathname === new URL(b, window.location.href).pathname;
}

/** Une version plus récente du front est-elle en ligne ? */
export async function isOutdated(): Promise<boolean> {
  const current = live().entry;
  const latest = await latestRelease();
  return !!current && !!latest && !samePath(latest.script, current);
}

function loadStyle(href: string): Promise<HTMLLinkElement> {
  return new Promise((resolve) => {
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = href;
    link.onload = link.onerror = () => resolve(link);
    document.head.appendChild(link);
  });
}

let running: Promise<void> | null = null;

/**
 * Redémarre l'activité dans la page : nouvelle version si elle existe, sinon la même avec un état
 * neuf. En dernier recours (rien de chargeable), recharge la page.
 */
export function liveReload(): Promise<void> {
  running ??= (async () => {
    const state = live();
    const latest = await latestRelease();
    const container = document.getElementById('root');
    if (!latest || !state.entry || samePath(latest.script, state.entry)) {
      if (state.remount) return state.remount();
      window.location.reload();
      return;
    }
    // Nouveaux styles chargés avant de retirer les anciens : pas d'écran sans style.
    const fresh = await Promise.all(latest.styles.map(loadStyle));
    state.root?.unmount();
    state.root = undefined;
    if (container && state.bootHtml) container.innerHTML = state.bootHtml;
    for (const link of document.querySelectorAll<HTMLLinkElement>('link[rel="stylesheet"][href*="/assets/"]')) {
      if (!fresh.includes(link)) link.remove();
    }
    try {
      await import(/* @vite-ignore */ latest.script);
    } catch {
      window.location.reload();
    }
  })().finally(() => {
    running = null;
  });
  return running;
}

/** Fichier d'une fenêtre introuvable : le front a été reconstruit depuis l'ouverture. */
export function isStaleChunk(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /dynamically imported module|Importing a module script failed|error loading dynamically imported/i.test(message);
}

if (typeof window !== 'undefined') live().reload = liveReload;
