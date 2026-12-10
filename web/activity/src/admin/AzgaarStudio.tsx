import { useEffect, useRef, useState } from 'react';
import { openExternal } from '../discord';
import type { Translator } from '../i18n';
import type { MapPlacement } from '../api';
import { AZGAAR_PATH, AZGAAR_SANDBOX, exportRequest, loadRequest, mapBytes, needsPlacement, parseAzgaarMessage, placeRequest } from './azgaarBridge';

const AZGAAR_URL = 'https://azgaar.github.io/Fantasy-Map-Generator/';
/** Sans carte prête après ce délai, Azgaar est considéré comme indisponible ici. */
const READY_TIMEOUT_MS = 90_000;
/** Délai de réponse à une demande de carte. */
const EXPORT_TIMEOUT_MS = 30_000;
/** Délai de chargement de la sauvegarde gardée (grande carte : lecture et dessin). */
const LOAD_TIMEOUT_MS = 90_000;

interface Props {
  t: Translator;
  /** Masqué (mais gardé chargé) quand l'assistant passe à l'étape suivante. */
  hidden: boolean;
  busy: boolean;
  /** Carte reçue d'Azgaar, déjà vérifiée (taille) ; elle part ensuite comme un `.map` choisi à la main. */
  onMap: (bytes: Uint8Array) => void;
  onBack: () => void;
  onError: (key: string) => void;
  /** « Modifier la carte » : sauvegarde gardée de l'univers, chargée dans Azgaar dès qu'il est prêt. */
  initialMap?: ArrayBuffer | null;
  /** Bourgs à créer et routes à tracer une fois la sauvegarde chargée (lieux faits à la main). */
  placement?: MapPlacement | null;
}

/** Azgaar dans l'activité (E9), dans un cadre isolé : voir `azgaarBridge.ts`. */
export function AzgaarStudio({ t, hidden, busy, onMap, onBack, onError, initialMap = null, placement = null }: Props) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [ready, setReady] = useState(false);
  const [unavailable, setUnavailable] = useState(false);
  const [pending, setPending] = useState<number | null>(null);
  const pendingRef = useRef<number | null>(null);
  const nextId = useRef(1);
  const callbacks = useRef({ onMap, onError });
  callbacks.current = { onMap, onError };
  // Sauvegarde gardée à charger : en cours, chargée, ou échec (l'admin peut la charger à la main).
  const [initial, setInitial] = useState<'none' | 'loading' | 'placing' | 'loaded' | 'failed'>(initialMap ? 'loading' : 'none');
  const loadId = useRef<number | null>(null);
  const loadSent = useRef(false);
  // Lieux faits à la main : bourgs créés dans Azgaar après le chargement (compte affiché).
  const placementRef = useRef(placement);
  placementRef.current = placement;
  const placeId = useRef<number | null>(null);
  const [placed, setPlaced] = useState<{ placed: number; failed: number } | null>(null);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      const m = parseAzgaarMessage(event, frame.current?.contentWindow ?? null);
      if (!m) return;
      if (m.kind === 'ready') {
        setReady(true);
        setUnavailable(false);
        return;
      }
      if (placeId.current !== null && m.id === placeId.current) {
        placeId.current = null;
        setInitial('loaded');
        if (m.kind === 'placed') setPlaced({ placed: m.placed, failed: m.failed });
        // Échec : la carte reste utilisable, ces lieux restent hors carte (jamais touchés).
        else callbacks.current.onError('activity_ui__map_edit_place_failed');
        return;
      }
      if (loadId.current !== null && m.id === loadId.current) {
        const win = frame.current?.contentWindow;
        if (m.kind === 'loaded' && win && needsPlacement(placementRef.current)) {
          const id = nextId.current++;
          placeId.current = id;
          setInitial('placing');
          win.postMessage(placeRequest(id, placementRef.current), '*');
        } else if (m.kind === 'loaded') setInitial('loaded');
        else {
          setInitial('failed');
          callbacks.current.onError('activity_ui__map_edit_load_failed');
        }
        loadId.current = null;
        return;
      }
      if (m.kind === 'loaded' || m.kind === 'placed') return;
      // Seule la réponse à la demande en cours compte.
      if (pendingRef.current !== m.id) return;
      pendingRef.current = null;
      setPending(null);
      if (m.kind === 'error') callbacks.current.onError('activity_ui__azgaar_failed');
      else {
        const bytes = mapBytes(m.data);
        if (bytes) callbacks.current.onMap(bytes);
        else callbacks.current.onError('activity__payload_too_large');
      }
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, []);

  useEffect(() => {
    if (ready) return;
    const id = window.setTimeout(() => setUnavailable(true), READY_TIMEOUT_MS);
    return () => window.clearTimeout(id);
  }, [ready]);

  // Sauvegarde gardée : envoyée une fois, dès qu'Azgaar est prêt.
  useEffect(() => {
    const win = frame.current?.contentWindow;
    if (!ready || !initialMap || loadSent.current || !win) return;
    loadSent.current = true;
    const id = nextId.current++;
    loadId.current = id;
    win.postMessage(loadRequest(id, initialMap), '*');
  }, [ready, initialMap]);

  useEffect(() => {
    if (initial !== 'placing') return;
    const id = window.setTimeout(() => {
      placeId.current = null;
      setInitial('loaded');
      callbacks.current.onError('activity_ui__map_edit_place_failed');
    }, LOAD_TIMEOUT_MS);
    return () => window.clearTimeout(id);
  }, [initial]);

  useEffect(() => {
    if (initial !== 'loading') return;
    const id = window.setTimeout(() => {
      loadId.current = null;
      setInitial('failed');
      callbacks.current.onError('activity_ui__map_edit_load_failed');
    }, LOAD_TIMEOUT_MS);
    return () => window.clearTimeout(id);
  }, [initial]);

  useEffect(() => {
    if (pending === null) return;
    const id = window.setTimeout(() => {
      pendingRef.current = null;
      setPending(null);
      callbacks.current.onError('activity_ui__azgaar_failed');
    }, EXPORT_TIMEOUT_MS);
    return () => window.clearTimeout(id);
  }, [pending]);

  const send = () => {
    const win = frame.current?.contentWindow;
    if (!win) return;
    const id = nextId.current++;
    pendingRef.current = id;
    setPending(id);
    // Origine opaque : on ne peut pas la nommer. La demande ne contient rien de sensible.
    win.postMessage(exportRequest(id), '*');
  };

  return (
    <div className="azgaar-studio" hidden={hidden}>
      <p className="azgaar-hint">{t(initialMap ? 'activity_ui__map_edit_hint' : 'activity_ui__azgaar_hint')}</p>
      {initial === 'loading' && <p className="muted" role="status">{t('activity_ui__map_edit_loading')}</p>}
      {initial === 'placing' && <p className="muted" role="status">{t('activity_ui__map_edit_placing')}</p>}
      {placed && placed.placed > 0 && <p className="muted" role="status">{t('activity_ui__map_edit_placed', { count: placed.placed })}</p>}
      {placed && placed.failed > 0 && <p className="import-warning">{t('activity_ui__map_edit_place_unplaced', { count: placed.failed })}</p>}
      {unavailable && (
        <p className="import-error" role="alert">
          {t('activity_ui__azgaar_unavailable')}{' '}
          <button type="button" className="secondary small" onClick={() => void openExternal(AZGAAR_URL)}>azgaar.github.io</button>
        </p>
      )}
      <iframe ref={frame} className="azgaar-frame" src={AZGAAR_PATH} sandbox={AZGAAR_SANDBOX} title="Azgaar's Fantasy Map Generator" />
      <div className="import-nav">
        <button type="button" className="secondary" onClick={onBack}>{t('activity_ui__back')}</button>
        <button type="button" disabled={!ready || busy || pending !== null || initial === 'loading' || initial === 'placing'} onClick={send}>
          {!ready ? t('activity_ui__azgaar_loading') : busy || pending !== null ? t('activity_ui__azgaar_sending') : t('activity_ui__azgaar_send')}
        </button>
      </div>
    </div>
  );
}
