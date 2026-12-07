# Adminshops et monnaie (spécification)

Un **adminshop** est une boutique tenue par l'univers, placée par un admin dans un lieu. Les
joueurs présents au lieu y **achètent** et y **revendent** des objets contre la **monnaie** de
l'univers. Mêmes règles par les commandes Discord (`/shop`, `/adminshop`) et par l'activité :
tout passe par le service partagé `src/shop/service.rs`, comme `trade` et `craft`.

## Monnaie

- La monnaie est **un objet comme les autres**, sans effets (`universe.currency_item_id`) : elle
  se possède, s'échange et **se vole** comme tout objet (inventaire, échanges, vol, protection
  contre le vol). Seuls les adminshops la traitent à part : affichage du solde, prix exprimés
  dans son nom, monnaie virtuelle et illimitée côté shop.
- **Définir** : un objet existant, ou un nom (l'objet est alors créé : usage `none`, valeur 1).
  Proposée à la création de l'univers (`/universe create_universe … monnaie:`, facultative),
  **obligatoire au placement du premier adminshop**, modifiable à tout moment dans les réglages
  admin de l'univers (activité) ou par `/adminshop currency`.
- **Changer** : désigner un autre objet est permis. **Supprimer** : jamais, une fois définie
  (pas de route ni de commande pour revenir à « aucune monnaie »). L'objet monnaie ne peut pas
  être supprimé (`/item delete`, éditeur) tant qu'il est la monnaie.
- **Renommer** : renomme l'objet lui-même (`item::service::rename_item`) : son nom, les tables
  de loot qui le citent par son nom, et le titre de ses posts wiki.
- La monnaie ne peut pas être **mise en rayon** dans un adminshop.

## Valeur des objets

- Chaque objet a une **valeur** entière (`item.value`, 0 par défaut, 0 pour les objets
  existants). Réglée à la création (`/item create … valeur:`, éditeur de l'activité), ou par
  `/adminshop value`, et dans l'éditeur.
- Sans monnaie définie, la valeur s'enregistre quand même, avec un **avertissement**
  (`shop__no_currency_warning`).
- Bornes : 0 à 1 000 000 000.

## Adminshops

```text
admin_shops { _id, universe_id, category_id (lieu, chaîne), name, created_by, created_at,
  entries: [{ item_id, buy_price?: u64, sell_price?: u64, stock?: u64 }] }
```

- **Plusieurs par lieu**, distingués par leur nom (unique dans le lieu, même règle que les noms
  d'objets, 50 caractères). Au plus 20 shops par lieu, 200 objets par shop.
- **Rayon** : vide à la création ; l'admin ajoute et retire les objets.
- **Prix**, du point de vue du joueur :
  - `buy_price` : ce que le joueur **paie** pour acheter ; par défaut la valeur de l'objet ;
  - `sell_price` : ce que le shop **paie** pour racheter ; par défaut la valeur de l'objet.
  Un override à `null` revient à la valeur par défaut (qui suit donc les changements de valeur).
- **Stock** : illimité par défaut (`stock` absent). Si l'admin fixe un stock, un achat le
  décrémente (refus `shop__out_of_stock` à 0) et un rachat l'incrémente.
- La **monnaie du shop est virtuelle et illimitée** : le shop paie toujours les rachats.
- On ne rachète que les objets **en rayon** dans ce shop.

### Alerte d'enrichissement

Un joueur ne doit pas pouvoir s'enrichir en achetant à un shop pour revendre (au même ou à un
autre). Pour un objet, avec `B` = prix d'achat effectif dans un shop et `S` = l'ensemble
{valeur par défaut} ∪ {prix de rachat effectifs de tous les shops qui l'ont en rayon} :
**alerte si `B < max(S)`**. Symétriquement, un prix de rachat supérieur à la valeur ou à un prix
d'achat d'un shop déclenche l'alerte. L'alerte **n'empêche rien** : elle est affichée à
l'enregistrement (commande et activité) et listée dans la vue admin du shop
(`shop::logic::arbitrage`).

## Transactions

- **Acheter** `n` exemplaires : le joueur doit être arrêté au lieu du shop (pas en voyage), ne
  pas être en échange (`trade__busy`), avoir `n × prix` de monnaie. Dans une transaction
  MongoDB : stock décrémenté (si limité), monnaie retirée, objet ajouté. Prix et stock relus
  dans la transaction : le prix payé est celui annoncé (`expected_price` facultatif ; s'il a
  changé, refus `shop__price_changed` avec le nouveau prix).
- **Revendre** `n` exemplaires : mêmes conditions de lieu ; objet retiré, monnaie ajoutée,
  stock incrémenté (si limité).
- `1 ≤ n ≤ 1000`, total borné à `u64` (refus `shop__too_expensive` en cas de dépassement).
- Un prix de 0 est permis (objet gratuit / rachat sans valeur).
- Journal : `shop.buy`, `shop.sell` (domaine `shop`), et côté admin `shop.create`,
  `shop.delete`, `shop.entry`, `shop.currency`, `item.value`.

## Recherche

Une seule logique (`shop::search`, pure) pour l'admin (objets de l'univers à mettre en rayon,
`/adminshop search`) et le joueur (rayon d'un shop, `/shop browse`) :

- **nom** : contient le texte, sans casse ni accents ;
- **effet** : l'objet a un effet sur cette statistique ;
- **valeur / prix** : min et max (sur la valeur pour l'admin, sur le prix d'achat pour le joueur) ;
- **usage** : consommable, utilisable, plaçable, équipable, aucun.

L'activité applique la même logique côté client (`web/activity/src/shop/search.ts`, mêmes tests).

## Commandes Discord

Joueur (`/shop`) :
- `browse [boutique] [nom] [effet] [usage] [prix_min] [prix_max]` : carrousel des objets en
  rayon d'un shop du lieu (prix d'achat, de rachat, stock, solde du joueur) ; sans `boutique`,
  le premier shop du lieu ; les autres shops sont listés en pied de page.
- `buy boutique objet [quantité]`, `sell boutique objet [quantité]` (autocomplétion).

Admin (`/adminshop`, administrateurs) :
- `place nom [monnaie]` : place un shop au lieu du salon courant (`monnaie` obligatoire si
  aucune n'est définie) ; `delete boutique` ; `rename boutique nom` ;
- `add boutique objet [prix_achat] [prix_rachat] [stock]`, `remove boutique objet` ;
- `currency objet`, `currency_rename nom` ; `value objet valeur` ; `alerts` (alertes
  d'enrichissement) ;
- `search [nom] [effet] [usage] [valeur_min] [valeur_max]` : carrousel de tous les objets (valeur,
  effets, shops qui les vendent).

Les filtres des carrousels sont gardés dans l'identifiant des boutons (`shop::filters`) : la page
suivante les conserve, même après un redémarrage du bot.

## Activité

- Bouton **Boutique** (barre d'actions) : shops du lieu en onglets, recherche + filtres, achat /
  revente avec quantité, solde de monnaie. Relue à l'évènement `shop_updated` (et inventaire,
  voyage).
- Mode admin, bouton **Boutiques** : monnaie, alertes, créer / renommer / supprimer un shop, rayon (recherche dans les objets de
  l'univers, prix, stock), alertes d'enrichissement.
- Réglages de l'univers (admin) : monnaie (choisir un objet ou un nom, renommer).
- Éditeur d'objets : champ **valeur**.

## Sécurité

Droits revérifiés à chaque requête (admin pour tout ce qui modifie un shop, la monnaie ou une
valeur). Identifiants validés et rattachés à l'univers. Transactions : aucune duplication de
monnaie ou d'objet, prix et stock relus dans la transaction. Limiteur d'écriture habituel.
