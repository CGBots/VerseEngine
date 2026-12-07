import { DiscordSDK } from '@discord/embedded-app-sdk';
import { api, setSessionToken, type SessionInfo } from './api';
import { live } from './liveUpdate';

const CLIENT_ID = import.meta.env.VITE_DISCORD_CLIENT_ID;

/**
 * Poignée de main du SDK, faite une seule fois par page : un second `new DiscordSDK` + `ready()`
 * ne se résout jamais (blocage « connexion à l'univers » après un import, « Réveil du sceau »
 * après un rechargement). Gardée sur `window` (`liveUpdate.ts`) : une nouvelle version du front
 * chargée sans recharger la page la reprend. Le SDK n'accepte aussi qu'un `authenticate` par page.
 */
function readySdk(): Promise<DiscordSDK> {
  const state = live();
  if (!state.sdk) {
    const sdk = new DiscordSDK(CLIENT_ID);
    const ready = sdk.ready().then(() => {
      state.activeSdk = sdk;
      return sdk;
    });
    state.sdk = ready;
    // Un échec (hors de Discord, par exemple) peut être retenté.
    ready.catch(() => { state.sdk = undefined; });
  }
  return state.sdk as Promise<DiscordSDK>;
}

/** Ouvre un lien dans le navigateur (Discord demande confirmation à l'utilisateur). */
export async function openExternal(url: string): Promise<void> {
  const sdk = live().activeSdk as DiscordSDK | undefined;
  if (sdk) await sdk.commands.openExternalLink({ url });
  else window.open(url, '_blank', 'noopener');
}

/**
 * Flux OAuth2 de l'Embedded App SDK :
 * authorize (code) → échange côté serveur (secret) → authenticate (access_token).
 * Le serveur vérifie lui-même l'instance, la guilde et les droits.
 */
/** Délai de la poignée de main avec Discord : au-delà, elle ne viendra plus (page rechargée dans
 *  Discord) et seule une relance de l'activité la refait. */
export const HANDSHAKE_TIMEOUT_MS = 20_000;

/** Clé de l'erreur « Discord ne répond pas » (traduite même avant le chargement des textes). */
export const HANDSHAKE_ERROR = 'activity__discord_handshake';

function withTimeout<T>(p: Promise<T>, ms: number, error: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  const late = new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error(error)), ms); });
  return Promise.race([p, late]).finally(() => clearTimeout(timer));
}

/** Code RPC de Discord « Already authenticated ». */
export const ALREADY_AUTHENTICATED = 4002;

/** Erreur du SDK signalant une authentification déjà faite pour cette page. */
export function alreadyAuthenticated(e: unknown): boolean {
  return typeof e === 'object' && e !== null && (e as { code?: unknown }).code === ALREADY_AUTHENTICATED;
}

type Connected = { sdk: DiscordSDK; session: SessionInfo; locale?: string };

/** Texte lisible d'une erreur (le SDK rejette avec de simples objets `{ code, message }`). */
export function describeFailure(e: unknown): string {
  if (e instanceof Error) return `${e.name}: ${e.message}`;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/**
 * Une seule connexion à la fois pour toute la page : au redémarrage du serveur, le renouvellement
 * de session et la nouvelle version du front se connectent en même temps, et Discord refuse une
 * seconde autorisation pendant que la première est en cours. Les deux reçoivent la même session.
 */
export function connect(onStep?: (step: 'authorize' | 'session') => void): Promise<Connected> {
  const state = live();
  if (!state.connecting) {
    const run = connectOnce(onStep);
    state.connecting = run;
    void run.then(
      () => { if (state.connecting === run) state.connecting = undefined; },
      () => { if (state.connecting === run) state.connecting = undefined; },
    );
  }
  return state.connecting as Promise<Connected>;
}

async function connectOnce(onStep?: (step: 'authorize' | 'session') => void): Promise<Connected> {
  if (!CLIENT_ID) throw new Error('VITE_DISCORD_CLIENT_ID manquant');
  // La poignée de main reste en cours après le délai : un « Réessayer » l'attend encore.
  const sdk = await withTimeout(readySdk(), HANDSHAKE_TIMEOUT_MS, HANDSHAKE_ERROR);
  const instanceId = sdk.instanceId;

  onStep?.('authorize');
  // Une autorisation sans réponse ne doit pas bloquer les essais suivants.
  const { code } = await withTimeout(
    sdk.commands.authorize({ client_id: CLIENT_ID, response_type: 'code', state: '', prompt: 'none', scope: ['identify'] }),
    HANDSHAKE_TIMEOUT_MS,
    HANDSHAKE_ERROR,
  );

  onStep?.('session');
  const session = await api<SessionInfo>('/auth/token', {
    method: 'POST',
    // Langue des messages publics produits par les actions du joueur (D12).
    body: JSON.stringify({ code, instance_id: instanceId, locale: navigator.language }),
  });
  setSessionToken(session.session_token);
  if (!live().authenticated) {
    try {
      await sdk.commands.authenticate({ access_token: session.access_token });
    } catch (e) {
      // Discord garde l'authentification de la page (rechargée après un redémarrage du serveur,
      // par exemple) : « déjà authentifié » n'est pas un échec, la session du serveur est valide.
      if (!alreadyAuthenticated(e)) throw e;
    }
    live().authenticated = true;
  }

  let locale: string | undefined;
  try {
    locale = (await sdk.commands.userSettingsGetLocale()).locale;
  } catch {
    locale = navigator.language;
  }
  return { sdk, session, locale };
}
