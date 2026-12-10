# Propriétés privées (spécification)

Une **propriété** est un **salon Discord privé** dans la catégorie d'un lieu (une maison dans un
bourg). Elle appartient à l'univers (à vendre ou non) ou à un joueur. Seuls le propriétaire et les
joueurs qu'il autorise la voient et y écrivent. Mêmes règles par les commandes `/property`
(« propriete »), `/adminproperty` (« admin_propriete ») et par l'activité : service partagé
`src/property/service.rs` (règles pures dans `src/property/logic.rs`, Discord dans
`src/property/notify.rs`, base dans `src/database/properties.rs`, API dans
`src/activity/property_api.rs`, front dans `web/activity/src/property/`).

## Règles

### Création (admin)
- **Marquer** un salon textuel existant d'un lieu (`/adminproperty mark`, activité : choisir le salon
  parmi ceux du lieu), ou **créer** un nouveau salon privé dans la catégorie du lieu
  (`/adminproperty create`, activité : « Créer un nouveau salon privé »).
- Le **salon central** du lieu ne peut pas devenir une propriété (`property__central_channel`) :
  c'est la place publique et le salon des alertes. Un salon n'est qu'une propriété (index unique).
- Champs : nom (1–100 caractères), **prix** facultatif (0 à 1 000 000 000, dans la monnaie de
  l'univers `Universe.currency_item_id`) ; sans prix la propriété est privée mais pas à vendre ;
  **temps d'entrée** `entry_secs` (≥ 0, défaut 0).
- **Régler** (`set`) : prix, « plus à vendre », temps d'entrée. **Reprendre** (`reclaim`) : plus de
  propriétaire ni d'autorisés, présences vidées, effraction annulée, remise en vente au prix donné
  (sinon à son dernier prix). **Retirer** (`remove`) : la propriété disparaît, le salon reprend
  les permissions de sa catégorie (il n'est pas supprimé).

### Achat
- À vendre = **sans propriétaire et avec un prix**. Le joueur doit avoir un personnage, être arrêté
  **au lieu**, ne pas être en échange ouvert. Prix annoncé vérifié (`property__price_changed`).
- **Transaction MongoDB** avec reprises (`TRANSACTION_ATTEMPTS`) : la propriété passe au joueur
  seulement si elle est encore sans propriétaire **au même prix**, et la monnaie est retirée dans la
  même transaction (`property__not_enough_money` : rien ne bouge). Prix 0 : aucune monnaie requise.
- Le prix reste enregistré après l'achat : c'est le prix de remise en vente si le bien revient à
  l'univers.

### Revente entre joueurs (échange)
- Une propriété est un **actif d'échange** : `TradeSide.properties` (liste d'identifiants, 5 au
  plus). `PUT /api/trade/{id}/properties`, `/property offer|withdraw`. Comme une offre d'objets :
  version incrémentée, validations annulées ; un échange qui ne contient que des propriétés est
  valide.
- À l'exécution (transaction de l'échange), chaque propriété change de propriétaire **seulement si
  le vendeur la possède encore** ; sinon rien ne bouge (`trade__items_missing`).
- **Décision** : le transfert **remet à zéro la liste des autorisés** (le nouveau propriétaire ne
  hérite pas des clés de l'ancien). Les anciens résidents présents sortent ; un intrus déjà entré
  reste jusqu'à son expulsion ou son départ.

### Accès Discord
- Permissions **par membre** sur le salon (jamais de rôle, discret) : `@everyone` et le rôle du lieu
  sont refusés (`VIEW_CHANNEL`) ; propriétaire et autorisés : `VIEW_CHANNEL`, `SEND_MESSAGES`,
  `READ_MESSAGE_HISTORY` ; intrus entré : `VIEW_CHANNEL` + `SEND_MESSAGES`, **`READ_MESSAGE_HISTORY`
  refusé**. Les permissions de rôles posées à la main par les admins du serveur sont conservées.
- La **base est la source de vérité** : les permissions sont recalculées après chaque changement
  (synchronisations sérialisées) et pour toutes les propriétés au démarrage du bot.
- **Décision** : les clés sont statiques sur Discord (propriétaire et autorisés voient le salon même
  hors du lieu) ; « être dans » la propriété est une position de jeu tenue en base.

### Autorisés
- Le propriétaire gère la liste (25 au plus, sans doublon, sans lui-même, joueurs ayant un
  personnage) : `/property allow|revoke`, activité (recherche `SearchSelect`). Un joueur retiré qui
  était dans la propriété en sort.

### Position : entrer, sortir
- Être **dans** une propriété est une position à l'intérieur du lieu (`property_presence`, une seule
  par joueur). Il faut être arrêté au lieu.
- Avec la clé : entrée immédiate (**décision** : le temps d'entrée ne s'applique qu'aux effractions).
- Sans clé : **avertissement « violation de propriété »** (rien ne se passe) ; s'il confirme
  (bouton Discord « Entrer par effraction », dialogue de l'activité) : **effraction**.
- On sort explicitement (`/property leave`, « Sortir ») ou en quittant le lieu (balayage toutes les
  5 s : un joueur qui n'est plus arrêté au lieu perd sa présence ; un intrus perd ses permissions).

### Effraction
- L'intrus doit être libre (ni voyage, craft, farm, échange ouvert, vol), au lieu, sans clé ; une
  seule effraction par intrus et par propriété (index uniques partiels).
- **Délai = max(temps d'entrée de la propriété, `universe.theft_delay_secs`)** (addition saturée).
  Délai nul : il entre aussitôt.
- **Alerte** anonyme postée dans **tous les salons textuels du lieu** (salon central d'abord, 10 au
  plus) avec **Arrêter** (`property:stop:<id>`) ; le propriétaire la reçoit aussi en message privé.
  Dans l'activité : notification pour les présents au lieu et les détenteurs de la clé.
- **Arrêter** : toute personne présente au lieu (hors l'intrus), ou le propriétaire / un autorisé
  **d'où qu'il soit** (comme la victime d'un vol). L'effraction échoue ; **seul celui qui l'arrête
  apprend le nom de l'intrus** ; l'intrus est prévenu en privé. Cliqué par l'intrus : il renonce.
- Sans opposition à la fin du délai (balayage, **survit aux redémarrages** : tout est en base),
  l'intrus entre (présence `intruder`), reçoit les permissions d'intrus, un message dans le salon de
  la propriété l'annonce avec **Expulser** (`property:expel:<propriété>:<joueur>`). S'il a quitté
  le lieu entre-temps : annulée.
- Les alertes sont supprimées à la fin (arrêt, entrée, abandon, annulation).
- **Expulser** : seul un **résident présent dans la propriété** (propriétaire ou autorisé qui y est
  entré) ; les joueurs des autres salons du lieu ne peuvent plus agir. Cliquer **Expulser** dans le
  salon de la propriété vaut présence pour un propriétaire / autorisé arrêté au lieu (il agit dans le
  salon). On n'expulse pas le propriétaire. L'expulsé est prévenu en privé.

### Vol à l'intérieur
- Le vol (`THEFT_SPEC.md`) ne vise que ce qui est **dans la même pièce** : dehors (salons communs)
  ou la même propriété. Un contenant posé dans le salon d'une propriété n'est volable que de
  l'intérieur ; un joueur dans une propriété n'est volable que par quelqu'un dans la même
  (`property__not_same_room`). Un intrus entré peut donc voler les contenants de la propriété.

## Cas limites

| Cas | Comportement |
|---|---|
| Personnage du propriétaire supprimé | Balayage (1 min) : la propriété revient à l'univers, remise en vente à son dernier prix (`property.reclaim`, raison `owner_gone`). |
| Lieu supprimé (import, `import_removal.rs`) | Propriétés, présences et effractions du lieu supprimées dans la transaction de l'import (les salons partent avec le lieu). |
| Univers supprimé | Les trois collections de l'univers sont vidées (`Universe::delete`). |
| Salon supprimé à la main sur Discord | Évènement `channel_delete` (ou 404 lors d'une synchronisation) : la propriété disparaît, présences et effraction aussi (`property.delete`, raison `channel_deleted`). Pas de remboursement. |
| Transfert par échange | Autorisés remis à zéro (voir plus haut). |
| Propriété reprise ou retirée pendant une effraction | Effraction annulée, intrus prévenu. |
| Intrus devenu autorisé pendant le délai | Il entre comme résident. |

## Données

- `properties` : `{ _id, universe_id, place_id, server_id, channel_id, name, owner_id?, price?,
  authorized: [user_id], entry_secs, created_by, created_at, acquired_at? }`.
- `property_presence` : `{ universe_id, user_id, property_id, place_id, mode: resident|intruder, since }`.
- `property_intrusions` : `{ _id, universe_id, property_id, place_id, intruder_id, started_at, ends_at,
  alerts: [{channel_id, message_id}], owner_dm?, ignored_by, active }` — supprimée à la fin.
- `trades.{a,b}.properties` : identifiants offerts.

## Journal (`property.*`, domaine `property`)

`create`, `update`, `delete`, `reclaim`, `buy`, `transfer`, `authorize`, `enter`, `leave`, `expel`,
`intrude`, `intrude_stop`, `intrude_cancel`, `intrude_success`. Le journal (admins) nomme l'intrus.

## Temps réel

`property_updated` : publié à tout l'univers à chaque changement (l'évènement ne porte aucune
donnée, jamais l'intrus) ; le front relit `GET /api/property`.

## API de l'activité

| Méthode | Chemin | Corps |
|---|---|---|
| GET | `/property` | → `PropertyState` (lieu, monnaie, solde, propriétés du lieu, les miennes, où je suis, présents, mon effraction, alertes) |
| GET | `/property/place/{place_id}` | → propriétés d'un lieu (fiche du lieu) |
| GET | `/property/players` | → personnages de l'univers (recherche) |
| POST | `/property/{id}/buy` | `{ expected_price? }` |
| PUT | `/property/{id}/authorized` | `{ user_ids }` |
| POST | `/property/{id}/enter` | → `{ result: 'entered' \| 'trespass', state }` |
| POST | `/property/{id}/intrude`, `/property/leave`, `/property/intrusion/abort` | — |
| POST | `/property/{id}/expel` | `{ user_id }` |
| POST | `/property/intrusion/{id}/stop` | → `{ result, intruder_name }` |
| POST | `/property/intrusion/{id}/ignore` | — |
| PUT | `/trade/{id}/properties` | `{ property_ids, version }` → `TradeState` |
| GET/POST | `/admin/properties` | création : `{ place_id, channel_id? \| name, price?, entry_secs? }` |
| GET | `/admin/properties/channels/{place_id}` | salons textuels du lieu (central, déjà pris) |
| PUT/DELETE | `/admin/properties/{id}` | `{ for_sale?, price?, entry_secs? }` |
| POST | `/admin/properties/{id}/reclaim` | `{ price? }` |

## Interface

- Fiche du lieu (joueur, `PlaceLore`) : propriétés avec statut (à vous, à X, à vendre : prix,
  privée), **Acheter**, **Entrer**, **Gérer** (autorisés). Dialogue « Violation de propriété ».
- Calque permanent (`PropertyLayer`) : alertes d'effraction (Arrêter / Fermer), mon effraction
  (compte à rebours, Renoncer), « Vous êtes dans… » (Sortir ; résident : présents et Expulser).
- Fenêtre d'échange : section Propriétés (offrir / retirer, offre du partenaire).
- Mode admin : bouton **Propriétés** dans la barre admin (`action secondary`), fenêtre de gestion ;
  fiche admin du lieu : liste en lecture.

## Questions ouvertes

1. **Temps d'entrée** : interprété comme un réglage par propriété (`entry_secs`, admin) ; il n'existe
   pas de temps de trajet entre salons d'un lieu. À confirmer.
2. **Clés statiques sur Discord** : propriétaire et autorisés voient le salon même hors du lieu. Faut-il
   ne l'ouvrir qu'à ceux qui sont « dedans » (permissions dynamiques) ?
3. **Intrusion pendant le délai** : l'intrus n'est pas bloqué (`Busy` inchangé) ; s'il part, l'effraction
   est annulée. Faut-il l'immobiliser comme un voleur ?
4. **Remboursement** quand un salon est supprimé à la main ou que l'admin retire une propriété possédée :
   aucun aujourd'hui.
5. Pas de revente directe à l'univers par le joueur, ni de nombre maximal de propriétés par joueur.
6. L'alerte dans les salons d'autres propriétés du même lieu est postée aussi (ce sont des salons du
   lieu) ; à restreindre aux salons publics si besoin.
