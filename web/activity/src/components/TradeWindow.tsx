import { useEffect, useMemo, useRef, useState } from 'react';
import { CollapseButton } from './WindowCollapse';
import type { InventoryView, TravelState } from '../api';
import type { Translator } from '../i18n';
import type { TradeSide, TradeState } from '../trade/api';
import {
  canValidate, clampDraft, draftLines, draftOf, endedToShow, END_KEY, isDirty, MAX_OFFER_LINES, ownedItems, setAmount, tradePartners,
  validationsReset, type Draft,
} from '../trade/model';
import { Countdown } from './Countdown';
import { TradeProperties } from '../property/TradeProperties';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';

interface Props {
  t: Translator;
  state: TradeState | null;
  travel: TravelState | null;
  myId: string;
  inventory: InventoryView | null;
  /** Une requête est en cours : toutes les actions sont grisées. */
  busy: boolean;
  /** Erreur ou message du serveur pour la dernière action. */
  message: string | null;
  onPropose: (userId: string) => void;
  onAccept: (tradeId: string) => void;
  onDecline: (tradeId: string) => void;
  onCancel: (tradeId: string) => void;
  onOffer: (tradeId: string, items: { item_id: string; amount: number }[], version: number) => void;
  onValidate: (tradeId: string, version: number) => void;
  /** Propriétés offertes (remplace toute la liste). */
  onProperties?: (tradeId: string, propertyIds: string[], version: number) => void;
  /** Fin d'un délai de proposition : relire l'état serveur. */
  onElapsed: () => void;
  onClose: () => void;
}

function Badge({ validated, t }: { validated: boolean; t: Translator }) {
  return (
    <span className={`trade-badge${validated ? ' validated' : ''}`}>
      {validated ? t('activity_ui__trade_validated') : t('activity_ui__trade_not_validated')}
    </span>
  );
}

function OfferList({ side, t }: { side: TradeSide; t: Translator }) {
  return side.items.length === 0 ? (
    <p className="muted">{t('activity_ui__trade_offer_empty')}</p>
  ) : (
    <ul className="trade-lines">
      {side.items.map((i) => (
        <li key={i.item_id}>
          {i.image_url && <img src={i.image_url} alt="" width={24} height={24} />}
          <span className="name">{i.name}</span>
          <span className="qty">×{i.amount}</span>
        </li>
      ))}
    </ul>
  );
}

/**
 * Fenêtre d'échange. Sans échange : joueurs présents au lieu. Proposition envoyée : attente.
 * Échange ouvert : deux colonnes (mon offre, la sienne) et l'éditeur d'offre tiré de mon inventaire.
 * Le brouillon d'offre est local ; il n'est envoyé (et ne réinitialise les validations) qu'au clic
 * sur « Mettre à jour mon offre ». « Valider » envoie la version affichée.
 */
export function TradeWindow({ t, state, travel, myId, inventory, busy, message, onPropose, onAccept, onDecline, onCancel, onOffer, onValidate, onProperties, onElapsed, onClose }: Props) {
  const trade = state?.trade ?? null;
  const owned = useMemo(() => ownedItems(inventory), [inventory]);

  // Le brouillon repart de l'offre enregistrée quand elle change (envoi, nouvel échange), mais pas
  // quand seul le partenaire change la sienne : on ne perd pas ce qu'on est en train de composer.
  const savedKey = trade ? `${trade.id}:${JSON.stringify(draftLines(draftOf(trade.me.items)))}` : '';
  const [draft, setDraft] = useState<Draft>(() => (trade ? draftOf(trade.me.items) : {}));
  useEffect(() => {
    setDraft(trade ? draftOf(trade.me.items) : {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [savedKey]);
  const effective = useMemo(() => clampDraft(draft, owned), [draft, owned]);
  const dirty = trade ? isDirty(effective, trade.me.items) : false;

  // Note « validations annulées » : une modification de l'un ou l'autre efface les validations.
  const prev = useRef(trade);
  const [resetNote, setResetNote] = useState(false);
  useEffect(() => {
    if (validationsReset(prev.current, trade)) setResetNote(true);
    else if (!trade || trade.id !== prev.current?.id) setResetNote(false);
    prev.current = trade;
  }, [trade]);
  useEffect(() => {
    if (trade?.me.validated || trade?.partner.validated) setResetNote(false);
  }, [trade?.me.validated, trade?.partner.validated]);

  // Message de fin (effectué, annulé, refusé, expiré), fermé par le joueur ou à l'échange suivant.
  const [dismissed, setDismissed] = useState<string | null>(null);
  const ended = endedToShow(state, dismissed);
  const partners = tradePartners(travel, myId);
  // Une proposition reçue est aussi l'échange actif (affiché plus bas) : pas deux fois.
  const invitations = (state?.invitations ?? []).filter((i) => i.trade_id !== trade?.id);

  return (
    <div ref={movable('trade')} className="trade-window floating-window" role="dialog" aria-label={t('activity_ui__trade_title')}>
      <header className="window-header">
        <h2>{t('activity_ui__trade_title')}{trade && <span className="muted"> · {trade.partner.name}</span>}</h2>
        <CollapseButton t={t} />
        <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
          <CloseIcon size={18} />
        </button>
      </header>

      {message && <p className="travel-message" role="status">{message}</p>}
      {ended && (
        <p className={`trade-result ${ended.status}`} role="status">
          <span>{t(END_KEY[ended.status])}</span>
          <button type="button" className="small secondary" onClick={() => setDismissed(ended.id)}>{t('activity_ui__trade_dismiss')}</button>
        </p>
      )}

      {invitations.length > 0 && (
        <ul className="group-list invites" aria-label={t('activity_ui__trade_invites')}>
          {invitations.map((i) => (
            <li key={i.trade_id}>
              <span>{t('activity_ui__trade_invite_from', { name: i.from.name })}</span>
              <span className="row">
                <button type="button" className="small" disabled={busy} onClick={() => onAccept(i.trade_id)}>{t('activity_ui__trade_accept')}</button>
                <button type="button" className="small secondary" disabled={busy} onClick={() => onDecline(i.trade_id)}>{t('activity_ui__trade_decline')}</button>
              </span>
            </li>
          ))}
        </ul>
      )}

      {!trade && (
        <section className="group-section">
          <h3>{t('activity_ui__trade_players_here')}</h3>
          {partners.length === 0 ? (
            <p className="muted">{t('activity_ui__trade_nobody')}</p>
          ) : (
            <ul className="group-list">
              {partners.map((p) => (
                <li key={p.user_id}>
                  <span className="name">{p.name}</span>
                  <button type="button" className="small" disabled={busy} onClick={() => onPropose(p.user_id)}>{t('activity_ui__trade_propose')}</button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {trade?.status === 'pending' && (
        <section className="group-section">
          {trade.i_am_initiator ? (
            <>
              <p>{t('activity_ui__trade_waiting', { name: trade.partner.name })}</p>
              <div className="row">
                {trade.expires_at != null && <span className="muted">{t('activity_ui__time_left')} <Countdown until={trade.expires_at} onElapsed={onElapsed} /></span>}
                <button type="button" className="danger small" disabled={busy} onClick={() => onCancel(trade.id)}>{t('activity_ui__trade_cancel_proposal')}</button>
              </div>
            </>
          ) : (
            <>
              <p>{t('activity_ui__trade_invite_from', { name: trade.partner.name })}</p>
              <div className="row">
                <button type="button" disabled={busy} onClick={() => onAccept(trade.id)}>{t('activity_ui__trade_accept')}</button>
                <button type="button" className="secondary" disabled={busy} onClick={() => onDecline(trade.id)}>{t('activity_ui__trade_decline')}</button>
              </div>
            </>
          )}
        </section>
      )}

      {trade?.status === 'open' && (
        <>
          <div className="trade-columns">
            <section className="trade-side" aria-label={t('activity_ui__trade_my_offer')}>
              <header><h3>{t('activity_ui__trade_my_offer')}</h3><Badge validated={trade.me.validated} t={t} /></header>
              <OfferList side={trade.me} t={t} />
            </section>
            <section className="trade-side" aria-label={t('activity_ui__trade_their_offer', { name: trade.partner.name })}>
              <header><h3>{t('activity_ui__trade_their_offer', { name: trade.partner.name })}</h3><Badge validated={trade.partner.validated} t={t} /></header>
              <OfferList side={trade.partner} t={t} />
            </section>
          </div>

          {resetNote && <p className="trade-note" role="status">{t('activity_ui__trade_validations_reset')}</p>}

          <section className="trade-editor">
            <h3>{t('activity_ui__trade_inventory')}</h3>
            {owned.length === 0 ? (
              <p className="muted">{inventory ? t('activity_ui__inventory_empty') : t('activity_ui__loading')}</p>
            ) : (
              <ul className="trade-inventory">
                {owned.map((o) => {
                  const amount = effective[o.item_id] ?? 0;
                  const full = amount === 0 && Object.keys(effective).length >= MAX_OFFER_LINES;
                  const set = (n: number) => setDraft(setAmount(effective, o.item_id, n, o.quantity));
                  return (
                    <li key={o.item_id} className={amount > 0 ? 'in-offer' : undefined}>
                      <span className="name">{o.name}</span>
                      <span className="muted">/{o.quantity}</span>
                      <span className="stepper">
                        <button type="button" className="secondary" aria-label={t('activity_ui__trade_decrease', { name: o.name })} disabled={busy || amount < 1} onClick={() => set(amount - 1)}>−</button>
                        <input
                          type="number" inputMode="numeric" min={0} max={o.quantity} value={amount}
                          aria-label={t('activity_ui__trade_amount_of', { name: o.name })}
                          disabled={busy || full}
                          onChange={(e) => set(Number(e.target.value))}
                        />
                        <button type="button" className="secondary" aria-label={t('activity_ui__trade_increase', { name: o.name })} disabled={busy || full || amount >= o.quantity} onClick={() => set(amount + 1)}>+</button>
                      </span>
                    </li>
                  );
                })}
              </ul>
            )}
            {Object.keys(effective).length >= MAX_OFFER_LINES && <p className="muted">{t('activity_ui__trade_max_lines', { count: MAX_OFFER_LINES })}</p>}
            <div className="row">
              <button type="button" disabled={busy || !dirty} onClick={() => onOffer(trade.id, draftLines(effective), trade.version)}>{t('activity_ui__trade_send_offer')}</button>
              {dirty && <span className="muted">{t('activity_ui__trade_offer_dirty')}</span>}
            </div>
          </section>

          {onProperties && <TradeProperties t={t} trade={trade} busy={busy} onOffer={(ids) => onProperties(trade.id, ids, trade.version)} />}

          <div className="row trade-footer">
            <button type="button" disabled={busy || !canValidate(trade, dirty, busy)} onClick={() => onValidate(trade.id, trade.version)}>{t('activity_ui__trade_validate')}</button>
            <button type="button" className="danger" disabled={busy} onClick={() => onCancel(trade.id)}>{t('activity_ui__trade_cancel')}</button>
            {trade.expires_at != null && <span className="muted">{t('activity_ui__trade_idle_left')} <Countdown until={trade.expires_at} onElapsed={onElapsed} /></span>}
          </div>
        </>
      )}
    </div>
  );
}
