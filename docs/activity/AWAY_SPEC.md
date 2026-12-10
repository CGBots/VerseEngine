# « Pendant votre absence » (spécification)

Quand un joueur rouvre l'activité après une vraie absence, un panneau résume ce qui lui est
arrivé entre-temps : arrivées de voyage, crafts et fouilles terminés (avec le butin), échanges,
achats et ventes aux adminshops, vols subis ou commis, membres de groupe, invitations… Il le lit
puis le ferme (« OK »). Le panneau ne bloque jamais la carte.

## Présence et « absence »

Collection `activity_visits`, **un document par (univers, joueur)** (index unique
`(universe_id, user_id)`, identifiant Discord en chaîne comme ailleurs) :

```text
{ universe_id, user_id: "<id>",
  last_seen_at: DateTime,                    // dernière présence connue dans l'activité
  shown: { since: DateTime, until: DateTime } | absent   // résumé montré, pas encore fermé
}
```

- **Présence** : la connexion WebSocket (`/api/ws`) authentifiée note `last_seen_at = maintenant`
  **toutes les 5 minutes** (`PRESENCE_BEAT_SECS`) et **à la déconnexion**. Jamais à la connexion :
  le résumé doit être calculé avant que la nouvelle visite n'écrase l'ancienne. Un redémarrage du
  bot coupe les sockets sans passer par la déconnexion : l'écart reste inférieur à un battement.
- **Absent** : `maintenant − last_seen_at ≥ 10 minutes` (`AWAY_MIN_SECS`). Un simple
  rechargement de la page (socket fermée puis rouverte quelques secondes plus tard) ne donne
  donc **jamais** de résumé.
- **Première visite** (aucun document) : le document est créé, aucun résumé (on ne déverse pas
  90 jours de journal sur un nouveau venu).
- `GET /api/me/away` note aussi la présence (`last_seen_at = maintenant`), **après** avoir
  décidé de la fenêtre.

### Fenêtre du résumé (`away_logic::decide_window`, fonction pure)

| Document | Absent ? | Fenêtre |
|---|---|---|
| absent | — | aucune (document créé) |
| sans `shown` | non | aucune |
| sans `shown` | oui | `[last_seen_at, maintenant]` |
| avec `shown` | non | `[shown.since, shown.until]` (même résumé, ex. après un rechargement) |
| avec `shown` | oui | `[shown.since, maintenant]` (nouvelle absence sans avoir fermé : fusion) |

Une fenêtre non vide en évènements est mémorisée dans `shown` jusqu'à la fermeture. Fermer
(`POST /api/me/away/seen { until }`) retire `shown` seulement si `shown.until ≤ until` : un
onglet resté ouvert sur un ancien résumé ne ferme pas un résumé plus récent (fusionné).

## Sources

Le **journal des opérations** (`audit_log`, voir `AUDIT_SPEC.md`), entrées de l'univers dont
`at` est dans la fenêtre et où le joueur est concerné : `actor`, `target` joueur,
`details.members` (voyage de groupe), `details.thief` (vol, quand l'acteur est un autre ou le
bot), `details.other` (échange expiré). Au plus **500** entrées, les plus récentes
(`truncated: true` au-delà).

Hors journal : les **invitations de groupe** en attente (`group_invites`, en mémoire) reçues
dans la fenêtre. Le butin des fouilles (`farm_results`) n'est gardé que 2 min en mémoire : le
journal (`farm.done`, objets réellement donnés) le remplace.

## Ce qui est résumé (liste blanche)

Tout type absent de cette liste est **ignoré** (réglages, musique, carte, adminshops côté admin,
fiches de personnage, objets protégés, actions du joueur sans effet différé…). Regroupement par
type, avec un compte et des détails ; les objets de même nom sont additionnés.

| Groupe | Entrées | Détails |
|---|---|---|
| `arrivals` | `travel.arrive`, joueur membre du groupe | lieux d'arrivée (distincts, ordre chronologique) |
| `teleported` | `teleport.player`, cible = joueur | lieux de destination ; **jamais l'admin**, ni la position d'origine |
| `group_joined` | `travel.join`, cible = joueur, acteur ≠ joueur | noms des personnages qui ont rejoint son groupe |
| `group_left` | `travel.leave`, cible = joueur, acteur ≠ joueur | noms de ceux qui l'ont quitté |
| `group_invites` | invitations en attente reçues dans la fenêtre | noms des invitants |
| `craft_done` | `craft.done`, acteur = joueur | objets produits (`dir = in`) |
| `farm_done` | `farm.done`, acteur = joueur | objets trouvés |
| `trades_done` | `trade.done`, joueur acteur ou cible | partenaires, objets reçus, objets donnés (sens inversé quand l'acteur est le partenaire) |
| `trade_proposals` | `trade.propose`, cible = joueur | noms des proposants |
| `shop_bought` / `shop_sold` | `shop.buy` / `shop.sell`, acteur = joueur | objets achetés (vendus), monnaie payée (reçue) |
| `thefts_suffered` | `theft.done`, cible = joueur | lieux et objets perdus ; **jamais le voleur** |
| `thefts_stopped` | `theft.stop`, acteur = joueur, voleur ≠ joueur | nom du voleur (D3 : révélé à celui qui arrête) |
| `thefts_done` | `theft.done`, acteur = joueur | cibles (personnage ou contenant) et butin |
| `thefts_failed` | `theft.stop` par un autre / `theft.expire` / `theft.abort` par le bot, voleur = joueur | nombre arrêtés, nombre expirés ; **jamais qui a arrêté** |

## Confidentialité et règles du jeu

- **Seulement ce qui concerne le joueur** : chaque groupe est construit à partir du rôle exact du
  joueur dans l'entrée (acteur, cible, membre, voleur) ; une entrée où il n'a pas le rôle attendu
  est ignorée.
- **Vol (D3)** : la victime n'apprend **jamais** le voleur : pour elle, seuls le lieu et les
  objets perdus sont lus (ni `actor`, ni `actor_name`, ni `details.thief`). Comme les messages du
  vol (`theft::notify`), seule l'issue la concerne : un vol réussi (« la victime le découvre dans
  son inventaire »). Les tentatives arrêtées ou expirées ne laissent **aucune trace** chez la
  victime (spécification du vol). Le voleur n'apprend jamais qui l'a arrêté. Le nom du voleur
  n'est donné qu'à celui qui l'a arrêté, qui l'a déjà appris à ce moment-là.
- **Actions d'admin** : la téléportation du joueur est résumée sans l'admin ; aucune autre
  action d'admin (réglages, musique, carte, shops, objets protégés, fiches) n'apparaît, même
  quand le joueur est lui-même admin.
- **Routes et brouillard** : jamais d'identifiant ni de nom de route (`details.road_id`,
  `from`, `from_road`, `from_place` ignorés). Les lieux nommés sont ceux où le joueur est arrivé,
  a été déplacé, a échangé ou a été volé : il les connaît déjà.
- **Mode admin et spectateur** : `GET /api/me/away?view=…` (toute vue autre que la vue joueur)
  et une session sans personnage renvoient un résumé vide, sans rien écrire. Un admin en mode
  joueur a son propre résumé (mêmes règles qu'un joueur).

## API

- `GET /api/me/away` →
  `{ away: bool, since: u64|null, until: u64|null, truncated: bool, groups: [...], server_time }`.
  `groups` : liste d'objets `{ kind, count, ... }` (voir `away_logic::AwayGroup`, sérialisation
  `snake_case`, objets `{ name, amount }`).
- `POST /api/me/away/seen` `{ "until": u64 }` (corps strict, `deny_unknown_fields`, limiteur
  d'écriture) → `{ ok: true, closed: bool, server_time }`. Note aussi la présence.

## Interface

Panneau `AwayNotice` dans `.map-notices` (au-dessus des invitations d'échange et alertes de
vol), affiché après le chargement, seulement hors mode admin et avec un personnage : titre
« Pendant votre absence », une ligne par groupe, bouton « OK » qui ferme le panneau puis appelle
`/seen`. La mise en forme (listes de noms et d'objets, « et N de plus ») est dans
`away/model.ts`, testée. Couleurs : variables du thème seulement.

Pas de commande Discord pour l'instant (l'activité est la cible) ; la logique pure
(`activity::away_logic`) est réutilisable pour un futur `/character news`.
