# Éditeur de statistiques (spécification)

Demande du 01/12/2026 : aucun écran ne permettait de modifier les statistiques d'un univers (il a
fallu retirer à la main, en base, le plafond de 999 km/h de la vitesse). Les administrateurs
doivent pouvoir **lister, créer, modifier et supprimer** les statistiques, depuis l'activité
(mode admin, fenêtre « Statistiques ») comme depuis Discord (`/stat`), avec les **mêmes règles**.

## Rappel : ce qu'est une statistique aujourd'hui

`src/database/stats.rs` : `Stat { _id, universe_id, name, base_value: StatValue, formula, min, max,
modifiers }`, collection `stats`, index unique `(universe_id, name)` (sensible à la casse).

- `StatValue` : `I64`, `F64`, `String` ou `Bool` (sérialisé `{"I64": 3}`…).
- **Valeur finale** (`Stat::resolve_detailed`) : valeur de base du personnage (sa copie) sinon
  celle de l'univers, puis modificateurs joueur → zone → lieu/route → univers, `a(x+b)+c` à
  chaque étape, puis **bornes** `max` puis `min` (seulement si elles sont numériques). Le résultat
  est entier si la valeur de base de l'univers est `I64`, décimal sinon.
- **Copies des personnages** : à l'acceptation d'une fiche, chaque statistique de l'univers est
  **copiée** dans `characters.stats` (même `_id`, même nom, valeur choisie par le modérateur). La
  résolution retrouve la copie **par son nom** ; la consommation d'objets la retrouve **par son
  `_id`**.
- **Modificateurs** (`Modifier { stat_id, … }`) : effets d'objets (`items.effects`), modificateurs
  des copies de personnages (`characters.stats[].modifiers`), des lieux (`places.modifiers`), des
  zones (`areas.modifiers`), des routes (`roads.modifiers`) et des statistiques elles-mêmes
  (`stats.modifiers`). Tous désignent la statistique par **`stat_id`**.
- **Noms** : le parseur d'effets (`EffectParser`, texte `Force: +5 10m joueur`) et le gabarit de
  fiche (`/character accept`) lisent les **noms** au moment de la saisie, puis stockent des
  `stat_id`. Le texte des effets d'un objet est **régénéré** depuis les `stat_id`
  (`item::service::effects_text`).
- `formula` : **jamais lue** par le code (toujours `None` à la création). Elle est donc montrée
  en **lecture seule** (quand elle existe) et conservée telle quelle ; elle n'est pas éditable.
- `speed` (`SPEED_STAT`) : vitesse des voyages (km/h), créée avec l'univers (base 3, min 0, sans
  maximum depuis le retrait de l'ancien plafond).

## Service partagé

`src/stats_admin/` : `logic` (règles pures, testées), `service` (base, audit, évènements),
`command` (`/stat`). L'API de l'activité (`src/activity/stats_api.rs`) appelle le même service.

## Règles

| Règle | Décision |
|---|---|
| Nom | 1 à 32 caractères après `trim`, lettres (tous alphabets), chiffres, espaces, `_`, `-`, `'`. Refusés : `:` (séparateur du parseur d'effets), `#` (commentaire), retours à la ligne. |
| Unicité | **Insensible à la casse** dans l'univers (`Force` et `force` seraient confondues à la lecture ; les filtres des boutiques comparent déjà sans casse). L'index unique de la base reste le dernier rempart (casse exacte). |
| Types | `int` (`I64`), `float` (`F64`), `text` (`String`), `bool` (`Bool`). |
| Bornes | Seulement pour `int` et `float` (ignorées ailleurs par la résolution : refusées pour `text`/`bool`). Bornes **du type de la statistique** (un `int` a des bornes entières). Facultatives, chacune séparément. |
| `min ≤ max` | Obligatoire quand les deux existent. |
| Valeur de base | Doit respecter les bornes : **refus**, pas de ramenage silencieux (l'admin voit l'erreur et corrige). Décimaux finis seulement (ni `NaN` ni infini). Texte : 200 caractères au plus. |
| Changement de type | Seulement `int` ↔ `float`. Les copies des personnages **ne sont pas converties** (la résolution lit toute valeur numérique ; le résultat prend le type de l'univers). `text`/`bool` gardent leur type (supprimer puis recréer). |
| `speed` | Ne peut être **ni supprimée ni renommée**, reste **numérique** (`int` ou `float`). Base, min et max sont modifiables (retirer le maximum est permis). Une statistique nommée `speed` (toute casse) ne peut être créée que sous ce nom exact et numérique, s'il n'en existe pas déjà une. |
| Valeurs des personnages | **Jamais modifiées** (décision du 01/12/2026), ni par la base, ni par les bornes, ni par le type : la base de l'univers sert aux nouvelles fiches et aux personnages sans copie ; la valeur finale est toujours ramenée dans les bornes à la résolution. L'admin est **prévenu** (voir « Impact d'une modification »). |
| Formule | Lecture seule, conservée. |

## Impact d'une modification

Quand une modification change la **base, le type ou les bornes** (pas un simple renommage), le
résultat de l'enregistrement donne l'**impact** (`logic::base_impact`, lu après l'écriture) :

- `keep` : les personnages qui ont **leur propre valeur** (copie dans la fiche) et ne suivent donc
  **pas** la nouvelle base : nom, valeur, et `clamped` si cette valeur sort des nouvelles bornes
  (la valeur finale sera ramenée dans les bornes) ; triés par nom ;
- `follow` : le nombre de personnages sans copie, qui suivent la nouvelle base.

Affichage :
- **activité** : avant d'enregistrer, la fiche prévient dès que la base, le type ou une borne
  change (« N fiches gardent leur propre valeur ») ; après l'enregistrement, la liste nommée
  (15 noms, puis « … et N autres ») ;
- **Discord** (`/stat modifier`) : un second message éphémère avec la même liste tronquée.

Aucun avertissement si aucun personnage n'a de copie.

## Renommage

Les références par `stat_id` (effets d'objets, modificateurs) suivent d'elles-mêmes. Ce qui stocke
le **nom** est mis à jour dans la **même transaction** : la statistique et les **copies des
personnages** (`characters.stats[].name`, désignées par `_id` ou par l'ancien nom).

Restent à l'ancien nom, sans conséquence fonctionnelle :
- les **posts wiki** des objets (texte figé ; republier l'objet pour le mettre à jour) ;
- le **journal** (noms figés à l'opération, comme partout) ;
- les **carrousels** Discord déjà ouverts (`/shop`, `/adminshop chercher`) filtrés par
  statistique : le filtre est un rang dans la liste triée, il peut désigner une autre
  statistique après un renommage (rafraîchir la recherche).

## Statistiques cachées

Demande du 02/12/2026 : des statistiques que les joueurs ne voient pas, comme des **variables**
associées à leur personnage (calculs, conditions). Champ `Stat.hidden` (défaut : non), seule la
valeur de la statistique de **l'univers** compte (les copies des fiches sont ignorées). `speed` peut
l'être aussi (demande du 03/12/2026) : les voyages s'en servent toujours et les temps de trajet
restent affichés, mais la vitesse n'apparaît plus sur la fiche ni dans la ligne « Vitesse du
groupe » (`TravelStateDto.speed_hidden`). Une requête sans `hidden` ne le change pas.

**Ce que les joueurs ne voient pas** : la statistique et ses statuts (fiche), les effets d'objets
qui la visent (inventaire, `/item lookup`, boutiques et leur filtre « effet », post wiki et réponse
publique de `/item create`). Les effets s'appliquent quand même. Un post wiki déjà publié garde ses
effets jusqu'à sa republication. Les administrateurs voient tout (éditeurs, `/adminshop`).

**Valeurs par personnage** : absente du gabarit d'acceptation d'une fiche (elle reçoit la base) ;
réglable ensuite par un administrateur, personnage par personnage, dans son type et ses bornes
(`/stat valeur`, fiche de la statistique). Les effets en cours sont gardés. Une fiche plus ancienne
que la statistique reçoit sa copie au premier réglage, ou au premier objet consommé qui la vise.
Les statistiques visibles ne se règlent pas ainsi (`stat_admin__not_hidden`).

**Non fait** : rien dans le moteur ne lit encore ces variables (ni formules, ni conditions).
Les modules les lisent par `Stat::resolve` (effets compris ; types numériques).

Export : `hidden` n'est écrit que s'il est vrai.

## Suppression

**Par défaut, refusée si la statistique est utilisée** (`stat_admin__in_use`), avec la liste
des usages :
- les **objets** dont un effet la vise (noms) ;
- les **modificateurs actifs** (non expirés) qui la visent : personnages, lieux, zones, routes,
  statistiques de l'univers (nombres).

Ne bloquent pas (nettoyés à la suppression) : les **copies** de la statistique dans les fiches
(leur nombre est annoncé : ces valeurs sont perdues) et les modificateurs **expirés**.

**Suppression forcée** (`force`) : possible après confirmation explicite ; dans une transaction,
elle retire aussi les effets d'objets (les posts wiki ne sont pas republiés) et tous les
modificateurs qui visent la statistique. Choix : refuser par défaut est le plus sûr (un effet
d'objet disparu sans prévenir serait une perte silencieuse) ; sans force, une statistique visée
par un modificateur permanent d'un lieu (sans écran pour le retirer) serait indélébile.

Recettes, tables de loot, adminshops : aucune référence aux statistiques.

## Activité

Mode admin, barre d'actions : bouton **Statistiques** → fenêtre `StatsEditor` (même cadre que
l'éditeur d'objets). Liste (nom, type, base, bornes, usages), fiche éditable, création,
suppression en deux temps ; si la statistique est utilisée, la liste des usages est affichée et la
suppression demande de cocher « supprimer aussi ses effets et modificateurs ». Modérateurs :
lecture seule (D3).

API (`src/activity/stats_api.rs`), droits recalculés à chaque requête
(`admin_panel::require`) : `View` pour lire, `Edit` pour écrire ; écritures limitées
(`ActionGuard` : 1 action/s, une à la fois) ; corps JSON stricts (`deny_unknown_fields`).

- `GET /api/admin/stats` → `{ stats: [StatRow], can_edit, speed: "speed" }`
- `POST /api/admin/stats` `{ name, kind, base, min, max }` → `{ id, result }`
- `PUT /api/admin/stats/{id}` `{ name, kind, base, min, max }` → `{ id, result, impact: { keep: [{ name, value, clamped }], follow } | null }`
- `GET /api/admin/stats/{id}/values` → `{ values: [{ user_id, name, value, own }] }` ;
  `PUT /api/admin/stats/{id}/values/{user}` `{ value }` (statistique cachée seulement)
- `DELETE /api/admin/stats/{id}?force=true|false` → `{ name, cleaned }` ; refus : `409
  stat_admin__in_use` (le front affiche les usages déjà lus dans la liste).

`StatRow` : `{ id, name, kind, base, min, max, formula, protected, uses: { items: [noms],
modifiers: { characters, places, areas, roads, stats }, character_values } }`. `kind` :
`int|float|text|bool` ; `base` du type JSON correspondant ; `min`/`max` nombres ou `null`.

## Discord

`/stat` (administrateurs, `required_permissions = "ADMINISTRATOR"`), réponses éphémères :
- `liste` : carrousel (`utility::carousel`, préfixe `statadm`) ;
- `créer nom type base [min] [max]` ;
- `modifier stat [nom] [type] [base] [min] [max]` : option absente = inchangée ; `min`/`max` = `-`
  pour retirer la borne ;
- `valeur stat joueur [valeur]` : voir ou régler une statistique cachée ;
- `supprimer stat [forcer]` : refus avec la liste des usages sans `forcer`.

Autocomplétion du nom de statistique. Noms et options localisés (`stat`, `stat_list`…).

## Journal et rafraîchissement

Journal (`AUDIT_SPEC.md`, domaine `settings`) : `settings.stat_create`, `settings.stat_update`
(seulement les champs changés, avant → après), `settings.stat_delete` (forcée ou non, éléments
nettoyés) ; cible `stat`. `settings.stat_value` : cible le joueur (avant → après).

Après chaque écriture : `character_updated` et `inventory_updated` pour tous les joueurs ayant un
personnage dans l'univers (`events::notify_users`) : fiches et effets d'objets relus. Si `speed`
change, les groupes en voyage recalculent leur étape (`travel::logic::refresh_moving_groups_of`).
