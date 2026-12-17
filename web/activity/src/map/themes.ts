import type { MapTheme, MapThemeId } from './mapTheme';
import { MAP_THEMES } from './themes.generated';
import { DISCORD_THEME } from './discordTheme';

/** Tous les styles : Discord, puis ceux d'Azgaar. */
export const THEMES: Record<MapThemeId, MapTheme> = { discord: DISCORD_THEME, ...MAP_THEMES };
