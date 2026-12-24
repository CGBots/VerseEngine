# Déployer l'activité Discord VerseEngine

L'activité est servie par le binaire du bot (même conteneur, D1) sur le port 8787. Discord la charge dans une iframe via son proxy (`https://<client_id>.discordsays.com`). Le proxy envoie toutes les requêtes vers votre sous-domaine, où un reverse proxy TLS (ici Caddy) les transmet au bot.

```
Client Discord ──► <client_id>.discordsays.com (proxy Discord)
                       │  URL mapping « / » → activity.example.com
                       ▼
               Caddy (HTTPS, WebSocket) sur activity.example.com:443
                       │  http://127.0.0.1:8787
                       ▼
               Conteneur VerseEngine (bot + API + front)
```

Remplacez `activity.example.com` par votre sous-domaine dans toute la suite.

Vérifié le 18/11/2026 sur la documentation officielle (sources en fin de document).

## 1. Prérequis

- Un sous-domaine dont l'enregistrement DNS A/AAAA pointe vers la machine du bot, **avant** de lancer Caddy, pour qu'il puisse obtenir le certificat.
- Les ports 80 et 443 de cette machine joignables depuis Internet. Let's Encrypt valide le certificat par le port 80 ou 443.
- Docker et docker compose. Le compose fourni lance le bot et MongoDB en replica set.

## 2. Portail développeur Discord

Utilisez l'application **du bot** (D2) : https://discord.com/developers/applications.

| Page du portail | Réglage | Pourquoi |
|---|---|---|
| **OAuth2** → *Client information* | Copier le **Client ID** dans `DISCORD_CLIENT_ID` et le **Client Secret** dans `DISCORD_CLIENT_SECRET`. | Le serveur échange le code OAuth2 contre un jeton avec ce secret. Le secret ne doit jamais être versionné ni envoyé au navigateur. |
| **OAuth2** → *Redirects* | Ajouter `https://127.0.0.1`, puis enregistrer. | La doc l'exige, mais l'Embedded App SDK gère la redirection lui-même : cette valeur n'est jamais utilisée. |
| **Installation** → *Installation Contexts* | Garder **Guild Install** coché. | L'activité ne fonctionne que dans un serveur relié à un univers. Le serveur refuse les autres emplacements (`activity__guild_only`). |
| **Activities** → *Settings* | Cocher **Enable Activities**. | Discord crée alors la commande Entry Point « Launch ». Le bot la conserve quand il réenregistre ses commandes (`src/discord/commands_registration.rs`). |
| **Activities** → *URL Mappings* | **PREFIX** `/`, **TARGET** `activity.example.com` . | Voir ci-dessous. |

Règles de l'URL mapping (documentation Discord) :
- La cible s'écrit **sans protocole** : `activity.example.com`, pas `https://activity.example.com`. Le mapping sert à tous les protocoles, `https` comme `wss`.
- La cible doit désigner un répertoire, jamais un fichier comme `…/index.html`.
- Le mapping `/` sert le front, l'API `/api/*` et la WebSocket `/api/ws`.
- L'ancien mapping `/youtube` n'est plus utilisé (YouTube retiré de la musique, `MUSIC_SPEC.md` § 11) : il peut être supprimé du portail.
- Aucun mapping n'est nécessaire pour les images. `https://cdn.discordapp.com/attachments/`, `/avatars/` et `/icons/` sont des exceptions documentées de la CSP des activités. L'API ne renvoie que des URL de pièces jointes de ce CDN (`src/activity/images.rs`).

Le scope OAuth2 demandé par le front est `identify` uniquement. La guilde et les droits sont vérifiés par le bot (§ 6 d'`ARCHITECTURE.md`).

## 3. Configuration du conteneur

Dans le fichier `.env`, à côté de `docker-compose.yml` (jamais versionné) :

```dotenv
DISCORD_TOKEN=...                 # jeton du bot
MONGODB_USER=admin
MONGODB_PASSWORD=...
ACTIVITY_ENABLED=true
DISCORD_CLIENT_ID=123456789012345678
DISCORD_CLIENT_SECRET=...         # portail → OAuth2 → Client Secret
# ACTIVITY_SESSION_TTL_SECS=3600  # durée d'une session (60 à 86400 s)
```

- `DISCORD_CLIENT_ID` sert aussi d'argument de build (`VITE_DISCORD_CLIENT_ID`) : le front l'intègre à son JavaScript. Ce n'est pas un secret. Reconstruisez l'image si vous le changez.
- Dans le conteneur, l'API écoute sur `0.0.0.0:8787`. Le compose ne publie ce port que sur `127.0.0.1:8787` : seul un reverse proxy installé sur la machine hôte peut l'atteindre.

```bash
docker compose up -d --build
```

### Compte MongoDB du bot

Sans autre réglage, le bot se connecte avec le compte root de MongoDB. Pour lui donner un compte limité à sa base :

1. Base neuve : renseignez `MONGO_ROOT_USER` et `MONGO_ROOT_PASSWORD` dans `.env` avant le premier démarrage. Base existante : son compte root ne change pas, mettez dans `MONGO_ROOT_*` les valeurs actuelles de `MONGODB_*`.
2. Démarrez MongoDB seul : `docker compose up -d --wait mongo`.
3. Créez le compte. `mongosh` demande les deux mots de passe, rien ne reste dans l'historique :

   ```bash
   docker compose exec mongo mongosh -u VOTRE_COMPTE_ROOT --authenticationDatabase admin
   ```

   ```js
   db.getSiblingDB("admin").createUser({ user: "verseengine", pwd: passwordPrompt(), roles: [
     { role: "readWrite", db: "VerseEngine" }, { role: "dbAdmin", db: "VerseEngine" }, { role: "backup", db: "admin" } ] })
   ```

4. Mettez ce compte dans `MONGODB_USER` et `MONGODB_PASSWORD`, puis `docker compose up -d`.

Le rôle `backup` sert aux sauvegardes à chaud (§ 8). Une restauration se fait avec le compte root.

## 4. Reverse proxy Caddy

Caddy obtient et renouvelle seul le certificat HTTPS, et redirige HTTP vers HTTPS. Il relaie les WebSockets sans configuration particulière : `reverse_proxy` gère la mise à niveau HTTP et le tunnel bidirectionnel.

`/etc/caddy/Caddyfile`, Caddy installé sur la machine hôte :

```caddyfile
activity.example.com {
	encode zstd gzip

	# API, WebSocket /api/ws et front statique : tout est servi par le bot.
	reverse_proxy 127.0.0.1:8787 {
		# Un rechargement de la configuration de Caddy ne coupe pas immédiatement les
		# WebSockets ouvertes (évite que tous les clients se reconnectent en même temps).
		stream_close_delay 5m
	}

	# Pas de version de serveur dans les réponses.
	header -Server

	# Journal des accès (facultatif) : fichiers gardés 30 jours au plus.
	log {
		output file /var/log/caddy/activity.log {
			roll_keep_for 720h
		}
	}
}
```

```bash
sudo systemctl reload caddy
```

Remarques :
- Si Caddy tourne lui-même dans Docker, mettez-le sur le même réseau que le service `bot` et visez `bot:8787` au lieu de `127.0.0.1:8787`. Retirez alors la publication du port 8787 du compose.
- Avec un autre reverse proxy déjà en place (nginx, Traefik…), il doit : terminer le TLS, transmettre la mise à niveau WebSocket sur `/api/ws`, et garder une connexion inactive ouverte plus de 25 s (intervalle du battement de cœur du serveur).
- Les en-têtes de sécurité (`Content-Security-Policy` du front, `X-Content-Type-Options`, `Referrer-Policy`, `Cache-Control: no-store` sur l'API) sont posés par le bot : inutile de les dupliquer.
- Les fichiers JS et CSS du front ont des noms hachés à chaque build. Discord recommande ce cache-busting, car son proxy retire les en-têtes de cache des seules réponses `text/html`.

### Journaux : 30 jours au plus

La politique de confidentialité annonce 30 jours pour les journaux techniques. Trois sources :

- **Conteneurs** (bot, MongoDB ; site, Umami) : le compose les envoie à **journald** de l'hôte
  (`logging: driver: journald`).
- **Caddy de l'hôte** : son journal de fonctionnement va aussi dans journald (service systemd) ;
  son journal des accès, s'il est activé, est un fichier roulé par Caddy (`roll_keep_for 720h`
  ci-dessus).
- **journald** garde 30 jours : à régler une fois sur l'hôte.

```bash
sudo mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nMaxRetentionSec=30day\nMaxFileSec=1day\n' | sudo tee /etc/systemd/journald.conf.d/30-jours.conf
sudo systemctl restart systemd-journald
journalctl --disk-usage
```

`MaxFileSec=1day` fait tourner le fichier chaque jour : sans lui, un fichier encore actif pourrait
garder des lignes plus vieilles que 30 jours. Les journaux déjà écrits par l'ancien pilote
`json-file` restent dans `/var/lib/docker/containers/` jusqu'à la recréation des conteneurs
(`docker compose up -d --force-recreate`).

## 5. Vérifications

Depuis n'importe quel poste :

```bash
curl -sS -o /dev/null -w '%{http_code}\n' https://activity.example.com/api/i18n/fr
```

Résultat attendu : `200`.

```bash
curl -sS https://activity.example.com/api/me
```

Résultat attendu : `{"error":"activity__unauthorized"}` (HTTP 401).

Ensuite, dans Discord : rejoignez un salon vocal d'un serveur relié à un univers, ouvrez le lanceur d'applications et lancez l'activité. Logs du bot à surveiller :

- `activity: API démarrée` au démarrage ;
- `activity: change stream ouvert` pour chaque collection suivie ;
- `activity: session ouverte` à chaque connexion d'un joueur.

Pour suivre le service dans la durée (Prometheus, Grafana) : `docs/MONITORING.md`.

## 6. Limites connues

- Les sessions sont en mémoire et en base (`activity_sessions`, empreinte du jeton seulement, effacées à expiration) : un redémarrage du bot ne déconnecte pas les joueurs. Une seule instance du bot doit tourner, car les files de voyage, craft et loot sont aussi en mémoire.
- Le proxy Discord masque l'adresse IP des joueurs : la limitation de débit se fait par instance d'activité et par joueur, pas par IP.
- Discord conseille une IP de sortie fixe pour le serveur. Une IP dynamique peut avoir été bannie par Cloudflare à cause d'un précédent utilisateur, ce qui bloque les appels à l'API Discord pendant une heure.

## 7. Développement local

```bash
cloudflared tunnel --url http://localhost:5173
```

Pendant le développement, mettez temporairement l'URL du tunnel comme cible du mapping `/`. Lancez `npm run dev` dans `web/activity` : Vite proxifie `/api` vers `127.0.0.1:8787`. Discord rappelle qu'un domaine de tunnel qui ne vous appartient pas peut être réattribué : remettez le mapping de production ensuite.

## 8. Sauvegardes de la base

Le bot sauvegarde lui-même la base du jeu (`VerseEngine`), à chaud, dans le volume `backups` (`BACKUP_DIR=/backups`) :

- **régulières**, tout **sauf les fichiers audio des musiques** : une par heure, gardées 24 h ; une par jour, gardée 15 jours ; une par mois, gardée 1 an ; plus une juste avant et une juste après chaque import de carte, gardées au moins 30 jours ;
- **musiques** (fichiers audio seuls, `…-music.archive.gz`) : une par semaine, les 2 dernières gardées. Leur perte est acceptée : un morceau envoyé depuis la dernière sauvegarde des musiques serait à renvoyer.
 Règles, format des fichiers et sécurité : [`BACKUP_SPEC.md`](BACKUP_SPEC.md).

- L'image contient `mongodump` / `mongorestore` (MongoDB Database Tools, version figée dans le `Dockerfile`).
- Logs à surveiller : `backup: sauvegardes automatiques activées` au démarrage (2 minutes après), puis `backup: sauvegarde terminée` (taille, durée) chaque heure. `backup: sauvegarde échouée` ou `… désactivées` demandent une action.
- Prévoir l'espace disque : jusqu'à ~75 archives régulières, plus 2 par import, plus 2 (et une 3e pendant la copie) archives des musiques. Une archive des musiques pèse à peu près autant que tous les fichiers audio (déjà compressés) ; une archive régulière est petite (~1,4 Mo sur la base de test). Vérifier avec `docker compose run --rm --no-deps --entrypoint ls bot -lh /backups`.
- **Copier les archives hors de la machine** (le volume est sur le même disque que la base) :

```bash
# Nom réel du volume : `docker volume ls | grep backups` (préfixé par le nom du projet compose).
docker run --rm -v verseengine_backups:/backups:ro -v /chemin/de/copie:/out alpine \
  sh -c 'cp -n /backups/*.archive.gz /backups/*.json /out/'
```

Chaque archive `verseengine-<date UTC>-<raison>.archive.gz` est accompagnée de son `.json` (raison, univers, utilisateur, taille, durée).

### Restaurer

Les commandes passent par le conteneur du bot (`docker compose run`), qui a les outils, le volume et les variables `MONGODB_*`. Le mot de passe est écrit dans un fichier temporaire `0600` du tmpfs `/tmp` et passé par `--config`, jamais en argument (visible dans `ps`). Si le mot de passe contient `"` ou `\`, échappez-les dans ce fichier (`\"`, `\\`).

Définir d'abord l'archive à restaurer (liste : commande `ls` ci-dessus) :

```bash
ARCHIVE=verseengine-20261201T140000Z-scheduled.archive.gz
```

**1. Inspecter dans une base séparée** (le bot peut continuer à tourner ; rien n'est écrasé) :

```bash
docker compose run --rm --no-deps -e ARCHIVE="$ARCHIVE" --entrypoint sh bot -c '
  umask 077 && printf "password: \"%s\"\n" "$MONGODB_PASSWORD" > /tmp/restore.yaml
  mongorestore --host "$MONGODB_HOST" --port "$MONGODB_PORT" --username "$MONGODB_USER" \
    --authenticationDatabase "$MONGODB_AUTH_SOURCE" --config /tmp/restore.yaml \
    --archive="/backups/$ARCHIVE" --gzip \
    --nsInclude "VerseEngine.*" --nsFrom "VerseEngine.*" --nsTo "VerseEngine_restore.*"
  rm -f /tmp/restore.yaml'
```

La base `VerseEngine_restore` contient alors la copie. Après inspection, la supprimer : `db.getSiblingDB("VerseEngine_restore").dropDatabase()` dans `mongosh`.

Pour vérifier seulement qu'une archive est lisible, remplacer les trois options `--ns…` par `--dryRun`.

**2. Restauration complète** (remplace les données du jeu par l'état de la sauvegarde ; les fichiers audio en place sont gardés) :

```bash
docker compose stop bot
docker compose run --rm --no-deps -e ARCHIVE="$ARCHIVE" --entrypoint sh bot -c '
  umask 077 && printf "password: \"%s\"\n" "$MONGODB_PASSWORD" > /tmp/restore.yaml
  mongorestore --host "$MONGODB_HOST" --port "$MONGODB_PORT" --username "$MONGODB_USER" \
    --authenticationDatabase "$MONGODB_AUTH_SOURCE" --config /tmp/restore.yaml \
    --archive="/backups/$ARCHIVE" --gzip --nsInclude "VerseEngine.*" --drop
  rm -f /tmp/restore.yaml'
# Obligatoire : efface de nouveau ce qui avait été supprimé depuis cette sauvegarde
# (personnages, univers ; journal /backups/erasures.jsonl, BACKUP_SPEC.md).
docker compose run --rm --no-deps bot reapply-erasures "$ARCHIVE"
docker compose start bot
```

- `reapply-erasures` affiche le nombre de personnages et d'univers effacés de nouveau. Ne pas le sauter : la politique de confidentialité s'y engage.
- `--drop` vide chaque collection présente dans l'archive avant de la recharger. Les fichiers audio ne sont pas dans l'archive : ils ne sont pas touchés. Les utilisateurs MongoDB (`admin`) non plus.
- Les collections sont copiées l'une après l'autre (pas d'`--oplog`, voir `BACKUP_SPEC.md`, « Cohérence ») : une écriture faite pendant la copie (qui dure quelques secondes) peut manquer dans une collection.

**3. Musiques** (facultatif : seulement si les fichiers audio sont perdus ou abîmés). Prendre l'archive `…-music.archive.gz` la plus récente, puis, bot arrêté comme au point 2 :

```bash
MUSIC=verseengine-20261129T030000Z-music.archive.gz
docker compose run --rm --no-deps -e ARCHIVE="$MUSIC" --entrypoint sh bot -c '
  umask 077 && printf "password: \"%s\"\n" "$MONGODB_PASSWORD" > /tmp/restore.yaml
  mongorestore --host "$MONGODB_HOST" --port "$MONGODB_PORT" --username "$MONGODB_USER" \
    --authenticationDatabase "$MONGODB_AUTH_SOURCE" --config /tmp/restore.yaml \
    --archive="/backups/$ARCHIVE" --gzip --nsInclude "VerseEngine.music_files.*" --drop
  rm -f /tmp/restore.yaml'
```

Les morceaux envoyés après cette sauvegarde n'ont plus de fichier : ils sont illisibles et à renvoyer depuis l'activité.
- Les objets Discord (salons, rôles) ne sont pas dans la base : après la restauration d'une sauvegarde `before_import`, les salons créés par l'import restent sur Discord et sont à supprimer à la main.

Procédure testée le 01/12/2026 (mongodump/mongorestore 100.16.0, MongoDB 8) sur la base de test : archives régulière (1,4 Mo) et des musiques (353 Mo) relues par `--dryRun` et restaurées dans des bases séparées (bonnes collections) ; puis, dans un MongoDB jetable, restauration complète (données existantes écrasées, fichiers audio en place gardés, autres bases intactes) suivie de celle des musiques : mêmes collections et même nombre de documents que la base d'origine.

## Sources

- Discord, [Building an Activity](https://docs.discord.com/developers/activities/building-an-activity) : redirect `https://127.0.0.1`, Client Secret, Enable Activities, mapping `/`.
- Discord, [Local Development › URL Mapping](https://docs.discord.com/developers/activities/development-guides/local-development#url-mapping) : format préfixe/cible, exceptions de la CSP (`cdn.discordapp.com/attachments/`…).
- Discord, [Networking](https://docs.discord.com/developers/activities/development-guides/networking) : proxy, URL `<client_id>.discordsays.com`, WebSocket seul transport temps réel pris en charge, ne pas faire confiance aux données du client.
- Discord, [Production Readiness](https://docs.discord.com/developers/activities/development-guides/production-readiness) : cache-busting, IP de sortie fixe.
- Discord, [Application Commands › Entry Point Commands](https://docs.discord.com/developers/interactions/application-commands#entry-point-commands) et [Bulk Overwrite Global Application Commands](https://docs.discord.com/developers/interactions/application-commands#bulk-overwrite-global-application-commands).
- Discord, [Get Application Activity Instance](https://docs.discord.com/developers/resources/application#get-application-activity-instance) ; [OAuth2](https://docs.discord.com/developers/topics/oauth2) (jeton : `application/x-www-form-urlencoded` uniquement).
- Caddy, [reverse_proxy](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy) (WebSocket, `stream_close_delay`) et [Automatic HTTPS](https://caddyserver.com/docs/automatic-https) (DNS avant le démarrage, ports 80/443).
