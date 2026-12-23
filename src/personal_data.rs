//! # Export des données personnelles d'un joueur (droit d'accès et portabilité)
//!
//! `/mes_données` (serveur ou message privé) et le bouton des paramètres de l'activité
//! (`POST /api/me/data`) envoient au joueur, en message privé, un fichier JSON
//! de tous les documents de la base qui le concernent, tous univers confondus : personnages et
//! leurs inventaires, voyages, routes connues, propriétés, échanges, vols, journal des
//! opérations, univers créés, etc. ([`sources`]).
//!
//! Ce qui révélerait un autre joueur caché par le jeu est retiré : l'auteur d'un vol qui le vise,
//! l'auteur d'une opération du journal dont il est la cible, le modérateur qui l'a banni
//! ([`Source::hide`]).
//!
//! Ce que le jeu lui cache est retiré aussi (C3) : les statistiques cachées de ses personnages
//! ([`strip_hidden_stats`]). Le journal ne le trahit pas non plus : une opération qui le vise ne
//! garde que des détails connus sans danger ([`shown_details`]), et celles qui portent sur une
//! statistique cachée sont retirées ([`tells_a_hidden_stat`]) (audit n°5, D1).
//!
//! Une collection qui range un joueur dans un nouveau champ doit être ajoutée à [`sources`]
//! (et à l'effacement : `characters::deletion`).

use futures::TryStreamExt;
use std::collections::{HashMap, HashSet};

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, Document};
use serde_json::{json, Map, Value};
use serenity::all::{CreateAttachment, CreateMessage, UserId};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{STATS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::discord::poise_structs::{Context, Error};
use crate::utility::reply::reply;

/// Taille au-delà de laquelle le fichier n'est pas envoyé par Discord (limite des pièces jointes).
const MAX_ATTACHMENT: usize = 8 * 1024 * 1024;

/// Une collection et la façon d'y trouver le joueur.
pub struct Source {
    pub collection: &'static str,
    /// Filtre, pour l'identifiant en texte.
    pub filter: fn(&str) -> Document,
    /// Champs retirés des documents trouvés.
    pub hide: &'static [&'static str],
}

/// Seuls champs montrés d'une fouille en cours : un champ ajouté plus tard ne dira pas ce qu'elle a
/// trouvé (audit n°7, J1).
const LOOT_SHOWN: &[&str] = &["_id", "universe_id", "user_id", "server_id", "start_timestamp", "end_timestamp", "is_finished"];

/// Toutes les sources (les personnages et leurs inventaires sont lus à part).
pub fn sources() -> Vec<Source> {
    let mut all = vec![];
    for collection in ["travel_attempts", "activity_visits", "known_roads", "item_cooldowns", "property_presence", "player_channels", "character_requests"] {
        all.push(Source { collection, filter: |u| doc! {"user_id": u}, hide: &[] });
    }
    all.extend([
        // Son bannissement, sans le modérateur qui l'a décidé (le journal le cache aussi).
        Source { collection: "bans", filter: |u| doc! {"user_id": u}, hide: &["by"] },
        Source { collection: "travels", filter: |u| doc! {"members": u}, hide: &[] },
        Source { collection: "universes", filter: |u| doc! {"creator_id": u}, hide: &[] },
        Source { collection: "properties", filter: |u| doc! {"$or": [{"owner_id": u}, {"authorized": u}, {"created_by": u}]}, hide: &[] },
        Source { collection: "property_intrusions", filter: |u| doc! {"intruder_id": u}, hide: &[] },
        Source { collection: "crafts", filter: |u| doc! {"user_id": u}, hide: &[] },
        // Le butin tiré n'est connu qu'à la fin de la fouille : voir [`LOOT_SHOWN`].
        Source { collection: "loots", filter: |u| doc! {"user_id": u}, hide: &[] },
        // Sans l'empreinte de son jeton.
        Source { collection: "activity_sessions", filter: |u| doc! {"user_id": u}, hide: &["_id"] },
        Source { collection: "shuttle_rides", filter: |u| doc! {"members": u}, hide: &[] },
        Source { collection: "shuttle_lines", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "music_tracks", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "admin_shops", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "map_sources.files", filter: |u| doc! {"metadata.saved_by": u}, hide: &[] },
        Source { collection: "trades", filter: |u| doc! {"participants": u}, hide: &[] },
        // Ses vols, puis ceux qui le visent, sans leur auteur.
        Source { collection: "thefts", filter: |u| doc! {"thief_id": u}, hide: &["ignored_by"] },
        Source { collection: "thefts", filter: |u| doc! {"target_key": format!("player:{u}"), "thief_id": {"$ne": u}}, hide: &["thief_id", "ignored_by"] },
        // Ses opérations, puis celles qui le visent, sans leur auteur.
        Source { collection: "audit_log", filter: |u| doc! {"actor": u}, hide: &[] },
        Source { collection: "audit_log", filter: |u| doc! {"target.id": u, "actor": {"$ne": u}}, hide: &["actor", "actor_name"] },
    ]);
    all
}

fn to_json(mut d: Document, hide: &[&str]) -> Value {
    for f in hide {
        d.remove(*f);
    }
    Bson::Document(d).into_relaxed_extjson()
}

/// Retire des fiches les statistiques cachées aux joueurs (`hidden` : leurs identifiants dans
/// l'univers, seule source qui compte, et leurs noms), et les formules des autres qui les citent
/// (audit n°8, F9).
pub fn strip_hidden_stats(character: &mut Document, hidden: &HashMap<ObjectId, Vec<String>>) {
    // Lettres et chiffres seulement : « Karma secret » s'écrit `karma_secret` dans une formule.
    let plain = |t: &str| t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    if let Ok(stats) = character.get_array_mut("stats") {
        stats.retain(|s| match s {
            Bson::Document(d) => !d.get_bool("hidden").unwrap_or(false) && !d.get_object_id("_id").is_ok_and(|id| hidden.contains_key(&id)),
            _ => true,
        });
        for s in stats.iter_mut().filter_map(|s| s.as_document_mut()) {
            let formula = s.get_str("formula").map(plain).unwrap_or_default();
            if hidden.values().flatten().any(|n| formula.contains(&plain(n))) {
                s.remove("formula");
            }
        }
    }
}

/// Détails montrés d'une opération qui vise le joueur, faite par un autre ou par le bot. Le reste est
/// tu : le journal est fait pour les admins (voleur, intrus, auteur).
fn shown_details(kind: &str) -> &'static [&'static str] {
    match kind {
        // Sans le nombre de statistiques : les anciennes entrées comptent aussi les cachées.
        "character.accept" => &["name"],
        "character.refuse" => &["name", "reason"],
        "character.ban" => &["until", "reason"],
        "settings.stat_value" => &["stat", "value"],
        k if k.starts_with("theft.") => &["theft_id"],
        _ => &[],
    }
}

/// L'opération donne le nom ou la valeur d'une statistique cachée (`hidden` : leurs noms dans
/// l'univers de l'opération). Une statistique inconnue (supprimée, renommée) est tenue pour cachée.
fn tells_a_hidden_stat(entry: &Document, known: &HashMap<ObjectId, Vec<(String, bool)>>) -> bool {
    let kind = entry.get_str("kind").unwrap_or_default();
    let named = match kind {
        "settings.stat_value" => entry.get_document("details").ok().and_then(|d| d.get_str("stat").ok()),
        k if k.starts_with("settings.stat_") => entry.get_document("target").ok().and_then(|t| t.get_str("name").ok()),
        _ => None,
    };
    let Some(name) = named else { return false };
    let stats = entry.get_object_id("universe_id").ok().and_then(|u| known.get(&u));
    let same = |n: &str| n.to_lowercase() == name.to_lowercase();
    let mut found = stats.into_iter().flatten().filter(|(n, _)| same(n)).peekable();
    found.peek().is_none() || found.any(|(_, hidden)| *hidden)
}

/// Entrée du journal telle que le joueur `u` peut la lire ; `None` : elle ne lui est pas montrée.
fn redact_entry(mut entry: Document, u: &str, known: &HashMap<ObjectId, Vec<(String, bool)>>) -> Option<Document> {
    // Le créateur d'une statistique cachée la connaît déjà, mais pas forcément encore.
    if tells_a_hidden_stat(&entry, known) {
        return None;
    }
    if entry.get_str("actor") != Ok(u) {
        let shown = shown_details(entry.get_str("kind").unwrap_or_default());
        if let Ok(details) = entry.get_document_mut("details") {
            *details = std::mem::take(details).into_iter().filter(|(k, _)| shown.contains(&k.as_str())).collect();
        }
    }
    // Un vol reste anonyme, même pour qui y a répondu : la victime qui « ferme les yeux » est
    // l'auteur de l'entrée, mais elle ne sait pas qui la vole (audit n°6, N1).
    if entry.get_str("kind").is_ok_and(|k| k.starts_with("theft.")) {
        if let Ok(details) = entry.get_document_mut("details") {
            details.remove("thief");
        }
    }
    Some(entry)
}

/// Statistiques (noms et clés, cachée ou non) de ces univers.
async fn stat_names(db: &mongodb::Database, universes: Vec<Bson>) -> mongodb::error::Result<HashMap<ObjectId, Vec<(String, bool)>>> {
    let mut out: HashMap<ObjectId, Vec<(String, bool)>> = HashMap::new();
    let stats: Vec<Document> = db.collection::<Document>(STATS_COLLECTION_NAME).find(doc! {"universe_id": {"$in": universes}}).await?.try_collect().await?;
    for s in stats {
        let Ok(universe) = s.get_object_id("universe_id") else { continue };
        let hidden = s.get_bool("hidden").unwrap_or(false);
        let names = out.entry(universe).or_default();
        for n in ["name", "key"].iter().filter_map(|k| s.get_str(*k).ok()) {
            names.push((n.to_string(), hidden));
        }
    }
    Ok(out)
}

/// Toutes les données du joueur, par collection.
pub async fn collect(user_id: u64, now: u64) -> mongodb::error::Result<Value> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let u = user_id.to_string();
    let mut out: Map<String, Value> = Map::new();
    let mut push = |name: &str, docs: Vec<Value>| {
        if !docs.is_empty() {
            let entry = out.entry(name.to_string()).or_insert_with(|| Value::Array(vec![]));
            if let Value::Array(a) = entry {
                a.extend(docs);
            }
        }
    };
    let mut characters: Vec<Document> = db.collection::<Document>("characters").find(doc! {"user_id": &u}).await?.try_collect().await?;
    let ids: Vec<Bson> = characters.iter().filter_map(|c| c.get("_id").cloned()).collect();
    let universes: Vec<Bson> = characters.iter().filter_map(|c| c.get("universe_id").cloned()).collect();
    let hidden: HashMap<ObjectId, Vec<String>> = db
        .collection::<Document>(STATS_COLLECTION_NAME)
        .find(doc! {"universe_id": {"$in": universes}, "hidden": true})
        .await?
        .try_collect::<Vec<Document>>()
        .await?
        .iter()
        .filter_map(|d| {
            let names = ["name", "key"].iter().filter_map(|k| d.get_str(*k).ok()).map(str::to_string).collect();
            Some((d.get_object_id("_id").ok()?, names))
        })
        .collect();
    characters.iter_mut().for_each(|c| strip_hidden_stats(c, &hidden));
    push("characters", characters.into_iter().map(|d| to_json(d, &[])).collect());
    if !ids.is_empty() {
        let inventory: Vec<Document> = db.collection::<Document>("inventory").find(doc! {"holder.holder_type": "Character", "holder.holder_id": {"$in": ids}}).await?.try_collect().await?;
        push("inventory", inventory.into_iter().map(|d| to_json(d, &[])).collect());
    }
    for s in sources().into_iter() {
        let mut docs: Vec<Document> = db.collection::<Document>(s.collection).find((s.filter)(&u)).await?.try_collect().await?;
        if s.collection == "loots" {
            docs.iter_mut().for_each(redact_loot);
        }
        if s.collection == "audit_log" {
            let universes: HashSet<ObjectId> = docs.iter().filter_map(|d| d.get_object_id("universe_id").ok()).collect();
            let known = stat_names(&db, universes.into_iter().map(Bson::ObjectId).collect()).await?;
            docs = docs.into_iter().filter_map(|d| redact_entry(d, &u, &known)).collect();
        }
        push(s.collection, docs.into_iter().map(|d| to_json(d, s.hide)).collect());
    }
    Ok(json!({
        "user_id": u,
        "generated_at": chrono::DateTime::from_timestamp(now as i64, 0).map(|t| t.to_rfc3339()),
        "note": "VerseEngine : toutes les données enregistrées à votre sujet, par collection. Les messages Discord ne sont pas conservés par le bot.",
        "collections": out,
    }))
}

#[poise::command(slash_command, rename = "my_data")]
pub async fn my_data(ctx: Context<'_>) -> Result<(), Error> {
    let Ok(_) = ctx.defer_ephemeral().await else { return Err("reply__reply_failed".into()) };
    let locale = crate::activity::http::normalize_locale(ctx.locale());
    let result = send(ctx.serenity_context().http.as_ref(), ctx.author().id.get(), locale).await;
    let Ok(_) = reply(ctx, result).await else { return Err("reply__reply_failed".into()) };
    Ok(())
}

fn redact_loot(loot: &mut Document) {
    *loot = std::mem::take(loot).into_iter().filter(|(k, _)| LOOT_SHOWN.contains(&k.as_str())).collect();
}

/// Rassemble les données du joueur et les lui envoie en message privé (commande et activité).
pub async fn send(http: &serenity::all::Http, user_id: u64, locale: &str) -> Result<&'static str, Error> {
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let data = collect(user_id, now).await?;
    let bytes = serde_json::to_vec_pretty(&data)?;
    if bytes.len() > MAX_ATTACHMENT {
        tracing::warn!(user = user_id, size = bytes.len(), "export des données : fichier trop gros pour Discord");
        return Err("my_data__too_big".into());
    }
    let msg = CreateMessage::new().content(crate::translation::get_by_locale(locale, "my_data__dm", None, None)).add_file(CreateAttachment::bytes(bytes, "verseengine-mes-donnees.json"));
    match UserId::new(user_id).direct_message(http, msg).await {
        Ok(_) => Ok("my_data__sent"),
        Err(e) => {
            tracing::warn!(user = user_id, error = %e, "export des données : message privé non envoyé");
            Err("my_data__dm_failed".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_fields_are_removed() {
        let v = to_json(doc! {"thief_id": "1", "place_id": "2"}, &["thief_id"]);
        assert_eq!(v, json!({"place_id": "2"}));
    }

    #[test]
    fn hidden_authors_are_excluded_from_their_own_rows() {
        let thefts: Vec<_> = sources().into_iter().filter(|s| s.collection == "thefts").collect();
        assert_eq!(thefts.len(), 2);
        assert_eq!((thefts[1].filter)("7"), doc! {"target_key": "player:7", "thief_id": {"$ne": "7"}});
    }

    #[test]
    fn hidden_stats_and_the_banning_moderator_are_removed() {
        let (secret, shown) = (ObjectId::new(), ObjectId::new());
        let mut c = doc! {"name": "Aldric", "stats": [{"_id": secret, "name": "Karma secret", "base_value": -42}, {"_id": shown, "name": "Force", "base_value": 3, "formula": "joueur.karma_secret * 2"}, {"_id": ObjectId::new(), "name": "Ruse", "formula": "joueur.force + 1"}]};
        strip_hidden_stats(&mut c, &HashMap::from([(secret, vec!["Karma secret".to_string()])]));
        let v = to_json(c, &[]).to_string();
        assert!(!v.to_lowercase().contains("karma") && v.contains("Force"), "{v}");
        assert!(v.contains("joueur.force + 1"), "{v}");
        let bans = sources().into_iter().find(|s| s.collection == "bans").unwrap();
        assert_eq!(bans.hide, &["by"]);
    }

    /// Audit n°5, D1 : le journal ne donne ni le voleur, ni une statistique cachée.
    #[test]
    fn the_log_does_not_tell_what_the_game_hides() {
        let universe = ObjectId::new();
        let known = HashMap::from([(universe, vec![("Force".to_string(), false), ("Corruption".to_string(), true)])]);
        let entry = |kind: &str, actor: Option<&str>, details: Document| {
            let mut d = doc! {"universe_id": universe, "kind": kind, "target": {"kind": "player", "id": "7", "name": "Ana"}, "details": details};
            if let Some(a) = actor {
                d.insert("actor", a);
            }
            redact_entry(d, "7", &known)
        };
        let theft = entry("theft.open", None, doc! {"thief": "8", "theft_id": "t", "reason": "no_delay"}).unwrap();
        assert_eq!(theft.get_document("details").unwrap(), &doc! {"theft_id": "t"});
        // Audit n°6, N1 : la victime qui « ferme les yeux » écrit elle-même l'entrée.
        let consent = entry("theft.consent", Some("7"), doc! {"thief": "8", "theft_id": "t"}).unwrap();
        assert_eq!(consent.get_document("details").unwrap(), &doc! {"theft_id": "t"});
        let intrusion = entry("property.intrude_stop", None, doc! {"intruder": "8"}).unwrap();
        assert!(intrusion.get_document("details").unwrap().is_empty());
        let value = |stat: &str| doc! {"stat": stat, "value": {"before": "0", "after": "-4242"}};
        assert!(entry("settings.stat_value", Some("9"), value("Corruption")).is_none());
        assert!(entry("settings.stat_value", Some("9"), value("Force")).unwrap().to_string().contains("4242"));
        assert_eq!(entry("theft.start", Some("7"), doc! {"delay_secs": 60}).unwrap().get_document("details").unwrap(), &doc! {"delay_secs": 60}, "his own rows are whole");
    }

    /// Audit n°7, J1 : rien de ce que la fouille a tiré, même dans un champ ajouté plus tard.
    #[test]
    fn a_search_in_progress_does_not_tell_what_it_found() {
        let mut loot = doc! {"user_id": "7", "end_timestamp": 5_i64, "items": [["Truffe", 1]], "item_ids": [["Truffe", ObjectId::new()]], "later": "Truffe"};
        redact_loot(&mut loot);
        assert_eq!(loot, doc! {"user_id": "7", "end_timestamp": 5_i64});
    }

    /// Audit n°5, D2 : une collection ajoutée doit être rangée ici ou dans [`sources`].
    #[test]
    fn every_collection_is_exported_or_known_to_hold_no_player() {
        const NOBODY: &[&str] = &[
            "servers", "places", "stats", "roads", "items", "placed_items", "loot_tables", "areas", "universe_maps", "provisioning_jobs", "recipes", "item_actions", "map_sources",
            "music_files", "map_backgrounds",
        ];
        fn names(dir: &std::path::Path, out: &mut HashSet<String>) {
            for e in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if e.is_dir() {
                    names(&e, out);
                } else if e.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&e).unwrap();
                    let is_name = |l: &&str| {
                        let l = l.trim_start_matches("pub ").trim_start_matches("static ").trim_start_matches("const ");
                        let id = l.split(':').next().unwrap_or_default();
                        l.contains(": &str = \"") && (id.ends_with("COLLECTION") || id.ends_with("COLLECTION_NAME") || ["BUCKET", "DRAFTS", "SOURCES", "INSTALLS", "HOLDS"].contains(&id))
                    };
                    out.extend(text.lines().filter(is_name).filter_map(|l| l.split('"').nth(1)).map(str::to_string));
                }
            }
        }
        let mut all = HashSet::new();
        names(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        assert!(all.len() > 30, "{}", all.len());
        let exported: HashSet<&str> = sources().iter().map(|s| s.collection).chain(["characters", "inventory"]).collect();
        let forgotten: Vec<&String> = all.iter().filter(|n| !exported.contains(n.as_str()) && !NOBODY.contains(&n.as_str())).collect();
        assert!(forgotten.is_empty(), "{forgotten:?}");
    }

    /// Le fichier contient ce qui le concerne et rien d'un autre joueur.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn the_export_holds_the_player_data_only() {
        crate::test_support::block_on(async {
            let u = mongodb::bson::oid::ObjectId::new();
            let (me, other) = (crate::test_support::random_id(), crate::test_support::random_id());
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let coll = |n: &str| db.collection::<Document>(n);
            let c = mongodb::bson::oid::ObjectId::new();
            let secret = ObjectId::new();
            coll(STATS_COLLECTION_NAME).insert_one(doc! {"_id": secret, "universe_id": u, "name": "Karma secret", "base_value": {"I64": 0}, "hidden": true, "modifiers": []}).await.unwrap();
            coll("characters").insert_one(doc! {"_id": c, "universe_id": u, "user_id": me.to_string(), "name": "Aldric", "stats": [{"_id": secret, "universe_id": u, "name": "Karma secret", "base_value": {"I64": -42}, "modifiers": []}]}).await.unwrap();
            coll("inventory").insert_one(doc! {"universe_id": u, "holder": {"holder_id": c, "holder_type": "Character"}, "amount": 3}).await.unwrap();
            coll("thefts").insert_one(doc! {"universe_id": u, "thief_id": other.to_string(), "target_key": format!("player:{me}"), "ignored_by": [other.to_string()]}).await.unwrap();
            coll("activity_visits").insert_one(doc! {"universe_id": u, "user_id": other.to_string()}).await.unwrap();
            let result = async {
                let v = collect(me, 0).await.unwrap();
                let cols = &v["collections"];
                assert_eq!(cols["characters"][0]["name"], "Aldric");
                assert_eq!(cols["inventory"][0]["amount"], 3);
                assert_eq!(cols["thefts"].as_array().unwrap().len(), 1);
                assert!(cols["thefts"][0].get("thief_id").is_none(), "the thief stays hidden");
                assert!(!v.to_string().contains(&other.to_string()), "nothing about the other player");
                assert!(!v.to_string().contains("Karma") && !v.to_string().contains("code"), "no hidden stat, no secret of a game");
            };
            let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
            crate::erasure::erase_universe(u).await.unwrap();
            outcome.unwrap();
        });
    }
}
