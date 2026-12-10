import type { ItemUsage } from '../api';
import type { Translator } from '../i18n';
import { USAGE_KEY } from '../components/ItemCard';
import { NO_FILTERS, hasFilters, type ItemFilters } from './model';

const USAGES: ItemUsage[] = ['consumable', 'usable', 'placeable', 'wearable', 'none'];

/**
 * Filtres de recherche d'objets (nom, effet, usage, prix ou valeur min / max), communs à la
 * boutique du joueur et au rayon de l'admin. `priceLabel` : « Prix » ou « Valeur ».
 */
export function ItemFiltersBar({ t, filters, stats, priceLabel, onChange }: {
  t: Translator;
  filters: ItemFilters;
  stats: string[];
  priceLabel: string;
  onChange: (f: ItemFilters) => void;
}) {
  const set = <K extends keyof ItemFilters>(k: K, v: ItemFilters[K]) => onChange({ ...filters, [k]: v });
  return (
    <div className="shop-filters" role="search">
      <input type="search" placeholder={t('activity_ui__shop_search_name')} aria-label={t('activity_ui__shop_search_name')} value={filters.name} onChange={(e) => set('name', e.target.value)} />
      <select aria-label={t('activity_ui__shop_filter_effect')} value={filters.stat} onChange={(e) => set('stat', e.target.value)}>
        <option value="">{t('activity_ui__shop_filter_effect_any')}</option>
        {stats.map((s) => <option key={s} value={s}>{s}</option>)}
      </select>
      <select aria-label={t('activity_ui__admin_usage')} value={filters.usage} onChange={(e) => set('usage', e.target.value as ItemUsage | '')}>
        <option value="">{t('activity_ui__shop_filter_usage_any')}</option>
        {USAGES.map((u) => <option key={u} value={u}>{t(USAGE_KEY[u])}</option>)}
      </select>
      <span className="shop-range">
        <input type="text" inputMode="numeric" placeholder={`${priceLabel} min`} aria-label={`${priceLabel} min`} value={filters.min} onChange={(e) => set('min', e.target.value)} />
        <span aria-hidden="true">–</span>
        <input type="text" inputMode="numeric" placeholder={`${priceLabel} max`} aria-label={`${priceLabel} max`} value={filters.max} onChange={(e) => set('max', e.target.value)} />
      </span>
      {hasFilters(filters) && (
        <button type="button" className="secondary small" onClick={() => onChange(NO_FILTERS)}>{t('activity_ui__shop_filters_clear')}</button>
      )}
    </div>
  );
}
