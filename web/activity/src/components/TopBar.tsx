import { useEffect, useState, type ReactElement } from 'react';
import { clock } from '../api';
import type { Translator } from '../i18n';
import { formatClock, timeOfDay, type Phase, type UniverseClockParams } from '../universeClock';
import { universeDay, weatherAt, WEATHER_ICON, type WeatherInfo } from '../weather';
import { GearIcon, MoonIcon, ShieldIcon, SunIcon, SunriseIcon, SunsetIcon } from './icons/Icons';

const PHASE_ICON: Record<Phase, () => ReactElement> = {
  midnight: () => <MoonIcon size={18} />,
  sunrise: () => <SunriseIcon size={18} />,
  noon: () => <SunIcon size={18} />,
  sunset: () => <SunsetIcon size={18} />,
};

const PHASE_LABEL: Record<Phase, string> = {
  midnight: 'activity_ui__phase_midnight',
  sunrise: 'activity_ui__phase_sunrise',
  noon: 'activity_ui__phase_noon',
  sunset: 'activity_ui__phase_sunset',
};

/** Heure de l'univers, recalculée chaque seconde à partir de l'heure du serveur. */
function UniverseClock({ params, weather, onWeatherStale, t }: { params: UniverseClockParams | null; weather: WeatherInfo | null; onWeatherStale?: () => void; t: Translator }) {
  const [now, setNow] = useState(() => clock.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(clock.now()), 1000);
    return () => window.clearInterval(id);
  }, []);
  if (!params) return <span className="universe-clock muted" title={t('activity_ui__universe_time')}>{t('activity_ui__time_stopped')}</span>;
  const { hours, minutes, phase } = timeOfDay(now, params);
  const Icon = PHASE_ICON[phase];
  const day = universeDay(now, params);
  const { today, tomorrow } = weatherAt(weather, day);
  // Prévisions épuisées (nouveau jour) : la session est relue.
  const stale = !!weather && !today;
  useEffect(() => {
    if (stale) onWeatherStale?.();
  }, [stale, day, onWeatherStale]);
  const weatherTitle = today
    ? [
        `${t(`weather__season_${today.season}`)} · ${t('activity_ui__weather_today', { weather: t(`weather__${today.weather}`) })}`,
        tomorrow ? t('activity_ui__weather_tomorrow', { weather: t(`weather__${tomorrow.weather}`) }) : null,
      ]
        .filter(Boolean)
        .join('\n')
    : '';
  return (
    <span className="universe-clock" title={`${t('activity_ui__universe_time')} · ${t(PHASE_LABEL[phase])}${weatherTitle ? `\n${weatherTitle}` : ''}`}>
      <Icon />
      <span className="time">{formatClock(hours, minutes)}</span>
      {today && (
        <span className="weather" role="img" aria-label={t(`weather__${today.weather}`)}>
          {WEATHER_ICON[today.weather]}
        </span>
      )}
    </span>
  );
}

interface Props {
  /** Bouton (photo du personnage) qui ouvre ou ferme la fiche, sur tous les écrans. */
  characterButton?: { picture: string | null; open: boolean; onToggle: () => void };
  universeName: string;
  clockParams: UniverseClockParams | null;
  weather?: WeatherInfo | null;
  /** Météo à relire (le jour affiché n'est plus dans les prévisions). */
  onWeatherStale?: () => void;
  adminAvailable: boolean;
  adminMode: boolean;
  onToggleAdmin: () => void;
  onOpenSettings: () => void;
  t: Translator;
}

export function TopBar({ characterButton, universeName, clockParams, weather = null, onWeatherStale, adminAvailable, adminMode, onToggleAdmin, onOpenSettings, t }: Props) {
  return (
    <header className="toolbar">
      {characterButton && (
        <button
          type="button"
          className="character-button"
          aria-expanded={characterButton.open}
          aria-controls="character-panel"
          aria-label={t('activity_ui__character')}
          title={t('activity_ui__character')}
          onClick={characterButton.onToggle}
        >
          {characterButton.picture ? <img src={characterButton.picture} alt="" /> : <span aria-hidden>?</span>}
        </button>
      )}
      <span className="universe-name">{universeName}</span>
      {adminMode && <span className="admin-badge">{t('activity_ui__admin_mode')}</span>}
      <div className="toolbar-right">
        <UniverseClock params={clockParams} weather={weather} onWeatherStale={onWeatherStale} t={t} />
        {adminAvailable && (
          <button
            type="button"
            className={`icon-button${adminMode ? ' active' : ''}`}
            aria-pressed={adminMode}
            aria-label={t('activity_ui__admin_mode')}
            title={t(adminMode ? 'activity_ui__admin_mode_leave' : 'activity_ui__admin_mode_enter')}
            onClick={onToggleAdmin}
          >
            <ShieldIcon />
          </button>
        )}
        <button type="button" className="icon-button" aria-label={t('activity_ui__settings')} title={t('activity_ui__settings')} onClick={onOpenSettings}>
          <GearIcon />
        </button>
      </div>
    </header>
  );
}
