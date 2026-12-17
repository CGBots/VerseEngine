import { useEffect, useMemo, useState } from 'react';
import { universeApi, type UniverseSettings } from '../api';
import type { Translator } from '../i18n';
import { formatClock, timeOfDay, type UniverseClockParams } from '../universeClock';
import { formatDuration } from '../time';
import { universeTheftApi } from '../theft/api';
import { joinDelay, splitDelay } from '../theft/model';
import { AdminWindowFrame, errorKey, useServerData } from './AdminWindow';
import { CurrencySettings } from './ShopAdmin';
import { UniverseExportBox } from './UniverseExportBox';
import { UniverseRemoval } from './UniverseRemoval';
import type { WeatherInfo } from '../weather';
import { clockFor, fromDateTimeInputs, parseSpeed, realDaySecs, toDateTimeInputs } from './universeSettingsModel';

/** Noms des climats (`weather/mod.rs`). */
const CLIMATE_LABEL: Record<string, string> = {
  tempere: 'activity_ui__weather_climate_tempere',
  aride: 'activity_ui__weather_climate_aride',
  tropical: 'activity_ui__weather_climate_tropical',
  froid: 'activity_ui__weather_climate_froid',
};

/**
 * Réglages de l'univers (mode admin) : vitesse du temps (en %), point zéro du temps (date et
 * heure : minuit du premier jour ; les jours se comptent ensuite à partir de lui), et brouillard
 * (créateur seulement). L'aperçu montre l'heure qu'aurait l'univers avec la saisie.
 */
export function UniverseSettingsWindow({ t, onClose, onClock, onFog, onWeather }: {
  t: Translator;
  onClose: () => void;
  /** Horloge enregistrée : la barre du haut se met à jour sans attendre. */
  onClock: (clock: UniverseClockParams | null) => void;
  onFog: (enabled: boolean) => void;
  /** Climat enregistré : la météo de la barre du haut se met à jour. */
  onWeather?: (weather: WeatherInfo | null) => void;
}) {
  const { data, error, reload } = useServerData(universeTheftApi.settings<UniverseSettings>);
  const [speed, setSpeed] = useState('');
  const [zeroDate, setZeroDate] = useState('');
  const [zeroTime, setZeroTime] = useState('');
  // Vol : délai d'opposition (s) ; absent si le serveur ne l'envoie pas.
  // Le délai se saisit en jours, heures et minutes (24 h par défaut) ; le serveur reçoit des secondes.
  const [delayD, setDelayD] = useState('');
  const [delayH, setDelayH] = useState('');
  const [delayM, setDelayM] = useState('');
  const [pingVictim, setPingVictim] = useState(false);
  // Voyage : délai après une tentative sans chemin (jours, heures, minutes).
  const [attemptD, setAttemptD] = useState('');
  const [attemptH, setAttemptH] = useState('');
  const [attemptM, setAttemptM] = useState('');
  const [climate, setClimate] = useState('');
  const [yearDays, setYearDays] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now() / 1000), 1000);
    return () => window.clearInterval(id);
  }, []);
  useEffect(() => {
    if (!data) return;
    setSpeed(String(data.time_modifier));
    const zero = toDateTimeInputs(data.time_origin_secs);
    setZeroDate(zero.date);
    setZeroTime(zero.time);
    const dl = splitDelay(data.theft_delay_secs ?? 0);
    setDelayD(dl.d);
    setDelayH(dl.h);
    setDelayM(dl.m);
    setPingVictim(!!data.theft_ping_victim);
    const at = splitDelay(data.travel_attempt_cooldown_secs ?? 0);
    setAttemptD(at.d);
    setAttemptH(at.h);
    setAttemptM(at.m);
    setClimate(data.weather_climate ?? '');
    setYearDays(data.year_days !== undefined ? String(data.year_days) : '');
  }, [data]);

  const modifier = data ? parseSpeed(speed, data.speed_range) : null;
  const originSecs = fromDateTimeInputs(zeroDate, zeroTime);
  const preview = useMemo(() => (modifier === null || originSecs === null ? null : clockFor(modifier, originSecs)), [modifier, originSecs]);
  // Le champ n'a qu'une précision à la minute : une origine enregistrée à la seconde près ne
  // compte pas comme modifiée.
  const timeChanged = !!data && modifier !== null && originSecs !== null && (modifier !== data.time_modifier || Math.floor(originSecs / 60) !== Math.floor(data.time_origin_secs / 60));
  const hasTheft = data?.theft_delay_secs !== undefined;
  const delaySecs = joinDelay(delayD, delayH, delayM);
  const theftValid = !hasTheft || delaySecs !== null;
  const theftChanged = hasTheft && theftValid && (delaySecs !== data.theft_delay_secs || pingVictim !== !!data.theft_ping_victim);
  const hasAttempt = data?.travel_attempt_cooldown_secs !== undefined;
  const attemptSecs = joinDelay(attemptD, attemptH, attemptM);
  const attemptChanged = hasAttempt && attemptSecs !== null && attemptSecs !== data.travel_attempt_cooldown_secs;
  const hasWeather = data?.weather_climate !== undefined;
  const hasYear = data?.year_days !== undefined;
  const yearRange = data?.year_days_range ?? [4, 10000];
  const year = /^\d+$/.test(yearDays.trim()) ? Number(yearDays.trim()) : null;
  const yearValid = !hasYear || (year !== null && year >= yearRange[0] && year <= yearRange[1]);
  const weatherChanged = (hasWeather && climate !== data.weather_climate) || (hasYear && yearValid && year !== data.year_days);
  // Une saisie invalide empêche d'enregistrer le reste : le serveur refuserait tout.
  const changed = (timeChanged || theftChanged || attemptChanged || weatherChanged) && theftValid && yearValid && (!hasAttempt || attemptSecs !== null);

  const save = async () => {
    if (modifier === null) return;
    setBusy(true);
    setMessage(null);
    try {
      if (originSecs === null) return;
      const r = await universeTheftApi.save<UniverseSettings>({
        time_modifier: modifier,
        time_origin_secs: originSecs,
        ...(hasTheft && delaySecs !== null ? { theft_delay_secs: delaySecs, theft_ping_victim: pingVictim } : {}),
        ...(hasAttempt && attemptSecs !== null ? { travel_attempt_cooldown_secs: attemptSecs } : {}),
        ...(hasWeather ? { weather_climate: climate } : {}),
        ...(hasYear && year !== null ? { year_days: year } : {}),
      });
      onClock(r.universe_clock);
      if (r.weather !== undefined) onWeather?.(r.weather);
      setMessage(t('activity_ui__universe_settings_saved'));
      void reload();
    } catch (e) {
      setMessage(t(errorKey(e)));
    } finally {
      setBusy(false);
    }
  };

  const toggleFog = async (enabled: boolean) => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await universeApi.setFog(enabled);
      onFog(r.fog_enabled);
      void reload();
    } catch (e) {
      setMessage(t(errorKey(e)));
    } finally {
      setBusy(false);
    }
  };

  const clock = (c: UniverseClockParams | null) => {
    if (!c) return '—';
    const { hours, minutes } = timeOfDay(now, c);
    return formatClock(hours, minutes);
  };

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__universe_settings')} className="universe-settings-window" onClose={onClose}>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {data && (
        <>
          <section className="admin-section">
            <h3>{t('activity_ui__universe_time_section')}</h3>
            <p className="muted">{t('activity_ui__universe_time_now', { time: clock(data.universe_clock) })}</p>
            <label className="field">
              <span>{t('activity_ui__universe_speed')}</span>
              <span className="speed-input">
                <input type="text" inputMode="numeric" value={speed} onChange={(e) => setSpeed(e.target.value)} aria-invalid={modifier === null} />
                <span aria-hidden="true">%</span>
              </span>
            </label>
            <p className="muted">
              {modifier === null
                ? t('activity_ui__universe_speed_range', { min: data.speed_range[0], max: data.speed_range[1] })
                : t('activity_ui__universe_day_length', { duration: formatDuration(realDaySecs(modifier)) })}
            </p>
            <fieldset className="field">
              <legend>{t('activity_ui__universe_origin')}</legend>
              <span className="zero-inputs">
                <input type="date" aria-label={t('activity_ui__universe_origin_date')} value={zeroDate} onChange={(e) => setZeroDate(e.target.value)} aria-invalid={originSecs === null} />
                <input type="time" aria-label={t('activity_ui__universe_origin_time')} value={zeroTime} onChange={(e) => setZeroTime(e.target.value)} aria-invalid={originSecs === null} />
              </span>
            </fieldset>
            <p className="muted">{t('activity_ui__universe_origin_help')}</p>
            {timeChanged && <p>{t('activity_ui__universe_time_preview', { time: clock(preview) })}</p>}
            {hasTheft && (
              <>
                <h3>{t('activity_ui__theft_section')}</h3>
                <fieldset className="field">
                  <legend>{t('activity_ui__theft_delay_setting')}</legend>
                  <span className="zero-inputs delay-inputs">
                    {([[delayD, setDelayD, 'activity_ui__theft_delay_days'], [delayH, setDelayH, 'activity_ui__theft_delay_hours'], [delayM, setDelayM, 'activity_ui__theft_delay_minutes']] as const).map(([v, set, key]) => (
                      <label key={key}>
                        <input type="text" inputMode="numeric" value={v} onChange={(e) => set(e.target.value)} aria-invalid={delaySecs === null} />
                        <span>{t(key)}</span>
                      </label>
                    ))}
                  </span>
                </fieldset>
                <p className="muted">{t('activity_ui__theft_delay_help')}</p>
                <label className="check">
                  <input type="checkbox" checked={pingVictim} onChange={(e) => setPingVictim(e.target.checked)} />
                  {t('activity_ui__theft_ping_setting')}
                </label>
                <p className="muted">{t('activity_ui__theft_ping_help')}</p>
              </>
            )}
            {hasAttempt && (
              <>
                <h3>{t('activity_ui__travel_attempt_section')}</h3>
                <fieldset className="field">
                  <legend>{t('activity_ui__travel_attempt_cooldown_setting')}</legend>
                  <span className="zero-inputs delay-inputs">
                    {([[attemptD, setAttemptD, 'activity_ui__theft_delay_days'], [attemptH, setAttemptH, 'activity_ui__theft_delay_hours'], [attemptM, setAttemptM, 'activity_ui__theft_delay_minutes']] as const).map(([v, set, key]) => (
                      <label key={key}>
                        <input type="text" inputMode="numeric" value={v} onChange={(e) => set(e.target.value)} aria-invalid={attemptSecs === null} />
                        <span>{t(key)}</span>
                      </label>
                    ))}
                  </span>
                </fieldset>
                <p className="muted">{t('activity_ui__travel_attempt_cooldown_help')}</p>
              </>
            )}
            {hasWeather && (
              <>
                <h3>{t('activity_ui__weather_section')}</h3>
                <label className="field">
                  <span>{t('activity_ui__weather_climate')}</span>
                  <select value={climate} onChange={(e) => setClimate(e.target.value)}>
                    <option value="">{t('activity_ui__weather_none')}</option>
                    {(data.climates ?? []).map((c) => (
                      <option key={c} value={c}>
                        {CLIMATE_LABEL[c] ? t(CLIMATE_LABEL[c]) : c}
                      </option>
                    ))}
                  </select>
                </label>
                {hasYear && (
                  <label className="field">
                    <span>{t('activity_ui__year_days')}</span>
                    <input type="number" inputMode="numeric" min={yearRange[0]} max={yearRange[1]} value={yearDays} aria-invalid={!yearValid} onChange={(e) => setYearDays(e.target.value)} />
                    <span className="muted small-text">
                      {yearValid && year !== null
                        ? t('activity_ui__year_days_help', { season: Math.floor(year / 4) })
                        : t('activity_ui__year_days_bad', { min: yearRange[0], max: yearRange[1] })}
                    </span>
                  </label>
                )}
                <p className="muted">{t('activity_ui__weather_help')}</p>
              </>
            )}
            <div className="admin-toolbar">
              <button type="button" disabled={busy || !changed || preview === null} onClick={() => void save()}>
                {t('activity_ui__universe_settings_save')}
              </button>
            </div>
          </section>
          <section className="admin-section">
            <h3>{t('activity_ui__fog_section')}</h3>
            <label className="check">
              <input type="checkbox" checked={data.fog_enabled} disabled={busy || !data.can_set_fog} onChange={(e) => void toggleFog(e.target.checked)} />
              {t('activity_ui__fog_toggle')}
            </label>
            <p className="muted">{t(data.can_set_fog ? 'activity_ui__fog_help' : 'activity__fog_creator_only')}</p>
          </section>
          {message && <p className="travel-message" role="status">{message}</p>}
          <CurrencySettings t={t} />
          <UniverseExportBox t={t} />
          {data.can_set_fog && <UniverseRemoval t={t} universeName={data.name} />}
        </>
      )}
    </AdminWindowFrame>
  );
}
