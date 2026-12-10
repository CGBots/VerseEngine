import type { MapStyleView } from '../api';
import { COAST, DEFAULT_PALETTE, LAKE, WHITE, hexRgb, mix, type Rgb } from './azgaarStyle';
import type { MapTheme } from './mapTheme';
import { paletteOf } from './themePalette';

/** Ce que le composant dessine par-dessus le raster, d'après les contours vectoriels du serveur. */
export interface VectorLayers {
  /** Couleur sous les biomes (cache les interstices entre la côte lissée et les polygones bruts). */
  landFill: string;
  biomes: { d: string; fill: string }[];
  /** Flou des biomes (unités de carte, 0 : net), d'après le style. */
  biomeBlur: number;
  states: { d: string; fill: string; opacity: number }[];
  lakes: { d: string; fill: string; stroke: string; opacity: number } | null;
  /** Trait de côte ; `width` en pixels d'écran. */
  coast: { d: string; stroke: string; width: number; opacity: number } | null;
  /** Frontières ; `width` en pixels d'écran, `dash` en unités de trait (`''` : continu). */
  borders: { d: string; stroke: string; width: number; dash: string; opacity: number; linecap: 'butt' | 'round' | 'square' } | null;
  /** Chemin de la terre (sert de découpe). */
  land: string;
}

const DEFAULT_BIOME: Rgb = [200, 214, 143];
const BORDER: Rgb = [70, 70, 80];
const STATE_OPACITY = 0.55;

const css = (c: Rgb) => `rgb(${c.map((v) => Math.round(v)).join(',')})`;

/**
 * Couches vectorielles aux couleurs du style de carte (`theme`, défaut : style « default », aux
 * couleurs historiques du rendu).
 */
export function vectorLayers(style: MapStyleView, opts: { states: boolean; theme?: MapTheme | null }): VectorLayers | null {
  const v = style.vector;
  if (!v) return null;
  const theme = opts.theme && opts.theme.id !== 'default' ? opts.theme : null;
  const pal = paletteOf(theme);
  const tone = (c: Rgb) => css(pal.land(c));
  // Mode politique : biomes pâlis, États par-dessus.
  const biome = (id: number): Rgb => {
    const c = hexRgb(style.biome_colors[id]) ?? DEFAULT_BIOME;
    return opts.states ? mix(c, WHITE, 0.35) : c;
  };
  const biomes = v.biomes.filter(([, d]) => !!d).map(([id, d]) => ({ d, fill: tone(biome(id)) }));
  // Opacité des États : celle du style si elle les laisse voir les biomes, sinon la nôtre.
  const stateOpacity = theme && theme.states.opacity > 0 && theme.states.opacity < 1 ? theme.states.opacity : STATE_OPACITY;
  const states = opts.states
    ? v.states.flatMap(([id, d]) => {
        const c = hexRgb(style.state_colors?.[id]);
        return d && c ? [{ d, fill: css(c), opacity: stateOpacity }] : [];
      })
    : [];
  const borderRgb = theme ? hexRgb(theme.borders.stroke) ?? BORDER : opts.states ? BORDER : mix(BORDER, WHITE, 0.5);
  return {
    land: v.land,
    landFill: theme ? css(hexRgb(theme.land.fill) ?? DEFAULT_BIOME) : tone(v.biomes.length ? biome(v.biomes[0][0]) : DEFAULT_BIOME),
    biomes,
    biomeBlur: theme ? Math.max(0, theme.biomes.blur) : 0,
    states,
    lakes: v.lakes
      ? theme
        ? { d: v.lakes, fill: css(pal.lake), stroke: theme.lakes.stroke, opacity: theme.lakes.opacity }
        : { d: v.lakes, fill: css(LAKE), stroke: css(mix(LAKE, COAST, 0.4)), opacity: 1 }
      : null,
    coast: v.land
      ? theme
        ? { d: v.land, stroke: css(pal.coast), width: Math.max(0.4, theme.coast.width), opacity: theme.coast.opacity }
        : { d: v.land, stroke: css(mix(DEFAULT_PALETTE.coast, WHITE, 0.15)), width: 1.2, opacity: 1 }
      : null,
    borders: v.borders
      ? {
          d: v.borders,
          stroke: css(borderRgb),
          width: theme ? Math.max(0.4, theme.borders.width) : 1,
          dash: theme ? theme.borders.dash : '4 2',
          // Hors mode politique, frontières plus discrètes.
          opacity: theme ? theme.borders.opacity * (opts.states ? 1 : 0.6) : 1,
          linecap: theme ? theme.borders.linecap : 'round',
        }
      : null,
  };
}
