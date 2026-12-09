# Navettes (spécification)

Une **navette** est un transport de l'univers, créé par un admin, qui suit les **routes
existantes** selon un horaire fixe. Les joueurs y montent avec leur groupe à un arrêt et en
descendent à un autre. Mêmes règles par les commandes Discord (`/shuttle`, `/adminshuttle`) et
par l'activité : tout passe par le service partagé `src/shuttle/service.rs` (modèle : `shop`).

Code : `src/shuttle/` (`logic.rs` pur et testé, `service.rs`, `runner.rs`, `mod.rs` pour les
commandes), `src/database/shuttles.rs`, `src/activity/shuttle_api.rs`, `web/activity/src/shuttle/`.

## Ligne

```text
shuttle_lines { _id, universe_id, name, name_key, kind: land|sea|air, mode: round_trip|loop,
  stops: [catégorie du lieu], paths: [[channel_id des routes]], departures: [minutes 0–1439],
  dwell_minutes, speed_kmh, capacity, fare, avoid_secret, enabled, created_by, created_at, updated_at }
```

- **Nom** : 1 à 50 caractères, unique dans l'univers (sans casse). Au plus 100 lignes par univers.
- **Type** (`kind`) : terrestre, maritime ou aérien. Seulement l'icône (🚌 ⛴️ 🛩️) et les textes :
  les routes n'ont pas de type en base, toute navette suit n'importe quelle route.
- **Arrêts** : 2 à 30 lieux, deux arrêts consécutifs différents. Un aller-retour peut repasser par
  un arrêt (`A B A C`) ; une boucle ne répète pas son premier arrêt à la fin (retour automatique).
- **Parcours** : aller-retour `A B C` → course `A B C B A` ; boucle `A B C` → course `A B C A`.
- **Routes** : entre deux arrêts consécutifs, le **plus court chemin** (somme des distances,
  Dijkstra) sur les routes de l'univers, **routes secrètes comprises** ; la navette peut traverser
  des lieux sans s'y arrêter. Le chemin est calculé à l'enregistrement et **gardé** (une route
  ajoutée plus tard ne change pas la ligne). Le retour d'un aller-retour emprunte l'aller à
  l'envers. Pas de chemin : refus `shuttle__no_path`. Avec l'option **« ne pas passer par les routes
  secrètes »** (`avoid_secret`, non par défaut), le calcul les ignore ; sans chemin public : refus
  `shuttle__no_public_path`.
- **Horaire** : heures de départ du **premier arrêt**, en heure de l'univers (1 à 48, `HH:MM`),
  tous les jours de l'univers. Chaque départ est une **course** (une navette) : plusieurs navettes
  d'une même ligne peuvent rouler en même temps.
- **Arrêt** (`dwell_minutes`, 1 à 1440, minutes de l'univers) : à chaque arrêt, y compris au
  premier, **avant** l'heure de départ (la navette est « à quai » `dwell` minutes avant).
  Pas d'attente au terminus.
- **Vitesse** : km/h de l'univers, fixe (pas de statistique ni de modificateur), > 0.
- **Places** : 1 à 1000 joueurs par navette. **Prix** : 0 à 10⁹, par passager, en monnaie de
  l'univers. Sans monnaie définie, seules les lignes gratuites sont acceptées (`shuttle__no_currency`).
- Une course dure au plus **7 jours de l'univers** (`shuttle__too_long`).
- **Active** : une ligne désactivée ne roule pas.

## Temps

Le temps de l'univers vient de `universe::time::universe_time_params` (origine, durée d'une phase ;
une journée = 4 phases). Facteur `k` = secondes réelles par seconde de l'univers = durée réelle
d'une journée / 86 400. Course partant à la minute `m` du jour `d` : `T0 = origine + d × journée +
m × 60 × k`. Tout l'horaire d'une course est calculé en secondes de l'univers puis multiplié par `k`
(arrondi à la seconde) : la position d'une navette se **calcule** à tout instant, rien n'est stocké
(`logic::position`). Temps de l'univers à l'arrêt : les navettes aussi. Si la vitesse du temps
change, les horaires suivent immédiatement (une navette peut « sauter »).

## Monter, descendre

- **Monter** (`/shuttle board`, bouton « Monter » de la fenêtre de voyage, ou clic sur l'icône de la
  navette à quai sur la carte) : le **groupe de voyage entier** monte. Conditions : être arrêté dans
  un lieu où une navette de la ligne est **à quai** (avant son départ ; pas au terminus), ne pas être
  déjà à bord, aucun membre occupé (artisanat, fouille, échange, vol — même règles que
  `occupation`), assez de places pour tout le groupe.
- **Prix** : payé par **chaque membre** à la montée, retiré de son inventaire (la monnaie est
  détruite : elle revient à l'univers). Si un membre ne peut pas payer, **personne ne monte ni ne
  paie** (`shuttle__member_cannot_pay`). Paiement et montée dans une **transaction** MongoDB
  (`TRANSACTION_ATTEMPTS` essais), groupe unique à bord (index unique `group_id`).
- **Descendre** (`/shuttle alight`, bouton, clic sur l'icône) : seulement quand la navette est à un
  arrêt (`shuttle__not_at_stop_now` en route). Tout le groupe descend. **Aucun remboursement**
  (même en descendant au quai de départ).
- **Terminus** : tout le monde descend automatiquement.
- À bord, on **voyage** : craft, farm, échange et vol sont refusés (`occupation::busy` compte la
  navette comme un voyage) ; partir à pied, rejoindre ou quitter un groupe aussi (`shuttle__riding`).
  Les boutiques du lieu restent accessibles pendant l'arrêt à quai (le groupe est au lieu).
- **Téléportation** d'un passager par un admin : son groupe (ou lui seul, séparé du groupe) n'est
  plus à bord.

## Position des groupes à bord

Le minuteur (`runner`) déplace le groupe de voyage (`travels`) au rythme de la navette :
- à un arrêt : dans le lieu (`Place`), rôle du lieu donné ;
- sur une route : `Road`, `is_in_move = false`, `step_start/end` et `modified_speed` (km par heure
  réelle) réglés comme un voyage : la carte et `calculate_distance_at` suivent la navette sans
  autre écriture. Rôle du lieu quitté retiré. Pas d'accès au salon de la route (les passagers n'y
  écrivent pas).
- chaque route empruntée est **découverte** par tous les passagers (`travel::service::remember`,
  routes secrètes comprises ; peut déclencher la félicitation de carte complète).

## Annonces

Dans le premier salon textuel du lieu (comme les voyages), en français :
- mise à quai au premier arrêt (« départ dans X vers Y ») ;
- arrivée à un arrêt (« départ dans X, prochain arrêt : Y ») ;
- terminus ; montée et descente d'un groupe.
Pas d'annonce des départs (l'arrivée annonce déjà le départ) ni des lieux traversés sans arrêt.
Un arrêt manqué de plus de 2 minutes (bot arrêté, réveil en retard) n'est pas annoncé.
Une annonce n'est envoyée que si au moins un joueur est arrêté dans le lieu (passagers qui
descendent compris) : un salon vide ne reçoit rien, les spectateurs ne sont pas noyés.

## Minuteur et redémarrage

Un seul minuteur (`utility::timer`) pour toutes les lignes, réveillé au prochain évènement
(arrivée, départ, changement de route) et au plus toutes les 10 minutes. Chaque réveil traite
`]dernier réveil, maintenant]` (rattrapage borné à 1 h). Au démarrage (`ready` Discord), chaque
groupe à bord est replacé là où sa navette est **maintenant** (ou déposé au terminus si la course
est finie), et les routes parcourues entre-temps sont découvertes. Une ligne supprimée, désactivée
ou coupée (route supprimée) dépose ses passagers : dans un lieu ils y restent ; sur une route ils
s'y arrêtent (comme après `/travel_stop`, ils peuvent repartir à pied).

## Modifier, supprimer

- Nom, type, places et prix se changent à tout moment. Arrêts, routes, horaire, vitesse, temps
  d'arrêt, parcours et activation : refusés tant qu'un groupe est à bord (`shuttle__line_has_riders`).
- Les routes d'une ligne sont recalculées seulement si ses arrêts, son parcours ou l'option
  `avoid_secret` changent, ou si une de ses routes a disparu (ou est devenue secrète, pour une ligne
  qui les évite).
- Supprimer : les passagers descendent là où ils sont (voir ci-dessus).

## Visibilité (brouillard)

Un joueur voit une navette :
- à un arrêt : si le lieu est sur sa carte (sans brouillard : extrémité d'une route visible ; sous
  brouillard : extrémité d'une route empruntée, ou son lieu actuel) ;
- sur une route : si la route est visible (sans brouillard : publique ou secrète déjà prise ; sous
  brouillard : déjà empruntée, ou celle où il est).
Il voit toujours sa propre navette. Les lignes qui desservent son lieu (arrêts, prochains départs,
navettes à quai) sont affichées en entier : c'est le panneau de l'arrêt. L'admin (mode admin) voit
toutes les navettes.

## Commandes Discord

Joueur (`/shuttle`) : `lines` (lignes du lieu, prochains départs, navettes à quai, ou la navette où
l'on est), `board ligne`, `alight`.

Admin (`/adminshuttle`, administrateurs) : `create nom arrêts départs vitesse [parcours] [type]
[arrêt] [places] [prix] [éviter_secrètes]` (arrêts : noms séparés par des virgules ; départs `08:00, 12:30`),
`edit ligne […]` (seulement les options données), `delete ligne`, `list`.

## Activité

- `GET /api/shuttles`, `POST /api/shuttles/{line}/board` `{ run? }`, `POST /api/shuttles/alight`.
- `GET|POST /api/admin/shuttles`, `PUT|DELETE /api/admin/shuttles/{id}` (lecture : modérateur ;
  écriture : administrateur, revérifié à chaque requête ; limiteur d'écriture habituel).
- Évènement temps réel `shuttle_updated` (tout l'univers, sans données) : ligne modifiée, arrêt,
  départ, montée, descente. Le client relit aussi au prochain évènement connu (`refresh_at`).
- Joueur : section « Navettes » de la fenêtre de voyage (lignes, navettes à quai, Monter ; à bord,
  la navette et Descendre). À bord, le prochain arrêt et le temps restant jusqu'à lui (somme des routes
  qui restent, `next_stop_at` ; à quai : durée du trajet, hors attente) sont aussi dans la fiche du
  personnage et dans la fenêtre repliée. Navettes sur la carte (2D et 3D) ; un clic sur l'icône d'une navette à
  quai au lieu du joueur fait monter (ou descendre, à bord).
- Admin : bouton **Navettes** de la barre admin : lignes, éditeur (arrêts avec recherche,
  réordonnables, heures, vitesse, arrêt, places, prix, type, parcours, active), navettes en
  circulation. Navettes de tout l'univers sur la carte.

## Journal

Domaine `shuttle` : `shuttle.create`, `shuttle.update` (changements), `shuttle.delete`
(`evicted`), `shuttle.board` (membres, course, prix, monnaie sortie), `shuttle.alight`
(`how` : `player`, `terminus`, `line_deleted`, `line_unavailable`).

## Hors périmètre (pour plus tard)

Export / import d'univers des lignes ; navettes dans `/dashboard` ; remboursement ; modificateurs
de vitesse ; accès aux salons des routes pour les passagers.
