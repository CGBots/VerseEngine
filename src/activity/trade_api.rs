//! Échange entre joueurs depuis l'activité (`docs/activity/TRADE_SPEC.md`). Mêmes règles que la
//! commande `/trade` : tout passe par `crate::trade::service`.
//!
//! - `GET /api/trade` → `TradeState`
//! - `POST /api/trade/propose` `{ user_id }`
//! - `POST /api/trade/{id}/accept`, `/decline`, `/cancel`
//! - `PUT /api/trade/{id}/offer` `{ items: [{ item_id, amount }], version }`
//! - `POST /api/trade/{id}/validate` `{ version }`
//!
//! Le joueur est toujours celui de la session (jamais un identifiant du corps) ; chaque action
//! est revérifiée par le service. Les routes d'écriture passent par le limiteur d'écriture et ne
//! laissent qu'une action à la fois par joueur (`ActionGuard`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, now_secs, parse_object_id, parse_snowflake, service_error, ActionGuard, AppState, Authed};
use crate::activity::session::Session;
use crate::database::trades::{Trade, TradeLine, TradeStatus};
use crate::discord::poise_structs::Error;
use crate::trade::logic::{self, MAX_LINES};
use crate::trade::service;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/trade", get(get_trade))
        .route("/trade/propose", post(propose))
        .route("/trade/{id}/accept", post(accept))
        .route("/trade/{id}/decline", post(decline))
        .route("/trade/{id}/cancel", post(cancel))
        .route("/trade/{id}/offer", put(offer))
        .route("/trade/{id}/validate", post(validate))
}

// ---------------------------------------------------------------------------
// DTO (forme fixée par la spécification, partagée avec le front)
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
pub struct TradeStateDto {
    pub trade: Option<TradeViewDto>,
    pub invitations: Vec<InvitationDto>,
    pub last: Option<LastDto>,
    pub server_time: u64,
}

#[derive(Serialize, Debug)]
pub struct TradeViewDto {
    pub id: String,
    pub status: &'static str,
    pub i_am_initiator: bool,
    pub version: u64,
    pub me: TradeSideDto,
    pub partner: TradeSideDto,
    pub expires_at: Option<u64>,
}

#[derive(Serialize, Debug)]
pub struct TradeSideDto {
    pub user_id: String,
    pub name: String,
    pub validated: bool,
    pub items: Vec<TradeItemDto>,
    /// Propriétés offertes (`docs/activity/PROPERTY_SPEC.md`).
    pub properties: Vec<TradePropertyDto>,
}

#[derive(Serialize, Debug)]
pub struct TradePropertyDto {
    pub property_id: String,
    pub name: String,
    pub place_id: String,
}

#[derive(Serialize, Debug)]
pub struct TradeItemDto {
    pub item_id: String,
    pub name: String,
    pub amount: u64,
    pub image_url: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct InvitationDto {
    pub trade_id: String,
    pub from: PlayerDto,
}

#[derive(Serialize, Debug)]
pub struct PlayerDto {
    pub user_id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct LastDto {
    pub id: String,
    pub status: &'static str,
    pub at: u64,
}

/// Statut HTTP d'une erreur d'échange : 404 échange inconnu, 403 pas votre échange, 400 requête
/// invalide (offre mal formée, soi-même), 409 pour le reste (état incompatible, `trade__stale`,
/// `trade__busy`…).
pub fn status_of(key: &str) -> StatusCode {
    match key {
        "trade__not_found" => StatusCode::NOT_FOUND,
        "trade__not_yours" => StatusCode::FORBIDDEN,
        "trade__self" | "trade__too_many_lines" | "trade__bad_amount" | "trade__duplicate_item" | "trade__unknown_item" => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    }
}

fn trade_error(e: &Error) -> ApiError {
    let key = e.to_string();
    if key.starts_with("trade__") && crate::activity::http::is_fluent_key(&key) {
        ApiError::new(status_of(&key), key)
    } else {
        service_error(e)
    }
}

async fn side_dto(trade: &Trade, side: logic::Side) -> Result<TradeSideDto, Error> {
    let s = logic::side(trade, side);
    let items = service::describe(trade.universe_id, &s.items)
        .await?
        .into_iter()
        .map(|v| TradeItemDto { item_id: v.item_id.to_hex(), name: v.name, amount: v.amount, image_url: v.image_url })
        .collect();
    let properties = crate::property::service::names(trade.universe_id, &s.properties)
        .await
        .into_iter()
        .map(|(id, name, place)| TradePropertyDto { property_id: id.to_hex(), name, place_id: place.to_string() })
        .collect();
    Ok(TradeSideDto { user_id: s.user_id.to_string(), name: service::player_name(trade.universe_id, s.user_id).await?, validated: s.validated, items, properties })
}

/// Vue d'un échange actif pour `user_id`.
pub async fn view(trade: &Trade, user_id: u64) -> Result<Option<TradeViewDto>, Error> {
    let Some(side) = service::my_side(trade, user_id) else { return Ok(None) };
    if !trade.status.is_active() {
        return Ok(None);
    }
    Ok(Some(TradeViewDto {
        id: trade._id.to_hex(),
        status: trade.status.as_str(),
        i_am_initiator: side == logic::Side::A,
        version: trade.version,
        me: side_dto(trade, side).await?,
        partner: side_dto(trade, side.other()).await?,
        expires_at: logic::deadline(trade),
    }))
}

pub(crate) async fn trade_state(s: &Session) -> ApiResult<Json<TradeStateDto>> {
    let universe_id = s.universe()?;
    let now = now_secs();
    let state = service::state(universe_id, s.user_id, now).await.map_err(|e| trade_error(&e))?;
    let trade = match &state.trade {
        Some(t) => view(t, s.user_id).await.map_err(|e| trade_error(&e))?,
        None => None,
    };
    let mut invitations = Vec::with_capacity(state.invitations.len());
    for t in &state.invitations {
        let name = service::player_name(universe_id, t.a.user_id).await.map_err(|e| trade_error(&e))?;
        invitations.push(InvitationDto { trade_id: t._id.to_hex(), from: PlayerDto { user_id: t.a.user_id.to_string(), name } });
    }
    let last = state.last.filter(|t| t.status != TradeStatus::Pending && t.status != TradeStatus::Open).map(|t| LastDto {
        id: t._id.to_hex(),
        status: t.status.as_str(),
        at: t.updated_at,
    });
    Ok(Json(TradeStateDto { trade, invitations, last, server_time: now }))
}

/// Avis Discord au partenaire (si le bot est connecté), sans retarder la réponse.
pub(crate) fn tell_partner(state: &AppState, s: &Session, trade: &Trade, key: &'static str) {
    let Some(http) = state.bot_http.clone() else { return };
    let (trade, actor, locale) = (trade.clone(), s.user_id, s.locale);
    tokio::spawn(async move { crate::trade::notify::partner(&http, &trade, actor, key, locale).await });
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

async fn get_trade(Authed(s): Authed) -> ApiResult<Json<TradeStateDto>> {
    trade_state(&s).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposeRequest {
    user_id: String,
}

async fn propose(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<ProposeRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<TradeStateDto>> {
    let req = json_body(body)?;
    let target = parse_snowflake(&req.user_id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = service::propose(universe_id, s.user_id, target, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &trade, "trade__proposed");
    trade_state(&s).await
}

async fn accept(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<TradeStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = service::accept(universe_id, s.user_id, id, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &trade, "trade__accepted");
    trade_state(&s).await
}

async fn decline(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<TradeStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = service::decline(universe_id, s.user_id, id, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &trade, "trade__declined");
    trade_state(&s).await
}

async fn cancel(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<TradeStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = service::cancel(universe_id, s.user_id, id, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &trade, "trade__cancelled");
    trade_state(&s).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferLineRequest {
    item_id: String,
    amount: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferRequest {
    items: Vec<OfferLineRequest>,
    version: u64,
}

/// Lignes d'une offre reçue : identifiants validés, puis règles de forme du service.
pub fn parse_offer(items: &[OfferLineRequest]) -> ApiResult<Vec<TradeLine>> {
    if items.len() > MAX_LINES {
        return Err(ApiError::bad_request("trade__too_many_lines"));
    }
    let lines = items.iter().map(|l| Ok(TradeLine { item_id: parse_object_id(&l.item_id)?, amount: l.amount })).collect::<ApiResult<Vec<_>>>()?;
    logic::check_offer_shape(&lines).map_err(ApiError::bad_request)?;
    Ok(lines)
}

async fn offer(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<OfferRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TradeStateDto>> {
    let id = parse_object_id(&id)?;
    let req = json_body(body)?;
    let lines = parse_offer(&req.items)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = service::set_offer(universe_id, s.user_id, id, lines, req.version, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &trade, "trade__offer_updated");
    trade_state(&s).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidateRequest {
    version: u64,
}

async fn validate(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<ValidateRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TradeStateDto>> {
    let id = parse_object_id(&id)?;
    let req = json_body(body)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let v = service::validate(universe_id, s.user_id, id, req.version, now_secs()).await.map_err(|e| trade_error(&e))?;
    tell_partner(&state, &s, &v.trade, if v.executed { "trade__done" } else { "trade__validated" });
    trade_state(&s).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_statuses_follow_the_spec() {
        assert_eq!(status_of("trade__not_found"), StatusCode::NOT_FOUND);
        assert_eq!(status_of("trade__not_yours"), StatusCode::FORBIDDEN);
        for k in ["trade__self", "trade__too_many_lines", "trade__bad_amount", "trade__duplicate_item", "trade__unknown_item"] {
            assert_eq!(status_of(k), StatusCode::BAD_REQUEST, "{k}");
        }
        for k in ["trade__stale", "trade__busy", "trade__not_open", "trade__not_pending", "trade__items_missing", "trade__not_here", "trade__expired"] {
            assert_eq!(status_of(k), StatusCode::CONFLICT, "{k}");
        }
        let e: Error = "trade__stale".into();
        assert_eq!(trade_error(&e).status, StatusCode::CONFLICT);
    }

    #[test]
    fn offers_are_validated_before_reaching_the_service() {
        let id = mongodb::bson::oid::ObjectId::new().to_hex();
        let line = |item_id: &str, amount| OfferLineRequest { item_id: item_id.into(), amount };
        assert_eq!(parse_offer(&[line(&id, 2)]).unwrap().len(), 1);
        assert_eq!(parse_offer(&[line("not-an-id", 2)]).unwrap_err().key, "activity__invalid_request");
        assert_eq!(parse_offer(&[line(&id, 0)]).unwrap_err().key, "trade__bad_amount");
        assert_eq!(parse_offer(&[line(&id, 1), line(&id, 1)]).unwrap_err().key, "trade__duplicate_item");
        let many: Vec<_> = (0..=MAX_LINES).map(|_| line(&mongodb::bson::oid::ObjectId::new().to_hex(), 1)).collect();
        assert_eq!(parse_offer(&many).unwrap_err().key, "trade__too_many_lines");
    }

    // ---- routes : rien n'atteint la base sans session, ni avec une entrée invalide ----

    mod routes {
        use super::super::*;
        use crate::activity::discord_api::*;
        use crate::activity::session::test_session;
        use axum::body::{to_bytes, Body};
        use axum::http::Request;
        use futures::future::BoxFuture;
        use std::sync::Arc;
        use tower::ServiceExt;

        /// Faux Discord : aucun appel ne doit avoir lieu ici.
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
        async fn every_trade_route_requires_a_session() {
            let (app, _) = app();
            for (method, uri) in [
                ("GET", "/api/trade".to_string()),
                ("POST", "/api/trade/propose".to_string()),
                ("POST", format!("/api/trade/{ID}/accept")),
                ("POST", format!("/api/trade/{ID}/decline")),
                ("POST", format!("/api/trade/{ID}/cancel")),
                ("PUT", format!("/api/trade/{ID}/offer")),
                ("POST", format!("/api/trade/{ID}/validate")),
            ] {
                assert_eq!(call(&app, method, &uri, None, "{}").await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
            }
        }

        #[tokio::test]
        async fn invalid_inputs_are_refused_before_the_database() {
            let (app, state) = app();
            let token = state.sessions.create(test_session(42));
            let too_many = format!(r#"{{"items":[{}],"version":0}}"#, vec![format!(r#"{{"item_id":"{ID}","amount":1}}"#); MAX_LINES + 1].join(","));
            let cases: [(&str, String, String, StatusCode, &str); 9] = [
                ("POST", "/api/trade/propose".into(), r#"{"user_id":"abc"}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/trade/propose".into(), r#"{"user_id":"1","x":1}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/trade/nope/accept".into(), "{}".into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("POST", "/api/trade/zzzzzzzzzzzzzzzzzzzzzzzz/cancel".into(), "{}".into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("PUT", format!("/api/trade/{ID}/offer"), r#"{"items":[{"item_id":"x","amount":1}],"version":0}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("PUT", format!("/api/trade/{ID}/offer"), format!(r#"{{"items":[{{"item_id":"{ID}","amount":-1}}],"version":0}}"#), StatusCode::BAD_REQUEST, "activity__invalid_request"),
                ("PUT", format!("/api/trade/{ID}/offer"), format!(r#"{{"items":[{{"item_id":"{ID}","amount":0}}],"version":0}}"#), StatusCode::BAD_REQUEST, "trade__bad_amount"),
                ("PUT", format!("/api/trade/{ID}/offer"), too_many, StatusCode::BAD_REQUEST, "trade__too_many_lines"),
                ("POST", format!("/api/trade/{ID}/validate"), r#"{"version":"3"}"#.into(), StatusCode::BAD_REQUEST, "activity__invalid_request"),
            ];
            for (method, uri, body, status, key) in cases {
                let (got, json) = call(&app, method, &uri, Some(&token), &body).await;
                assert_eq!((got, json["error"].as_str()), (status, Some(key)), "{method} {uri} {body}");
            }
        }
    }
}
