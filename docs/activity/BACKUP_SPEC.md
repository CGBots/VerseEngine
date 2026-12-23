# Sauvegardes automatiques de la base (spécification)

Demande du 01/12/2026 : sauvegarder **toute la base MongoDB à chaud** (sans arrêt du bot),
automatiquement, avec une rétention « grand-père / père / fils », et prendre une sauvegarde
**annotée** juste avant et juste après chaque génération d'univers (import de carte).
Complément du même jour : les **fichiers audio des musiques** sont sauvegardés **à part et
moins souvent** (leur perte est acceptable).

Code : `src/backup/` (`retention.rs` et `naming.rs` : logique pure et testée ; `dump.rs` :
appel de `mongodump` et fichiers ; `mod.rs` : configuration, tâche de fond, points d'appel).

## Principes

- **Deux sortes de sauvegardes, à chaud** (sans arrêter le bot ni bloquer les joueurs) :
  - **régulières** (horaires et annotées) : toute la base du jeu `VerseEngine` **sauf** les
    fichiers audio :
    `mongodump --db VerseEngine --excludeCollection music_files.files --excludeCollection music_files.chunks --archive=<fichier> --gzip` ;
  - **musiques** (une par semaine) : les fichiers audio seuls (`music_files.files` et
    `music_files.chunks`, le bucket GridFS de `src/database/music.rs`), en excluant toutes les
    autres collections de `VerseEngine` (liste lue juste avant la copie).
- La liste des morceaux (`music_tracks` : titres, univers, référence du fichier) est petite et
  reste dans les sauvegardes **régulières**.
- **Cohérence : collection par collection, pas au même instant** (voir « Cohérence » ci-dessous).
- **Dans le processus du bot** : une tâche tokio de fond (comme les balayeurs des échanges et
  des vols), lancée par `main`. Pas de cron externe à installer.
- **Jamais bloquant pour le jeu** : un échec de sauvegarde est journalisé (`tracing::warn!`) ;
  il n'arrête ni le bot ni l'import (voir « Sauvegardes annotées »).
- **Une seule sauvegarde à la fois** (verrou global, musiques comprises) :
  - les sauvegardes horaire et hebdomadaire sont **sautées** si une autre est en cours
    (journalisé ; elles sont reprises au passage suivant) ;
  - une sauvegarde annotée **attend** la fin de celle en cours, puis fait la sienne (elle doit
    refléter l'état juste avant / juste après l'import).
- **Rien de secret** dans les journaux, les métadonnées, les noms de fichiers ni la ligne de
  commande (voir « Sécurité »).

## Cohérence

`mongodump --oplog` donnerait une copie **au même instant** de toutes les collections (rejeu de
l'oplog à la restauration), mais il n'accepte que la copie de l'instance entière : il refuse
`--db` et `--excludeCollection`, et cette version de `mongodump` (100.16) n'a pas `--nsExclude`
(vérifié le 01/12/2026 sur la base de test : `--oplog --excludeCollection …` et
`--oplog --db VerseEngine` échouent). Garder `--oplog` obligerait donc à copier les musiques
chaque heure (~350 Mo par archive sur la base de test, jusqu'à 3 Go par univers).

Choix : **pas d'`--oplog`**. Chaque collection est copiée telle qu'elle est au moment où
`mongodump` la lit ; une écriture faite pendant la copie peut se retrouver dans une collection et
pas dans une autre (ex. un échange validé dont l'inventaire de l'un est copié avant, celui de
l'autre après). Risque jugé faible : sans les musiques, la copie de la base de test dure moins
d'une seconde (archive ~1,4 Mo). Les sauvegardes `before_import` / `after_import` sont prises
pendant que l'import est seul à écrire sur son univers.

La sauvegarde des musiques n'est pas synchronisée avec les régulières : après une restauration,
un morceau de `music_tracks` peut désigner un fichier absent (envoyé après la dernière sauvegarde
des musiques) — il est alors illisible et à renvoyer — et un fichier peut n'être désigné par
aucun morceau (place perdue, sans effet sur le jeu). C'est la perte acceptée.

## Fréquence

La tâche se réveille toutes les 5 minutes (première vérification 2 minutes après le démarrage).
Si aucune sauvegarde régulière (horaire ou annotée) n'existe déjà pour **l'heure UTC en cours**,
elle en prend une (`scheduled`). Puis, si la dernière sauvegarde des musiques a **7 jours ou
plus** (ou s'il n'y en a pas), elle en prend une (`music`) ; rien si le bucket n'existe pas
encore (aucune musique envoyée). Conséquences :

- une sauvegarde par heure, même si le bot redémarre souvent (pas de doublon au redémarrage) ;
- après un arrêt de plusieurs heures, une seule sauvegarde est prise au retour (pas de rattrapage) ;
- une sauvegarde annotée prise dans l'heure compte comme la sauvegarde de cette heure.

Après chaque sauvegarde réussie, la rétention est appliquée (suppression des archives devenues
inutiles, avec leur fichier de métadonnées).

## Rétention (grand-père / père / fils, en UTC)

Toutes les heures sont en **UTC** : pas de changement d'heure, donc pas d'heure en double ou
manquante. Les « cases » sont des heures, jours et mois **calendaires** UTC.

Une sauvegarde est **gardée** si au moins une règle la garde :

| Règle | Gardée si… |
|---|---|
| Horaire | c'est la **plus ancienne** sauvegarde de son heure UTC, et cette heure fait partie des **24 dernières heures** (l'heure en cours et les 23 précédentes). |
| Quotidienne | c'est la plus ancienne sauvegarde de son jour UTC, et ce jour fait partie des **15 derniers jours** (aujourd'hui et les 14 précédents). |
| Mensuelle | c'est la plus ancienne sauvegarde de son mois UTC, et ce mois fait partie des **12 derniers mois** (1 an : le mois en cours et les 11 précédents). |
| Annotée | c'est une sauvegarde `before_import` / `after_import` (ou `before_map_edit` / `after_map_edit`, édition de la carte) de **moins de 30 jours**, parmi les 6 plus récentes de son univers et les 40 plus récentes en tout. |
| Sécurité | c'est la **plus récente** des sauvegardes régulières (jamais supprimée, même si l'horloge a reculé). |
| Sécurité | sa date est **dans le futur** (horloge déréglée) : on ne supprime pas ce qu'on ne comprend pas. |

Toutes les autres sont supprimées. « La plus ancienne de sa case » rend la promotion stable :
la sauvegarde de 00:00 d'un jour reste celle du jour, celle du 1er du mois reste celle du mois,
qu'importe ce qui est pris ensuite. Une sauvegarde annotée occupe aussi les cases horaires,
quotidiennes et mensuelles (même contenu qu'une horaire).

**Musiques** : rétention à part, les **2 plus récentes** sont gardées (quel que soit leur âge ;
celles datées dans le futur aussi), les autres supprimées. Elles n'occupent jamais une case
horaire, quotidienne ou mensuelle, et une sauvegarde régulière ne remplace jamais une sauvegarde
des musiques. Pourquoi une par semaine et 2 gardées : les morceaux changent rarement, leur perte
est acceptable, et chaque archive pèse autant que tous les fichiers audio (déjà compressés).

Pourquoi **30 jours** pour les sauvegardes annotées : un import mal fait (lieux remplacés,
joueurs déplacés) peut n'être remarqué qu'après plusieurs semaines de jeu ; 30 jours couvrent
deux fois la rétention quotidienne, pour un coût limité (les imports sont rares).

Volume à prévoir : au plus ~24 + 15 + 12 = 51 archives régulières (souvent moins, une archive
pouvant occuper plusieurs cases), plus deux par import des 30 derniers jours, plus 2 archives des
musiques. Sur la base de test du 01/12/2026 : ~1,4 Mo par archive régulière (~70 Mo pour 51) et
~350 Mo par archive des musiques (~700 Mo pour 2). Pendant la copie des musiques, une troisième
archive (`.partial`) existe temporairement.

Fichiers ignorés par la rétention : tout ce qui ne suit pas le format de nom ci-dessous (on ne
supprime jamais un fichier inconnu). Les fichiers `.partial` (sauvegarde interrompue par un arrêt
brutal) de plus de 6 heures sont supprimés.

## Fichiers

Dans `BACKUP_DIR`, à plat :

```text
verseengine-20261201T140000Z-scheduled.archive.gz        archive mongodump (gzip), sans les fichiers audio
verseengine-20261201T140000Z-scheduled.json              métadonnées
verseengine-20261201T140001Z-music.archive.gz            fichiers audio seuls (hebdomadaire)
verseengine-20261201T140001Z-music.json
verseengine-20261201T143512Z-before_import.archive.gz
verseengine-20261201T143512Z-before_import.json
verseengine-20261201T143958Z-after_import.archive.gz
verseengine-20261201T143958Z-after_import.json
erasures.jsonl                                           journal des effacements (jamais supprimé)
```

- Le **nom** porte l'heure de début (UTC, à la seconde) et la raison : la rétention ne lit que le
  nom, elle fonctionne même si un `.json` manque.
- Pendant la copie, l'archive s'appelle `….archive.gz.partial` ; elle n'est renommée qu'après la
  fin réussie de `mongodump`. Une archive sans `.partial` est donc complète.
- Le nom de l'univers n'est **jamais** dans le nom du fichier (caractères quelconques) : il est
  dans les métadonnées.
- Fichiers créés en mode `0600` dans un dossier `0700` (ils contiennent toute la base du jeu).

### Métadonnées (`.json`)

```json
{
  "format": 1,
  "archive": "verseengine-20261201T143512Z-before_import.archive.gz",
  "reason": "before_import",
  "started_at": "2026-12-01T14:35:12Z",
  "finished_at": "2026-12-01T14:35:19Z",
  "duration_ms": 7012,
  "size_bytes": 1834221,
  "command": "mongodump --db VerseEngine --excludeCollection music_files.files --excludeCollection music_files.chunks --archive --gzip",
  "universe_id": "6750c0ffee0000000000abcd",
  "universe_name": "Terres d'Ys",
  "user_id": "123456789012345678"
}
```

- `reason` : `scheduled` (horaire), `before_import`, `after_import`, `before_map_edit`, `after_map_edit` (édition de la carte, `MAP_EDIT_SPEC.md`), `music`.
- `command` : options de `mongodump` utilisées (sans paramètre de connexion). Pour `music`, la
  liste des collections exclues (toutes sauf les fichiers audio) y figure.
- `universe_id`, `universe_name`, `user_id` : présents (non nuls) seulement pour les sauvegardes
  annotées. Pour un import qui **crée** l'univers, la sauvegarde `before_import` n'a pas encore
  d'identifiant (`universe_id: null`) mais porte le nom demandé.
- `user_id` est une chaîne (les identifiants Discord dépassent la précision des nombres JSON).

## Sauvegardes annotées (imports de carte)

Point d'appel : la tâche de fond de l'import (`src/activity/import_exec.rs`, `execute_route`),
qui est **le seul chemin** de génération d'univers depuis une carte :

1. `before_import` : juste avant `execute` (avant toute création d'univers, de salon ou
   d'écriture en base). L'import attend la fin de la sauvegarde (la barre de progression reste
   au début pendant ce temps).
2. `after_import` : juste après un import **réussi**. Après un échec, l'import a été défait : la
   sauvegarde `before_import` suffit.

Si la sauvegarde `before_import` échoue (disque plein, `mongodump` absent…), l'import
**continue** et l'échec est journalisé : les sauvegardes ne doivent pas empêcher de jouer. Si les
sauvegardes sont désactivées (`BACKUP_DIR` absent), rien n'est fait.

La création d'un univers vide (`/create_universe`, `src/provisioning/universe.rs`) ne modifie
aucune donnée existante : pas de sauvegarde annotée (la sauvegarde horaire suffit).

## Sauvegarde partielle (par univers) : non

Une sauvegarde d'un seul univers est techniquement possible
(`mongodump --db VerseEngine --collection <c> --query '{"universe_id": …}'`, collection par
collection), mais :

- il faudrait un `--query` par collection, chaque collection n'ayant pas forcément `universe_id` ;
- restaurer un seul univers dans une base **en service** est risqué : il faut d'abord supprimer
  ses documents dans chaque collection, sans toucher aux autres univers, pendant que le bot
  écrit ; une collection oubliée laisse des références cassées ;
- les données d'un univers sont aussi liées à Discord (salons, rôles), que la base ne restaure pas.

On fait donc des **sauvegardes de toute la base du jeu** (les fichiers audio à part). Pour récupérer un univers, on restaure
l'archive dans une **base séparée** (voir DEPLOY.md, « Sauvegardes ») et on recopie à la main
ce qu'il faut.

## Variables d'environnement

| Variable | Défaut | Rôle |
|---|---|---|
| `BACKUP_DIR` | *(absente : sauvegardes désactivées)* | Dossier des archives. Dans `docker-compose.yml` : `/backups` (volume `backups`). |
| `BACKUP_MONGODUMP` | `mongodump` | Chemin de l'exécutable `mongodump`. |
| `BACKUP_TIMEOUT_SECS` | `1800` | Durée maximale d'une sauvegarde ; au-delà, `mongodump` est arrêté et l'archive partielle supprimée. |
| `MONGODB_USER`, `MONGODB_PASSWORD`, `MONGODB_HOST`, `MONGODB_PORT`, `MONGODB_AUTH_SOURCE` | comme le bot | Connexion (mêmes valeurs et mêmes défauts que `src/database/db_client.rs`). |

Au démarrage, si `BACKUP_DIR` est absent, si le dossier ne peut être créé ou écrit, ou si
`mongodump` ne répond pas à `--version`, un avertissement est journalisé et les sauvegardes sont
**désactivées** ; le bot démarre normalement.

## Sécurité

- **Mot de passe jamais sur la ligne de commande** (visible dans `ps`) : il est écrit dans un
  fichier YAML temporaire (`password: "…"`), créé en `0600` dans le dossier temporaire (`/tmp`,
  un tmpfs dans le conteneur), passé par `--config`, et supprimé dès la fin de `mongodump`
  (même en cas d'échec ou de dépassement du délai). Utilisateur, hôte, port et base
  d'authentification (non secrets) sont passés en arguments.
- Ni le mot de passe ni le contenu du fichier de configuration ne sont journalisés ; en cas
  d'échec, seules les dernières lignes de la sortie d'erreur de `mongodump` sont journalisées.
- Les archives contiennent **toute** la base du jeu (tous les univers ; pas la base `admin` ni
  ses utilisateurs, qui viennent de `MONGODB_USER` / `MONGODB_PASSWORD`) : dossier `0700`,
  fichiers `0600`, volume Docker dédié. Aucune interface ne les
  expose : les admins d'univers ne doivent jamais voir les données d'un autre univers.
- Copier les archives **hors de la machine** (autre disque, stockage distant chiffré) reste à la
  charge de l'exploitant : une sauvegarde sur le même disque ne protège pas d'une panne disque.

## Restauration

Procédure testée dans `docs/activity/DEPLOY.md`, section « Sauvegardes ». En résumé :

- **Inspecter d'abord** : restaurer dans une base séparée
  (`--nsInclude 'VerseEngine.*' --nsFrom 'VerseEngine.*' --nsTo 'VerseEngine_restore.*'`).
- **Restauration complète** (bot arrêté) :
  `mongorestore --archive=<régulière> --gzip --nsInclude 'VerseEngine.*' --drop`. `--drop` ne
  vide que les collections présentes dans l'archive : les fichiers audio en place sont gardés.
- **Musiques** (facultatif, si les fichiers audio sont perdus) :
  `mongorestore --archive=<music> --gzip --nsInclude 'VerseEngine.music_files.*' --drop`.

### Restauration et effacements

Une sauvegarde contient les données effacées depuis (personnage supprimé par son joueur, univers
supprimé). Restaurer les ferait revenir : chaque effacement est donc noté dans
`<BACKUP_DIR>/erasures.jsonl` (`src/erasure.rs`), **hors de la base** (une restauration ne le
touche pas), une ligne JSON par effacement : `{ at, kind: character|universe, universe_id,
user_id? }`. Le fichier ne contient que des identifiants ; il n'est jamais purgé par la rétention.

Après **toute** restauration complète, avant de relancer le bot :

```bash
RpBot_reborn reapply-erasures <nom de l'archive restaurée>   # ou des secondes Unix
```

Le binaire refait les effacements notés depuis la date de l'archive (une heure de marge) puis
s'arrête sans lancer le bot. Refaire un effacement déjà fait est sans effet. Personnage : comme
la suppression par le joueur (personnage, inventaire, groupe, données du joueur, échanges
terminés, propriétés rendues à l'univers), sans toucher à Discord (rôles déjà retirés). Univers :
tout document qui porte son identifiant, dans toutes les collections, et ses fichiers.

## Questions ouvertes

- Échec de la sauvegarde `before_import` : l'import continue (choix actuel). Faut-il plutôt
  refuser l'import ?
- Copie hors machine : à organiser par l'exploitant (pas faite par le bot).
