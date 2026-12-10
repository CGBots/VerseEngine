# Journal des opérations (spécification)

Demande du 26/11/2026 : garder une trace de **toutes les opérations de jeu** (qui, quoi, où,
quand, avec quoi) pour que les admins puissent comprendre ce qui s'est passé (litiges, triche,
suivi du RP). Le journal est **réservé aux admins** : il ne contredit pas l'anonymat du vol ni
l'« aucune trace » visible des joueurs.

## Principes

- **Une ligne par opération**, écrite par les **services partagés** (`travel::service`,
  `trade::service`, `theft::service`, `craft`, `loot`, `item::service`, `teleport`, réglages…),
  donc identique que l'action vienne d'une commande ou de l'activité.
- **Jamais bloquant** : l'écriture se fait en tâche de fond (`audit::record`) ; un échec est
  journalisé (`tracing::warn!`) et n'annule jamais l'opération de jeu.
- **Après coup seulement** : on note ce qui a réellement eu lieu (après la transaction réussie,
  après la mise à jour en base), jamais une intention refusée — sauf les refus de sécurité utiles
  (voir « Refus notés »).
- **Conservation : 90 jours** (index TTL MongoDB sur `at`), réglable par `AUDIT_RETENTION_DAYS`.
- **Rien de secret dans le journal** : ni jeton, ni contenu de message privé ; les noms sont
  figés au moment de l'opération (un personnage renommé ne réécrit pas l'histoire).

## Données

Collection `audit_log` :

```text
{ _id, universe_id, at: DateTime, kind: "<domaine>.<action>",
  actor: "<user id>" | null,            // qui agit (null : le bot, ex. expiration)
  actor_name: "<nom du personnage>" | null,
  place: { id, name } | null,           // où (lieu ; ou route : { road_id, name })
  target: { kind: "player"|"container"|"place"|"road"|"item"|"recipe"|..., id, name } | null,
  items: [{ item_id, name, amount }],   // objets concernés (donnés, reçus, pris, produits, consommés)
  details: { ... }                      // le reste, propre à chaque type (petit, sans secret)
}
```

Index : `(universe_id, at desc)`, `(universe_id, actor, at desc)`, `(universe_id, kind, at desc)`,
TTL sur `at`.

## Ce qui est noté (`kind`)

| Domaine | Actions |
|---|---|
| `travel` | `start` (départ : de, vers, route, groupe), `arrive`, `stop`, `join`, `leave` |
| `teleport` | `player` (qui, par quel admin, vers où) |
| `trade` | `propose`, `accept`, `decline`, `cancel`, `expire`, `done` (les deux offres échangées) |
| `theft` | `start` (voleur, cible), `open` (délai écoulé / consentement), `consent` (victime), `stop` (par qui), `abort`, `expire`, `done` (butin pris) |
| `craft` | `start` (recette, lieu, ingrédients), `done` (produits), `stop` |
| `farm` | `start` (lieu), `done` (objets trouvés), `stop` |
| `item` | `use`, `consume` (effets), `place` (posé, où), `container_protect` (admin) |
| `character` | `create`, `request`, `accept`/`refuse` (demande de personnage) |
| `settings` | `universe` (vitesse/origine du temps, brouillard, réglages du vol : avant → après, par qui) |
| `music` | `add`, `update`, `delete` (bibliothèque, par quel admin) |
| `map` | `import`, `render` (par qui), `edit` (comptes de lieux et routes créés, renommés, supprimés ; MAP_EDIT_SPEC.md), `place_rename` (lieu renommé sur Discord, suivi par le bot : avant, après, objet renommé) |

Refus notés (sécurité) : rien pour l'instant ; à ajouter si besoin (ex. actions admin refusées).

## Lecture

- **Commande `/journal`** (nom localisé), **administrateurs seulement** (droits revérifiés
  comme les autres commandes admin), réponse **éphémère** : filtres facultatifs `joueur`
  (membre), `type` (choix parmi les domaines), `depuis` (durée : `1h`, `24h`, `7j`…, défaut 24 h),
  `lieu` (autocomplétion). Affichage : 15 lignes par page, la plus récente d'abord, avec
  Précédent / Suivant ; une ligne = horodatage Discord, type, acteur, lieu, résumé (cible, objets).
- **Export** : bouton « Exporter » → fichier CSV en pièce jointe éphémère (au plus 5 000 lignes).
- Plus tard : vue dans le mode admin de l'activité (même API).
