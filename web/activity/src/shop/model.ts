import type { ItemUsage } from '../api';
import { fold } from '../admin/adminModel';
import type { ShopItem } from './api';

/**
 * Recherche d'objets (même logique que `src/shop/search.rs`) : nom (sans casse ni accents),
 * effet sur une statistique, usage, bornes de prix ou de valeur. Champs vides : pas de filtre.
 */
export interface ItemFilters {
  name: string;
  /** Nom de statistique, `''` : toutes. */
  stat: string;
  usage: ItemUsage | '';
  min: string;
  max: string;
}

export const NO_FILTERS: ItemFilters = { name: '', stat: '', usage: '', min: '', max: '' };

/** Entier positif saisi, `null` si vide ou invalide (filtre ignoré). */
export function bound(raw: string): number | null {
  const s = raw.trim();
  if (!/^\d{1,10}$/.test(s)) return null;
  return Number(s);
}

export function hasFilters(f: ItemFilters): boolean {
  return !!(f.name.trim() || f.stat || f.usage || bound(f.min) !== null || bound(f.max) !== null);
}

/** `price` : prix d'achat (joueur) ou valeur (admin). */
export function matches(item: ShopItem, price: number, f: ItemFilters): boolean {
  const name = fold(f.name);
  if (name && !fold(item.name).includes(name)) return false;
  if (f.stat && !item.stats.includes(f.stat)) return false;
  if (f.usage && item.usage !== f.usage) return false;
  const min = bound(f.min);
  const max = bound(f.max);
  if (min !== null && price < min) return false;
  if (max !== null && price > max) return false;
  return true;
}

export function search<T extends ShopItem>(items: T[], f: ItemFilters, price: (x: T) => number): T[] {
  return items.filter((x) => matches(x, price(x), f));
}

/** Prix saisi par l'admin : vide → `null` (suit la valeur), sinon entier 0..1e9 ; `undefined` si invalide. */
export function priceInput(raw: string): number | null | undefined {
  const s = raw.trim();
  if (!s) return null;
  if (!/^\d{1,10}$/.test(s)) return undefined;
  const n = Number(s);
  return n <= 1_000_000_000 ? n : undefined;
}

/** Quantité d'achat ou de revente : entier 1..1000, sinon `null`. */
export function quantityInput(raw: string): number | null {
  const s = raw.trim();
  if (!/^\d{1,4}$/.test(s)) return null;
  const n = Number(s);
  return n >= 1 && n <= 1000 ? n : null;
}

/** Montant avec le nom de la monnaie. */
export function money(amount: number, currency: { name: string } | null): string {
  return currency ? `${amount} ${currency.name}` : String(amount);
}

/** Nom de shop : mêmes caractères qu'un nom d'objet, 50 au plus. */
export function validShopName(name: string): boolean {
  const n = name.trim();
  return n.length > 0 && n.length <= 50 && /^[A-Za-z0-9_ -]+$/.test(n);
}

/** Message d'une erreur du serveur : l'attribut `.message` de la clé s'il existe, sinon la clé. */
export function explain(t: (key: string) => string, key: string): string {
  const detailed = t(`${key}.message`);
  return detailed === `${key}.message` ? t(key) : detailed;
}

/** Exemplaires achetés ou revendus en une fois, au plus (règle du serveur). */
export const MAX_QUANTITY = 1000;

/**
 * Exemplaires que le joueur peut acheter : limités par sa bourse, le stock (s'il est limité) et
 * la règle des 1000 par achat. Gratuit : seulement le stock et la règle.
 */
export function maxBuy(price: number, stock: number | null, balance: number): number {
  const byMoney = price > 0 ? Math.floor(balance / price) : MAX_QUANTITY;
  return Math.max(0, Math.min(byMoney, stock ?? MAX_QUANTITY, MAX_QUANTITY));
}

/** Exemplaires que le joueur peut revendre : ceux qu'il a, 1000 au plus par vente. */
export function maxSell(held: number): number {
  return Math.max(0, Math.min(held, MAX_QUANTITY));
}
