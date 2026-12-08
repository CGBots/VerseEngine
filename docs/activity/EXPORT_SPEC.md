# Export et import d'univers — cahier des charges

Rédigé le 01/12/2026. Besoin exprimé : « Sauvegarde et export d'univers : un fichier unique (carte, objets, recettes, réglages) pour dupliquer un univers ou repartir d'un modèle — super important. »

Complète `IMPORT_SPEC.md` (import de carte, dont on réutilise toute la chaîne de création) et `SHOP_SPEC.md` (adminshops, monnaie).

## 1. Objectif

- **Exporter** un univers dans **un seul fichier** : le *monde* (réglages, stats, lieux, routes, zones, objets, recettes, tables de fouille, adminshops, carte), sans les joueurs.
- **Créer un nouvel univers** à partir de ce fichier, sur un serveur choisi, par **l'assistant d'import** de l'activité : mêmes écrans (aperçu, serveurs, double vérification par le nom), même barre de progression et même **retour en arrière complet** en cas d'erreur.

## 2. Décisions

| # | Sujet | Décision |
|---|-------|----------|
| X1 | Droits | **Mêmes droits que l'import de carte** (`require_importer` : administrateur du serveur ou créateur de l'univers, recalculés à chaque requête). Le fichier dévoile toute la carte, routes secrètes comprises, comme la sauvegarde `.map` (déjà réservée à ces droits). `admin_panel::require(Need::Edit)` exclurait le créateur non administrateur, qui est pourtant le premier concerné. |
| X2 | Contenu | Le **monde** seulement (§ 4). **Exclus** : personnages, inventaires, voyages, routes connues, échanges, vols, objets protégés, fouilles et fabrications en cours, tentatives de voyage, journal des opérations, adminshops : `created_by`. Raisons : ce sont des données **personnelles** (identifiants Discord, activité des joueurs) qu'on ne doit pas faire circuler dans un fichier ; elles n'ont pas de sens dans un autre univers (les joueurs n'y sont pas, leurs identifiants de lieux et de salons changent) ; et un modèle doit repartir de zéro. |
| X3 | Objets posés (`placed_items`) | **Exclus** pour l'instant : ce sont des objets de joueurs (avec propriétaire et contenu) ou des installations d'admin rattachées à des salons. À reprendre si le besoin se confirme (§ 9). |
| X4 | Musique | **Exclue** : les pistes (GridFS) pèsent jusqu'à 200 Mio chacune ; le fichier deviendrait inutilisable (pièce jointe Discord de 10 Mo, envoi de 32 Mio au plus). Les pistes se renvoient depuis la fenêtre musique. |
| X5 | Fond de carte (image) | **Exclu** (jusqu'à 15 Mio). Le rendu façon Azgaar (`style`) et le relief, eux, sont dans le fichier. |
| X6 | Sauvegarde `.map` | **Facultative** (case cochée par défaut dans l'activité) : la dernière sauvegarde gardée (`map_sources`), si elle fait au plus **8 Mio**. À l'import, elle est gardée avec le nouvel univers et envoyée au créateur, exactement comme après un import Azgaar. |
| X7 | Références | **Jamais d'identifiant Discord ni d'`ObjectId`** dans le fichier : chaque entité a une **clé locale** (`id`, entier, unique dans sa section) ; les références pointent ces clés. À l'import, tout est **recréé** et **remappé** (nouvelles catégories, salons, rôles, `ObjectId`). |
| X8 | Import | **Uniquement vers un nouvel univers**, sur un serveur relié à aucun univers (comme la création par import, I2). Fusion dans un univers existant : hors champ (§ 9). |
| X9 | Chaîne de création | **Celle de l'import de carte**, sans duplication : le fichier devient une carte en attente (`Draft`) avec ses lieux (bourgs) et ses routes « dessinées » (`explicit_roads`, comme une carte générée). Répartition sur plusieurs serveurs, budget Discord, choix des serveurs, double vérification, tâche de fond, progression et retour en arrière : inchangés. Le monde (stats, objets…) est écrit dans **la même transaction** que la carte, au point de non-retour : tout ou rien. |
| X10 | Réglages à l'import | Nom, vitesse du temps et brouillard sont **préremplis** depuis le fichier et modifiables dans l'assistant (I14). Les autres réglages (vol, délai des tentatives de voyage, monnaie) sont repris tels quels. L'origine du temps repart d'aujourd'hui (comme toute création). |
| X11 | Salons hors lieu | Les zones (`areas`) et tables de fouille liées à un **salon ajouté à la main** dans un lieu ne peuvent pas être recréées (le salon n'existe pas dans le nouvel univers) : elles sont rattachées au **salon générique** du lieu s'il est libre, sinon ignorées. L'aperçu le signale. Un salon qui n'appartient à aucun lieu ni à aucune route est ignoré dès l'export (compté). |
| X12 | Fiches des lieux | Brouillon et texte publié repris ; les posts du forum wiki (identifiants Discord) non. Il suffit de republier. |
| X13 | Modificateurs | Les modificateurs **temporaires** (`end_timestamp`) sont un état de jeu : non exportés. Les permanents sont repris, leur stat remappée ; leur source devient l'entité qui les porte. |
| X14 | Envoi depuis Discord | `/univers exporter` (`universe_export`) : le fichier est envoyé **en message privé** à l'admin. Limite de pièce jointe : 9 Mio ; au-delà, le fichier part **sans** la sauvegarde `.map` ; s'il reste trop gros, un message l'indique (téléchargement depuis l'activité). |

## 3. Format du fichier

Un fichier **JSON compressé en gzip** (`<univers>.verseengine.json.gz`). L'import accepte aussi le JSON non compressé.

```json
{
  "format": "verseengine.universe",
  "format_version": 1,
  "exported_at": 1764547200,
  "universe_name": "Terres de Moria",
  "settings": { "time_modifier": 100, "fog_enabled": true, "theft_delay_secs": 86400,
                "theft_ping_victim": false,
                "travel_attempt_cooldown_secs": 300, "currency_item": 4 },
  "stats":   [{ "id": 0, "name": "speed", "base_value": {"I64": 3}, "formula": null,
                "min": {"I64": 0}, "max": null, "modifiers": [] }],
  "items":   [{ "id": 4, "name": "Pièce d'or", "usage": "None", "effects": [], "description": null,
                "secret_informations": null, "image": null, "inventory_size": 0, "value": 1 }],
  "places":  [{ "id": 1, "name": "Bree", "x": 120.5, "y": 80.0, "z": 0.4, "azgaar_burg_id": 12,
                "capital": false, "description": "…", "published": {"text": "…", "at": 1764000000},
                "modifiers": [{ "stat": 0, "value": {"F64": 1.5}, "kind": "Multiplier", "level": "Place" }] }],
  "roads":   [{ "id": 0, "a": 1, "b": 2, "distance": 40, "secret": false,
                "path": [[120.5, 80.0], [150.0, 95.0]], "modifiers": [] }],
  "areas":   [{ "target": {"kind": "central", "place": 1}, "modifiers": [] }],
  "recipes": [{ "name": "Épée", "ingredients": [[2, 5]], "result": [[1, 6]], "tools_needed": [7],
                "delay": 60, "raw_text": "…" }],
  "loot_tables": [{ "target": {"kind": "place", "place": 1}, "entries": [ … ], "raw_text": "…",
                    "rate_limit": null, "delay": null }],
  "shops":   [{ "place": 1, "name": "Forge", "entries": [{ "item": 6, "buy_price": 30, "sell_price": null, "stock": 5 }] }],
  "map": { "source": "Azgaar", "width": 1000, "height": 600, "terrain": null, "zone": null,
           "style": null, "kept": { … } },
  "map_source": { "name": "Moria", "data": "<base64>" },
  "skipped": { "channels": 0, "timed_modifiers": 2 }
}
```

- `format` et `format_version` : un fichier d'une version **plus récente** que celle du bot est refusé (`activity__universe_file_version`). Chaque évolution incompatible incrémente la version ; l'import garde la lecture des versions antérieures.
- Cibles (`target`) d'une zone ou d'une table de fouille : `place` (catégorie du lieu), `central` (salon générique du lieu), `road` (salon de la route), `place_channel` (`place` + `name` : salon ajouté à la main, X11).
- Recettes : `ingredients` et `result` sont des paires `[quantité, objet]` ; `tools_needed` des objets. Les tables de fouille désignent les objets **par leur nom** (comme dans la commande slash) : chaque nom doit exister dans `items`.
- Carte : relief `terrain` (0–255) et rendu `style` tels qu'enregistrés (`universe_maps`). Un univers sans carte enregistrée reçoit son placement calculé (`computed_map`), comme l'activité l'affiche.
- `skipped` : ce que l'export n'a pas pu reprendre (information seulement).

## 4. Contenu exporté

| Collection | Repris | Laissé |
|---|---|---|
| `universes` | vitesse du temps, brouillard, vol (délai, mention), délai des tentatives de voyage, monnaie (clé d'objet) | identifiant, créateur, dates |
| `stats` | nom, valeur de base, formule, min, max, modificateurs permanents | identifiants |
| `items` | nom, usage, effets, description, informations secrètes, image, taille d'inventaire, valeur | post wiki, inventaire |
| `places` | nom, position (x, y, z, bourg Azgaar), capitale, fiche (brouillon et texte publié), modificateurs | serveur, catégorie, rôle, salon, posts wiki |
| `roads` | lieux, distance, secret, tracé, modificateurs | serveur(s), salon, nom (recalculé) |
| `areas` | cible, modificateurs | identifiant de salon |
| `recipes` | nom, ingrédients, résultat, outils, durée, texte | posts wiki, `tool_id` |
| `loot_tables` | cible, entrées, texte, limite, délai | dernières fouilles (`last_loot`) |
| `admin_shops` | lieu, nom, rayon (prix, stock) | créateur, date |
| `universe_maps` | source, dimensions, relief, zone, rendu, informations gardées | fond (image), empreinte |
| `map_sources` | la dernière sauvegarde `.map` (X6) | les plus anciennes |

## 5. Validation (le fichier est une entrée non fiable)

Taille : **32 Mio** envoyés au plus (comme une carte), **128 Mio** une fois décompressé (bombe gzip). Lecture hors du fil asynchrone. Champs inconnus refusés (`deny_unknown_fields`).

**Extensions** : `extensions` (facultatif) range les sections propres à un bot dérivé, `nom` →
contenu libre (32 sections au plus, nom en `a-z0-9._-`, 64 caractères). Une section que ce bot ne
lit pas (`known_extension`) est ignorée, jamais refusée ; l'assistant d'import la signale
(`ignored_extensions` du résumé). Le même fichier passe ainsi d'un bot à l'autre.

| Contrôle | Règle |
|---|---|
| Version | `format` exact, `1 ≤ format_version ≤ 1` |
| Nom de l'univers | 1 à 100 caractères |
| Comptes | lieux 1 à 5 000 ; routes ≤ 20 000 ; stats ≤ 1 000 ; objets ≤ 20 000 ; recettes, tables de fouille, zones ≤ 10 000 ; shops ≤ 5 000 (20 par lieu, 200 objets en rayon) ; modificateurs ≤ 100 par entité ; points de tracé ≤ 10 000 par route, 1 000 000 en tout |
| Noms | sans caractère de contrôle ; lieux 1 à 100 (limite de Discord) ; objets 1 à 100 et uniques ; stats 1 à 100 et uniques ; recettes 1 à 100 et uniques ; shops 1 à 50, uniques par lieu |
| Textes | descriptions ≤ 4 000 ; informations secrètes ≤ 1 024 ; image ≤ 1 000 ; formule ≤ 1 000 ; textes bruts ≤ 20 000 ; valeurs texte ≤ 1 000 |
| Références | clés uniques par section ; chaque référence (stat, objet, lieu, route, monnaie, nom d'objet d'une table) existe ; route entre deux lieux distincts ; une seule table de fouille et une seule zone par cible |
| Nombres | finis ; distance de 1 à 10 000 000 ; probabilités entre 0 et 1, min ≤ max ; vitesse du temps de 1 à 10 000 % ; délais ≤ 10 ans ; dimensions de carte > 0 et ≤ 1 000 000 |
| Carte | relief : `cols × rows` cases (≤ 2 048 de côté) ; rendu : grilles cohérentes, cellules du pack cohérentes, ≤ 100 000 rivières ; zone ≤ 500 points |
| `.map` | ≤ 32 Mio une fois décodée |

Limites de Discord : celles de l'import (§ 4 et 7.4 de `IMPORT_SPEC.md`), appliquées par le même plan (60 lieux par serveur, budget de salons et de rôles, serveurs à fournir).

## 6. Déroulé de l'import

1. `POST /api/admin/import/universe-file` (corps : le fichier, 32 Mio au plus) : droits (X1), serveur sans univers (X8), lecture et validation (§ 5). Le fichier devient une carte en attente : lieux → bourgs (clé + 1), routes → routes dessinées (distance du fichier, tracé), avec le monde attaché. Réponse : celle d'un envoi de carte, plus `universe_file` (nom, réglages, comptes, routes secrètes, avertissements).
2. Aperçu (`/plan`) : celui de l'import. Pour un fichier d'univers, le serveur **impose** tous les lieux (pas de lasso ni de sélection), les secrets du fichier et le mode « remplacer » sans existant.
3. Exécution (`/execute`) : univers créé (nom saisi, vitesse et brouillard choisis), serveurs, lieux, routes, puis **une transaction** : carte (celle du fichier, positions remappées), réglages de l'univers, stats (la stat `speed` créée avec l'univers est mise à jour), objets, fiches et modificateurs des lieux, secrets et modificateurs des routes, zones, recettes, tables de fouille, adminshops. Échec : tout est défait (Discord et base). Le retour en arrière d'un univers créé supprime aussi ses objets, recettes, tables, shops, zones et carte (tâche interrompue par un arrêt du bot).
4. Après : sauvegarde `.map` gardée et envoyée (si présente), sessions reliées au nouvel univers.

## 7. Écrans

- **Réglages de l'univers** (mode admin) : section « Exporter l'univers » : case « inclure la sauvegarde .map », boutons **Télécharger** et **Recevoir en message privé** (le téléchargement peut être bloqué par le client Discord ; le message privé marche partout).
- **Assistant d'import**, serveur sans univers : quatrième choix **« Créer depuis un fichier d'univers »** → choix du fichier → aperçu (lieux et routes du fichier, comptes du monde, avertissements) → serveurs → récapitulatif et nom à saisir → progression.

## 8. Routes

| Route | Droits | Rôle |
|---|---|---|
| `GET /api/admin/universe/export?map_source=true` | X1 | le fichier (`application/octet-stream`, `Content-Disposition: attachment`) |
| `POST /api/admin/universe/export/send` `{map_source}` | X1 | envoi en message privé (X14) |
| `POST /api/admin/import/universe-file` | X1, serveur sans univers | lecture, validation, carte en attente |

Débit : 1 action par seconde soutenue (limiteur d'écriture), comme l'import.

## 9. Pas fait / pistes

- Fusion d'un fichier dans un univers **existant** (ajouter des objets, des recettes… d'un modèle) : demanderait des règles de conflit (noms existants).
- Recréer les **salons ajoutés à la main** dans les lieux (X11), au lieu de rattacher au salon générique.
- Objets posés d'admin (X3), musique (X4), fond de carte (X5) en option, avec plafond.
- Export programmé (sauvegarde régulière) : le format s'y prête.
