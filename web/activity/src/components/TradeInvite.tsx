import type { Translator } from '../i18n';
import type { TradeInvitation } from '../trade/api';

interface Props {
  t: Translator;
  invitations: TradeInvitation[];
  busy: boolean;
  onAccept: (tradeId: string) => void;
  onDecline: (tradeId: string) => void;
}

/** Proposition d'échange reçue : visible même quand la fenêtre d'échange est fermée, pour
 *  qu'elle ne passe pas inaperçue (même rôle que l'invitation de groupe, mais par-dessus la carte). */
export function TradeInvite({ t, invitations, busy, onAccept, onDecline }: Props) {
  if (invitations.length === 0) return null;
  return (
    <div className="trade-invites" role="alert" aria-label={t('activity_ui__trade_invites')}>
      {invitations.map((i) => (
        <div key={i.trade_id} className="trade-invite">
          <p>{t('activity_ui__trade_invite_from', { name: i.from.name })}</p>
          <div className="row">
            <button type="button" disabled={busy} onClick={() => onAccept(i.trade_id)}>{t('activity_ui__trade_accept')}</button>
            <button type="button" className="secondary" disabled={busy} onClick={() => onDecline(i.trade_id)}>{t('activity_ui__trade_decline')}</button>
          </div>
        </div>
      ))}
    </div>
  );
}
