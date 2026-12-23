import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  api, ApiError, clock, craftApi, newcomerApi, farmApi, getSessionToken, isOutage, mapPath, refreshSession, renewSession, setSessionRenewal, travelApi,
  type CharacterView, type CraftState, type FarmState, type InventoryView, type MapView, type SpectatorGroup, type RecipeBook, type SessionInfo, type TravelState,
} from './api';
import { timeOfDay } from './universeClock';
import { connect, describeFailure, HANDSHAKE_ERROR } from './discord';
import { reportError } from './errorReport';
import { isOutdated, liveReload } from './liveUpdate';
import { loadTranslator, pickLocale, type Translator } from './i18n';
import { bootTranslator } from './bootText';
import { LoadingScreen } from './components/LoadingScreen';
import { bootTextKey, type BootProgress } from './bootProgress';
import { CharacterPanel } from './components/CharacterPanel';
import { MapView2D } from './components/MapView2D';
import { TravelPanel } from './components/TravelPanel';
import { ActionBar, AdminActionBar, type AdminWindow } from './components/ActionBar';
import { CraftWindow } from './components/CraftWindow';
import { InventoryWindow } from './components/InventoryWindow';
import { availability, currentOccupation } from './occupation';
import { TopBar } from './components/TopBar';
import { SettingsPanel } from './components/SettingsPanel';
import { MusicControl } from './components/MusicControl';
import { CloseIcon, TargetIcon } from './components/icons/Icons';
import { positionAt, webglAvailable, type MapPoint, type PlayerMotion } from './map/geometry';
import { motionOf, type OtherGroup } from './map/motion';
import { restingSpot, stackAtSameSpot } from './map/presence';
import { PresenceList } from './components/PresenceList';
import { BannedScreen } from './components/BannedScreen';
import type { RiderMark } from './map/shuttleMark';
import { Newcomer } from './components/Newcomer';
import { LootToast, type LootToastData } from './components/LootToast';
import { playerPictureUrl } from './map/player';
import { coalesce, connectRealtime, type ServerEvent } from './realtime';
import { useLayout } from './layout';
import { loadOffset, movable } from './windowMove';
import { UniverseGenesis } from './components/UniverseGenesis';
import { PlaceSheet } from './components/PlaceSheet';
import { RoadSheet } from './components/RoadSheet';
import { PlaceLore } from './components/PlaceLore';
import { TradeWindow } from './components/TradeWindow';
import { WindowBoundary } from './components/WindowBoundary';
import { MapCompleteNotice } from './components/MapCompleteNotice';
import { AwayNotice } from './components/AwayNotice';
import { TradeInvite } from './components/TradeInvite';
import { tradeApi, type TradeState } from './trade/api';
import { tradePartners } from './trade/model';
import { TheftWindow } from './components/TheftWindow';
import { TheftAlert } from './components/TheftAlert';
import { theftApi, type LootItem, type TheftState, type TheftTargets } from './theft/api';
import { nearbyCount, stealPossible, visibleAlerts } from './theft/model';
import { shuttleAdminApi, shuttleApi, type PlayerShuttles, type Vehicle } from './shuttle/api';
import { refreshDelayMs, vehicleKey, vehicleMotion } from './shuttle/model';
import { ShuttleSection } from './shuttle/ShuttleSection';
import { NextStop } from './shuttle/VehicleStatus';
import { explain } from './shop/model';
import { PropertyLayer } from './property/PropertyLayer';
import { propertyApi } from './property/api';

/** Fenêtres du joueur, ouvertes depuis la barre d'actions. */
type PlayerWindow = 'travel' | 'craft' | 'inventory' | 'trade' | 'theft' | 'shop';

type State =
  | { kind: 'loading'; boot: BootProgress }
  | { kind: 'error'; key: string; detail?: string }
  | { kind: 'ready'; session: SessionInfo };

/** Barre pleine affichée un instant avant l'ouverture de l'activité. */
const BAR_FULL_MS = 350;

// Avant le chargement des traductions : textes de démarrage intégrés (jamais la clé brute).
const fallbackT: Translator = bootTranslator(typeof navigator === 'undefined' ? undefined : navigator.language);
// three.js est volumineux : chargé à part, après le panneau du personnage.
const MapScene = lazy(() => import('./components/MapScene').then((m) => ({ default: m.MapScene })));
// Import de carte (vue admin) : chargé seulement quand il est ouvert.
const ImportWizard = lazy(() => import('./admin/ImportWizard').then((m) => ({ default: m.ImportWizard })));
// Page admin de la musique : chargée seulement quand elle est ouverte.
const MusicAdmin = lazy(() => import('./admin/MusicAdmin').then((m) => ({ default: m.MusicAdmin })));
// Fenêtres du mode admin : chacune dans son propre fichier, préchargées en arrière-plan pour un
// admin ou un modérateur (voir `prefetchAdminWindows`) pour s'ouvrir sans attendre le réseau.
const adminChunks = {
  audit: () => import('./admin/AuditWindow'),
  dashboard: () => import('./admin/DashboardWindow'),
  settings: () => import('./admin/UniverseSettingsWindow'),
  teleport: () => import('./admin/TeleportWindow'),
  players: () => import('./admin/PlayersWindow'),
  items: () => import('./admin/ItemEditor'),
  shops: () => import('./admin/ShopAdmin'),
  properties: () => import('./property/PropertyAdmin'),
  recipes: () => import('./admin/RecipeEditor'),
  stats: () => import('./admin/StatsEditor'),
  shuttles: () => import('./shuttle/ShuttleAdmin'),
  music: () => import('./admin/MusicAdmin'),
};
const AuditWindow = lazy(() => adminChunks.audit().then((m) => ({ default: m.AuditWindow })));
const DashboardWindow = lazy(() => adminChunks.dashboard().then((m) => ({ default: m.DashboardWindow })));
const UniverseSettingsWindow = lazy(() => adminChunks.settings().then((m) => ({ default: m.UniverseSettingsWindow })));
const TeleportWindow = lazy(() => adminChunks.teleport().then((m) => ({ default: m.TeleportWindow })));
const PlayersWindow = lazy(() => adminChunks.players().then((m) => ({ default: m.PlayersWindow })));
const ItemEditor = lazy(() => adminChunks.items().then((m) => ({ default: m.ItemEditor })));
const ShopAdmin = lazy(() => adminChunks.shops().then((m) => ({ default: m.ShopAdmin })));
const PropertyAdmin = lazy(() => adminChunks.properties().then((m) => ({ default: m.PropertyAdmin })));
const ShopWindow = lazy(() => import('./shop/ShopWindow').then((m) => ({ default: m.ShopWindow })));
const RecipeEditor = lazy(() => adminChunks.recipes().then((m) => ({ default: m.RecipeEditor })));
const StatsEditor = lazy(() => adminChunks.stats().then((m) => ({ default: m.StatsEditor })));
const ShuttleAdmin = lazy(() => adminChunks.shuttles().then((m) => ({ default: m.ShuttleAdmin })));

/** Télécharge le code des fenêtres admin quand le navigateur est libre (une fois, sans rien afficher). */
let adminPrefetched = false;
function prefetchAdminWindows() {
  if (adminPrefetched) return;
  adminPrefetched = true;
  const run = () => {
    for (const load of Object.values(adminChunks)) load().catch(() => undefined);
  };
  const idle = (globalThis as { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number }).requestIdleCallback;
  if (idle) idle(run, { timeout: 4000 });
  else setTimeout(run, 1500);
}
const errorKey = (e: unknown) => (e instanceof ApiError ? e.key : 'activity__internal_error');

/** Description du mouvement du joueur ; l'animation est faite par la carte (`useAnimatedPosition`). */
/** Arrivée sur la carte après la naissance de l'univers (voir `intro`). */
type IntroStage = 'bare' | 'fogging';
/** Carte dévoilée seule, après le fondu. */
const INTRO_BARE_MS = 1000;
/** Arrivée du brouillard (même durée que la transition `.intro-fog` dans styles.css). */
const FOG_IN_MS = 2600;

function usePlayerMotion(map: MapView | null, travel: TravelState | null): PlayerMotion | null {
  return useMemo(() => (map && travel ? motionOf(map, travel.location, travel.travel, travel.server_time) : null), [map, travel]);
}

/** Spectateur : relecture des groupes, l'évènement temps réel des voyages ne visant que leurs membres. */
const SPECTATOR_REFRESH_MS = 15_000;

/** Connexion perdue depuis ce délai : le joueur en est averti. */
const OFFLINE_NOTICE_MS = 3000;

/** `connectFn` : connexion à Discord (remplacée par une page de développement pour l'essayer hors de Discord). */
export function App({ connectFn = connect }: { connectFn?: typeof connect } = {}) {
  const [state, setState] = useState<State>({ kind: 'loading', boot: { step: 'discord' } });
  const [t, setT] = useState<Translator>(() => fallbackT);
  const [adminMode, setAdminMode] = useState(false);
  /** Connexion temps réel perdue : l'activité reste affichée (et la musique joue) en attendant. */
  const [offline, setOffline] = useState(false);
  /** Session perdue que Discord n'a pas rouverte : il ne reste qu'à recharger. */
  const [sessionLost, setSessionLost] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // Relecture de la playlist : déplacement, bibliothèque modifiée, reconnexion.
  const [musicVersion, setMusicVersion] = useState(0);
  const layout = useLayout();
  // Fiche du personnage : colonne (écran large, ouverte par défaut) ou volet (écran compact, fermé
  // par défaut). Le même bouton (avatar) l'ouvre ou la ferme partout.
  const [panelOpen, setPanelOpen] = useState(false);
  const [columnOpen, setColumnOpen] = useState(true);
  // Menu tiré hors de sa colonne : il flotte, la carte prend toute la largeur.
  const [columnFloating, setColumnFloating] = useState(() => loadOffset('menu') !== null);
  useEffect(() => setPanelOpen(false), [layout]);
  // Échap ferme le volet, où que soit le focus.
  useEffect(() => {
    if (!panelOpen) return;
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setPanelOpen(false);
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [panelOpen]);
  const [character, setCharacter] = useState<CharacterView | null>(null);
  const [characterError, setCharacterError] = useState<string | null>(null);
  const [map, setMap] = useState<MapView | null>(null);
  const [travel, setTravel] = useState<TravelState | null>(null);
  // Sans personnage : regarder en spectateur (carte dévoilée, tous les groupes).
  const [spectatorChoice, setSpectatorChoice] = useState(false);
  const [spectatorGroups, setSpectatorGroups] = useState<{ groups: SpectatorGroup[]; server_time: number } | null>(null);
  /** Vue de la carte à recentrer (bouton) : un nouvel objet à chaque appui. */
  const [recenter, setRecenter] = useState<{ at: MapPoint } | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  /** Incrémenté quand le bot rejoint ou quitte un serveur : l'écran d'import relit la liste. */
  const [serversVersion, setServersVersion] = useState(0);
  const [playersVersion, setPlayersVersion] = useState(0);
  /** Craft et farm en cours, relus depuis le serveur (`/me/craft`, `/me/farm`). */
  const [craftState, setCraftState] = useState<CraftState | null>(null);
  const [farmState, setFarmState] = useState<FarmState | null>(null);
  // Notification du butin d'une fouille terminée (quelques secondes).
  const [lootToast, setLootToast] = useState<LootToastData | null>(null);
  const closeLootToast = useCallback(() => setLootToast(null), []);
  const shownFarm = useRef<number | null>(null);
  useEffect(() => {
    const f = farmState?.finished;
    if (!f) return;
    // Au premier chargement, une fouille finie avant l'ouverture n'est pas annoncée.
    const first = shownFarm.current === null;
    if (f.at === shownFarm.current) return;
    shownFarm.current = f.at;
    if (first && farmState && farmState.server_time - f.at > 30) return;
    setLootToast({ id: `farm-${f.at}`, items: f.items.filter((i) => !i.unknown) });
  }, [farmState]);
  /** Inventaire et livre de recettes : chargés à l'ouverture de la fenêtre de craft. */
  const [inventory, setInventory] = useState<InventoryView | null>(null);
  const [book, setBook] = useState<RecipeBook | null>(null);
  /** Fenêtres demandées par le joueur (l'occupation en cours peut les forcer ou les fermer). */
  const [travelOpen, setTravelOpen] = useState(false);
  const [craftOpen, setCraftOpen] = useState(false);
  const craftOpenRef = useRef(false);
  craftOpenRef.current = craftOpen;
  /** Inventaire du joueur : consultable à tout moment (simple lecture). */
  const [inventoryOpen, setInventoryOpen] = useState(false);
  const inventoryOpenRef = useRef(false);
  inventoryOpenRef.current = inventoryOpen;
  /** Échange entre joueurs : état relu depuis `/trade`, fenêtre demandée par le joueur. */
  const [tradeState, setTradeState] = useState<TradeState | null>(null);
  const [tradeOpen, setTradeOpen] = useState(false);
  // Boutiques du lieu : relues quand le serveur annonce un changement (rayon, stock, inventaire, position).
  const [shopOpen, setShopOpen] = useState(false);
  const [shopVersion, setShopVersion] = useState(0);
  /** Propriétés privées : relues à chaque `property_updated`, déplacement ou changement d'inventaire. */
  const [propertyVersion, setPropertyVersion] = useState(0);
  const tradeOpenRef = useRef(false);
  tradeOpenRef.current = tradeOpen;
  const [tradeMessage, setTradeMessage] = useState<string | null>(null);
  /** Vol : état relu depuis `/theft`, cibles du lieu, contenu volable, fenêtre demandée. */
  const [theftState, setTheftState] = useState<TheftState | null>(null);
  const [theftTargets, setTheftTargets] = useState<TheftTargets | null>(null);
  const [theftLoot, setTheftLoot] = useState<LootItem[] | null>(null);
  const [theftOpen, setTheftOpen] = useState(false);
  const [theftMessage, setTheftMessage] = useState<string | null>(null);
  /**
   * Une fenêtre du joueur à la fois : celle demandée ferme les autres (`null` : toutes). Seul
   * l'inventaire, à droite de la carte, laisse la fenêtre de voyage ouverte.
   */
  const showOnly = useCallback((w: PlayerWindow | null) => {
    if (w !== 'inventory') setTravelOpen(w === 'travel');
    if (w !== 'travel') setInventoryOpen(w === 'inventory');
    setCraftOpen(w === 'craft');
    setTradeOpen(w === 'trade');
    setTheftOpen(w === 'theft');
    setShopOpen(w === 'shop');
  }, []);
  /** Alertes déjà traitées ici (réagi ou ignoré) : masquées sans attendre la relecture. */
  const [handledAlerts, setHandledAlerts] = useState<ReadonlySet<string>>(() => new Set());
  /** Nom du voleur appris en s'opposant : privé, jusqu'à fermeture. */
  const [theftReveal, setTheftReveal] = useState<{ thiefName: string; result: string } | null>(null);
  /** Fenêtre du mode admin ouverte (recettes, objets, téléportation). */
  const [adminWindow, setAdminWindow] = useState<AdminWindow | null>(null);
  /** Navettes : vue du joueur (lignes du lieu, navette à bord) ; en mode admin, toutes les navettes. */
  const [shuttles, setShuttles] = useState<PlayerShuttles | null>(null);
  const [adminVehicles, setAdminVehicles] = useState<{ vehicles: Vehicle[]; server_time: number; refresh_at: number | null } | null>(null);
  const [shuttleVersion, setShuttleVersion] = useState(0);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [craftMessage, setCraftMessage] = useState<string | null>(null);
  /** Animation de naissance de l'univers, jouée à la fin d'un import. */
  const [genesis, setGenesis] = useState<{ name: string } | null>(null);
  /**
   * Après la naissance : la carte entière sans brouillard et sans fiche (`bare`), puis le
   * brouillard arrive des bords vers le centre (`fogging`), puis la fiche revient.
   * `revealMap` : vue sans brouillard (`?view=spectator`, accordée par le serveur seulement aux
   * ayants droit) ; `null` si refusée : la séquence se réduit alors au retour de la fiche.
   */
  const [intro, setIntro] = useState<IntroStage | null>(null);
  const [revealMap, setRevealMap] = useState<MapView | null>(null);
  const [revealLoaded, setRevealLoaded] = useState(false);
  const [panelReturning, setPanelReturning] = useState(false);
  useEffect(() => {
    if (genesis || intro !== 'bare') return;
    const id = window.setTimeout(() => {
      if (revealMap) return setIntro('fogging');
      setIntro(null);
      setPanelReturning(true);
    }, INTRO_BARE_MS);
    return () => window.clearTimeout(id);
  }, [genesis, intro, revealMap]);
  useEffect(() => {
    if (intro !== 'fogging') return;
    const id = window.setTimeout(() => {
      setIntro(null);
      setRevealMap(null);
      setPanelReturning(true);
    }, FOG_IN_MS);
    return () => window.clearTimeout(id);
  }, [intro]);
  useEffect(() => {
    if (!panelReturning) return;
    const id = window.setTimeout(() => setPanelReturning(false), 700);
    return () => window.clearTimeout(id);
  }, [panelReturning]);
  const use3d = useRef(webglAvailable()).current;
  /** Lieu cliqué : fiche du lieu en mode admin, texte publié sinon (`PlaceSheet`, `PlaceLore`). */
  const [placeSheetId, setPlaceSheetId] = useState<string | null>(null);
  /** Route cliquée en mode admin (carte ou fiche d'un lieu) : sa fenêtre (`RoadSheet`). */
  const [roadSheetId, setRoadSheetId] = useState<string | null>(null);
  const [loreId, setLoreId] = useState<string | null>(null);
  /** Incrémenté à chaque `map_updated` : la fiche ouverte se relit. */
  const [placeVersion, setPlaceVersion] = useState(0);
  const [uiLocale, setUiLocale] = useState<'fr' | 'en-US'>('fr');
  useEffect(() => {
    setPlaceSheetId(null);
    setRoadSheetId(null);
    setLoreId(null);
  }, [adminMode]);

  const loadCharacter = useCallback(async () => {
    try {
      setCharacter(await api<CharacterView>('/me/character'));
      setCharacterError(null);
    } catch (e) {
      if (isOutage(e)) return setCharacterError((cur) => cur ?? errorKey(e));
      setCharacter(null);
      setCharacterError(errorKey(e));
    }
  }, []);
  const loadTravel = useCallback(async () => {
    try {
      setTravel(await travelApi.state());
    } catch (e) {
      if (!isOutage(e)) setTravel(null);
    }
  }, []);
  // Météo : à un nouveau jour, les prévisions reçues ne couvrent plus aujourd'hui ; la session
  // est relue (au plus toutes les 30 s).
  const lastWeatherLoad = useRef(0);
  const refreshWeather = useCallback(() => {
    if (Date.now() - lastWeatherLoad.current < 30_000) return;
    lastWeatherLoad.current = Date.now();
    void refreshSession()
      .then((fresh) => setState((st) => (st.kind === 'ready' ? { kind: 'ready', session: { ...st.session, weather: fresh.weather } } : st)))
      .catch(() => undefined);
  }, []);
  // Les conditions de passage peuvent dépendre de l'heure de l'univers (`heure`, `minute`,
  // `jour`) : les destinations sont relues à chaque nouvelle heure, au plus toutes les 30 s
  // (univers très rapides).
  const universeClock = state.kind === 'ready' ? state.session.universe_clock : null;
  useEffect(() => {
    if (!universeClock) return;
    let lastHour = timeOfDay(clock.now(), universeClock).hours;
    let lastLoad = Date.now();
    const id = window.setInterval(() => {
      const hour = timeOfDay(clock.now(), universeClock).hours;
      if (hour === lastHour || Date.now() - lastLoad < 30_000 || document.visibilityState !== 'visible') return;
      lastHour = hour;
      lastLoad = Date.now();
      void loadTravel();
    }, 5_000);
    return () => window.clearInterval(id);
  }, [universeClock, loadTravel]);
  // Position du joueur : quand elle change (arrivée, départ sur une route), la carte est relue.
  // Sous brouillard, ce qu'il voit dépend de sa position (nouvelles destinations, routes
  // découvertes) : sans relecture, les lieux voisins manquaient et le pointeur disparaissait.
  const travelLoc = travel?.location;
  const positionKey = !travelLoc ? '' : travelLoc.kind === 'place' ? `p:${travelLoc.id}` : `r:${travelLoc.source_id}>${travelLoc.destination_id}`;
  const lastPosition = useRef<string | null>(null);
  // Mode admin : toute la carte (le serveur le vérifie) ; sinon, la carte d'un joueur, brouillard compris.
  const adminModeRef = useRef(adminMode);
  adminModeRef.current = adminMode;
  const spectating = spectatorChoice && !character;
  const spectatingRef = useRef(spectating);
  spectatingRef.current = spectating;
  const loadMap = useCallback(async () => {
    try {
      setMap(await api<MapView>(mapPath(adminModeRef.current, spectatingRef.current)));
    } catch (e) {
      if (!isOutage(e)) setMap(null);
    }
  }, []);
  useEffect(() => {
    const previous = lastPosition.current;
    lastPosition.current = positionKey;
    // Première position connue : la carte vient d'être chargée avec elle.
    if (previous === null || previous === positionKey || !positionKey) return;
    void loadMap();
  }, [positionKey, loadMap]);
  const loadCraft = useCallback(async () => {
    try {
      setCraftState(await craftApi.state());
    } catch (e) {
      if (!isOutage(e)) setCraftState(null);
    }
  }, []);
  const loadTrade = useCallback(async () => {
    try {
      setTradeState(await tradeApi.state());
    } catch (e) {
      if (!isOutage(e)) setTradeState(null);
    }
  }, []);
  const loadTheft = useCallback(async () => {
    const [st, tg] = await Promise.allSettled([theftApi.state(), theftApi.targets()]);
    if (st.status === 'fulfilled' || !isOutage(st.reason)) setTheftState(st.status === 'fulfilled' ? st.value : null);
    // Hors d'un lieu (en route), il n'y a pas de cibles : la liste est simplement vide.
    if (tg.status === 'fulfilled' || !isOutage(tg.reason)) setTheftTargets(tg.status === 'fulfilled' ? tg.value : null);
  }, []);
  const loadShuttles = useCallback(async () => {
    try {
      setShuttles(await shuttleApi.state());
    } catch (e) {
      if (!isOutage(e)) setShuttles(null);
    }
    if (adminModeRef.current) {
      try {
        const v = await shuttleAdminApi.view();
        setAdminVehicles({ vehicles: v.vehicles, server_time: v.server_time, refresh_at: v.refresh_at });
      } catch (e) {
        if (!isOutage(e)) setAdminVehicles(null);
      }
    } else setAdminVehicles(null);
  }, []);
  const loadFarm = useCallback(async () => {
    try {
      setFarmState(await farmApi.state());
    } catch (e) {
      if (!isOutage(e)) setFarmState(null);
    }
  }, []);
  /** Inventaire et livre de recettes, seulement pour les fenêtres ouvertes (sinon rien à
   *  afficher). `force` : la fenêtre qui s'ouvre (son état n'est pas encore rendu). */
  const loadCraftBook = useCallback(async (force: 'craft' | 'inventory' | null = null) => {
    const wantBook = force === 'craft' || craftOpenRef.current;
    // La fenêtre d'échange compose l'offre à partir de l'inventaire.
    const wantInventory = force === 'inventory' || inventoryOpenRef.current || tradeOpenRef.current;
    if (!wantBook && !wantInventory) return;
    const [inv, rec] = await Promise.allSettled([
      wantInventory ? craftApi.inventory() : Promise.resolve(null),
      wantBook ? craftApi.recipes() : Promise.resolve(null),
    ]);
    if (wantInventory && (inv.status === 'fulfilled' || !isOutage(inv.reason))) setInventory(inv.status === 'fulfilled' ? inv.value : null);
    if (wantBook && (rec.status === 'fulfilled' || !isOutage(rec.reason))) setBook(rec.status === 'fulfilled' ? rec.value : null);
  }, []);
  const firstAdminRender = useRef(true);
  useEffect(() => {
    if (firstAdminRender.current) return void (firstAdminRender.current = false);
    void loadMap();
  }, [adminMode, spectating, loadMap]);
  // Spectateur et mode admin : position de tous les groupes, relue régulièrement.
  const seesEveryone = spectating || adminMode;
  useEffect(() => {
    if (!seesEveryone) return setSpectatorGroups(null);
    let alive = true;
    const load = () => newcomerApi.players().then((r) => alive && setSpectatorGroups(r)).catch(() => undefined);
    void load();
    const id = window.setInterval(load, SPECTATOR_REFRESH_MS);
    return () => {
      alive = false;
      window.clearInterval(id);
    };
  }, [seesEveryone]);
  /** `onProgress` : appelé à chaque chargement terminé (barre de l'écran de démarrage). */
  const reloadAll = useCallback(async (onProgress?: (done: number, total: number) => void) => {
    const loaders = [loadCharacter, loadTravel, loadMap, loadCraft, loadFarm, loadTrade, loadTheft, () => loadCraftBook(), loadShuttles];
    let done = 0;
    await Promise.all(loaders.map((load) => load().finally(() => onProgress?.(++done, loaders.length))));
  }, [loadCharacter, loadTravel, loadMap, loadCraft, loadFarm, loadTrade, loadTheft, loadCraftBook, loadShuttles]);

  const start = useCallback(async () => {
    const step = (boot: BootProgress) => setState({ kind: 'loading', boot });
    step({ step: 'discord' });
    try {
      const { session, locale } = await connectFn((s) => step({ step: s }));
      step({ step: 'texts' });
      const uiLoc = pickLocale(locale);
      setUiLocale(uiLoc);
      setT(await loadTranslator(uiLoc).then((tr) => () => tr));
      // L'écran de chargement reste affiché jusqu'aux données de l'univers : la barre suit chaque
      // chargement, et l'activité s'ouvre sur une carte déjà là. Sans univers, rien à charger.
      // Joueur banni : rien à charger, l'écran du bannissement suffit.
      if (session.universe && !session.ban) {
        step({ step: 'universe', done: 0, total: 9 });
        await reloadAll((done, total) => step({ step: 'universe', done, total }));
      }
      step({ step: 'done' });
      // Le temps de voir la barre pleine.
      await new Promise((r) => window.setTimeout(r, BAR_FULL_MS));
      setState({ kind: 'ready', session });
      if (session.access !== 'player') prefetchAdminWindows();
    } catch (e) {
      const key = e instanceof ApiError ? e.key : e instanceof Error && e.message === HANDSHAKE_ERROR ? HANDSHAKE_ERROR : 'activity__unauthorized';
      // Cause réelle affichée (et envoyée au journal si une session existe encore) : sans elle,
      // un refus de Discord ressemble à une session expirée.
      const detail = e instanceof ApiError ? undefined : describeFailure(e);
      if (detail) reportError(new Error(`connexion : ${detail}`));
      setState({ kind: 'error', key, detail });
    }
  }, [reloadAll, connectFn]);

  useEffect(() => {
    void start();
  }, [start]);

  // Bannissement de la session affichée (comparé à chaque relecture de la session).
  const bannedRef = useRef(false);
  bannedRef.current = state.kind === 'ready' && !!state.session.ban;
  // Temps réel : une action faite par commande slash met aussi l'activité à jour.
  const ready = state.kind === 'ready';
  useEffect(() => {
    if (!ready) return;
    // Une rafale d'évènements (import de carte) ne relit chaque ressource qu'une fois.
    const batch = coalesce((events) => {
      if (events.includes('resync')) {
        setMusicVersion((v) => v + 1);
        return void reloadAll();
      }
      const has = (e: ServerEvent) => events.includes(e);
      const jobs: Promise<void>[] = [];
      if (has('map_updated')) jobs.push(loadMap());
      if (has('map_updated')) setPlaceVersion((v) => v + 1);
      // Arrivées et départs des autres : la liste des présents est à relire.
      // Inventaire : une condition de passage peut citer objet("…").
      if (has('travel_updated') || has('map_updated') || has('presence_updated') || has('inventory_updated')) jobs.push(loadTravel());
      if (has('travel_updated') || has('character_updated')) jobs.push(loadCharacter());
      if (has('craft_updated')) jobs.push(loadCraft());
      if (has('farm_updated')) jobs.push(loadFarm());
      // L'échange fini change l'inventaire (relu plus bas) et peut libérer ou bloquer les actions.
      if (has('trade_updated')) jobs.push(loadTrade());
      // Vol : alerte des témoins, vol mené, ou contenants protégés ; les objets pris changent l'inventaire.
      // Un déplacement change aussi les cibles (joueurs présents au lieu).
      if (has('theft_updated') || has('travel_updated')) jobs.push(loadTheft());
      // Les outils posés dépendent aussi de la position.
      if (has('inventory_updated') || has('craft_updated') || has('travel_updated') || has('trade_updated') || has('theft_updated')) jobs.push(loadCraftBook());
      if (has('servers_updated')) setServersVersion((v) => v + 1);
      // Fenêtre « Joueurs » : fiches en attente et positions.
      if (has('character_requests_updated') || has('bans_updated') || has('travel_updated') || has('presence_updated')) setPlayersVersion((v) => v + 1);
      // Navettes : arrêt, départ, montée, ligne modifiée ; un déplacement change le lieu du joueur.
      if (has('shuttle_updated') || has('travel_updated') || has('map_updated')) {
        jobs.push(loadShuttles());
        setShuttleVersion((v) => v + 1);
      }
      if (has('property_updated') || has('travel_updated') || has('inventory_updated') || has('trade_updated')) setPropertyVersion((v) => v + 1);
      if (has('shop_updated') || has('inventory_updated') || has('travel_updated') || has('trade_updated') || has('theft_updated')) setShopVersion((v) => v + 1);
      // Vitesse ou origine du temps modifiée : l'horloge de la barre du haut est relue.
      if (has('universe_updated'))
        jobs.push(
          refreshSession()
            .then((fresh) => setState((st) => (st.kind === 'ready' ? { kind: 'ready', session: { ...st.session, universe_clock: fresh.universe_clock, weather: fresh.weather, fog_enabled: fresh.fog_enabled } } : st)))
            .catch(() => undefined),
        );
      // Rôles changés chez Discord : le serveur a déjà revérifié les droits ; sans eux, le mode
      // admin se ferme avec ses fenêtres.
      if (has('access_updated'))
        jobs.push(
          refreshSession()
            .then((fresh) => {
              // Univers supprimé ou serveur retiré, ou bannissement posé ou levé : l'activité
              // repart de zéro (écran sans univers, du bannissement, ou le jeu).
              if (!fresh.universe || !!fresh.ban !== bannedRef.current) {
                setAdminMode(false);
                setAdminWindow(null);
                void start();
                return;
              }
              if (!fresh.admin_mode_available) {
                setAdminMode(false);
                setAdminWindow(null);
              }
              setState((st) =>
                st.kind === 'ready'
                  ? { kind: 'ready', session: { ...st.session, access: fresh.access, admin_mode_available: fresh.admin_mode_available, can_import: fresh.can_import } }
                  : st,
              );
            })
            .catch(() => undefined),
        );
      // Playlist du lieu : relue après un déplacement ou un changement de la bibliothèque.
      if (has('travel_updated') || has('music_updated')) setMusicVersion((v) => v + 1);
      void Promise.all(jobs);
    });
    // Serveur redémarré : nouvelle session sans recharger l'activité ni quitter l'écran en cours.
    setSessionRenewal(async () => {
      const { session } = await connectFn();
      setState((st) => (st.kind === 'ready' ? { kind: 'ready', session } : st));
    });
    let offlineTimer: number | undefined;
    let wasDown = false;
    const stop = connectRealtime(getSessionToken, batch.push, {
      onRefused: () =>
        renewSession().then((ok) => {
          setSessionLost(!ok);
          return ok;
        }),
      onStatus: (up) => {
        if (up) {
          // Reconnecté après une coupure (serveur redémarré, peut-être mis à jour) : une nouvelle
          // version du front se charge aussitôt, sans recharger la page.
          if (wasDown) void isOutdated().then((outdated) => {
            if (outdated) void liveReload();
          });
          wasDown = false;
          window.clearTimeout(offlineTimer);
          offlineTimer = undefined;
          setOffline(false);
          setSessionLost(false);
        }
        // Une coupure brève ne s'annonce pas ; les essais ratés suivants ne relancent pas le délai.
        else {
          wasDown = true;
          offlineTimer ??= window.setTimeout(() => setOffline(true), OFFLINE_NOTICE_MS);
        }
      },
    });
    return () => {
      setSessionRenewal(null);
      window.clearTimeout(offlineTimer);
      setOffline(false);
      batch.cancel();
      stop();
    };
  }, [ready, connectFn, start, loadTravel, loadCharacter, loadMap, loadCraft, loadFarm, loadTrade, loadTheft, loadCraftBook, reloadAll, loadShuttles]);
  // Navettes relues au prochain arrêt ou départ (l'horaire est connu d'avance), et en changeant de mode.
  const shuttleRefresh = adminVehicles ? Math.min(refreshDelayMs(adminVehicles.refresh_at, adminVehicles.server_time), refreshDelayMs(shuttles?.refresh_at ?? null, shuttles?.server_time ?? 0)) : refreshDelayMs(shuttles?.refresh_at ?? null, shuttles?.server_time ?? 0);
  useEffect(() => {
    if (!ready) return;
    const id = window.setTimeout(() => void loadShuttles(), shuttleRefresh);
    return () => window.clearTimeout(id);
  }, [ready, shuttles, adminVehicles, shuttleRefresh, loadShuttles]);
  useEffect(() => {
    if (ready) void loadShuttles();
  }, [ready, adminMode, loadShuttles]);

  // Une invitation reçue ouvre la fenêtre de voyage, où elle s'accepte.
  const inviteCount = travel?.invites?.length ?? 0;
  const seenInvites = useRef(0);
  useEffect(() => {
    if (inviteCount > seenInvites.current) showOnly('travel');
    seenInvites.current = inviteCount;
  }, [inviteCount, showOnly]);
  // Échange devenu ouvert (accepté par l'un ou l'autre) : la fenêtre s'ouvre, l'inventaire a sa propre
  // place dans la fenêtre d'échange.
  const tradeOpenId = tradeState?.trade?.status === 'open' ? tradeState.trade.id : null;
  useEffect(() => {
    if (!tradeOpenId) return;
    showOnly('trade');
    void loadCraftBook('inventory');
  }, [tradeOpenId, loadCraftBook, showOnly]);
  /** Action d'échange : l'état renvoyé remplace l'état local ; l'inventaire est relu (échange fait). */
  const tradeAct = useCallback(
    async (action: () => Promise<TradeState>) => {
      setBusy(true);
      setTradeMessage(null);
      try {
        const next = await action();
        setTradeState(next);
        void loadCraftBook();
      } catch (e) {
        setTradeMessage(t(errorKey(e)));
        void loadTrade();
      } finally {
        setBusy(false);
      }
    },
    [t, loadCraftBook, loadTrade],
  );
  // Vol devenu actif : la fenêtre s'ouvre pour le mener (l'inventaire laisse la place).
  const theftMineId = theftState?.mine?.id ?? null;
  const theftMineStatus = theftState?.mine?.status ?? null;
  useEffect(() => {
    if (!theftMineId) return;
    showOnly('theft');
  }, [theftMineId, showOnly]);
  // Contenu volable : lu quand le vol s'ouvre (jamais avant : le serveur le refuse).
  useEffect(() => {
    setTheftLoot(null);
    if (!theftMineId || theftMineStatus !== 'open') return;
    let alive = true;
    theftApi.loot(theftMineId).then((r) => alive && setTheftLoot(r.items)).catch((e) => alive && setTheftMessage(t(errorKey(e))));
    return () => {
      alive = false;
    };
  }, [theftMineId, theftMineStatus, t]);
  /** Action de vol : l'état renvoyé remplace l'état local ; contenu et inventaire sont relus (objets pris). */
  const theftAct = useCallback(
    async (action: () => Promise<TheftState>) => {
      setBusy(true);
      setTheftMessage(null);
      try {
        const next = await action();
        setTheftState(next);
        void loadCraftBook();
      } catch (e) {
        setTheftMessage(t(errorKey(e)));
        // Quantité manquante : le voleur peut rechoisir, sur le contenu à jour.
        void loadTheft();
        const id = theftState?.mine?.id;
        if (id && theftState?.mine?.status === 'open') theftApi.loot(id).then((r) => setTheftLoot(r.items)).catch(() => undefined);
      } finally {
        setBusy(false);
      }
    },
    [t, loadCraftBook, loadTheft, theftState],
  );
  /** Témoin : « Réagir » arrête le vol et révèle le nom du voleur à lui seul ; « Fermer les yeux » masque l'alerte. */
  const theftReact = useCallback(
    async (id: string) => {
      setBusy(true);
      setTheftMessage(null);
      setHandledAlerts((h) => new Set(h).add(id));
      try {
        const r = await theftApi.oppose(id);
        setTheftReveal({ thiefName: r.thief_name, result: r.result });
      } catch (e) {
        setTheftReveal({ thiefName: '', result: errorKey(e) });
      } finally {
        setBusy(false);
        void loadTheft();
      }
    },
    [loadTheft],
  );
  const theftIgnore = useCallback(
    async (id: string) => {
      setBusy(true);
      setHandledAlerts((h) => new Set(h).add(id));
      try {
        setTheftState(await theftApi.ignore(id));
      } catch {
        void loadTheft();
      } finally {
        setBusy(false);
      }
    },
    [loadTheft],
  );
  const act = useCallback(
    async (action: () => Promise<TravelState>) => {
      setBusy(true);
      setMessage(null);
      try {
        const next = await action();
        setTravel(next);
        if (next.result) setMessage(t(next.result));
        void loadCharacter();
        setMusicVersion((v) => v + 1);
      } catch (e) {
        setMessage(t(errorKey(e)));
      } finally {
        setBusy(false);
      }
    },
    [t, loadCharacter],
  );

  /** Action de craft ou de farm : l'état renvoyé par le serveur remplace l'état local. */
  const runAction = useCallback(
    async <T,>(action: () => Promise<T>, apply: (next: T) => string | null, show: (m: string | null) => void) => {
      setBusy(true);
      show(null);
      try {
        show(apply(await action()));
      } catch (e) {
        show(t(errorKey(e)));
      } finally {
        setBusy(false);
      }
    },
    [t],
  );
  const startCraft = (recipeId: string, quantity: number) =>
    void runAction(
      () => craftApi.start(recipeId, quantity),
      (next) => {
        setCraftState(next);
        void loadCraftBook();
        return next.result ? t(next.result) : null;
      },
      setCraftMessage,
    );
  const stopCraft = () =>
    void runAction(
      craftApi.stop,
      (next) => {
        setCraftState(next);
        void loadCraftBook();
        return t('activity_ui__craft_stopped_detail', { delivered: next.delivered ?? 0, refunded: next.refunded ?? 0 });
      },
      setActionMessage,
    );
  const startFarm = () =>
    void runAction(
      // Rien trouvé : c'est un résultat de fouille, annoncé comme le butin.
      () =>
        farmApi.start().catch((e) => {
          if (errorKey(e) !== 'loot_table__no_loot_found') throw e;
          setLootToast({ id: `empty-${Date.now()}`, items: [] });
          return null;
        }),
      (next) => {
        if (!next) return null;
        setFarmState(next);
        void loadCraftBook();
        if (next.cooldown_secs != null) return t('activity_ui__farm_cooldown', { seconds: next.cooldown_secs });
        if (next.looted?.length) {
          setLootToast({ id: `instant-${next.server_time}`, items: next.looted.filter((l) => !l.unknown) });
          return null;
        }
        // Fouille lancée : le décompte sous le bouton Farm le montre déjà, pas de second message.
        if (next.result === 'loot_table__loot_started') return null;
        return next.result ? t(next.result) : null;
      },
      setActionMessage,
    );
  const stopFarm = () =>
    void runAction(
      farmApi.stop,
      (next) => {
        setFarmState(next);
        return next.result ? t(next.result) : null;
      },
      setActionMessage,
    );
  const occupationElapsed = useCallback(() => {
    void Promise.all([loadCraft(), loadFarm(), loadCraftBook()]);
  }, [loadCraft, loadFarm, loadCraftBook]);

  const riding = !adminMode && !!shuttles?.ride;
  const occupation = currentOccupation(travel, craftState, farmState, tradeState, theftState, riding);
  const can = availability(occupation, busy);
  // Pendant un voyage, la fenêtre reste ouverte (compte à rebours, arrêt) ; un craft ou un farm la
  // ferme, puisque partir est alors refusé. En mode admin, les fenêtres du joueur laissent la
  // place à celles de l'admin (Téléporter remplace Voyage).
  const travelWindow = !adminMode && (occupation === 'travel' || (travelOpen && occupation === null));
  const craftWindow = !adminMode && craftOpen && (occupation === null || occupation === 'craft');
  const inventoryWindow = !adminMode && inventoryOpen;
  // La fenêtre d'échange reste ouverte tant qu'un échange est ouvert (elle revient quand l'inventaire
  // se ferme) ; sinon, à la demande du joueur.
  const tradeWindow = !adminMode && can.trade && !inventoryWindow && (tradeOpen || tradeState?.trade?.status === 'open');
  // La fenêtre de vol reste ouverte tant que le vol dure (même règle) ; sinon, à la demande du joueur.
  const theftWindow = !adminMode && can.theft && !inventoryWindow && (theftOpen || !!theftState?.mine);
  // Un échange ou un vol en cours garde sa fenêtre : la boutique attend.
  const shopWindow = !adminMode && shopOpen && !tradeWindow && !theftWindow;
  const theftAlerts = adminMode ? [] : visibleAlerts(theftState, handledAlerts);
  const myId = state.kind === 'ready' ? state.session.user.id : '';
  const tradeInvitations = tradeState?.invitations ?? [];

  const motion = usePlayerMotion(map, travel);
  // Plusieurs groupes au même endroit : une seule épingle avec leur nombre ; au clic, la liste.
  const [presence, setPresence] = useState<{ names: string[]; x: number; y: number } | null>(null);
  const spectators = useMemo<OtherGroup[] | undefined>(() => {
    if (!map || !spectatorGroups) return undefined;
    // Mode admin avec un personnage : son épingle compte déjà les présents de son endroit.
    const mySpot = motion ? restingSpot(motion) : null;
    const placed = spectatorGroups.groups.flatMap((g) => {
      if (g.members.some((x) => x.user_id === myId)) return [];
      const m = motionOf(map, g.location, g.travel, spectatorGroups.server_time);
      if (!m || (mySpot && restingSpot(m) === mySpot)) return [];
      return [{ key: g.members.map((x) => x.user_id).join('-'), names: g.members.map((x) => x.name), motion: m }];
    });
    return stackAtSameSpot(placed).map((g) => ({
      key: g.key,
      // Plusieurs personnes : les initiales de la première, leur nombre dans la bulle.
      name: g.names[0] ?? '',
      count: g.names.length,
      motion: g.motion,
      onClick: g.names.length > 1 ? (at?: { x: number; y: number }) => setPresence({ names: g.names, x: at?.x ?? window.innerWidth / 2, y: at?.y ?? window.innerHeight / 2 }) : undefined,
    }));
  }, [map, spectatorGroups, motion, myId]);
  // Présents au même endroit que le joueur : badge sur son épingle, liste au clic.
  const present = travel?.present;
  const company = useMemo(() => {
    if (!present || present.length === 0) return null;
    const me = character?.name ?? '';
    const names = [me, ...present.map((p) => p.name)].filter(Boolean).sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
    return { count: names.length, onClick: (at?: { x: number; y: number }) => setPresence({ names, x: at?.x ?? window.innerWidth / 2, y: at?.y ?? window.innerHeight / 2 }) };
  }, [present, character?.name]);
  // Navettes sur la carte : toutes en mode admin, sinon celles que le joueur voit. Une navette à quai
  // au lieu du joueur se prend d'un clic sur son icône (ou en descend, à bord).
  const boardShuttle = useCallback(
    async (lineId: string, run: number | null, alight: boolean) => {
      setBusy(true);
      setMessage(null);
      showOnly('travel');
      try {
        const r = alight ? await shuttleApi.alight() : await shuttleApi.board(lineId, run);
        setShuttles(r.view);
        setMessage(t(r.result));
        void Promise.all([loadTravel(), loadCraftBook()]);
      } catch (e) {
        setMessage(explain(t, errorKey(e)));
        void loadShuttles();
      } finally {
        setBusy(false);
      }
    },
    [t, loadTravel, loadCraftBook, loadShuttles, showOnly],
  );
  const shuttlePins = useMemo<OtherGroup[]>(() => {
    if (!map) return [];
    const source = adminMode ? adminVehicles : shuttles;
    if (!source) return [];
    const here = shuttles?.place_id ?? null;
    const ride = shuttles?.ride ?? null;
    return source.vehicles.flatMap((v) => {
      const m = vehicleMotion(map, v, source.server_time);
      if (!m) return [];
      // La sienne se confond avec l'épingle du joueur (`rideMark`).
      if (motion && ride && ride.line_id === v.line_id && ride.vehicle?.run === v.run) return [];
      const canBoard = !adminMode && !ride && v.state === 'stop' && v.place_id === here;
      return [{
        key: `shuttle:${vehicleKey(v)}`,
        name: v.line_name,
        shuttle: v.kind,
        motion: m,
        onClick: canBoard ? () => void boardShuttle(v.line_id, v.run, false) : undefined,
      }];
    });
  }, [map, motion, adminMode, adminVehicles, shuttles, boardShuttle]);
  // À bord : l'épingle du joueur prend la forme de sa navette ; à un arrêt, un clic fait descendre.
  const ride = shuttles?.ride ?? null;
  const rideStatus = ride?.vehicle && !adminMode ? <NextStop t={t} v={ride.vehicle} /> : undefined;
  const rideMark = useMemo<RiderMark | null>(
    () => (ride ? { kind: ride.kind, onClick: !adminMode && ride.can_alight ? () => void boardShuttle(ride.line_id, null, true) : undefined } : null),
    [ride, adminMode, boardShuttle],
  );
  const others = useMemo<OtherGroup[] | undefined>(() => (spectators || shuttlePins.length ? [...(spectators ?? []), ...shuttlePins] : undefined), [spectators, shuttlePins]);
  const reachable = useMemo(() => new Set(travel?.destinations.map((d) => d.id) ?? []), [travel]);
  const currentPlaceId = travel?.location?.kind === 'place' ? travel.location.id : null;

  if (state.kind === 'loading') return <LoadingScreen text={t(bootTextKey(state.boot.step))} progress={state.boot} />;
  if (state.kind === 'error')
    return (
      <div className="center">
        <p>{t(state.key)}</p>
        {state.detail && <p className="muted error-detail">{state.detail}</p>}
        <button type="button" onClick={() => void start()}>{t('activity_ui__retry')}</button>
      </div>
    );

  const { session } = state;
  // Fin d'un import : le serveur a déjà relié la session à l'univers (`link_universe`). On relit
  // la session au lieu de refaire l'authentification, pendant que l'animation de naissance joue.
  const afterImport = (universeName: string, edited: boolean) => {
    setImportOpen(false);
    // Carte modifiée : l'univers existait déjà, pas d'animation de naissance, la carte se relit.
    if (edited) {
      void reloadAll();
      return;
    }
    setGenesis({ name: universeName });
    setIntro('bare');
    setRevealMap(null);
    setRevealLoaded(false);
    void (async () => {
      try {
        const fresh = await refreshSession();
        setState((s) => (s.kind === 'ready' ? { kind: 'ready', session: { ...s.session, ...fresh } } : s));
        if (fresh.universe) {
          await reloadAll();
          // Sans brouillard, rien à révéler : pas de seconde carte.
          if (fresh.fog_enabled) setRevealMap(await api<MapView>(mapPath(false, true)).catch(() => null));
        }
        setRevealLoaded(true);
      } catch {
        // Session expirée ou serveur redémarré : reconnexion complète (SDK réutilisé).
        setGenesis(null);
        setIntro(null);
        void start();
      }
    })();
  };
  const genesisOverlay = genesis && (
    <UniverseGenesis t={t} universeName={genesis.name} mapReady={!!session.universe && map !== null && revealLoaded} onFinished={() => setGenesis(null)} />
  );
  if (session.universe && session.ban)
    return <BannedScreen t={t} session={session} ban={session.ban} locale={uiLocale} onDeleted={() => void start()} />;
  if (!session.universe)
    return session.can_import ? (
      <div className="import-page">
        {genesisOverlay}
        <p className="muted">{t('activity_ui__no_universe_admin')}</p>
        <Suspense fallback={<LoadingScreen text={t('activity_ui__loading')} />}>
          <ImportWizard t={t} universeName={null} serversVersion={serversVersion} onDone={afterImport} />
        </Suspense>
      </div>
    ) : (
      <div className="center">
        <p>{t('activity_ui__no_universe_yet')}</p>
      </div>
    );
  const universe = session.universe;
  const avatar = session.user.avatar ? `https://cdn.discordapp.com/avatars/${session.user.id}/${session.user.avatar}.png?size=128` : null;
  const mapProps = {
    currentPlaceId,
    reachable,
    motion,
    playerPicture: playerPictureUrl(session.user, character),
    playerName: character?.name ?? session.user.global_name ?? session.user.username,
    others,
    company,
    ride: rideMark,
    recenter,
    // Choisir un lieu sur la carte ouvre la fenêtre de voyage, si partir est permis.
    // En mode admin, la fiche du lieu à la place (pas de voyage en mode admin).
    onSelectPlace: (id: string | null) => {
      setSelected(id);
      if (adminMode) return void setPlaceSheetId(id);
      setLoreId(id);
      if (id && can.travel) showOnly('travel');
    },
    // Mode admin : une route se clique (sa fenêtre).
    onSelectRoad: adminMode ? (id: string) => setRoadSheetId(id) : undefined,
  };
  // Export Azgaar (son image) ou sauvegarde Azgaar (rendu façon Azgaar) : en 2D. Sinon : scène 3D,
  // ou 2D sans WebGL.
  const renderMap = (m: MapView, props: typeof mapProps) =>
    m.background || m.style || !use3d ? (
      <MapView2D map={m} {...props} />
    ) : (
      <Suspense fallback={<MapView2D map={m} {...props} />}>
        <MapScene map={m} {...props} />
      </Suspense>
    );
  // Mode admin : seulement si la session y a droit (le serveur revérifie chaque requête admin).
  const adminBar = adminMode && session.admin_mode_available;
  const actions = adminBar ? (
    <AdminActionBar
      t={t}
      open={adminWindow}
      canImport={session.can_import}
      canTeleport={session.access === 'admin'}
      canMusic={session.access === 'admin'}
      onOpen={(w) => {
        setAdminWindow((cur) => (cur === w ? null : w));
        setPanelOpen(false);
      }}
      onImport={() => {
        setImportOpen(true);
        setPanelOpen(false);
      }}
    />
  ) : (
    <ActionBar
      t={t}
      occupation={occupation}
      busy={busy}
      craft={craftState?.craft ?? null}
      farm={farmState?.farm ?? null}
      message={actionMessage}
      travelOpen={travelWindow}
      craftOpen={craftWindow}
      inventoryOpen={inventoryWindow}
      tradeOpen={tradeWindow}
      tradePossible={!!tradeState?.trade || tradePartners(travel, myId).length > 0}
      tradePulse={tradeInvitations.length > 0 && !tradeWindow}
      theftOpen={theftWindow}
      shopOpen={shopWindow}
      onShop={() => {
        showOnly(shopWindow ? null : 'shop');
        setPanelOpen(false);
      }}
      // Les cibles viennent de `/theft/targets` ; le voyage sert de repli tant qu'elles ne sont pas lues.
      theftPossible={theftTargets ? stealPossible(theftState, theftTargets) : !!theftState?.mine || nearbyCount(travel, myId) > 0}
      onTheft={() => {
        const open = !theftWindow;
        showOnly(open ? 'theft' : null);
        setTheftMessage(null);
        if (open) {
          setPanelOpen(false);
          void Promise.all([loadTheft(), loadTravel()]);
        }
      }}
      onTrade={() => {
        const open = !tradeWindow;
        showOnly(open ? 'trade' : null);
        setTradeMessage(null);
        if (open) {
          setPanelOpen(false);
          void Promise.all([loadTrade(), loadTravel(), loadCraftBook('inventory')]);
        }
      }}
      onTravel={() => {
        if (travelOpen) setTravelOpen(false);
        else showOnly('travel');
        setPanelOpen(false);
      }}
      onCraft={() => {
        const open = !craftOpen;
        showOnly(open ? 'craft' : null);
        setCraftMessage(null);
        if (open) {
          setPanelOpen(false);
          void loadCraftBook('craft');
        }
      }}
      onInventory={() => {
        const open = !inventoryOpen;
        if (open) showOnly('inventory');
        else setInventoryOpen(false);
        if (open) {
          setPanelOpen(false);
          void loadCraftBook('inventory');
        }
      }}
      onFarm={startFarm}
      onStopCraft={stopCraft}
      onStopFarm={stopFarm}
      onElapsed={occupationElapsed}
    />
  );
  // Mode admin : les outils seulement, sans la fiche de son personnage.
  const panel = character && !adminBar ? (
    <CharacterPanel character={character} avatarUrl={avatar} t={t} actions={actions} onResync={() => void loadCharacter()} ride={rideStatus} present={travel?.present ?? []} />
  ) : (
    // Sans personnage, un admin garde sa barre d'actions (il n'a pas besoin de jouer).
    <aside className="side-panel">
      <div className="panel-grip" aria-hidden />
      {characterError && characterError !== 'activity__no_character' ? (
        <p className="side-panel-message">{t(characterError)}</p>
      ) : (
        session.universe && !adminBar && (
          <Newcomer
            t={t}
            spectator={spectating}
            onSpectate={(on) => {
              setSpectatorChoice(on);
              // Rôle spectateur du serveur, s'il est configuré (sans effet sinon).
              if (on) void newcomerApi.spectate().catch(() => undefined);
            }}
          />
        )
      )}
      {adminBar && actions}
    </aside>
  );
  // Pendant l'arrivée sur la carte, la fiche reste fermée (elle revient ensuite comme avant).
  const columnShown = columnOpen && !intro;
  const open = layout === 'wide' ? columnOpen : panelOpen;
  const togglePanel = () => (layout === 'wide' ? setColumnOpen((o) => !o) : setPanelOpen((o) => !o));
  return (
    <div className={`layout ${layout}${layout === 'wide' && (!columnShown || columnFloating) ? ' column-closed' : ''}`}>
      {genesisOverlay}
      {layout === 'wide' ? (
        columnShown && <div ref={movable('menu', setColumnFloating)} id="character-panel" className={`side-column${columnFloating ? ' floating' : ''}${panelReturning ? ' returning' : ''}`}>{panel}</div>
      ) : (
        <>
          {/* Écran compact : la même fiche, en volet par-dessus la carte. */}
          {panelOpen && <div className="drawer-backdrop" onClick={() => setPanelOpen(false)} />}
          <div id="character-panel" className={`drawer${panelOpen ? ' open' : ''}`} aria-hidden={!panelOpen}>
            <button type="button" className="icon-button drawer-close" aria-label={t('activity_ui__close')} onClick={() => setPanelOpen(false)}>
              <CloseIcon />
            </button>
            {panel}
          </div>
        </>
      )}
      <main className="map-area">
        <TopBar
          characterButton={{ picture: mapProps.playerPicture ?? character?.image_url ?? null, open, onToggle: togglePanel }}
          universeName={universe.name}
          clockParams={session.universe_clock}
          weather={session.weather ?? null}
          onWeatherStale={refreshWeather}
          adminAvailable={session.admin_mode_available}
          adminMode={adminMode}
          onToggleAdmin={() => {
            // Changer de mode ferme les fenêtres de l'autre mode.
            setAdminMode((on) => !on);
            setAdminWindow(null);
            showOnly(null);
          }}
          onOpenSettings={() => setSettingsOpen(true)}
          t={t}
        />
        <div className="map-view">
          {/* Arrivée sur la carte : la carte dévoilée dessous, la carte du joueur (brouillard
              compris) par-dessus, masquée puis gagnant des bords vers le centre. */}
          {intro && revealMap && (
            <div className="map-layer intro-revealed" aria-hidden="true">
              {renderMap(revealMap, { ...mapProps, onSelectPlace: () => undefined })}
            </div>
          )}
          <div className={`map-layer${intro && revealMap ? ` intro-fog intro-${intro}` : ''}`}>
            {map ? renderMap(map, mapProps) : <div className="map-placeholder">{t('activity_ui__map')}</div>}
          </div>
          {map && motion && !intro && (
            <button
              type="button"
              className="icon-button map-recenter"
              aria-label={t('activity_ui__map_recenter')}
              title={t('activity_ui__map_recenter')}
              onClick={() => setRecenter({ at: positionAt(motion, clock.now()) })}
            >
              <TargetIcon />
            </button>
          )}
          {craftWindow && (
            <CraftWindow
              t={t}
              book={book}
              canStart={can.startCraft}
              busy={busy}
              message={craftMessage}
              onStart={startCraft}
              onClose={() => setCraftOpen(false)}
            />
          )}
          {tradeWindow && (
            <TradeWindow
              t={t}
              state={tradeState}
              travel={travel}
              myId={myId}
              inventory={inventory}
              busy={busy}
              message={tradeMessage}
              onPropose={(userId) => void tradeAct(() => tradeApi.propose(userId))}
              onAccept={(id) => void tradeAct(() => tradeApi.accept(id))}
              onDecline={(id) => void tradeAct(() => tradeApi.decline(id))}
              onCancel={(id) => void tradeAct(() => tradeApi.cancel(id))}
              onOffer={(id, items, version) => void tradeAct(() => tradeApi.offer(id, items, version))}
              onValidate={(id, version) => void tradeAct(() => tradeApi.validate(id, version))}
              onProperties={(id, ids, version) => void tradeAct(() => propertyApi.offer(id, ids, version))}
              onElapsed={() => void loadTrade()}
              onClose={() => setTradeOpen(false)}
            />
          )}
          {/* Notifications par-dessus la carte (invitation d'échange, alertes de vol), empilées. */}
          <div className="map-notices">
            {offline && (
              <div className="offline-notice" role="status">
                {t(sessionLost ? 'activity_ui__session_lost' : 'activity_ui__offline')}
                {sessionLost && (
                  <button
                    type="button"
                    className="small"
                    // Pas de rechargement de page : dans Discord, la poignée de main du SDK ne se refait
                    // pas (« Réveil du sceau »). Redémarrage sur place, nouvelle version comprise.
                    onClick={() => void liveReload()}
                  >
                    {t('activity_ui__reload')}
                  </button>
                )}
              </div>
            )}
            {lootToast && <LootToast toast={lootToast} t={t} onClose={closeLootToast} />}
            <AwayNotice t={t} enabled={!adminMode && !!session.universe && !!character && map !== null} />
            {!adminMode && session.universe && (
              <MapCompleteNotice t={t} universeId={session.universe.id} universeName={session.universe.name} completedAt={travel?.map_completed_at} now={travel?.server_time ?? Date.now() / 1000} />
            )}
            {!adminMode && !tradeWindow && (
              <TradeInvite
                t={t}
                invitations={tradeInvitations}
                busy={busy}
                onAccept={(id) => {
                  showOnly('trade');
                  void tradeAct(() => tradeApi.accept(id));
                }}
                onDecline={(id) => void tradeAct(() => tradeApi.decline(id))}
              />
            )}
            {!adminMode && (
              <TheftAlert
                t={t}
                alerts={theftAlerts}
                revealed={theftReveal}
                busy={busy}
                onReact={(id) => void theftReact(id)}
                onIgnore={(id) => void theftIgnore(id)}
                onDismissReveal={() => setTheftReveal(null)}
              />
            )}
            {!adminMode && <PropertyLayer t={t} version={propertyVersion} />}
          </div>
          {theftWindow && (
            <TheftWindow
              t={t}
              state={theftState}
              targets={theftTargets}
              loot={theftLoot}
              busy={busy}
              message={theftMessage}
              onStart={(target) => void theftAct(() => theftApi.start(target))}
              onTake={(id, items) => void theftAct(() => theftApi.take(id, items))}
              onAbort={(id) => void theftAct(() => theftApi.abort(id))}
              onElapsed={() => void loadTheft()}
              onClose={() => setTheftOpen(false)}
            />
          )}
          {shopWindow && (
            <WindowBoundary t={t} onClose={() => setShopOpen(false)}>
              <Suspense fallback={null}>
                <ShopWindow t={t} refreshKey={shopVersion} onDeal={() => void loadCraftBook('inventory')} onClose={() => setShopOpen(false)} />
              </Suspense>
            </WindowBoundary>
          )}
          {inventoryWindow && (
            <InventoryWindow
              t={t}
              inventory={inventory}
              canUse={can.useItem}
              onUse={async (itemId, salon) => {
                try {
                  const r = await craftApi.useItem(itemId, salon);
                  setInventory(r.inventory);
                  // Effets appliqués : fiche (statuts), vitesse et voyage relus aussitôt.
                  void Promise.all([loadCharacter(), loadTravel()]);
                  return t(r.result, { item_name: r.item_name });
                } catch (e) {
                  return t(errorKey(e));
                }
              }}
              onApply={async (itemId, target, salon) => {
                try {
                  const r = await craftApi.applyItem(itemId, target, salon);
                  setInventory(r.inventory);
                  void Promise.all([loadCharacter(), loadTravel()]);
                  return r.summary.replace(/\*\*/g, '').replace(/^-# /gm, '');
                } catch (e) {
                  return t(errorKey(e));
                }
              }}
              loadTargets={async () => (await craftApi.itemTargets()).targets}
              loadSalons={async () => (await craftApi.salons()).salons}
              onClose={() => setInventoryOpen(false)}
            />
          )}
          {adminBar && adminWindow && (
            <WindowBoundary key={adminWindow} t={t} onClose={() => setAdminWindow(null)}>
            <Suspense fallback={null}>
              {adminWindow === 'teleport' && <TeleportWindow t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'players' && <PlayersWindow t={t} locale={uiLocale} version={playersVersion} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'items' && <ItemEditor t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'shops' && <ShopAdmin t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'shuttles' && <ShuttleAdmin t={t} refreshKey={shuttleVersion} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'properties' && <PropertyAdmin t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'recipes' && <RecipeEditor t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'music' && <MusicAdmin t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'stats' && <StatsEditor t={t} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'audit' && <AuditWindow t={t} locale={uiLocale} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'dashboard' && <DashboardWindow t={t} locale={uiLocale} onClose={() => setAdminWindow(null)} />}
              {adminWindow === 'universe' && (
                <UniverseSettingsWindow
                  t={t}
                  onClose={() => setAdminWindow(null)}
                  onClock={(clock) => setState((st) => (st.kind === 'ready' ? { kind: 'ready', session: { ...st.session, universe_clock: clock } } : st))}
                  onWeather={(weather) => setState((st) => (st.kind === 'ready' ? { kind: 'ready', session: { ...st.session, weather } } : st))}
                  onFog={(enabled) => {
                    setState((st) => (st.kind === 'ready' ? { kind: 'ready', session: { ...st.session, fog_enabled: enabled } } : st));
                    void loadMap();
                  }}
                />
              )}
            </Suspense>
            </WindowBoundary>
          )}
          {travel && travelWindow && (
            <TravelPanel
              state={travel}
              selectedId={selected}
              busy={busy}
              message={message}
              speed={travel.group_speed_kmh ?? character?.speed ?? null}
              compact={layout === 'compact'}
              t={t}
              onStart={(id) => void act(() => travelApi.start(id))}
              onAttempt={(place) => void act(() => travelApi.attempt(place))}
              onStop={() => void act(travelApi.stop)}
              onLeave={() => void act(travelApi.leave)}
              onJoin={(leaderId) => void act(() => travelApi.join(leaderId))}
              onInvite={(userId) => void act(() => travelApi.invite(userId))}
              onAcceptInvite={(fromId) => void act(() => travelApi.acceptInvite(fromId))}
              onDeclineInvite={(fromId) => void act(() => travelApi.declineInvite(fromId))}
              onElapsed={() => {
                void Promise.all([loadTravel(), loadCharacter()]);
                setMusicVersion((v) => v + 1);
              }}
              onClose={() => setTravelOpen(false)}
              riding={riding}
              rideSummary={rideStatus}
              shuttles={
                <ShuttleSection
                  t={t}
                  state={shuttles}
                  busy={busy}
                  onBoard={(lineId, run) => void boardShuttle(lineId, run, false)}
                  onAlight={() => void boardShuttle('', null, true)}
                />
              }
            />
          )}
          {adminMode && placeSheetId && (
            <PlaceSheet placeId={placeSheetId} t={t} locale={uiLocale} version={placeVersion} onOpenRoad={setRoadSheetId} onClose={() => setPlaceSheetId(null)} />
          )}
          {adminMode && roadSheetId && (
            <RoadSheet roadId={roadSheetId} t={t} locale={uiLocale} version={placeVersion} onOpenPlace={setPlaceSheetId} onClose={() => setRoadSheetId(null)} />
          )}
          {!adminMode && loreId && <PlaceLore placeId={loreId} t={t} locale={uiLocale} propertyVersion={propertyVersion} onClose={() => setLoreId(null)} />}
          <MusicControl t={t} version={musicVersion} />
        </div>
      </main>
      {importOpen && (
        <div className="dialog-backdrop">
          <div ref={movable('import')} className="dialog import-dialog">
            <Suspense fallback={<p>{t('activity_ui__loading')}</p>}>
              <ImportWizard t={t} universeName={universe.name} serversVersion={serversVersion} onClose={() => setImportOpen(false)} onDone={afterImport} />
            </Suspense>
          </div>
        </div>
      )}
      {presence && <PresenceList t={t} names={presence.names} x={presence.x} y={presence.y} onClose={() => setPresence(null)} />}
      {settingsOpen && (
        <SettingsPanel
          t={t}
          characterName={character?.name ?? null}
          onCharacterDeleted={() => {
            setSettingsOpen(false);
            showOnly(null);
            setLoreId(null);
            void reloadAll();
          }}
          onClose={() => setSettingsOpen(false)}
        />
      )}
    </div>
  );
}
