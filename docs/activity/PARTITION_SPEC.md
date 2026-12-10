# Répartition compacte des lieux entre serveurs : cahier des charges

Demande du 04/12/2026 : à la création d'un univers (import d'une carte), certains serveurs Discord
deviennent de simples plateformes de transition, faites de lieux éparpillés sans route entre eux.
La répartition doit d'abord donner à chaque serveur des **régions compactes et d'un seul tenant**.
Précision du même jour : plusieurs continents sur un même serveur ne posent pas de problème ; ce
qui gêne, ce sont des lieux sans route vers les autres lieux de leur serveur (hors îles et lieux
sans route), et le nombre de serveurs doit rester minimal.

Remplace l'algorithme de `IMPORT_SPEC.md` § 7.4 (décision I4). Les limites de Discord et le
budget d'un serveur (60 lieux, 250 rôles, 500 salons) ne changent pas.

Code concerné : `src/activity/map/partition.rs` (algorithme pur), `import_plan.rs` (entrées et
résultat), `web/activity/src/admin/ImportWizard.tsx` et `ImportPreview.tsx` (aperçu).

## 1. Constat

Mesure sur la carte Fludar (264 lieux retenus, 5 serveurs), avec la répartition actuelle.
Un **morceau** est un groupe de lieux d'un même serveur reliés entre eux par des routes de ce
serveur.

| | Sans routes maritimes | Avec routes maritimes |
|---|---|---|
| Routes entre serveurs | 11 | 50 |
| Serveur le plus morcelé | 7 morceaux : 54 + 6 lieux seuls | 11 morceaux : 25 + 6 + 3 + 8 lieux seuls |
| Lieux par serveur | 54, 30, 60, 60, 60 | 42, 42, 60, 60, 60 |

Causes, dans le code actuel :

1. **Remplissage jusqu'à 60.** Les premières régions se remplissent au maximum. La dernière
   récupère les restes, coincés entre les autres.
2. **Affectation trop tôt.** Un lieu est donné au premier serveur qui l'atteint, pas au plus
   proche par la route. Une région peut ainsi s'étirer à travers une autre.
3. **Lieux non atteints.** Ils vont au serveur le plus proche à vol d'oiseau qui a de la place,
   même sans aucune route vers lui.
4. **Raffinement sans contrôle.** Un lieu change de serveur si cela réduit le nombre de routes
   coupées, même si son ancien serveur se retrouve coupé en deux.

## 2. Objectifs, par ordre de priorité

| # | Objectif | Nature |
|---|---|---|
| P1 | Respecter les limites de Discord (lieux, rôles, salons). | Obligatoire, inchangé. |
| P2 | **Pas de morceau évitable** : chaque partie d'un continent posée sur un serveur est d'un seul tenant. Depuis un lieu, on rejoint par les routes du serveur tous les lieux du même continent sur ce serveur. Plusieurs continents peuvent partager un serveur. | Obligatoire. Les îles et les lieux sans route ne comptent pas (§ 4.1). |
| P3 | **Peu de routes coupées**, en coupant de préférence aux frontières naturelles : routes maritimes, longues routes, cols. | À optimiser. |
| P4 | **Régions compactes** : ramassées autour d'un centre, sans bras qui s'étire. | À optimiser. |
| P5 | **Équilibre avec marge** : des serveurs de taille proche, sous la limite, pour pouvoir ajouter des lieux plus tard. | À optimiser. |

En cas de conflit, l'objectif le plus haut l'emporte. Par exemple, un serveur peut avoir
quelques lieux de moins que les autres si cela évite de couper une région en deux.

## 3. Définitions

- **Graphe** : les lieux retenus et les routes retenues de l'aperçu (routes maritimes comprises
  si la case est cochée).
- **Composante** : un ensemble de lieux reliés par des routes, sans route vers le reste. Une île
  sans route maritime est une composante à elle seule.
- **Coût d'une route coupée** : plus la route est facile à couper, plus son coût est faible.
  - Route terrestre : `1 / (1 + longueur / longueur médiane)`. Couper une route deux fois plus
    longue que la médiane coûte trois fois moins que couper une route très courte.
  - Route maritime : la moitié du coût d'une route terrestre de même longueur.
  - On minimise la **somme des coûts** des routes coupées, et plus seulement leur nombre.
- **Taille cible** d'un serveur : `⌈lieux / k⌉`, avec `k` le nombre de serveurs (§ 4.2).

## 4. Algorithme

Déterministe, sans aléa, testé hors Discord comme aujourd'hui.

### 4.1 Composantes d'abord

1. Calculer les composantes du graphe.
2. **Une composante qui tient dans un serveur n'est jamais coupée.**
3. Ranger les composantes dans les serveurs, de la plus grande à la plus petite. Chacune va dans
   le serveur où elle laisse le moins de place perdue. Un serveur peut recevoir des parties de
   plusieurs continents.
4. Les **lieux isolés** (sans aucune route) et les **petites îles** rejoignent le serveur le plus
   proche sur la carte qui a de la place. C'est la seule exception à P2 : comme ces lieux n'ont
   aucune route vers le reste, ils ne forment de toute façon qu'un morceau à part. L'aperçu les
   signale comme tels.

### 4.2 Découpage d'une composante trop grande

Une composante plus grande que la place libre est **découpée à la taille de cette place** :

1. Choisir le serveur qui a le plus de place libre (jusqu'à la taille cible).
2. Faire grandir une région depuis le lieu le plus excentré de la composante, toujours vers le
   lieu le plus proche par la route. Un lieu n'est affecté qu'au moment où il est le plus
   proche. Ça corrige la cause 2.
3. Régions candidates : les débuts de cette croissance (les bouts du reste détachés rejoignent
   la région), et les branches de l'arbre des plus courts chemins issu du lieu opposé (une
   branche part toujours d'un seul tenant et laisse un reste d'un seul tenant, même sur un réseau
   en étoile).
4. Parmi les tailles permises (de 75 % de la place libre à la place libre), garder celle dont la
   frontière coûte le moins, puis la plus proche de la place libre. La place perdue est bornée :
   la marge totale (capacité des serveurs vides moins les lieux restants) est partagée entre les
   serveurs encore à remplir. Si aucune région n'a une taille permise, on prend la plus grande
   qui tient.
5. La région va sur ce serveur ; le reste, d'un seul tenant, est rangé à son tour (§ 4.1).

Le rangement est fait avec quatre partages de la marge (1, 2 ou 4 parts par serveur à remplir,
ou toute la marge à chaque découpe) ; on garde le résultat qui utilise le moins de serveurs, puis
qui coupe le moins de routes. Enfin, un petit serveur ajouté (moitié de la taille utile au plus)
se vide dans ses voisins quand chacune de ses parties peut rejoindre un serveur relié à elle par
une route et qui a la place (une île : le serveur le plus proche).

Un réseau en étoile peut demander plus que `⌈lieux / taille utile⌉` serveurs : deux bouts de
branches différentes ne peuvent pas partager un serveur sans y former deux morceaux.

Si le serveur contient déjà une partie du même continent, la région grandit depuis les lieux
qui la touchent, pour rester reliée à elle. La découpe place les coupures là où le graphe est
étroit : un isthme, un détroit, un col. Le raffinement (§ 4.3) s'applique ensuite à chaque
continent partagé entre plusieurs serveurs.

### 4.3 Raffinement de la frontière

Un lieu de bordure passe d'un serveur A à un serveur B voisin seulement si **toutes** ces
conditions sont vraies :

- il a au moins une route vers B ;
- A reste d'un seul tenant sans lui ;
- les tailles restent entre `taille cible − 15 %` et la taille utile ;
- la somme des coûts des routes coupées baisse, ou reste égale et la région devient plus
  compacte (distance moyenne au centre plus faible).

On répète jusqu'à ce qu'aucun déplacement n'améliore plus rien (50 passes au plus, comme
aujourd'hui).

### 4.4 Lieux déjà créés (ré-import, fusion)

Les lieux déjà rattachés à un serveur restent **fixés** sur ce serveur, comme aujourd'hui.

- Les régions grandissent à partir des lieux fixés de chaque serveur.
- Un nouveau lieu rejoint le serveur fixé voisin le plus proche par la route.
- Si les lieux fixés d'un serveur forment déjà plusieurs morceaux, on garde cet état existant,
  mais aucun nouveau lieu ne crée de morceau supplémentaire.

### 4.5 Nombre de serveurs

On part du nombre minimal de serveurs, `⌈lieux / taille utile⌉`, où la taille utile est la
limite moins la marge (§ 7, Q1). On en ajoute un tant que les
budgets de Discord ne tiennent pas, comme aujourd'hui. Si l'admin a choisi des serveurs dans
l'aperçu, on les utilise en priorité.

## 5. Aperçu de l'import

La carte de l'aperçu colore déjà chaque lieu selon son serveur. On ajoute, pour chaque serveur :

- le nombre de lieux, sur la limite (ex. « 53 / 60 ») ;
- le nombre de **routes vers d'autres serveurs** ;
- le nombre de **morceaux**, avec un avertissement si un serveur en a plus d'un pour une autre
  raison que des lieux isolés.

Le total des routes coupées reste affiché.

## 6. Tests

Tests unitaires de `partition.rs` (sans base de données) :

- aucun morceau évitable, sur une ligne, une grille, deux grappes et des îles ;
- quatre continents de 73, 72, 54 et 54 lieux tiennent sur 5 serveurs ;
- un réseau en étoile (un carrefour, 7 branches de 37 lieux) se répartit sans boucler ;
- deux grappes reliées par une route maritime sont séparées sur cette route ;
- entre une coupure sur une route courte et une coupure sur une route longue, la longue est
  choisie ;
- 264 lieux répartis sur 5 serveurs donnent des tailles proches (aucun en dessous de
  `taille cible − 15 %`) ;
- les lieux fixés restent sur leur serveur, et un nouveau lieu rejoint le serveur voisin ;
- le résultat est identique d'une exécution à l'autre ;
- les budgets de Discord sont toujours respectés.

Diagnostic sur une vraie carte (`AZGAAR_MAP_FILE`, test `partition_report`, ignoré par défaut) :
il affiche par serveur les lieux, les morceaux et les routes coupées. Résultat attendu sur Fludar :

- aucun morceau évitable, et 5 serveurs ;
- au plus 11 routes coupées sans routes maritimes et au plus 50 avec, et si possible moins.

Diagnostic sur un dossier de cartes (`AZGAAR_MAP_DIR`, test `partition_survey`, ignoré par
défaut) : une ligne par carte et par mode, `!` quand un serveur a un morceau évitable, dépasse la
taille utile, ou quand il faut plus de serveurs que `⌈lieux / taille utile⌉`. Les cartes de test
se génèrent avec `web/azgaar/generate-maps.cjs`, sans créer d'univers.

## 7. Questions ouvertes

| # | Question | Proposition |
|---|---|---|
| Q1 | **Marge** : jusqu'à combien de lieux remplir un serveur ? | 90 % de la limite, soit 54 lieux. Il reste 6 lieux par serveur pour en ajouter plus tard. |
| Q2 | **Serveur en plus** : accepter un serveur de plus que le minimum s'il réduit beaucoup les coupures (par exemple un continent entier sur son propre serveur) ? | Non par défaut. L'aperçu propose alors cette option, avec le gain affiché. |
| Q3 | **Routes maritimes** : leur coupure coûte la moitié d'une route terrestre. | Oui. |
| Q4 | **Lieux isolés** : les rattacher au serveur le plus proche sur la carte, ou les regrouper sur un même serveur ? | Le serveur le plus proche, comme aujourd'hui. |
| Q5 | **Retouche à la main** : l'admin peut-il déplacer un lieu d'un serveur à l'autre dans l'aperçu, avant de valider ? | Oui, plus tard, dans une étape séparée. L'aperçu signale alors si le déplacement crée un morceau. |
| Q6 | **Univers déjà créés** : proposer de les réorganiser ? | Non. Déplacer un lieu de serveur oblige à recréer ses salons et efface leur historique. La nouvelle répartition s'applique aux prochains imports, et aux nouveaux lieux d'un ré-import. |

## 8. Découpage proposé

| # | Étape | Contenu |
|---|---|---|
| R1 | Algorithme | `partition.rs` : composantes, découpe à la place libre, raffinement qui garde chaque région d'un seul tenant, coût des coupures. Tests unitaires. |
| R2 | Mesure | Diagnostic sur Fludar avant et après. |
| R3 | Aperçu | Morceaux et routes coupées par serveur dans l'aperçu, avec l'avertissement. |
| R4 | Retouche à la main | Si Q5 est acceptée. |
