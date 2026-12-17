import type { Translator } from './i18n';

/**
 * Textes affichés avant le chargement des traductions (démarrage, échec de connexion) : sans eux,
 * l'écran montrerait le nom brut des clés (`activity_ui__loading`). Langue du navigateur ; toute
 * autre clé donne un message générique, jamais la clé elle-même.
 */
const TEXTS: Record<'fr' | 'en', Record<string, string>> = {
  fr: {
    activity_ui__loading: "Connexion à l'univers…",
    activity_ui__boot_discord: 'Réveil du sceau…',
    activity_ui__boot_authorize: 'Autorisation de Discord…',
    activity_ui__boot_session: "Ouverture des portes de l'univers…",
    activity_ui__boot_texts: 'Lecture des parchemins…',
    activity_ui__boot_universe: 'Déploiement de la carte…',
    activity_ui__retry: 'Réessayer',
    activity__unauthorized: "Session invalide ou expirée. Relancez l'activité.",
    activity__internal_error: 'Erreur interne du serveur.',
    activity__discord_handshake: "Discord ne répond pas. Fermez l'activité puis relancez-la.",
    '*': "Impossible de rejoindre l'univers pour le moment.",
  },
  en: {
    activity_ui__loading: 'Connecting to the universe…',
    activity_ui__boot_discord: 'Waking the seal…',
    activity_ui__boot_authorize: 'Asking Discord for leave…',
    activity_ui__boot_session: 'Opening the gates of the universe…',
    activity_ui__boot_texts: 'Reading the scrolls…',
    activity_ui__boot_universe: 'Unrolling the map…',
    activity_ui__retry: 'Retry',
    activity__unauthorized: 'Invalid or expired session. Please restart the activity.',
    activity__internal_error: 'Internal server error.',
    activity__discord_handshake: 'Discord is not answering. Close the activity and launch it again.',
    '*': "Can't reach the universe right now.",
  },
};

export function bootLang(language: string | undefined): 'fr' | 'en' {
  return (language ?? '').toLowerCase().startsWith('fr') ? 'fr' : 'en';
}

export function bootTranslator(language: string | undefined): Translator {
  const texts = TEXTS[bootLang(language)];
  return (key) => texts[key] ?? texts['*'];
}
