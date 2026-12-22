//! Vol depuis l'activité (`docs/activity/THEFT_SPEC.md`). Mêmes règles que la commande `/steal` :
//! tout passe par `crate::theft::service`.
//!
//! - `GET /api/theft` → `TheftState` ; `GET /api/theft/targets`
//! - `POST /api/theft/start` `{ target: {kind:'player', user_id} | {kind:'container', tool_id} }`
//! - `POST /api/theft/{id}/oppose` → `{ result: 'theft__stopped', thief_name }` (seul endroit où le
//!   nom du voleur sort, pour l'opposant, D3)
//! - `POST /api/theft/{id}/ignore`, `GET /api/theft/{id}/loot`, `POST /api/theft/{id}/take`
//!   `{ items }`, `POST /api/theft/{id}/abort`
//! - `PUT /api/admin/containers/{tool_id}/protected` `{ protected }`
//!
//! Le joueur est toujours celui de la session ; chaque action est revérifiée par le service. Les
//! routes d'écriture passent par le limiteur d'écriture et ne laissent qu'une action à la fois par
//! joueur (`ActionGuard`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, now_secs, parse_object_id, parse_snowflake, service_error, ActionGuard, AppState, Authed};
use crate::activity::session::Session;
use crate::database::thefts::{Theft, TheftTarget};
use crate::discord::poise_structs::Error;
use crate::theft::logic::{self, MAX_LINES};
use crate::theft::service;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/theft", get(get_theft))
        .route("/theft/targets", get(get_targets))
        .route("/theft/start", post(start))
        .route("/theft/{id}/oppose", post(oppose))
        .route("/theft/{id}/ignore", post(ignore))
        .route("/theft/{id}/loot", get(loot))
        .route("/theft/{id}/take", post(take))
        .route("/theft/{id}/abort", post(abort))
        .route("/admin/containers/{tool_id}/protected", put(put_container_protected))
}

// ---------------------------------------------------------------------------
// DTO (forme fixée par la spécification, partagée avec le front)
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
pub struct TheftStateDto {
    pub mine: Option<MineDto>,
    pub alerts: Vec<AlertDto>,
    pub last: Option<LastDto>,
    pub server_time: u64,
}

/// Mon vol (je suis le voleur).
#[derive(Serialize, Debug)]
pub struct MineDto {
    pub id: String,
    pub target_name: String,
    pub status: &'static str,
    pub opens_at: u64,
    pub closes_at: u64,
}

/// Vol en cours dans mon lieu, **sans le voleur** (D3).
#[derive(Serialize, Debug, PartialEq)]
pub struct AlertDto {
    pub id: String,
    pub target_name: String,
    pub status: &'static str,
    pub opens_at: u64,
    /// C'est moi qu'on vole : « fermer les yeux » vaut consentement (le voleur accède à mon
    /// inventaire sans attendre la fin du délai).
    pub you_are_target: bool,
}

#[derive(Serialize, Debug)]
pub struct LastDto {
    pub result: &'static str,
    pub at: u64,
}

#[derive(Serialize, Debug)]
pub struct TargetsDto {
    pub players: Vec<PlayerTargetDto>,
    pub containers: Vec<ContainerDto>,
}

#[derive(Serialize, Debug)]
pub struct PlayerTargetDto {
    pub user_id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct ContainerDto {
    pub tool_id: String,
    pub name: String,
    pub protected: bool,
}

#[derive(Serialize, Debug)]
pub struct OpposeDto {
    pub result: &'static str,
    pub thief_name: String,
}

#[derive(Serialize, Debug)]
pub struct LootDto {
    pub items: Vec<LootItemDto>,
}

#[derive(Serialize, Debug)]
pub struct LootItemDto {
    pub item_id: String,
    pub name: String,
    pub amount: u64,
    pub image_url: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct ContainerProtectedDto {
    pub tool_id: String,
    pub protected: bool,
}

/// Statut HTTP d'une erreur de vol : 404 introuvable, 403 pas votre vol, 400 requête
/// invalide, 409 pour le reste (état incompatible, occupé, pas au lieu…).
pub fn status_of(key: &str) -> StatusCode {
    match key {
        "theft__not_found" | "theft__target_not_found" => StatusCode::NOT_FOUND,
        "theft__not_yours" | "theft__own_theft" => StatusCode::FORBIDDEN,
        "theft__self" | "theft__empty" | "theft__too_many_lines" | "theft__bad_amount" | "theft__duplicate_item" | "theft__unknown_item"
        | "theft__not_a_container" => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    }
}

fn theft_error(e: &Error) -> ApiError {
    let key = e.to_string();
    if key.starts_with("theft__") && crate::activity::http::is_fluent_key(&key) {
        ApiError::new(status_of(&key), key)
    } else {
        service_error(e)
    }
}

/// Alerte vue par un témoin : la cible et la phase, jamais le voleur.
pub fn alert_dto(theft: &Theft, target_name: String, viewer: u64, now: u64) -> AlertDto {
    AlertDto {
        id: theft._id.to_hex(),
        target_name,
        status: logic::phase(theft, now).unwrap_or(theft.status).as_str(),
        opens_at: theft.opens_at,
        you_are_target: logic::victim_of(theft) == Some(viewer),
    }
}

async fn theft_state(s: &Session) -> ApiResult<Json<TheftStateDto>> {
    let universe_id = s.universe()?;
    let now = now_secs();
    let state = service::state(universe_id, s.user_id, now).await.map_err(|e| theft_error(&e))?;
    let mine = match &state.mine {
        Some(t) => Some(MineDto {
            id: t._id.to_hex(),
            target_name: service::target_name(t).await,
            status: logic::phase(t, now).unwrap_or(t.status).as_str(),
            opens_at: t.opens_at,
            closes_at: t.closes_at,
        }),
        None => None,
    };
    let mut alerts = Vec::with_capacity(state.alerts.len());
    for t in &state.alerts {
        alerts.push(alert_dto(t, service::target_name(t).await, s.user_id, now));
    }
    let last = state.last.map(|(outcome, at)| LastDto { result: outcome.key(), at });
    Ok(Json(TheftStateDto { mine, alerts, last, server_time: now }))
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

async fn get_theft(Authed(s): Authed) -> ApiResult<Json<TheftStateDto>> {
    theft_state(&s).await
}

async fn get_targets(Authed(s): Authed) -> ApiResult<Json<TargetsDto>> {
    let universe_id = s.universe()?;
    let t = service::targets(universe_id, s.user_id).await.map_err(|e| theft_error(&e))?;
    Ok(Json(TargetsDto {
        players: t.players.into_iter().map(|(id, name)| PlayerTargetDto { user_id: id.to_string(), name }).collect(),
        containers: t.containers.into_iter().map(|(id, name, protected)| ContainerDto { tool_id: id.to_hex(), name, protected }).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum TargetRequest {
    Player { user_id: String },
    Container { tool_id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    target: TargetRequest,
}

/// Cible reçue : identifiants validés.
pub fn parse_target(t: &TargetRequest) -> ApiResult<TheftTarget> {
    Ok(match t {
        TargetRequest::Player { user_id } => TheftTarget::Player { user_id: parse_snowflake(user_id)? },
        TargetRequest::Container { tool_id } => TheftTarget::Container { tool_id: parse_object_id(tool_id)? },
    })
}

async fn start(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<StartRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<TheftStateDto>> {
    let req = json_body(body)?;
    let target = parse_target(&req.target)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::start(universe_id, s.user_id, target, now_secs()).await.map_err(|e| theft_error(&e))?;
    theft_state(&s).await
}

async fn oppose(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<OpposeDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let thief_name = service::oppose(universe_id, s.user_id, id, now_secs()).await.map_err(|e| theft_error(&e))?;
    Ok(Json(OpposeDto { result: "theft__stopped", thief_name }))
}

async fn ignore(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<TheftStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::ignore(universe_id, s.user_id, id, now_secs()).await.map_err(|e| theft_error(&e))?;
    theft_state(&s).await
}

async fn loot(Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<LootDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let lines = service::loot(universe_id, s.user_id, id, now_secs()).await.map_err(|e| theft_error(&e))?;
    let as_trade: Vec<_> = lines.iter().map(|(item_id, amount)| crate::database::trades::TradeLine { item_id: *item_id, amount: *amount }).collect();
    let views = crate::trade::service::describe(universe_id, &as_trade).await.map_err(|e| theft_error(&e))?;
    Ok(Json(LootDto {
        items: views.into_iter().map(|v| LootItemDto { item_id: v.item_id.to_hex(), name: v.name, amount: v.amount, image_url: v.image_url }).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeLineRequest {
    item_id: String,
    amount: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeRequest {
    items: Vec<TakeLineRequest>,
}

/// Lignes reçues : identifiants validés, puis règles de forme.
pub fn parse_take(items: &[TakeLineRequest]) -> ApiResult<Vec<(ObjectId, u64)>> {
    if items.len() > MAX_LINES {
        return Err(ApiError::bad_request("theft__too_many_lines"));
    }
    let lines = items.iter().map(|l| Ok((parse_object_id(&l.item_id)?, l.amount))).collect::<ApiResult<Vec<_>>>()?;
    logic::check_take_shape(&lines).map_err(ApiError::bad_request)?;
    Ok(lines)
}

async fn take(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<TakeRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TheftStateDto>> {
    let id = parse_object_id(&id)?;
    let req = json_body(body)?;
    let lines = parse_take(&req.items)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::take(universe_id, s.user_id, id, lines, now_secs()).await.map_err(|e| theft_error(&e))?;
    theft_state(&s).await
}

async fn abort(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<TheftStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::abort(universe_id, s.user_id, id, now_secs()).await.map_err(|e| theft_error(&e))?;
    theft_state(&s).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerProtectedRequest {
    protected: bool,
}

/// Admin (éditer l'univers) : droits revérifiés d'après Discord, comme la fiche du lieu.
async fn put_container_protected(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(tool_id): Path<String>,
    body: Result<Json<ContainerProtectedRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<ContainerProtectedDto>> {
    let tool_id = parse_object_id(&tool_id)?;
    let req = json_body(body)?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let (universe_id, _) = crate::activity::place_admin::require(&state, &s, true).await?;
    let tool = service::set_container_protected(universe_id, s.user_id, tool_id, req.protected).await.map_err(|e| theft_error(&e))?;
    tracing::info!(universe = %universe_id, user = s.user_id, tool = %tool_id, protected = tool.protected, "vol : protection d'un contenant modifiée");
    Ok(Json(ContainerProtectedDto { tool_id: tool_id.to_hex(), protected: tool.protected }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_statuses_follow_the_spec() {
        assert_eq!(status_of("theft__not_found"), StatusCode::NOT_FOUND);
        assert_eq!(status_of("theft__not_yours"), StatusCode::FORBIDDEN);
        for k in ["theft__self", "theft__empty", "theft__bad_amount"] {
            assert_eq!(status_of(k), StatusCode::BAD_REQUEST, "{k}");
        }
        for k in ["theft__busy", "theft__not_here", "theft__target_busy", "theft__protected_container", "theft__items_missing", "theft__expired", "theft__not_open_yet"] {
            assert_eq!(status_of(k), StatusCode::CONFLICT, "{k}");
        }
        let e: Error = "theft__not_here".into();
        assert_eq!(theft_error(&e).status, StatusCode::CONFLICT);
    }

    #[test]
    fn targets_and_takes_are_validated_before_the_service() {
        let id = ObjectId::new().to_hex();
        let t: StartRequest = serde_json::from_str(r#"{"target":{"kind":"player","user_id":"42"}}"#).unwrap();
        assert_eq!(parse_target(&t.target).unwrap(), TheftTarget::Player { user_id: 42 });
        let t: StartRequest = serde_json::from_str(&format!(r#"{{"target":{{"kind":"container","tool_id":"{id}"}}}}"#)).unwrap();
        assert!(matches!(parse_target(&t.target).unwrap(), TheftTarget::Container { .. }));
        assert!(serde_json::from_str::<StartRequest>(r#"{"target":{"kind":"god","user_id":"1"}}"#).is_err());
        let t: StartRequest = serde_json::from_str(r#"{"target":{"kind":"player","user_id":"abc"}}"#).unwrap();
        assert_eq!(parse_target(&t.target).unwrap_err().key, "activity__invalid_request");

        let line = |item_id: &str, amount| TakeLineRequest { item_id: item_id.into(), amount };
        assert_eq!(parse_take(&[line(&id, 2)]).unwrap().len(), 1);
        assert_eq!(parse_take(&[]).unwrap_err().key, "theft__empty");
        assert_eq!(parse_take(&[line("x", 2)]).unwrap_err().key, "activity__invalid_request");
        assert_eq!(parse_take(&[line(&id, 0)]).unwrap_err().key, "theft__bad_amount");
        assert_eq!(parse_take(&[line(&id, 1), line(&id, 1)]).unwrap_err().key, "theft__duplicate_item");
    }

    /// D3 : la vue d'un témoin ne contient ni l'identifiant ni le nom du voleur.
    #[test]
    fn the_witness_view_never_contains_the_thief() {
        let thief_id: u64 = 987_654_321_012_345_678;
        let mut theft = logic::new_theft(ObjectId::new(), 10, thief_id, TheftTarget::Player { user_id: 2 }, 1000, 60);
        theft.ignored_by = vec![3];
        let dto = alert_dto(&theft, "Bob".into(), 3, 1000);
        assert!(!dto.you_are_target);
        assert!(alert_dto(&theft, "Bob".into(), 2, 1000).you_are_target, "the victim knows");
        let state = TheftStateDto { mine: None, alerts: vec![dto], last: None, server_time: 1000 };
        let json = serde_json::to_value(&state).unwrap();
        let alert = json["alerts"][0].as_object().unwrap();
        let mut keys: Vec<_> = alert.keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, vec!["id", "opens_at", "status", "target_name", "you_are_target"], "the fields of the spec, nothing more");
        let text = json.to_string();
        assert!(!text.contains(&thief_id.to_string()), "{text}");
        assert!(!text.contains("thief"), "{text}");
        assert_eq!(alert["status"], "waiting");
        assert_eq!(alert_dto(&theft, "Bob".into(), 3, 1060).status, "open", "phase from the clock");
    }

    mod routes {
        use super::super::*;
        use crate::activity::discord_api::*;
        use crate::activity::session::test_session;
        use axum::body::{to_bytes, Body};
        use axum::http::Request;
        use futures::future::BoxFuture;
        use std::sync::Arc;
        use tower::ServiceExt;

        struct NoDiscord;

        impl DiscordGateway for NoDiscord {
            fn exchange_code<'a>(&'a self, _c: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn current_user<'a>(&'a self, _t: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn activity_instance<'a>(&'a self, _i: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn member<'a>(&'a self, _g: u64, _u: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>> {
                Box::pin(async { Ok(None) })
            }
            fn bot_guilds<'a>(&'a self, _l: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn guild_counts<'a>(&'a self, _g: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>> {
                Box::pin(async { Ok(GuildCounts { channels: 0, roles: 0 }) })
            }
        }

        fn app() -> (Router, AppState) {
            let state = AppState::new(Arc::new(NoDiscord), std::time::Duration::from_secs(60));
            (Router::new().nest("/api", routes()).with_state(state.clone()), state)
        }

        async fn call(app: &Router, method: &str, uri: &str, token: Option<&str>, body: &str) -> (StatusCode, serde_json::Value) {
            let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
            if let Some(t) = token {
                req = req.header("authorization", format!("Bearer {t}"));
            }
            let res = app.clone().oneshot(req.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
            let status = res.status();
            let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
        }

        const ID: &str = "0123456789abcdef01234567";

        #[tokio::test]
        async fn every_theft_route_requires_a_session() {
            let (app, _) = app();
            for (method, uri) in [
                ("GET", "/api/theft".to_string()),
                ("GET", "/api/theft/targets".to_string()),
                ("POST", "/api/theft/start".to_string()),
                ("POST", format!("/api/theft/{ID}/oppose")),
                ("POST", format!("/api/theft/{ID}/ignore")),
                ("GET", format!("/api/theft/{ID}/loot")),
                ("POST", format!("/api/theft/{ID}/take")),
                ("POST", format!("/api/theft/{ID}/abort")),
                ("PUT", format!("/api/admin/containers/{ID}/protected")),
            ] {
                assert_eq!(call(&app, method, &uri, None, "{}").await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
            }
        }

        #[tokio::test]
        async fn invalid_inputs_are_refused_before_the_database() {
            let (app, state) = app();
            let token = state.sessions.create(test_session(42));
            let cases: [(&str, String, String, StatusCode, &str); 7] = [
                ("POST", "/api/theft/start".into(), r#"{"target":{"kind":"player","user_id":"abc"}}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/theft/start".into(), r#"{"target":{"kind":"container","tool_id":"nope"}}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/theft/start".into(), r#"{"target":{"kind":"player","user_id":"1"},"x":1}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/theft/nope/oppose".into(), "{}".into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", format!("/api/theft/{ID}/take"), r#"{"items":[]}"#.into(), StatusCode::BAD_REQUEST, "theft__empty"),
                ("POST", format!("/api/theft/{ID}/take"), format!(r#"{{"items":[{{"item_id":"{ID}","amount":-1}}]}}"#), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("PUT", format!("/api/admin/containers/{ID}/protected"), r#"{"protected":"yes"}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
            ];
            for (method, uri, body, status, key) in cases {
                let (got, json) = call(&app, method, &uri, Some(&token), &body).await;
                assert_eq!((got, json["error"].as_str()), (status, Some(key)), "{method} {uri} {body}");
            }
        }
    }
}
