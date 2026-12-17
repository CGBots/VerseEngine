import { DEFAULT_PALETTE, OCEAN_BANDS, hexRgb, mix, type Palette, type Rgb } from './azgaarStyle';
import type { MapTheme } from './mapTheme';

const rgb = (hex: string, fallback: Rgb): Rgb => hexRgb(hex) ?? fallback;

/**
 * Couleurs du rendu d'après un style d'Azgaar. Le style « default » garde les couleurs
 * historiques du rendu (identiques à celles d'Azgaar par défaut, au ton près).
 *
 * Mer : Azgaar pose des bandes de profondeur le long des côtes (`ocean.bands`) : la plus proche a
 * la couleur `shore`, les suivantes tendent vers le large, au plus 4 bandes (seuils 2, 5, 10, 18
 * cases de la côte). Terres : les biomes sont posés sur la couleur des terres du style avec
 * l'opacité des biomes du style.
 */
export function paletteOf(theme: MapTheme | null | undefined): Palette {
  if (!theme || theme.id === 'default') return DEFAULT_PALETTE;
  const base = rgb(theme.ocean.base, DEFAULT_PALETTE.ocean(Infinity));
  const { render, count, shore, opacity } = theme.ocean.bands;
  const limits = OCEAN_BANDS.map(([max]) => max).filter(Number.isFinite).slice(0, render ? Math.max(0, Math.min(4, Math.round(count))) : 0);
  const shoreRgb = rgb(shore, base);
  const bandColors = limits.map((_, i) => mix(base, mix(shoreRgb, base, i / Math.max(1, limits.length)), Math.min(1, Math.max(0, opacity))));
  const land = rgb(theme.land.fill, [200, 214, 143]);
  const biomeOpacity = Math.min(1, Math.max(0, theme.biomes.opacity));
  return {
    ocean: (d) => {
      const i = limits.findIndex((max) => d <= max);
      return i < 0 ? base : bandColors[i];
    },
    lake: rgb(theme.lakes.fill, DEFAULT_PALETTE.lake),
    coast: rgb(theme.coast.stroke, DEFAULT_PALETTE.coast),
    land: (c) => mix(land, c, biomeOpacity),
    ...(theme.outside ? { hidden: rgb(theme.outside, [143, 152, 164]) } : {}),
  };
}

/** Luminance relative (WCAG) d'une couleur `#rrggbb`. */
function luminance(hex: string): number {
  const c = hexRgb(hex) ?? [0, 0, 0];
  const lin = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
}

/** Rapport de contraste WCAG entre deux couleurs. */
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

/**
 * Noms des lieux toujours lisibles : texte et liseré bien contrastés, liseré bien visible. Certains
 * styles d'Azgaar comptent sur des ombres portées (texte blanc à liseré blanc en « cyberpunk »,
 * texte clair sur liseré clair en « frostbite ») ou n'ont pas de liseré (« monochrome » : noir sur
 * la mer noire) : le liseré prend alors la teinte opposée au texte.
 */
export function readableLabel(labels: MapTheme['labels']): { fill: string; halo: string; haloOpacity: number } {
  const light = luminance(labels.fill) > 0.4;
  const halo = contrast(labels.fill, labels.halo) >= 4.5 ? labels.halo : light ? '#14141c' : '#ffffff';
  return { fill: labels.fill, halo, haloOpacity: Math.max(0.85, labels.haloOpacity) };
}
