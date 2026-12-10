import { useEffect, useMemo, useState } from 'react';
import { CollapseButton } from './WindowCollapse';
import type { Translator } from '../i18n';
import type { LootItem, TheftState, TheftTarget, TheftTargets } from '../theft/api';
import { canTake, clampLoot, END_KEY, lootLines, MAX_LOOT_LINES, resultToShow, sameTarget, setLootAmount, visibleTargets, type LootDraft } from '../theft/model';
import { Countdown } from './Countdown';
import { CloseIcon } from './icons/Icons';
import { movable } from '../windowMove';

interface Props {
  t: Translator;
  state: TheftState | null;
  targets: TheftTargets | null;
  /** Contenu volable (phase `open`) ; `null` tant qu'il n'est pas lu. */
  loot: LootItem[] | null;
  /** Une requête est en cours : toutes les actions sont grisées. */
  busy: boolean;
  /** Erreur ou message du serveur pour la dernière action. */
  message: string | null;
  onStart: (target: TheftTarget) => void;
  onTake: (theftId: string, items: { item_id: string; amount: number }[]) => void;
  onAbort: (theftId: string) => void;
  /** Fin du délai : relire l'état serveur (le vol s'ouvre). */
  onElapsed: () => void;
  onClose: () => void;
}

/**
 * Fenêtre du voleur. Sans vol : choix de la cible (joueurs présents, contenants non protégés) puis
 * confirmation. Vol en attente : compte à rebours du délai d'opposition. Vol ouvert : contenu
 * volable avec des quantités bornées à ce qui est disponible, « Prendre » (valide) et
 * « Abandonner ». Le brouillon est local ; seul « Prendre » l'envoie. Le serveur revérifie tout.
 */
export function TheftWindow({ t, state, targets, loot, busy, message, onStart, onTake, onAbort, onElapsed, onClose }: Props) {
  const mine = state?.mine ?? null;
  const visible = useMemo(() => visibleTargets(targets), [targets]);
  const [pending, setPending] = useState<TheftTarget | null>(null);
  const [draft, setDraft] = useState<LootDraft>({});
  const [dismissedAt, setDismissedAt] = useState<number | null>(null);
  const result = resultToShow(state, dismissedAt);

  // Le brouillon repart de zéro pour chaque vol ; la confirmation ne survit pas au lancement.
  useEffect(() => {
    setDraft({});
    setPending(null);
  }, [mine?.id]);
  const items = loot ?? [];
  const effective = useMemo(() => clampLoot(draft, items), [draft, items]);

  const nameOf = (target: TheftTarget) =>
    target.kind === 'player'
      ? visible.players.find((p) => p.user_id === target.user_id)?.name ?? ''
      : visible.containers.find((c) => c.tool_id === target.tool_id)?.name ?? '';

  const row = (target: TheftTarget, name: string, key: string) => (
    <li key={key} className={sameTarget(pending, target) ? 'in-offer' : undefined}>
      <span className="name">{name}</span>
      <button type="button" className="small" disabled={busy} onClick={() => setPending(target)}>{t('activity_ui__theft')}</button>
    </li>
  );

  return (
    <div ref={movable('theft')} className="theft-window floating-window" role="dialog" aria-label={t('activity_ui__theft_title')}>
      <header className="window-header">
        <h2>{t('activity_ui__theft_title')}{mine && <span className="muted"> · {mine.target_name}</span>}</h2>
        <CollapseButton t={t} />
        <button type="button" className="icon-button" aria-label={t('activity_ui__close')} title={t('activity_ui__close')} onClick={onClose}>
          <CloseIcon size={18} />
        </button>
      </header>

      {message && <p className="travel-message" role="status">{message}</p>}
      {result && (
        <p className={`theft-result ${result.result}`} role="status">
          <span>{t(END_KEY[result.result])}</span>
          <button type="button" className="small secondary" onClick={() => setDismissedAt(result.at)}>{t('activity_ui__theft_dismiss')}</button>
        </p>
      )}

      {!mine && (
        <>
          <section className="group-section">
            <h3>{t('activity_ui__theft_players_here')}</h3>
            {visible.players.length === 0 ? (
              <p className="muted">{t('activity_ui__theft_nobody')}</p>
            ) : (
              <ul className="group-list theft-targets">{visible.players.map((p) => row({ kind: 'player', user_id: p.user_id }, p.name, `p-${p.user_id}`))}</ul>
            )}
          </section>
          <section className="group-section">
            <h3>{t('activity_ui__theft_containers_here')}</h3>
            {visible.containers.length === 0 ? (
              <p className="muted">{t('activity_ui__theft_no_container')}</p>
            ) : (
              <ul className="group-list theft-targets">{visible.containers.map((c) => row({ kind: 'container', tool_id: c.tool_id }, c.name, `c-${c.tool_id}`))}</ul>
            )}
          </section>
          {pending && (
            <div className="theft-confirm" role="group" aria-label={t('activity_ui__theft_confirm', { name: nameOf(pending) })}>
              <p>{t('activity_ui__theft_confirm', { name: nameOf(pending) })}</p>
              <div className="row">
                <button type="button" disabled={busy} onClick={() => onStart(pending)}>{t('activity_ui__theft_confirm_yes')}</button>
                <button type="button" className="secondary" disabled={busy} onClick={() => setPending(null)}>{t('activity_ui__theft_cancel_pick')}</button>
              </div>
            </div>
          )}
        </>
      )}

      {mine?.status === 'waiting' && (
        <section className="group-section">
          <p>{t('activity_ui__theft_waiting', { name: mine.target_name })}</p>
          <p className="muted">{t('activity_ui__theft_waiting_help')}</p>
          <div className="row">
            <span className="muted">{t('activity_ui__theft_opens_in')} <Countdown until={mine.opens_at} onElapsed={onElapsed} /></span>
            <button type="button" className="danger small" disabled={busy} onClick={() => onAbort(mine.id)}>{t('activity_ui__theft_abort')}</button>
          </div>
        </section>
      )}

      {mine?.status === 'open' && (
        <section className="theft-loot">
          <h3>{t('activity_ui__theft_loot_title', { name: mine.target_name })}</h3>
          {loot === null ? (
            <p className="muted">{t('activity_ui__loading')}</p>
          ) : items.length === 0 ? (
            <p className="muted">{t('activity_ui__theft_loot_empty')}</p>
          ) : (
            <ul className="trade-inventory theft-loot-list">
              {items.map((o) => {
                const amount = effective[o.item_id] ?? 0;
                const full = amount === 0 && Object.keys(effective).length >= MAX_LOOT_LINES;
                const set = (n: number) => setDraft(setLootAmount(effective, o.item_id, n, o.amount));
                return (
                  <li key={o.item_id} className={amount > 0 ? 'in-offer' : undefined}>
                    {o.image_url && <img src={o.image_url} alt="" width={24} height={24} />}
                    <span className="name">{o.name}</span>
                    <span className="muted">/{o.amount}</span>
                    <span className="stepper">
                      <button type="button" className="secondary" aria-label={t('activity_ui__theft_decrease', { name: o.name })} disabled={busy || amount < 1} onClick={() => set(amount - 1)}>−</button>
                      <input
                        type="number" inputMode="numeric" min={0} max={o.amount} value={amount}
                        aria-label={t('activity_ui__theft_amount_of', { name: o.name })}
                        disabled={busy || full}
                        onChange={(e) => set(Number(e.target.value))}
                      />
                      <button type="button" className="secondary" aria-label={t('activity_ui__theft_increase', { name: o.name })} disabled={busy || full || amount >= o.amount} onClick={() => set(amount + 1)}>+</button>
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
          {Object.keys(effective).length >= MAX_LOOT_LINES && <p className="muted">{t('activity_ui__theft_max_lines', { count: MAX_LOOT_LINES })}</p>}
          <p className="muted">{t('activity_ui__theft_open_help')}</p>
          <div className="row trade-footer">
            <button type="button" disabled={!canTake(mine, effective, busy)} onClick={() => onTake(mine.id, lootLines(effective))}>{t('activity_ui__theft_take')}</button>
            <button type="button" className="danger" disabled={busy} onClick={() => onAbort(mine.id)}>{t('activity_ui__theft_abort')}</button>
            {/* Pas de limite de temps pour choisir : rien à décompter (le vol reste arrêtable). */}
          </div>
        </section>
      )}
    </div>
  );
}
