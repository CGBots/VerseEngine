# Tableau de bord de l'univers (spécification)

Demande du 01/12/2026 : donner aux admins une vue d'ensemble chiffrée de leur univers (économie,
activité, déplacements, exploration). Le tableau de bord est **réservé à l'équipe** : il expose
des données qu'aucun joueur ne doit voir (fortunes, pourcentages d'exploration).

## Accès

- **Activité** : fenêtre « Tableau de bord » du mode admin, `GET /api/admin/dashboard?period=…`.
  Droits `Need::Edit` (`activity::admin_panel`) : **administrateurs seulement** (comme la
  commande Discord ; les modérateurs, souvent joueurs, ne voient pas les chiffres d'exploration),
  revérifiés auprès de Discord à chaque requête.
- **Discord** : commande `/tableau_de_bord [période]` (nom localisé ; `dashboard` en anglais),
  permission **Administrateur**, réponse **éphémère** (plusieurs embeds dans un seul message).
- **Règle produit** : les joueurs ne voient **jamais** de pourcentage d'exploration (ni le leur,
  ni celui des autres, aucun classement). Seule exception existante : la félicitation « toute la
  carte découverte » (`travel__map_complete`), qui ne donne aucun chiffre.

## Période

`period` : `24h`, `7d`, `30d` ou `all` (défaut `7d`). Elle s'applique aux indicateurs tirés du
journal (`audit_log`) : objets échangés, joueurs actifs, lieux visités. « Tout » est borné par la
conservation du journal (`AUDIT_RETENTION_DAYS`, 90 jours par défaut, index TTL sur `at`) : la
réponse donne cette durée pour l'afficher. La monnaie et l'exploration sont des **états actuels**
(indépendants de la période).

## Indicateurs (définitions exactes)

### Monnaie en circulation

- Monnaie : `Universe.currency_item_id` (voir `SHOP_SPEC.md`). Sans monnaie : indicateur absent.
- **Total** = somme des `quantity > 0` de la collection `inventory` pour cet objet dans l'univers.
- **Chez les personnages** : lignes `holder.holder_type = "Character"` ; **dans les contenants** :
  toutes les autres (`"Item"` : objets posés, coffres).
- **Plus gros détenteurs** : les 10 personnages qui en ont le plus (nom du personnage actuel).

### Objets les plus échangés

- Opérations comptées (journal, dans la période) : `trade.done` (les deux offres), `shop.buy`,
  `shop.sell` et `theft.done` (butin).
- Dans `shop.buy` / `shop.sell`, la ligne de **monnaie** (le prix payé ou reçu) est ignorée : seul
  l'objet acheté ou vendu compte. Dans un échange ou un vol, la monnaie compte comme un objet.
- Par objet : **quantité** = somme des `amount` ; **opérations** = nombre d'entrées du journal
  où il apparaît (un objet présent deux fois dans la même entrée compte une opération) ; détail
  de la quantité par source (échange, achat, vente, vol). Classement par quantité puis
  opérations ; les 10 premiers. Nom : celui figé dans le journal (le plus récent).

### Joueurs actifs

- **Actifs** = identifiants distincts qui sont l'**acteur** d'une opération de jeu de la
  période, ou **membres** d'un groupe dans une opération de voyage (`details.members`).
- Opérations de jeu : domaines `travel`, `trade`, `theft`, `craft`, `farm`, `item`, `character`
  et les types `shop.buy` / `shop.sell`. Ne comptent pas : réglages, carte, musique,
  téléportation, gestion des adminshops, valeur des objets (actions d'admin), ni le bot.
- Comparé au **nombre de personnages** de l'univers (collection `characters`).
- **Les plus actifs** : les 10 qui ont le plus d'opérations **en tant qu'acteur**.

### Lieux les plus visités

- Entrées `travel.arrive` de la période, groupées par lieu d'arrivée (`place.id`).
- **Arrivées** = nombre d'entrées ; **voyageurs** = somme des tailles des groupes
  (`details.members`, 1 au minimum). Classement par arrivées ; les 10 premiers. Nom actuel du lieu
  (repli : nom figé dans le journal).

### Exploration (admins seulement)

Même règle de découverte que le brouillard (`activity::fog`) et que la félicitation
(`travel::service::whole_map_discovered`) : un joueur a **découvert** un lieu s'il est
l'extrémité d'une route qu'il a empruntée (collection `known_roads`). La position actuelle et le
lieu de départ ne comptent pas (tant qu'aucune route n'est empruntée).

- **Routes visibles** = routes non secrètes + routes secrètes empruntées par au moins un joueur.
- **Lieux découvrables** (dénominateur commun) = lieux existants extrémités d'une route visible.
  Un lieu relié seulement par des routes secrètes que personne n'a trouvées n'est pas compté
  (personne ne peut savoir qu'il existe).
- **Exploration globale** = lieux découverts par au moins un joueur / lieux découvrables.
- **Par joueur** (chaque personnage de l'univers) = lieux qu'il a découverts / lieux découvrables
  (même dénominateur pour tous : les pourcentages se comparent). Le drapeau « carte terminée »
  vient de `known_roads.map_completed_at` (la félicitation, qui suit la règle par joueur).
- Compteurs : lieux (total, découvrables, découverts), routes secrètes (total, trouvées).
- Sans lieu découvrable : 0 %.

## Performances

- Le journal peut être gros : agrégations MongoDB (`$match` sur `universe_id`, `kind`, `at`, qui
  utilisent l'index `(universe_id, kind, at)`, puis `$unwind` / `$group` côté base) ; seuls les
  résultats groupés (quelques dizaines de lignes) reviennent au bot.
- Monnaie : agrégation sur `inventory` ; un index `(universe_id, item_id)` est créé au démarrage.
- Exploration : lieux, routes, `known_roads` et personnages lus une fois (petites collections),
  calcul en mémoire (`dashboard::logic`, fonctions pures testées).
- Les requêtes indépendantes partent en parallèle.

## Affichage

- Activité : sélecteur de période, tuiles de chiffres (monnaie, joueurs actifs, exploration),
  listes classées avec barres proportionnelles (variables CSS des thèmes uniquement, aucune
  bibliothèque de graphiques). Liste d'exploration par joueur triée, repliable.
- Discord : 3 embeds (économie et activité, classements, exploration par joueur, 15 premiers).
