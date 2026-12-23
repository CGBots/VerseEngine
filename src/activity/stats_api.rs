//! Éditeur de statistiques du mode admin (`docs/activity/STATS_SPEC.md`) : même service que
//! `/stat` (`crate::stats_admin::service`).
//!
//! - `GET    /api/admin/stats` : statistiques et usages (modérateurs : lecture) ;
//! - `POST   /api/admin/stats` `{ name, kind, base, min, max }` : création (administrateurs) ;
//! - `PUT    /api/admin/stats/{id}` (même corps) : modification ;
//! - `DELETE /api/admin/stats/{id}?force=true|false` : suppression ; refus `409
//!   stat_admin__in_use` si la statistique est utilisée et que `force` n'est pas demandé ;
//! - `GET /api/admin/stats/{id}/values`, `PUT …/values/{user}` `{ value }` : valeurs des personnages
//!   (réglables pour une statistique cachée).
//!
//! Droits recalculés à chaque requête (`admin_panel::require`) ; écritures : 1 action/s et une à
//! la fois par admin (`ActionGuard`).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{allowed, require, Need};
use crate::activity::dto::stat_value_json;
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, now_secs, parse_object_id, service_error, ActionGuard, AppState, Authed};
use crate::database::stats::SPEED_STAT;
use crate::stats_admin::logic::{draft_from_json, value_from_json, BaseImpact, StatDraft, StatKind, StatUses};
use crate::stats_admin::service::{self, DeleteOutcome, StatRow};

#[derive(Debug, Serialize, PartialEq)]
pub struct StatRowDto {
    pub id: String,
    pub name: String,
    pub kind: StatKind,
    pub base: serde_json::Value,
    pub min: serde_json::Value,
    pub max: serde_json::Value,
    /// Formule enregistrée : lecture seule (jamais utilisée par le jeu).
    pub formula: Option<String>,
    /// `speed` : ni suppression ni renommage, reste numérique.
    pub protected: bool,
    /// Cachée aux joueurs : une variable de leur personnage.
    pub hidden: bool,
    pub uses: StatUses,
}

pub fn row_dto(r: &StatRow) -> StatRowDto {
    let bound = |v: &Option<crate::database::stats::StatValue>| v.as_ref().map(stat_value_json).unwrap_or(serde_json::Value::Null);
    StatRowDto {
        id: r.stat._id.to_hex(),
        name: r.stat.name.clone(),
        kind: StatKind::of(&r.stat.base_value),
        base: stat_value_json(&r.stat.base_value),
        min: bound(&r.stat.min),
        max: bound(&r.stat.max),
        formula: r.stat.formula.clone(),
        protected: r.stat.name == SPEED_STAT,
        hidden: r.stat.hidden,
        uses: r.uses.clone(),
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct StatBody {
    pub name: String,
    pub kind: StatKind,
    pub base: serde_json::Value,
    #[serde(default)]
    pub min: Option<serde_json::Value>,
    #[serde(default)]
    pub max: Option<serde_json::Value>,
    /// Absent : inchangé (visible à la création).
    #[serde(default)]
    pub hidden: Option<bool>,
}

/// Corps validé (forme, type des valeurs) avant toute lecture de la base.
pub fn body_draft(b: &StatBody) -> ApiResult<StatDraft> {
    draft_from_json(&b.name, b.kind, &b.base, b.min.as_ref(), b.max.as_ref()).map(|d| StatDraft { hidden: b.hidden, ..d }).map_err(ApiError::bad_request)
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct DeleteQuery {
    #[serde(default)]
    pub force: bool,
}

/// Erreurs des règles : requête invalide (400), conflit de nom ou statistique protégée (409),
/// introuvable (404).
fn stat_error(e: &crate::discord::poise_structs::Error) -> ApiError {
    let key = e.to_string();
    match key.as_str() {
        "stat_admin__name_taken" | "stat_admin__speed_protected" | "stat_admin__type_locked" => ApiError::new(StatusCode::CONFLICT, key),
        k if k.starts_with("stat_admin__") && k != "stat_admin__not_found" => ApiError::new(StatusCode::BAD_REQUEST, key),
        _ => service_error(e),
    }
}

async fn list_stats(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let (universe_id, access) = require(&state, &s, Need::View).await?;
    let rows: Vec<StatRowDto> = service::list(universe_id).await.map_err(|e| service_error(&e))?.iter().map(row_dto).collect();
    Ok(Json(serde_json::json!({ "stats": rows, "can_edit": allowed(Need::Edit, access), "speed": SPEED_STAT, "server_time": now_secs() })))
}

async fn create_stat(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<StatBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    // Droits d'abord : rien du corps n'est examiné pour qui ne peut pas modifier (audit n°3, A3).
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let draft = body_draft(&json_body(body)?)?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let stat = service::create(universe_id, s.user_id, draft).await.map_err(|e| stat_error(&e))?;
    Ok(Json(serde_json::json!({ "id": stat._id.to_hex(), "result": "activity_ui__stats_created" })))
}

async fn update_stat(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<StatBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let stat_id = parse_object_id(&id)?;
    // Droits d'abord : rien du corps n'est examiné pour qui ne peut pas modifier (audit n°3, A3).
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let draft = body_draft(&json_body(body)?)?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let updated = service::update(universe_id, s.user_id, stat_id, draft).await.map_err(|e| stat_error(&e))?;
    Ok(Json(serde_json::json!({ "id": stat_id.to_hex(), "result": "activity_ui__stats_saved", "impact": updated.impact.as_ref().map(impact_dto) })))
}

/// Impact d'une modification pour le front : personnages qui gardent leur propre valeur (nom,
/// valeur, hors bornes) et nombre de ceux qui suivent la nouvelle base.
pub fn impact_dto(i: &BaseImpact) -> serde_json::Value {
    serde_json::json!({
        "keep": i.keep.iter().map(|o| serde_json::json!({ "name": o.name, "value": stat_value_json(&o.value), "clamped": o.clamped })).collect::<Vec<_>>(),
        "follow": i.follow,
    })
}

async fn delete_stat(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    query: Result<Query<DeleteQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let stat_id = parse_object_id(&id)?;
    let Query(q) = query.map_err(|_| ApiError::bad_request("activity__invalid_request"))?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    match service::delete(universe_id, s.user_id, stat_id, q.force).await.map_err(|e| stat_error(&e))? {
        DeleteOutcome::Deleted { name, cleaned } => Ok(Json(serde_json::json!({ "name": name, "cleaned": cleaned }))),
        DeleteOutcome::InUse(_) => Err(ApiError::new(StatusCode::CONFLICT, "stat_admin__in_use")),
    }
}

/// Valeurs des personnages pour une statistique cachée (modérateurs : lecture).
async fn list_values(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let stat_id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let stat = service::stat_of(universe_id, stat_id).await.map_err(|e| stat_error(&e))?;
    let values: Vec<serde_json::Value> = service::values_of(&stat)
        .await
        .map_err(|e| service_error(&e))?
        .iter()
        .map(|v| serde_json::json!({ "user_id": v.user_id.to_string(), "name": v.name, "value": stat_value_json(&v.value), "own": v.own }))
        .collect();
    Ok(Json(serde_json::json!({ "values": values })))
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct ValueBody {
    value: serde_json::Value,
}

async fn set_value(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path((id, user)): Path<(String, String)>,
    body: Result<Json<ValueBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let stat_id = parse_object_id(&id)?;
    let user_id: u64 = user.parse().map_err(|_| ApiError::bad_request("activity__invalid_request"))?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let body = json_body(body)?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let stat = service::stat_of(universe_id, stat_id).await.map_err(|e| stat_error(&e))?;
    let value = value_from_json(StatKind::of(&stat.base_value), &body.value).map_err(ApiError::bad_request)?;
    service::set_value(universe_id, s.user_id, stat_id, user_id, value).await.map_err(|e| stat_error(&e))?;
    Ok(Json(serde_json::json!({ "result": "activity_ui__stats_value_saved" })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/stats", get(list_stats).post(create_stat))
        .route("/admin/stats/{id}", put(update_stat).delete(delete_stat))
        .route("/admin/stats/{id}/values", get(list_values))
        .route("/admin/stats/{id}/values/{user}", put(set_value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::stats::{Stat, StatValue};
    use mongodb::bson::oid::ObjectId;

    fn body(json: &str) -> StatBody {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn bodies_are_strict_and_typed() {
        assert!(serde_json::from_str::<StatBody>(r#"{"name":"PV","kind":"int","base":1,"formula":"x"}"#).is_err(), "formula is read-only");
        assert!(serde_json::from_str::<StatBody>(r#"{"name":"PV","kind":"decimal","base":1}"#).is_err());
        let d = body_draft(&body(r#"{"name":"PV","kind":"int","base":10,"min":0,"max":null}"#)).unwrap();
        assert_eq!((d.base, d.min, d.max), (StatValue::I64(10), Some(StatValue::I64(0)), None));
        assert_eq!(body_draft(&body(r#"{"name":"PV","kind":"int","base":"10"}"#)).unwrap_err().key, "stat_admin__invalid_value");
        assert_eq!(body_draft(&body(r#"{"name":"Titre","kind":"text","base":"Aucun","max":3}"#)).unwrap_err().key, "stat_admin__bounds_numeric_only");
        assert!(!serde_json::from_str::<DeleteQuery>("{}").unwrap().force, "not forced by default");
        assert!(serde_json::from_str::<DeleteQuery>(r#"{"force":true,"all":true}"#).is_err());
    }

    #[test]
    fn rows_expose_types_bounds_and_protection() {
        let stat = Stat { _id: ObjectId::new(), universe_id: ObjectId::new(), name: SPEED_STAT.into(), base_value: StatValue::F64(2.5), formula: None, min: Some(StatValue::F64(0.0)), max: None, modifiers: vec![], hidden: false };
        let dto = row_dto(&StatRow { stat, uses: StatUses::default() });
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!((v["kind"].as_str(), v["base"].as_f64(), v["min"].as_f64(), v["max"].is_null(), v["protected"].as_bool()), (Some("float"), Some(2.5), Some(0.0), true, Some(true)));
        assert_eq!(v["uses"]["modifiers"]["places"], 0);
    }

    #[test]
    fn the_impact_names_who_keeps_an_own_value() {
        let i = BaseImpact { keep: vec![crate::stats_admin::logic::OwnValue { name: "Alice".into(), value: StatValue::I64(7), clamped: true }], follow: 3 };
        assert_eq!(impact_dto(&i), serde_json::json!({ "keep": [{ "name": "Alice", "value": 7, "clamped": true }], "follow": 3 }));
    }

    #[test]
    fn rule_errors_have_the_right_status() {
        let e = |k: &str| stat_error(&k.into()).status;
        assert_eq!(e("stat_admin__name_taken"), StatusCode::CONFLICT);
        assert_eq!(e("stat_admin__speed_protected"), StatusCode::CONFLICT);
        assert_eq!(e("stat_admin__invalid_name"), StatusCode::BAD_REQUEST);
        assert_eq!(e("stat_admin__not_found"), StatusCode::NOT_FOUND);
    }
}

/// Audit n°3, constat 1 : un JSON imbriqué par la clé interne de serde_json débordait la pile et
/// arrêtait tout le bot (RUSTSEC-2026-0650, corrigé en serde_json 1.0.157).
#[cfg(test)]
mod nested_json {
    fn payload(layers: usize) -> String {
        let mut s = "[]".to_string();
        for _ in 0..layers {
            let esc = s.replace('\\', "\\u005c").replace('"', "\\u0022");
            s = format!("{{\"$serde_json::private::RawValue\":\"{esc}\"}}");
        }
        s
    }

    #[test]
    fn a_nested_body_is_refused_without_stopping_the_bot() {
        let body = format!("{{\"base\":{}}}", payload(60));
        assert!(body.len() < 64 * 1024, "fits in a request body");
        // Même pile que les tâches de tokio : avant le correctif, ce fil arrêtait tout le processus.
        let parsed = std::thread::Builder::new().stack_size(2 << 20).spawn(move || serde_json::from_str::<serde_json::Value>(&body).is_ok()).unwrap().join();
        assert!(parsed.is_ok(), "no stack overflow");
    }
}
