import type { Translator } from '../i18n';
import { MAP_THEME_IDS, type MapThemeId } from '../map/mapTheme';
import { setMapTheme, useMapThemeId } from '../map/themeStore';

/** Noms des styles (clés écrites en entier : le test des traductions les retrouve). */
const LABELS: Record<MapThemeId, string> = {
  discord: 'activity_ui__map_theme_discord',
  default: 'activity_ui__map_theme_default',
  ancient: 'activity_ui__map_theme_ancient',
  atlas: 'activity_ui__map_theme_atlas',
  cinderwood: 'activity_ui__map_theme_cinderwood',
  clean: 'activity_ui__map_theme_clean',
  cyberpunk: 'activity_ui__map_theme_cyberpunk',
  darkSeas: 'activity_ui__map_theme_dark_seas',
  frostbite: 'activity_ui__map_theme_frostbite',
  gloom: 'activity_ui__map_theme_gloom',
  ink: 'activity_ui__map_theme_ink',
  light: 'activity_ui__map_theme_light',
  monochrome: 'activity_ui__map_theme_monochrome',
  night: 'activity_ui__map_theme_night',
  pale: 'activity_ui__map_theme_pale',
  watercolor: 'activity_ui__map_theme_watercolor',
};

/** Choix du style de carte (et de l'interface) : Discord ou un style d'Azgaar. */
export function MapThemePicker({ t, compact = false }: { t: Translator; compact?: boolean }) {
  const current = useMapThemeId();
  return (
    <label className={`map-theme-picker${compact ? ' compact' : ''}`}>
      {!compact && <span>{t('activity_ui__map_theme')}</span>}
      <select value={current} aria-label={t('activity_ui__map_theme')} onChange={(e) => setMapTheme(e.target.value as MapThemeId)}>
        {MAP_THEME_IDS.map((id) => (
          <option key={id} value={id}>{t(LABELS[id])}</option>
        ))}
      </select>
    </label>
  );
}
