import type { MapTheme } from './mapTheme';

/**
 * Style « Discord » : l'interface sombre de Discord (jetons de `styles.css`), avec une carte
 * assortie. Mers dans les gris de Discord (#1e1f22 au large, #383a40 sur les côtes et dans les
 * lacs), terres gris ardoise teintées par les biomes, routes et rivières « blurple » #5865f2,
 * frontières rouge Discord, noms en blanc Discord dans la police de l'interface.
 */
export const DISCORD_THEME: MapTheme = {
  id: 'discord',
  dark: true,
  ocean: {
    base: '#1e1f22',
    bands: { render: true, count: 4, color: '#1e1f22', shore: '#383a40', opacity: 1 },
  },
  land: { fill: '#43454c' },
  biomes: { opacity: 0.45, blur: 0 },
  states: { opacity: 0.22 },
  coast: { stroke: '#111214', width: 0.4, opacity: 0.9 },
  lakes: { fill: '#383a40', stroke: '#1e1f22', opacity: 0.9 },
  rivers: { fill: '#5865f2', opacity: 0.75 },
  borders: { stroke: '#f23f43', width: 1, dash: '2', opacity: 0.6, linecap: 'butt' },
  relief: { opacity: 0.75, set: 'simple', size: 1, stroke: '#5c5c70' },
  labels: { font: '"gg sans", "Noto Sans", "Helvetica Neue", Helvetica, Arial, sans-serif', fill: '#f2f3f5', halo: '#111214', haloOpacity: 0.85 },
  burgs: { fill: '#f2f3f5', stroke: '#111214' },
  routes: { stroke: '#5865f2', width: 0.8, dash: '', opacity: 0.95 },
  fog: { fill: '#2b2d31' },
  texture: null,
  vignette: { fill: '#000000', opacity: 0.35 },
  filter: null,
  outside: '#1e1f22',
};
