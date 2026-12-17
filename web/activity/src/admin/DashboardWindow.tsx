import { useCallback, useEffect, useState, type ReactNode } from 'react';
import type { Translator } from '../i18n';
import { AdminWindowFrame, errorKey } from './AdminWindow';
import { barWidth, dashboardApi, formatPercent, maxOf, tradedSources, type Dashboard, type DashboardPeriod } from './dashboardModel';
import './dashboard.css';

/** Périodes proposées : libellés traduits par clé écrite en entier. */
const PERIODS: [DashboardPeriod, string][] = [
  ['24h', 'activity_ui__dashboard_period_day'],
  ['7d', 'activity_ui__dashboard_period_week'],
  ['30d', 'activity_ui__dashboard_period_month'],
  ['all', 'activity_ui__dashboard_period_all'],
];

/** Tuile de chiffre clé. */
function Tile({ label, value, detail }: { label: string; value: string; detail?: string }) {
  return (
    <div className="dashboard-tile">
      <span className="dashboard-tile-label">{label}</span>
      <strong className="dashboard-tile-value">{value}</strong>
      {detail && <span className="dashboard-tile-detail">{detail}</span>}
    </div>
  );
}

interface Row {
  key: string;
  label: ReactNode;
  value: number;
  /** Texte à droite (valeur mise en forme et précisions). */
  figure: string;
  title?: string;
}

/** Liste classée : rang, nom, barre proportionnelle au premier, chiffre. */
function Ranked({ t, title, rows, max }: { t: Translator; title: string; rows: Row[]; max?: number }) {
  const top = max ?? maxOf(rows, (r) => r.value);
  return (
    <section className="dashboard-section">
      <h3>{title}</h3>
      {rows.length === 0 ? (
        <p className="muted small-text">{t('activity_ui__dashboard_empty')}</p>
      ) : (
        <ol className="dashboard-ranked">
          {rows.map((r, i) => (
            <li key={r.key} title={r.title}>
              <span className="dashboard-rank">{i + 1}</span>
              <span className="dashboard-name">{r.label}</span>
              <span className="dashboard-figure">{r.figure}</span>
              <span className="dashboard-bar" aria-hidden="true">
                <span style={{ width: `${barWidth(r.value, top)}%` }} />
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

/**
 * Tableau de bord (mode admin) : monnaie en circulation, objets les plus échangés, joueurs
 * actifs, lieux les plus visités et exploration de la carte (`docs/activity/DASHBOARD_SPEC.md`).
 * Modérateurs et administrateurs (revérifié par le serveur). Les pourcentages d'exploration ne
 * sont **jamais** montrés aux joueurs : seulement ici et dans `/dashboard`.
 */
export function DashboardWindow({ t, locale, onClose }: { t: Translator; locale: string; onClose: () => void }) {
  const [period, setPeriod] = useState<DashboardPeriod>('7d');
  const [data, setData] = useState<Dashboard | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async (p: DashboardPeriod) => {
    setBusy(true);
    try {
      setData(await dashboardApi.get(p));
      setError(null);
    } catch (e) {
      setError(errorKey(e));
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => {
    void load(period);
  }, [period, load]);

  const n = (v: number) => v.toLocaleString(locale);
  const pc = (v: number) => `${formatPercent(v, locale)} %`;

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__dashboard_title')} className="dashboard-window" onClose={onClose}>
      <div className="dashboard-toolbar">
        <div className="dashboard-periods" role="group" aria-label={t('activity_ui__dashboard_period')}>
          {PERIODS.map(([p, key]) => (
            <button key={p} type="button" className="secondary small" aria-pressed={period === p} disabled={busy && period !== p} onClick={() => setPeriod(p)}>
              {t(key)}
            </button>
          ))}
        </div>
        <button type="button" className="secondary small" disabled={busy} onClick={() => void load(period)}>
          {t('activity_ui__dashboard_refresh')}
        </button>
      </div>
      {error && <p className="travel-message" role="status">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__dashboard_loading')}</p>}
      {data && (
        <div className={`dashboard-body${busy ? ' busy' : ''}`} aria-busy={busy}>
          <p className="muted small-text">
            {data.since === null
              ? t('activity_ui__dashboard_all_log', { days: data.retention_days })
              : t('activity_ui__dashboard_since', { date: new Date(data.since * 1000).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' }) })}
          </p>

          <div className="dashboard-tiles">
            <Tile
              label={data.currency ? t('activity_ui__dashboard_currency', { name: data.currency.name }) : t('activity_ui__dashboard_currency_none')}
              value={data.currency ? n(data.currency.total) : '—'}
              detail={data.currency ? t('activity_ui__dashboard_currency_split', { characters: n(data.currency.in_characters), containers: n(data.currency.in_containers) }) : undefined}
            />
            <Tile
              label={t('activity_ui__dashboard_active')}
              value={`${n(data.activity.active)} / ${n(data.activity.characters)}`}
              detail={t('activity_ui__dashboard_active_detail', { percent: pc(data.activity.percent) })}
            />
            <Tile
              label={t('activity_ui__dashboard_explored')}
              value={pc(data.exploration.percent)}
              detail={t('activity_ui__dashboard_explored_detail', { discovered: n(data.exploration.discovered), discoverable: n(data.exploration.discoverable), places: n(data.exploration.places) })}
            />
            <Tile
              label={t('activity_ui__dashboard_secrets')}
              value={`${n(data.exploration.secret_found)} / ${n(data.exploration.secret_roads)}`}
            />
          </div>

          <div className="dashboard-columns">
            {data.currency && (
              <Ranked
                t={t}
                title={t('activity_ui__dashboard_holders')}
                rows={data.currency.holders.map((h, i) => ({ key: `${i}`, label: h.name, value: h.amount, figure: n(h.amount) }))}
              />
            )}
            <Ranked
              t={t}
              title={t('activity_ui__dashboard_traded')}
              rows={data.traded.map((it, i) => ({
                key: `${i}`,
                label: it.name,
                value: it.quantity,
                figure: t('activity_ui__dashboard_traded_figure', { quantity: n(it.quantity), operations: n(it.operations) }),
                title: tradedSources(it).map(([k, q]) => `${t(k)} : ${n(q)}`).join(' · '),
              }))}
            />
            <Ranked
              t={t}
              title={t('activity_ui__dashboard_places')}
              rows={data.places.map((p, i) => ({
                key: `${i}`,
                label: p.name,
                value: p.arrivals,
                figure: t('activity_ui__dashboard_places_figure', { arrivals: n(p.arrivals), travellers: n(p.travellers) }),
              }))}
            />
            <Ranked
              t={t}
              title={t('activity_ui__dashboard_top_players')}
              rows={data.activity.top.map((p, i) => ({
                key: `${i}`,
                label: p.name,
                value: p.operations,
                figure: t('activity_ui__dashboard_operations', { count: p.operations }),
              }))}
            />
          </div>

          <details className="dashboard-section dashboard-explorers">
            <summary>
              <h3>{t('activity_ui__dashboard_explorers', { count: data.exploration.players.length })}</h3>
            </summary>
            <p className="muted small-text">{t('activity_ui__dashboard_explorers_hint')}</p>
            <Ranked
              t={t}
              title=""
              max={100}
              rows={data.exploration.players.map((p, i) => ({
                key: `${i}`,
                label: (
                  <>
                    {p.name}
                    {p.completed && <span className="dashboard-flag" title={t('activity_ui__dashboard_completed')}> 🏁</span>}
                  </>
                ),
                value: p.percent,
                figure: pc(p.percent),
              }))}
            />
          </details>
        </div>
      )}
    </AdminWindowFrame>
  );
}
