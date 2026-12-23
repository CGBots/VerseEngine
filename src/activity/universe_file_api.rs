//! Routes de l'export et de l'import d'univers (`docs/activity/EXPORT_SPEC.md`, § 8).
//!
//! - `GET  /api/admin/universe/export?map_source=true` : le fichier, à télécharger ;
//! - `POST /api/admin/universe/export/send` `{map_source}` : le fichier en message privé (X14) ;
//! - `POST /api/admin/import/universe-file` : lecture et validation d'un fichier, qui devient une
//!   carte en attente de l'assistant d'import (X9). La suite (aperçu, exécution) est celle de
//!   l'import de carte.
//!
//! Droits (X1) : ceux de l'import, recalculés à chaque requête (`require_importer`).

use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serenity::all::{CreateAttachment, CreateMessage, Http, UserId};

use crate::activity::admin_import::{require_importer, Draft};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{now_secs, AppState, Authed};
use crate::activity::universe_file::{self, encode, file_name, FileError, UniverseFile};
use crate::database::universe::Universe;
use crate::translation::get_by_locale;

/// Taille max d'une pièce jointe envoyée par le bot (limite de Discord : 10 Mo).
pub const MAX_ATTACHMENT: usize = 9 * 1024 * 1024;

fn api_error(e: FileError) -> ApiError {
    tracing::info!(key = e.key, detail = %e.detail, "fichier d'univers refusé");
    if e.key == "activity__internal_error" {
        ApiError::internal()
    } else {
        ApiError::bad_request(e.key)
    }
}

fn check_write(state: &AppState, user_id: u64) -> ApiResult<()> {
    state.write_limiter.check(&format!("user:{user_id}")).map_err(ApiError::too_many)
}

fn audit(universe_id: mongodb::bson::oid::ObjectId, user_id: u64, how: &str, map_source: bool) {
    crate::audit::Audit::new(universe_id, "universe.export").by(user_id).detail("how", how.to_string()).detail("map_source", map_source).record();
}

// ---------------------------------------------------------------------------
// Message privé (partagé avec `/univers exporter`)
// ---------------------------------------------------------------------------

/// Pièce jointe à envoyer : le fichier, sinon le fichier sans la sauvegarde `.map` (X14).
/// `None` : trop gros même sans elle. Le booléen dit si la sauvegarde a été retirée.
pub fn attachment_for(file: &UniverseFile, bytes: Vec<u8>, max: usize) -> Option<(Vec<u8>, bool)> {
    if bytes.len() <= max {
        return Some((bytes, false));
    }
    if file.map_source.is_none() {
        return None;
    }
    let lighter = UniverseFile { map_source: None, ..file.clone() };
    let bytes = encode(&lighter).ok()?;
    (bytes.len() <= max).then_some((bytes, true))
}

/// Envoie le fichier en message privé. Retourne la clé du résultat (`*_sent`, `*_sent_without_map`
/// ou `*_too_big`), ou `Err` si Discord a refusé (messages privés fermés…).
pub async fn send_dm(http: &Http, user_id: u64, file: &UniverseFile, bytes: Vec<u8>, locale: &str) -> Result<&'static str, ()> {
    let mut args = fluent::FluentArgs::new();
    args.set("universe", file.universe_name.clone());
    let (msg, result) = match attachment_for(file, bytes, MAX_ATTACHMENT) {
        Some((data, stripped)) => {
            let key = if stripped { "universe_export__dm_without_map" } else { "universe_export__dm" };
            let msg = CreateMessage::new().content(get_by_locale(locale, key, None, Some(&args))).add_file(CreateAttachment::bytes(data, file_name(&file.universe_name)));
            (msg, if stripped { "universe_export__sent_without_map" } else { "universe_export__sent" })
        }
        None => (CreateMessage::new().content(get_by_locale(locale, "universe_export__dm_too_big", None, Some(&args))), "universe_export__too_big"),
    };
    match UserId::new(user_id).direct_message(http, msg).await {
        Ok(_) => Ok(result),
        Err(e) => {
            tracing::warn!(user = user_id, error = %e, "export d'univers : message privé non envoyé");
            Err(())
        }
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportQuery {
    #[serde(default)]
    map_source: bool,
}

async fn universe_of(state: &AppState, s: &crate::activity::session::Session) -> ApiResult<Universe> {
    let ctx = require_importer(state, s).await?;
    ctx.universe.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))
}

async fn download(State(state): State<AppState>, Authed(s): Authed, Query(q): Query<ExportQuery>) -> ApiResult<Response> {
    check_write(&state, s.user_id)?;
    let universe = universe_of(&state, &s).await?;
    let (id, name) = (universe.universe_id, universe.name.clone());
    let (_, bytes) = crate::activity::universe_file_world::export_universe(universe, state.bot_http.as_deref(), q.map_source, now_secs()).await.map_err(api_error)?;
    audit(id, s.user_id, "download", q.map_source);
    tracing::info!(universe = %id, bytes = bytes.len(), "univers exporté (téléchargement)");
    let disposition = format!("attachment; filename=\"{}\"", file_name(&name));
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream".to_string()), (header::CONTENT_DISPOSITION, disposition)],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendRequest {
    #[serde(default)]
    map_source: bool,
}

async fn send(State(state): State<AppState>, Authed(s): Authed, Json(req): Json<SendRequest>) -> ApiResult<Json<serde_json::Value>> {
    check_write(&state, s.user_id)?;
    let universe = universe_of(&state, &s).await?;
    let http = crate::activity::http::bot_http(&state)?;
    let id = universe.universe_id;
    let (file, bytes) = crate::activity::universe_file_world::export_universe(universe, Some(http.as_ref()), req.map_source, now_secs()).await.map_err(api_error)?;
    let result = send_dm(&http, s.user_id, &file, bytes, s.locale).await.map_err(|_| ApiError::new(axum::http::StatusCode::BAD_GATEWAY, "activity__universe_export_dm_failed"))?;
    audit(id, s.user_id, "dm", req.map_source);
    // Clés du bot (`universe_export__*`) traduites pour l'activité.
    let key = match result {
        "universe_export__sent" => "activity__universe_export_sent",
        "universe_export__sent_without_map" => "activity__universe_export_sent_without_map",
        _ => "activity__universe_export_too_big",
    };
    Ok(Json(serde_json::json!({ "result": key })))
}

// ---------------------------------------------------------------------------
// Import : le fichier devient une carte en attente
// ---------------------------------------------------------------------------

/// `POST /api/admin/import/universe-file` (corps : le fichier, 32 Mio au plus, route d'envoi de
/// l'import). Serveur sans univers seulement (X8).
pub async fn upload(State(state): State<AppState>, Authed(s): Authed, body: Bytes) -> ApiResult<Json<serde_json::Value>> {
    check_write(&state, s.user_id)?;
    let ctx = require_importer(&state, &s).await?;
    if ctx.universe.is_some() {
        return Err(ApiError::new(axum::http::StatusCode::CONFLICT, "activity__universe_file_needs_empty_server"));
    }
    if body.is_empty() {
        return Err(ApiError::bad_request("activity__universe_file_invalid"));
    }
    // Lecture et carte : un calcul lourd, dans la file des imports (audit n°3).
    let read = crate::activity::heavy::run(s.user_id, crate::activity::heavy::READ_BUDGET, move || {
        let file = universe_file::read(&body)?;
        let (map, roads) = universe_file::to_import_map(&file);
        let terrain = universe_file::preview_terrain(&file);
        // Contours : une carte dont les cellules seraient trop longues à découper est refusée ici
        // (le budget de lecture s'applique), pas à l'affichage chez les joueurs (audit n°5, C1).
        if let Some(p) = file.map.style.as_ref().and_then(|s| s.pack.as_ref()) {
            let cells = crate::database::universe_maps::PackCells { real: 0, points: p.points.clone(), biome: vec![], state: vec![], water: vec![], relief: vec![] };
            crate::activity::map::delaunay::triangulate(&cells.points());
        }
        // Mémoire réelle du monde gardé en attente, pas la longueur de son texte (audit n°5, C3).
        let bytes = serde_json::to_vec(&file).map_or(0, |v| crate::activity::map::azgaar::json_memory(&v)) + crate::activity::admin_import::map_bytes(&map) + roads.iter().map(|r| 64 + r.path.len() * 16).sum::<usize>();
        Ok::<_, universe_file::FileError>((file, map, roads, terrain, bytes))
    });
    let (file, map, roads, terrain, bytes) = read.await?.map_err(api_error)?;
    let response = serde_json::json!({
        "name": file.universe_name,
        "version": format!("verseengine-{}", file.format_version),
        "width": map.width,
        "height": map.height,
        "distance_unit": "km",
        "route_count": roads.len(),
        "burgs": map.burgs.iter().map(|b| serde_json::json!({ "id": b.id, "name": b.name, "x": b.x, "y": b.y, "capital": b.capital })).collect::<Vec<_>>(),
        "terrain": terrain,
        "suggestions": [],
        "has_universe": false,
        "universe_file": universe_file::summary(&file),
    });
    let source = file.map_source.as_ref().and_then(|m| m.bytes()).map(Bytes::from);
    state.import_drafts.put(
        s.guild_id,
        s.user_id,
        Draft { map: Arc::new(map), explicit_roads: Some(Arc::new(roads)), source, world: Some(Arc::new(file)), created: Instant::now(), bytes },
    );
    Ok(Json(response))
}

/// Routes d'export (limite de corps standard). L'envoi d'un fichier passe par la route d'envoi de
/// l'import (`admin_import::routes`), qui accepte 32 Mio.
pub fn routes() -> Router<AppState> {
    Router::new().route("/admin/universe/export", get(download)).route("/admin/universe/export/send", post(send))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_too_big_file_is_sent_without_the_map_source_or_not_at_all() {
        let mut file = crate::activity::universe_file::tests::sample();
        // Sauvegarde `.map` peu compressible : le fichier dépasse la limite à cause d'elle.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                // xorshift64 : octets pseudo-aléatoires, incompressibles.
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect();
        file.map_source = Some(crate::activity::universe_file::FileMapSource::new(None, &noise));
        let bytes = encode(&file).unwrap();
        let small = encode(&UniverseFile { map_source: None, ..file.clone() }).unwrap();
        assert!(small.len() < 50_000 && bytes.len() > 100_000);
        assert_eq!(attachment_for(&file, bytes.clone(), bytes.len()), Some((bytes.clone(), false)), "small enough: unchanged");
        let (data, stripped) = attachment_for(&file, bytes.clone(), 100_000).unwrap();
        assert!(stripped && data.len() < 100_000);
        assert_eq!(crate::activity::universe_file::read(&data).unwrap().map_source, None);
        assert_eq!(attachment_for(&file, bytes, 10), None, "too big even without it");
    }
}
