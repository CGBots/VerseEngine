import { useCallback, useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import { AdminWindowFrame, DeleteButton, errorKey, useServerData } from '../admin/AdminWindow';
import { SearchSelect } from '../components/SearchSelect';
import { explain } from '../shop/model';
import { propertyApi, type AdminProperty, type AdminPropertiesView, type PlaceChannel } from './api';
import { parsePrice, parseSecs, statusKey } from './model';

/**
 * Mode admin : propriétés de l'univers (`docs/activity/PROPERTY_SPEC.md`). Marquer un salon
 * existant d'un lieu, ou créer un salon privé ; prix (à vendre ou non), temps d'entrée ; reprendre
 * (remise en vente) ; retirer (le salon redevient ordinaire). Le serveur revérifie les droits.
 */
export function PropertyAdmin({ t, onClose }: { t: Translator; onClose: () => void }) {
  const load = useCallback(() => propertyApi.admin(), []);
  const { data, error, reload } = useServerData<AdminPropertiesView>(load);
  const [view, setView] = useState<AdminPropertiesView | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  useEffect(() => setView(data), [data]);

  const run = async (action: () => Promise<{ result: string; view: AdminPropertiesView }>) => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await action();
      setView(r.view);
      setMessage(explain(t, r.result));
    } catch (e) {
      setMessage(explain(t, errorKey(e)));
      void reload();
    } finally {
      setBusy(false);
    }
  };

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__property_admin_title')} className="property-admin" onClose={onClose}>
      {error && <p className="travel-message">{t(error)}</p>}
      {message && <p className="travel-message" role="status">{message}</p>}
      {view && (
        <>
          <CreateForm t={t} view={view} busy={busy} run={run} />
          <section className="admin-section">
            <h3>{t('activity_ui__property_admin_list')}</h3>
            {view.properties.length === 0 ? (
              <p className="muted">{t('activity_ui__property_admin_none')}</p>
            ) : (
              <ul className="property-admin-list">
                {view.properties.map((p) => (
                  <Row key={p.id} t={t} p={p} currency={view.currency?.name ?? null} busy={busy} run={run} />
                ))}
              </ul>
            )}
          </section>
        </>
      )}
    </AdminWindowFrame>
  );
}

type Run = (action: () => Promise<{ result: string; view: AdminPropertiesView }>) => Promise<void>;

function CreateForm({ t, view, busy, run }: { t: Translator; view: AdminPropertiesView; busy: boolean; run: Run }) {
  const [placeId, setPlaceId] = useState('');
  const [channels, setChannels] = useState<PlaceChannel[] | null>(null);
  const [channelId, setChannelId] = useState('');
  const [name, setName] = useState('');
  const [price, setPrice] = useState('');
  const [entry, setEntry] = useState('');
  useEffect(() => {
    setChannels(null);
    setChannelId('');
    if (!placeId) return;
    propertyApi.adminChannels(placeId).then((r) => setChannels(r.channels)).catch(() => setChannels([]));
  }, [placeId, view]);
  const parsedPrice = parsePrice(price);
  const parsedEntry = parseSecs(entry);
  const valid = !!placeId && parsedPrice !== undefined && parsedEntry !== undefined && (channelId !== '' || name.trim() !== '');
  const submit = () =>
    void run(() =>
      propertyApi.adminCreate({
        place_id: placeId,
        ...(channelId ? { channel_id: channelId } : {}),
        ...(name.trim() ? { name: name.trim() } : {}),
        ...(parsedPrice !== null && parsedPrice !== undefined ? { price: parsedPrice } : {}),
        entry_secs: parsedEntry ?? 0,
      }),
    ).then(() => {
      setName('');
      setChannelId('');
    });
  return (
    <section className="admin-section admin-form">
      <h3>{t('activity_ui__property_admin_create')}</h3>
      <SearchSelect
        options={view.places.map((p) => ({ id: p.id, label: p.name }))}
        value={placeId}
        label={t('activity_ui__property_admin_place')}
        placeholder={t('activity_ui__property_admin_place')}
        empty={t('activity_ui__property_admin_no_place')}
        onChange={setPlaceId}
      />
      <div className="form-grid">
        {placeId && (
          <label>
            {t('activity_ui__property_admin_channel')}
            <select value={channelId} disabled={!channels} onChange={(e) => setChannelId(e.target.value)}>
              <option value="">{t('activity_ui__property_admin_new_channel')}</option>
              {(channels ?? []).filter((c) => !c.central && !c.taken).map((c) => (
                <option key={c.id} value={c.id}>#{c.name}</option>
              ))}
            </select>
          </label>
        )}
        <label>
          {t('activity_ui__property_admin_name')}
          <input value={name} maxLength={100} onChange={(e) => setName(e.target.value)} />
        </label>
        <label>
          {t('activity_ui__property_admin_price')}
          <input value={price} inputMode="numeric" aria-invalid={parsedPrice === undefined} onChange={(e) => setPrice(e.target.value)} />
        </label>
        <label>
          {t('activity_ui__property_admin_entry')}
          <input value={entry} inputMode="numeric" placeholder="0" aria-invalid={parsedEntry === undefined} onChange={(e) => setEntry(e.target.value)} />
        </label>
      </div>
      <div className="form-actions">
        <button type="button" disabled={busy || !valid} onClick={submit}>{t('activity_ui__property_admin_add')}</button>
      </div>
      <p className="muted small-text">{t('activity_ui__property_admin_help')}</p>
    </section>
  );
}

function Row({ t, p, currency, busy, run }: { t: Translator; p: AdminProperty; currency: string | null; busy: boolean; run: Run }) {
  const [price, setPrice] = useState(p.price === null ? '' : String(p.price));
  const [entry, setEntry] = useState(String(p.entry_secs));
  useEffect(() => {
    setPrice(p.price === null ? '' : String(p.price));
    setEntry(String(p.entry_secs));
  }, [p.price, p.entry_secs]);
  const parsedPrice = parsePrice(price);
  const parsedEntry = parseSecs(entry);
  const shown = p.price === null ? '' : `${p.price}${currency ? ` ${currency}` : ''}`;
  return (
    <li className="property-admin-row admin-form">
      <div>
        <span className="name">{p.name}</span>
        <p className="muted small-text">
          {p.place_name} · {t(statusKey(p), { owner: p.owner?.name ?? '', price: shown })}
          {p.intrusion && ` · ${t('activity_ui__property_admin_intrusion')}`}
        </p>
      </div>
      <div className="form-grid">
        <label>
          {t('activity_ui__property_admin_price')}
          <input value={price} inputMode="numeric" aria-invalid={parsedPrice === undefined} onChange={(e) => setPrice(e.target.value)} />
        </label>
        <label>
          {t('activity_ui__property_admin_entry')}
          <input value={entry} inputMode="numeric" aria-invalid={parsedEntry === undefined} onChange={(e) => setEntry(e.target.value)} />
        </label>
      </div>
      <div className="form-actions">
        <DeleteButton t={t} disabled={busy} onConfirm={() => void run(() => propertyApi.adminRemove(p.id))} />
        {p.owner && (
          <button type="button" className="secondary" disabled={busy || parsedPrice === undefined} onClick={() => void run(() => propertyApi.adminReclaim(p.id, parsedPrice ?? null))}>
            {t('activity_ui__property_admin_reclaim')}
          </button>
        )}
        <button
          type="button"
          disabled={busy || parsedPrice === undefined || parsedEntry === undefined}
          onClick={() => void run(() => propertyApi.adminUpdate(p.id, { ...(parsedPrice === null ? { for_sale: false } : { price: parsedPrice }), entry_secs: parsedEntry ?? 0 }))}
        >
          {t('activity_ui__property_save')}
        </button>
      </div>
    </li>
  );
}
