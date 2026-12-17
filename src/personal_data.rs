//! # Export des données personnelles d'un joueur (droit d'accès et portabilité)
//!
//! `/mes_données` (serveur ou message privé) et le bouton des paramètres de l'activité
//! (`POST /api/me/data`) envoient au joueur, en message privé, un fichier JSON
//! de tous les documents de la base qui le concernent, tous univers confondus : personnages et
//! leurs inventaires, voyages, routes connues, propriétés, échanges, vols, journal des
//! opérations, univers créés, etc. ([`sources`]).
//!
//! Ce qui révélerait un autre joueur caché par le jeu est retiré : l'auteur d'un vol qui le vise,
//! l'auteur d'une opération du journal dont il est la cible ([`Source::hide`]).
//!
//! Une collection qui range un joueur dans un nouveau champ doit être ajoutée à [`sources`]
//! (et à l'effacement : `characters::deletion`).

use futures::TryStreamExt;
use mongodb::bson::{doc, Bson, Document};
use serde_json::{json, Map, Value};
use serenity::all::{CreateAttachment, CreateMessage, UserId};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::VERSEENGINE_DB_NAME;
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

/// Toutes les sources (les personnages et leurs inventaires sont lus à part).
pub fn sources() -> Vec<Source> {
    let mut all = vec![];
    for collection in ["travel_attempts", "activity_visits", "known_roads", "item_cooldowns", "property_presence", "player_channels", "protected_items", "character_requests", "bans"] {
        all.push(Source { collection, filter: |u| doc! {"user_id": u}, hide: &[] });
    }
    all.extend([
        Source { collection: "travels", filter: |u| doc! {"members": u}, hide: &[] },
        Source { collection: "universes", filter: |u| doc! {"creator_id": u}, hide: &[] },
        Source { collection: "properties", filter: |u| doc! {"$or": [{"owner_id": u}, {"authorized": u}, {"created_by": u}]}, hide: &[] },
        Source { collection: "property_intrusions", filter: |u| doc! {"intruder_id": u}, hide: &[] },
        Source { collection: "shuttle_lines", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "music_tracks", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "admin_shops", filter: |u| doc! {"created_by": u}, hide: &[] },
        Source { collection: "map_sources.files", filter: |u| doc! {"metadata.saved_by": u}, hide: &[] },
        Source { collection: "trades", filter: |u| doc! {"participants": u}, hide: &[] },
        // Ses vols, puis ceux qui le visent, sans leur auteur.
        Source { collection: "thefts", filter: |u| doc! {"thief_id": u}, hide: &[] },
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
    let characters: Vec<Document> = db.collection::<Document>("characters").find(doc! {"user_id": &u}).await?.try_collect().await?;
    let ids: Vec<Bson> = characters.iter().filter_map(|c| c.get("_id").cloned()).collect();
    push("characters", characters.into_iter().map(|d| to_json(d, &[])).collect());
    if !ids.is_empty() {
        let inventory: Vec<Document> = db.collection::<Document>("inventory").find(doc! {"holder.holder_type": "Character", "holder.holder_id": {"$in": ids}}).await?.try_collect().await?;
        push("inventory", inventory.into_iter().map(|d| to_json(d, &[])).collect());
    }
    for s in sources().into_iter() {
        let docs: Vec<Document> = db.collection::<Document>(s.collection).find((s.filter)(&u)).await?.try_collect().await?;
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
            coll("characters").insert_one(doc! {"_id": c, "universe_id": u, "user_id": me.to_string(), "name": "Aldric"}).await.unwrap();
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
            };
            let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
            crate::erasure::erase_universe(u).await.unwrap();
            outcome.unwrap();
        });
    }
}
