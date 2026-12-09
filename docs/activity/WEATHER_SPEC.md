# Météo

Météo simple de l'univers : un temps par jour de l'univers, le même partout. Code :
`src/weather/mod.rs`.

## Réglage

- Mode admin → Réglages de l'univers → **Météo** : choix du climat, ou « Aucune météo »
  (par défaut, y compris pour les univers existants).
- Climats : `tempere`, `aride` (désert, pluie rare mais possible), `tropical`, `froid` (jamais de
  canicule).
- API : `POST /api/admin/universe/settings` accepte `weather_climate` (`""` retire la météo ;
  absent : inchangé). Changement journalisé (`settings.universe`).
- Fichier d'univers : `settings.weather_climate` (facultatif ; un climat inconnu est refusé).

## Calcul

- Cinq temps : canicule, beau, nuageux, pluie, tempête.
- Année de 364 jours par défaut, réglable par univers (de 4 à 10 000 jours, « Jours par
  année » dans les réglages, repris par les fichiers d'univers) ; quatre saisons de même
  longueur ; le jour 0 (point zéro du temps) ouvre le printemps.
- Chaque jour, le temps de la veille se maintient avec une probabilité propre (canicule 60 %,
  beau 65 %, nuageux 50 %, pluie 40 %, tempête 0 %) ; sinon un temps est tiré selon les
  proportions du climat pour la saison. Une tempête ne dure jamais plus d'un jour.
- Déterministe (univers, climat, jour) : rien n'est enregistré, le temps se recalcule à tout
  moment. La chaîne repart d'un tirage neuf tous les 64 jours (calcul borné).
- Le temps change à minuit (heure de l'univers). Temps de l'univers à l'arrêt : pas de météo.

## Affichage et usage

- Activité : icône à côté de l'horloge ; l'infobulle donne la saison, le temps du jour et celui
  du lendemain. La session (`/api/me/session`) envoie `weather` : aujourd'hui et les deux jours
  suivants ; l'activité relit la session quand le jour n'y est plus.
- Discord : une ligne « Saison · Météo : … » sous le message jour/nuit du salon « Temps universel »
  (message modifié sur place, sans notification), et `/météo` (réponse visible du seul joueur).
  Aucun nouveau message n'est posté.
- Formules : variable `meteo` (alias `météo`, `weather`), texte `canicule`, `beau`, `nuageux`,
  `pluie` ou `tempete` ; vide sans météo. Exemple : `meteo = "pluie"`.
