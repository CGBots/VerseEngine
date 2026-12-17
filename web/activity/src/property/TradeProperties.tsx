import { useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import type { TradeView } from '../trade/api';
import { propertyApi, type PropertyView } from './api';
import { offerable } from './model';

/**
 * Échange ouvert : propriétés offertes par chacun, et les miennes à ajouter ou retirer. Comme une
 * offre d'objets, toute modification annule les deux validations (le serveur incrémente la
 * version). La propriété change de main à l'exécution de l'échange ; la liste des autorisés est
 * remise à zéro pour le nouveau propriétaire.
 */
export function TradeProperties({ t, trade, busy, onOffer }: { t: Translator; trade: TradeView; busy: boolean; onOffer: (ids: string[]) => void }) {
  const [mine, setMine] = useState<PropertyView[]>([]);
  useEffect(() => {
    propertyApi.state().then((s) => setMine(s.mine)).catch(() => setMine([]));
  }, [trade.id, trade.version]);
  const offered = (trade.me.properties ?? []).map((p) => p.property_id);
  const theirs = trade.partner.properties ?? [];
  const available = offerable(mine, offered);
  if (offered.length === 0 && theirs.length === 0 && available.length === 0) return null;
  return (
    <section className="trade-editor trade-properties">
      <h3>{t('activity_ui__property_trade_title')}</h3>
      {theirs.length > 0 && (
        <p>{t('activity_ui__property_trade_theirs', { name: trade.partner.name })} {theirs.map((p) => p.name).join(', ')}</p>
      )}
      <ul className="group-list">
        {(trade.me.properties ?? []).map((p) => (
          <li key={p.property_id} className="in-offer">
            <span className="name">{p.name}</span>
            <button type="button" className="small secondary" disabled={busy} onClick={() => onOffer(offered.filter((id) => id !== p.property_id))}>
              {t('activity_ui__property_trade_withdraw')}
            </button>
          </li>
        ))}
        {available.map((p) => (
          <li key={p.id}>
            <span className="name">{p.name}</span>
            <span className="muted">{p.place_name}</span>
            <button type="button" className="small" disabled={busy} onClick={() => onOffer([...offered, p.id])}>
              {t('activity_ui__property_trade_offer')}
            </button>
          </li>
        ))}
      </ul>
      <p className="muted">{t('activity_ui__property_trade_help')}</p>
    </section>
  );
}
