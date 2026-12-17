//! Navettes depuis l'activité (`docs/activity/SHUTTLE_SPEC.md`). Mêmes règles que `/shuttle` et
//! `/adminshuttle` : tout passe par `crate::shuttle::service`.
//!
//! Joueur :
//! - `GET /api/shuttles` : sa navette, les lignes de son lieu, les navettes qu'il voit ;
//! - `POST /api/shuttles/{line_id}/board` `{ run? }`, `POST /api/shuttles/alight`.
//!
//! Administrateur (revérifié à chaque requête) :
//! - `GET /api/admin/shuttles` : lignes, lieux, toutes les navettes en circulation ;
//! - `POST /api/admin/shuttles`, `PUT|DELETE /api/admin/shuttles/{id}`.

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{require, Need};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, parse_object_id, parse_snowflake, service_error, ActionGuard, AppState, Authed};
use crate::database::shuttles::{LineMode, ShuttleKind};
use crate::shuttle::logic;
use crate::shuttle::service::{self, AdminView, LineInput, PlayerView};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/shuttles", get(player))
        .route("/shuttles/alight", post(alight))
        .route("/shuttles/{id}/board", post(board))
        .route("/admin/shuttles", get(admin).post(create))
        .route("/admin/shuttles/{id}", put(update).delete(delete))
}

fn err(e: crate::discord::poise_structs::Error) -> ApiError {
    service_error(&e)
}

// ---------------------------------------------------------------------------
// Joueur
// ---------------------------------------------------------------------------

async fn player(Authed(s): Authed) -> ApiResult<Json<PlayerView>> {
    Ok(Json(service::player_view(s.universe()?, s.user_id).await.map_err(err)?))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct BoardBody {
    #[serde(default)]
    run: Option<i64>,
}

#[derive(Serialize, Debug)]
pub struct PlayerResultDto {
    pub result: &'static str,
    pub view: PlayerView,
}

async fn board(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: axum::body::Bytes) -> ApiResult<Json<PlayerResultDto>> {
    let line_id = parse_object_id(&id)?;
    // Corps facultatif : `{ run }` pour choisir la course quand deux navettes de la ligne sont à quai.
    let run = if body.is_empty() { None } else { serde_json::from_slice::<BoardBody>(&body).map_err(|_| ApiError::bad_request("activity__invalid_request"))?.run };
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::board(universe_id, s.user_id, line_id, run).await.map_err(err)?;
    Ok(Json(PlayerResultDto { result: "activity_ui__shuttle_boarded", view: service::player_view(universe_id, s.user_id).await.map_err(err)? }))
}

async fn alight(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<PlayerResultDto>> {
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::alight(universe_id, s.user_id).await.map_err(err)?;
    Ok(Json(PlayerResultDto { result: "activity_ui__shuttle_alighted", view: service::player_view(universe_id, s.user_id).await.map_err(err)? }))
}

// ---------------------------------------------------------------------------
// Administrateur
// ---------------------------------------------------------------------------

async fn admin(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<AdminView>> {
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    Ok(Json(service::admin_view(universe_id).await.map_err(err)?))
}

/// Ligne saisie dans la fenêtre d'administration.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct LineBody {
    name: String,
    kind: String,
    mode: String,
    /// Catégories des lieux, dans l'ordre de l'aller.
    stops: Vec<String>,
    /// Heures de l'univers `HH:MM`.
    departures: Vec<String>,
    dwell_minutes: u32,
    speed_kmh: f64,
    capacity: u32,
    fare: u64,
    /// Trajet calculé sans les routes secrètes.
    #[serde(default)]
    avoid_secret: bool,
    enabled: bool,
}

/// Saisie → réglages du service (format seulement ; les règles sont vérifiées par le service).
pub fn line_input(body: &LineBody) -> ApiResult<LineInput> {
    let bad = || ApiError::bad_request("activity__invalid_request");
    if body.stops.len() > logic::MAX_STOPS || body.departures.len() > logic::MAX_DEPARTURES {
        return Err(bad());
    }
    let stops = body.stops.iter().map(|s| parse_snowflake(s)).collect::<ApiResult<Vec<u64>>>()?;
    let departures = body.departures.iter().map(|d| logic::parse_time(d).ok_or_else(|| ApiError::new(axum::http::StatusCode::CONFLICT, "shuttle__invalid_time"))).collect::<ApiResult<Vec<u32>>>()?;
    Ok(LineInput {
        name: body.name.clone(),
        kind: ShuttleKind::parse(&body.kind).ok_or_else(bad)?,
        mode: LineMode::parse(&body.mode).ok_or_else(bad)?,
        stops,
        departures,
        dwell_minutes: body.dwell_minutes,
        speed_kmh: body.speed_kmh,
        capacity: body.capacity,
        fare: body.fare,
        avoid_secret: body.avoid_secret,
        enabled: body.enabled,
    })
}

#[derive(Serialize, Debug)]
pub struct AdminResultDto {
    pub result: &'static str,
    /// Groupes déposés (suppression d'une ligne).
    pub evicted: usize,
    pub view: AdminView,
}

async fn done(universe_id: mongodb::bson::oid::ObjectId, result: &'static str, evicted: usize) -> ApiResult<Json<AdminResultDto>> {
    Ok(Json(AdminResultDto { result, evicted, view: service::admin_view(universe_id).await.map_err(err)? }))
}

async fn create(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<LineBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let input = line_input(&body)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::create_line(universe_id, s.user_id, input).await.map_err(err)?;
    done(universe_id, "activity_ui__shuttle_created", 0).await
}

async fn update(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<LineBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let line_id = parse_object_id(&id)?;
    let input = line_input(&body)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::update_line(universe_id, s.user_id, line_id, input).await.map_err(err)?;
    done(universe_id, "activity_ui__shuttle_saved", 0).await
}

async fn delete(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<AdminResultDto>> {
    let line_id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let (_, evicted) = service::delete_line(universe_id, s.user_id, line_id).await.map_err(err)?;
    done(universe_id, "activity_ui__shuttle_deleted", evicted).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> LineBody {
        LineBody {
            name: "Bac".into(),
            kind: "sea".into(),
            mode: "loop".into(),
            stops: vec!["11".into(), "22".into()],
            departures: vec!["08:00".into(), "14h30".into()],
            dwell_minutes: 5,
            speed_kmh: 20.0,
            capacity: 8,
            fare: 2,
            avoid_secret: true,
            enabled: true,
        }
    }

    #[test]
    fn a_line_body_becomes_service_settings() {
        let i = line_input(&body()).unwrap();
        assert_eq!((i.kind, i.mode), (ShuttleKind::Sea, LineMode::Loop));
        assert_eq!(i.stops, vec![11, 22]);
        assert!(i.avoid_secret);
        assert_eq!(i.departures, vec![480, 870]);
    }

    #[test]
    fn malformed_bodies_are_refused() {
        assert!(line_input(&LineBody { kind: "train".into(), ..body() }).is_err());
        assert!(line_input(&LineBody { mode: "x".into(), ..body() }).is_err());
        assert!(line_input(&LineBody { stops: vec!["abc".into()], ..body() }).is_err());
        let e = line_input(&LineBody { departures: vec!["25:00".into()], ..body() }).unwrap_err();
        assert_eq!(e.key, "shuttle__invalid_time");
    }
}
