# Surveiller VerseEngine

## Comment ça marche

Prometheus vient **lire** une page de texte à intervalle régulier (30 s par exemple), en garde l'historique, et Grafana le dessine. Une « sonde » est donc un petit serveur qui répond à `GET /metrics`. Trois sondes suffisent :

| Sonde | Port | Ce qu'elle voit | Code |
|---|---|---|---|
| Le bot | 9464 | Joueurs, opérations, univers, serveurs, activité, commandes, charge | `src/metrics/` |
| `node_exporter` | 9100 | Machine en détail : disques, réseau, processeur | Programme existant |
| `mongodb_exporter` | 9216 | MongoDB en détail : latences, cache, réplication | Programme existant |

La sonde du bot est **dans** le bot : un programme à part ne lirait que la base, et ne verrait ni les joueurs dans l'activité, ni la connexion à Discord, ni les files bloquées. Elle est éteinte par défaut. Presque tout est lu en mémoire au moment de la demande ; la base est comptée une fois toutes les 30 secondes au plus.

Aucun nom ni identifiant de joueur, de serveur ou d'univers ne sort de `/metrics`.

## Mise en place

1. Choisissez l'adresse **privée** par laquelle Prometheus joindra cette machine (VPN ou réseau local). Jamais une adresse publique : les deux exporters n'ont pas de mot de passe, le jeton du bot circule en HTTP, et les ports publiés par Docker passent outre les règles d'`ufw`.
2. Créez le compte MongoDB des sondes. Il voit l'état du serveur, pas les données des joueurs :

   ```bash
   docker compose exec mongo mongosh -u VOTRE_COMPTE_ROOT --authenticationDatabase admin
   ```

   ```js
   db.getSiblingDB("admin").createUser({ user: "monitoring", pwd: passwordPrompt(), roles: [
     { role: "clusterMonitor", db: "admin" }, { role: "read", db: "local" } ] })
   ```

3. Ajoutez à `.env` :

   ```bash
   MONITORING_BIND=10.0.0.2          # l'adresse privée
   METRICS_TOKEN=                    # openssl rand -hex 32
   MONITORING_MONGODB_PASSWORD=      # le mot de passe de l'étape 2
   ```

4. Démarrez :

   ```bash
   docker compose -f docker-compose.yml -f docker-compose.monitoring.yml up -d --build
   ```

5. Sur le serveur Prometheus, reprenez `monitoring/prometheus.example.yml` et `monitoring/verseengine.rules.yml` (alertes de départ).

Sans Docker : `METRICS_BIND=127.0.0.1:9464` suffit pour lire la page en local (`curl http://127.0.0.1:9464/metrics`). Sur toute autre adresse, `METRICS_TOKEN` est obligatoire (24 caractères au moins), sinon la sonde ne démarre pas et le journal le dit.

6. Dans Grafana : *Dashboards → New → Import*, puis `monitoring/grafana-dashboard.json`. Il réunit tout sur une page.

## Ce que donne le bot

| Mesure | Sens |
|---|---|
| `ve_active_players{window}` | Joueurs qui ont agi (commande, bouton, activité) depuis `5m`, `1h`, `24h` |
| `ve_activity_players`, `ve_activity_universes`, `ve_activity_connections` | Joueurs qui ont l'activité ouverte, univers concernés, connexions |
| `ve_operations{kind}` | Opérations en cours : `travel` (par groupe), `craft`, `search`, `trade`, `theft`, `intrusion`, `shuttle`, `provisioning` |
| `ve_actions_total{kind}` | Actions jouées, comptées à leur écriture au journal : `farm.done` (fouille), `craft.done`, `travel.start`, `trade.done`, `theft.done`… |
| `ve_operations_overdue{kind}`, `ve_queue_blocked{kind}` | Opérations échues non terminées, file bloquée |
| `ve_universes`, `ve_active_universes{window}`, `ve_characters` | Univers créés, univers où l'on joue, personnages |
| `ve_servers{state}`, `ve_active_servers{window}` | Serveurs Discord : `installed` (le bot y est), `linked` (reliés à un univers), actifs |
| `ve_discord_connected`, `ve_discord_latency_seconds` | Connexion à Discord |
| `ve_commands_total{command,result}`, `ve_components_total` | Commandes : `ok`, `refused` (règle du jeu, droits), `error` (panne) ; boutons et menus |
| `ve_http_requests_total{status}`, `ve_http_request_duration_seconds` | Requêtes de l'activité et leur durée |
| `ve_activity_sessions`, `ve_ratelimit_refused_total{limiter}` | Sessions valides, refus des limites de débit |
| `ve_heavy_running`, `ve_heavy_slots`, `ve_heavy_failed_total{reason}` | Calculs d'import |
| `ve_database_up`, `ve_database_ping_seconds`, `ve_database_connections_in_use`, `ve_database_connections_max`, `ve_database_connection_wait_seconds`, `ve_database_connection_failures_total` | MongoDB vu du bot |
| `ve_backup_enabled`, `ve_backup_last_success_timestamp_seconds{kind}`, `ve_backup_disk_free_bytes` | Sauvegardes |
| `ve_host_load1`, `5`, `15`, `ve_host_cpu_seconds_total{mode}`, `ve_host_memory_*` | Charge de la machine |
| `ve_container_memory_*`, `process_*`, `ve_tasks`, `ve_tasks_waiting` | Ressources du bot |
| `ve_build_info{version,edition}` | Version en service |

`ve_operations` ne montre que ce qui est en cours au moment de la lecture : une fouille immédiate ou une fabrication de quelques secondes n'y paraît pas, `ve_actions_total` la compte.

Les fenêtres d'activité et les totaux repartent de zéro au redémarrage du bot : `24h` n'est complet qu'après 24 heures. Prometheus gère seul la remise à zéro des totaux (`rate`, `increase`). Si la base ne répond pas, les mesures qui en viennent sont absentes et `ve_database_up` vaut 0.

## Requêtes utiles dans Grafana

```promql
ve_active_players{window="5m"}                                            # joueurs actifs
sum by (kind) (increase(ve_actions_total{kind=~"farm.done|craft.done|travel.start"}[1h]))   # actions par heure
sum(ve_operations)                                                        # opérations en cours
100 * (1 - avg(rate(ve_host_cpu_seconds_total{mode="idle"}[5m])) / avg(ve_host_cpus))   # processeur, en %
topk(10, sum by (command) (increase(ve_commands_total[24h])))             # commandes les plus utilisées
histogram_quantile(0.95, sum by (le) (rate(ve_http_request_duration_seconds_bucket[5m])))
```

`ve_host_cpus` compte les cœurs utilisables par le bot : s'il est limité à certains cœurs, préférez `node_exporter` pour le pourcentage.

## Ajouter une mesure

Une valeur à lire : une ligne `p.gauge(…)` dans `src/metrics/collect.rs`. Un évènement à compter : un compteur dans `src/metrics/counters.rs`. Ce qui n'existe que dans une édition du moteur va dans `src/metrics/edition.rs`. Ne mettez jamais un identifiant ou un nom dans une étiquette : c'est une donnée personnelle, et chaque valeur différente crée une série de plus dans Prometheus.
