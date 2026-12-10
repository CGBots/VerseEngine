# Vol (spécification)

Demande du 25/11/2026. Dans un lieu, un joueur peut tenter de **voler une personne présente ou un
contenant** du lieu. Pendant un délai réglé par l'admin, toute personne présente au lieu peut
**s'opposer** ; ensuite le voleur choisit ce qu'il prend, et reste arrêtable tant qu'il n'a pas
validé. À la fin, l'alerte disparaît partout, **sans laisser de trace**. Même logique par
commande Discord et par l'activité : service partagé `src/theft/service.rs` (comme `trade`).

## Décisions de l'utilisateur (25/11/2026)

| # | Sujet | Décision |
|---|---|---|
| D3 | Ce que voient les témoins | **Voleur anonyme ; révélé seulement à celui qui l'arrête.** |
| D4 | Effet d'une opposition | **Vol annulé, c'est tout** (le voleur est prévenu ; rien n'est pris). |

## Règles

- **Cibles** : (a) un joueur présent au **même lieu** (groupe à `SpaceType::Place`, même
  `actual_space_id`, à l'arrêt), hors soi-même ; (b) un **contenant** du lieu : objet posé
  (`Tool`, même `category_id` que le lieu) qui a un inventaire (`inventory_id`).
- **Protection** : un contenant **protégé** par un admin (`Tool.protected = true`, faux par
  défaut) est impossible à cibler (`theft__protected_container`).
- **Lancer** (`start`) : le voleur doit être libre (ni voyage, ni craft, ni farm, ni échange, ni
  autre vol) et au lieu ; la cible n'est pas déjà visée par un autre vol. Statut `waiting`,
  fin du délai `opens_at = now + universe.theft_delay_secs` (réglage admin, **de 0 à l'infini,
  sans borne haute** — décision du 25/11/2026 ; défaut **24 h** (86 400 s) — décision du 25/11/2026 : les joueurs ne sont pas toujours là, ils doivent pouvoir réagir ; calcul en addition saturée, stockage
  sans débordement). Délai 0 : le vol passe aussitôt en `open` (toujours opposable jusqu'à la
  validation).
- **Alerte** :
  - message dans le salon du lieu : « Quelqu'un tente de voler {cible} » (D3 : jamais le nom du
    voleur), avec un bouton **S'opposer** (pour qui joue par Discord) ;
  - dans l'activité, **notification** pour chaque joueur présent au lieu (sauf le voleur), avec
    deux boutons : **Réagir** (s'opposer) et **Fermer les yeux** (masque l'alerte pour ce joueur
    seulement, sans effet sur le vol).
- **S'opposer** : n'importe quel joueur présent au lieu (pas le voleur), pendant `waiting` **et**
  `open`. Le vol est annulé (D4) ; le voleur reçoit « Ta tentative a échoué » ; **celui qui s'est
  opposé, et lui seul, apprend le nom du voleur** (D3), en privé (réponse éphémère ou
  notification de l'activité).
- **Après le délai** (`open`) : le voleur voit le contenu volable de la cible (inventaire du
  personnage moins les objets protégés ; ou inventaire du contenant) et choisit des lignes
  `[{item_id, amount}]` (au plus 20, quantités disponibles). Il peut **abandonner**. Le vol reste
  opposable jusqu'à la validation. Phase `open` limitée à **5 min** (sinon annulé).
- **Valider** : transaction MongoDB, comme l'échange (aucune duplication possible) : le vol
  passe à `done` seulement s'il est encore `open` ; chaque ligne est retirée (quantité complète
  exigée, objet non protégé revérifié) puis ajoutée au voleur. Une quantité manquante : rien
  n'est pris, le voleur peut rechoisir.
- **Fin** (validé, annulé, abandonné, expiré) : le **message du salon est supprimé** et les
  notifications disparaissent (événement temps réel). **Aucune trace** : pas de message de
  résultat dans le salon. La victime d'un vol réussi le découvre dans son inventaire.
  L'enregistrement en base est supprimé à la fin (pas d'historique).
- **Occupation** : un voleur en cours (`waiting` ou `open`) est occupé (`Busy.stealing`) : pas de
  voyage, craft, farm, échange, utilisation d'objet, gestion de groupe (`theft__busy`). La cible
  n'est pas bloquée (ses objets sont revérifiés à la validation).
- **Téléportation** du voleur : le vol est annulé.
- **Sécurité** : droits revérifiés à chaque requête ; ids validés ; limiteur d'écriture ; un seul
  vol actif par voleur et par cible (index unique partiel) ; le nom du voleur n'est jamais envoyé
  à quelqu'un d'autre que l'opposant qui l'a arrêté (ni dans les DTO des témoins, ni dans le
  message du salon, ni dans les journaux visibles des joueurs).

## Données

- `thefts` : `{ _id, universe_id, place_id, thief_id, target: {kind: "player", user_id} | {kind: "container", tool_id},
  status: "waiting" | "open", started_at, opens_at, closes_at, channel_id, message_id }` —
  supprimé à la fin.
- `Universe` : `theft_delay_secs` (défaut 86 400 s = 24 h, ≥ 0, sans maximum).
- `Tool` : `protected: bool` (défaut faux).

## API de l'activité

| Méthode | Chemin | Corps | Réponse |
|---|---|---|---|
| GET | `/theft` | — | `TheftState` |
| GET | `/theft/targets` | — | `{ players: [{user_id, name}], containers: [{tool_id, name, protected}] }` (lieu du joueur) |
| POST | `/theft/start` | `{ target: {kind:'player', user_id} \| {kind:'container', tool_id} }` | `TheftState` |
| POST | `/theft/{id}/oppose` | — | `{ result: 'theft__stopped', thief_name: string }` |
| POST | `/theft/{id}/ignore` | — | `TheftState` (« fermer les yeux » : masque l'alerte pour soi) |
| GET | `/theft/{id}/loot` | — | `{ items: [{item_id, name, amount, image_url}] }` (voleur, `open`) |
| POST | `/theft/{id}/take` | `{ items: [{item_id, amount}] }` | `TheftState` |
| POST | `/theft/{id}/abort` | — | `TheftState` |
| PUT | `/admin/containers/{tool_id}/protected` | `{ protected: bool }` | `{ tool_id, protected }` |

```ts
interface TheftState {
  mine: { id: string; target_name: string; status: 'waiting' | 'open'; opens_at: number; closes_at: number } | null; // je vole
  alerts: { id: string; target_name: string; status: 'waiting' | 'open'; opens_at: number }[];  // vols en cours dans mon lieu (sauf ignorés), sans le voleur
  last: { result: 'theft__done' | 'theft__failed' | 'theft__aborted' | 'theft__expired'; at: number } | null; // pour le voleur
  server_time: number;
}
```

Réglages de l'univers (`/admin/universe/settings`) : ajouter `theft_delay_secs` (lecture et
écriture, bornes vérifiées).

Événement temps réel `theft_updated` : à chaque changement, publié aux joueurs du lieu et au
voleur.

## Commandes Discord

- `/steal player:@membre` ou `/steal container:<autocomplétion>` (nom localisé « vol ») ; puis
  `/steal take objet:<autocomplétion sur le contenu volable> quantite`, `/steal validate`,
  `/steal abort`, `/steal show`. Réponses éphémères.
- Bouton **S'opposer** sur le message du salon : n'importe quel joueur présent (vérifié) ; réponse
  éphémère avec le nom du voleur (D3).
- Admin : protection d'un contenant par l'activité (mode admin, fiche du lieu : liste des
  contenants avec un interrupteur « Protégé ») et par `/item protect contenant:<…> protege:<bool>`.

## Interface de l'activité

- Bouton **Voler** dans la barre d'actions (désactivé si occupé ou si rien à voler ici) : choix de
  la cible (joueurs présents, contenants non protégés), confirmation.
- Fenêtre du voleur : compte à rebours du délai, puis contenu volable avec quantités, « Prendre »
  (valider) et « Abandonner » ; message de résultat (`last`).
- **Notification des témoins** (même fenêtre fermée) : « Quelqu'un tente de voler {cible} » avec
  **Réagir** / **Fermer les yeux** ; après « Réagir », message privé avec le nom du voleur.
- Mode admin : interrupteur « Protégé » sur les contenants (fiche du lieu) ; réglages de
  l'univers : délai d'opposition (s, ≥ 0, sans maximum).
- Pendant un vol, la barre affiche « Vol en cours » et bloque les autres actions (`occupation.ts`).

## Révision du 25/11/2026 : la victime

- **La victime sait que c'est elle** : son alerte dit « Quelqu'un tente de vous voler ! »
  (`AlertDto.you_are_target`), elle la voit même hors du lieu, et elle reçoit un **message privé**
  (lieu, échéance, jamais le voleur) avec **S'opposer** et **Fermer les yeux**, supprimé à la fin
  du vol comme l'alerte du salon. Elle peut s'opposer **d'où qu'elle soit**.
- **Fermer les yeux, pour la victime, c'est consentir** : le délai d'attente prend fin, le voleur
  accède aussitôt à son inventaire (le vol reste arrêtable par les autres jusqu'à la validation).
  Pour un témoin, « fermer les yeux » masque seulement l'alerte.
- **Réglage admin « Mentionner la victime »** (`Universe.theft_ping_victim`, défaut non) : l'alerte
  du salon mentionne la victime (`<@id>`, seule mention autorisée) au lieu de seulement la nommer.
  Sans effet pour un contenant. Le voleur n'est jamais nommé.
- **Plus de limite de temps pour choisir** (25/11/2026) : la phase `open` ne finit pas d'elle-même
  (`closes_at` = plus grande heure enregistrable). Le vol se termine quand le voleur prend ou
  abandonne, ou quand quelqu'un s'y oppose. Remplace « Phase `open` limitée à 5 min ».

## Révision du 25/11/2026 : déroulé de `/vol` sur Discord (demande de l'utilisateur)

**Principe** : tout doit marcher par commande ; l'activité n'est qu'un joli rendu de ces commandes.

1. **`/vol tenter type:<Joueur | Contenant>`** : un seul paramètre, **obligatoire**, à choix
   (plus d'options `joueur` / `contenant`). Réponse **éphémère** (visible du voleur seul :
   l'anonymat D3 l'exige, une réponse publique afficherait « X a utilisé /vol ») :
   - `Joueur` : un **menu déroulant** des joueurs présents au lieu (hors soi) ;
   - `Contenant` : un **carrousel** des contenants non protégés du lieu, comme celui de
     l'inventaire (`utility::carousel`) : page par contenant, Précédent / Suivant, **Choisir**.
   Le choix lance le vol ; la réponse éphémère devient le **panneau du voleur** (voir 3).
2. **Message public du vol** (posté par le bot dans le salon du lieu, sans lien visible avec le
   voleur ; mention ou nom de la victime selon le réglage admin) : cliquable par **n'importe qui**,
   avec deux boutons :
   - **Arrêter** (`theft:stop:<id>`) : cliqué par le **voleur** → le vol est **abandonné** ;
     cliqué par **quelqu'un d'autre** (présent au lieu, ou la victime d'où qu'elle soit) → le vol
     est **arrêté** : le voleur est prévenu qu'il a été arrêté (message privé), l'opposant apprend
     seul le nom du voleur (réponse éphémère). Les anciens boutons `theft:oppose:<id>` font de même.
   - **Fermer les yeux** (`theft:consent:<id>`) : n'agit **que pour la victime** → elle autorise
     le vol (le voleur accède aussitôt à son inventaire). Pour tout autre : réponse éphémère « Ce
     bouton ne sert qu'à la personne visée : vous pouvez ignorer ce message. » Pour un contenant,
     il n'y a pas de victime : même réponse pour tous.
   Le message est supprimé à la fin du vol (aucune trace). Le message privé de la victime porte
   les mêmes deux boutons.
3. **Panneau du voleur** (éphémère ; `/vol voir` le réaffiche à tout moment, un jeton
   d'interaction expirant au bout de 15 min) :
   - pendant le délai : cible, échéance (horodatage Discord relatif), bouton **Abandonner** ;
   - une fois ouvert : **carrousel du butin** (page par objet volable : nom, quantité
     disponible, quantité choisie), boutons **−**, **+**, **Tout**, Précédent / Suivant, puis
     **Valider** (prend la sélection) et **Abandonner**. La sélection est celle de `/vol prendre`
     (mêmes données). `/vol prendre`, `/vol valider`, `/vol abandonner`, `/vol opposer`,
     `/vol fermer_les_yeux` restent disponibles en texte.
- **Butin par boutons seulement** (26/11/2026) : `/vol prendre` et `/vol valider` sont retirés ; le
  butin se choisit et se prend avec les boutons du panneau (−, +, Tout, Valider). Quand le vol
  s'ouvre, le voleur reçoit un message privé avec le bouton **Choisir mon butin**, qui transforme
  ce message en panneau (`/vol voir` le réaffiche aussi).
- **Opposition et consentement par boutons seulement** (26/11/2026) : `/vol opposer` et
  `/vol fermer_les_yeux` sont retirés ; ils font double emploi avec les boutons **Arrêter** et
  **Fermer les yeux** du message public et du message privé de la victime. Restent `/vol tenter`,
  `/vol voir`, `/vol abandonner`.
