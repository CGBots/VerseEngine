//! Réglages de l'univers depuis le mode admin : vitesse du temps et origine du temps (le
//! « point 0 » : minuit du premier jour). Le brouillard garde sa route (`/admin/universe/fog`,
//! choix du créateur seulement, I17).
//!
//! Droits : ceux de l'import (créateur de l'univers ou administrateur du serveur), revérifiés.
//!
//! - `GET /api/admin/universe/settings`
//! - `POST /api/admin/universe/settings` `{ time_modifier, time_origin_secs, theft_delay_secs? }`
//!   (délai d'opposition facultatif : absent, il ne change pas ; ≥ 0 sans maximum, `THEFT_SPEC.md`)
//!
//! - `POST /api/admin/universe/delete` `{ name }` : supprime l'univers ; créateur seulement, le nom
//!   exact sert de confirmation (comme `/univers supprimer`).
//! - `POST /api/admin/universe/remove_server` : retire le serveur de la session de son univers ;
//!   créateur seulement, mêmes refus que `/univers retirer_serveur` (`universe::removal`).
//!
//! Les jours de l'univers se comptent à partir du point zéro (modulo la durée d'un jour).
//!
//! Après un changement : le planificateur des phases (annonces aube, midi…) est reconstruit, les
//! groupes en voyage de l'univers recalculent leur étape (la vitesse dépend de la vitesse du
//! temps), et les clients relisent l'horloge (`universe_updated`).

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::events::{Event, EventKind};
use crate::activity::http::{now_secs, AppState, Authed};
use crate::provisioning::universe::TIME_MODIFIER_RANGE;

/// Origine du temps la plus lointaine acceptée dans le futur (10 ans).
const MAX_FUTURE_ORIGIN_SECS: u64 = 10 * 365 * 86_400;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    /// Vitesse du temps en pourcentage (100 = temps réel, 200 = deux fois plus vite).
    pub time_modifier: u32,
    /// Point zéro du temps (secondes UNIX) : minuit du premier jour de l'univers.
    pub time_origin_secs: u64,
    /// Vol : délai d'opposition en secondes (entier ≥ 0, sans maximum). Absent : inchangé.
    #[serde(default)]
    pub theft_delay_secs: Option<u64>,
    /// Vol : l'alerte du salon mentionne (ping) la victime au lieu de la nommer. Absent : inchangé.
    #[serde(default)]
    pub theft_ping_victim: Option<bool>,
    /// Voyage : délai (secondes) après une tentative sans chemin. Absent : inchangé.
    #[serde(default)]
    pub travel_attempt_cooldown_secs: Option<u64>,
    /// Météo : climat (`tempere`, `aride`, `tropical`, `froid`), ou `""` pour aucune météo.
    /// Absent : inchangé.
    #[serde(default)]
    pub weather_climate: Option<String>,
    /// Jours d'une année (saisons de la météo), dans [`crate::weather::YEAR_DAYS_RANGE`].
    /// Absent : inchangé.
    #[serde(default)]
    pub year_days: Option<u32>,
}

/// Longueur d'année demandée, validée : `Ok(None)` si inchangée.
pub fn new_year_days(req: &SettingsRequest) -> Result<Option<u32>, &'static str> {
    match req.year_days {
        Some(d) if !crate::weather::YEAR_DAYS_RANGE.contains(&d) => Err("activity__universe_settings_bad_year"),
        other => Ok(other),
    }
}

/// Climat demandé : `Ok(None)` si inchangé, `Ok(Some(None))` pour retirer la météo.
pub fn new_climate(req: &SettingsRequest) -> Result<Option<Option<crate::weather::Climate>>, &'static str> {
    match req.weather_climate.as_deref() {
        None => Ok(None),
        Some("") => Ok(Some(None)),
        Some(id) => crate::weather::Climate::from_id(id).map(|c| Some(Some(c))).ok_or("activity__universe_settings_bad_climate"),
    }
}

/// Délai d'opposition du vol après la requête. Un délai trop grand pour la base est ramené au
/// plus grand enregistrable.
pub fn new_theft_delay(req: &SettingsRequest, current: u64) -> u64 {
    crate::theft::logic::clamp_delay(req.theft_delay_secs.unwrap_or(current))
}

/// Nouveaux réglages `(vitesse, origine en ms)`, validés.
pub fn new_settings(req: &SettingsRequest, now: u64) -> Result<(u32, u128), &'static str> {
    if !TIME_MODIFIER_RANGE.contains(&req.time_modifier) {
        return Err("activity__universe_settings_bad_speed");
    }
    if req.time_origin_secs > now.saturating_add(MAX_FUTURE_ORIGIN_SECS) {
        return Err("activity__universe_settings_bad_origin");
    }
    Ok((req.time_modifier, req.time_origin_secs as u128 * 1000))
}

/// Entrée du journal `settings.universe` : seulement les réglages réellement changés
/// (avant → après). `None` si rien n'a changé.
pub fn settings_audit(before: &crate::database::universe::Universe, after: &crate::database::universe::Universe, by: u64) -> Option<crate::audit::Audit> {
    let secs = |ms: u128| (ms / 1000).min(i64::MAX as u128) as i64;
    let n = |v: u64| v.min(i64::MAX as u64) as i64;
    let a = crate::audit::Audit::new(after.universe_id, "settings.universe")
        .by(by)
        .change("time_modifier", before.global_time_modifier as i64, after.global_time_modifier as i64)
        .change("time_origin_secs", secs(before.time_origin_timestamp), secs(after.time_origin_timestamp))
        .change("fog_enabled", before.fog_enabled, after.fog_enabled)
        .change("theft_delay_secs", n(before.theft_delay_secs), n(after.theft_delay_secs))
        .change("theft_ping_victim", before.theft_ping_victim, after.theft_ping_victim)
        .change("travel_attempt_cooldown_secs", before.travel_attempt_cooldown_secs as i64, after.travel_attempt_cooldown_secs as i64)
        .change("weather_climate", before.weather_climate.clone().unwrap_or_default(), after.weather_climate.clone().unwrap_or_default())
        .change("year_days", crate::weather::year_days(before) as i64, crate::weather::year_days(after) as i64);
    a.has_details().then_some(a)
}

fn settings_json(u: &crate::database::universe::Universe, can_set_fog: bool) -> serde_json::Value {
    serde_json::json!({
        "name": u.name,
        "time_modifier": u.global_time_modifier,
        "time_origin_secs": (u.time_origin_timestamp / 1000) as u64,
        "fog_enabled": u.fog_enabled,
        "can_set_fog": can_set_fog,
        "universe_clock": crate::activity::http::universe_clock(u),
        "speed_range": [TIME_MODIFIER_RANGE.start(), TIME_MODIFIER_RANGE.end()],
        "theft_delay_secs": u.theft_delay_secs,
        "theft_ping_victim": u.theft_ping_victim,
        "travel_attempt_cooldown_secs": u.travel_attempt_cooldown_secs,
        "weather_climate": u.weather_climate.clone().unwrap_or_default(),
        "climates": crate::weather::ALL_CLIMATES.map(|c| c.id()),
        "year_days": crate::weather::year_days(u),
        "year_days_range": [crate::weather::YEAR_DAYS_RANGE.start(), crate::weather::YEAR_DAYS_RANGE.end()],
        "weather": crate::weather::activity_json(u, now_secs()),
    })
}

async fn get_settings(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let ctx = crate::activity::admin_import::require_importer(&state, &s).await?;
    let u = ctx.universe.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))?;
    Ok(Json(settings_json(&u, u.creator_id == s.user_id)))
}

async fn set_settings(State(state): State<AppState>, Authed(s): Authed, Json(req): Json<SettingsRequest>) -> ApiResult<Json<serde_json::Value>> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let ctx = crate::activity::admin_import::require_importer(&state, &s).await?;
    let mut u = ctx.universe.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))?;
    let before = u.clone();
    let old_modifier = u.global_time_modifier;
    let (modifier, origin_ms) = new_settings(&req, now_secs()).map_err(ApiError::bad_request)?;
    let theft_delay = new_theft_delay(&req, u.theft_delay_secs);
    let climate = new_climate(&req).map_err(ApiError::bad_request)?;
    let year = new_year_days(&req).map_err(ApiError::bad_request)?;
    crate::database::universe::set_time_settings(u.universe_id, modifier, origin_ms).await?;
    if theft_delay != u.theft_delay_secs {
        crate::database::universe::set_theft_delay(u.universe_id, theft_delay).await?;
        u.theft_delay_secs = theft_delay;
        tracing::info!(universe = %u.universe_id, user = s.user_id, theft_delay, "univers : délai du vol modifié");
    }
    if let Some(secs) = req.travel_attempt_cooldown_secs.map(crate::theft::logic::clamp_delay).filter(|s| *s != u.travel_attempt_cooldown_secs) {
        crate::database::universe::set_travel_attempt_cooldown(u.universe_id, secs).await?;
        u.travel_attempt_cooldown_secs = secs;
    }
    if let Some(ping) = req.theft_ping_victim.filter(|p| *p != u.theft_ping_victim) {
        crate::database::universe::set_theft_ping(u.universe_id, ping).await?;
        u.theft_ping_victim = ping;
    }
    if let Some(c) = climate.map(|c| c.map(|c| c.id().to_string())).filter(|c| *c != u.weather_climate) {
        crate::database::universe::set_weather_climate(u.universe_id, c.as_deref()).await?;
        tracing::info!(universe = %u.universe_id, user = s.user_id, climate = ?c, "univers : climat modifié");
        u.weather_climate = c;
    }
    if let Some(d) = year.filter(|d| *d as u64 != crate::weather::year_days(&u)) {
        // La durée par défaut n'est pas enregistrée (univers inchangés tant qu'on n'y touche pas).
        let stored = (d as u64 != crate::weather::DEFAULT_YEAR_DAYS).then_some(d);
        crate::database::universe::set_year_days(u.universe_id, stored).await?;
        tracing::info!(universe = %u.universe_id, user = s.user_id, year_days = d, "univers : durée de l'année modifiée");
        u.year_days = stored;
    }
    u.global_time_modifier = modifier;
    u.time_origin_timestamp = origin_ms;
    tracing::info!(universe = %u.universe_id, user = s.user_id, modifier, origin_secs = (origin_ms / 1000) as u64, "univers : réglages du temps modifiés");
    if let Some(entry) = settings_audit(&before, &u, s.user_id) {
        entry.record();
    }

    // Annonces des phases replanifiées ; voyages recalculés si la vitesse a changé.
    tokio::spawn(crate::universe::time::setup_universal_time());
    if modifier != old_modifier {
        let universe_id = u.universe_id;
        tokio::spawn(async move { crate::travel::logic::refresh_moving_groups_of(universe_id).await });
    }
    state.hub.publish(Event { kind: EventKind::UniverseUpdated, universe_id: Some(u.universe_id), users: vec![] });
    Ok(Json(settings_json(&u, u.creator_id == s.user_id)))
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct DeleteRequest {
    /// Nom de l'univers, retapé pour confirmer.
    pub name: String,
}

/// Le nom retapé correspond-il à celui de l'univers ? (espaces autour ignorés)
pub fn confirms(typed: &str, name: &str) -> bool {
    typed.trim() == name.trim()
}

/// Univers de la session, si son créateur fait la demande (vérifié en base, comme le brouillard).
async fn creator_universe(state: &AppState, s: &crate::activity::session::Session) -> ApiResult<crate::database::universe::Universe> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let u = crate::database::universe::get_universe_by_id(s.universe()?).await?.ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?;
    if u.creator_id != s.user_id {
        return Err(ApiError::forbidden("remove_server__not_creator"));
    }
    Ok(u)
}

async fn delete_universe(State(state): State<AppState>, Authed(s): Authed, Json(req): Json<DeleteRequest>) -> ApiResult<Json<serde_json::Value>> {
    let u = creator_universe(&state, &s).await?;
    if !confirms(&req.name, &u.name) {
        return Err(ApiError::bad_request("activity_ui__universe_delete_mismatch"));
    }
    let result = crate::universe::removal::delete(&u, s.user_id).await.map_err(|e| crate::activity::http::service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

async fn remove_server(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    creator_universe(&state, &s).await?;
    let result = crate::universe::removal::unbind(s.guild_id).await.map_err(|e| crate::activity::http::service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/universe/settings", get(get_settings).post(set_settings))
        .route("/admin/universe/delete", axum::routing::post(delete_universe))
        .route("/admin/universe/remove_server", axum::routing::post(remove_server))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(m: u32, origin: u64) -> SettingsRequest {
        SettingsRequest { time_modifier: m, time_origin_secs: origin, theft_delay_secs: None, theft_ping_victim: None, travel_attempt_cooldown_secs: None, weather_climate: None, year_days: None }
    }

    #[test]
    fn deleting_needs_the_exact_name() {
        assert!(confirms(" Moria ", "Moria"));
        assert!(!confirms("moria", "Moria"));
        assert!(!confirms("", "Moria"));
    }

    #[test]
    fn the_year_length_is_checked() {
        let with = |d| SettingsRequest { year_days: Some(d), ..req(100, 1) };
        assert_eq!(new_year_days(&req(100, 1)), Ok(None));
        assert_eq!(new_year_days(&with(400)), Ok(Some(400)));
        assert_eq!(new_year_days(&with(3)), Err("activity__universe_settings_bad_year"));
        assert_eq!(new_year_days(&with(10_001)), Err("activity__universe_settings_bad_year"));
    }

    #[test]
    fn settings_are_checked() {
        let now = 1_800_000_000;
        assert_eq!(new_settings(&req(0, 1), now), Err("activity__universe_settings_bad_speed"));
        assert_eq!(new_settings(&req(10_001, 1), now), Err("activity__universe_settings_bad_speed"));
        assert_eq!(new_settings(&req(100, now + 11 * 365 * 86_400), now), Err("activity__universe_settings_bad_origin"));
        assert_eq!(new_settings(&req(250, 1_700_000_000), now), Ok((250, 1_700_000_000_000)));
    }

    #[test]
    fn days_are_counted_from_time_zero() {
        // 150 % : une journée dure 16 h réelles ; 20 h après le point zéro, il est 06:00 du 2e jour.
        let zero = 1_700_000_000;
        let phase = crate::universe::time::phase_duration_secs(1.5).unwrap();
        let (h, m, _) = crate::universe::time::time_of_day(zero + 20 * 3600, zero, phase);
        assert_eq!((h, m), (6, 0));
    }

    #[test]
    fn requests_are_strict() {
        assert!(serde_json::from_str::<SettingsRequest>(r#"{"time_modifier":100,"time_origin_secs":1,"creator_id":"1"}"#).is_err());
        assert!(serde_json::from_str::<SettingsRequest>(r#"{"time_modifier":100}"#).is_err(), "time zero is required");
        let old_front = serde_json::from_str::<SettingsRequest>(r#"{"time_modifier":100,"time_origin_secs":1}"#).unwrap();
        assert_eq!(old_front.theft_delay_secs, None, "the current front keeps working");
        for bad in [r#"-1"#, r#"1.5"#, r#""60""#, "null"] {
            let body = format!(r#"{{"time_modifier":100,"time_origin_secs":1,"theft_delay_secs":{bad}}}"#);
            let parsed = serde_json::from_str::<SettingsRequest>(&body);
            assert!(parsed.is_err() || parsed.unwrap().theft_delay_secs.is_none(), "{bad}");
        }
    }

    #[test]
    fn only_changed_settings_are_journaled() {
        let d = mongodb::bson::doc! {"_id": mongodb::bson::oid::ObjectId::new(), "name": "U", "creator_id": "1", "global_time_modifier": "100",
            "time_origin_timestamp": "5000", "creation_timestamp": "0"};
        let before: crate::database::universe::Universe = mongodb::bson::from_document(d).unwrap();
        assert!(settings_audit(&before, &before.clone(), 1).is_none(), "nothing changed");
        let mut after = before.clone();
        after.global_time_modifier = 250;
        after.theft_ping_victim = true;
        let a = settings_audit(&before, &after, 7).unwrap();
        let e = a.entry();
        assert_eq!((e.kind.as_str(), e.actor.as_deref()), ("settings.universe", Some("7")));
        assert_eq!(e.details, mongodb::bson::doc! {"time_modifier": {"before": 100_i64, "after": 250_i64}, "theft_ping_victim": {"before": false, "after": true}});
    }

    #[test]
    fn theft_settings_are_checked() {
        let with = |delay: Option<u64>| SettingsRequest { theft_delay_secs: delay, ..req(100, 1) };
        assert_eq!(new_theft_delay(&with(None), 86_400), 86_400, "absent: unchanged");
        assert_eq!(new_theft_delay(&with(Some(0)), 86_400), 0, "a zero delay is allowed");
        assert_eq!(new_theft_delay(&with(Some(10 * 365 * 86_400)), 86_400), 10 * 365 * 86_400, "no maximum");
        assert_eq!(new_theft_delay(&with(Some(u64::MAX)), 86_400), i64::MAX as u64, "stored without overflow");
    }

    #[test]
    fn old_universes_get_the_theft_defaults() {
        let d = mongodb::bson::doc! {"_id": mongodb::bson::oid::ObjectId::new(), "name": "U", "creator_id": "1", "global_time_modifier": "100",
            "time_origin_timestamp": "0", "creation_timestamp": "0"};
        let u: crate::database::universe::Universe = mongodb::bson::from_document(d).unwrap();
        assert_eq!(u.theft_delay_secs, 86_400);
    }
}
