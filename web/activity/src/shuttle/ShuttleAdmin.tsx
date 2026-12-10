import { useCallback, useEffect, useMemo, useState } from 'react';
import type { Translator } from '../i18n';
import { SearchSelect } from '../components/SearchSelect';
import { AdminWindowFrame, DeleteButton, errorKey, useServerData } from '../admin/AdminWindow';
import { explain } from '../shop/model';
import { shuttleAdminApi, type AdminLine, type AdminShuttles, type LineMode, type ShuttleKind } from './api';
import { bodyOf, emptyForm, formError, formOf, KIND_ICON, moveStop, refreshDelayMs, sequence, vehicleKey, type LineForm } from './model';
import { VehicleStatus } from './VehicleStatus';

const KINDS: ShuttleKind[] = ['land', 'sea', 'air'];
const MODES: LineMode[] = ['round_trip', 'loop'];
const KIND_LABEL: Record<ShuttleKind, string> = { land: 'activity_ui__shuttle_kind_land', sea: 'activity_ui__shuttle_kind_sea', air: 'activity_ui__shuttle_kind_air' };
const MODE_LABEL: Record<LineMode, string> = { round_trip: 'activity_ui__shuttle_mode_round_trip', loop: 'activity_ui__shuttle_mode_loop' };

function LineEditor({ t, data, line, busy, run, onBack }: {
  t: Translator;
  data: AdminShuttles;
  line: AdminLine | null;
  busy: boolean;
  run: (action: () => Promise<{ result: string }>, after?: () => void) => Promise<void>;
  onBack: () => void;
}) {
  const [form, setForm] = useState<LineForm>(() => (line ? formOf(line) : emptyForm()));
  const [pick, setPick] = useState('');
  const set = (patch: Partial<LineForm>) => setForm((f) => ({ ...f, ...patch }));
  const names = useMemo(() => new Map(data.places.map((p) => [p.id, p.name])), [data.places]);
  const options = useMemo(() => data.places.map((p) => ({ id: p.id, label: p.name })), [data.places]);
  const error = formError(form, !!data.currency);
  const course = sequence(form.stops.map((s) => names.get(s) ?? '?'), form.mode);
  return (
    <form
      className="admin-form shuttle-editor"
      onSubmit={(e) => {
        e.preventDefault();
        if (error) return;
        const body = bodyOf(form);
        void run(() => (line ? shuttleAdminApi.update(line.id, body) : shuttleAdminApi.create(body)), onBack);
      }}
    >
      <div className="row">
        <button type="button" className="secondary small" onClick={onBack}>← {t('activity_ui__back')}</button>
        <h3 className="form-title">{line ? line.name : t('activity_ui__shuttle_new')}</h3>
      </div>
      {line && line.riders > 0 && <p className="trade-note">{t('activity_ui__shuttle_riders_lock', { count: line.riders })}</p>}
      <label>
        {t('activity_ui__admin_name')}
        <input value={form.name} maxLength={50} onChange={(e) => set({ name: e.target.value })} />
      </label>
      <div className="form-grid">
        <label>
          {t('activity_ui__shuttle_kind')}
          <select value={form.kind} onChange={(e) => set({ kind: e.target.value as ShuttleKind })}>
            {KINDS.map((k) => <option key={k} value={k}>{KIND_ICON[k]} {t(KIND_LABEL[k])}</option>)}
          </select>
        </label>
        <label>
          {t('activity_ui__shuttle_mode')}
          <select value={form.mode} onChange={(e) => set({ mode: e.target.value as LineMode })}>
            {MODES.map((m) => <option key={m} value={m}>{t(MODE_LABEL[m])}</option>)}
          </select>
        </label>
      </div>
      <section className="admin-section">
        <h3>{t('activity_ui__shuttle_stops')}</h3>
        {form.stops.length === 0 && <p className="muted">{t('activity_ui__shuttle_no_stop')}</p>}
        <ol className="shuttle-stops">
          {form.stops.map((s, i) => (
            <li key={`${s}:${i}`}>
              <span className="name">{names.get(s) ?? '?'}</span>
              <span className="row">
                <button type="button" className="small secondary" disabled={i === 0} aria-label={t('activity_ui__shuttle_stop_up')} onClick={() => set({ stops: moveStop(form.stops, i, -1) })}>↑</button>
                <button type="button" className="small secondary" disabled={i === form.stops.length - 1} aria-label={t('activity_ui__shuttle_stop_down')} onClick={() => set({ stops: moveStop(form.stops, i, 1) })}>↓</button>
                <button type="button" className="small secondary" aria-label={t('activity_ui__shuttle_stop_remove')} onClick={() => set({ stops: form.stops.filter((_, j) => j !== i) })}>✕</button>
              </span>
            </li>
          ))}
        </ol>
        <SearchSelect
          options={options}
          value={pick}
          label={t('activity_ui__shuttle_add_stop')}
          placeholder={t('activity_ui__shuttle_add_stop')}
          empty={t('activity_ui__shop_place_none')}
          onChange={(id) => {
            if (!id) return setPick('');
            set({ stops: [...form.stops, id] });
            setPick('');
          }}
        />
        {course.length > 1 && <p className="muted small-text">{t('activity_ui__shuttle_course')} {course.join(' → ')}</p>}
      </section>
      <label className="checkbox">
        <input type="checkbox" checked={form.avoidSecret} onChange={(e) => set({ avoidSecret: e.target.checked })} />
        {t('activity_ui__shuttle_avoid_secret')}
      </label>
      <p className="muted small-text">{t(form.avoidSecret ? 'activity_ui__shuttle_path_public' : 'activity_ui__shuttle_path_all')}</p>
      <label>
        {t('activity_ui__shuttle_departures')}
        <input value={form.departures} placeholder="08:00, 12:30, 18:00" onChange={(e) => set({ departures: e.target.value })} />
      </label>
      <p className="muted small-text">{t('activity_ui__shuttle_departures_help')}</p>
      <div className="form-grid pairs">
        <label>
          {t('activity_ui__shuttle_speed')}
          <input type="text" inputMode="decimal" value={form.speed} onChange={(e) => set({ speed: e.target.value })} />
        </label>
        <label>
          {t('activity_ui__shuttle_dwell')}
          <input type="text" inputMode="numeric" value={form.dwell} onChange={(e) => set({ dwell: e.target.value })} />
        </label>
        <label>
          {t('activity_ui__shuttle_capacity')}
          <input type="text" inputMode="numeric" value={form.capacity} onChange={(e) => set({ capacity: e.target.value })} />
        </label>
        <label>
          {t('activity_ui__shuttle_fare')}{data.currency ? ` (${data.currency})` : ''}
          <input type="text" inputMode="numeric" value={form.fare} onChange={(e) => set({ fare: e.target.value })} />
        </label>
      </div>
      {!data.currency && <p className="muted small-text">{t('activity_ui__shuttle_free_only')}</p>}
      <label className="checkbox">
        <input type="checkbox" checked={form.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
        {t('activity_ui__shuttle_enabled')}
      </label>
      {error && <p className="muted" role="status">{explain(t, error)}</p>}
      <div className="row">
        <button type="submit" disabled={busy || !!error}>{t('activity_ui__admin_save')}</button>
        <button type="button" className="secondary" onClick={onBack}>{t('activity_ui__cancel')}</button>
        {line && <DeleteButton t={t} disabled={busy} onConfirm={() => void run(() => shuttleAdminApi.remove(line.id), onBack)} />}
      </div>
    </form>
  );
}

/**
 * Navettes (mode admin, `docs/activity/SHUTTLE_SPEC.md`) : lignes de l'univers, création et
 * modification (arrêts, horaire, vitesse, places, prix), et navettes en circulation. Un modérateur
 * consulte ; le serveur refuse toute écriture qui n'est pas d'un administrateur.
 * `refreshKey` : incrémenté à l'évènement `shuttle_updated`.
 */
export function ShuttleAdmin({ t, refreshKey, onClose }: { t: Translator; refreshKey: number; onClose: () => void }) {
  const { data, error, reload } = useServerData(shuttleAdminApi.view);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | 'new' | null>(null);
  useEffect(() => {
    void reload();
  }, [refreshKey, reload]);
  // Relue au prochain arrêt ou départ (positions des navettes).
  useEffect(() => {
    if (!data) return;
    const id = window.setTimeout(() => void reload(), refreshDelayMs(data.refresh_at, data.server_time));
    return () => window.clearTimeout(id);
  }, [data, reload]);
  const run = useCallback(
    async (action: () => Promise<{ result: string }>, after?: () => void) => {
      setBusy(true);
      setMessage(null);
      try {
        const r = await action();
        setMessage(t(r.result));
        after?.();
      } catch (e) {
        setMessage(explain(t, errorKey(e)));
      } finally {
        setBusy(false);
        void reload();
      }
    },
    [t, reload],
  );
  const line = data && editing && editing !== 'new' ? data.lines.find((l) => l.id === editing) ?? null : null;
  return (
    <AdminWindowFrame t={t} title={t('activity_ui__shuttle_admin_title')} className="editor-window shuttle-admin-window" onClose={onClose}>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {message && <p className="travel-message" role="status">{message}</p>}
      {data && !data.time_running && <p className="trade-note">{t('activity_ui__shuttle_time_stopped')}</p>}
      {data && editing && (
        <LineEditor key={editing} t={t} data={data} line={line} busy={busy} run={run} onBack={() => setEditing(null)} />
      )}
      {data && !editing && (
        <>
          <section className="admin-section">
            <div className="shop-list-header">
              <h3>{t('activity_ui__shuttle_lines')}</h3>
              <button type="button" className="small" onClick={() => setEditing('new')}>+ {t('activity_ui__shuttle_new')}</button>
            </div>
            {data.lines.length === 0 ? (
              <p className="muted">{t('activity_ui__shuttle_none')}</p>
            ) : (
              <ul className="admin-list">
                {data.lines.map((l) => (
                  <li key={l.id}>
                    <button type="button" className="admin-row" onClick={() => setEditing(l.id)}>
                      <span className="name">{KIND_ICON[l.kind]} {l.name}</span>
                      <span className="muted">{l.stops.map((s) => s.name).join(' → ')}</span>
                      <span className="muted">{l.departure_times.join(', ')}</span>
                      {l.riders > 0 && <span className="muted">{t('activity_ui__shuttle_riders', { count: l.riders })}</span>}
                      {!l.enabled && <span className="muted">{t('activity_ui__shuttle_disabled')}</span>}
                      {l.broken && <span className="shuttle-broken">⚠️ {t(l.broken)}</span>}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
          <section className="admin-section">
            <h3>{t('activity_ui__shuttle_live')}</h3>
            {data.vehicles.length === 0 ? (
              <p className="muted">{t('activity_ui__shuttle_live_none')}</p>
            ) : (
              <ul className="admin-list">
                {data.vehicles.map((v) => (
                  <li key={vehicleKey(v)} className="shuttle-vehicle">
                    <span className="name">{KIND_ICON[v.kind]} {v.line_name}</span>
                    <VehicleStatus t={t} v={v} />
                    <span className="muted">{t('activity_ui__shuttle_seats', { riders: v.riders, capacity: v.capacity })}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </>
      )}
    </AdminWindowFrame>
  );
}
