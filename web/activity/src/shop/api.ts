import { api, type ItemCard, type ItemUsage } from '../api';

/** Contrat de l'API des adminshops (`docs/activity/SHOP_SPEC.md`, `src/activity/shop_api.rs`). */
export interface Currency {
  id: string;
  name: string;
}

/** Objet tel que la recherche le voit (nom, usage, statistiques touchées, valeur). */
export interface ShopItem {
  item_id: string;
  name: string;
  usage: ItemUsage;
  description: string | null;
  image: string | null;
  /** Noms des statistiques sur lesquelles l'objet agit (filtre « effet »). */
  stats: string[];
  /** Détail des effets (valeur et type), comme les cartes d'inventaire. */
  effects: ItemCard['effects'];
  value: number;
}

export interface ShopEntry extends ShopItem {
  /** Prix payé par le joueur. */
  buy_price: number;
  /** Prix payé au joueur qui revend. */
  sell_price: number;
  /** Prix réglés à la main (sinon : la valeur de l'objet). */
  buy_override: number | null;
  sell_override: number | null;
  /** `null` : illimité. */
  stock: number | null;
  /** Exemplaires détenus (vue joueur). */
  held: number;
}

export interface Shop {
  id: string;
  name: string;
  place_id: string;
  place_name: string;
  entries: ShopEntry[];
}

export interface PlayerShops {
  /** Lieu où le joueur est arrêté (`null` en voyage). */
  place: string | null;
  currency: Currency | null;
  balance: number;
  shops: Shop[];
  stats: string[];
  server_time: number;
}

export interface Deal {
  item: string;
  quantity: number;
  total: number;
  balance: number;
  shops: PlayerShops;
}

export interface ShopAlert {
  item_id: string;
  item: string;
  buy_shop_id: string;
  buy_shop: string;
  buy_price: number;
  /** `null` : la valeur de l'objet. */
  sell_shop_id: string | null;
  sell_shop: string | null;
  sell_price: number;
}

export interface AdminShops {
  currency: Currency | null;
  shops: Shop[];
  alerts: ShopAlert[];
  /** Objets de l'univers, sans la monnaie. */
  items: ShopItem[];
  stats: string[];
  places: { id: string; name: string }[];
  server_time: number;
}

export interface AdminResult {
  result: string;
  view: AdminShops;
}

/** Monnaie : un objet existant, ou un nom (objet de ce nom, créé s'il n'existe pas). */
export type CurrencyInput = { item_id: string } | { name: string };

export interface EntryBody {
  buy_price: number | null;
  sell_price: number | null;
  stock: number | null;
}

const send = <T>(method: string, path: string, body?: unknown) =>
  api<T>(path, { method, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
const id = encodeURIComponent;

export const shopApi = {
  state: () => api<PlayerShops>('/shops'),
  buy: (shop: string, itemId: string, quantity: number, expectedPrice: number) =>
    send<Deal>('POST', `/shops/${id(shop)}/buy`, { item_id: itemId, quantity, expected_price: expectedPrice }),
  sell: (shop: string, itemId: string, quantity: number, expectedPrice: number) =>
    send<Deal>('POST', `/shops/${id(shop)}/sell`, { item_id: itemId, quantity, expected_price: expectedPrice }),
};

export const shopAdminApi = {
  view: () => api<AdminShops>('/admin/shops'),
  create: (placeId: string, name: string, currency: CurrencyInput | null) =>
    send<AdminResult>('POST', '/admin/shops', { place_id: placeId, name, ...(currency ? { currency } : {}) }),
  rename: (shop: string, name: string) => send<AdminResult>('PUT', `/admin/shops/${id(shop)}`, { name }),
  remove: (shop: string) => send<AdminResult>('DELETE', `/admin/shops/${id(shop)}`),
  setEntry: (shop: string, itemId: string, body: EntryBody) =>
    send<AdminResult & { alerts: ShopAlert[] }>('PUT', `/admin/shops/${id(shop)}/entries/${id(itemId)}`, body),
  removeEntry: (shop: string, itemId: string) => send<AdminResult>('DELETE', `/admin/shops/${id(shop)}/entries/${id(itemId)}`),
  setCurrency: (currency: CurrencyInput) => send<AdminResult>('PUT', '/admin/currency', currency),
  renameCurrency: (name: string) => send<AdminResult>('PUT', '/admin/currency/name', { name }),
};
