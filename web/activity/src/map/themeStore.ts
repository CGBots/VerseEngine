import { useSyncExternalStore } from 'react';
import { DEFAULT_THEME_ID, isMapThemeId, type MapTheme, type MapThemeId } from './mapTheme';
import { THEMES } from './themes';

/**
 * Style de carte choisi par le joueur, gardé sur son appareil (`localStorage`) et appliqué à toute
 * l'interface : `<html data-map-theme="…">` (voir `themes.css`). L'ancien réglage « Parchemin »
 * devient le style « ancient » d'Azgaar.
 */
const KEY = 've.map.theme';
const LEGACY_PARCHMENT = 've.map.parchment';

export function readStoredTheme(storage: Pick<Storage, 'getItem'> | null): MapThemeId {
  try {
    const v = storage?.getItem(KEY);
    if (isMapThemeId(v)) return v;
    if (storage?.getItem(LEGACY_PARCHMENT) === '1') return 'ancient';
  } catch {
    // Stockage bloqué (navigation privée, iframe) : style par défaut.
  }
  return DEFAULT_THEME_ID;
}

const storage = (): Storage | null => {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
};

let current: MapThemeId = readStoredTheme(storage());
const listeners = new Set<() => void>();

function apply() {
  if (typeof document !== 'undefined') document.documentElement.dataset.mapTheme = current;
}
apply();

export function setMapTheme(id: MapThemeId): void {
  if (!isMapThemeId(id) || id === current) return;
  current = id;
  try {
    storage()?.setItem(KEY, id);
  } catch {
    // Pas de stockage : le choix vaut pour cette session.
  }
  apply();
  listeners.forEach((l) => l());
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

export function useMapThemeId(): MapThemeId {
  return useSyncExternalStore(subscribe, () => current, () => current);
}

export function useMapTheme(): MapTheme {
  return THEMES[useMapThemeId()];
}
