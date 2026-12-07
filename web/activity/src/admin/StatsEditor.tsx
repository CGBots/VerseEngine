import { useCallback, useMemo, useState } from 'react';
import type { Translator } from '../i18n';
import { filterByName } from './adminModel';
import { AdminWindowFrame, DeleteButton, errorKey, useServerData } from './AdminWindow';
import { statsApi, type AdminStat, type CharacterValue, type StatImpact, type StatUses } from './statsApi';
import { HelpButton } from '../help/HelpButton';
import { allowedKinds, formulaKey, baseChanged, blocking, characterValue, isNumeric, KIND_KEY, MAX_STAT_NAME, MAX_TEXT_VALUE, showValue, statBody, statDraft, withKind, type StatDraft } from './statsModel';

/**
 * Statistiques de l'univers (mode admin) : liste, fiche éditable, création, suppression. Même
 * service que `/stat` (`docs/activity/STATS_SPEC.md`). Un modérateur consulte sans modifier (D3).
 */
export function StatsEditor({ t, onClose }: { t: Translator; onClose: () => void }) {
  const { data, error, reload } = useServerData(statsApi.list);
  const [query, setQuery] = useState('');
  const [draft, setDraft] = useState<StatDraft | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [impact, setImpact] = useState<StatImpact | null>(null);
  const stats =useMemo(() => filterByName(data?.stats ?? [], query, (s) => [s.name]), [data, query]);
  const canEdit = !!data?.can_edit;
  const current = draft?.id ? data?.stats.find((s) => s.id === draft.id) ?? null : null;

  const open = (s: AdminStat | null) => {
    setDraft(statDraft(s));
    setMessage(null);
    setImpact(null);
  };
  const run = async (action: () => Promise<string>, close: boolean) => {
    setBusy(true);
    setMessage(null);
    setImpact(null);
    try {
      setMessage(await action());
      if (close) setDraft(null);
    } catch (e) {
      setMessage(t(errorKey(e)));
    } finally {
      setBusy(false);
      // L'état du serveur fait foi, même après un échec (usages relus).
      void reload();
    }
  };
  const save = (d: StatDraft) =>
    run(async () => {
      const b = statBody(d);
      if ('error' in b) throw new Error(b.error);
      let res: { id: string; result: string; impact?: StatImpact | null };
      if (d.id) res = await statsApi.update(d.id, b.body);
      else res = await statsApi.create(b.body);
      // Personnages qui gardent leur propre valeur : affichés pour prévenir l'admin.
      if (res.impact && res.impact.keep.length > 0) setImpact(res.impact);
      // Une statistique créée devient la statistique éditée.
      setDraft({ ...d, id: res.id, name: b.body.name, savedKind: d.kind });
      return t(res.result);
    }, false);
  const remove = (id: string, force: boolean) =>
    run(async () => {
      const res = await statsApi.remove(id, force);
      return t('activity_ui__stats_deleted', { name: res.name, characters: res.cleaned.character_values });
    }, true);

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__stats_title')} className="editor-window" onClose={onClose}>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {data && !draft && (
        <>
          <div className="admin-toolbar">
            <input type="search" placeholder={t('activity_ui__stats_search')} aria-label={t('activity_ui__stats_search')} value={query} onChange={(e) => setQuery(e.target.value)} />
            {canEdit && <button type="button" className="small" onClick={() => open(null)}>{t('activity_ui__stats_new')}</button>}
          </div>
          {!canEdit && <p className="muted small-text">{t('activity_ui__admin_read_only')}</p>}
          {message && <p className="travel-message" role="status">{message}</p>}
          {data.stats.length === 0 ? (
            <p className="muted">{t('activity_ui__stats_none')}</p>
          ) : (
            <ul className="admin-list">
              {stats.map((s) => (
                <li key={s.id}>
                  <button type="button" className="admin-row" onClick={() => open(s)}>
                    <span className="name">{s.protected ? '🔒 ' : ''}{s.hidden ? '🙈 ' : ''}{s.name}</span>
                    <span className="muted small-text">
                      {t(KIND_KEY[s.kind])} · {t('activity_ui__stats_base')} {showValue(s.base)}
                      {isNumeric(s.kind) && ` · [${showValue(s.min)} ; ${showValue(s.max)}]`}
                      {s.hidden && ` · ${t('activity_ui__stats_hidden_tag')}`}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      {data && draft && (
        <StatForm
          t={t}
          draft={draft}
          current={current}
          canEdit={canEdit}
          busy={busy}
          message={message}
          impact={impact}
          onChange={setDraft}
          onBack={() => { setDraft(null); setMessage(null); setImpact(null); }}
          onSave={() => void save(draft)}
          onDelete={(force) => draft.id && void remove(draft.id, force)}
        />
      )}
    </AdminWindowFrame>
  );
}

function UsesView({ t, uses }: { t: Translator; uses: StatUses }) {
  const m = uses.modifiers;
  const modifiers = m.characters + m.places + m.areas + m.roads + m.stats;
  if (!uses.items.length && !modifiers && !uses.character_values) return <p className="muted small-text">{t('activity_ui__stats_unused')}</p>;
  return (
    <ul className="small-text">
      {uses.items.length > 0 && <li>{t('activity_ui__stats_uses_items', { items: uses.items.join(', ') })}</li>}
      {modifiers > 0 && <li>{t('activity_ui__stats_uses_modifiers', { characters: m.characters, places: m.places, areas: m.areas, roads: m.roads, stats: m.stats })}</li>}
      {uses.character_values > 0 && <li>{t('activity_ui__stats_uses_values', { count: uses.character_values })}</li>}
    </ul>
  );
}

/** Nombre de personnages nommés au plus dans l'avertissement. */
const MAX_IMPACT_SHOWN = 15;

function ImpactView({ t, impact }: { t: Translator; impact: StatImpact }) {
  const shown = impact.keep.slice(0, MAX_IMPACT_SHOWN);
  const rest = impact.keep.length - shown.length;
  return (
    <section className="trade-note" role="status">
      <h4>{t('activity_ui__stats_impact_title')}</h4>
      <p className="small-text">{t('activity_ui__stats_impact', { keep: impact.keep.length, follow: impact.follow })}</p>
      <ul className="small-text">
        {shown.map((o) => (
          <li key={o.name}>
            {o.name} : {String(o.value)}
            {o.clamped && ` (${t('activity_ui__stats_impact_clamped')})`}
          </li>
        ))}
        {rest > 0 && <li>{t('activity_ui__stats_impact_more', { count: rest })}</li>}
      </ul>
    </section>
  );
}

/** Valeurs d'une statistique cachée, personnage par personnage. */
function HiddenValues({ t, stat, canEdit }: { t: Translator; stat: AdminStat; canEdit: boolean }) {
  const load = useCallback(() => statsApi.values(stat.id), [stat.id]);
  const { data, error, reload } = useServerData(load);
  const [query, setQuery] = useState('');
  const [message, setMessage] = useState<string | null>(null);
  const shown = filterByName(data?.values ?? [], query, (v) => [v.name]);
  const save = async (v: CharacterValue, raw: string) => {
    const checked = characterValue(stat, raw);
    if ('error' in checked) return setMessage(t(checked.error));
    try {
      setMessage(t((await statsApi.setValue(stat.id, v.user_id, checked.value)).result));
    } catch (e) {
      setMessage(t(errorKey(e)));
    }
    void reload();
  };
  return (
    <section className="stat-values">
      <h4>{t('activity_ui__stats_hidden_values')}</h4>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {data && data.values.length === 0 && <p className="muted small-text">{t('activity_ui__stats_hidden_nobody')}</p>}
      {data && data.values.length > 8 && (
        <input type="search" placeholder={t('activity_ui__stats_hidden_search')} aria-label={t('activity_ui__stats_hidden_search')} value={query} onChange={(e) => setQuery(e.target.value)} />
      )}
      <ul className="group-list">
        {shown.map((v) => <ValueRow key={`${v.user_id}:${String(v.value)}`} t={t} stat={stat} v={v} canEdit={canEdit} onSave={save} />)}
      </ul>
      {message && <p className="travel-message" role="status">{message}</p>}
    </section>
  );
}

function ValueRow({ t, stat, v, canEdit, onSave }: { t: Translator; stat: AdminStat; v: CharacterValue; canEdit: boolean; onSave: (v: CharacterValue, raw: string) => Promise<void> }) {
  const saved = String(v.value);
  const [raw, setRaw] = useState(saved);
  const [busy, setBusy] = useState(false);
  const submit = () => {
    setBusy(true);
    void onSave(v, raw).finally(() => setBusy(false));
  };
  return (
    <li>
      <span className="name">{v.name}{!v.own && <span className="muted small-text"> · {t('activity_ui__stats_hidden_base')}</span>}</span>
      <span className="row">
        {stat.kind === 'bool' ? (
          <select aria-label={v.name} disabled={!canEdit || busy} value={raw} onChange={(e) => setRaw(e.target.value)}>
            <option value="true">{t('activity_ui__stats_true')}</option>
            <option value="false">{t('activity_ui__stats_false')}</option>
          </select>
        ) : (
          <input
            type="text"
            aria-label={v.name}
            inputMode={isNumeric(stat.kind) ? 'decimal' : 'text'}
            maxLength={MAX_TEXT_VALUE}
            disabled={!canEdit || busy}
            value={raw}
            onChange={(e) => setRaw(e.target.value)}
            onKeyDown={(e) => {
              // La fiche autour est un formulaire : Entrée règle cette valeur, sans l'enregistrer.
              if (e.key !== 'Enter') return;
              e.preventDefault();
              if (raw !== saved) submit();
            }}
          />
        )}
        {canEdit && <button type="button" className="small" disabled={busy || raw === saved} onClick={submit}>{t('activity_ui__admin_save')}</button>}
      </span>
    </li>
  );
}

interface FormProps {
  t: Translator;
  draft: StatDraft;
  current: AdminStat | null;
  canEdit: boolean;
  busy: boolean;
  message: string | null;
  impact: StatImpact | null;
  onChange: (d: StatDraft) => void;
  onBack: () => void;
  onSave: () => void;
  onDelete: (force: boolean) => void;
}

function StatForm({ t, draft, current, canEdit, busy, message, impact, onChange, onBack, onSave, onDelete }: FormProps) {
  const [force, setForce] = useState(false);
  const set = <K extends keyof StatDraft>(k: K, v: StatDraft[K]) => onChange({ ...draft, [k]: v });
  const checked = statBody(draft);
  const problem = 'error' in checked ? checked.error : null;
  const isNew = draft.id === null;
  const kinds = allowedKinds(draft);
  const mustForce = !!current && blocking(current.uses);
  return (
    <form className="admin-form" onSubmit={(e) => { e.preventDefault(); if (!problem) onSave(); }}>
      <div className="row">
        <button type="button" className="secondary small" onClick={onBack}>← {t('activity_ui__back')}</button>
        <h3 className="form-title">{isNew ? t('activity_ui__stats_new') : current?.name ?? draft.name}</h3>
      </div>
      {draft.protected && <p className="trade-note">{t('activity_ui__stats_protected')}</p>}
      <fieldset disabled={!canEdit || busy}>
        <label>
          {t('activity_ui__admin_name')}
          <input required maxLength={MAX_STAT_NAME} disabled={draft.protected} value={draft.name} onChange={(e) => set('name', e.target.value)} />
          <span className="muted small-text">{t('activity_ui__stats_name_help')}</span>
          {draft.name.trim() && (
            <span className="muted small-text">
              {formulaKey(draft.name) ? t('activity_ui__stats_formula_name', { key: `joueur.${formulaKey(draft.name)}` }) : t('activity_ui__stats_formula_unusable')}{' '}
              <HelpButton t={t} topic="stat_names" />
            </span>
          )}
        </label>
        <div className="form-grid pairs">
          <label>
            {t('activity_ui__stats_kind')}
            <select value={draft.kind} disabled={kinds.length < 2} onChange={(e) => onChange(withKind(draft, e.target.value as StatDraft['kind']))}>
              {kinds.map((k) => <option key={k} value={k}>{t(KIND_KEY[k])}</option>)}
            </select>
          </label>
          <label>
            {t('activity_ui__stats_base')}
            {draft.kind === 'bool' ? (
              <select value={draft.base} onChange={(e) => set('base', e.target.value)}>
                <option value="true">{t('activity_ui__stats_true')}</option>
                <option value="false">{t('activity_ui__stats_false')}</option>
              </select>
            ) : (
              <input
                type="text"
                inputMode={isNumeric(draft.kind) ? 'decimal' : 'text'}
                maxLength={MAX_TEXT_VALUE}
                value={draft.base}
                onChange={(e) => set('base', e.target.value)}
              />
            )}
          </label>
          {isNumeric(draft.kind) && (
            <>
              <label>
                {t('activity_ui__stats_min')}
                <input type="text" inputMode="decimal" placeholder={t('activity_ui__stats_no_bound')} value={draft.min} onChange={(e) => set('min', e.target.value)} />
              </label>
              <label>
                {t('activity_ui__stats_max')}
                <input type="text" inputMode="decimal" placeholder={t('activity_ui__stats_no_bound')} value={draft.max} onChange={(e) => set('max', e.target.value)} />
              </label>
            </>
          )}
        </div>
        <label className="checkbox">
          <input type="checkbox" checked={draft.hidden} onChange={(e) => set('hidden', e.target.checked)} />
          {t('activity_ui__stats_hidden')}
        </label>
        {draft.hidden && <span className="muted small-text">{t('activity_ui__stats_hidden_help')}</span>}
        {!isNew && <span className="muted small-text">{t('activity_ui__stats_values_help')}</span>}
        {current && current.uses.character_values > 0 && baseChanged(draft, current) && (
          <p className="trade-note small-text">{t('activity_ui__stats_impact_preview', { count: current.uses.character_values })}</p>
        )}
        {current?.formula && (
          <label>
            {t('activity_ui__stats_formula')}
            <input readOnly value={current.formula} />
          </label>
        )}
      </fieldset>
      {current && (
        <section>
          <h4>{t('activity_ui__stats_uses_title')}</h4>
          <UsesView t={t} uses={current.uses} />
        </section>
      )}
      {current?.hidden && <HiddenValues key={current.id} t={t} stat={current} canEdit={canEdit} />}
      {canEdit && problem && <p className="muted small-text" role="alert">{t(problem)}</p>}
      {message && <p className="travel-message" role="status">{message}</p>}
      {impact && <ImpactView t={t} impact={impact} />}
      {canEdit && (
        <>
          {!isNew && !draft.protected && mustForce && (
            <label className="checkbox">
              <input type="checkbox" checked={force} disabled={busy} onChange={(e) => setForce(e.target.checked)} />
              {t('activity_ui__stats_force')}
            </label>
          )}
          <div className="row admin-actions-row">
            <button type="submit" disabled={busy || !!problem}>{t(isNew ? 'activity_ui__admin_create' : 'activity_ui__admin_save')}</button>
            {!isNew && !draft.protected && <DeleteButton t={t} disabled={busy || (mustForce && !force)} onConfirm={() => onDelete(force)} />}
          </div>
        </>
      )}
    </form>
  );
}
