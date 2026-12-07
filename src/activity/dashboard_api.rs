//! Tableau de bord de l'univers dans l'activité (mode admin, fenêtre « Tableau de bord »).
//! Voir `docs/activity/DASHBOARD_SPEC.md` et `crate::dashboard` (partagé avec `/dashboard`).
//!
//! - `GET /api/admin/dashboard?period=24h|7d|30d|all` (défaut `7d`).
//!
//! Lecture seule, **administrateurs seulement** (`Need::Edit`, décision du 2026-12-01 : les
//! chiffres d'exploration ne vont pas aux modérateurs, souvent joueurs eux aussi), droits
//! revérifiés auprès de Discord à chaque requête. Les pourcentages d'exploration ne sortent que par cette route.

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::activity::admin_panel::{require, Need};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{now_secs, AppState, Authed};
use crate::dashboard::logic::{Dashboard, Period};

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct DashboardParams {
    #[serde(default)]
    period: Option<String>,
}

/// Période demandée ; erreur : `activity__dashboard_bad_period`.
pub fn period_of(p: &DashboardParams) -> Result<Period, &'static str> {
    Period::parse(p.period.as_deref()).ok_or("activity__dashboard_bad_period")
}

async fn dashboard(State(state): State<AppState>, Authed(s): Authed, Query(p): Query<DashboardParams>) -> ApiResult<Json<Dashboard>> {
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let period = period_of(&p).map_err(ApiError::bad_request)?;
    Ok(Json(crate::dashboard::build(universe_id, period, now_secs()).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/admin/dashboard", get(dashboard))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_period_is_validated() {
        let p = |v: Option<&str>| DashboardParams { period: v.map(str::to_string) };
        assert_eq!(period_of(&p(None)), Ok(Period::Week));
        assert_eq!(period_of(&p(Some("all"))), Ok(Period::All));
        assert_eq!(period_of(&p(Some("1y"))), Err("activity__dashboard_bad_period"));
        assert!(serde_json::from_str::<DashboardParams>(r#"{"universe":"x"}"#).is_err());
    }
}
