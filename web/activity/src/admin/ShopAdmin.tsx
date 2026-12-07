import { useCallback, useEffect, useMemo, useState } from 'react';
import type { Translator } from '../i18n';
import { UsageBadge } from '../components/ItemCard';
import { SearchSelect } from '../components/SearchSelect';
import { shopAdminApi, type AdminShops, type Shop, type ShopAlert, type ShopEntry } from '../shop/api';
import { ItemFiltersBar } from '../shop/ItemFiltersBar';
import { explain, money, NO_FILTERS, priceInput, search, validShopName, type ItemFilters } from '../shop/model';
import { AdminWindowFrame, DeleteButton, errorKey, useServerData } from './AdminWindow';

/** Action d'écriture : message de résultat, vue relue (l'état du serveur fait foi). */
function useAdminAction(t: Translator, reload: () => Promise<void>) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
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
  return { busy, message, setMessage, run };
}

type CurrencyMode = 'rename' | 'existing' | 'new';
const CURRENCY_MODES: CurrencyMode[] = ['rename', 'existing', 'new'];
const CURRENCY_MODE_LABEL: Record<CurrencyMode, string> = {
  rename: 'activity_ui__currency_mode_rename',
  existing: 'activity_ui__currency_mode_existing',
  new: 'activity_ui__currency_mode_new',
};

/**
 * Monnaie de l'univers (réglages de l'univers et fenêtre des boutiques) : choisir un objet
 * existant ou un nom (l'objet est créé), renommer. Jamais supprimable une fois définie.
 */
export function CurrencySection({ t, data, busy, run }: {
  t: Translator;
  data: AdminShops;
  busy: boolean;
  run: (action: () => Promise<{ result: string }>, after?: () => void) => Promise<void>;
}) {
  const currency = data.currency;
  const [editing, setEditing] = useState(false);
  const [mode, setMode] = useState<CurrencyMode>(currency ? 'rename' : 'existing');
  const [itemId, setItemId] = useState('');
  const [name, setName] = useState('');
  const items = useMemo(() => data.items.filter((i) => i.item_id !== currency?.id).map((i) => ({ id: i.item_id, label: i.name })), [data.items, currency]);
  const open = () => {
    setMode(currency ? 'rename' : 'existing');
    setItemId('');
    setName(currency?.name ?? '');
    setEditing(true);
  };
  const pick = (m: CurrencyMode) => {
    setMode(m);
    setName(m === 'rename' ? currency?.name ?? '' : '');
  };
  const trimmed = name.trim();
  const ready = mode === 'existing' ? !!itemId : !!trimmed && !(mode === 'rename' && trimmed === currency?.name);
  const save = () =>
    run(
      () => (mode === 'rename' ? shopAdminApi.renameCurrency(trimmed) : shopAdminApi.setCurrency(mode === 'existing' ? { item_id: itemId } : { name: trimmed })),
      () => setEditing(false),
    );
  return (
    <section className="admin-section">
      <h3>{t('activity_ui__currency_section')}</h3>
      {currency ? (
        <p className="currency-current">
          <span>{t('activity_ui__currency_current')} <strong>{currency.name}</strong></span>
          {!editing && <button type="button" className="small secondary" onClick={open}>{t('activity_ui__currency_edit')}</button>}
        </p>
      ) : (
        <>
          <p className="trade-note">{t('activity_ui__currency_none')}</p>
          {!editing && <button type="button" className="small" onClick={open}>{t('activity_ui__currency_set')}</button>}
        </>
      )}
      {editing && (
        <form
          className="admin-form currency-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready && !busy) void save();
          }}
        >
          <div role="radiogroup" aria-label={t('activity_ui__currency_section')} className="currency-modes">
            {(currency ? CURRENCY_MODES : CURRENCY_MODES.slice(1)).map((m) => (
              <label key={m} className="checkbox">
                <input type="radio" name="currency-mode" checked={mode === m} onChange={() => pick(m)} />
                <span>{t(CURRENCY_MODE_LABEL[m], { name: currency?.name ?? '' })}</span>
              </label>
            ))}
          </div>
          {mode === 'existing' ? (
            <SearchSelect options={items} value={itemId} label={t('activity_ui__currency_pick')} placeholder={t('activity_ui__currency_pick')} empty={t('activity_ui__shop_no_match')} onChange={setItemId} />
          ) : (
            <input value={name} maxLength={100} placeholder={t('activity_ui__currency_new_name')} aria-label={t('activity_ui__currency_new_name')} onChange={(e) => setName(e.target.value)} />
          )}
          <div className="form-actions">
            <button type="button" className="secondary" disabled={busy} onClick={() => setEditing(false)}>{t('activity_ui__cancel')}</button>
            <button type="submit" disabled={busy || !ready}>{t('activity_ui__admin_save')}</button>
          </div>
        </form>
      )}
      <p className="muted small-text">{t('activity_ui__currency_help')}</p>
    </section>
  );
}

/** Monnaie seule, pour la fenêtre des réglages de l'univers. */
export function CurrencySettings({ t }: { t: Translator }) {
  const { data, error, reload } = useServerData(shopAdminApi.view);
  const { busy, message, run } = useAdminAction(t, reload);
  if (error) return <p className="travel-message" role="alert">{t(error)}</p>;
  if (!data) return null;
  return (
    <>
      <CurrencySection t={t} data={data} busy={busy} run={run} />
      {message && <p className="travel-message" role="status">{message}</p>}
    </>
  );
}

function AlertList({ t, alerts, currency }: { t: Translator; alerts: ShopAlert[]; currency: AdminShops['currency'] }) {
  if (alerts.length === 0) return null;
  return (
    <section className="admin-section shop-alerts" role="alert">
      <h3>⚠️ {t('activity_ui__shop_alerts')}</h3>
      <p className="muted small-text">{t('activity_ui__shop_alerts_help')}</p>
      <ul>
        {alerts.map((a, i) => (
          <li key={`${a.item_id}:${a.buy_shop_id}:${i}`}>
            {a.sell_shop
              ? t('activity_ui__shop_alert_shop', { item: a.item, buy_shop: a.buy_shop, buy: money(a.buy_price, currency), sell_shop: a.sell_shop, sell: money(a.sell_price, currency) })
              : t('activity_ui__shop_alert_value', { item: a.item, buy_shop: a.buy_shop, buy: money(a.buy_price, currency), sell: money(a.sell_price, currency) })}
          </li>
        ))}
      </ul>
    </section>
  );
}

/** Saisie en cours d'un article ; un champ absent vaut l'état enregistré. */
type EntryDraft = Partial<Record<'buy' | 'sell' | 'stock', string>>;

/** Champs affichés d'un article, valeurs lues, et s'il y a quelque chose à enregistrer. */
function entryState(entry: ShopEntry, draft: EntryDraft | undefined) {
  const buy = draft?.buy ?? entry.buy_override?.toString() ?? '';
  const sell = draft?.sell ?? entry.sell_override?.toString() ?? '';
  const stock = draft?.stock ?? entry.stock?.toString() ?? '';
  const [b, s, st] = [priceInput(buy), priceInput(sell), priceInput(stock)];
  return {
    buy, sell, stock, b, s, st,
    invalid: b === undefined || s === undefined || st === undefined,
    dirty: (b ?? null) !== entry.buy_override || (s ?? null) !== entry.sell_override || (st ?? null) !== entry.stock,
  };
}

/** Ligne du rayon : prix d'achat, de rachat (vides : la valeur) et stock (vide : illimité). */
function EntryRow({ t, entry, draft, currency, busy, onDraft, onRemove }: {
  t: Translator;
  entry: ShopEntry;
  draft: EntryDraft | undefined;
  currency: AdminShops['currency'];
  busy: boolean;
  onDraft: (patch: EntryDraft) => void;
  onRemove: () => void;
}) {
  const e = entryState(entry, draft);
  return (
    <li className="shop-admin-entry">
      <span className="name">{entry.name}</span>
      <span className="muted">{t('activity_ui__shop_value')} {money(entry.value, currency)}</span>
      <div className="fields">
        <label>
          {t('activity_ui__shop_buy_price')}
          <input type="text" inputMode="numeric" value={e.buy} placeholder={String(entry.value)} aria-invalid={e.b === undefined} onChange={(x) => onDraft({ buy: x.target.value })} />
        </label>
        <label>
          {t('activity_ui__shop_sell_price')}
          <input type="text" inputMode="numeric" value={e.sell} placeholder={String(entry.value)} aria-invalid={e.s === undefined} onChange={(x) => onDraft({ sell: x.target.value })} />
        </label>
        <label>
          {t('activity_ui__shop_stock')}
          <input type="text" inputMode="numeric" value={e.stock} placeholder="∞" aria-invalid={e.st === undefined} onChange={(x) => onDraft({ stock: x.target.value })} />
        </label>
        <button type="button" className="secondary" disabled={busy} onClick={onRemove}>{t('activity_ui__shop_remove_entry')}</button>
      </div>
    </li>
  );
}

function ShopEditor({ t, data, shop, busy, run, onBack }: {
  t: Translator;
  data: AdminShops;
  shop: Shop;
  busy: boolean;
  run: (action: () => Promise<{ result: string }>, after?: () => void) => Promise<void>;
  onBack: () => void;
}) {
  const [name, setName] = useState(shop.name);
  const [drafts, setDrafts] = useState<Record<string, EntryDraft>>({});
  const [filters, setFilters] = useState<ItemFilters>(NO_FILTERS);
  const states = shop.entries.map((entry) => ({ entry, ...entryState(entry, drafts[entry.item_id]) }));
  const changed = states.filter((e) => e.dirty);
  const renamed = name.trim() !== shop.name;
  const nameOk = !renamed || validShopName(name);
  const canSave = (renamed || changed.length > 0) && nameOk && !states.some((e) => e.invalid);
  const forget = (itemId: string) => setDrafts(({ [itemId]: _, ...rest }) => rest);
  // Un seul bouton : le nom puis chaque article modifié. Après un échec, la vue est relue et ce qui
  // n'est pas enregistré reste dans les champs.
  const save = () =>
    run(
      async () => {
        let last = { result: '' };
        if (renamed) last = await shopAdminApi.rename(shop.id, name.trim());
        for (const e of changed) last = await shopAdminApi.setEntry(shop.id, e.entry.item_id, { buy_price: e.b ?? null, sell_price: e.s ?? null, stock: e.st ?? null });
        return last;
      },
      () => setDrafts({}),
    );
  const inShop = useMemo(() => new Set(shop.entries.map((e) => e.item_id)), [shop]);
  const candidates = useMemo(() => search(data.items.filter((i) => !inShop.has(i.item_id)), filters, (i) => i.value).slice(0, 50), [data.items, inShop, filters]);
  const alerts = data.alerts.filter((a) => a.buy_shop_id === shop.id || a.sell_shop_id === shop.id);
  return (
    <div className="admin-form">
      <div className="row">
        <button type="button" className="secondary small" onClick={onBack}>← {t('activity_ui__back')}</button>
        <h3 className="form-title">{shop.name} · <span className="muted">{shop.place_name}</span></h3>
      </div>
      <label>
        {t('activity_ui__admin_name')}
        <input value={name} maxLength={50} aria-invalid={!nameOk} onChange={(e) => setName(e.target.value)} />
      </label>
      {!nameOk && <p className="muted small-text" role="alert">{explain(t, 'shop__invalid_name')}</p>}
      <AlertList t={t} alerts={alerts} currency={data.currency} />
      <section className="admin-section">
        <h3>{t('activity_ui__shop_shelves')}</h3>
        {shop.entries.length === 0 ? (
          <p className="muted">{t('activity_ui__shop_empty')}</p>
        ) : (
          <ul className="admin-list shop-admin-entries">
            {shop.entries.map((e) => (
              <EntryRow
                key={e.item_id}
                t={t}
                entry={e}
                draft={drafts[e.item_id]}
                currency={data.currency}
                busy={busy}
                onDraft={(patch) => setDrafts((d) => ({ ...d, [e.item_id]: { ...d[e.item_id], ...patch } }))}
                onRemove={() => void run(() => shopAdminApi.removeEntry(shop.id, e.item_id), () => forget(e.item_id))}
              />
            ))}
          </ul>
        )}
      </section>
      <section className="admin-section">
        <h3>{t('activity_ui__shop_add_items')}</h3>
        <ItemFiltersBar t={t} filters={filters} stats={data.stats} priceLabel={t('activity_ui__shop_value')} onChange={setFilters} />
        {candidates.length === 0 ? (
          <p className="muted">{t('activity_ui__shop_no_match')}</p>
        ) : (
          <ul className="admin-list">
            {candidates.map((i) => (
              <li key={i.item_id} className="shop-candidate">
                <span className="name">{i.name}</span>
                <UsageBadge usage={i.usage} t={t} />
                <span className="muted">{money(i.value, data.currency)}</span>
                {i.stats.length > 0 && <span className="muted">✨ {i.stats.join(', ')}</span>}
                <button type="button" className="small" disabled={busy} onClick={() => void run(() => shopAdminApi.setEntry(shop.id, i.item_id, { buy_price: null, sell_price: null, stock: null }))}>
                  {t('activity_ui__shop_add')}
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
      <div className="form-actions shop-save-bar">
        <DeleteButton t={t} disabled={busy} onConfirm={() => void run(() => shopAdminApi.remove(shop.id), onBack)} />
        <button type="button" disabled={busy || !canSave} onClick={() => void save()}>{t('activity_ui__admin_save')}</button>
      </div>
    </div>
  );
}

/**
 * Adminshops (mode admin, `docs/activity/SHOP_SPEC.md`) : monnaie, alertes d'enrichissement,
 * boutiques par lieu, rayon (prix, stock) et recherche d'objets à mettre en vente. Un modérateur
 * consulte ; le serveur refuse toute écriture qui n'est pas d'un administrateur.
 */
export function ShopAdmin({ t, onClose }: { t: Translator; onClose: () => void }) {
  const { data, error, reload } = useServerData(shopAdminApi.view);
  const { busy, message, run } = useAdminAction(t, reload);
  const [selected, setSelected] = useState<string | null>(null);
  const [placeId, setPlaceId] = useState('');
  const [name, setName] = useState('');
  const [currencyName, setCurrencyName] = useState('');
  const [creating, setCreating] = useState(false);
  // Boutique tout juste créée : ouverte dès que la vue relue la contient.
  const [pendingOpen, setPendingOpen] = useState<{ placeId: string; name: string } | null>(null);
  useEffect(() => {
    if (!pendingOpen || !data) return;
    const created = data.shops.find((s) => s.place_id === pendingOpen.placeId && s.name === pendingOpen.name);
    if (created) {
      setSelected(created.id);
      setPendingOpen(null);
    }
  }, [data, pendingOpen]);
  const placeOptions = useMemo(() => (data?.places ?? []).map((p) => ({ id: p.id, label: p.name })), [data]);
  const shop = data?.shops.find((s) => s.id === selected) ?? null;
  const needsCurrency = !!data && !data.currency;
  const canCreate = !!placeId && validShopName(name) && (!needsCurrency || !!currencyName.trim());

  return (
    <AdminWindowFrame t={t} title={t('activity_ui__shop_admin_title')} className="editor-window shop-admin-window" onClose={onClose}>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {message && <p className="travel-message" role="status">{message}</p>}
      {data && shop && <ShopEditor key={shop.id} t={t} data={data} shop={shop} busy={busy} run={run} onBack={() => setSelected(null)} />}
      {data && !shop && (
        <>
          <CurrencySection t={t} data={data} busy={busy} run={run} />
          <AlertList t={t} alerts={data.alerts} currency={data.currency} />
          <section className="admin-section">
            <div className="shop-list-header">
              <h3>{t('activity_ui__shop_list')}</h3>
              {!creating && (
                <button type="button" className="small" onClick={() => setCreating(true)}>+ {t('activity_ui__shop_new')}</button>
              )}
            </div>
            {creating && (
              <form
                className="shop-create"
                onSubmit={(e) => {
                  e.preventDefault();
                  if (!canCreate) return;
                  const wanted = name.trim();
                  void run(
                    () => shopAdminApi.create(placeId, wanted, needsCurrency ? { name: currencyName.trim() } : null),
                    () => {
                      setCreating(false);
                      setName('');
                      setCurrencyName('');
                      setPlaceId('');
                      setPendingOpen({ placeId, name: wanted });
                    },
                  );
                }}
              >
                <label>
                  {t('activity_ui__shop_place_label')}
                  <SearchSelect
                    options={placeOptions}
                    value={placeId}
                    label={t('activity_ui__shop_place_label')}
                    placeholder={t('activity_ui__shop_place_search')}
                    empty={t('activity_ui__shop_place_none')}
                    onChange={setPlaceId}
                  />
                </label>
                <label>
                  {t('activity_ui__admin_name')}
                  <input value={name} maxLength={50} onChange={(e) => setName(e.target.value)} aria-invalid={!!name && !validShopName(name)} />
                </label>
                {needsCurrency && (
                  <label>
                    {t('activity_ui__shop_currency_required')}
                    <input value={currencyName} maxLength={100} placeholder={t('activity_ui__currency_create')} onChange={(e) => setCurrencyName(e.target.value)} />
                  </label>
                )}
                <div className="row">
                  <button type="submit" disabled={busy || !canCreate}>{t('activity_ui__shop_create')}</button>
                  <button type="button" className="secondary" onClick={() => setCreating(false)}>{t('activity_ui__cancel')}</button>
                </div>
              </form>
            )}
            {data.shops.length === 0 ? (
              !creating && <p className="muted">{t('activity_ui__shop_none')}</p>
            ) : (
              <ul className="admin-list">
                {data.shops.map((s) => (
                  <li key={s.id}>
                    <button type="button" className="admin-row" onClick={() => setSelected(s.id)}>
                      <span className="name">{s.name}</span>
                      <span className="muted">{s.place_name}</span>
                      <span className="muted">{t('activity_ui__shop_entry_count', { count: s.entries.length })}</span>
                    </button>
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
