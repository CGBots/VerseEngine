/**
 * Styles de carte : « discord », l'interface de Discord avec une carte assortie (style par défaut,
 * `discordTheme.ts`), puis les styles façon Azgaar (les 15 préréglages de l'éditeur : « default » et les fichiers
 * `styles/*.json`), choisis par chaque joueur. Le style habille la carte 2D (`MapView2D`) **et**
 * l'interface : `document.documentElement.dataset.mapTheme` vaut l'identifiant, et `themes.css`
 * redéfinit les couleurs, polices et textures de l'interface pour chaque style.
 *
 * Les valeurs viennent des fichiers d'Azgaar (`themes.generated.ts`, produit par
 * `web/azgaar/themes.mjs`) : aucune n'est inventée, seules les absentes reprennent le style
 * « default ».
 */

export const MAP_THEME_IDS = [
  'discord',
  'default',
  'ancient',
  'atlas',
  'cinderwood',
  'clean',
  'cyberpunk',
  'darkSeas',
  'frostbite',
  'gloom',
  'ink',
  'light',
  'monochrome',
  'night',
  'pale',
  'watercolor',
] as const;

export type MapThemeId = (typeof MAP_THEME_IDS)[number];

/** Styles venus d'Azgaar (`themes.generated.ts`). */
export type AzgaarThemeId = Exclude<MapThemeId, 'discord'>;

/** Style de qui n'a rien choisi : l'aspect de Discord. */
export const DEFAULT_THEME_ID: MapThemeId = 'discord';

/** Couleur CSS `#rrggbb`. */
type Hex = string;

/** Jeux d'icônes de relief d'Azgaar (`public/relief/<jeu>.json`). */
export type ReliefSet = 'simple' | 'colored' | 'gray' | 'illustrated' | 'stickers';

export interface MapTheme {
  id: MapThemeId;
  /** Interface sombre (texte clair) ou claire (texte foncé). */
  dark: boolean;
  ocean: {
    /** Fond de la mer (le large). */
    base: Hex;
    /** Bandes de profondeur le long des côtes. `render: false` : mer d'une seule couleur. */
    bands: { render: boolean; count: number; color: Hex; shore: Hex; opacity: number };
  };
  /** Terres émergées (sous les biomes). */
  land: { fill: Hex };
  /** Biomes par-dessus les terres : opacité (1 = couleurs pleines) et flou (0 : net). */
  biomes: { opacity: number; blur: number };
  /** Remplissage des États en mode politique. */
  states: { opacity: number };
  coast: { stroke: Hex; width: number; opacity: number };
  lakes: { fill: Hex; stroke: Hex; opacity: number };
  rivers: { fill: Hex; opacity: number };
  borders: { stroke: Hex; width: number; dash: string; opacity: number; linecap: 'butt' | 'round' | 'square' };
  /** Relief : opacité de l'ombrage et des icônes (0 : aucun), jeu d'icônes d'Azgaar, taille
   * relative des icônes, couleur de leur trait. */
  relief: { opacity: number; set: ReliefSet; size: number; stroke: Hex };
  /** Noms des lieux : police (pile CSS), couleur, liseré. */
  labels: { font: string; fill: Hex; halo: Hex; haloOpacity: number };
  /** Icônes des bourgs. */
  burgs: { fill: Hex; stroke: Hex };
  routes: { stroke: Hex; width: number; dash: string; opacity: number };
  /** Brume du brouillard (`Fog2D`). */
  fog: { fill: Hex };
  /** Texture posée sur la carte (chemin servi par l'activité, ex. `themes/textures/plaster.jpg`). */
  texture: { href: string; opacity: number; over: 'land' | 'water' | 'all' } | null;
  /** Assombrissement des bords. */
  vignette: { fill: Hex; opacity: number } | null;
  /** Filtre de toute la carte (Azgaar « monochrome » : niveaux de gris). */
  filter: 'grayscale' | null;
  /** Couleur hors de la zone importée (absent : gris neutre). */
  outside?: Hex;
}

export function isMapThemeId(v: unknown): v is MapThemeId {
  return typeof v === 'string' && (MAP_THEME_IDS as readonly string[]).includes(v);
}
