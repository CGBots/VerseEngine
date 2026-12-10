//! Journal des opérations dans l'activité (mode admin, fenêtre « Journaux ») : mêmes filtres que
//! `/journal` (`docs/activity/AUDIT_SPEC.md`). **Administrateurs seulement**, droits revérifiés
//! auprès de Discord à chaque requête (comme le reste du panneau admin).
//!
//! - `GET /api/admin/audit?joueur=&type=&depuis=&lieu=&page=&jusqu=` : une page (15 lignes, la plus
//!   récente d'abord). `jusqu` (secondes UNIX) fige la fin de la période : les pages suivantes ne
//!   bougent pas si de nouvelles opérations arrivent.
//! - `GET /api/admin/audit/{id}` : une entrée telle qu'enregistrée (JSON étendu MongoDB, sans
//!   noms résolus), pour vérifier les données brutes.
//! - `POST /api/admin/audit/export` (mêmes filtres) : le fichier CSV (5 000 lignes au plus) est
//!   envoyé en message privé à l'admin (un téléchargement n'est pas fiable dans Discord).

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{require, Need};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{bot_http, now_secs, AppState, Authed};
use crate::audit::format::{self, DEFAULT_SINCE_SECS, DOMAINS, MAX_EXPORT_ROWS, PAGE_SIZE};
use crate::database::audit_log::{self, AuditEntry, AuditQuery};

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct AuditParams {
    /// Joueur (identifiant Discord) : auteur **ou** cible.
    #[serde(default)]
    joueur: Option<String>,
    /// Domaine (`trade`, `theft`…).
    #[serde(default, rename = "type")]
    kind: Option<String>,
    /// Durée (`1h`, `24h`, `7j`…) ; absente : 24 h.
    #[serde(default)]
    depuis: Option<String>,
    /// Lieu (catégorie).
    #[serde(default)]
    lieu: Option<String>,
    #[serde(default)]
    page: Option<u64>,
    /// Fin figée de la période (secondes UNIX).
    #[serde(default)]
    jusqu: Option<u64>,
}

/// Filtres validés. Erreurs : clés `activity__audit_*`.
pub fn build_query(universe_id: mongodb::bson::oid::ObjectId, p: &AuditParams, now: u64) -> Result<(AuditQuery, u64), &'static str> {
    let parse_id = |raw: &Option<String>| -> Result<Option<u64>, &'static str> {
        match raw.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => v.parse::<u64>().map(Some).map_err(|_| "activity__audit_bad_filter"),
        }
    };
    let kind = match p.kind.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => None,
        Some(k) if DOMAINS.contains(&k) => Some(k.to_string()),
        Some(_) => return Err("activity__audit_bad_filter"),
    };
    let window = match p.depuis.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => DEFAULT_SINCE_SECS,
        Some(raw) => format::parse_since(raw).ok_or("audit__bad_duration")?,
    };
    let until = p.jusqu.unwrap_or(now).min(now);
    let query = AuditQuery {
        universe_id,
        actor: parse_id(&p.joueur)?,
        kind_prefix: kind,
        since: Some(until.saturating_sub(window)),
        until: Some(until),
        place_id: parse_id(&p.lieu)?,
    };
    Ok((query, until))
}

/// Une opération, prête à afficher : noms résolus (jamais d'identifiant brut), objets et détails
/// structurés (l'activité en fait une phrase dans la langue du joueur).
#[derive(Serialize, Debug, PartialEq)]
pub struct EntryDto {
    pub id: String,
    /// Secondes UNIX.
    pub at: i64,
    /// `<domaine>.<action>`.
    pub kind: String,
    /// Qui agit ; `None` : le bot (expiration, balayage).
    pub actor: Option<String>,
    pub place: Option<String>,
    pub target: Option<TargetDto>,
    pub items: Vec<ItemDto>,
    /// `(clé, valeur affichable)` ; avant → après déjà mis en forme.
    pub details: Vec<(String, String)>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct TargetDto {
    pub kind: String,
    pub name: String,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ItemDto {
    pub name: String,
    pub amount: i64,
    /// `in` (reçu), `out` (donné, consommé) ou absent.
    pub dir: Option<String>,
}

/// Valeur d'un détail en texte : listes jointes, avant → après.
fn display(v: &mongodb::bson::Bson) -> String {
    use mongodb::bson::Bson;
    match v {
        Bson::String(s) => s.clone(),
        Bson::Int32(n) => n.to_string(),
        Bson::Int64(n) => n.to_string(),
        Bson::Double(f) => format!("{f}"),
        Bson::Boolean(b) => b.to_string(),
        Bson::Array(a) => a.iter().map(display).collect::<Vec<_>>().join(", "),
        Bson::Document(d) => match (d.get("before"), d.get("after")) {
            (Some(b), Some(a)) => format!("{} → {}", display(b), display(a)),
            _ => d.iter().map(|(k, v)| format!("{k}: {}", display(v))).collect::<Vec<_>>().join(", "),
        },
        Bson::Null => String::new(),
        other => other.to_string(),
    }
}

impl From<&AuditEntry> for EntryDto {
    fn from(e: &AuditEntry) -> Self {
        Self {
            id: e.id.to_hex(),
            at: e.at.timestamp_millis().div_euclid(1000),
            kind: e.kind.clone(),
            actor: e.actor.as_ref().map(|_| e.actor_name.clone().unwrap_or_default()),
            place: e.place.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()),
            target: e.target.as_ref().map(|t| TargetDto { kind: t.kind.clone(), name: if t.name.is_empty() { t.id.clone() } else { t.name.clone() } }),
            items: e.items.iter().map(|i| ItemDto { name: i.name.clone(), amount: i.amount, dir: i.dir.clone() }).collect(),
            details: e.details.iter().map(|(k, v)| (k.clone(), display(v))).filter(|(_, v)| !v.is_empty()).collect(),
        }
    }
}

#[derive(Serialize, Debug)]
pub struct PageDto {
    pub entries: Vec<EntryDto>,
    pub page: u64,
    pub pages: u64,
    pub total: u64,
    /// Fin figée de la période : à renvoyer pour les pages suivantes.
    pub until: u64,
    pub domains: Vec<&'static str>,
}

async fn list(State(state): State<AppState>, Authed(s): Authed, Query(p): Query<AuditParams>) -> ApiResult<Json<PageDto>> {
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let (query, until) = build_query(universe_id, &p, now_secs()).map_err(ApiError::bad_request)?;
    let total = audit_log::count(&query).await?;
    let pages = format::page_count(total);
    let page = p.page.unwrap_or(0).min(pages.saturating_sub(1));
    let entries = audit_log::find(&query, page * PAGE_SIZE, PAGE_SIZE as i64).await?;
    // Noms à la place des identifiants (joueurs, lieux, routes).
    let names = crate::audit::names::resolve(universe_id, state.bot_http.clone(), &entries).await;
    let entries: Vec<_> = entries.into_iter().map(|e| names.apply(e)).collect();
    Ok(Json(PageDto { entries: entries.iter().map(EntryDto::from).collect(), page, pages, total, until, domains: DOMAINS.to_vec() }))
}

async fn raw(State(state): State<AppState>, Authed(s): Authed, axum::extract::Path(id): axum::extract::Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let id = mongodb::bson::oid::ObjectId::parse_str(&id).map_err(|_| ApiError::bad_request("activity__audit_bad_filter"))?;
    let doc = audit_log::get_raw(universe_id, id).await?.ok_or_else(|| ApiError::not_found("activity__audit_not_found"))?;
    Ok(Json(mongodb::bson::Bson::Document(doc).into_relaxed_extjson()))
}

async fn export(State(state): State<AppState>, Authed(s): Authed, Query(p): Query<AuditParams>) -> ApiResult<Json<serde_json::Value>> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let (query, _) = build_query(universe_id, &p, now_secs()).map_err(ApiError::bad_request)?;
    let entries = audit_log::find(&query, 0, MAX_EXPORT_ROWS).await?;
    let total = audit_log::count(&query).await?;
    let csv = format::to_csv(&entries);
    let http = bot_http(&state)?;
    let mut args = fluent::FluentArgs::new();
    args.set("count", entries.len());
    args.set("total", total);
    let text = crate::translation::get_by_locale(s.locale, "activity__audit_export_dm", None, Some(&args));
    let message = serenity::all::CreateMessage::new().content(text).add_file(serenity::all::CreateAttachment::bytes(csv.into_bytes(), "journal.csv"));
    let sent = match serenity::all::UserId::new(s.user_id).create_dm_channel(http.as_ref()).await {
        Ok(dm) => dm.id.send_message(http.as_ref(), message).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        tracing::warn!(user = s.user_id, error = %e, "journal : export non envoyé en message privé");
        return Err(ApiError::new(axum::http::StatusCode::BAD_GATEWAY, "activity__audit_export_failed"));
    }
    Ok(Json(serde_json::json!({ "result": "activity__audit_exported", "count": entries.len() })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/admin/audit", get(list)).route("/admin/audit/export", post(export)).route("/admin/audit/{id}", get(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::oid::ObjectId;

    fn params(joueur: &str, kind: &str, depuis: &str, lieu: &str) -> AuditParams {
        let opt = |v: &str| (!v.is_empty()).then(|| v.to_string());
        AuditParams { joueur: opt(joueur), kind: opt(kind), depuis: opt(depuis), lieu: opt(lieu), page: None, jusqu: None }
    }

    #[test]
    fn filters_are_validated() {
        let u = ObjectId::new();
        let (q, until) = build_query(u, &params("", "", "", ""), 100_000).unwrap();
        assert_eq!((q.since, q.until, until, q.actor, q.kind_prefix.clone()), (Some(100_000 - 86_400), Some(100_000), 100_000, None, None));
        let (q, _) = build_query(u, &params("42", "trade", "7j", "9"), 1_000_000).unwrap();
        assert_eq!((q.actor, q.kind_prefix.as_deref(), q.place_id, q.since), (Some(42), Some("trade"), Some(9), Some(1_000_000 - 7 * 86_400)));
        assert_eq!(build_query(u, &params("x", "", "", ""), 1).unwrap_err(), "activity__audit_bad_filter");
        assert_eq!(build_query(u, &params("", "hack", "", ""), 1).unwrap_err(), "activity__audit_bad_filter");
        assert_eq!(build_query(u, &params("", "", "n'importe", ""), 1).unwrap_err(), "audit__bad_duration");
        // La fin figée ne dépasse jamais maintenant.
        let p = AuditParams { jusqu: Some(5_000), ..params("", "", "1h", "") };
        assert_eq!(build_query(u, &p, 4_000).unwrap().1, 4_000);
    }

    #[test]
    fn entries_are_structured_for_display() {
        use crate::database::audit_log::{AuditItem, AuditTarget};
        use mongodb::bson::{doc, DateTime};
        let e = AuditEntry {
            id: ObjectId::new(), universe_id: ObjectId::new(), at: DateTime::from_millis(5_000), kind: "theft.done".into(),
            actor: Some("1".into()), actor_name: Some("Mirelle".into()), place: None,
            target: Some(AuditTarget { kind: "player".into(), id: "2".into(), name: "Aldric".into() }),
            items: vec![AuditItem { item_id: None, name: "Pain".into(), amount: 2, dir: Some("in".into()) }],
            details: doc! {"fog_enabled": {"before": false, "after": true}, "members": ["Aldric", "Mirelle"]},
        };
        let dto = EntryDto::from(&e);
        assert_eq!((dto.at, dto.actor.as_deref(), dto.target.as_ref().map(|t| t.name.as_str())), (5, Some("Mirelle"), Some("Aldric")));
        assert_eq!(dto.details, vec![("fog_enabled".to_string(), "false → true".to_string()), ("members".to_string(), "Aldric, Mirelle".to_string())]);
        let bot = EntryDto::from(&AuditEntry { actor: None, actor_name: None, ..e });
        assert_eq!(bot.actor, None, "the bot");
    }

    #[test]
    fn unknown_query_fields_are_refused() {
        assert!(serde_json::from_str::<AuditParams>(r#"{"universe":"x"}"#).is_err());
    }
}
