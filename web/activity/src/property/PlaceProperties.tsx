import { useCallback, useEffect, useState } from 'react';
import type { Translator } from '../i18n';
import { errorKey } from '../admin/AdminWindow';
import { SearchSelect } from '../components/SearchSelect';
import { explain } from '../shop/model';
import { propertyApi, type PlayerRef, type PropertyState, type PropertyView } from './api';
import { canBuy, canEnter, candidateOptions, statusKey, withAuthorized, withoutAuthorized } from './model';

interface Props {
  t: Translator;
  placeId: string;
  /** Incrémenté à chaque `property_updated` (ou déplacement) : la liste se relit. */
  version: number;
  /** Mode admin : lecture seule (la gestion est dans la fenêtre « Propriétés »). */
  readOnly?: boolean;
}

/**
 * Propriétés d'un lieu, sur sa fiche : propriétaire, à vendre et prix ; « Acheter » et « Entrer »
 * quand le joueur est au lieu ; « Gérer » (joueurs autorisés) pour le propriétaire. Entrer sans
 * clé ouvre l'avertissement « violation de propriété » ; confirmer lance l'effraction.
 */
export function PlaceProperties({ t, placeId, version, readOnly }: Props) {
  const [list, setList] = useState<PropertyView[] | null>(null);
  const [currency, setCurrency] = useState<string | null>(null);
  const [state, setState] = useState<PropertyState | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [trespass, setTrespass] = useState<PropertyView | null>(null);
  const [managing, setManaging] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      const r = await propertyApi.ofPlace(placeId);
      setList(r.properties);
      setCurrency(r.currency?.name ?? null);
      if (!readOnly) setState(await propertyApi.state());
    } catch {
      setList([]);
    }
  }, [placeId, readOnly]);

  useEffect(() => {
    void reload();
  }, [reload, version]);

  const act = async (action: () => Promise<unknown>, done?: string) => {
    setBusy(true);
    setMessage(null);
    try {
      await action();
      if (done) setMessage(t(done));
    } catch (e) {
      setMessage(explain(t, errorKey(e)));
    } finally {
      setBusy(false);
      void reload();
    }
  };

  const enter = (p: PropertyView) =>
    act(async () => {
      const r = await propertyApi.enter(p.id);
      setState(r.state);
      if (r.result === 'trespass') setTrespass(p);
      else setMessage(t('activity_ui__property_entered', { name: p.name }));
    });

  if (!list || list.length === 0) return null;
  const price = (p: PropertyView) => (p.price === null ? '' : `${p.price}${currency ? ` ${currency}` : ''}`);
  const mine = list.find((p) => p.id === managing && p.mine) ?? null;

  return (
    <section className="place-properties" aria-label={t('activity_ui__property_title')}>
      <h3>{t('activity_ui__property_title')}</h3>
      <ul className="group-list">
        {list.map((p) => (
          <li key={p.id}>
            <span className="name">{p.name}</span>
            <span className="muted">
              {t(statusKey(p), { owner: p.owner?.name ?? '', price: price(p) })}
            </span>
            {!readOnly && (
              <span className="row">
                {p.for_sale && (
                  <button type="button" className="small" disabled={busy || !canBuy(p, state)} onClick={() => void act(() => propertyApi.buy(p.id, p.price), 'activity_ui__property_bought')}>
                    {t('activity_ui__property_buy')}
                  </button>
                )}
                {canEnter(p, state) && (
                  <button type="button" className="small secondary" disabled={busy} onClick={() => void enter(p)}>
                    {t('activity_ui__property_enter')}
                  </button>
                )}
                {p.mine && (
                  <button type="button" className="small secondary" aria-pressed={managing === p.id} onClick={() => setManaging(managing === p.id ? null : p.id)}>
                    {t('activity_ui__property_manage')}
                  </button>
                )}
              </span>
            )}
          </li>
        ))}
      </ul>
      {message && <p className="travel-message" role="status">{message}</p>}
      {mine && <OwnerPanel t={t} property={mine} busy={busy} onSave={(ids) => void act(() => propertyApi.setAuthorized(mine.id, ids), 'activity_ui__property_authorized_saved')} />}
      {trespass && (
        <div className="dialog-backdrop">
          <div className="dialog" role="alertdialog" aria-label={t('activity_ui__property_trespass_title')}>
            <h3>{t('activity_ui__property_trespass_title')}</h3>
            <p>{t('activity_ui__property_trespass_text', { name: trespass.name })}</p>
            <div className="row">
              <button
                type="button"
                className="danger"
                disabled={busy}
                onClick={() => {
                  const target = trespass;
                  setTrespass(null);
                  void act(() => propertyApi.intrude(target.id), 'activity_ui__property_intrusion_started');
                }}
              >
                {t('activity_ui__property_trespass_confirm')}
              </button>
              <button type="button" className="secondary" onClick={() => setTrespass(null)}>{t('activity_ui__property_trespass_cancel')}</button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

/** Propriétaire : joueurs autorisés (recherche par nom), enregistrés d'un coup. */
function OwnerPanel({ t, property, busy, onSave }: { t: Translator; property: PropertyView; busy: boolean; onSave: (ids: string[]) => void }) {
  const [players, setPlayers] = useState<PlayerRef[]>([]);
  const [draft, setDraft] = useState<string[]>(() => property.authorized.map((a) => a.user_id));
  const [full, setFull] = useState(false);
  useEffect(() => {
    setDraft(property.authorized.map((a) => a.user_id));
  }, [property]);
  useEffect(() => {
    propertyApi.players().then((r) => setPlayers(r.players)).catch(() => setPlayers([]));
  }, []);
  const nameOf = (id: string) => players.find((p) => p.user_id === id)?.name ?? property.authorized.find((a) => a.user_id === id)?.name ?? id;
  const selected = draft.map((id) => ({ user_id: id, name: nameOf(id) }));
  const dirty = draft.join(',') !== property.authorized.map((a) => a.user_id).join(',');
  return (
    <div className="property-owner">
      <h4>{t('activity_ui__property_authorized', { name: property.name })}</h4>
      {selected.length === 0 ? (
        <p className="muted">{t('activity_ui__property_authorized_none')}</p>
      ) : (
        <ul className="group-list">
          {selected.map((a) => (
            <li key={a.user_id}>
              <span className="name">{a.name}</span>
              <button type="button" className="small secondary" disabled={busy} onClick={() => setDraft(withoutAuthorized(draft, a.user_id))}>
                {t('activity_ui__property_revoke')}
              </button>
            </li>
          ))}
        </ul>
      )}
      <SearchSelect
        options={candidateOptions(players, selected)}
        value=""
        label={t('activity_ui__property_add_player')}
        placeholder={t('activity_ui__property_search_player')}
        empty={t('activity_ui__property_no_player')}
        onChange={(id) => {
          const next = withAuthorized(draft, id);
          setFull(next === null);
          if (next) setDraft(next);
        }}
      />
      {full && <p className="muted">{t('activity_ui__property_authorized_full')}</p>}
      <div className="row">
        <button type="button" disabled={busy || !dirty} onClick={() => onSave(draft)}>{t('activity_ui__property_save')}</button>
      </div>
    </div>
  );
}
