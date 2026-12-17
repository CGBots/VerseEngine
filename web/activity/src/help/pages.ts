/**
 * Pages d'aide (« ? » à côté des champs à syntaxe) : explications mises en forme, avec des
 * exemples du plus simple au plus complet. Texte en français et en anglais, ici plutôt que dans
 * les fichiers Fluent (pages longues, mises en forme). Doit suivre le moteur :
 * `utility/effect_parser.rs`, `item/action.rs`, `utility/formula.rs`, `loot/`.
 */

export type HelpTopic = 'item_effects' | 'item_action' | 'loot' | 'road_crossing' | 'stat_names';
export type HelpLang = 'fr' | 'en';

/** Bloc d'une section : paragraphe, exemple (code + explication), tableau ou liste. */
export type HelpBlock =
  | { p: string }
  | { example: string; note?: string }
  | { table: [string, string][]; head?: [string, string] }
  | { list: string[] };

export interface HelpSection {
  title: string;
  blocks: HelpBlock[];
}

export interface HelpPage {
  title: string;
  intro: string;
  sections: HelpSection[];
}

const FR: Record<HelpTopic, HelpPage> = {
  item_effects: {
    title: 'Effets d’un objet',
    intro:
      'Les effets s’appliquent quand un joueur consomme l’objet (objet « consommable », bouton Utiliser de l’inventaire ou /consume). Une ligne par effet.',
    sections: [
      {
        title: 'Forme d’une ligne',
        blocks: [
          { example: 'Statistique: valeur [durée] [niveau]' },
          { p: 'Le nom de la statistique s’écrit comme dans l’éditeur de statistiques. Durée et niveau sont facultatifs, dans n’importe quel ordre.' },
        ],
      },
      {
        title: 'La valeur',
        blocks: [
          {
            head: ['Écriture', 'Effet'],
            table: [
              ['+5, 5 ou -3', 'nombre : ajouté à la valeur de base'],
              ['x1.5 (ou *1.5)', 'nombre : multiplie le total'],
              ['3 flat', 'nombre : ajouté après la multiplication'],
              ['=10', 'nombre : valeur imposée le temps de l’effet'],
              ['vrai, faux (ou true, false, oui, non)', 'booléen : valeur imposée'],
              ['=mage, ="grand mage"', 'texte : valeur imposée'],
            ],
          },
          { p: 'La syntaxe dépend du type de la statistique, indiqué dans la liste sous le champ : une statistique booléenne ou texte ne prend qu’une valeur imposée, pas d’ajout ni de multiplicateur.' },
          { p: 'Calcul d’un nombre : (base + ajouts) × multiplicateur + flat, puis la valeur est ramenée entre le minimum et le maximum de la statistique. Plusieurs multiplicateurs au même niveau s’additionnent (x1.2 et x1.3 donnent x2.5). Une valeur imposée remplace la valeur à son niveau ; s’il y en a plusieurs, celle du niveau le plus large (univers) l’emporte.' },
        ],
      },
      {
        title: 'La durée',
        blocks: [
          { table: [['30s', '30 secondes'], ['10m', '10 minutes'], ['2h', '2 heures'], ['1j ou 1d', '1 jour'], ['(rien)', 'permanent']] },
        ],
      },
      {
        title: 'Le niveau : qui est touché',
        blocks: [
          {
            table: [
              ['joueur (par défaut)', 'celui qui consomme'],
              ['lieu, local, salon', 'un lieu ou un salon : voir « Où » ci-dessous'],
              ['univers', 'pas encore appliqué à la consommation'],
            ],
          },
        ],
      },
      {
        title: 'Où : lieu, local et salon',
        blocks: [
          {
            head: ['Écrit', 'Touche'],
            table: [
              ['lieu', 'tout le lieu (la catégorie) où se trouve le joueur : tous ceux qui y sont'],
              ['local', 'le salon où se trouve le joueur : celui de la commande, sinon le dernier salon du lieu où il a écrit, sinon le salon d’arrivée'],
              ['salon', 'un salon du lieu, choisi par le joueur au moment d’utiliser l’objet'],
              ['salon "forge"', 'générique : le salon « forge » du lieu où se trouve le joueur, quel que soit ce lieu (rien s’il n’y en a pas)'],
              ['lieu "Carca"', 'précis : le lieu Carca, seulement si le joueur y est'],
              ['salon "Carca/forge"', 'précis : la forge de Carca, seulement si le joueur est à Carca'],
              ['… distance', 'après un lieu ou salon précis : agit d’où que soit le joueur (lieu "Carca" distance)'],
            ],
          },
          { p: 'En voyage, lieu, local et salon désignent la route. Un effet de salon ne compte que pour les joueurs qui s’y trouvent (leur salon local). Les noms de salons se comparent comme Discord les écrit : « La Forge » et « la-forge », c’est pareil.' },
        ],
      },
      {
        title: 'Exemples, du plus simple au plus complet',
        blocks: [
          { example: 'Force: +5', note: 'Force +5, pour toujours.' },
          { example: 'Force: +2 10m', note: 'Force +2 pendant 10 minutes.' },
          { example: 'speed: x1.5 1h', note: 'Vitesse de voyage multipliée par 1,5 pendant une heure.' },
          { example: 'Endurance: 3 flat 30m', note: '+3 ajouté après les multiplicateurs, pendant 30 minutes.' },
          { example: 'Franchissement: vrai 30s', note: 'Sceptre de déplacement subspatial : pendant 30 secondes, la statistique booléenne Franchissement est vraie (condition de passage d’une route : joueur.franchissement).' },
          { example: 'Classe: ="grand mage" 1j', note: 'Statistique texte imposée pendant un jour.' },
          { example: 'speed: x0.5 10m lieu', note: 'Fiole d’huile : tout le monde va deux fois moins vite dans le lieu pendant 10 minutes.' },
          { example: 'Force: +2 1h salon "forge"', note: 'Pierre à aiguiser : Force +2 dans la forge du lieu, pour ceux qui y sont.' },
          { example: 'Moral: -3 1j lieu "Carca" distance', note: 'Malédiction lancée de loin sur Carca.' },
          { example: 'Vie: +10\nForce: +1 1h\nspeed: x0.8 1h', note: 'Potion de géant : soigne, rend plus fort, mais ralentit.' },
        ],
      },
      {
        title: 'À savoir',
        blocks: [
          {
            list: [
              'Pour viser quelqu’un, avec dés, conditions (l’heure comprise : heure >= 20) ou chance de réussite : utilisez l’« Action sur une cible » (bouton ? à côté).',
              'Les effets sur une statistique cachée s’appliquent sans être montrés aux joueurs.',
            ],
          },
        ],
      },
    ],
  },
  item_action: {
    title: 'Action sur une cible',
    intro:
      'Ce que fait l’objet quand un joueur l’utilise sur quelqu’un, sur lui-même ou sur le lieu (/item appliquer, ou « Utiliser sur… » dans l’inventaire). Champ vide : l’objet ne s’utilise pas ainsi. Une ligne par réglage ou par effet ; une ligne qui commence par # est un commentaire.',
    sections: [
      {
        title: 'Le plus simple : un effet',
        blocks: [
          { example: 'cible vie: +5 immédiat', note: 'Soigne la personne visée de 5 points (ou soi-même sans cible). L’objet est consommé.' },
        ],
      },
      {
        title: 'Forme d’un effet',
        blocks: [
          { example: '[échec] sur statistique: valeur [durée] [immédiat | flat]' },
          {
            head: ['sur', 'Touche'],
            table: [
              ['cible', 'la personne visée (le lanceur s’il ne vise personne)'],
              ['lanceur (ou soi)', 'celui qui utilise l’objet'],
              ['lieu, local, salon', 'un lieu ou un salon, comme dans les effets d’un objet : voir « Où » ci-dessous'],
              ['univers', 'tout l’univers'],
            ],
          },
          {
            head: ['valeur', 'Effet'],
            table: [
              ['5 immédiat', 'change la valeur une fois pour toutes (points de vie, mana…) ; seulement sur cible ou lanceur, dans les bornes de la statistique'],
              ['+5 ou -5', 'bonus ou malus qui s’ajoute'],
              ['x1.5', 'multiplicateur'],
              ['3 flat', 'ajouté après la multiplication'],
              ['=10, vrai, faux, ="mage"', 'valeur imposée le temps de l’effet ; seule forme pour une statistique booléenne ou texte (=formule possible : =lanceur.classe)'],
              ['=10 immédiat, faux immédiat', 'valeur imposée une fois pour toutes sur la fiche (cible ou lanceur)'],
            ],
          },
          { p: 'Durée : 30s, 10m, 2h, 1j. Sans durée, un bonus est permanent. Un effet immédiat n’a pas de durée.' },
        ],
      },
      {
        title: 'Les réglages',
        blocks: [
          {
            head: ['Ligne', 'Rôle'],
            table: [
              ['consommé: oui / non', 'l’objet disparaît-il à l’usage ? (oui par défaut, même en cas d’échec)'],
              ['recharge: 30s', 'délai avant de pouvoir réutiliser l’objet (aucun par défaut)'],
              ['condition: formule', 'si elle est fausse, l’objet ne s’utilise pas et rien n’est dépensé'],
              ['réussite: formule', 'chance de réussite en % (entre 0 et 100) ; sans elle, toujours réussi'],
              ['échec …', 'devant un effet : appliqué seulement en cas d’échec'],
            ],
          },
        ],
      },
      {
        title: 'Les formules',
        blocks: [
          { p: 'Partout où une valeur ou une condition est attendue, on peut écrire une formule.' },
          {
            head: ['Élément', 'Exemple'],
            table: [
              ['nombres', '5, 2.5'],
              ['dés', '2d6, d20 (1 à 100 dés de 1 à 1000 faces)'],
              ['statistiques', 'lanceur.force, cible.agilité ; espaces remplacés par _ : cible.points_de_vie'],
              ['calcul', '+  -  *  /  %  et parenthèses'],
              ['comparaisons', '<  <=  >  >=  =  !='],
              ['logique', 'et, ou, non'],
              ['texte', 'lanceur.classe = "mage"'],
              ['fonctions', 'min(a, b), max(a, b), arrondi(x), plancher(x), plafond(x), abs(x), alea(1, 6)'],
              ['heure de l’univers', 'heure (0 à 23), minute (0 à 59), jour (numéro du jour depuis l’origine du temps)'],
              ['groupe et lieu', 'groupe (taille du groupe, lanceur compris), presents (personnages au même endroit, lanceur compris), lieu (nom du lieu, vide en voyage), en_route (vrai en voyage)'],
              ['inventaire', 'objet("Barque") : exemplaires de cet objet dans l’inventaire du lanceur (0 s’il n’en a pas)'],
            ],
          },
          { p: 'Les statistiques cachées s’utilisent comme les autres : ce sont les variables de vos personnages.' },
          { p: 'heure, minute et jour suivent l’horloge de l’univers (sa vitesse comprise), comme /universe_time. Temps à l’arrêt : une action qui les cite est refusée, sans rien dépenser.' },
          { p: 'Ces variables s’écrivent sans préfixe et parlent toujours du lanceur. objet() compte l’inventaire avant que l’objet utilisé ne soit dépensé ; le nom s’écrit entre guillemets, sans tenir compte des majuscules, et doit exister dans l’univers.' },
        ],
      },
      {
        title: 'Où : lieu, local et salon',
        blocks: [
          {
            head: ['Écrit', 'Touche'],
            table: [
              ['lieu', 'tout le lieu (la catégorie) où se trouve le joueur : tous ceux qui y sont'],
              ['local', 'le salon où se trouve le joueur : celui de la commande, sinon le dernier salon du lieu où il a écrit, sinon le salon d’arrivée'],
              ['salon', 'un salon du lieu, choisi par le joueur au moment d’utiliser l’objet'],
              ['salon "forge"', 'générique : le salon « forge » du lieu où se trouve le joueur, quel que soit ce lieu (rien s’il n’y en a pas)'],
              ['lieu "Carca"', 'précis : le lieu Carca, seulement si le joueur y est'],
              ['salon "Carca/forge"', 'précis : la forge de Carca, seulement si le joueur est à Carca'],
              ['… distance', 'après un lieu ou salon précis : agit d’où que soit le joueur (lieu "Carca" distance)'],
            ],
          },
          { p: 'En voyage, lieu, local et salon désignent la route. Un effet de salon ne compte que pour les joueurs qui s’y trouvent (leur salon local). Les noms de salons se comparent comme Discord les écrit : « La Forge » et « la-forge », c’est pareil.' },
        ],
      },
      {
        title: 'Exemples, du plus simple au plus complet',
        blocks: [
          { example: 'cible vie: +5 immédiat', note: 'Potion de soin, à boire ou à lancer.' },
          { example: 'cible force: +2 10m', note: 'Bénédiction : Force +2 pendant 10 minutes.' },
          { example: 'consommé: non\ncible vie: -(1d6 + lanceur.force) immédiat', note: 'Épée : on la garde, elle retire 1d6 + la Force du lanceur.' },
          { example: 'consommé: non\nrecharge: 1m\nréussite: 60 + lanceur.dextérité * 5 - cible.agilité\ncible vie: -(1d8 + lanceur.force) immédiat\néchec lanceur endurance: -1 immédiat', note: 'Attaque qui peut rater : la chance dépend des deux personnages ; un raté fatigue le lanceur.' },
          { example: 'lieu speed: x0.5 10m', note: 'Fiole d’huile renversée : on avance deux fois moins vite dans le lieu pendant 10 minutes.' },
          { example: 'consommé: non\nsalon "Carca/forge" distance force: +1 1j', note: 'Bénir la forge de Carca de loin.' },
          { example: 'consommé: non\nrecharge: 1h\ncondition: heure >= 20 ou heure < 6\nlanceur discrétion: +3 2h', note: 'Cape d’ombre : ne marche que la nuit.' },
          { example: 'cible vie: -(1d6 + 2 * (heure >= 20 ou heure < 6)) immédiat', note: 'Lame de lune : 2 dégâts de plus la nuit (une comparaison vraie vaut 1).' },
          { example: 'condition: presents >= 5 et lieu = "Temple"\nlieu foi: +2 1h', note: 'Prière collective : seulement au Temple, devant au moins cinq personnes.' },
          { example: 'cible vie: -(1d6 * groupe) immédiat', note: 'Cri de ralliement : plus le groupe est grand, plus il frappe fort.' },
          { example: 'condition: objet("Pierre à feu") >= 1 et non en_route\nlocal chaleur: +1 2h', note: 'Allumer un feu : il faut une pierre à feu, et pas en voyage.' },
          { example: 'condition: lanceur.clé_ancienne et lanceur.karma >= 3\nconsommé: non\nrecharge: 1j\nlanceur karma: -3 immédiat\nlocal vie: +2 1h\nunivers speed: x1.1 1h', note: 'Rituel réservé aux initiés (variables cachées) : coûte du karma, protège le salon et accélère tout l’univers.' },
        ],
      },
      {
        title: 'À savoir',
        blocks: [
          {
            list: [
              'La cible doit être au même endroit : même lieu, ou même groupe sur une route.',
              'Le résultat est annoncé dans le salon du lieu ; les effets sur des statistiques cachées n’y figurent pas.',
              'Une erreur dans le texte est signalée avec son numéro de ligne, et rien n’est enregistré.',
              'Renommer une statistique casse les formules qui la citent : l’objet est alors refusé à l’usage, sans rien dépenser.',
            ],
          },
        ],
      },
    ],
  },
  loot: {
    title: 'Tables de fouille',
    intro: 'Ce qu’un joueur peut trouver en fouillant un lieu. Chaque entrée est tirée indépendamment des autres : une fouille peut rapporter plusieurs objets, ou rien.',
    sections: [
      {
        title: 'Deux tables par lieu',
        blocks: [
          {
            table: [
              ['Catégorie du lieu', 'tirée à chaque fouille dans le lieu, quel que soit le salon'],
              ['Salon central', 'tirée en plus pour une fouille depuis le salon central (ou depuis l’activité)'],
            ],
          },
          { p: 'Une route n’a qu’une table : celle de son salon, tirée pour une fouille sur la route.' },
          { p: 'Recharge par joueur : délai avant qu’un joueur puisse refouiller. Délai de la fouille : durée de la fouille avant le résultat.' },
        ],
      },
      {
        title: 'Une entrée « objet »',
        blocks: [
          {
            table: [
              ['Probabilité %', 'chance d’obtenir l’objet à chaque fouille (100 : toujours)'],
              ['Min / Max', 'quantité obtenue, tirée entre les deux'],
              ['Stock', 'nombre de fois où l’entrée peut sortir avant d’être épuisée ; vide : illimité'],
              ['Secret', 'jamais montrée aux joueurs dans la fiche du lieu'],
            ],
          },
        ],
      },
      {
        title: 'Une entrée « ensemble »',
        blocks: [
          { p: 'Un ensemble regroupe plusieurs objets dont un seul sort à chaque tirage. Sa probabilité dit si l’ensemble est tiré ; « tirages min / max » combien de fois on pioche dedans ; le poids de chaque objet, ses chances relatives.' },
          { p: 'Exemple : poids 3 pour « Cuivre » et 1 pour « Or » : 3 chances sur 4 de cuivre, 1 sur 4 d’or. Un objet épuisé (stock à 0) ne compte plus.' },
        ],
      },
      {
        title: 'Exemples, du plus simple au plus complet',
        blocks: [
          { example: 'Objet « Pomme » · 100 % · 1 à 3', note: 'Toujours 1 à 3 pommes.' },
          { example: 'Objet « Champignon » · 40 % · 1 à 1', note: 'Un champignon quatre fois sur dix.' },
          { example: 'Objet « Épée légendaire » · 5 % · 1 à 1 · stock 1 · secret', note: 'Une seule existera, et les joueurs ne savent pas qu’on peut la trouver ici.' },
          { example: 'Ensemble « Minerai » · 60 % · tirages 1 à 2\n  Cuivre · poids 6 · 1 à 3\n  Fer · poids 3 · 1 à 2\n  Or · poids 1 · 1 à 1', note: 'Six fouilles sur dix : un ou deux minerais, surtout du cuivre, rarement de l’or.' },
        ],
      },
    ],
  },
  road_crossing: {
    title: 'Condition de passage d’une route',
    intro:
      'Facultative. Sur une route infranchissable (mer, gouffre…), une condition laisse tout de même passer à pied les joueurs qui la remplissent : sort, monture, don… Sans condition, seules les navettes empruntent la route. Rien n’est imposé : vous créez les statistiques et écrivez la condition.',
    sections: [
      {
        title: 'Forme',
        blocks: [
          { example: 'joueur.statistique [comparaison valeur]' },
          { p: 'Une formule sur les statistiques du joueur qui veut partir (joueur, soi ou lanceur : c’est pareil). Vraie : il passe. Le nom de la statistique s’écrit en minuscules, espaces remplacés par _ : « Flux énergie » devient joueur.flux_énergie (le nom à écrire est affiché dans l’éditeur de statistiques).' },
          { p: 'La valeur lue est la valeur finale : base du personnage, puis effets d’objets, du lieu de départ et de l’univers.' },
          { p: 'Sans aucune statistique, la condition peut aussi porter sur l’heure, le groupe, le lieu de départ ou l’inventaire (voir « Éléments disponibles »).' },
        ],
      },
      {
        title: 'Ce qui compte comme vrai',
        blocks: [
          {
            head: ['Écrit', 'Vrai quand'],
            table: [
              ['joueur.vol', 'booléen vrai, nombre différent de 0, texte non vide'],
              ['joueur.subspatial >= 1', 'la comparaison est vraie'],
              ['non joueur.maudit', 'la statistique est fausse (ou vaut 0)'],
            ],
          },
        ],
      },
      {
        title: 'Éléments disponibles',
        blocks: [
          {
            head: ['Élément', 'Exemple'],
            table: [
              ['comparaisons', '<  <=  >  >=  =  !='],
              ['logique', 'et, ou, non (ou &&, ||)'],
              ['calcul', '+  -  *  /  %  et parenthèses'],
              ['texte', 'joueur.classe = "mage"'],
              ['fonctions', 'min, max, arrondi, plancher, plafond, abs'],
              ['dés', '1d6 >= 4 : tiré à chaque tentative (un refus n’impose aucun délai : à éviter)'],
              ['heure de l’univers', 'heure (0 à 23), minute (0 à 59), jour (numéro du jour) : heure >= 20 ou heure < 6'],
              ['groupe et lieu', 'groupe (taille du groupe qui part), presents (personnages au lieu de départ, lui compris), lieu (lieu de départ)'],
              ['inventaire', 'objet("Barque") : exemplaires dans l’inventaire de chaque membre'],
            ],
          },
          { p: 'cible.… n’a pas de sens ici et est refusé, comme une statistique inconnue : l’erreur s’affiche à l’enregistrement.' },
        ],
      },
      {
        title: 'Exemples',
        blocks: [
          { example: 'joueur.franchissement', note: 'Statistique booléenne Franchissement (faux par défaut). Un sceptre consommable « Franchissement: vrai 30s » ouvre la route pendant 30 secondes.' },
          { example: 'joueur.flux_énergie >= 3', note: 'Mage qui suit les flux d’énergie : valeur réglée sur sa fiche (statistique cachée, par personnage).' },
          { example: 'joueur.classe = "mage" ou joueur.vol', note: 'Les mages, ou quiconque vole (effet de potion, monture…).' },
          { example: 'joueur.endurance > 5 et non joueur.blessé', note: 'Traverser le col à pied demande de l’endurance et de ne pas être blessé.' },
          { example: 'heure >= 6 et heure < 18', note: 'Pont-levis : ouvert de jour à tous, sans aucune statistique. Cochez « infranchissable » : la condition ouvre la route aux heures voulues.' },
          { example: 'heure < 4 et jour % 7 = 0', note: 'Marché noir : la passe n’ouvre que la nuit du septième jour.' },
          { example: '(heure >= 22 ou heure < 5) ou joueur.vision_nocturne', note: 'Sentier des contrebandiers : la nuit pour tous, à toute heure pour qui voit dans le noir.' },
          { example: 'objet("Barque") >= 1', note: 'Traversée du lac : chaque membre doit avoir une barque. Elle se donne, se vend, se vole : le droit de passer la suit.' },
          { example: 'groupe >= 3', note: 'Col en cordée : on ne le passe qu’à trois au moins.' },
        ],
      },
      {
        title: 'À savoir',
        blocks: [
          {
            list: [
              'Tout le groupe doit remplir la condition ; sinon le départ est refusé (« le groupe ne peut pas passer »).',
              'Une route qu’un joueur peut franchir apparaît dans ses destinations ; secrète, elle se découvre comme une autre.',
              'Une fois engagé, le groupe va au bout, même si l’effet expire ou si l’heure passe en chemin.',
              'Une condition sur l’heure, le groupe ou l’inventaire se vérifie au départ : la route paraît et disparaît des destinations au fil des heures, des arrivées et des objets.',
              'Renommer ou supprimer une statistique citée referme la route (la condition ne se calcule plus) : corrigez la condition.',
            ],
          },
        ],
      },
    ],
  },
  stat_names: {
    title: 'Écrire une statistique',
    intro: 'Comment citer une statistique dans les effets d’objets, les actions et les conditions de passage.',
    sections: [
      {
        title: 'Effets d’objets',
        blocks: [
          { p: 'Le nom tel qu’affiché, suivi de « : ». La valeur dépend du type : nombre (+5, x1.5, 3 flat, =10), booléen (vrai, faux), texte (=mage).' },
        ],
      },
      {
        title: 'Formules (actions, conditions)',
        blocks: [
          { p: 'En minuscules, espaces remplacés par _, précédé de joueur. (ou lanceur., cible. dans une action). Les accents sont gardés ; une apostrophe, un tiret ou un autre signe empêchent de citer la statistique dans une formule : préférez des noms simples.' },
          { table: [['Force', 'joueur.force'], ['Points de vie', 'cible.points_de_vie'], ['Flux énergie', 'joueur.flux_énergie']] },
        ],
      },
    ],
  },
};

const EN: Record<HelpTopic, HelpPage> = {
  item_effects: {
    title: 'Item effects',
    intro: 'Effects apply when a player consumes the item (a "consumable" item, Use button in the inventory or /consume). One line per effect.',
    sections: [
      { title: 'Line format', blocks: [{ example: 'Stat: value [duration] [level]' }, { p: 'Write the stat name as in the stats editor. Duration and level are optional, in any order.' }] },
      {
        title: 'The value',
        blocks: [
          { head: ['Written', 'Effect'], table: [['+5, 5 or -3', 'number: added to the base value'], ['x1.5 (or *1.5)', 'number: multiplies the total'], ['3 flat', 'number: added after multiplication'], ['=10', 'number: value imposed while the effect lasts'], ['true, false (or vrai, faux, yes, no)', 'boolean: imposed value'], ['=mage, ="great mage"', 'text: imposed value']] },
          { p: 'The syntax depends on the stat’s type, shown in the list under the field: a boolean or text stat only takes an imposed value, no addition or multiplier.' },
          { p: 'Number computation: (base + additions) × multiplier + flat, then the value is kept between the stat’s minimum and maximum. Several multipliers at the same level add up (x1.2 and x1.3 give x2.5). An imposed value replaces the value at its level; if there are several, the widest level (universe) wins.' },
        ],
      },
      { title: 'Duration', blocks: [{ table: [['30s', '30 seconds'], ['10m', '10 minutes'], ['2h', '2 hours'], ['1d or 1j', '1 day'], ['(nothing)', 'permanent']] }] },
      {
        title: 'Level: who is affected',
        blocks: [
          {
            table: [
              ['player (default)', 'whoever consumes it'],
              ['place, area, channel', 'a place or a channel: see “Where” below'],
              ['universe', 'not applied on consumption yet'],
            ],
          },
        ],
      },
      {
        title: 'Where: place, area and channel',
        blocks: [
          {
            head: ['Written', 'Affects'],
            table: [
              ['place (lieu)', 'the whole place (category) the player is in: everyone there'],
              ['area (local)', 'the channel the player is in: the command’s, else the last channel of the place they wrote in, else the arrival channel'],
              ['channel (salon)', 'a channel of the place, chosen by the player when using the item'],
              ['channel "forge"', 'generic: the “forge” channel of whatever place the player is in (nothing if there is none)'],
              ['place "Carca"', 'precise: the place Carca, only if the player is there'],
              ['channel "Carca/forge"', 'precise: Carca’s forge, only if the player is in Carca'],
              ['… remote (distance)', 'after a precise place or channel: works wherever the player is (place "Carca" remote)'],
            ],
          },
          { p: 'While travelling, place, area and channel mean the road. A channel effect only counts for players in that channel (their local channel). Channel names compare the way Discord writes them: “La Forge” and “la-forge” are the same.' },
        ],
      },
      {
        title: 'Examples, from simple to complete',
        blocks: [
          { example: 'Force: +5', note: 'Force +5, forever.' },
          { example: 'Force: +2 10m', note: 'Force +2 for 10 minutes.' },
          { example: 'speed: x1.5 1h', note: 'Travel speed × 1.5 for an hour.' },
          { example: 'Endurance: 3 flat 30m', note: '+3 after multipliers, for 30 minutes.' },
          { example: 'Crossing: true 30s', note: 'Subspace scepter: for 30 seconds, the boolean stat Crossing is true (road crossing condition: joueur.crossing).' },
          { example: 'Class: ="great mage" 1d', note: 'Text stat imposed for a day.' },
          { example: 'speed: x0.5 10m place', note: 'Oil flask: everyone there goes half as fast for 10 minutes.' },
          { example: 'Life: +10\nForce: +1 1h\nspeed: x0.8 1h', note: 'Giant’s potion: heals, strengthens, but slows down.' },
        ],
      },
      { title: 'Good to know', blocks: [{ list: ['To target someone, with dice, conditions (time of day included: hour >= 20) or a success chance: use the "Action on a target" (? button next to it).', 'Effects on a hidden stat apply without being shown to players.'] }] },
    ],
  },
  item_action: {
    title: 'Action on a target',
    intro: 'What the item does when a player uses it on someone, on themselves or on the place (/item apply, or "Use on…" in the inventory). Empty: the item cannot be used that way. One line per setting or effect; a line starting with # is a comment.',
    sections: [
      { title: 'Simplest: one effect', blocks: [{ example: 'target life: +5 instant', note: 'Heals the target by 5 (or yourself without a target). The item is consumed.' }] },
      {
        title: 'Effect format',
        blocks: [
          { example: '[fail] on stat: value [duration] [instant | flat]' },
          { head: ['on', 'Affects'], table: [['target', 'the person targeted (the caster if nobody)'], ['caster (or self)', 'whoever uses the item'], ['place, area, channel', 'a place or a channel, as in item effects: see “Where” below'], ['universe', 'the whole universe']] },
          { head: ['value', 'Effect'], table: [['5 instant', 'changes the value once and for all (life, mana…); only on target or caster, within the stat’s bounds'], ['+5 or -5', 'bonus or malus added'], ['x1.5', 'multiplier'], ['3 flat', 'added after multiplication'], ['=10, true, false, ="mage"', 'value imposed while the effect lasts; the only form for a boolean or text stat (=formula works: =caster.class)'], ['=10 instant, false instant', 'value imposed once and for all on the sheet (target or caster)']] },
          { p: 'Duration: 30s, 10m, 2h, 1d. Without a duration, a bonus is permanent. An instant effect has no duration.' },
        ],
      },
      {
        title: 'Settings',
        blocks: [
          {
            head: ['Line', 'Role'],
            table: [
              ['consumed: yes / no', 'does the item disappear on use? (yes by default, even on failure)'],
              ['cooldown: 30s', 'delay before the item can be used again (none by default)'],
              ['condition: formula', 'when false, the item is not used and nothing is spent'],
              ['success: formula', 'success chance in % (0 to 100); without it, always succeeds'],
              ['fail …', 'before an effect: applied only on failure'],
            ],
          },
        ],
      },
      {
        title: 'Formulas',
        blocks: [
          { p: 'Wherever a value or a condition is expected, you can write a formula.' },
          {
            head: ['Element', 'Example'],
            table: [
              ['numbers', '5, 2.5'],
              ['dice', '2d6, d20 (1 to 100 dice of 1 to 1000 sides)'],
              ['stats', 'caster.force, target.agility; spaces become _: target.hit_points'],
              ['arithmetic', '+  -  *  /  %  and parentheses'],
              ['comparisons', '<  <=  >  >=  =  !='],
              ['logic', 'and, or, not'],
              ['text', 'caster.class = "mage"'],
              ['functions', 'min(a, b), max(a, b), round(x), floor(x), ceil(x), abs(x), rand(1, 6)'],
              ['universe time', 'hour (0 to 23), minute (0 to 59), day (day number since the time origin)'],
              ['group and place', 'group (group size, caster included), present (characters at the same spot, caster included), place (place name, empty while travelling), on_road (true while travelling)'],
              ['inventory', 'item("Boat"): copies of this item in the caster’s inventory (0 if none)'],
            ],
          },
          { p: 'Hidden stats work like the others: they are your characters’ variables.' },
          { p: 'hour, minute and day follow the universe clock (its speed included), like /universe_time. Time stopped: an action citing them is refused, nothing spent.' },
          { p: 'These variables have no prefix and always describe the caster. item() counts the inventory before the used item is spent; the name goes in quotes, case does not matter, and it must exist in the universe.' },
        ],
      },
      {
        title: 'Where: place, area and channel',
        blocks: [
          {
            head: ['Written', 'Affects'],
            table: [
              ['place (lieu)', 'the whole place (category) the player is in: everyone there'],
              ['area (local)', 'the channel the player is in: the command’s, else the last channel of the place they wrote in, else the arrival channel'],
              ['channel (salon)', 'a channel of the place, chosen by the player when using the item'],
              ['channel "forge"', 'generic: the “forge” channel of whatever place the player is in (nothing if there is none)'],
              ['place "Carca"', 'precise: the place Carca, only if the player is there'],
              ['channel "Carca/forge"', 'precise: Carca’s forge, only if the player is in Carca'],
              ['… remote (distance)', 'after a precise place or channel: works wherever the player is (place "Carca" remote)'],
            ],
          },
          { p: 'While travelling, place, area and channel mean the road. A channel effect only counts for players in that channel (their local channel). Channel names compare the way Discord writes them: “La Forge” and “la-forge” are the same.' },
        ],
      },
      {
        title: 'Examples, from simple to complete',
        blocks: [
          { example: 'target life: +5 instant', note: 'Healing potion, drunk or thrown.' },
          { example: 'target force: +2 10m', note: 'Blessing: Force +2 for 10 minutes.' },
          { example: 'consumed: no\ntarget life: -(1d6 + caster.force) instant', note: 'Sword: kept; removes 1d6 + the caster’s Force.' },
          { example: 'consumed: no\ncooldown: 1m\nsuccess: 60 + caster.dexterity * 5 - target.agility\ntarget life: -(1d8 + caster.force) instant\nfail caster endurance: -1 instant', note: 'An attack that can miss: the chance depends on both characters; a miss tires the caster.' },
          { example: 'place speed: x0.5 10m', note: 'Spilled oil flask: half speed here for 10 minutes.' },
          { example: 'condition: caster.ancient_key and caster.karma >= 3\nconsumed: no\ncooldown: 1d\ncaster karma: -3 instant\narea life: +2 1h\nuniverse speed: x1.1 1h', note: 'Ritual for initiates (hidden variables): costs karma, protects the channel and speeds up the whole universe.' },
        ],
      },
      {
        title: 'Good to know',
        blocks: [
          {
            list: [
              'The target must be in the same spot: same place, or same group on a road.',
              'The result is announced in the place’s channel; effects on hidden stats are left out.',
              'A mistake in the text is reported with its line number, and nothing is saved.',
              'Renaming a stat breaks the formulas that use it: the item is then refused on use, nothing spent.',
            ],
          },
        ],
      },
    ],
  },
  loot: {
    title: 'Search tables',
    intro: 'What a player can find when searching a place. Each entry is drawn independently: a search can bring several items, or nothing.',
    sections: [
      {
        title: 'Two tables per place',
        blocks: [
          { table: [['Place category', 'drawn on every search in the place, whatever the channel'], ['Central channel', 'drawn in addition for a search from the central channel (or from the activity)']] },
          { p: 'A road has a single table: its channel’s, drawn when searching on the road.' },
          { p: 'Per-player cooldown: delay before a player can search again. Search delay: how long the search takes before the result.' },
        ],
      },
      {
        title: 'An "item" entry',
        blocks: [
          { table: [['Probability %', 'chance to get the item on each search (100: always)'], ['Min / Max', 'quantity obtained, drawn between the two'], ['Stock', 'how many times the entry can come out before running out; empty: unlimited'], ['Secret', 'never shown to players in the place sheet']] },
        ],
      },
      {
        title: 'A "set" entry',
        blocks: [
          { p: 'A set groups several items, one of which comes out per draw. Its probability says whether the set is drawn; "draws min / max" how many times we pick from it; each item’s weight, its relative chances.' },
          { p: 'Example: weight 3 for "Copper" and 1 for "Gold": 3 chances in 4 of copper, 1 in 4 of gold. An item out of stock no longer counts.' },
        ],
      },
      {
        title: 'Examples, from simple to complete',
        blocks: [
          { example: 'Item "Apple" · 100% · 1 to 3', note: 'Always 1 to 3 apples.' },
          { example: 'Item "Mushroom" · 40% · 1 to 1', note: 'A mushroom four times out of ten.' },
          { example: 'Item "Legendary sword" · 5% · 1 to 1 · stock 1 · secret', note: 'Only one will ever exist, and players don’t know it can be found here.' },
          { example: 'Set "Ore" · 60% · draws 1 to 2\n  Copper · weight 6 · 1 to 3\n  Iron · weight 3 · 1 to 2\n  Gold · weight 1 · 1 to 1', note: 'Six searches in ten: one or two ores, mostly copper, rarely gold.' },
        ],
      },
    ],
  },
  road_crossing: {
    title: 'Road crossing condition',
    intro:
      'Optional. On an impassable road (sea, chasm…), a condition still lets players who meet it go on foot: a spell, a mount, a gift… Without one, only shuttles take the road. Nothing is imposed: you create the statistics and write the condition.',
    sections: [
      {
        title: 'Form',
        blocks: [
          { example: 'joueur.statistic [comparison value]' },
          { p: 'A formula on the statistics of the player who wants to leave (joueur, player, self or caster: the same). True: they pass. Write the statistic in lower case, spaces replaced by _: "Energy flow" becomes joueur.energy_flow (the name to write is shown in the statistics editor).' },
          { p: 'The value read is the final one: character base, then item effects, the departure place and the universe.' },
          { p: 'Without any statistic, the condition can also use the time, the group, the departure place or the inventory (see "Available elements").' },
        ],
      },
      {
        title: 'What counts as true',
        blocks: [
          { head: ['Written', 'True when'], table: [['joueur.flight', 'boolean true, number other than 0, non-empty text'], ['joueur.subspace >= 1', 'the comparison is true'], ['not joueur.cursed', 'the statistic is false (or 0)']] },
        ],
      },
      {
        title: 'Available elements',
        blocks: [
          { head: ['Element', 'Example'], table: [['comparisons', '<  <=  >  >=  =  !='], ['logic', 'and, or, not (or &&, ||)'], ['arithmetic', '+  -  *  /  %  and parentheses'], ['text', 'joueur.class = "mage"'], ['functions', 'min, max, round, floor, ceil, abs'], ['dice', '1d6 >= 4: rolled on every try (a refusal sets no delay: avoid)'], ['universe time', 'hour (0 to 23), minute (0 to 59), day (day number): hour >= 20 or hour < 6'], ['group and place', 'group (size of the leaving group), present (characters at the departure place, them included), place (departure place)'], ['inventory', 'item("Boat"): copies in each member’s inventory']] },
          { p: 'target.… makes no sense here and is refused, like an unknown statistic: the error shows when saving.' },
        ],
      },
      {
        title: 'Examples',
        blocks: [
          { example: 'joueur.crossing', note: 'Boolean statistic Crossing (false by default). A consumable scepter "Crossing: true 30s" opens the road for 30 seconds.' },
          { example: 'joueur.energy_flow >= 3', note: 'A mage following energy flows: value set on their sheet (hidden statistic, per character).' },
          { example: 'joueur.class = "mage" or joueur.flight', note: 'Mages, or anyone flying (potion effect, mount…).' },
          { example: 'joueur.stamina > 5 and not joueur.wounded', note: 'Crossing the pass on foot takes stamina and not being wounded.' },
          { example: 'hour >= 6 and hour < 18', note: 'Drawbridge: open to all by day, no statistic needed. Tick "impassable": the condition opens the road at the chosen hours.' },
          { example: 'hour < 4 and day % 7 = 0', note: 'Black market: the pass only opens on the night of the seventh day.' },
          { example: '(hour >= 22 or hour < 5) or joueur.night_vision', note: 'Smugglers’ path: at night for all, at any hour for those who see in the dark.' },
          { example: 'item("Boat") >= 1', note: 'Crossing the lake: every member needs a boat. It can be given, sold or stolen: the right to cross follows it.' },
          { example: 'group >= 3', note: 'Roped pass: crossed by three people at least.' },
        ],
      },
      {
        title: 'Good to know',
        blocks: [
          {
            list: [
              'The whole group must meet the condition; otherwise the departure is refused ("the group cannot cross").',
              'A road a player can cross shows in their destinations; if secret, it is found like any other.',
              'Once on the way, the group goes to the end, even if the effect expires or the hour passes on the road.',
              'A condition on time, group or inventory is checked on departure: the road appears and disappears from destinations as hours, arrivals and items change.',
              'Renaming or deleting a cited statistic closes the road again (the condition no longer computes): fix the condition.',
            ],
          },
        ],
      },
    ],
  },
  stat_names: {
    title: 'Writing a statistic',
    intro: 'How to cite a statistic in item effects, actions and crossing conditions.',
    sections: [
      { title: 'Item effects', blocks: [{ p: 'The name as shown, followed by ":". The value depends on the type: number (+5, x1.5, 3 flat, =10), boolean (true, false), text (=mage).' }] },
      {
        title: 'Formulas (actions, conditions)',
        blocks: [
          { p: 'Lower case, spaces replaced by _, after joueur. (or caster., target. in an action). Accents are kept; an apostrophe, a hyphen or another sign prevents citing the statistic in a formula: prefer simple names.' },
          { table: [['Strength', 'joueur.strength'], ['Hit points', 'target.hit_points'], ['Energy flow', 'joueur.energy_flow']] },
        ],
      },
    ],
  },
};

export function helpPage(topic: HelpTopic, lang: HelpLang): HelpPage {
  return (lang === 'fr' ? FR : EN)[topic];
}
