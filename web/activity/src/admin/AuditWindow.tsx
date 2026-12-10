import { useCallback, useEffect, useMemo, useState } from 'react';
import { adminApi } from '../api';
import type { Translator } from '../i18n';
import { auditApi, type AuditFilters, type AuditPage } from '../audit/api';
import { SearchSelect } from '../components/SearchSelect';
import { AdminWindowFrame, errorKey, useServerData } from './AdminWindow';
import { DETAIL_KEYS, KIND_KEYS } from '../audit/labels';
import { DOMAIN_ICONS, dayLabel, domainOf, groupByDay, valueText } from '../audit/model';
import type { AuditEntryView } from '../audit/api';
import { createPortal } from 'react-dom';
import { AuditRawDialog } from './AuditRawDialog';

/** Périodes proposées (même syntaxe que `/journal depuis:`). */
const PERIODS: [string, string][] = [
  ['1h', 'activity_ui__audit_period_hour'],
  ['24h', 'activity_ui__audit_period_day'],
  ['7j', 'activity_ui__audit_period_week'],
  ['30j', 'activity_ui__audit_period_month'],
  ['90j', 'activity_ui__audit_period_quarter'],
];
/** Domaines du journal (`audit::format::DOMAINS`) : libellés traduits par clé écrite en entier. */
const DOMAIN_LABELS: Record<string, string> = {
  travel: 'activity_ui__audit_domain_travel',
  teleport: 'activity_ui__audit_domain_teleport',
  trade: 'activity_ui__audit_domain_trade',
  theft: 'activity_ui__audit_domain_theft',
  craft: 'activity_ui__audit_domain_craft',
  farm: 'activity_ui__audit_domain_farm',
  item: 'activity_ui__audit_domain_item',
  character: 'activity_ui__audit_domain_character',
  settings: 'activity_ui__audit_domain_settings',
  music: 'activity_ui__audit_domain_music',
  map: 'activity_ui__audit_domain_map',
  shop: 'activity_ui__audit_domain_shop',
  shuttle: 'activity_ui__audit_domain_shuttle',
  property: 'activity_ui__audit_domain_property',
};

/**
 * Journaux (mode admin) : les opérations de jeu enregistrées (`docs/activity/AUDIT_SPEC.md`),
 * avec les mêmes filtres que `/journal` (joueur, type, période, lieu). 15 lignes par page, la plus
 * récente d'abord ; la période est figée pendant qu'on feuillette. « Exporter » envoie le CSV en
 * message privé. Administrateurs seulement (revérifié par le serveur).
 */
export function AuditWindow({ t, locale, onClose }: { t: Translator; locale: string; onClose: () => void }) {
  const { data: lists } = useServerData(adminApi.players);
  const [draft, setDraft] = useState<AuditFilters>({ depuis: '24h' });
  const [filters, setFilters] = useState<AuditFilters>({ depuis: '24h' });
  const [page, setPage] = useState(0);
  const [result, setResult] = useState<AuditPage | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  /** Opération dont on affiche les données brutes. */
  const [rawId, setRawId] = useState<string | null>(null);

  const load = useCallback(async (f: AuditFilters, p: number, until?: number) => {
    setBusy(true);
    setMessage(null);
    try {
      setResult(await auditApi.page(f, p, until));
      setPage(p);
    } catch (e) {
      setMessage(t(errorKey(e)));
    } finally {
      setBusy(false);
    }
  }, [t]);

  useEffect(() => {
    void load(filters, 0);
  }, [filters, load]);

  const exportCsv = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await auditApi.export(filters);
      setMessage(t(r.result));
    } catch (e) {
      setMessage(t(errorKey(e)));
    } finally {
      setBusy(false);
    }
  };

  const set = (k: keyof AuditFilters) => (e: { target: { value: string } }) => setDraft((d) => ({ ...d, [k]: e.target.value || undefined }));
  const pick = (k: keyof AuditFilters) => (id: string) => setDraft((d) => ({ ...d, [k]: id || undefined }));
  // Champs de recherche : vide = tous.
  const players = useMemo(() => (lists?.players ?? []).map((p) => ({ id: p.user_id, label: p.name })).sort((a, b) => a.label.localeCompare(b.label)), [lists]);
  const places = useMemo(() => (lists?.places ?? []).map((p) => ({ id: p.id, label: p.name })).sort((a, b) => a.label.localeCompare(b.label)), [lists]);
  const domains = useMemo(() => Object.entries(DOMAIN_LABELS).map(([id, key]) => ({ id, label: t(key) })), [t]);
  const now = Date.now() / 1000;
  /** Phrase de l'opération (« Mirelle vole Aldric »), dans la langue du joueur. */
  const sentence = (e: AuditEntryView) => {
    const actor = e.actor || t('activity_ui__audit_someone');
    const target = e.target?.name ?? '—';
    const key = KIND_KEYS[e.kind];
    return key ? t(key, { actor, target }) : `${actor} · ${e.kind}`;
  };
  const day = (at: number) => {
    const which = dayLabel(at, now);
    if (which === 'today') return t('activity_ui__audit_today');
    if (which === 'yesterday') return t('activity_ui__audit_yesterday');
    return new Date(at * 1000).toLocaleDateString(locale, { weekday: 'long', day: 'numeric', month: 'long' });
  };
  const time = (at: number) => new Date(at * 1000).toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });
  const yes = t('activity_ui__audit_yes');
  const no = t('activity_ui__audit_no');

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__audit_title')} className="audit-window" onClose={onClose}>
      <form
        className="audit-filters"
        onSubmit={(e) => {
          e.preventDefault();
          setFilters({ ...draft });
        }}
      >
        <label>
          <span>{t('activity_ui__audit_player')}</span>
          <SearchSelect options={players} value={draft.joueur ?? ''} label={t('activity_ui__audit_player')} placeholder={t('activity_ui__audit_all')} empty={t('activity_ui__audit_no_match')} onChange={pick('joueur')} />
        </label>
        <label>
          <span>{t('activity_ui__audit_type')}</span>
          <SearchSelect options={domains} value={draft.type ?? ''} label={t('activity_ui__audit_type')} placeholder={t('activity_ui__audit_all')} empty={t('activity_ui__audit_no_match')} onChange={pick('type')} />
        </label>
        <label>
          <span>{t('activity_ui__audit_since')}</span>
          <select value={draft.depuis ?? '24h'} onChange={set('depuis')}>
            {PERIODS.map(([p, key]) => <option key={p} value={p}>{t(key)}</option>)}
          </select>
        </label>
        <label>
          <span>{t('activity_ui__audit_place')}</span>
          <SearchSelect options={places} value={draft.lieu ?? ''} label={t('activity_ui__audit_place')} placeholder={t('activity_ui__audit_all')} empty={t('activity_ui__audit_no_match')} onChange={pick('lieu')} />
        </label>
        <div className="audit-actions">
          <button type="submit" disabled={busy}>{t('activity_ui__audit_apply')}</button>
          <button type="button" className="secondary" disabled={busy || !result?.total} onClick={() => void exportCsv()}>{t('activity_ui__audit_export')}</button>
        </div>
      </form>
      {message && <p className="travel-message" role="status">{message}</p>}
      {result && (
        <>
          <p className="muted">{t('activity_ui__audit_count', { total: result.total })} · {t('activity_ui__audit_raw_hint')}</p>
          {result.entries.length === 0 ? (
            <p className="muted">{t('activity_ui__audit_empty')}</p>
          ) : (
            <div className="audit-list">
              {groupByDay(result.entries).map((g) => (
                <section key={g.day} className="audit-day">
                  <h4>{day(g.at)}</h4>
                  <ol>
                    {g.entries.map((e) => (
                      <li
                        key={e.id}
                        className={`audit-entry domain-${domainOf(e.kind)}`}
                        role="button"
                        tabIndex={0}
                        title={t('activity_ui__audit_raw_hint')}
                        onClick={() => setRawId(e.id)}
                        onKeyDown={(k) => (k.key === 'Enter' || k.key === ' ') && (k.preventDefault(), setRawId(e.id))}
                      >
                        <time dateTime={new Date(e.at * 1000).toISOString()}>{time(e.at)}</time>
                        <span className="audit-icon" aria-hidden="true">{DOMAIN_ICONS[domainOf(e.kind)] ?? '•'}</span>
                        <div className="audit-main">
                          <p className="audit-sentence">
                            {sentence(e)}
                            {e.place && <span className="audit-place"> · 📍 {e.place}</span>}
                          </p>
                          {e.items.length > 0 && (
                            <ul className="audit-items">
                              {e.items.map((i, n) => (
                                <li key={n} className={i.dir ?? 'neutral'}>
                                  {i.dir === 'in' ? '+' : i.dir === 'out' ? '−' : ''}{i.amount} {i.name}
                                </li>
                              ))}
                            </ul>
                          )}
                          {e.details.length > 0 && (
                            <dl className="audit-details">
                              {e.details.map(([k, v]) => (
                                <div key={k}>
                                  <dt>{DETAIL_KEYS[k] ? t(DETAIL_KEYS[k]) : k.replace(/_/g, ' ')}</dt>
                                  <dd>{valueText(v, yes, no)}</dd>
                                </div>
                              ))}
                            </dl>
                          )}
                        </div>
                      </li>
                    ))}
                  </ol>
                </section>
              ))}
            </div>
          )}
          {result.pages > 1 && (
            <div className="audit-pages">
              <button type="button" className="secondary small" disabled={busy || page === 0} onClick={() => void load(filters, page - 1, result.until)}>
                {t('activity_ui__audit_prev')}
              </button>
              <span className="muted">{t('activity_ui__audit_page', { page: page + 1, pages: result.pages })}</span>
              <button type="button" className="secondary small" disabled={busy || page + 1 >= result.pages} onClick={() => void load(filters, page + 1, result.until)}>
                {t('activity_ui__audit_next')}
              </button>
            </div>
          )}
        </>
      )}
      {/* Hors de la fenêtre, qui peut être déplacée : la modale couvre tout l'écran. */}
      {rawId && createPortal(<AuditRawDialog t={t} entryId={rawId} locale={locale} onClose={() => setRawId(null)} />, document.body)}
    </AdminWindowFrame>
  );
}
