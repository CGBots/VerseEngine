import { useState } from 'react';
import { CollapseButton } from './WindowCollapse';
import type { InventoryView, ItemTarget, Salon } from '../api';
import { Countdown } from './Countdown';
import type { Translator } from '../i18n';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';
import { ItemCardView } from './ItemCard';

interface Props {
  t: Translator;
  inventory: InventoryView | null;
  /** Consommer un objet (effets appliqués tout de suite) ; renvoie le message à afficher. */
  onUse: (itemId: string, salon: string | null) => Promise<string>;
  /** Utiliser un objet sur quelqu'un (`target` : identifiant Discord) ou sur soi / le lieu. */
  onApply?: (itemId: string, target: string | null, salon: string | null) => Promise<string>;
  /** Personnes au même endroit (cibles possibles). */
  loadTargets?: () => Promise<ItemTarget[]>;
  /** Salons du lieu, pour un objet qui agit sur un salon choisi. */
  loadSalons?: () => Promise<Salon[]>;
  /** Utiliser un objet est refusé pendant un échange ouvert. */
  canUse?: boolean;
  onClose: () => void;
}

/** Inventaire du joueur, consultable à tout moment, même en voyage, en craft ou en farm. Un clic
 *  sur un objet consommable propose de l'utiliser : ses effets s'appliquent aussitôt (la vitesse
 *  d'un groupe en route est recalculée par le serveur). */
export function InventoryWindow({ t, inventory, onUse, onApply, loadTargets, loadSalons, canUse = true, onClose }: Props) {
  const [selected, setSelected] = useState<string | null>(null);
  /** Objet en préparation : utilisé sur quelqu'un (`apply`) ou consommé (`use`), avec ses choix
   *  (cible, salon) ; listes à `null` pendant leur lecture. */
  const [aiming, setAiming] = useState<{ id: string; mode: 'apply' | 'use'; salon: boolean } | null>(null);
  const [targets, setTargets] = useState<ItemTarget[] | null>(null);
  const [target, setTarget] = useState('');
  const [salons, setSalons] = useState<Salon[] | null>(null);
  const [salon, setSalon] = useState('');
  const aim = async (itemId: string, mode: 'apply' | 'use', needsSalon: boolean) => {
    if (aiming?.id === itemId && aiming.mode === mode) return setAiming(null);
    setAiming({ id: itemId, mode, salon: needsSalon });
    setTarget('');
    setSalon('');
    setTargets(mode === 'apply' ? null : []);
    setSalons(needsSalon ? null : []);
    const [people, rooms] = await Promise.all([
      mode === 'apply' && loadTargets ? loadTargets().catch(() => []) : Promise.resolve([]),
      needsSalon && loadSalons ? loadSalons().catch(() => []) : Promise.resolve([]),
    ]);
    setTargets(people);
    setSalons(rooms);
    if (rooms.length) setSalon(rooms[0].id);
  };
  const confirm = async () => {
    if (!aiming) return;
    setBusy(true);
    setMessage(null);
    try {
      const room = aiming.salon ? salon || null : null;
      if (aiming.mode === 'apply') {
        if (onApply) setMessage(await onApply(aiming.id, target || null, room));
      } else setMessage(await onUse(aiming.id, room));
      setAiming(null);
    } finally {
      setBusy(false);
    }
  };
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const use = async (itemId: string) => {
    setBusy(true);
    setMessage(null);
    try {
      setMessage(await onUse(itemId, null));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div ref={movable('inventory')} className="inventory-window floating-window" role="dialog" aria-label={t('activity_ui__inventory')}>
      <header className="window-header">
        <h2>
          {t('activity_ui__inventory')}
          {inventory && <span className="muted"> · {inventory.items.length}</span>}
        </h2>
        <CollapseButton t={t} />
        <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
          <CloseIcon size={18} />
        </button>
      </header>
      {inventory?.purse && (
        <p className="shop-purse" aria-live="polite">
          <span>{t('activity_ui__shop_balance')}</span>
          <strong>{inventory.purse.amount} {inventory.purse.name}</strong>
        </p>
      )}
      {message && <p className="action-message" role="status">{message}</p>}
      {!inventory ? (
        <p className="muted">{t('activity_ui__loading')}</p>
      ) : inventory.items.length === 0 ? (
        <p className="muted">{t('activity_ui__inventory_empty')}</p>
      ) : (
        <ul className="item-cards">
          {inventory.items.map((item) => {
            const key = item.inventory_id || item.item_id;
            const action = inventory.actions?.find((a) => a.item_id === item.item_id);
            return (
              <ItemCardView
                key={key}
                item={item}
                t={t}
                selected={selected === key}
                onSelect={() => setSelected(selected === key ? null : key)}
                action={
                  <div className="item-actions">
                    {action && onApply && (
                      <button
                        type="button"
                        className={aiming?.id === item.item_id && aiming.mode === 'apply' ? 'secondary' : undefined}
                        disabled={busy || !canUse || !!action.cooldown_until}
                        aria-expanded={aiming?.id === item.item_id && aiming.mode === 'apply'}
                        onClick={(e) => {
                          e.stopPropagation();
                          void aim(item.item_id, 'apply', !!action.needs_salon);
                        }}
                      >
                        {action.cooldown_until ? (
                          <>
                            {t('activity_ui__item_cooldown')} <Countdown until={action.cooldown_until} />
                          </>
                        ) : (
                          t('activity_ui__item_apply')
                        )}
                      </button>
                    )}
                    {item.usage === 'consumable' ? (
                      <button
                        type="button"
                        disabled={busy || !canUse}
                        aria-expanded={item.needs_salon ? aiming?.id === item.item_id && aiming.mode === 'use' : undefined}
                        onClick={(e) => {
                          e.stopPropagation();
                          // Effet sur un salon choisi : le salon se choisit avant de consommer.
                          if (item.needs_salon) void aim(item.item_id, 'use', true);
                          else void use(item.item_id);
                        }}
                      >
                        {t('activity_ui__item_use')}
                      </button>
                    ) : action && onApply ? null : (
                      <span className="muted">{t('activity_ui__item_not_usable')}</span>
                    )}
                    {aiming?.id === item.item_id && (
                      <div className="item-aim" onClick={(e) => e.stopPropagation()}>
                        {aiming.mode === 'apply' && (
                          <label>
                            {t('activity_ui__item_target')}
                            <select value={target} disabled={targets === null} onChange={(e) => setTarget(e.target.value)}>
                              <option value="">{t('activity_ui__item_target_self')}</option>
                              {(targets ?? []).map((p) => (
                                <option key={p.user_id} value={p.user_id}>
                                  {p.name}
                                </option>
                              ))}
                            </select>
                          </label>
                        )}
                        {aiming.salon && (
                          <label>
                            {t('activity_ui__item_salon')}
                            {salons !== null && salons.length === 0 ? (
                              <span className="muted">{t('activity_ui__item_no_salon')}</span>
                            ) : (
                              <select value={salon} disabled={salons === null} onChange={(e) => setSalon(e.target.value)}>
                                {(salons ?? []).map((c) => (
                                  <option key={c.id} value={c.id}>
                                    #{c.name}
                                  </option>
                                ))}
                              </select>
                            )}
                          </label>
                        )}
                        <button
                          type="button"
                          disabled={busy || targets === null || salons === null || (aiming.salon && salons.length > 0 && !salon)}
                          onClick={() => void confirm()}
                        >
                          {aiming.mode === 'use'
                            ? t('activity_ui__item_use')
                            : action?.consumed
                              ? t('activity_ui__item_apply_consumed')
                              : t('activity_ui__item_apply_go')}
                        </button>
                      </div>
                    )}
                  </div>
                }
              />
            );
          })}
        </ul>
      )}
    </div>
  );
}
