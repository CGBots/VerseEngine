//! API de la musique (`docs/activity/MUSIC_SPEC.md`, étape S2).
//!
//! - `GET /api/music/here` : playlist de l'endroit où se trouve le joueur (lieu, ou route en voyage).
//! - `GET /api/music/tracks/{id}` : fichier d'un morceau de l'univers de la session.
//! - `/api/admin/music*` : bibliothèque, envoi d'un fichier, ajout d'un morceau SoundCloud (désactivé
//!   sans clés), titre et assignations, suppression. Droits
//!   d'administrateur **revérifiés auprès de Discord** à chaque requête (jamais la session seule).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::events::{Event, EventKind};
use crate::activity::http::{AppState, Authed};
use crate::activity::permissions::AccessLevel;
use crate::activity::session::Session;
use crate::database::music::{self, MusicTrack, Spot, TrackOrigin};
use crate::database::server::get_server_by_id;
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::music::audio::{check_audio_shared, MAX_FILE_BYTES};

/// Univers dont un envoi de fichier est en cours : un seul à la fois par univers (quota,
/// décodage coûteux).
#[derive(Default)]
pub struct MusicUploads {
    busy: Mutex<HashSet<Uploader>>,
}

/// Un contrôle à la fois par univers et par compte.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Uploader {
    Universe(ObjectId),
    User(u64),
}

/// Réserve l'univers et le compte le temps d'un envoi ; libérés à la fin, même en cas d'erreur.
pub struct UploadSlot(Arc<MusicUploads>, [Uploader; 2]);

impl MusicUploads {
    pub fn reserve(self: &Arc<Self>, universe_id: ObjectId, user_id: u64) -> ApiResult<UploadSlot> {
        let who = [Uploader::Universe(universe_id), Uploader::User(user_id)];
        let mut busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        if who.iter().any(|w| busy.contains(w)) {
            return Err(ApiError::new(StatusCode::CONFLICT, "activity__music_upload_in_progress"));
        }
        busy.extend(who);
        Ok(UploadSlot(self.clone(), who))
    }
}

impl Drop for UploadSlot {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap_or_else(|p| p.into_inner()).retain(|w| !self.1.contains(w));
    }
}

/// Morceau tel que le voit un joueur : un fichier (`/api/music/tracks/{id}`) ou une vidéo
/// YouTube (lue par le lecteur officiel, visible).
#[derive(Serialize, Debug, PartialEq)]
pub struct TrackDto {
    pub id: String,
    pub title: String,
    pub duration_ms: u64,
    /// `file` ou `soundcloud`.
    pub kind: &'static str,
    /// Page du morceau (SoundCloud) : le titre affiché y renvoie.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl From<&MusicTrack> for TrackDto {
    fn from(t: &MusicTrack) -> Self {
        let (kind, link) = match &t.origin {
            TrackOrigin::File => ("file", None),
            TrackOrigin::Soundcloud { permalink_url, .. } => ("soundcloud", Some(permalink_url.clone())),
            TrackOrigin::Removed => ("removed", None),
        };
        Self { id: t.id.to_hex(), title: t.title.clone(), duration_ms: t.duration_ms, kind, link }
    }
}

/// Morceaux jouables maintenant : sans clés SoundCloud, les morceaux SoundCloud sont retirés ; les
/// morceaux d'un type retiré (anciennes vidéos YouTube) ne le sont jamais.
pub fn playable_now(tracks: Vec<MusicTrack>, soundcloud: bool) -> Vec<MusicTrack> {
    tracks
        .into_iter()
        .filter(|t| match t.origin {
            TrackOrigin::File => true,
            TrackOrigin::Soundcloud { .. } => soundcloud,
            TrackOrigin::Removed => false,
        })
        .collect()
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpotDto {
    Place { id: String },
    Road { id: String },
}

#[derive(Serialize)]
pub struct HereDto {
    /// `None` : le joueur n'a pas de position (pas encore de personnage placé).
    pub spot: Option<SpotDto>,
    pub tracks: Vec<TrackDto>,
}

/// Endroit d'un groupe de voyage : le lieu où il est, ou la route qu'il parcourt.
pub fn spot_of(space_type: &SpaceType, space_id: u64) -> Spot {
    match space_type {
        SpaceType::Place => Spot::Place(space_id),
        SpaceType::Road => Spot::Road(space_id),
    }
}

async fn here(Authed(s): Authed) -> ApiResult<Json<HereDto>> {
    let universe_id = s.universe()?;
    let Some(group) = get_group_of_user(universe_id, s.user_id).await? else {
        return Ok(Json(HereDto { spot: None, tracks: vec![] }));
    };
    let spot = spot_of(&group.actual_space_type, group.actual_space_id);
    let tracks = playable_now(music::playlist(universe_id, spot).await?, crate::music::soundcloud::enabled());
    let spot = match spot {
        Spot::Place(id) => SpotDto::Place { id: id.to_string() },
        Spot::Road(id) => SpotDto::Road { id: id.to_string() },
    };
    Ok(Json(HereDto { spot: Some(spot), tracks: tracks.iter().map(TrackDto::from).collect() }))
}

fn parse_id(id: &str) -> ApiResult<ObjectId> {
    ObjectId::parse_str(id).map_err(|_| ApiError::not_found("activity__music_not_found"))
}

/// Type servi : seulement ceux que le contrôle du fichier peut produire.
fn served_mime(mime: &str) -> Option<&'static str> {
    ["audio/mpeg", "audio/ogg", "audio/flac", "audio/wav", "audio/mp4", "audio/webm"].into_iter().find(|m| *m == mime)
}

/// Fichier d'un morceau. Servi comme l'image de fond de carte : type imposé, `nosniff` (en-tête
/// global), `sandbox` (même ouvert directement, rien ne s'exécute), sans nom de fichier.
// ---------------------------------------------------------------------------
// Lecture en continu : un ticket (jeton aléatoire, quelques heures) donne au lecteur audio une
// adresse sans en-tête d'authentification ; il y lit le fichier par plages (`Range`), comme un
// site de streaming : la musique démarre aussitôt, même pour un fichier de plusieurs heures.
// ---------------------------------------------------------------------------

/// Validité d'un ticket de lecture.
pub const STREAM_TICKET_SECS: u64 = 6 * 3600;
/// Octets envoyés au plus par réponse : le lecteur redemande la suite.
pub const STREAM_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
/// Tickets gardés au plus (les plus anciens tombent).
const MAX_TICKETS: usize = 20_000;

#[derive(Clone)]
enum TicketSource {
    File { file_id: ObjectId, mime: &'static str },
    /// Morceau SoundCloud : flux relayé par le bot (`stream_soundcloud`).
    Soundcloud { urn: String },
}

#[derive(Clone)]
struct StreamTicket {
    source: TicketSource,
    expires: u64,
    /// Univers et joueur : un billet ne sert plus si son joueur est banni entre-temps.
    holder: (ObjectId, u64),
}

/// Billet encore valable, et dont le joueur n'est pas banni.
fn valid_ticket(token: &str, now: u64) -> Option<StreamTicket> {
    let ticket = tickets().lock().unwrap_or_else(|p| p.into_inner()).get(token).filter(|t| t.expires > now).cloned()?;
    crate::characters::ban::active(ticket.holder.0, ticket.holder.1).is_none().then_some(ticket)
}

fn tickets() -> &'static Mutex<std::collections::HashMap<String, StreamTicket>> {
    static T: std::sync::OnceLock<Mutex<std::collections::HashMap<String, StreamTicket>>> = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

fn new_ticket(source: TicketSource, holder: (ObjectId, u64), now: u64) -> String {
    use rand::Rng;
    let mut raw = [0u8; 24];
    rand::rng().fill_bytes(&mut raw);
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let mut map = tickets().lock().unwrap_or_else(|p| p.into_inner());
    map.retain(|_, t| t.expires > now);
    if map.len() >= MAX_TICKETS {
        if let Some(oldest) = map.iter().min_by_key(|(_, t)| t.expires).map(|(k, _)| k.clone()) {
            map.remove(&oldest);
        }
    }
    map.insert(token.clone(), StreamTicket { source, expires: now + STREAM_TICKET_SECS, holder });
    token
}

/// Plage demandée (`bytes=a-b`, `bytes=a-`, `bytes=-n`) dans un fichier de `len` octets, bornée à
/// `STREAM_CHUNK_BYTES`. `None` : plage impossible (416). Sans en-tête : depuis le début.
pub fn stream_range(header: Option<&str>, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let (start, end) = match header {
        None => (0, len - 1),
        Some(h) => {
            let spec = h.trim().strip_prefix("bytes=")?;
            // Une seule plage (les navigateurs n'en demandent pas plusieurs pour un média).
            let spec = spec.split(',').next()?.trim();
            let (a, b) = spec.split_once('-')?;
            match (a.trim(), b.trim()) {
                ("", n) => {
                    let n: u64 = n.parse().ok()?;
                    (len.saturating_sub(n), len - 1)
                }
                (a, "") => (a.parse().ok()?, len - 1),
                (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.min(len - 1)),
            }
        }
    };
    if start > end || start >= len {
        return None;
    }
    Some((start, end.min(start + STREAM_CHUNK_BYTES - 1)))
}

/// Adresse de lecture en continu d'un morceau (mêmes droits que `GET /music/tracks/{id}`).
async fn stream_ticket(Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let track = music::get_track(s.universe()?, parse_id(&id)?).await?.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let now = crate::activity::http::now_secs();
    if let TrackOrigin::Soundcloud { urn, .. } = &track.origin {
        if !crate::music::soundcloud::enabled() {
            return Err(ApiError::not_found("activity__music_soundcloud_disabled"));
        }
        let token = new_ticket(TicketSource::Soundcloud { urn: urn.clone() }, (track.universe_id, s.user_id), now);
        return Ok(Json(serde_json::json!({ "url": format!("/api/music/sc/{token}") })));
    }
    let file_id = track.file_id.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let mime = served_mime(&track.mime).ok_or_else(ApiError::internal)?;
    let token = new_ticket(TicketSource::File { file_id, mime }, (track.universe_id, s.user_id), now);
    Ok(Json(serde_json::json!({ "url": format!("/api/music/stream/{token}") })))
}

/// Lectures en continu par joueur : large pour l'écoute et les sauts, borné (audit n°5, A7).
fn stream_limiter() -> &'static crate::activity::ratelimit::RateLimiter {
    static L: std::sync::LazyLock<crate::activity::ratelimit::RateLimiter> = std::sync::LazyLock::new(|| crate::activity::ratelimit::RateLimiter::new(60, 5.0));
    &L
}

/// Billet encore utilisable : son joueur a toujours une session ouverte dans cet univers, et ne
/// lit pas trop vite.
fn usable_ticket(state: &AppState, token: &str) -> ApiResult<StreamTicket> {
    let ticket = valid_ticket(token, crate::activity::http::now_secs())
        .filter(|t| state.sessions.is_open(t.holder.1, t.holder.0))
        .ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    stream_limiter().check(&ticket.holder.1.to_string()).map_err(ApiError::too_many)?;
    Ok(ticket)
}

async fn stream_file(State(state): State<AppState>, Path(token): Path<String>, headers: axum::http::HeaderMap) -> ApiResult<Response> {
    let ticket = usable_ticket(&state, &token)?;
    let TicketSource::File { file_id, mime } = ticket.source else { return Err(ApiError::not_found("activity__music_not_found")) };
    let (len, chunk) = music::track_file_layout(file_id).await?.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let Some((start, end)) = stream_range(asked, len) else {
        let mut res = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
            res.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        return Ok(res);
    };
    let bytes = music::read_track_range(file_id, chunk, start, end).await?;
    let mut res = (StatusCode::PARTIAL_CONTENT, bytes).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
        h.insert(header::CONTENT_RANGE, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    Ok(res)
}

async fn track_file(Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Response> {
    let track = music::get_track(s.universe()?, parse_id(&id)?).await?.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    // Un morceau SoundCloud n'a pas de fichier : il se lit par `/music/sc/{jeton}`.
    let file_id = track.file_id.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let mime = served_mime(&track.mime).ok_or_else(ApiError::internal)?;
    // Lu morceau par morceau (`STREAM_CHUNK_BYTES`) pendant l'envoi : un fichier de 200 Mio
    // n'est plus chargé en entier pour chaque demande.
    let (len, chunk) = music::track_file_layout(file_id).await?.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let parts = futures::stream::unfold(0u64, move |start| async move {
        if start >= len {
            return None;
        }
        let end = (start + STREAM_CHUNK_BYTES).min(len) - 1;
        match music::read_track_range(file_id, chunk, start, end).await {
            Ok(bytes) => Some((Ok::<_, std::io::Error>(Bytes::from(bytes)), end + 1)),
            Err(e) => Some((Err(std::io::Error::other(e.to_string())), len)),
        }
    });
    let mut res = Response::new(axum::body::Body::from_stream(parts));
    let h = res.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400, immutable"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    Ok(res)
}

// ---------------------------------------------------------------------------
// Admin
// ---------------------------------------------------------------------------

/// Administrateur du serveur de la session, revérifié auprès de Discord ; renvoie l'univers.
pub async fn require_music_admin(state: &AppState, s: &Session) -> ApiResult<ObjectId> {
    let universe_id = s.universe()?;
    let server = get_server_by_id(s.guild_id).await?;
    if server.as_ref().map(|sv| sv.universe_id) != Some(universe_id) {
        return Err(ApiError::forbidden("activity__music_forbidden"));
    }
    match crate::activity::admin_import::access_on(state.discord.as_ref(), s.guild_id, s.user_id, server.as_ref()).await? {
        Some(AccessLevel::Admin) => Ok(universe_id),
        _ => Err(ApiError::forbidden("activity__music_forbidden")),
    }
}

fn check_write(state: &AppState, s: &Session) -> ApiResult<()> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)
}

/// Entrée du journal `music.*` : l'admin et le morceau (titre figé).
fn audit(kind: &str, track: &MusicTrack, by: u64) -> crate::audit::Audit {
    crate::audit::Audit::new(track.universe_id, kind)
        .by(by)
        .target("track", track.id.to_hex(), track.title.clone())
        .detail(
            "origin",
            match track.origin {
                TrackOrigin::File => "file",
                TrackOrigin::Soundcloud { .. } => "soundcloud",
                TrackOrigin::Removed => "removed",
            },
        )
        .detail_n("duration_ms", track.duration_ms)
}

fn publish(state: &AppState, universe_id: ObjectId) {
    state.hub.publish(Event { kind: EventKind::MusicUpdated, universe_id: Some(universe_id), users: vec![] });
}

#[derive(Serialize, Clone)]
pub struct AdminTrackDto {
    pub id: String,
    pub title: String,
    pub duration_ms: u64,
    pub bytes: u64,
    /// `file` ou `soundcloud` (`removed` : ancien morceau YouTube, en attente de retrait).
    pub origin: &'static str,
    pub places: Vec<String>,
    pub roads: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl From<&MusicTrack> for AdminTrackDto {
    fn from(t: &MusicTrack) -> Self {
        Self {
            id: t.id.to_hex(),
            title: t.title.clone(),
            duration_ms: t.duration_ms,
            bytes: t.bytes,
            origin: match t.origin {
                TrackOrigin::File => "file",
                TrackOrigin::Soundcloud { .. } => "soundcloud",
                TrackOrigin::Removed => "removed",
            },
            places: t.places.iter().map(u64::to_string).collect(),
            roads: t.roads.iter().map(u64::to_string).collect(),
            link: match &t.origin {
                TrackOrigin::Soundcloud { permalink_url, .. } => Some(permalink_url.clone()),
                _ => None,
            },
        }
    }
}

#[derive(Serialize)]
pub struct NamedDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct RoadNameDto {
    pub id: String,
    pub name: String,
    pub from: String,
    pub to: String,
}

#[derive(Serialize)]
pub struct LibraryDto {
    pub tracks: Vec<AdminTrackDto>,
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub max_tracks: u64,
    pub max_file_bytes: usize,
    pub places: Vec<NamedDto>,
    pub roads: Vec<RoadNameDto>,
    /// Clés SoundCloud fournies : l'ajout de morceaux SoundCloud est possible.
    pub soundcloud_enabled: bool,
}

async fn library(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<LibraryDto>> {
    let universe_id = require_music_admin(&state, &s).await?;
    let tracks = music::list_tracks(universe_id).await?;
    let places: Vec<crate::database::places::Place> = crate::database::places::get_places_by_universe_id(universe_id).await?.try_collect().await?;
    let roads: Vec<crate::database::road::Road> = crate::database::road::get_roads_by_universe(universe_id).await?.try_collect().await?;
    let name_of = |id: u64| places.iter().find(|p| p.category_id == id).map(|p| p.name.clone()).unwrap_or_default();
    let mut place_dtos: Vec<NamedDto> = places.iter().map(|p| NamedDto { id: p.category_id.to_string(), name: p.name.clone() }).collect();
    place_dtos.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let mut road_dtos: Vec<RoadNameDto> = roads
        .iter()
        .map(|r| RoadNameDto { id: r.channel_id.to_string(), name: r.road_name.clone(), from: name_of(r.place_one_id), to: name_of(r.place_two_id) })
        .collect();
    road_dtos.sort_by(|a, b| (a.from.to_lowercase(), a.to.to_lowercase()).cmp(&(b.from.to_lowercase(), b.to.to_lowercase())));
    Ok(Json(LibraryDto {
        used_bytes: tracks.iter().map(|t| t.bytes).sum(),
        tracks: tracks.iter().map(AdminTrackDto::from).collect(),
        max_bytes: music::MAX_UNIVERSE_BYTES,
        max_tracks: music::MAX_TRACKS_PER_UNIVERSE,
        max_file_bytes: MAX_FILE_BYTES,
        places: place_dtos,
        roads: road_dtos,
        soundcloud_enabled: crate::music::soundcloud::enabled(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadQuery {
    title: String,
    /// « J'ai les droits sur cette musique » : obligatoire.
    rights: bool,
}

/// Contrôles audio en même temps pour tout le bot : les autres attendent leur tour (audit n°5, A2).
static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Attente maximale de ce tour.
const CHECK_WAIT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Fait un contrôle audio sur un fil bloquant, à son tour. La place est gardée jusqu'à sa fin.
async fn checked<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    let busy = || ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "activity__music_server_busy");
    let permit = tokio::time::timeout(CHECK_WAIT, CHECKS.acquire()).await.map_err(|_| busy())?.map_err(|_| busy())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f()
    })
    .await
    .map_err(|_| ApiError::internal())
}

/// Contrôle un fichier (hors de l'exécuteur async : le décodage est coûteux) et l'enregistre.
/// Le fichier n'est pas copié : le contrôle lit les mêmes octets.
pub async fn store_checked(universe_id: ObjectId, title: String, origin: TrackOrigin, bytes: Bytes, created_by: u64) -> ApiResult<MusicTrack> {
    let shared = bytes.clone();
    let info = checked(move || check_audio_shared(shared)).await?;
    let info = info.map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, e.key()))?;
    music::insert_track(music::NewTrack { universe_id, title, origin, bytes: &bytes, info, created_by, rights_confirmed: true })
        .await
        .map_err(|e| crate::activity::http::service_error(&e))
}

async fn upload(State(state): State<AppState>, Extension(gate): Extension<MusicGate>, Query(q): Query<UploadQuery>, body: Bytes) -> ApiResult<Json<AdminTrackDto>> {
    let MusicGate { session: s, universe_id } = gate;
    check_write(&state, &s)?;
    if !q.rights {
        return Err(ApiError::bad_request("activity__music_rights_required"));
    }
    let title = music::clean_title(&q.title).ok_or_else(|| ApiError::bad_request("activity__music_title_required"))?;
    if body.len() > MAX_FILE_BYTES {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large"));
    }
    let _slot = state.music_uploads.reserve(universe_id, s.user_id)?;
    let track = store_checked(universe_id, title, TrackOrigin::File, body, s.user_id).await?;
    audit("music.add", &track, s.user_id).detail_n("bytes", track.bytes).record();
    publish(&state, universe_id);
    Ok(Json(AdminTrackDto::from(&track)))
}

// ---------------------------------------------------------------------------
// Envoi en plusieurs parties : le proxy de Discord refuse les requêtes de plus de ~128 Mio
// (réponse 500 « Discord Activity not available »). Le fichier part donc par morceaux de
// `UPLOAD_PART_BYTES`, rassemblés ici, puis vérifié et enregistré d'un coup (`upload_finish`).
// ---------------------------------------------------------------------------

/// Taille d'une partie (bien sous la limite du proxy de Discord).
pub const UPLOAD_PART_BYTES: usize = 16 * 1024 * 1024;
/// Un envoi plus ancien est abandonné (mémoire libérée), même s'il reçoit encore des parties.
const PARTIAL_TTL_SECS: u64 = 30 * 60;
/// Un envoi sans nouvelle partie depuis ce délai est abandonné.
const PARTIAL_IDLE_SECS: u64 = 5 * 60;

struct PartialUpload {
    universe: ObjectId,
    user: u64,
    total: usize,
    data: Vec<u8>,
    started: u64,
    touched: u64,
    /// Octets reçus, comptés dans le plafond commun.
    lease: MemoryLease,
}

impl PartialUpload {
    fn alive(&self, now: u64) -> bool {
        now.saturating_sub(self.started) < PARTIAL_TTL_SECS && now.saturating_sub(self.touched) < PARTIAL_IDLE_SECS
    }
}

// ---------------------------------------------------------------------------
// Plafond commun (audit n°3, M5) : les envois de musique gardés en mémoire (parties reçues,
// fichier en cours de contrôle, corps en cours de lecture) ne dépassent pas `MAX_BUFFERED_BYTES`
// pour tout le bot. Sans lui, une vingtaine d'univers laissés à 199 Mio remplissaient les 4 Gio
// du conteneur. Au-delà, un nouvel envoi est refusé (« réessayez plus tard »).
// ---------------------------------------------------------------------------

/// Octets d'envois de musique gardés en mémoire, au plus, tous univers confondus.
pub const MAX_BUFFERED_BYTES: usize = 1024 * 1024 * 1024;

fn buffered() -> &'static std::sync::atomic::AtomicUsize {
    static B: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    &B
}

/// Part du plafond commun, rendue quand elle tombe.
#[derive(Debug)]
pub struct MemoryLease(usize);

impl MemoryLease {
    /// Réserve `bytes` de plus dans le plafond `max`, ou refuse (503).
    fn grow_within(&mut self, bytes: usize, max: usize) -> ApiResult<()> {
        use std::sync::atomic::Ordering;
        buffered()
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| used.checked_add(bytes).filter(|n| *n <= max))
            .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "activity__music_server_busy"))?;
        self.0 += bytes;
        Ok(())
    }

    fn grow(&mut self, bytes: usize) -> ApiResult<()> {
        self.grow_within(bytes, MAX_BUFFERED_BYTES)
    }
}

impl Drop for MemoryLease {
    fn drop(&mut self) {
        buffered().fetch_sub(self.0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Corps d'envoi en cours de lecture ou de contrôle : la place suit les octets reçus, et chaque
/// compte ou serveur n'en a qu'une part (audit n°5, A3).
fn bodies() -> &'static crate::activity::uploads::Pool {
    static P: std::sync::LazyLock<crate::activity::uploads::Pool> =
        std::sync::LazyLock::new(|| crate::activity::uploads::Pool::new(MAX_BUFFERED_BYTES / 2, MAX_UPLOAD_BODY, "activity__music_server_busy"));
    &P
}

/// Efface les envois abandonnés, même si plus personne n'envoie rien.
pub async fn sweep_abandoned() {
    let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
    loop {
        every.tick().await;
        let now = crate::activity::http::now_secs();
        partials().lock().unwrap_or_else(|p| p.into_inner()).retain(|_, p| p.alive(now));
    }
}

/// Droits vérifiés par [`upload_gate`], avant la lecture du corps.
#[derive(Clone)]
pub struct MusicGate {
    session: Session,
    universe_id: ObjectId,
}

/// Intergiciel des routes d'envoi (audit n°3, A3) : session, droits d'administrateur revérifiés
/// auprès de Discord **avant** que le corps ne soit lu, puis lecture sous plafond. Avant, un
/// simple joueur faisait lire jusqu'à 200 Mio au serveur, refusés seulement ensuite.
pub async fn upload_gate(State(state): State<AppState>, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use axum::extract::FromRequestParts;
    let (mut parts, body) = req.into_parts();
    let max = if parts.uri.path().ends_with("/part") { UPLOAD_PART_BYTES } else { MAX_FILE_BYTES };
    if crate::activity::http::too_large(&body, max + 1024) {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large").into_response();
    }
    let checked = async {
        let Authed(session) = Authed::from_request_parts(&mut parts, &state).await?;
        let universe_id = require_music_admin(&state, &session).await?;
        let (bytes, lease) = bodies().read(body, crate::activity::uploads::announced(&parts.headers), max + 1024, session.user_id, session.guild_id).await?;
        ApiResult::Ok((MusicGate { session, universe_id }, bytes, lease))
    };
    match checked.await {
        // La place est rendue à la fin du traitement.
        Ok((gate, bytes, _lease)) => {
            parts.extensions.insert(gate);
            next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes))).await
        }
        Err(e) => e.into_response(),
    }
}

fn partials() -> &'static Mutex<std::collections::HashMap<String, PartialUpload>> {
    static P: std::sync::OnceLock<Mutex<std::collections::HashMap<String, PartialUpload>>> = std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartQuery {
    #[serde(default)]
    upload_id: Option<String>,
    offset: usize,
    total: usize,
}

/// Une partie du fichier, à sa place (`offset`) ; la première ouvre l'envoi.
async fn upload_part(Extension(gate): Extension<MusicGate>, Query(q): Query<PartQuery>, body: Bytes) -> ApiResult<Json<serde_json::Value>> {
    // Droits déjà vérifiés auprès de Discord (`upload_gate`), avant la lecture du corps.
    let MusicGate { session: s, universe_id: universe } = gate;
    if body.is_empty() || body.len() > UPLOAD_PART_BYTES {
        return Err(ApiError::bad_request("activity__invalid_request"));
    }
    let now = crate::activity::http::now_secs();
    let upload_id = match q.upload_id {
        None => {
            // Première partie : taille annoncée bornée.
            if q.offset != 0 {
                return Err(ApiError::bad_request("activity__invalid_request"));
            }
            if q.total == 0 || q.total > MAX_FILE_BYTES {
                return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large"));
            }
            use rand::Rng;
            let mut raw = [0u8; 16];
            rand::rng().fill_bytes(&mut raw);
            let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            let mut map = partials().lock().unwrap_or_else(|p| p.into_inner());
            // Un seul envoi en cours par univers et par compte ; les envois abandonnés sont oubliés.
            // Rien n'est réservé d'avance : la mémoire suit les octets reçus.
            map.retain(|_, p| p.universe != universe && p.user != s.user_id && p.alive(now));
            map.insert(id.clone(), PartialUpload { universe, user: s.user_id, total: q.total, data: Vec::new(), started: now, touched: now, lease: MemoryLease(0) });
            id
        }
        Some(id) => id,
    };
    let mut map = partials().lock().unwrap_or_else(|p| p.into_inner());
    // Envois abandonnés : oubliés (et leur mémoire rendue) à chaque partie reçue.
    map.retain(|_, p| p.alive(now));
    let p = map.get_mut(&upload_id).ok_or_else(|| ApiError::not_found("activity__music_upload_expired"))?;
    if p.user != s.user_id || p.universe != universe {
        return Err(ApiError::forbidden("activity__music_forbidden"));
    }
    if q.offset != p.data.len() || q.total != p.total || p.data.len().checked_add(body.len()).is_none_or(|n| n > p.total) {
        return Err(ApiError::new(StatusCode::CONFLICT, "activity__music_upload_out_of_order"));
    }
    p.lease.grow(body.len())?;
    p.data.reserve_exact(body.len());
    p.data.extend_from_slice(&body);
    p.touched = now;
    Ok(Json(serde_json::json!({ "upload_id": upload_id, "received": p.data.len() })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishQuery {
    upload_id: String,
    title: String,
    rights: bool,
}

/// Résultat d'un envoi en cours de vérification (lu par `upload_status`).
#[derive(Clone)]
enum FinishState {
    Checking,
    Done(serde_json::Value),
    Failed(String),
}

fn finishing() -> &'static Mutex<std::collections::HashMap<String, (u64, u64, FinishState)>> {
    static F: std::sync::OnceLock<Mutex<std::collections::HashMap<String, (u64, u64, FinishState)>>> = std::sync::OnceLock::new();
    F.get_or_init(Default::default)
}

/// Toutes les parties sont arrivées : la vérification complète du fichier (longue pour des
/// heures de son) se fait en tâche de fond ; le client suit `GET /admin/music/upload/status`.
async fn upload_finish(State(state): State<AppState>, Authed(s): Authed, Query(q): Query<FinishQuery>) -> ApiResult<Json<serde_json::Value>> {
    let universe_id = require_music_admin(&state, &s).await?;
    if !q.rights {
        return Err(ApiError::bad_request("activity__music_rights_required"));
    }
    let title = music::clean_title(&q.title).ok_or_else(|| ApiError::bad_request("activity__music_title_required"))?;
    let partial = {
        let mut map = partials().lock().unwrap_or_else(|p| p.into_inner());
        match map.get(&q.upload_id) {
            Some(p) if p.user == s.user_id && p.universe == universe_id && p.data.len() == p.total => map.remove(&q.upload_id),
            Some(_) => return Err(ApiError::bad_request("activity__music_upload_incomplete")),
            None => return Err(ApiError::not_found("activity__music_upload_expired")),
        }
    };
    // Le fichier garde sa place dans le plafond commun jusqu'à la fin du contrôle.
    let (data, lease) = partial.map(|p| (Bytes::from(p.data), p.lease)).ok_or_else(ApiError::internal)?;
    let slot = state.music_uploads.reserve(universe_id, s.user_id)?;
    let now = crate::activity::http::now_secs();
    {
        let mut map = finishing().lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|_, (_, at, _)| now.saturating_sub(*at) < PARTIAL_TTL_SECS);
        map.insert(q.upload_id.clone(), (s.user_id, now, FinishState::Checking));
    }
    let (id, user) = (q.upload_id.clone(), s.user_id);
    tokio::spawn(async move {
        let (_slot, _lease) = (slot, lease);
        let outcome = match store_checked(universe_id, title, TrackOrigin::File, data, user).await {
            Ok(track) => {
                audit("music.add", &track, user).detail_n("bytes", track.bytes).record();
                publish(&state, universe_id);
                FinishState::Done(serde_json::to_value(AdminTrackDto::from(&track)).unwrap_or_default())
            }
            Err(e) => FinishState::Failed(e.key.clone()),
        };
        if let Some(entry) = finishing().lock().unwrap_or_else(|p| p.into_inner()).get_mut(&id) {
            entry.2 = outcome;
        }
    });
    Ok(Json(serde_json::json!({ "status": "checking" })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusQuery {
    upload_id: String,
}

/// Où en est la vérification : `checking`, `done` (avec le morceau) ou `failed` (avec la clé).
async fn upload_status(Authed(s): Authed, Query(q): Query<StatusQuery>) -> ApiResult<Json<serde_json::Value>> {
    let map = finishing().lock().unwrap_or_else(|p| p.into_inner());
    let (user, _, state) = map.get(&q.upload_id).ok_or_else(|| ApiError::not_found("activity__music_upload_expired"))?;
    if *user != s.user_id {
        return Err(ApiError::forbidden("activity__music_forbidden"));
    }
    Ok(Json(match state {
        FinishState::Checking => serde_json::json!({ "status": "checking" }),
        FinishState::Done(track) => serde_json::json!({ "status": "done", "track": track }),
        FinishState::Failed(key) => serde_json::json!({ "status": "failed", "error": key }),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    title: String,
    places: Vec<String>,
    roads: Vec<String>,
}

/// Identifiants demandés, tous connus de l'univers ; sans doublon.
pub fn known_ids(requested: &[String], known: &HashSet<u64>) -> Option<Vec<u64>> {
    let mut out = Vec::with_capacity(requested.len());
    for r in requested {
        let id: u64 = r.parse().ok()?;
        if !known.contains(&id) {
            return None;
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Some(out)
}

async fn update(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, Json(req): Json<UpdateRequest>) -> ApiResult<Json<AdminTrackDto>> {
    check_write(&state, &s)?;
    let universe_id = require_music_admin(&state, &s).await?;
    let id = parse_id(&id)?;
    let title = music::clean_title(&req.title).ok_or_else(|| ApiError::bad_request("activity__music_title_required"))?;
    let places: HashSet<u64> = crate::database::places::get_places_by_universe_id(universe_id).await?.try_collect::<Vec<_>>().await?.iter().map(|p| p.category_id).collect();
    let roads: HashSet<u64> = crate::database::road::get_roads_by_universe(universe_id).await?.try_collect::<Vec<_>>().await?.iter().map(|r| r.channel_id).collect();
    let place_ids = known_ids(&req.places, &places).ok_or_else(|| ApiError::bad_request("activity__music_unknown_spot"))?;
    let road_ids = known_ids(&req.roads, &roads).ok_or_else(|| ApiError::bad_request("activity__music_unknown_spot"))?;
    let before = music::get_track(universe_id, id).await?;
    if !music::update_track(universe_id, id, &title, &place_ids, &road_ids).await? {
        return Err(ApiError::not_found("activity__music_not_found"));
    }
    publish(&state, universe_id);
    let track = music::get_track(universe_id, id).await?.ok_or_else(|| ApiError::not_found("activity__music_not_found"))?;
    let entry = audit("music.update", &track, s.user_id).detail_n("places", track.places.len() as u64).detail_n("roads", track.roads.len() as u64);
    match before {
        Some(b) => entry.change("title", b.title, track.title.clone()),
        None => entry,
    }
    .record();
    Ok(Json(AdminTrackDto::from(&track)))
}

async fn remove(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<StatusCode> {
    check_write(&state, &s)?;
    let universe_id = require_music_admin(&state, &s).await?;
    let id = parse_id(&id)?;
    // Lu avant la suppression : le titre est figé dans le journal.
    let before = music::get_track(universe_id, id).await?;
    if !music::delete_track(universe_id, id).await? {
        return Err(ApiError::not_found("activity__music_not_found"));
    }
    if let Some(track) = &before {
        audit("music.delete", track, s.user_id).record();
    }
    publish(&state, universe_id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundcloudRequest {
    url: String,
    /// Titre affiché ; vide : celui du morceau sur SoundCloud.
    #[serde(default)]
    title: String,
    /// « J'ai le droit de diffuser cette musique » : obligatoire.
    rights: bool,
}

/// Ajoute un morceau SoundCloud (API officielle) : seuls son identifiant et son lien sont gardés.
/// Refusé tant que les clés SoundCloud ne sont pas fournies.
async fn soundcloud_add(State(state): State<AppState>, Authed(s): Authed, Json(req): Json<SoundcloudRequest>) -> ApiResult<Json<AdminTrackDto>> {
    check_write(&state, &s)?;
    let universe_id = require_music_admin(&state, &s).await?;
    if !crate::music::soundcloud::enabled() {
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "activity__music_soundcloud_disabled"));
    }
    if !req.rights {
        return Err(ApiError::bad_request("activity__music_rights_required"));
    }
    let url = crate::music::soundcloud::track_url(&req.url).ok_or_else(|| ApiError::bad_request("activity__music_soundcloud_bad_url"))?;
    let info = crate::music::soundcloud::resolve(&url).await.map_err(|k| ApiError::new(StatusCode::BAD_GATEWAY, k))?;
    let title = music::clean_title(&req.title).or_else(|| music::clean_title(&info.title)).ok_or_else(|| ApiError::bad_request("activity__music_title_required"))?;
    let track = music::insert_soundcloud_track(universe_id, title, info.urn, info.permalink_url, info.duration_ms, s.user_id)
        .await
        .map_err(|e| crate::activity::http::service_error(&e))?;
    audit("music.add", &track, s.user_id).record();
    publish(&state, universe_id);
    Ok(Json(AdminTrackDto::from(&track)))
}

/// Lectures SoundCloud relayées en même temps, au plus.
const MAX_SOUNDCLOUD_STREAMS: usize = 64;

fn soundcloud_streams() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static S: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    S.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_SOUNDCLOUD_STREAMS)))
}

/// Lectures SoundCloud d'un même joueur, au plus (deux pendant un fondu, une de marge).
const MAX_SOUNDCLOUD_PER_PLAYER: usize = 3;

struct PlayerStream(u64);

impl PlayerStream {
    fn open() -> &'static Mutex<std::collections::HashMap<u64, usize>> {
        static O: std::sync::LazyLock<Mutex<std::collections::HashMap<u64, usize>>> = std::sync::LazyLock::new(Default::default);
        &O
    }

    fn take(user_id: u64) -> Option<Self> {
        let mut open = Self::open().lock().unwrap_or_else(|p| p.into_inner());
        let n = open.entry(user_id).or_default();
        if *n >= MAX_SOUNDCLOUD_PER_PLAYER {
            return None;
        }
        *n += 1;
        Some(Self(user_id))
    }
}

impl Drop for PlayerStream {
    fn drop(&mut self) {
        let mut open = Self::open().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = open.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.0);
            }
        }
    }
}

/// Flux d'un morceau SoundCloud : les segments de sa liste HLS enchaînés en un seul flux audio,
/// que le lecteur de l'activité lit comme un fichier (Discord bloquerait les serveurs de
/// SoundCloud). Une adresse de segment expirée fait relire la liste, une fois par segment.
async fn stream_soundcloud(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Response> {
    use crate::music::soundcloud::{playlist, segment, Segment};
    let StreamTicket { source: TicketSource::Soundcloud { urn }, holder, .. } = usable_ticket(&state, &token)? else {
        return Err(ApiError::not_found("activity__music_not_found"));
    };
    if !crate::music::soundcloud::enabled() {
        return Err(ApiError::not_found("activity__music_soundcloud_disabled"));
    }
    let share = PlayerStream::take(holder.1).ok_or_else(|| ApiError::too_many(std::time::Duration::from_secs(10)))?;
    let permit = soundcloud_streams().clone().try_acquire_owned().map_err(|_| ApiError::too_many(std::time::Duration::from_secs(10)))?;
    let list = playlist(&urn).await.map_err(|k| ApiError::new(StatusCode::BAD_GATEWAY, k))?;
    let mime = list.mime;
    // État : liste courante, prochain segment (0 : initialisation si elle existe), relue ou non.
    let stream = futures::stream::unfold((list, 0usize, false, Some((permit, share))), move |(mut list, i, mut refreshed, permit)| {
        let urn = urn.clone();
        async move {
            permit.as_ref()?;
            let parts: Vec<String> = list.init.iter().cloned().chain(list.segments.iter().cloned()).collect();
            let url = parts.get(i)?.clone();
            match segment(&url).await {
                Segment::Ok(bytes) => Some((Ok::<_, std::io::Error>(bytes), (list, i + 1, false, permit))),
                Segment::Expired if !refreshed => {
                    // Adresses signées expirées (morceau long) : nouvelle liste, même position.
                    let fresh = playlist(&urn).await.ok()?;
                    if fresh.init.iter().count() + fresh.segments.len() != parts.len() {
                        return None;
                    }
                    list = fresh;
                    refreshed = true;
                    let url = list.init.iter().cloned().chain(list.segments.iter().cloned()).nth(i)?;
                    match segment(&url).await {
                        Segment::Ok(bytes) => Some((Ok(bytes), (list, i + 1, refreshed, permit))),
                        _ => None,
                    }
                }
                _ => {
                    tracing::warn!(urn, segment = i, "SoundCloud : segment illisible, fin du flux");
                    None
                }
            }
        }
    });
    let mut res = Response::new(axum::body::Body::from_stream(stream));
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    Ok(res)
}

/// Routes de la musique. L'envoi d'un fichier a sa propre limite de taille.
pub fn routes() -> (Router<AppState>, Router<AppState>) {
    let standard = Router::new()
        .route("/music/here", get(here))
        .route("/music/tracks/{id}", get(track_file))
        .route("/music/tracks/{id}/stream", post(stream_ticket))
        .route("/music/stream/{token}", get(stream_file))
        .route("/admin/music/upload/finish", post(upload_finish))
        .route("/admin/music/upload/status", get(upload_status))
        .route("/admin/music", get(library))
        .route("/admin/music/{id}", put(update).delete(remove))
        .route("/admin/music/soundcloud", post(soundcloud_add))
        .route("/music/sc/{token}", get(stream_soundcloud));
    // Limite de taille propre à chaque route : une partie ne dépasse pas 16 Mio. Droits vérifiés
    // avant la lecture du corps : `upload_gate`, posé par le routeur (`http::router`).
    let upload = Router::new()
        .route("/admin/music/upload", post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY)))
        .route("/admin/music/upload/part", post(upload_part).layer(DefaultBodyLimit::max(MAX_PART_BODY)));
    (standard, upload)
}

/// Taille max d'une requête d'envoi (fichier + marge).
pub const MAX_UPLOAD_BODY: usize = MAX_FILE_BYTES + 1024;
/// Taille max d'une partie d'envoi (partie + marge).
pub const MAX_PART_BODY: usize = UPLOAD_PART_BYTES + 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments_must_name_known_places_or_roads() {
        let known: HashSet<u64> = [10, 11].into_iter().collect();
        assert_eq!(known_ids(&["10".into(), "11".into(), "10".into()], &known), Some(vec![10, 11]));
        assert_eq!(known_ids(&[], &known), Some(vec![]));
        assert_eq!(known_ids(&["12".into()], &known), None, "another universe's place");
        assert_eq!(known_ids(&["x".into()], &known), None);
    }

    #[test]
    fn soundcloud_tracks_are_left_out_without_keys() {
        let track = |origin: TrackOrigin| MusicTrack {
            id: ObjectId::new(), universe_id: ObjectId::new(), title: "T".into(), origin, file_id: None, mime: String::new(),
            duration_ms: 0, bytes: 0, places: vec![], roads: vec![], created_by: 1, created_at: mongodb::bson::DateTime::now(), rights_confirmed: true,
        };
        let sc = TrackOrigin::Soundcloud { urn: "soundcloud:tracks:1".into(), permalink_url: "https://soundcloud.com/a/b".into() };
        let all = vec![track(TrackOrigin::File), track(sc.clone())];
        assert_eq!(playable_now(all.clone(), false).len(), 1);
        assert_eq!(playable_now(all.clone(), true).len(), 2);
        let dto = TrackDto::from(&track(sc));
        assert_eq!((dto.kind, dto.link.as_deref()), ("soundcloud", Some("https://soundcloud.com/a/b")));
    }

    #[test]
    fn only_checked_types_are_served() {
        assert_eq!(served_mime("audio/ogg"), Some("audio/ogg"));
        assert_eq!(served_mime("text/html"), None);
    }

    #[test]
    fn one_upload_at_a_time_per_universe() {
        let uploads = Arc::new(MusicUploads::default());
        let (a, b) = (ObjectId::new(), ObjectId::new());
        let slot = uploads.reserve(a, 1).unwrap();
        assert!(uploads.reserve(a, 2).is_err());
        assert!(uploads.reserve(b, 1).is_err(), "one account, one check");
        assert!(uploads.reserve(b, 2).is_ok(), "other universes are not blocked");
        drop(slot);
        assert!(uploads.reserve(a, 1).is_ok(), "released at the end");
    }

    /// Audit n°3, M5 : le plafond commun refuse au-delà, et se libère quand l'envoi tombe.
    #[test]
    fn buffered_uploads_share_one_ceiling() {
        let base = buffered().load(std::sync::atomic::Ordering::SeqCst);
        let max = base + 100;
        let (mut a, mut b) = (MemoryLease(0), MemoryLease(0));
        a.grow_within(60, max).unwrap();
        assert!(b.grow_within(41, max).is_err(), "over the shared ceiling");
        b.grow_within(40, max).unwrap();
        assert_eq!(a.grow_within(1, max).unwrap_err().key, "activity__music_server_busy");
        drop(b);
        a.grow_within(40, max).unwrap();
        drop(a);
        assert_eq!(buffered().load(std::sync::atomic::Ordering::SeqCst), base, "everything given back");
    }

    #[test]
    fn the_player_hears_the_place_or_the_road() {
        assert_eq!(spot_of(&SpaceType::Place, 3), Spot::Place(3));
        assert_eq!(spot_of(&SpaceType::Road, 4), Spot::Road(4));
    }

    /// Bout en bout à travers le routeur, contre MongoDB, avec un faux Discord : un admin envoie,
    /// assigne et supprime ; un joueur entend la playlist de son lieu ; tout le reste est refusé.
    mod routes_integration {
        use super::*;
        use crate::activity::discord_api::*;
        use crate::activity::session::test_session;
        use crate::database::places::Place;
        use crate::database::travel::TravelGroup;
        use crate::test_support::{block_on, random_id};
        use axum::body::{to_bytes, Body};
        use axum::http::Request;
        use std::sync::Arc;
        use tower::ServiceExt;

        /// Faux Discord : 1 est administrateur du serveur, tous les autres sont joueurs.
        struct Fake;

        impl DiscordGateway for Fake {
            fn exchange_code<'a>(&'a self, _c: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn current_user<'a>(&'a self, _t: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn activity_instance<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn member<'a>(&'a self, g: u64, u: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>> {
                Box::pin(async move {
                    let perms = if u == 1 { crate::activity::permissions::ADMINISTRATOR } else { 0 };
                    Ok(Some(MemberInfo { roles: vec![77], guild_owner_id: 999, guild_roles: vec![(g, 0), (77, perms)] }))
                })
            }
            fn bot_guilds<'a>(&'a self, _l: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn guild_counts<'a>(&'a self, _g: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>> {
                Box::pin(async { Ok(GuildCounts { channels: 0, roles: 0 }) })
            }
        }

        fn req(method: &str, uri: &str, token: &str, body: Body, json: bool) -> Request<Body> {
            let mut b = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {token}"));
            if json {
                b = b.header("content-type", "application/json");
            }
            b.body(body).unwrap()
        }

        async fn call(app: &Router, r: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let res = app.clone().oneshot(r).await.unwrap();
            let (status, headers) = (res.status(), res.headers().clone());
            (status, headers, to_bytes(res.into_body(), 64 << 20).await.unwrap().to_vec())
        }

        fn json(b: &[u8]) -> serde_json::Value {
            serde_json::from_slice(b).unwrap_or(serde_json::Value::Null)
        }

        /// Audit n°3, A3 : un joueur sans droits est refusé avant que le corps ne soit lu ; un
        /// administrateur (témoin) envoie une partie ; une partie trop grosse est refusée.
        #[test]
        #[ignore = "integration test: needs MongoDB"]
        fn rights_are_checked_before_the_body_is_read() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            block_on(async {
                let _ = crate::database::db_client::get_db_client().await;
                let (universe_id, guild) = (ObjectId::new(), random_id());
                let server = crate::database::server::Server { universe_id, server_id: guild, ..Default::default() };
                server.insert_server().await.unwrap();
                let state = AppState::new(Arc::new(Fake), std::time::Duration::from_secs(600));
                let session = |user: u64| Session { user_id: user, guild_id: guild, universe_id: Some(universe_id), access: AccessLevel::Admin, ..test_session(user) };
                let (admin, player) = (state.sessions.create(session(1)), state.sessions.create(session(2)));
                let app = crate::activity::http::router(state.clone());
                // Corps de 190 Mio produit à la demande : on compte ce que le serveur en lit.
                let streamed = |mib: usize| {
                    let read = Arc::new(AtomicUsize::new(0));
                    let r = read.clone();
                    let chunk = Bytes::from(vec![0u8; 1 << 20]);
                    let body = Body::from_stream(futures::stream::iter((0..mib).map(move |_| {
                        r.fetch_add(1, Ordering::SeqCst);
                        Ok::<_, std::io::Error>(chunk.clone())
                    })));
                    (body, read)
                };
                for uri in ["/api/admin/music/upload/part?offset=0&total=1000", "/api/admin/music/upload?title=T&rights=true"] {
                    let (body, read) = streamed(190);
                    let (st, _, b) = call(&app, req("POST", uri, &player, body, false)).await;
                    assert_eq!((st, json(&b)["error"].as_str()), (StatusCode::FORBIDDEN, Some("activity__music_forbidden")), "{uri}");
                    assert!(read.load(Ordering::SeqCst) <= 1, "{uri}: {} MiB read before the refusal", read.load(Ordering::SeqCst));
                }
                // Témoin : l'administrateur envoie une première partie de 1 Mio.
                let (body, _) = streamed(1);
                let (st, _, b) = call(&app, req("POST", "/api/admin/music/upload/part?offset=0&total=4194304", &admin, body, false)).await;
                assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
                assert_eq!(json(&b)["received"], 1 << 20);
                // Une partie au-delà de 16 Mio est refusée, même pour un administrateur.
                let (body, read) = streamed(40);
                let (st, _, _) = call(&app, req("POST", "/api/admin/music/upload/part?offset=0&total=100000000", &admin, body, false)).await;
                assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
                assert!(read.load(Ordering::SeqCst) <= 18, "stopped at the part limit");
                crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(crate::database::db_namespace::SERVERS_COLLECTION_NAME).delete_one(mongodb::bson::doc! {"server_id": guild.to_string()}).await.unwrap();
            });
        }

        #[test]
        #[ignore = "integration test: needs MongoDB"]
        fn admins_build_the_library_and_players_hear_their_place() {
            block_on(async {
                let _ = crate::database::db_client::get_db_client().await;
                let (universe_id, guild) = (ObjectId::new(), random_id());
                let mut server = crate::database::server::Server::default();
                server.universe_id = universe_id;
                server.server_id = guild;
                server.insert_server().await.unwrap();
                let (tavern, forest) = (random_id(), random_id());
                for (id, name) in [(tavern, "Taverne"), (forest, "Forêt")] {
                    Place { _id: ObjectId::new(), universe_id, server_id: guild, category_id: id, role: 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
                }
                TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: tavern, members: vec![2], server_id: guild, ..Default::default() }.insert().await.unwrap();

                let state = AppState::new(Arc::new(Fake), std::time::Duration::from_secs(600));
                let session = |user: u64, access: AccessLevel| Session { user_id: user, guild_id: guild, universe_id: Some(universe_id), access, ..test_session(user) };
                let admin = state.sessions.create(session(1, AccessLevel::Admin));
                // Session falsifiée : se dit admin, Discord dit joueur.
                let liar = state.sessions.create(session(4, AccessLevel::Admin));
                let player = state.sessions.create(session(2, AccessLevel::Player));
                let stranger = state.sessions.create(Session { universe_id: Some(ObjectId::new()), ..session(3, AccessLevel::Player) });
                let app = crate::activity::http::router(state.clone());
                let fixture = |n: &str| std::fs::read(format!("{}/tests/fixtures/audio/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
                let up = |token: &str, title: &str, rights: bool, bytes: Vec<u8>| {
                    req("POST", &format!("/api/admin/music/upload?title={title}&rights={rights}"), token, Body::from(bytes), false)
                };

                // Refus : pas admin (même si la session le prétend), sans droits, fichier déguisé ou vidéo.
                let (st, _, _) = call(&app, up(&liar, "Taverne", true, fixture("tone.ogg"))).await;
                assert_eq!(st, StatusCode::FORBIDDEN, "access is checked with Discord, not the session");
                let (st, _, b) = call(&app, up(&admin, "Taverne", false, fixture("tone.ogg"))).await;
                assert_eq!((st, json(&b)["error"].as_str()), (StatusCode::BAD_REQUEST, Some("activity__music_rights_required")));
                let (st, _, b) = call(&app, up(&admin, "Page", true, fixture("page.mp3"))).await;
                assert_eq!((st, json(&b)["error"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("activity__music_unknown_format")));
                let (st, _, b) = call(&app, up(&admin, "Clip", true, fixture("video.mp4"))).await;
                assert_eq!((st, json(&b)["error"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("activity__music_not_audio")));

                // SoundCloud sans clés : refusé (après une pause : limite d'écriture).
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
                if !crate::music::soundcloud::enabled() {
                    let sc = Body::from(serde_json::json!({"url": "https://soundcloud.com/a/b", "title": "", "rights": true}).to_string());
                    let (st, _, b) = call(&app, req("POST", "/api/admin/music/soundcloud", &admin, sc, true)).await;
                    assert_eq!((st, json(&b)["error"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("activity__music_soundcloud_disabled")));
                }

                // Envoi accepté (après une pause : 3 écritures d'affilée au plus, puis 1 par seconde).
                let pause = || tokio::time::sleep(std::time::Duration::from_millis(1100));
                pause().await;
                let (st, _, b) = call(&app, up(&admin, "Taverne%20du%20port", true, fixture("tone.ogg"))).await;
                assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
                let id = json(&b)["id"].as_str().unwrap().to_string();
                assert_eq!(json(&b)["title"], "Taverne du port");

                // Assignation : un lieu d'un autre univers est refusé.
                let body = |places: Vec<String>| Body::from(serde_json::json!({"title": "Taverne du port", "places": places, "roads": []}).to_string());
                pause().await;
                let (st, _, _) = call(&app, req("PUT", &format!("/api/admin/music/{id}"), &admin, body(vec![random_id().to_string()]), true)).await;
                assert_eq!(st, StatusCode::BAD_REQUEST);
                let (st, _, _) = call(&app, req("PUT", &format!("/api/admin/music/{id}"), &player, body(vec![tavern.to_string()]), true)).await;
                assert_eq!(st, StatusCode::FORBIDDEN);
                pause().await;
                let (st, _, b) = call(&app, req("PUT", &format!("/api/admin/music/{id}"), &admin, body(vec![tavern.to_string()]), true)).await;
                assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));

                // Le joueur, à la taverne, entend le morceau ; il peut le télécharger, pas un étranger.
                let (st, _, b) = call(&app, req("GET", "/api/music/here", &player, Body::empty(), false)).await;
                assert_eq!(st, StatusCode::OK);
                let here = json(&b);
                assert_eq!(here["spot"], serde_json::json!({"kind": "place", "id": tavern.to_string()}));
                let tracks = here["tracks"].as_array().unwrap();
                let file = tracks.iter().find(|t| t["kind"] == "file").unwrap();
                assert_eq!(file["id"], id.as_str());
                assert!(file.get("link").is_none());
                let (st, h, b) = call(&app, req("GET", &format!("/api/music/tracks/{id}"), &player, Body::empty(), false)).await;
                assert_eq!(st, StatusCode::OK);
                assert_eq!(b, fixture("tone.ogg"));
                assert_eq!(h["content-type"], "audio/ogg");
                assert_eq!(h["x-content-type-options"], "nosniff");
                assert!(h["content-security-policy"].to_str().unwrap().starts_with("sandbox"));
                let (st, _, _) = call(&app, req("GET", &format!("/api/music/tracks/{id}"), &stranger, Body::empty(), false)).await;
                assert_eq!(st, StatusCode::NOT_FOUND, "another universe gets nothing");

                // Bibliothèque admin, puis suppression.
                let (st, _, b) = call(&app, req("GET", "/api/admin/music", &admin, Body::empty(), false)).await;
                assert_eq!(st, StatusCode::OK);
                let lib = json(&b);
                assert_eq!(lib["tracks"][0]["places"], serde_json::json!([tavern.to_string()]));
                assert_eq!(lib["places"].as_array().unwrap().len(), 2);
                pause().await;
                let (st, _, _) = call(&app, req("DELETE", &format!("/api/admin/music/{id}"), &admin, Body::empty(), false)).await;
                assert_eq!(st, StatusCode::NO_CONTENT);
                let (_, _, b) = call(&app, req("GET", "/api/music/here", &player, Body::empty(), false)).await;
                assert_eq!(json(&b)["tracks"], serde_json::json!([]));

                crate::database::music::delete_universe_music(universe_id).await.unwrap();
            });
        }
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    #[test]
    fn ranges_are_parsed_and_capped() {
        let len = 10 * STREAM_CHUNK_BYTES;
        assert_eq!(stream_range(Some("bytes=0-"), len), Some((0, STREAM_CHUNK_BYTES - 1)), "open range: one chunk");
        assert_eq!(stream_range(Some("bytes=100-199"), len), Some((100, 199)));
        assert_eq!(stream_range(Some("bytes=-500"), len), Some((len - 500, len - 1)), "suffix (end of file)");
        assert_eq!(stream_range(None, 1000), Some((0, 999)));
        assert_eq!(stream_range(Some("bytes=5000-"), 1000), None, "past the end");
        assert_eq!(stream_range(Some("items=0-1"), 1000), None);
        assert_eq!(stream_range(Some("bytes=900-5000"), 1000), Some((900, 999)));
    }
}
