# Objets utilisés sur quelqu'un

Demande du 03/12/2026 : utiliser un objet sur une personne, sur soi ou sur le lieu ; les effets
touchent la cible et, selon le réglage, le lanceur, le lieu, la zone ou l'univers. Des formules
rendent la force des effets aléatoire et décident si l'action marche (condition d'activation,
chance de réussite).

Décisions (03/12/2026) : consommation réglée **par objet** ; **recharge** réglable par objet
(0 par défaut) ; la cible ne peut ni refuser ni esquiver hors de la formule de réussite.

## Réglage (administrateur)

Un texte par objet, une ligne par réglage ou par effet (`#` : commentaire). Vide : l'objet ne
s'utilise pas sur quelqu'un. Saisi dans l'éditeur d'objets de l'activité (« Action sur une cible »)
ou par `/item action objet` (modale préremplie). Le texte est relu à l'enregistrement : une faute
donne sa ligne et sa cause (`item_action__line_error`), rien n'est enregistré.

```text
consommé: non                     # oui par défaut
recharge: 1h                      # 30s, 5m, 2h, 1j ; 0 par défaut, 30 j au plus
condition: lanceur.force >= 3     # fausse : refus, rien n'est dépensé
réussite: 60 + lanceur.dextérité * 5 - cible.agilité   # en %, borné 0-100 ; absente : toujours
cible vie: -(1d6 + lanceur.force) immédiat
cible force: +2 10m
lanceur endurance: -1 immédiat
lieu speed: x0.5 10m
salon "Carca/forge" distance force: +1 1j
échec lanceur vie: -2 immédiat    # appliqué seulement en cas d'échec
```

Mots anglais acceptés (`consumed`, `cooldown`, `success`, `target`, `caster`, `place`, `area`,
`channel`, `remote`, `universe`, `fail`, `instant`). Le texte réécrit est toujours en français.

**Effet** : `[échec] <sur> ["nom"] [distance] <statistique>: <valeur> [durée] [immédiat | flat]`.

| Sur | Touche |
|---|---|
| `cible` | la personne visée ; le lanceur s'il ne vise personne |
| `lanceur` (`soi`, `joueur`) | le lanceur ; dans la condition de passage d’une route infranchissable, le joueur qui s’y engage (`src/travel/crossing.rs`) |
| `lieu`, `local`, `salon` | un lieu ou un salon : voir « Où » ci-dessous |
| `univers` | la statistique de l'univers (tout le monde) |

### Où : lieu, local et salon

Mêmes mots dans les effets d'un objet (`/consume`) et dans l'action ; code : `src/item/spot.rs`.

| Écrit | Touche |
|---|---|
| `lieu` | tout le lieu (la catégorie) où se trouve le joueur |
| `local` | le salon où il se trouve : celui de la commande, sinon le dernier salon du lieu où il a écrit (`player_channels`), sinon le salon central (salon d'arrivée) |
| `salon` | un salon du lieu choisi par le joueur à l'usage (option `salon` des commandes, liste dans l'activité) ; refusé sans choix (`item__salon_required`) |
| `salon "forge"` | générique : le salon de ce nom dans le lieu du joueur ; aucun effet s'il n'existe pas |
| `lieu "Carca"` | précis : ce lieu, seulement si le joueur y est |
| `salon "Carca/forge"` | précis : ce salon de ce lieu, seulement si le joueur y est |
| `… distance` | après un lieu ou salon précis : agit d'où que soit le joueur |

En voyage, les formes sans lieu précis désignent la route. Un effet de salon est un modificateur
`Area` de ce salon : il compte pour les joueurs dont c'est le salon `local`. Noms de lieux comparés
sans majuscules ; noms de salons comme Discord les écrit (`La Forge` = `la-forge`).

Valeur : une formule ; `x<formule>` multiplicateur, `<formule> flat` ajout après multiplication,
sinon ajout. **Immédiat** : change une fois la valeur de la fiche (copie de la statistique, ajoutée
si la fiche est plus ancienne), dans les bornes min/max ; seulement sur un personnage, sans durée
ni `x`/`flat`. Sinon un modificateur, permanent sans durée (365 j au plus). Statistiques
numériques seulement ; 20 effets au plus ; 4000 caractères au plus.

## Formules (`utility::formula`)

Nombres (`2.5`), dés (`2d6`, `d20` ; 1 à 100 dés de 1 à 1000 faces), `lanceur.<stat>` et
`cible.<stat>` (nom en minuscules, espaces en `_` : `cible.points_de_vie`), textes entre
guillemets, `vrai`/`faux`, `+ - * / %`, parenthèses, `< <= > >= = !=`, `et ou non` (`&& || !`),
fonctions `min`, `max`, `arrondi`, `plancher`, `plafond`, `abs`, `alea(a, b)`. 300 caractères au
plus. Valeurs : statistiques numériques résolues (`Stat::resolve`, effets compris, à la position du
lanceur) ; texte et booléen : valeur de la fiche. Les statistiques cachées s'utilisent comme les
autres. Un texte se compare (sans casse) mais ne se calcule pas.

Variables natives, sans préfixe : `heure` (0 à 23), `minute` (0 à 59), `jour` (numéro du jour
depuis l'origine du temps de l'univers ; alias `hour`, `minute(s)`, `day`), selon l'horloge de
l'univers (`universe::time::world_time`, même calcul que `/universe_time`). Elles servent aussi
aux conditions de passage des routes (`travel::crossing`). Temps de l'univers à l'arrêt : erreur
`formula__no_clock` (action refusée, `item_action__no_clock` ; route fermée).

Autres variables natives (`utility::formula_context`), toujours pour le lanceur (ou chaque membre
du groupe qui part sur une route) : `groupe` (taille de son groupe, lui compris), `presents`
(personnages au même endroit, lui compris), `lieu` (nom du lieu, vide en voyage), `en_route`
(booléen) et `objet("Nom")` (exemplaires dans son inventaire, 0 sans ; nom comparé sans casse,
vérifié à l'enregistrement : `formula__unknown_item`). Une action compte l'inventaire avant de
dépenser l'objet utilisé.

Une formule qui ne se calcule plus à l'usage (statistique renommée, division par zéro) refuse
l'action (`item_action__broken`, `item_action__division_by_zero`) sans rien dépenser.

## Utilisation (joueur)

`/item appliquer objet [cible]` ou le bouton « Utiliser sur… » de l'inventaire (cible choisie
parmi les personnes présentes, `GET /api/me/item-targets`, `POST /api/me/inventory/apply`).

1. L'objet doit être dans l'inventaire ; pas d'échange ni de vol en cours ; recharge finie.
2. Cible : un personnage **au même endroit** (même lieu, les deux arrêtés, ou même groupe).
3. Condition, puis jet de réussite (1d100 ≤ chance).
4. Objet retiré s'il est consommé (réussite ou échec), recharge posée, effets de réussite ou
   d'échec appliqués — le tout dans une transaction.
5. Annonce publique : réponse de la commande, ou message dans le salon de la route / le salon
   central du lieu depuis l'activité. Les effets sur une statistique **cachée** n'y figurent pas.
6. Journal : `item.use_on` (cible : le joueur, sinon l'objet) ; réglage : `item.action`.

Vitesse des groupes en route recalculée (lanceur, cible, et tout l'univers après un effet de lieu,
zone ou univers) ; fiches et inventaires de l'activité relus.

## Stockage

`item_actions` (un document par objet, `_id` = objet), `item_cooldowns` (`universe_id`,
`user_id`, `item_id` unique, `until`). Supprimés avec l'objet (recharges comprises) ou l'univers.

## Non fait

- Export/import d'univers : les actions ne sont pas encore dans le fichier d'univers.
- Le post wiki et `/item lookup` ne décrivent pas l'action.
- Aucun consentement ni lieu protégé (décision : la formule seule décide).
