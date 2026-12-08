import { useCallback, useEffect, useState } from 'react';
import { CollapseButton } from './WindowCollapse';
import { createPortal } from 'react-dom';
import { ApiError, roadApi, type PublishReport, type RoadSheetView } from '../api';
import { openExternal } from '../discord';
import type { Translator } from '../i18n';
import { charCount } from '../placeSheet';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';
import { LootTableEditor } from './LootTableEditor';
import { STATUS_KEY } from './PlaceSheet';
import { HelpButton } from '../help/HelpButton';

const errorKey = (e: unknown) => (e instanceof ApiError ? e.key : 'activity__internal_error');

interface Props {
  roadId: string;
  t: Translator;
  locale: string;
  /** Relecture demandée (temps réel). */
  version: number;
  /** Clic sur une extrémité : ouvre la fiche du lieu. */
  onOpenPlace: (id: string) => void;
  onClose: () => void;
}

/** Fenêtre d'une route en mode admin : paramètres de jeu (secrète, infranchissable, condition de
 *  passage), texte de la fiche publié dans le forum wiki, table de fouille du salon de la route. */
export function RoadSheet({ roadId, t, locale, version, onOpenPlace, onClose }: Props) {
  const [sheet, setSheet] = useState<RoadSheetView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [secret, setSecret] = useState(false);
  const [impassable, setImpassable] = useState(false);
  const [crossing, setCrossing] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [report, setReport] = useState<PublishReport[] | null>(null);
  const [lootOpen, setLootOpen] = useState(false);

  /** État relu sur le serveur ; les saisies sont remplacées seulement si demandé. */
  const apply = useCallback((s: RoadSheetView, reset: { text?: boolean; settings?: boolean }) => {
    setSheet(s);
    if (reset.text) setDraft(s.description ?? '');
    if (reset.settings) {
      setSecret(s.secret);
      setImpassable(s.impassable);
      setCrossing(s.crossing ?? '');
    }
  }, []);

  useEffect(() => {
    setReport(null);
    setMessage(null);
    setLootOpen(false);
  }, [roadId]);

  useEffect(() => {
    let alive = true;
    roadApi
      .sheet(roadId)
      .then((s) => {
        if (!alive) return;
        setLoadError(null);
        setSheet((prev) => {
          // Une relecture ne doit pas écraser une saisie en cours.
          if (!prev || prev.id !== s.id) {
            setDraft(s.description ?? '');
            setSecret(s.secret);
            setImpassable(s.impassable);
            setCrossing(s.crossing ?? '');
          }
          return s;
        });
      })
      .catch((e) => alive && setLoadError(errorKey(e)));
    return () => {
      alive = false;
    };
  }, [roadId, version]);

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

  const header = (
    <header className="window-header">
      <h2>{sheet?.name ?? t('activity_ui__road_sheet')}</h2>
      <CollapseButton t={t} />
      <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
        <CloseIcon size={18} />
      </button>
    </header>
  );
  if (!sheet)
    return (
      <div ref={movable('road-sheet')} className="place-sheet road-sheet floating-window" role="dialog" aria-label={t('activity_ui__road_sheet')}>
        {header}
        <p className="muted">{loadError ? t(loadError) : t('activity_ui__loading')}</p>
      </div>
    );

  const dirty = draft.trim() !== (sheet.description ?? '').trim();
  const tooLong = charCount(draft.trim()) > sheet.max_description;
  const settingsDirty = secret !== sheet.secret || impassable !== sheet.impassable || crossing.trim() !== (sheet.crossing ?? '');
  const readOnly = !sheet.can_edit;
  const link = (url: string, label: string) => (
    <a href={url} onClick={(e) => { e.preventDefault(); void openExternal(url); }}>{label}</a>
  );

  const onSaveSettings = () => void run(async () => {
    apply(await roadApi.saveSettings(sheet.id, { secret, impassable, crossing: crossing.trim() }), { settings: true });
    setMessage(t('activity_ui__road_settings_saved'));
  });
  const saveText = async () => apply(await roadApi.saveDescription(sheet.id, draft), { text: true });
  const onSave = () => void run(async () => {
    await saveText();
    setMessage(t('activity_ui__place_saved'));
  });
  const onPublish = () => void run(async () => {
    if (dirty) await saveText();
    const r = await roadApi.publish(sheet.id);
    apply(r.sheet, { text: true });
    setReport(r.report);
  });

  return (
    <div ref={movable('road-sheet')} className="place-sheet road-sheet floating-window" role="dialog" aria-label={t('activity_ui__road_sheet')}>
      {header}
      <dl className="place-facts">
        <dt>{t('activity_ui__road_between')}</dt>
        <dd className="road-ends">
          {sheet.ends.map((e, i) => (
            <span key={e.id}>
              {i > 0 && ' ↔ '}
              <button type="button" className="link-button" onClick={() => onOpenPlace(e.id)}>{e.name ?? e.id}</button>
            </span>
          ))}
        </dd>
        <dt>{t('activity_ui__road_length')}</dt>
        <dd>{`${sheet.distance_km} km`}</dd>
        <dt>{t('activity_ui__place_channels')}</dt>
        <dd>{link(`https://discord.com/channels/${sheet.server_id}/${sheet.id}`, t('activity_ui__road_channel'))}</dd>
        <dt>{t('activity_ui__road_travellers', { count: sheet.players.length })}</dt>
        <dd>{sheet.players.length === 0 ? t('activity_ui__place_nobody') : sheet.players.map((p) => p.name ?? p.user_id).join(', ')}</dd>
      </dl>

      <fieldset className="road-settings" disabled={readOnly || busy}>
        <legend>{t('activity_ui__road_settings')}</legend>
        <label className="check" title={t('activity_ui__road_secret_help')}>
          <input type="checkbox" checked={secret} onChange={(e) => setSecret(e.target.checked)} />
          <span>{t('activity_ui__place_secret_road')}</span>
        </label>
        <label className="check" title={t('activity_ui__place_impassable_help')}>
          <input type="checkbox" checked={impassable} onChange={(e) => setImpassable(e.target.checked)} />
          <span>{t('activity_ui__place_impassable')}</span>
        </label>
        {impassable && (
          <label className="road-crossing">
            <span>{t('activity_ui__place_crossing')}</span>
            <input type="text" value={crossing} placeholder="joueur.subspatial >= 1" spellCheck={false} onChange={(e) => setCrossing(e.target.value)} />
            <span className="muted small-text">{t('activity_ui__place_crossing_help')} <HelpButton t={t} topic="road_crossing" /></span>
          </label>
        )}
        {!readOnly && (
          <div className="row">
            <button type="button" disabled={!settingsDirty} onClick={onSaveSettings}>{t('activity_ui__road_settings_save')}</button>
          </div>
        )}
      </fieldset>

      <label className="place-description">
        <span className="label">{t('activity_ui__road_description')}</span>
        <textarea
          value={draft}
          rows={6}
          readOnly={readOnly}
          maxLength={sheet.max_description * 2}
          placeholder={readOnly ? '' : t('activity_ui__road_description_placeholder')}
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
        {!readOnly && (
          <>
            <button type="button" className="secondary" disabled={busy || !dirty || tooLong} onClick={onSave}>{t('activity_ui__place_save')}</button>
            <button type="button" disabled={busy || tooLong || !draft.trim()} onClick={onPublish}>{t('activity_ui__place_publish')}</button>
          </>
        )}
        <button type="button" className="secondary" disabled={busy} onClick={() => setLootOpen(true)}>
          {readOnly ? t('activity_ui__place_view_loot') : t('activity_ui__place_edit_loot')}
        </button>
      </div>
      {readOnly && <p className="muted">{t('activity_ui__place_read_only')}</p>}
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
      {lootOpen && createPortal(
        <LootTableEditor
          t={t}
          placeId={sheet.id}
          placeName={sheet.name}
          hasCentral={false}
          kind="road"
          onClose={() => setLootOpen(false)}
          onSaved={() => void roadApi.sheet(sheet.id).then((s) => apply(s, {})).catch(() => undefined)}
        />,
        document.body,
      )}
    </div>
  );
}
