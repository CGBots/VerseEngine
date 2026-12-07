import { useCallback, useEffect, useMemo, useState } from 'react';
import type { Translator } from '../i18n';
import { EffectList, UsageBadge } from '../components/ItemCard';
import { AdminWindowFrame, errorKey } from '../admin/AdminWindow';
import { shopApi, type PlayerShops, type ShopEntry } from './api';
import { ItemFiltersBar } from './ItemFiltersBar';
import { explain, maxBuy, maxSell, money, NO_FILTERS, quantityInput, search, type ItemFilters } from './model';

/**
 * Boutiques du lieu (joueur, `docs/activity/SHOP_SPEC.md`) : un onglet par adminshop, recherche
 * et filtres, achat et revente avec quantité. Le prix envoyé est celui affiché : s'il a changé,
 * le serveur refuse et la liste est relue. `refreshKey` change quand le serveur annonce une
 * modification (rayon, stock, inventaire).
 */
export function ShopWindow({ t, refreshKey, onDeal, onClose }: { t: Translator; refreshKey: number; onDeal: () => void; onClose: () => void }) {
  const [data, setData] = useState<PlayerShops | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [shopId, setShopId] = useState<string | null>(null);
  const [filters, setFilters] = useState<ItemFilters>(NO_FILTERS);
  const [quantities, setQuantities] = useState<Record<string, string>>({});
  // Articles dépliés (description complète et détail des effets).
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const toggleOpen = (id: string) =>
    setOpen((cur) => {
      const next = new Set(cur);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setData(await shopApi.state());
      setError(null);
    } catch (e) {
      setError(errorKey(e));
    }
  }, []);
  useEffect(() => {
    void load();
  }, [load, refreshKey]);

  const shop = data?.shops.find((s) => s.id === shopId) ?? data?.shops[0] ?? null;
  const entries = useMemo(() => (shop ? search(shop.entries, filters, (e) => e.buy_price) : []), [shop, filters]);
  const currency = data?.currency ?? null;

  const deal = async (entry: ShopEntry, side: 'buy' | 'sell') => {
    if (!shop) return;
    const quantity = quantityInput(quantities[entry.item_id] ?? '1');
    if (quantity === null) {
      setMessage(t('shop__invalid_quantity.message'));
      return;
    }
    setBusy(true);
    setMessage(null);
    try {
      const price = side === 'buy' ? entry.buy_price : entry.sell_price;
      const r = side === 'buy' ? await shopApi.buy(shop.id, entry.item_id, quantity, price) : await shopApi.sell(shop.id, entry.item_id, quantity, price);
      setData(r.shops);
      setMessage(t(side === 'buy' ? 'activity_ui__shop_bought' : 'activity_ui__shop_sold', {
        quantity: r.quantity, item: r.item, total: money(r.total, currency), balance: money(r.balance, currency),
      }));
      onDeal();
    } catch (e) {
      setMessage(explain(t, errorKey(e)));
      void load();
    } finally {
      setBusy(false);
    }
  };

  return (
    <AdminWindowFrame t={t} title={data?.place ? t('activity_ui__shop_title_at', { place: data.place }) : t('activity_ui__shop_title')} className="shop-window" onClose={onClose}>
      {data && (
        <p className="shop-purse" aria-live="polite">
          <span>{t('activity_ui__shop_balance')}</span>
          <strong>{currency ? money(data.balance, currency) : t('activity_ui__shop_no_currency')}</strong>
        </p>
      )}
      {error && <p className="travel-message" role="alert">{explain(t, error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {data && !data.place && <p className="muted">{t('shop__not_at_place.message')}</p>}
      {data?.place && data.shops.length === 0 && <p className="muted">{t('shop__none_here.message')}</p>}
      {data && shop && (
        <>
          <div className="shop-header">
            {data.shops.length > 1 && (
              <div className="shop-tabs" role="tablist" aria-label={t('activity_ui__shop_list')}>
                {data.shops.map((s) => (
                  <button key={s.id} type="button" role="tab" aria-selected={s.id === shop.id} className={`small${s.id === shop.id ? '' : ' secondary'}`} onClick={() => setShopId(s.id)}>
                    {s.name}
                  </button>
                ))}
              </div>
            )}
          </div>
          {data.shops.length === 1 && <h3 className="shop-name">{shop.name}</h3>}
          <ItemFiltersBar t={t} filters={filters} stats={data.stats} priceLabel={t('activity_ui__shop_price')} onChange={setFilters} />
          {message && <p className="travel-message" role="status">{message}</p>}
          {shop.entries.length === 0 ? (
            <p className="muted">{t('activity_ui__shop_empty')}</p>
          ) : entries.length === 0 ? (
            <p className="muted">{t('activity_ui__shop_no_match')}</p>
          ) : (
            <ul className="shop-entries">
              {entries.map((e) => {
                const qty = quantities[e.item_id] ?? '1';
                const n = quantityInput(qty);
                const buyMax = maxBuy(e.buy_price, e.stock, data.balance);
                const sellMax = maxSell(e.held);
                const setQty = (v: number) => setQuantities((q) => ({ ...q, [e.item_id]: String(v) }));
                return (
                  <li key={e.item_id} className={`shop-entry${open.has(e.item_id) ? ' open' : ''}`}>
                    {e.image && <img src={e.image} alt="" width={40} height={40} />}
                    <div className="shop-entry-main">
                      <span className="shop-entry-title">
                        <span className="name">{e.name}</span>
                        {(e.description || e.effects.length > 0) && (
                          <button
                            type="button"
                            className={`icon-button fold-toggle${open.has(e.item_id) ? ' open' : ''}`}
                            aria-expanded={open.has(e.item_id)}
                            aria-controls={`shop-details-${e.item_id}`}
                            aria-label={t(open.has(e.item_id) ? 'activity_ui__shop_details_less' : 'activity_ui__shop_details_more')}
                            title={t(open.has(e.item_id) ? 'activity_ui__shop_details_less' : 'activity_ui__shop_details_more')}
                            onClick={() => toggleOpen(e.item_id)}
                          >
                            <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
                              <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
                            </svg>
                          </button>
                        )}
                      </span>
                      <span className="shop-entry-meta">
                        <UsageBadge usage={e.usage} t={t} />
                        {!open.has(e.item_id) && e.stats.length > 0 && <span className="muted">✨ {e.stats.join(', ')}</span>}
                        {e.held > 0 && <span className="muted">{t('activity_ui__shop_held', { count: e.held })}</span>}
                      </span>
                      <div id={`shop-details-${e.item_id}`} className="shop-entry-details">
                        {e.description && <span className="muted shop-entry-description">{e.description}</span>}
                        {open.has(e.item_id) && (e.effects.length > 0 ? <EffectList effects={e.effects} /> : <span className="muted">{t('activity_ui__shop_no_effect')}</span>)}
                      </div>
                    </div>
                    <div className="shop-entry-deal">
                      <span className="shop-prices">
                        <span>{t('activity_ui__shop_buy_price')} <strong>{money(e.buy_price, currency)}</strong></span>
                        <span>{t('activity_ui__shop_sell_price')} <strong>{money(e.sell_price, currency)}</strong></span>
                        <span className="muted">{t('activity_ui__shop_stock')} {e.stock ?? '∞'}</span>
                      </span>
                      <span className="row">
                        <input
                          className="shop-qty"
                          type="text"
                          inputMode="numeric"
                          aria-label={t('activity_ui__shop_quantity')}
                          value={qty}
                          aria-invalid={n === null}
                          onChange={(ev) => setQuantities((q) => ({ ...q, [e.item_id]: ev.target.value }))}
                        />
                        <button type="button" className="small" disabled={busy || n === null || n > buyMax || !currency} onClick={() => void deal(e, 'buy')}>
                          {t('activity_ui__shop_buy')}
                        </button>
                        <button type="button" className="small secondary" disabled={busy || n === null || n > sellMax || !currency} onClick={() => void deal(e, 'sell')}>
                          {t('activity_ui__shop_sell')}
                        </button>
                      </span>
                      <span className="shop-max">
                        <button type="button" className="link" disabled={buyMax === 0} title={t('activity_ui__shop_use_max')} onClick={() => setQty(buyMax)}>
                          {t('activity_ui__shop_buy_max', { count: buyMax })}
                        </button>
                        <button type="button" className="link" disabled={sellMax === 0} title={t('activity_ui__shop_use_max')} onClick={() => setQty(sellMax)}>
                          {t('activity_ui__shop_sell_max', { count: sellMax })}
                        </button>
                      </span>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </AdminWindowFrame>
  );
}
