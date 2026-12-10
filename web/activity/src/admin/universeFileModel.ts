/** Logique pure de l'import d'un fichier d'univers dans l'assistant (`docs/activity/EXPORT_SPEC.md`). */
import { initialChoices, roadKey, type ImportChoices } from './importModel';
import type { UploadedUniverseFile, UniverseFileSummary } from './universeFileApi';

/**
 * Choix de départ pour un fichier d'univers : tout est imposé par le serveur (tous les lieux,
 * secrets du fichier, mode « remplacer » sans existant) ; seuls les serveurs et l'installation
 * restent à choisir. Les secrets sont repris pour que l'aperçu les montre.
 */
export function universeFileChoices(uploaded: UploadedUniverseFile): ImportChoices {
  const base = initialChoices(uploaded);
  return { ...base, mode: 'replace', secret: new Set(uploaded.universe_file.secret.map(([a, b]) => roadKey(a, b))) };
}

/** Lignes du résumé du monde : clé de traduction et nombre (les sections vides sont omises). */
export function worldLines(s: UniverseFileSummary): { key: string; count: number }[] {
  const lines = [
    { key: 'activity_ui__universe_file_places', count: s.counts.places },
    { key: 'activity_ui__universe_file_roads', count: s.counts.roads },
    { key: 'activity_ui__universe_file_stats', count: s.counts.stats },
    { key: 'activity_ui__universe_file_items', count: s.counts.items },
    { key: 'activity_ui__universe_file_recipes', count: s.counts.recipes },
    { key: 'activity_ui__universe_file_loot_tables', count: s.counts.loot_tables },
    { key: 'activity_ui__universe_file_areas', count: s.counts.areas },
    { key: 'activity_ui__universe_file_shops', count: s.counts.shops },
  ];
  return lines.filter((l) => l.count > 0);
}

/** Vitesse du temps à préremplir : vide pour le temps réel (100 %), comme la saisie par défaut. */
export function speedField(s: UniverseFileSummary): string {
  return s.time_modifier === 100 ? '' : String(s.time_modifier);
}
