# Échange entre joueurs (spécification)

Deux joueurs présents au même lieu échangent des objets de leur inventaire. L'échange n'a lieu
que si **les deux valident** la même proposition. Un échange ouvert **bloque** le déplacement et
les autres actions des deux joueurs. Mêmes règles par la commande Discord `/trade` et par
l'activité : tout passe par un service partagé (`src/trade/service.rs`), comme `travel`,
`craft` et `loot`.

## Règles

- **Participants** : deux joueurs distincts du même univers, chacun avec un personnage, au
  **même lieu** (groupe à `SpaceType::Place`, même `actual_space_id`). Pas sur une route.
- **États** : `pending` (proposition envoyée, en attente de réponse) → `open` (acceptée) →
  terminé (`done`, `cancelled`, `declined`, `expired`). Un joueur n'a qu'**un échange actif**
  (`pending` ou `open`) à la fois, qu'il soit à l'origine ou destinataire.
- **Proposer** : le proposant et le destinataire doivent être libres (ni voyage en cours, ni
  craft, ni farm, ni autre échange) et au même lieu. Une proposition expire au bout de
  **120 s** sans réponse.
- **Accepter** : seul le destinataire ; revérifie lieu commun et disponibilité des deux.
- **Pendant un échange `open`** (les deux joueurs) : refusés avec `trade__busy` :
  départ en voyage (`travel` start/join/leave/invite de groupe), craft, farm, utilisation ou
  consommation d'objet, pose d'objet (`place`). La `pending` ne bloque rien.
- **Offre** : chacun remplace **toute** son offre (`[{item_id, amount}]`, au plus **20 lignes**,
  `amount ≥ 1`, pas deux fois le même objet). Chaque objet doit être dans l'inventaire du
  personnage (`HolderType::Character`) en quantité suffisante au moment de l'offre.
  **Toute modification d'offre (de l'un ou l'autre) annule les deux validations** et incrémente
  `version`.
- **Valider** : `validate(version)` ; refusé si `version` n'est pas la version courante
  (`trade__stale`) : on ne valide jamais une offre qu'on n'a pas vue. Quand les deux ont validé
  la même version : **exécution atomique** (transaction MongoDB) — relire les inventaires,
  retirer puis ajouter chaque ligne des deux côtés ; si une quantité manque, rien n'est
  transféré, les validations sont annulées et l'erreur `trade__items_missing` est renvoyée.
  Statut `done`. Un échange vide des deux côtés ne peut pas être validé (`trade__empty`).
- **Annuler** : l'un ou l'autre, à tout moment avant `done`. Refuser : le destinataire d'une
  `pending`.
- **Inactivité** : un échange `open` sans action pendant **10 min** est annulé (`expired`).
  Vérifié à la lecture et par un balayage périodique (1 min).
- **Téléportation admin** d'un joueur en échange : l'échange est annulé d'abord.
- **Sécurité** : aucune duplication possible (transaction + revérification), aucun objet
  d'un tiers, identifiants validés, droits revérifiés à chaque requête (session = joueur).
  Limiteur d'écriture habituel sur les routes POST/PUT.

## Données

Collection `trades` (gardée après la fin, pour l'historique) :

```text
{ _id, universe_id,
  a: { user_id (chaîne), items: [{item_id, amount}], validated: bool },   // proposant
  b: { user_id, items, validated },                                       // destinataire
  status: "pending" | "open" | "done" | "cancelled" | "declined" | "expired",
  place_id (chaîne), version: u64, created_at, updated_at, expires_at (pending seulement) }
```

Index utiles : `(universe_id, status)`, `a.user_id`, `b.user_id`.

`occupation::Busy` gagne `trading: bool` (échange `open`) ; `Busy::check` le refuse pour
`Travel`, `Craft`, `Farm` avec `trade__busy`. Les actions hors `Occupation` (utiliser,
consommer, poser un objet, gestion de groupe) appellent `trade::service::ensure_not_trading`.

## Événements temps réel

`EventKind::TradeUpdated` (sérialisé `trade_updated`), `users: [a, b]`, visible seulement par
eux. Publié à chaque changement (proposition, réponse, offre, validation, fin). Les inventaires
changent par le flux de changements déjà en place (`inventory_updated`).

## API de l'activité (`/api`, session obligatoire)

| Méthode | Chemin | Corps | Réponse |
|---|---|---|---|
| GET | `/trade` | — | `TradeState` |
| POST | `/trade/propose` | `{ "user_id": "…" }` | `TradeState` |
| POST | `/trade/{id}/accept` | — | `TradeState` |
| POST | `/trade/{id}/decline` | — | `TradeState` |
| POST | `/trade/{id}/cancel` | — | `TradeState` |
| PUT | `/trade/{id}/offer` | `{ "items": [{ "item_id": "…", "amount": 2 }], "version": 3 }` | `TradeState` |
| POST | `/trade/{id}/validate` | `{ "version": 3 }` | `TradeState` |

```ts
interface TradeState {
  trade: TradeView | null;          // échange actif (pending ou open) du joueur
  invitations: { trade_id: string; from: { user_id: string; name: string } }[]; // reçues, pending
  last: { id: string; status: 'done' | 'cancelled' | 'declined' | 'expired'; at: number } | null; // dernier fini (< 60 s), pour l'afficher
  server_time: number;
}
interface TradeView {
  id: string;
  status: 'pending' | 'open';
  i_am_initiator: boolean;
  version: number;
  me: TradeSide;
  partner: TradeSide;
  expires_at: number | null;        // pending : fin de la proposition ; open : fin d'inactivité
}
interface TradeSide {
  user_id: string;
  name: string;                     // nom du personnage
  validated: boolean;
  items: { item_id: string; name: string; amount: number; image_url: string | null }[];
}
```

Erreurs : `{ "error": "<clé>" }` avec les clés `trade__*` ci-dessous (mêmes textes que la
commande). Statuts : 400 (requête invalide), 403 (pas votre échange), 404 (échange inconnu),
409 (`trade__stale`, `trade__busy`, état incompatible), 429 (limiteur).

Clés d'erreur et de message (fr + en) : `trade__busy`, `trade__not_here` (pas au même lieu),
`trade__partner_busy`, `trade__already_trading`, `trade__partner_already_trading`,
`trade__self`, `trade__no_character`, `trade__partner_no_character`, `trade__not_found`,
`trade__not_yours`, `trade__not_pending`, `trade__not_open`, `trade__stale`, `trade__empty`,
`trade__items_missing`, `trade__too_many_lines`, `trade__bad_amount`, `trade__duplicate_item`,
`trade__unknown_item`, `trade__not_enough` (offre > inventaire), `trade__expired`,
`trade__proposed`, `trade__accepted`, `trade__declined`, `trade__cancelled`, `trade__done`,
`trade__offer_updated`, `trade__validated`.

## Commande Discord `/trade`

Sous-commandes (noms localisés comme les autres commandes, réponses éphémères avec un embed
récapitulatif des deux offres et des validations) :

- `propose joueur:@membre` : message public dans le salon, qui mentionne le destinataire, avec
  boutons **Accepter** / **Refuser** (seul le destinataire peut cliquer ; boutons désactivés
  quand la proposition se termine).
- `accept`, `decline`, `cancel`, `show`.
- `add objet:<autocomplétion sur son inventaire> quantite:<entier ≥ 1>` /
  `remove objet:<autocomplétion sur son offre>` : modifient l'offre (donc annulent les
  validations).
- `validate` : valide la version courante affichée.
- Le partenaire est prévenu des changements par un message court dans le salon du lieu (ou en
  message privé si le salon n'est pas trouvable).

## Interface de l'activité

- Bouton **Échanger** dans la barre d'actions (désactivé si aucun joueur présent ou si occupé).
- **Fenêtre Échange** (cadre des fenêtres flottantes existantes, jetons de thème CSS) :
  - sans échange : joueurs présents au lieu (d'après `travel.nearby`) → « Proposer » ;
  - proposition envoyée : attente (compte à rebours) et « Annuler » ;
  - **proposition reçue** : bandeau/notification (même hors de la fenêtre) avec Accepter /
    Refuser ;
  - échange ouvert : deux colonnes, **Mon offre** (ajouter depuis mon inventaire avec
    quantité, retirer) et **Son offre** (lecture seule) ; pastilles « Validé » ; bouton
    **Valider** (envoie la version affichée) ; **Annuler** ; message clair quand une
    modification annule les validations ; à la fin, message « Échange effectué » et
    inventaire relu.
- Pendant un échange ouvert, la barre d'actions affiche « Échange en cours » et désactive
  voyage, craft, farm et l'utilisation d'objets (comme les autres occupations,
  `occupation.ts`).
- Temps réel : `trade_updated` → relire `/trade`.
