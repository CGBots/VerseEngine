# Édition de la carte — cahier des charges

Rédigé le 01/12/2026, complété le 02/12/2026 (réponses du propriétaire du produit : § 9 et décisions M4, M6, M9, M14, M15, M16). Besoin : « édition de la carte » — rouvrir la carte Azgaar d'un univers dans l'activité, la modifier, et appliquer les changements à l'univers sans le recréer.

Complète `IMPORT_SPEC.md` (import, ré-import, retraits E6, Azgaar dans l'activité E9 : toute la chaîne est réutilisée), `BACKUP_SPEC.md` (sauvegardes annotées) et `AUDIT_SPEC.md` (journal).

## 1. Objectif

Un admin (créateur de l'univers ou administrateur, mêmes droits que l'import, I1) :

1. rouvre la **sauvegarde `.map` gardée** de l'univers (`map_sources`, la plus récente) dans **Azgaar intégré** à l'activité ;
2. la modifie : ajouter, renommer, déplacer, supprimer des **bourgs** (= lieux) et des **routes** ;
3. l'envoie : l'activité affiche la **différence** avec l'univers actuel (créé, renommé, modifié, supprimé), puis l'applique après la double vérification (saisie du nom de l'univers, I12).

Ce qui n'est pas sur la carte (objets, recettes, stats, boutiques, réglages, personnages, lieux et routes ajoutés à la main) **n'est pas touché**.

## 2. Décisions

| # | Sujet | Décision |
|---|-------|----------|
| M1 | Machinerie | **Celle de l'import**, sans chaîne parallèle : un mode de plan de plus, `ImportMode::Edit` (`mode: "edit"`). Envoi de la carte (`POST /api/admin/import/map`), aperçu (`/plan`), exécution (`/execute`), tâche de fond, progression, retour en arrière : inchangés. |
| M2 | Référence de la différence | La **dernière sauvegarde `.map` gardée** (la « carte d'origine », `PreviousMap` : distance de chaque route candidate), et non seulement l'univers. Raison : une distance retouchée ou une route supprimée à la main ne doit pas être écrasée par une carte qui n'a pas changé à cet endroit. Les noms, eux, suivent la carte (M4). |
| M3 | Lieux | Bourg connu (rattaché par `azgaar_burg_id`) : **gardé**. Nouveau bourg : **créé** (rôle, catégorie, salon générique, comme l'import). Bourg disparu (supprimé dans Azgaar, `removed`) : **lieu supprimé** avec le traitement d'E6 (§ 4). Bourg déplacé : nouvelle position. |
| M4 | Renommage | **La carte envoyée est la source de vérité au moment de l'édition** : un lieu dont le nom diffère de son bourg prend le nom du bourg (`edit_rename`), même si le bourg n'a pas été renommé dans Azgaar. Nom coupé à 100 caractères (limite de Discord) ; vide : ignoré. Comme la sauvegarde rouverte porte toujours les noms actuels des lieux (§ 9 : synchronisation, et correction à l'ouverture), une édition sans retouche ne renomme rien. Une sauvegarde venue d'ailleurs (ancien fichier reçu en message privé) avec d'anciens noms les rétablit : l'aperçu le montre avant validation. |
| M5 | Routes | Candidates calculées comme à l'import (réseau Azgaar, détours retirés). Route existante : **gardée** ; sa distance devient celle de la carte **seulement si la route de la carte d'origine a été redessinée** (distance différente de celle de la carte d'origine). Sinon — route inchangée, ou route absente de la carte d'origine (ajoutée à la main puis tracée, M14, M16) — la distance de l'univers est gardée. Secret changé dans l'aperçu : mise à jour. Nouvelle route : créée. |
| M6 | Routes supprimées | Retirées : les routes qui touchent un lieu supprimé, et celles **de la carte d'origine** qui n'y sont plus. Une route absente de la carte d'origine (route d'un lieu sans bourg) n'est jamais retirée. **Route supprimée à la main** (présente sur la carte d'origine, absente de l'univers, entre deux lieux de la carte) : **pas recréée** tant que la carte ne change pas à cet endroit (même distance) ; redessinée dans Azgaar, elle est recréée. Ne s'applique pas aux routes maritimes (absentes de l'univers parce que la case était décochée). Aucune commande ne supprime ni ne modifie une route aujourd'hui : la règle couvre une suppression faite en base ou par une future commande. |
| M7 | Routes maritimes | Case « routes maritimes » décochée par défaut : routes terrestres, **plus les routes maritimes déjà dans l'univers** (un import fait avec la case cochée ne les perd pas). Cochée : toutes, comme à l'import. Le « type » d'une route n'est pas enregistré à part : son tracé l'est (`road_paths`). |
| M8 | Secrets | L'aperçu part des **secrets actuels** de l'univers (`GET /api/admin/map-edit` les donne par paire de bourgs) ; un clic sur une route la rend secrète ou publique, comme à l'import. |
| M9 | Zone et informations gardées | **Zone : modifiable.** L'aperçu part de la zone enregistrée (`GET /map-edit` la donne) ; l'admin peut la retracer au lasso ou l'effacer (toute la carte). Un lieu dont le bourg sort de la zone est **supprimé** comme un bourg disparu (E6), et montré à part dans l'aperçu (« hors de la nouvelle zone »). Répartition : les lieux existants restent **fixés sur leur serveur** et les routes existantes sur leur serveur hôte (partition à lieux épinglés, § 7.4 d'IMPORT_SPEC) : aucun salon configuré n'est déplacé ; seuls les nouveaux lieux sont répartis. La nouvelle zone est enregistrée (rendu masqué hors zone). Informations d'Azgaar gardées (`kept`) : imposées. Pas de rattachement ni de mode dans l'écran d'édition. |
| M10 | Même carte | La carte envoyée doit être **la même carte Azgaar** : mêmes dimensions (±1) et même graine quand elle est lisible des deux côtés (Azgaar la garde d'une sauvegarde à l'autre). Sinon : `activity__map_edit_other_map` (utiliser l'import). |
| M11 | Pas de sauvegarde gardée | Univers importé avant que les `.map` soient gardées (`activity__map_edit_no_source`), ou carte générée / calculée (`activity__map_edit_not_azgaar`) : l'écran l'explique et propose **l'import normal** (qui gardera la sauvegarde pour la prochaine fois). |
| M12 | Serveurs | Les serveurs de l'univers (ceux de ses lieux et routes) sont **ajoutés d'office** au plan, juste après le serveur courant : leurs lieux y sont fixés. De nouveaux lieux peuvent demander un serveur de plus (Q11 : l'écran le demande, comme à l'import). |
| M13 | Lieux et routes ajoutés à la main | Gardés, avec leur **position** et leur **tracé** dans `universe_maps` (`keep_untouched`) : la carte recalculée ne les connaît pas, mais elle ne les efface pas. |
| M14 | Route ajoutée par commande (`/route nouvelle_route`, `/road create_road`) | Écrite dans la sauvegarde gardée (§ 9) si ses deux lieux ont un bourg : elle apparaît dans Azgaar et la différence l'apparie comme une route importée (par paire de bourgs), donc ni ajout ni suppression à la prochaine édition ; sa distance (celle de la commande) est gardée tant que la route n'est pas redessinée (M5). Lieu sans bourg (créé à la main) : rien n'est écrit à la création ; la route est tracée à la prochaine ouverture de l'édition, avec le bourg de ce lieu (M16). |
| M16 | Lieux faits à la main (sans bourg) | À l'ouverture de l'édition, **un bourg leur est créé dans Azgaar**, et leurs routes y sont tracées (§ 10). Le bourg porte le nom du lieu et la marque `verseengine_place` (catégorie du lieu) ; la différence le rattache à ce lieu (ni création ni suppression). Une fois l'édition validée, la sauvegarde gardée contient ce bourg et `universe_maps` le lie au lieu : le placement automatique ne se refait pas. Édition abandonnée : il se refait à la prochaine ouverture. |
| M15 | Sauvegarde après une édition | **Pas envoyée** en message privé. Elle est gardée, et le **créateur** reçoit un rappel : comment la demander (activité, mode administrateur → « Carte de l'univers » → « M'envoyer le .map en message privé », ou `/univers exporter` / `/universe export`, dont le fichier contient la sauvegarde). L'import, lui, garde l'envoi de la sauvegarde (code distinct : `keep_and_send` pour l'import, `keep_and_remind` pour l'édition). |

## 3. Renommage sur Discord (M4)

- Base, **dans la transaction** de l'import (point de non-retour) : `places.name`, et `roads.road_name` des routes qui touchent un lieu renommé (`lieu1-lieu2`, 100 caractères au plus ; `renamed_roads`).
- Les routes **créées** par l'édition portent déjà le nouveau nom (le lieu est renommé avant la création des routes).
- Discord, **après** la transaction et les suppressions (phase `Renaming` de la progression) : rôle du lieu, catégorie du lieu, salon de chaque route renommée (`provisioning/rename.rs`). Le salon générique (`place-centrale`) ne porte pas le nom du lieu : inchangé.
- Limites de débit (`IMPORT_SPEC.md` § 7.2) : un renommage ne consomme **pas** le quota de 250 créations de rôles. Discord limite en revanche le renommage d'un même salon (environ 2 par 10 minutes) ; serenity respecte `Retry-After`, et une attente imposée de plus de 5 minutes (`MAX_DISCORD_WAIT`) **abandonne ce renommage** : il est journalisé, la base est déjà à jour, le reste continue. Renommer à la main sur Discord rattrape l'écart.
- **Forum wiki** : les posts d'un lieu renommé sont **republiés** (titre du fil et fiche) avec le **texte déjà publié** (pas le brouillon en cours), comme un renommage d'objet met à jour le fil de l'objet (`rename_item`). Un lieu jamais publié : rien (`place::rename::republish_wiki`).

## 4. Suppressions (M3, M6)

Exactement le traitement d'E6 (`import_removal.rs`, `IMPORT_SPEC.md` § 15), dans la même transaction :

- objets posés dans un lieu supprimé : **rendus** à leur propriétaire avec leur contenu (par défaut) ou **détruits** (choix de l'admin) ; sans propriétaire : détruits, après confirmation (Q2) ;
- salons, catégorie et rôle du lieu, salons des routes supprimés de Discord après la transaction ;
- `known_roads`, playlists de musique, zones (`areas`), adminshops du lieu : nettoyés.

**Voyages (règle retenue pour l'édition)** :

| Situation | Effet |
|---|---|
| Groupe **dans** un lieu supprimé | Déplacé au **lieu de départ** choisi par l'admin (obligatoire s'il y en a), rôle de ce lieu donné. |
| Groupe **en route** sur une route supprimée | Voyage **annulé** ; le groupe est **ramené au lieu d'où il est parti** s'il est gardé, sinon à sa **destination** si elle est gardée (`return_place`), sinon au lieu de départ choisi. Rôle du lieu d'arrivée donné. L'aperçu compte ces joueurs à part (`returned`). |
| Groupe en route sur une route **modifiée** (distance) | Le voyage continue ; son étape est **recalculée** avec la nouvelle longueur (`refresh_moving_groups_of`, comme après un changement de vitesse du temps). |

Le salon d'une route supprimée disparaît : la permission individuelle d'accès part avec lui.

## 5. Déroulé

1. `GET /api/admin/map-edit` (droits de l'import) : `available`, `reason` (clé), `source` (sauvegarde gardée), `secret` (paires de bourgs des routes secrètes), `universe_name`.
2. `GET /api/admin/map-edit/source` : la sauvegarde (`application/octet-stream`, `no-store`, limiteur d'écriture), **avec les noms actuels des lieux** (bourgs renommés à la volée si une synchronisation a été manquée ; la sauvegarde gardée n'est pas réécrite). Jamais servie aux joueurs (elle dévoile toute la carte).
3. L'activité la confie à Azgaar (`verseengine:load-request` → `Services.Load.uploadMap`, réponse `verseengine:loaded` à la fin du chargement). Sans réponse en 90 s : message, et repli (recevoir la sauvegarde en message privé, l'ouvrir avec « Charger » dans Azgaar).
4. « Envoyer cette carte à VerseEngine » : `POST /api/admin/import/map` (contrôles habituels).
5. `POST /api/admin/import/plan` `{mode: "edit", secret, include_sea, servers, setup, zone}` : plan, `removal`, et `edit` (listes nommées : `created_places`, `renamed_places`, `removed_places`, `out_of_zone_places`, `created_roads`, `updated_roads` avec distance et secret avant/après, `removed_roads`).
6. Confirmation par le nom de l'univers, puis `POST /api/admin/import/execute` (même corps que l'import, `removal` compris).
7. Tâche de fond : sauvegarde **`before_map_edit`** ; créations (lieux, routes) ; **une transaction** (mises à jour des routes, renommages, carte `universe_maps` recalculée — rendu vectoriel, relief, positions, tracés, zone — et suppressions) ; suppressions puis renommages sur Discord, posts wiki des lieux renommés republiés ; la sauvegarde `.map` modifiée **devient la sauvegarde gardée** (attendu avant la fin : c'est la référence de la prochaine édition ; rappel au créateur, M15) ; sauvegarde **`after_map_edit`** ; journal **`map.edit`** ; voyages recalculés si une route a changé ; évènement `map_updated` (les cartes ouvertes se rechargent).
8. Échec avant la transaction : retour en arrière complet de ce qui a été créé (I13), rien d'autre n'a changé.

Tâche de provisionnement de type `map_edit` (journal en base, défaite au redémarrage si le bot s'arrête au milieu, comme `map_import`).

## 6. Journal et sauvegardes

- `map.edit` (domaine `map`) : `map` (nom de la carte), `places_created`, `places_renamed`, `places_removed`, `roads_created`, `roads_updated`, `roads_removed`.
- `map.place_rename` : lieu renommé hors édition (§ 9) : `from`, `to`, `source` (`category`, `role` ou `bot`), `roads` (routes renommées).
- Sauvegardes annotées `before_map_edit` / `after_map_edit` : mêmes règles que `before_import` / `after_import` (gardées au moins 30 jours).

## 7. Écrans

- Mode admin : bouton **« Modifier la carte de l'univers dans Azgaar »** en tête de l'assistant « Carte de l'univers » (créateur ou administrateur).
- Azgaar s'ouvre avec la carte de l'univers ; texte d'aide propre à l'édition.
- Aperçu : la carte (clic sur une route : secrète ou publique ; lasso pour retracer la zone, partant de la zone enregistrée), case « routes maritimes », serveurs, section **« Changements »** (rubriques dépliables avec les noms ; « aucun changement » si rien ne change), section « Lieux existants supprimés » d'E6 si besoin.
- Récapitulatif : changements, avertissement de suppression, saisie du nom de l'univers, bouton « Appliquer les modifications ». Progression : création, suppression, **renommage**.

## 8. Tests

- Logique pure : `import_plan` (`an_edit_is_a_diff_against_the_stored_map`, `an_edit_without_change_changes_nothing_and_keeps_sea_roads_already_there`, `a_place_takes_the_name_of_its_burg`, `a_new_lasso_removes_the_places_outside_and_keeps_every_existing_place_on_its_server`, `the_previous_map_lists_names_and_road_distances`, route supprimée à la main non recréée), `azgaar_file` (`burgs_are_renamed_in_the_save_and_nothing_else_changes`, `a_hand_made_road_is_written_into_the_save_once`, `burgs_created_for_universe_places_are_found`), `placement` (trilatération, une route vers les terres libres, aucune route, ordre et échelle), `map_edit` (placement et routes à tracer, rattachement), `place::rename` (pas de boucle), `map_edit` (disponibilité, même carte, secrets par paire, positions et tracés gardés), `import_removal` (`an_edit_sends_travellers_back_to_a_kept_place`), `provisioning::rename`, `backup::naming`, `admin_import` (serveurs de l'univers ajoutés).
- Intégration (MongoDB, faux Discord, `#[ignore]`, nettoyée) : `an_edited_map_is_previewed_as_a_diff` — univers en base, `GET /map-edit`, sauvegarde servie, carte modifiée envoyée, aperçu attendu, autre carte refusée ; puis synchronisation : lieu renommé → bourg renommé dans la sauvegarde gardée (réécrite en place) et dans la sauvegarde servie ; route ajoutée à la main écrite une seule fois ; lieu fait à la main : points proposés et route à tracer, puis bourg marqué reconnu comme ce lieu à l'aperçu.
- Front : `importModel` (choix de l'édition, lignes du résumé), `azgaarBridge` (demande de chargement et réponse).
- **Pas encore vérifié** : le chargement dans le vrai Azgaar compilé (`web/azgaar/bridge.ts` modifié : il faut **recompiler Azgaar**, `web/azgaar/build.sh`, puis le front), l'exécution réelle sur Discord (renommages, suivi des évènements `channel_update` / `guild_role_update`, republication wiki), et l'ouverture dans Azgaar d'une route écrite par le bot.

## 9. Synchronisation de la sauvegarde gardée (02/12/2026)

La sauvegarde `.map` gardée reste la référence cohérente de l'univers, pour que l'édition suivante parte de l'état réel.

**Noms (dans les deux sens).** Un lieu est identifié sur Discord par sa **catégorie** (`category_id`) et son **rôle** (`role`) ; son salon générique (`place-centrale`) ne porte pas son nom et n'est pas suivi.
- Évènements `channel_update` (catégorie) et `guild_role_update` (`discord/handler.rs`, intent `GUILDS` déjà demandé) → `place::rename::on_discord_rename`.
- Si le nom reçu (coupé à 100 caractères) diffère du nom en base : `rename_place` — nom du lieu et noms des routes qui le touchent dans **une transaction**, puis l'autre objet Discord (rôle si la catégorie a été renommée, et inversement) et les salons de ses routes (mêmes services et mêmes limites que l'édition, § 3), posts wiki republiés, **nom du bourg dans la sauvegarde gardée** (`map_sync::sync_burg_names`), journal `map.place_rename`.
- **Pas de boucle** : les renommages faits par le bot (édition, rôle ou catégorie suivis) déclenchent aussi l'évènement, mais la base porte déjà ce nom : rien n'est fait (`discord_rename` compare au nom en base). Un changement de couleur, de permissions ou de position non plus.
- Commande du bot qui renomme un lieu : **aucune** aujourd'hui. `rename_place(…, source: None)` est prêt pour elle (rôle et catégorie renommés).
- Sauvegarde réécrite **en place** (`map_sources::replace_content` : même graine, nom et date, champ `patched_at`) : un renommage ne pousse pas hors des 3 gardées les sauvegardes plus anciennes. Seule la ligne 15 (bourgs) change ; une sauvegarde à jour est gardée octet pour octet. Une modification à la fois (verrou).
- **Filet de sécurité** (décision : les deux) : la sauvegarde servie pour une édition est corrigée **à l'ouverture** avec les noms actuels (renommage fait bot arrêté, ou avant cette règle). Elle n'est pas réécrite à cette occasion : l'édition validée l'enregistrera.

**Routes ajoutées à la main (M14).** Après `/route nouvelle_route` (`/road create_road`), `map_sync::add_road` écrit dans la sauvegarde gardée une route Azgaar (`azgaar_file::add_universe_road`, logique pure testée) :
- **tracé : ligne directe** entre les deux bourgs (deux points, chacun sur la cellule de son bourg), groupe `roads`, masse de terre (`feature`) reprise d'une route qui passe par l'un des bourgs, **nom** de la route de l'univers, et **marque** `verseengine_road` = identifiant du salon (une route déjà marquée n'est pas réécrite) ; liens de cellules (ligne 36) ajoutés comme Azgaar les construit (`buildLinks`). Le chemin de cellules le plus court demanderait les voisins des cellules du *pack*, que la sauvegarde ne contient pas (il faut les recalculer, `azgaar_style`) : la ligne directe est retenue, l'admin peut la retracer dans Azgaar (éditeur de routes) ;
- **appariement** : par paire de bourgs, exactement comme une route importée — la différence la reconnaît, sans ajout ni suppression ;
- sans sauvegarde gardée, ou si l'un des lieux n'a pas de bourg : rien.
- Suppression ou modification d'une route par commande : **aucune commande n'existe** aujourd'hui. Une route supprimée en base n'est pas recréée par l'édition (M6) ; sa route Azgaar reste dans la sauvegarde (une route Azgaar importée sert souvent à plusieurs routes de l'univers : on ne peut pas la retirer sans en casser d'autres).

## 10. Bourgs des lieux faits à la main (M16, 02/12/2026)

Le serveur n'exécute pas Azgaar : il **calcule où placer** chaque lieu sans bourg, et l'activité demande à Azgaar (déjà chargé avec la sauvegarde) de **créer** les bourgs avec ses propres fonctions.

**Placement (serveur, logique pure : `activity/map/placement.rs`, `map_edit::placement`)**, renvoyé par `GET /api/admin/map-edit` (`placement`) :
- candidats : les cellules de **terre** de la grille d'Azgaar (hauteur ≥ 20, lignes 6 et 7 de la sauvegarde), dans la zone enregistrée, à au moins un pas de grille de tout bourg ;
- distances voulues : celle de chaque route vers un lieu déjà placé, convertie dans l'échelle de la carte comme à l'import (`unit_to_km` × `distanceScale`, IMPORT_SPEC § 12, « Unité des distances ») ;
- coût : somme des écarts au carré (en pas de grille) entre distances voulues et réelles — moindres carrés, trilatération dès trois routes ;
- **une seule route** (tout un cercle convient) : parmi les ex aequo (≈ 0,7 pas d'écart), le point le **plus dégagé** des bourgs existants, c'est-à-dire vers les terres libres ;
- **aucune route** (décision) : le point de terre libre le **plus proche du centre des lieux** de l'univers (la région explorée, pas un coin de la carte) ;
- plusieurs lieux : celui qui a le plus de voisins déjà placés d'abord ; chaque lieu placé sert ensuite de voisin ;
- **5 points** proposés par lieu, du meilleur au moins bon (la grille est plus grossière que les cellules d'Azgaar : si une cellule est dans l'eau ou déjà prise, Azgaar essaie le suivant) ; aucun point : le lieu reste hors carte.
- Routes à tracer : celles d'un lieu sans bourg, et les routes faites à la main entre deux lieux de la carte qui n'y figurent pas encore (antérieures à M14).

**Création (Azgaar, `web/azgaar/bridge.ts`, message `verseengine:place-request`)**, après le chargement de la sauvegarde :
- `Burgs.add(x, y)` (Azgaar 1.158.0 : refuse l'eau et une cellule déjà occupée) ; le sentier que `Burgs.add` crée pour relier le bourg au réseau (`Routes.connect`) est **retiré** (`Routes.remove`) : la carte de l'univers n'en veut pas ;
- `Burgs.rename` avec le nom du lieu, marque `verseengine_place` ; bourg déjà marqué pour ce lieu : rien à refaire ;
- routes : `Routes.create` en **ligne directe** entre les deux bourgs (même choix que M14 : une ligne directe n'ajoute qu'une arête au réseau et ne change pas les autres routes candidates), groupe `roads`, nom de la route, marque `verseengine_road` ;
- dessin : `redrawEmblem`, `Layers.draw("burgIcons", "labels", "routes")` ; réponse `verseengine:placed` (lieux placés, lieux non placés), affichée à l'admin, qui peut **déplacer** les bourgs dans Azgaar avant d'envoyer la carte. Les marques sont gardées à l'enregistrement (`JSON.stringify(pack.burgs / pack.routes)`).
- Échec ou délai dépassé : message, la carte reste utilisable ; ces lieux restent hors carte, inchangés.

**Différence** : à l'aperçu, les bourgs marqués `verseengine_place` de la carte envoyée (`azgaar_file::placed_burgs`) sont rattachés à leur lieu (`map_edit::link_placed`) : action « garder », pas de création ni de suppression ; leurs routes (absentes de la carte d'origine) gardent leur distance (M5).

**À recompiler** : `web/azgaar/bridge.ts` a changé (Azgaar compilé, `web/azgaar/build.sh`). Vérifié : le pont passe la vérification de types d'Azgaar ; pas encore essayé dans un vrai Azgaar.

## 11. Questions ouvertes

- Le salon générique d'un lieu (`place-centrale`) renommé à la main n'est pas suivi (il ne porte pas le nom du lieu) : à confirmer.
- Renommer une route à la main sur Discord (salon) n'est pas suivi : le nom d'une route est déduit de ses lieux.
- ~~Placement et routes maritimes~~ : tranché le 02/12/2026, une route maritime est une route comme les autres. Le placement vise sa distance, quel que soit son type (les routes faites à la main n'ont d'ailleurs pas de type enregistré). Le bourg reste sur la terre ferme.
- Commandes de suppression / modification de route : si elles arrivent, retirer de la sauvegarde la route marquée `verseengine_road` correspondante.
