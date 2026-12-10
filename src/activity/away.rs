//! « Pendant votre absence » : présence dans l'activité, résumé depuis la dernière visite.
//! Voir `docs/activity/AWAY_SPEC.md` ; la logique pure est dans `away_logic`.
//!
//! - `GET /api/me/away` → [`AwayDto`] (résumé vide en vue admin/spectateur ou sans personnage)
//! - `POST /api/me/away/seen` `{ until }` → ferme le résumé montré (limiteur d'écriture)
//!
//! Collection `activity_visits` : un document par (univers, joueur), créé par la première
//! lecture du résumé ; la socket ([`Presence`]) ne fait que le mettre à jour.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, DateTime, Document};
use mongodb::options::IndexOptions;
use mongodb::{Collection, IndexModel};
use serde::{Deserialize, Serialize};

use crate::activity::away_logic::{self, AwayGroup, Visit, Window};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, now_secs, AppState, Authed};
use crate::activity::session::Session;
use crate::database::audit_log::{secs_to_datetime, AuditEntry};
use crate::database::characters::get_character_by_user_id;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{AUDIT_LOG_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Nom de la collection des visites (gardé ici : un seul module s'en sert).
pub const VISITS_COLLECTION_NAME: &str = "activity_visits";

pub fn routes() -> Router<AppState> {
    Router::new().route("/me/away", get(get_away)).route("/me/away/seen", post(seen))
}

// ---------------------------------------------------------------------------
// Stockage
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
struct ShownDoc {
    since: DateTime,
    until: DateTime,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct VisitDoc {
    universe_id: ObjectId,
    user_id: String,
    last_seen_at: DateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<ShownDoc>,
}

fn secs(d: DateTime) -> u64 {
    (d.timestamp_millis() / 1000).max(0) as u64
}

impl VisitDoc {
    fn visit(&self) -> Visit {
        Visit { last_seen_at: secs(self.last_seen_at), shown: self.shown.map(|s| Window { since: secs(s.since), until: secs(s.until) }) }
    }
}

async fn collection() -> Collection<VisitDoc> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<VisitDoc>(VISITS_COLLECTION_NAME);
    // Index unique créé une fois par processus, au premier usage (pas d'appel dans `main`).
    static INDEXED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    INDEXED
        .get_or_init(|| async {
            let model = IndexModel::builder().keys(doc! {"universe_id": 1, "user_id": 1}).options(IndexOptions::builder().unique(true).build()).build();
            if let Err(e) = coll.create_index(model).await {
                tracing::warn!(error = %e, "away : index unique non créé");
            }
        })
        .await;
    coll
}

fn key(universe_id: ObjectId, user_id: u64) -> Document {
    doc! {"universe_id": universe_id, "user_id": user_id.to_string()}
}

async fn load(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<VisitDoc>> {
    collection().await.find_one(key(universe_id, user_id)).await
}

/// Première visite : document créé (sans résumé). Sans effet s'il existe déjà.
async fn create_first(universe_id: ObjectId, user_id: u64, now: u64) -> mongodb::error::Result<()> {
    collection().await.update_one(key(universe_id, user_id), doc! {"$setOnInsert": {"last_seen_at": secs_to_datetime(now)}}).upsert(true).await.map(|_| ())
}

/// Le joueur est présent : `last_seen_at = now`. Jamais de création (seule la lecture du résumé
/// crée le document, et seulement pour un joueur avec personnage).
pub async fn touch(universe_id: ObjectId, user_id: u64, now: u64) -> mongodb::error::Result<()> {
    collection().await.update_one(key(universe_id, user_id), doc! {"$set": {"last_seen_at": secs_to_datetime(now)}}).await.map(|_| ())
}

/// Résumé montré (ou `None` : plus rien à montrer), et présence notée.
async fn set_shown(universe_id: ObjectId, user_id: u64, shown: Option<Window>, now: u64) -> mongodb::error::Result<()> {
    let update = match shown {
        Some(w) => doc! {"$set": {"last_seen_at": secs_to_datetime(now), "shown": {"since": secs_to_datetime(w.since), "until": secs_to_datetime(w.until)}}},
        None => doc! {"$set": {"last_seen_at": secs_to_datetime(now)}, "$unset": {"shown": ""}},
    };
    collection().await.update_one(key(universe_id, user_id), update).await.map(|_| ())
}

/// Ferme le résumé montré s'il ne va pas au-delà de `until` (`away_logic::can_dismiss`, repris
/// dans le filtre pour rester atomique face à une lecture concurrente qui l'élargit). Renvoie
/// `true` si un résumé a été fermé.
async fn dismiss(universe_id: ObjectId, user_id: u64, until: u64, now: u64) -> mongodb::error::Result<bool> {
    let coll = collection().await;
    let shown = coll.find_one(key(universe_id, user_id)).await?.and_then(|d| d.visit().shown);
    if !away_logic::can_dismiss(shown, until) {
        touch(universe_id, user_id, now).await?;
        return Ok(false);
    }
    let mut filter = key(universe_id, user_id);
    filter.insert("shown.until", doc! {"$lte": secs_to_datetime(until)});
    let closed = coll.update_one(filter, doc! {"$unset": {"shown": ""}}).await?.modified_count > 0;
    touch(universe_id, user_id, now).await?;
    Ok(closed)
}

/// Filtre du journal : entrées de l'univers dans la fenêtre où le joueur a un rôle (acteur,
/// cible, membre du groupe, voleur). Le tri par rôle exact est fait par `away_logic::summarize`.
pub fn audit_filter(universe_id: ObjectId, user_id: u64, w: Window) -> Document {
    let me = user_id.to_string();
    doc! {
        "universe_id": universe_id,
        "at": {"$gte": secs_to_datetime(w.since), "$lte": secs_to_datetime(w.until)},
        "$or": [
            {"actor": &me},
            {"target.kind": "player", "target.id": &me},
            {"details.members": &me},
            {"details.thief": &me},
        ],
    }
}

/// Entrées de la fenêtre, dans l'ordre chronologique ; `true` si tronqué (les plus récentes
/// sont gardées).
async fn entries(universe_id: ObjectId, user_id: u64, w: Window) -> mongodb::error::Result<(Vec<AuditEntry>, bool)> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<AuditEntry>(AUDIT_LOG_COLLECTION_NAME);
    let mut list: Vec<AuditEntry> = coll.find(audit_filter(universe_id, user_id, w)).sort(doc! {"at": -1, "_id": -1}).limit(away_logic::MAX_ENTRIES).await?.try_collect().await?;
    let truncated = list.len() as i64 >= away_logic::MAX_ENTRIES;
    list.reverse();
    Ok((list, truncated))
}

async fn character_names(universe_id: ObjectId, ids: impl IntoIterator<Item = u64>) -> mongodb::error::Result<HashMap<u64, String>> {
    let mut names = HashMap::new();
    for id in ids {
        if let Some(c) = get_character_by_user_id(universe_id, id).await? {
            names.insert(id, c.name);
        }
    }
    Ok(names)
}

// ---------------------------------------------------------------------------
// Présence (socket de l'activité)
// ---------------------------------------------------------------------------

/// Présence d'une socket authentifiée : note `last_seen_at` tous les `PRESENCE_BEAT_SECS` (via
/// [`Presence::beat`], appelé au rythme des battements de la socket) et à la fermeture (`drop`).
/// Jamais à l'ouverture : le résumé de l'absence est calculé d'abord.
pub struct Presence {
    target: Option<(ObjectId, u64)>,
    last_write: std::time::Instant,
}

impl Presence {
    pub fn new(session: &Session) -> Self {
        Self { target: session.universe_id.map(|u| (u, session.user_id)), last_write: std::time::Instant::now() }
    }

    fn write(&self) {
        if let Some((u, user)) = self.target {
            tokio::spawn(async move {
                if let Err(e) = touch(u, user, now_secs()).await {
                    tracing::warn!(error = %e, "away : présence non notée");
                }
            });
        }
    }

    pub fn beat(&mut self) {
        if self.last_write.elapsed() >= Duration::from_secs(away_logic::PRESENCE_BEAT_SECS) {
            self.last_write = std::time::Instant::now();
            self.write();
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.write();
    }
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, PartialEq)]
pub struct AwayDto {
    /// Vrai si un résumé est à montrer.
    pub away: bool,
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub truncated: bool,
    pub groups: Vec<AwayGroup>,
    pub server_time: u64,
}

impl AwayDto {
    fn empty(now: u64) -> Self {
        Self { away: false, since: None, until: None, truncated: false, groups: vec![], server_time: now }
    }
}

#[derive(Deserialize)]
struct AwayQuery {
    /// Toute vue autre que la vue joueur (`admin`, `spectator`) : résumé vide.
    view: Option<String>,
}

async fn get_away(Authed(s): Authed, Query(q): Query<AwayQuery>) -> ApiResult<Json<AwayDto>> {
    let now = now_secs();
    if q.view.is_some() {
        return Ok(Json(AwayDto::empty(now)));
    }
    let Some(universe_id) = s.universe_id else { return Ok(Json(AwayDto::empty(now))) };
    if get_character_by_user_id(universe_id, s.user_id).await?.is_none() {
        return Ok(Json(AwayDto::empty(now)));
    }
    let Some(visit) = load(universe_id, s.user_id).await? else {
        create_first(universe_id, s.user_id, now).await?;
        return Ok(Json(AwayDto::empty(now)));
    };
    let Some(window) = away_logic::decide_window(Some(&visit.visit()), now) else {
        touch(universe_id, s.user_id, now).await?;
        return Ok(Json(AwayDto::empty(now)));
    };

    let (list, truncated) = entries(universe_id, s.user_id, window).await?;
    let names = character_names(universe_id, away_logic::names_needed(&list, s.user_id)).await?;
    let pending: Vec<u64> = crate::activity::group_invites::pending(universe_id, s.user_id, now)
        .into_iter()
        .filter(|i| (window.since..=window.until).contains(&i.at))
        .map(|i| i.from)
        .collect();
    let inviters = character_names(universe_id, pending.iter().copied()).await?;
    let invites: Vec<String> = pending.iter().filter_map(|id| inviters.get(id).cloned()).collect();
    let groups = away_logic::summarize(&list, s.user_id, &names, &invites);

    if groups.is_empty() {
        set_shown(universe_id, s.user_id, None, now).await?;
        return Ok(Json(AwayDto::empty(now)));
    }
    set_shown(universe_id, s.user_id, Some(window), now).await?;
    Ok(Json(AwayDto { away: true, since: Some(window.since), until: Some(window.until), truncated, groups, server_time: now }))
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct SeenRequest {
    /// Fin (`until`) du résumé que le client a montré.
    pub until: u64,
}

async fn seen(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<SeenRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let req = json_body(body)?;
    let now = now_secs();
    let closed = match s.universe_id {
        Some(u) => dismiss(u, s.user_id, req.until, now).await?,
        None => false,
    };
    Ok(Json(serde_json::json!({"ok": true, "closed": closed, "server_time": now})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_filter_covers_every_role_within_the_window() {
        let u = ObjectId::new();
        let f = audit_filter(u, 42, Window { since: 10, until: 20 });
        assert_eq!(f.get_object_id("universe_id").unwrap(), u);
        let at = f.get_document("at").unwrap();
        assert_eq!(at.get_datetime("$gte").unwrap().timestamp_millis(), 10_000);
        assert_eq!(at.get_datetime("$lte").unwrap().timestamp_millis(), 20_000);
        let roles = f.get_array("$or").unwrap();
        assert_eq!(roles.len(), 4);
        assert!(roles.iter().all(|r| r.as_document().unwrap().values().any(|v| v.as_str() == Some("42"))));
    }

    #[test]
    fn seen_bodies_are_strict() {
        assert!(serde_json::from_str::<SeenRequest>(r#"{"until": 5}"#).is_ok());
        assert!(serde_json::from_str::<SeenRequest>(r#"{"until": 5, "user_id": "1"}"#).is_err());
        assert!(serde_json::from_str::<SeenRequest>(r#"{}"#).is_err());
        assert!(serde_json::from_str::<SeenRequest>(r#"{"until": -1}"#).is_err());
    }

    #[test]
    fn a_visit_document_converts_to_seconds() {
        let d = VisitDoc { universe_id: ObjectId::new(), user_id: "1".into(), last_seen_at: secs_to_datetime(50), shown: Some(ShownDoc { since: secs_to_datetime(10), until: secs_to_datetime(40) }) };
        assert_eq!(d.visit(), Visit { last_seen_at: 50, shown: Some(Window { since: 10, until: 40 }) });
        let bare = mongodb::bson::to_document(&VisitDoc { shown: None, ..d }).unwrap();
        assert!(!bare.contains_key("shown"));
    }
}

/// Test d'intégration MongoDB : première visite, absence, résumé gardé puis fermé.
#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::audit_log::{AuditItem, AuditPlace, AuditTarget};
    use crate::test_support::{block_on, random_id};

    fn entry(u: ObjectId, at: u64, kind: &str, actor: u64) -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id: u,
            at: secs_to_datetime(at),
            kind: kind.into(),
            actor: Some(actor.to_string()),
            actor_name: Some("Voleur".into()),
            place: Some(AuditPlace { id: Some("1".into()), road_id: None, name: "Port".into() }),
            target: None,
            items: vec![AuditItem { item_id: None, name: "Or".into(), amount: 2, dir: Some("in".into()) }],
            details: Document::new(),
        }
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_summary_follows_the_visits() {
        block_on(async {
            let u = ObjectId::new();
            let (me, thief) = (random_id(), random_id());
            let t0 = 1_900_000_000;
            let result = async {
                assert!(load(u, me).await.unwrap().is_none());
                // Présence sans document : rien n'est créé.
                touch(u, me, t0).await.unwrap();
                assert!(load(u, me).await.unwrap().is_none());
                create_first(u, me, t0).await.unwrap();
                create_first(u, me, t0 + 5).await.unwrap();
                let v = load(u, me).await.unwrap().unwrap().visit();
                assert_eq!(v, Visit { last_seen_at: t0, shown: None });

                let mut stolen = entry(u, t0 + 100, "theft.done", thief);
                stolen.target = Some(AuditTarget { kind: "player".into(), id: me.to_string(), name: "Moi".into() });
                crate::database::audit_log::insert(&stolen).await.unwrap();
                crate::database::audit_log::insert(&entry(u, t0 + 200, "farm.done", me)).await.unwrap();
                crate::database::audit_log::insert(&entry(u, t0 + 300, "farm.done", random_id())).await.unwrap();
                crate::database::audit_log::insert(&entry(u, t0 - 10, "farm.done", me)).await.unwrap();

                let now = t0 + away_logic::AWAY_MIN_SECS + 400;
                let w = away_logic::decide_window(Some(&v), now).expect("away");
                let (list, truncated) = entries(u, me, w).await.unwrap();
                assert!(!truncated);
                assert_eq!(list.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), vec!["theft.done", "farm.done"]);
                let groups = away_logic::summarize(&list, me, &HashMap::new(), &[]);
                assert_eq!(groups.len(), 2);
                assert!(!serde_json::to_string(&groups).unwrap().contains("Voleur"));

                set_shown(u, me, Some(w), now).await.unwrap();
                let reloaded = load(u, me).await.unwrap().unwrap().visit();
                assert_eq!(away_logic::decide_window(Some(&reloaded), now + 5), Some(w), "same summary after a reload");
                assert!(!dismiss(u, me, w.until - 1, now + 6).await.unwrap(), "an older summary does not close it");
                assert!(dismiss(u, me, w.until, now + 7).await.unwrap());
                let after = load(u, me).await.unwrap().unwrap().visit();
                assert_eq!(after, Visit { last_seen_at: now + 7, shown: None });
                assert_eq!(away_logic::decide_window(Some(&after), now + 8), None);
            }
            .await;
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            db.collection::<Document>(VISITS_COLLECTION_NAME).delete_many(doc! {"universe_id": u}).await.unwrap();
            db.collection::<Document>(AUDIT_LOG_COLLECTION_NAME).delete_many(doc! {"universe_id": u}).await.unwrap();
            result
        });
    }
}
