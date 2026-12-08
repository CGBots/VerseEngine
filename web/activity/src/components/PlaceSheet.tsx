import { useCallback, useEffect, useState } from 'react';
import { CollapseButton } from './WindowCollapse';
import { createPortal } from 'react-dom';
import { ApiError, placeApi, type PlaceSheetView, type PublishReport, type PublishStatus } from '../api';
import { theftApi } from '../theft/api';
import { openExternal } from '../discord';
import type { Translator } from '../i18n';
import { charCount, formatPopulation } from '../placeSheet';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';
import { LootTableEditor } from './LootTableEditor';
import { PlaceProperties } from '../property/PlaceProperties';
import { burgSummary } from './PlaceLore';

// Clés écrites en entier : le test des traductions les cherche telles quelles dans le code.
export const STATUS_KEY: Record<PublishStatus, string> = {
  created: 'activity_ui__wiki_created',
  updated: 'activity_ui__wiki_updated',
  recreated: 'activity_ui__wiki_recreated',
  no_forum: 'activity_ui__wiki_no_forum',
  failed: 'activity_ui__wiki_failed',
};
const errorKey = (e: unknown) => (e instanceof ApiError ? e.key : 'activity__internal_error');

interface Props {
  placeId: string;
  t: Translator;
  locale: string;
  /** Incrémenté à chaque `map_updated` : la fiche se relit (lieu modifié ailleurs). */
  version: number;
  /** Clic sur une route : ouvre sa fenêtre (`RoadSheet`). */
  onOpenRoad: (id: string) => void;
  onClose: () => void;
}

/** Fiche d'un lieu en mode admin : informations, texte de la fiche (enregistrer, publier dans le
 *  forum wiki de chaque serveur) et accès à l'éditeur de sa table de butin. */
export function PlaceSheet({ placeId, t, locale, version, onOpenRoad, onClose }: Props) {
  const [sheet, setSheet] = useState<PlaceSheetView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [report, setReport] = useState<PublishReport[] | null>(null);
  const [lootOpen, setLootOpen] = useState(false);

  /** Applique l'état relu sur le serveur ; le texte saisi est remplacé seulement si demandé. */
  const apply = useCallback((s: PlaceSheetView, resetDraft: boolean) => {
    setSheet(s);
    if (resetDraft) setDraft(s.description ?? '');
  }, []);

  useEffect(() => {
    setReport(null);
    setMessage(null);
    setLootOpen(false);
  }, [placeId]);

  useEffect(() => {
    let alive = true;
    placeApi
      .sheet(placeId)
      .then((s) => {
        if (!alive) return;
        setLoadError(null);
        // Une relecture (temps réel) ne doit pas écraser un texte en cours de saisie.
        setSheet((prev) => {
          if (!prev || prev.id !== s.id) setDraft(s.description ?? '');
          return s;
        });
      })
      .catch((e) => alive && setLoadError(errorKey(e)));
    return () => {
      alive = false;
    };
  }, [placeId, version]);

  const dirty = sheet !== null && draft.trim() !== (sheet.description ?? '').trim();
  const tooLong = sheet !== null && charCount(draft.trim()) > sheet.max_description;

  const save = async () => {
    if (!sheet) return null;
    const s = await placeApi.saveDescription(sheet.id, draft);
    apply(s, true);
    return s;
  };
  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setMessage(null);
    try {
      await action();
    } catch (e) {
      setMessage(t(errorKey(e), e instanceof ApiError ? e.args : undefined));
    } finally {
      setBusy(false);
    }
  };
  /** Protège ou expose un contenant du lieu ; la fiche affichée suit la réponse du serveur. */
  const onProtect = async (toolId: string, isProtected: boolean) => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await theftApi.setContainerProtected(toolId, isProtected);
      setSheet((s) => (s ? { ...s, containers: s.containers?.map((c) => (c.tool_id === r.tool_id ? { ...c, protected: r.protected } : c)) } : s));
    } catch (e) {
      setMessage(t(e instanceof ApiError ? e.key : 'activity__internal_error'));
    } finally {
      setBusy(false);
    }
  };

  const onSave = () => void run(async () => {
    await save();
    setMessage(t('activity_ui__place_saved'));
  });
  // Publier = publier le texte enregistré : un texte modifié est d'abord enregistré.
  const onPublish = () => void run(async () => {
    if (!sheet) return;
    if (dirty) await save();
    const r = await placeApi.publish(sheet.id);
    apply(r.sheet, true);
    setReport(r.report);
  });

  const header = (
    <header className="window-header">
      <h2>{sheet?.name ?? t('activity_ui__place_sheet')}</h2>
      <CollapseButton t={t} />
      <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
        <CloseIcon size={18} />
      </button>
    </header>
  );
  if (!sheet)
    return (
      <div ref={movable('place-sheet')} className="place-sheet floating-window" role="dialog" aria-label={t('activity_ui__place_sheet')}>
        {header}
        <p className="muted">{loadError ? t(loadError) : t('activity_ui__loading')}</p>
      </div>
    );

  const burg = sheet.burg;
  const channel = (id: string) => `https://discord.com/channels/${sheet.server_id}/${id}`;
  const link = (url: string, label: string) => (
    <a href={url} onClick={(e) => { e.preventDefault(); void openExternal(url); }}>{label}</a>
  );
  return (
    <div ref={movable('place-sheet')} className="place-sheet floating-window" role="dialog" aria-label={t('activity_ui__place_sheet')}>
      {header}
      <dl className="place-facts">
        <dt>{t('activity_ui__place_channels')}</dt>
        <dd>
          {link(channel(sheet.id), t('activity_ui__place_category'))}
          {sheet.central_channel_id && <> · {link(channel(sheet.central_channel_id), t('activity_ui__place_central'))}</>}
        </dd>
        {burg && (
          <>
            <dt>{t('activity_ui__place_burg')}</dt>
            <dd>
              {burgSummary(burg, t)}
              {burg.name && burg.name !== sheet.name && <span className="muted"> · {burg.name}</span>}
            </dd>
            {burg.population != null && (
              <>
                <dt>{t('place_wiki__population')}</dt>
                <dd>{formatPopulation(burg.population, locale)}</dd>
              </>
            )}
            {burg.state && (
              <>
                <dt>{t('place_wiki__state')}</dt>
                <dd>{burg.state}</dd>
              </>
            )}
            {burg.culture && (
              <>
                <dt>{t('place_wiki__culture')}</dt>
                <dd>{burg.culture}</dd>
              </>
            )}
            {(burg.kind || burg.group) && (
              <>
                <dt>{t('activity_ui__place_azgaar_type')}</dt>
                <dd>{[burg.group, burg.kind].filter(Boolean).join(' · ')}</dd>
              </>
            )}
          </>
        )}
        <dt>{t('activity_ui__place_roads')}</dt>
        <dd>
          {sheet.roads.length === 0 ? (
            t('activity_ui__place_no_road')
          ) : (
            <ul className="place-roads">
              {sheet.roads.map((r) => (
                <li key={r.id}>
                  <button type="button" className="link-button" title={t('activity_ui__road_open')} onClick={() => onOpenRoad(r.id)}>
                    {`${r.to_name ?? r.name} (${r.distance_km} km${r.secret ? `, ${t('activity_ui__place_secret_road')}` : ''})`}
                  </button>
                  {r.impassable && <span className="place-road-impassable">{t('activity_ui__place_impassable')}{r.crossing ? ` · ${t('activity_ui__place_crossing')}` : ''}</span>}
                </li>
              ))}
            </ul>
          )}
        </dd>
        <dt>{t('activity_ui__place_players', { count: sheet.players_total })}</dt>
        <dd>{sheet.players.length === 0 ? t('activity_ui__place_nobody') : sheet.players.map((p) => p.name ?? p.user_id).join(', ')}</dd>
        {!!sheet.containers?.length && (
          <>
            <dt>{t('activity_ui__theft_containers_here')}</dt>
            <dd className="place-containers">
              {sheet.containers.map((c) => (
                // Contenant protégé : impossible à voler (THEFT_SPEC.md). Modifiable par un admin.
                <label key={c.tool_id} className="place-container">
                  <input
                    type="checkbox"
                    checked={c.protected}
                    disabled={busy || !sheet.can_edit}
                    onChange={(e) => void onProtect(c.tool_id, e.target.checked)}
                  />
                  {c.name} · {t(c.protected ? 'activity_ui__protect_on' : 'activity_ui__protect_toggle')}
                </label>
              ))}
            </dd>
          </>
        )}
      </dl>

      <PlaceProperties t={t} placeId={sheet.id} version={version} readOnly />

      <label className="place-description">
        <span className="label">{t('activity_ui__place_description')}</span>
        <textarea
          value={draft}
          rows={7}
          readOnly={!sheet.can_edit}
          maxLength={sheet.max_description * 2}
          placeholder={sheet.can_edit ? t('activity_ui__place_description_placeholder') : ''}
          onChange={(e) => setDraft(e.target.value)}
        />
        <span className={`muted counter${tooLong ? ' over' : ''}`}>
          {charCount(draft.trim())} / {sheet.max_description}
          {dirty && ` · ${t('activity_ui__place_unsaved')}`}
        </span>
      </label>
      {sheet.published ? (
        <p className="muted">{t('activity_ui__place_published_at', { date: new Date(sheet.published.at * 1000).toLocaleString(locale) })}</p>
      ) : (
        <p className="muted">{t('activity_ui__place_never_published')}</p>
      )}
      <div className="row">
        {sheet.can_edit && (
          <>
            <button type="button" className="secondary" disabled={busy || !dirty || tooLong} onClick={onSave}>{t('activity_ui__place_save')}</button>
            <button type="button" disabled={busy || tooLong || !draft.trim()} onClick={onPublish}>{t('activity_ui__place_publish')}</button>
          </>
        )}
        <button type="button" className="secondary" disabled={busy} onClick={() => setLootOpen(true)}>
          {sheet.can_edit ? t('activity_ui__place_edit_loot') : t('activity_ui__place_view_loot')}
        </button>
      </div>
      {!sheet.can_edit && <p className="muted">{t('activity_ui__place_read_only')}</p>}
      {busy && <p className="muted" role="status">{t('activity_ui__loading')}</p>}
      {message && <p className="travel-message" role="status">{message}</p>}
      {report && (
        <ul className="publish-report" aria-label={t('activity_ui__place_publish_report')}>
          {report.length === 0 && <li className="muted">{t('activity_ui__wiki_no_server')}</li>}
          {report.map((r) => (
            <li key={r.server_id} className={`status-${r.status}`}>
              <span className="name">{r.server_name ?? r.server_id}</span> · {t(STATUS_KEY[r.status])}
              {r.thread_id && <> · {link(`https://discord.com/channels/${r.server_id}/${r.thread_id}`, t('activity_ui__wiki_open_post'))}</>}
            </li>
          ))}
        </ul>
      )}
      {/* Hors de la fenêtre (qui crée son propre empilement) : la modale couvre tout l'écran. */}
      {lootOpen && createPortal(
        <LootTableEditor
          t={t}
          placeId={sheet.id}
          placeName={sheet.name}
          hasCentral={sheet.central_channel_id !== null}
          onClose={() => setLootOpen(false)}
          onSaved={() => void placeApi.sheet(sheet.id).then((s) => apply(s, false)).catch(() => undefined)}
        />,
        document.body,
      )}
    </div>
  );
}
