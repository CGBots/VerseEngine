import { useCallback, useEffect, useMemo, useState } from 'react';
import { adminApi, type AdminPlayer, type BanInfo, type CharacterRequest, type CharacterRequests, type CharacterView } from '../api';
import type { Translator } from '../i18n';
import { SearchSelect } from '../components/SearchSelect';
import { AdminWindowFrame, errorKey, useServerData } from './AdminWindow';
import { filterPlayers } from './adminModel';
import { initialStats, positionText } from './playersModel';
import { resultText } from './UniverseRemoval';
import { BAN_UNIT_KEYS, BAN_UNITS, banDuration, banText, type BanUnit } from './banModel';
import { CharacterPanel } from '../components/CharacterPanel';

/**
 * « Joueurs » (mode admin, modérateurs et administrateurs) : les fiches de personnage en attente,
 * à accepter (statistiques et lieu de départ) ou refuser (motif), comme les boutons de la fiche
 * sur Discord ; puis tous les joueurs et leur position. Un clic sur un joueur ouvre sa fiche, avec
 * le bannissement (temporaire ou définitif, annulable). `version` change quand une fiche, une
 * position ou un bannissement change : la fenêtre se relit.
 */
export function PlayersWindow({ t, locale, version, onClose }: { t: Translator; locale: string; version: number; onClose: () => void }) {
  const requests = useServerData(adminApi.characterRequests);
  const players = useServerData(adminApi.players);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<AdminPlayer | null>(null);
  const reloadRequests = requests.reload;
  const reloadPlayers = players.reload;
  useEffect(() => {
    if (version === 0) return;
    void reloadRequests();
    void reloadPlayers();
  }, [version, reloadRequests, reloadPlayers]);

  const list = players.data?.players ?? [];
  const visible = useMemo(() => filterPlayers(list, query), [list, query]);
  const pending = requests.data?.requests ?? [];
  const afterDecision = useCallback(() => {
    void reloadRequests();
    void reloadPlayers();
  }, [reloadRequests, reloadPlayers]);

  if (selected)
    return (
      <AdminWindowFrame t={t} title={t('activity_ui__players_title')} className="players-window" onClose={onClose}>
        <PlayerDetail t={t} locale={locale} player={selected} version={version} onBack={() => setSelected(null)} onChanged={reloadPlayers} />
      </AdminWindowFrame>
    );
  return (
    <AdminWindowFrame t={t} title={t('activity_ui__players_title')} className="players-window" onClose={onClose} summary={pending.length > 0 ? t('activity_ui__requests_count', { count: pending.length }) : undefined}>
      <section className="admin-section">
        <h3>{t('activity_ui__requests_section', { count: pending.length })}</h3>
        {requests.error && <p className="travel-message" role="alert">{t(requests.error)}</p>}
        {!requests.data && !requests.error && <p className="muted">{t('activity_ui__loading')}</p>}
        {requests.data && pending.length === 0 && <p className="muted">{t('activity_ui__requests_none')}</p>}
        {requests.data && pending.map((r) => <RequestCard key={r.id} t={t} request={r} data={requests.data!} onDecided={afterDecision} />)}
      </section>
      <section className="admin-section">
        <h3>{t('activity_ui__players_section', { count: list.length })}</h3>
        {players.error && <p className="travel-message" role="alert">{t(players.error)}</p>}
        {players.data && (
          <>
            <input type="search" placeholder={t('activity_ui__admin_search_player')} aria-label={t('activity_ui__admin_search_player')} value={query} onChange={(e) => setQuery(e.target.value)} />
            {list.length === 0 ? (
              <p className="muted">{t('activity_ui__admin_no_player')}</p>
            ) : (
              <ul className="admin-list player-list">
                {visible.map((p) => (
                  <li key={p.user_id}>
                    <button type="button" className="player-row" onClick={() => setSelected(p)}>
                      <span className="name">{p.name}</span>
                      {p.ban ? (
                        <span className="usage usage-blocked">{t('activity_ui__ban_badge')}</span>
                      ) : (
                        p.moving && <span className="usage usage-usable">{t('activity_ui__travel_in_progress')}</span>
                      )}
                      <span className="muted">{positionText(t, p)}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </section>
    </AdminWindowFrame>
  );
}

/** Une fiche en attente : son texte, puis accepter ou refuser. */
function RequestCard({ t, request, data, onDecided }: { t: Translator; request: CharacterRequest; data: CharacterRequests; onDecided: () => void }) {
  const [open, setOpen] = useState(false);
  const [stats, setStats] = useState(() => initialStats(data.stats));
  const [place, setPlace] = useState('');
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const places = useMemo(() => data.places.map((p) => ({ id: p.id, label: p.name })), [data.places]);
  const run = async (f: () => Promise<{ result: string }>) => {
    setBusy(true);
    setMessage(null);
    try {
      await f();
      onDecided();
    } catch (e) {
      setMessage(resultText(t, errorKey(e)));
      setBusy(false);
    }
  };
  return (
    <article className="request-card">
      <button type="button" className="request-head" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <strong>{request.name}</strong>
        <span className="muted">{request.user_name}</span>
      </button>
      {open && (
        <div className="request-body">
          <h4>{t('character_description')}</h4>
          <p className="request-text">{request.description}</p>
          <h4>{t('character_story')}</h4>
          <p className="request-text">{request.story}</p>
          {request.special_request.trim() && (
            <>
              <h4>{t('character_special_request')}</h4>
              <p className="request-text">{request.special_request}</p>
            </>
          )}
          {data.stats.length > 0 && (
            <fieldset className="field request-stats">
              <legend>{t('character_stat_input')}</legend>
              {data.stats.map((s) => (
                <label key={s.name}>
                  <span>{s.name}</span>
                  <input type="text" value={stats[s.name] ?? ''} disabled={busy} onChange={(e) => setStats({ ...stats, [s.name]: e.target.value })} />
                </label>
              ))}
            </fieldset>
          )}
          <SearchSelect
            options={places}
            value={place}
            label={t('activity_ui__requests_start_place')}
            placeholder={t('activity_ui__admin_pick_place')}
            empty={t('activity_ui__shop_place_none')}
            onChange={setPlace}
          />
          <div className="admin-toolbar">
            <button type="button" disabled={busy || !place} onClick={() => void run(() => adminApi.acceptRequest(request.id, stats, place))}>
              {t('activity_ui__requests_accept')}
            </button>
          </div>
          <label className="field">
            <span>{t('character_reject_reason')}</span>
            <textarea value={reason} maxLength={864} disabled={busy} onChange={(e) => setReason(e.target.value)} />
          </label>
          <div className="admin-toolbar">
            <button type="button" className="danger" disabled={busy} onClick={() => void run(() => adminApi.refuseRequest(request.id, reason))}>
              {t('activity_ui__requests_refuse')}
            </button>
          </div>
          {message && <p className="travel-message" role="alert">{message}</p>}
        </div>
      )}
    </article>
  );
}

/** Fiche d'un joueur (comme il la voit), puis son bannissement. */
function PlayerDetail({ t, locale, player, version, onBack, onChanged }: { t: Translator; locale: string; player: AdminPlayer; version: number; onBack: () => void; onChanged: () => void }) {
  const [data, setData] = useState<{ character: CharacterView; ban: BanInfo | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    adminApi
      .playerSheet(player.user_id)
      .then((d) => {
        setData(d);
        setError(null);
      })
      .catch((e) => setError(errorKey(e)));
  }, [player.user_id]);
  useEffect(load, [load, version]);
  return (
    <div className="player-detail">
      <button type="button" className="secondary back-button" onClick={onBack}>
        ← {t('activity_ui__players_back')}
      </button>
      {error && <p className="travel-message" role="alert">{t(error)}</p>}
      {!data && !error && <p className="muted">{t('activity_ui__loading')}</p>}
      {data && (
        <>
          <CharacterPanel character={data.character} avatarUrl={data.character.image_url} t={t} onResync={load} />
          <BanBox
            t={t}
            locale={locale}
            userId={player.user_id}
            ban={data.ban}
            onChanged={() => {
              load();
              onChanged();
            }}
          />
        </>
      )}
    </div>
  );
}

/** Bannir (temporaire : durée ; définitif) ou annuler le bannissement en cours. */
function BanBox({ t, locale, userId, ban, onChanged }: { t: Translator; locale: string; userId: string; ban: BanInfo | null; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [kind, setKind] = useState<'temporary' | 'permanent'>('temporary');
  const [amount, setAmount] = useState('1');
  const [unit, setUnit] = useState<BanUnit>('days');
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const duration = kind === 'temporary' ? banDuration(amount, unit) : null;
  const run = async (f: () => Promise<{ result: string }>) => {
    setBusy(true);
    setMessage(null);
    try {
      const r = await f();
      setMessage(t(r.result));
      setOpen(false);
      onChanged();
    } catch (e) {
      setMessage(resultText(t, errorKey(e)));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="admin-section ban-box">
      <h3>{t('activity_ui__ban_section')}</h3>
      {ban && (
        <div className="ban-current" role="status">
          <p><strong>{banText(t, ban, locale)}</strong></p>
          <p className="muted">{ban.reason ? t('activity_ui__ban_reason', { reason: ban.reason }) : t('activity_ui__ban_no_reason')}</p>
          <div className="admin-toolbar">
            <button type="button" disabled={busy} onClick={() => void run(() => adminApi.unbanPlayer(userId))}>
              {t('activity_ui__ban_lift')}
            </button>
          </div>
        </div>
      )}
      {!open ? (
        <div className="admin-toolbar">
          <button type="button" className="danger" disabled={busy} onClick={() => setOpen(true)}>
            {ban ? t('activity_ui__ban_change') : t('activity_ui__ban_open')}
          </button>
        </div>
      ) : (
        <form
          className="ban-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (busy || (kind === 'temporary' && duration === null)) return;
            void run(() => adminApi.banPlayer(userId, kind === 'temporary' ? duration : null, reason));
          }}
        >
          <fieldset className="field">
            <legend>{t('activity_ui__ban_kind')}</legend>
            <label className="radio">
              <input type="radio" name="ban-kind" checked={kind === 'temporary'} onChange={() => setKind('temporary')} />
              {t('activity_ui__ban_temporary')}
            </label>
            <label className="radio">
              <input type="radio" name="ban-kind" checked={kind === 'permanent'} onChange={() => setKind('permanent')} />
              {t('activity_ui__ban_definitive')}
            </label>
          </fieldset>
          {kind === 'temporary' && (
            <div className="ban-duration">
              <label>
                <span>{t('activity_ui__ban_duration')}</span>
                <input type="number" min="1" step="any" inputMode="decimal" value={amount} disabled={busy} onChange={(e) => setAmount(e.target.value)} />
              </label>
              <select aria-label={t('activity_ui__ban_unit')} value={unit} disabled={busy} onChange={(e) => setUnit(e.target.value as BanUnit)}>
                {(Object.keys(BAN_UNITS) as BanUnit[]).map((u) => (
                  <option key={u} value={u}>{t(BAN_UNIT_KEYS[u])}</option>
                ))}
              </select>
            </div>
          )}
          {kind === 'temporary' && duration === null && <p className="travel-message">{t('activity_ui__ban_bad_duration')}</p>}
          <label className="field">
            <span>{t('activity_ui__ban_reason_label')}</span>
            <textarea value={reason} maxLength={500} disabled={busy} onChange={(e) => setReason(e.target.value)} />
          </label>
          <p className="muted">{t('activity_ui__ban_effects')}</p>
          <div className="admin-toolbar">
            <button type="button" className="secondary" disabled={busy} onClick={() => setOpen(false)}>{t('activity_ui__cancel')}</button>
            <button type="submit" className="danger" disabled={busy || (kind === 'temporary' && duration === null)}>
              {kind === 'temporary' ? t('activity_ui__ban_confirm_temporary') : t('activity_ui__ban_confirm_permanent')}
            </button>
          </div>
        </form>
      )}
      {message && <p className="travel-message" role="alert">{message}</p>}
    </section>
  );
}
