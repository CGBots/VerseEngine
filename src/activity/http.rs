//! Routeur axum de l'activité.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::future::join_all;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::activity::discord_api::{DiscordError, DiscordGateway};
use crate::activity::dto::*;
use crate::activity::fair::FairQueue;
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::permissions::{compute_access, AccessInput, AccessLevel};
use crate::activity::ratelimit::RateLimiter;
use crate::activity::session::{Session, SessionStore};
use crate::activity::events::EventKind;
use crate::activity::map_view::{build_map_dto, computed_map, graph_hash, needs_layout, MapDto};
use crate::activity::travel_view::{travel_view, TravelView};
use crate::database::travel::{get_group_of_user, TravelGroup};
use crate::travel::service::{road_is_visible, Announce};
use std::collections::HashSet;
use crate::database::stats::{Stat, SPEED_STAT};
use crate::database::travel::SpaceType;

/// Corps de requête max pour les routes standard.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub sessions: Arc<SessionStore>,
    pub discord: Arc<dyn DiscordGateway>,
    /// /api/auth/token, par instance d'activité.
    pub auth_limiter: Arc<RateLimiter>,
    /// /api/auth/token, par origine (adresse vue par le proxy, voir [`ClientSource`]) : un seul
    /// poste ne peut plus vider le plafond global (audit n°3, A4).
    pub auth_source_limiter: Arc<RateLimiter>,
    /// /api/auth/token, global (l'id d'instance est choisi par le client : sans ce plafond,
    /// en changer à chaque requête contournerait la limite ci-dessus). Protège Discord.
    pub auth_global_limiter: Arc<RateLimiter>,
    /// Instances d'activité où une connexion a réussi récemment (`KnownInstances`).
    pub known_instances: Arc<KnownInstances>,
    /// Routes authentifiées, par utilisateur.
    pub api_limiter: Arc<RateLimiter>,
    /// Actions d'écriture (voyage…), par utilisateur : 1 req/s soutenu.
    pub write_limiter: Arc<RateLimiter>,
    /// Joueurs dont une action de jeu est en cours (un double clic ne lance pas deux départs).
    pub actions_in_flight: Arc<std::sync::Mutex<std::collections::HashSet<u64>>>,
    /// Client HTTP du bot, pour les actions de jeu (messages publics, rôles). `None` en test.
    pub bot_http: Option<Arc<serenity::all::Http>>,
    /// Évènements temps réel (change streams).
    pub hub: crate::activity::events::Hub,
    /// URL des images de personnage (références de pièces jointes).
    pub images: Arc<crate::activity::images::ImageCache>,
    /// Cartes Azgaar envoyées par les admins, en attente d'import.
    pub import_drafts: Arc<crate::activity::admin_import::ImportDrafts>,
    /// Imports en cours ou terminés (progression).
    pub import_jobs: Arc<crate::activity::import_exec::ImportJobs>,
    /// Lien d'invitation du bot (ajout d'un serveur à l'import). `None` en test.
    pub bot_invite_url: Option<String>,
    /// Envois de musique en cours (un par univers).
    pub music_uploads: Arc<crate::activity::music_api::MusicUploads>,
}

impl AppState {
    pub fn new(discord: Arc<dyn DiscordGateway>, session_ttl: Duration) -> Self {
        Self {
            sessions: Arc::new(SessionStore::new(session_ttl)),
            discord,
            auth_limiter: Arc::new(RateLimiter::new(10, 10.0 / 60.0)),
            auth_source_limiter: Arc::new(RateLimiter::new(120, 5.0)),
            auth_global_limiter: Arc::new(RateLimiter::new(300, 10.0)),
            known_instances: Arc::default(),
            api_limiter: Arc::new(RateLimiter::new(20, 5.0)),
            write_limiter: Arc::new(RateLimiter::new(3, 1.0)),
            actions_in_flight: Arc::default(),
            bot_http: None,
            hub: crate::activity::events::Hub::new(),
            images: Arc::default(),
            import_drafts: Arc::default(),
            import_jobs: Arc::default(),
            bot_invite_url: None,
            music_uploads: Arc::default(),
        }
    }

    pub fn with_client_id(mut self, client_id: u64) -> Self {
        self.bot_invite_url = Some(bot_invite_url(client_id));
        self
    }

    pub fn with_bot_http(mut self, http: Arc<serenity::all::Http>) -> Self {
        self.bot_http = Some(http);
        self
    }
}

/// Lien d'invitation du bot sur un serveur : commandes et permission Administrateur (le bot
/// donne lui-même cette permission au rôle admin de l'installation, il doit donc l'avoir).
pub fn bot_invite_url(client_id: u64) -> String {
    format!("https://discord.com/oauth2/authorize?client_id={client_id}&scope=bot%20applications.commands&permissions=8")
}

const MAX_LOGGED_PATH: usize = 160;

/// Refus journalisés : 60 d'affilée puis un par seconde, par origine.
fn refusals_logged() -> &'static RateLimiter {
    static L: std::sync::LazyLock<RateLimiter> = std::sync::LazyLock::new(|| RateLimiter::new(60, 1.0));
    &L
}

/// Journalise chaque réponse en erreur de l'API (méthode, chemin, statut). Sans elle, les refus
/// d'axum (corps JSON invalide, en-tête manquant…) et les erreurs sans `tracing` passent inaperçus :
/// le front les affiche alors comme `activity__internal_error`.
/// Une demande qui écrit va au bout même si le joueur coupe la connexion : ni ses effets ni sa mise en
/// file ne se perdent en route (audit n°7, V3). Une lecture coupée s'arrête, elle.
async fn finish_writes(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if req.method().is_safe() {
        return next.run(req).await;
    }
    tokio::spawn(next.run(req)).await.unwrap_or_else(|e| {
        tracing::error!(error = %e, "activity : demande interrompue");
        ApiError::internal().into_response()
    })
}

async fn log_api_errors(source: ClientSource, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = req.method().clone();
    // Chemin coupé et débit borné par origine : un anonyme ne remplit pas le journal (audit n°5, A5).
    let path: String = req.uri().path().chars().take(MAX_LOGGED_PATH).collect();
    let started = std::time::Instant::now();
    let res = next.run(req).await;
    let status = res.status();
    crate::metrics::counters::request(status.as_u16(), started.elapsed());
    if status.is_server_error() {
        tracing::error!(%method, %path, %status, "activity: réponse en erreur");
    } else if status.is_client_error() && status != StatusCode::UNAUTHORIZED && refusals_logged().check(&source.0).is_ok() {
        tracing::warn!(%method, %path, %status, "activity: requête refusée");
    }
    res
}

pub fn now_secs() -> u64 { chrono::Utc::now().timestamp().max(0) as u64 }

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/auth/token", post(auth_token))
        .route("/me", get(me))
        .route("/me/session", get(me_session))
        .route("/me/character", get(me_character))
        .route("/map", get(map))
        .route("/map/background", get(map_background))
        .route("/me/travel", get(me_travel))
        .route("/me/channel", get(me_channel))
        .route("/me/travel/start", post(travel_start))
        .route("/me/travel/attempt", post(travel_attempt))
        .route("/me/travel/stop", post(travel_stop))
        .route("/me/travel/join", post(travel_join))
        .route("/me/travel/leave", post(travel_leave))
        .route("/me/travel/invite", post(travel_invite))
        .route("/me/travel/invite/accept", post(travel_invite_accept))
        .route("/me/travel/invite/decline", post(travel_invite_decline))
        .route("/me/inventory", get(me_inventory))
        .route("/me/recipes", get(me_recipes))
        .route("/me/inventory/use", post(inventory_use))
        .route("/me/inventory/apply", post(inventory_apply))
        .route("/me/item-targets", get(item_targets))
        .route("/me/salons", get(my_salons))
        .route("/me/craft", get(me_craft))
        .route("/me/craft/start", post(craft_start))
        .route("/me/craft/stop", post(craft_stop))
        .route("/me/farm", get(me_farm))
        .route("/me/farm/start", post(farm_start))
        .route("/me/farm/stop", post(farm_stop))
        .route("/ws", get(ws_upgrade))
        .route("/i18n/{locale}", get(i18n))
        .fallback(|| async { ApiError::not_found("activity__route_not_found") });

    // Limite de 64 Kio partout, sauf l'envoi d'une carte Azgaar (32 Mio, route dédiée).
    let (admin, upload) = crate::activity::admin_import::routes();
    // Musique : envoi d'un fichier audio (200 Mio, route dédiée).
    let (music, music_upload) = crate::activity::music_api::routes();
    let api = api
        .merge(admin)
        .merge(crate::activity::import_exec::routes())
        .merge(crate::activity::render_refresh::routes())
        .merge(crate::activity::universe_settings::routes())
        .merge(crate::activity::map_source::routes())
        .merge(crate::activity::map_edit::routes())
        .merge(music)
        .merge(crate::activity::admin_panel::routes())
        .merge(crate::activity::character_review::routes())
        .merge(crate::activity::audit_api::routes())
        .merge(crate::activity::dashboard_api::routes())
        .merge(crate::activity::away::routes())
        .merge(crate::activity::place_admin::routes())
        .merge(crate::activity::road_admin::routes())
        .merge(crate::activity::spectator::routes())
        .merge(crate::activity::trade_api::routes())
        .merge(crate::activity::theft_api::routes())
        .merge(crate::activity::shop_api::routes())
        .merge(crate::activity::shuttle_api::routes())
        .merge(crate::activity::property_api::routes())
        .merge(crate::activity::stats_api::routes())
        .merge(crate::activity::client_errors::routes())
        // Droits d'administration vérifiés avant de lire le corps (audit n°10, H1).
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), crate::activity::admin_gate::gate))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn(finish_writes))
        // Grands envois : droits vérifiés avant la lecture du corps (audit n°3, A3).
        .merge(
            upload
                .layer(RequestBodyLimitLayer::new(crate::activity::admin_import::MAX_MAP_BYTES))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), import_gate)),
        )
        .merge(
            music_upload
                .layer(RequestBodyLimitLayer::new(crate::activity::music_api::MAX_UPLOAD_BODY))
                .route_layer(axum::middleware::from_fn_with_state(state.clone(), crate::activity::music_api::upload_gate)),
        );
    Router::new()
        .nest("/api", api.layer(axum::middleware::from_fn(log_api_errors)).layer(api_compression()))
        .layer(SetResponseHeaderLayer::if_not_present(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::if_not_present(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
        .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
        .with_state(state)
}

/// Corps dont la taille connue d'avance dépasse `max` : refusé sans rien vérifier d'autre.
pub(crate) fn too_large(body: &axum::body::Body, max: usize) -> bool {
    axum::body::HttpBody::size_hint(body).lower() > max as u64
}

/// Corps d'import gardés en mémoire : 256 Mio en tout, un fichier par compte et par serveur.
fn import_bodies() -> &'static crate::activity::uploads::Pool {
    static P: std::sync::LazyLock<crate::activity::uploads::Pool> =
        std::sync::LazyLock::new(|| crate::activity::uploads::Pool::new(256 * 1024 * 1024, crate::activity::admin_import::MAX_MAP_BYTES, "activity__import_busy"));
    &P
}

/// Envois d'import (carte, fichier d'univers ; 32 Mio) : session et droits d'import vérifiés
/// **avant** la lecture du corps (audit n°3, A3). Le gestionnaire les revérifie (Discord en cache).
async fn import_gate(State(state): State<AppState>, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let (mut parts, body) = req.into_parts();
    if too_large(&body, crate::activity::admin_import::MAX_MAP_BYTES) {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large").into_response();
    }
    let checked = async {
        let Authed(s) = Authed::from_request_parts(&mut parts, &state).await?;
        crate::activity::admin_import::require_importer(&state, &s).await?;
        // Un envoi à la fois par compte, une part par serveur, un plafond commun (audit n°5, M1).
        import_bodies().read(body, crate::activity::uploads::announced(&parts.headers), crate::activity::admin_import::MAX_MAP_BYTES, s.user_id, s.guild_id).await
    };
    match checked.await {
        // La place est rendue à la fin du traitement.
        Ok((bytes, _lease)) => next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes))).await,
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------------------
// Validation des entrées
// ---------------------------------------------------------------------------

/// Code OAuth2 Discord : alphanumérique (+ `-_`), 1..=128 caractères.
pub fn valid_code(code: &str) -> bool {
    (1..=128).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Identifiant d'instance d'activité (ex. `i-1234567890-gc-…`).
pub fn valid_instance_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

// ---------------------------------------------------------------------------
// Extracteur de session
// ---------------------------------------------------------------------------

pub struct Authed(pub Session);

pub(crate) fn bearer(parts: &Parts) -> Option<&str> {
    parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let token = bearer(parts).ok_or_else(ApiError::unauthorized)?;
        let session = state.sessions.get(token).ok_or_else(ApiError::unauthorized)?;
        state.api_limiter.check(&format!("user:{}", session.user_id)).map_err(ApiError::too_many)?;
        // Rôles changés depuis : un modérateur révoqué perd aussi la lecture (audit n°8, F11).
        let session = match session.recheck {
            Some(asked) => recheck_access(state, token, &session, asked).await.ok_or_else(ApiError::unauthorized)?,
            None => session,
        };
        // Joueur banni : seules sa session, sa fiche, ses données et la suppression du personnage.
        if let Some(universe_id) = session.universe_id {
            let path = parts.extensions.get::<axum::extract::OriginalUri>().map_or_else(|| parts.uri.path().to_string(), |u| u.path().to_string());
            if !crate::characters::ban::open_path(&path) && crate::characters::ban::active(universe_id, session.user_id).is_some() {
                return Err(ApiError::forbidden("ban__active"));
            }
        }
        crate::metrics::counters::seen(session.user_id, Some(session.guild_id));
        Ok(Authed(session))
    }
}

// ---------------------------------------------------------------------------
// POST /api/auth/token
// ---------------------------------------------------------------------------

/// Instances d'activité où une connexion a réussi pendant la durée d'une session : les joueurs
/// qui les rejoignent ne dépendent pas du plafond global des connexions (audit n°3, A4).
#[derive(Default)]
pub struct KnownInstances(std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>);

/// Instances retenues au plus.
const MAX_KNOWN_INSTANCES: usize = 50_000;

impl KnownInstances {
    pub fn contains(&self, instance_id: &str) -> bool {
        let map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        map.get(instance_id).is_some_and(|until| *until > std::time::Instant::now())
    }

    pub fn insert(&self, instance_id: &str, ttl: Duration) {
        let now = std::time::Instant::now();
        let mut map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_KNOWN_INSTANCES {
            map.retain(|_, until| *until > now);
        }
        if map.len() < MAX_KNOWN_INSTANCES || map.contains_key(instance_id) {
            map.insert(instance_id.to_string(), now + ttl);
        }
    }
}

/// Origine d'une requête, pour le plafond des connexions : la dernière adresse de
/// `X-Forwarded-For` (celle qu'ajoute notre reverse proxy, que le client ne choisit pas), sinon
/// l'adresse de la connexion. Derrière le proxy de Discord, plusieurs joueurs partagent la même :
/// le plafond par origine reste donc large.
pub struct ClientSource(pub String);

impl<S: Send + Sync> FromRequestParts<S> for ClientSource {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let forwarded = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .rfind(|v| !v.is_empty())
            .and_then(|v| v.parse::<std::net::IpAddr>().ok());
        let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
        Ok(ClientSource(forwarded.or(peer).map_or_else(|| "unknown".to_string(), |ip| ip.to_string())))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenRequest {
    code: String,
    instance_id: String,
    /// Langue du client Discord (`userSettingsGetLocale`), facultative.
    #[serde(default)]
    locale: Option<String>,
}

/// Langue des messages produits pour ce joueur : `fr` par défaut, `en-US` pour toute variante
/// d'anglais (le bot n'a que ces deux fichiers de traduction).
pub fn normalize_locale(locale: Option<&str>) -> &'static str {
    match locale {
        Some(l) if l.len() <= 16 && l.to_ascii_lowercase().starts_with("en") => "en-US",
        _ => "fr",
    }
}

fn map_discord(e: DiscordError) -> ApiError {
    match e {
        DiscordError::Rejected => {
            tracing::warn!("activity: code ou jeton refusé par Discord");
            ApiError::unauthorized()
        }
        DiscordError::Upstream(msg) => {
            tracing::warn!(%msg, "activity: erreur Discord");
            ApiError::upstream()
        }
    }
}

/// Droits d'un membre du serveur, lus par le bot ; refusé s'il n'en est plus membre.
async fn member_access(state: &AppState, guild_id: u64, user_id: u64, server: Option<&crate::database::server::Server>) -> ApiResult<AccessLevel> {
    let member = state.discord.member(guild_id, user_id).await.map_err(map_discord)?.ok_or_else(|| ApiError::forbidden("activity__not_a_member"))?;
    Ok(compute_access(&AccessInput {
        user_id,
        guild_owner_id: member.guild_owner_id,
        member_roles: &member.roles,
        guild_roles: &member.guild_roles,
        guild_id,
        admin_role_id: server.and_then(|s| s.admin_role_id).map(|i| i.id),
        moderator_role_id: server.and_then(|s| s.moderator_role_id).map(|i| i.id),
    }))
}

/// Garde la session en base (rien en test, sans bot).
async fn keep_session(state: &AppState, token: &str, s: &Session) -> mongodb::error::Result<()> {
    if state.bot_http.is_none() {
        return Ok(());
    }
    crate::database::activity_sessions::save(token, s).await
}

/// Session d'un joueur toujours connecté et bientôt expirée : présence dans l'activité et droits
/// revérifiés auprès de Discord, puis prolongée. `None` : elle expirera.
async fn extend_session(state: &AppState, token: &str, s: &Session) -> Option<Session> {
    let instance = state.discord.activity_instance(&s.instance_id).await.ok()?;
    if !instance.users.contains(&s.user_id) || instance.location.as_ref().and_then(|l| l.guild_id) != Some(s.guild_id) {
        return None;
    }
    let server = crate::database::server::get_server_by_id(s.guild_id).await.ok()?;
    let access = member_access(state, s.guild_id, s.user_id, server.as_ref()).await.ok()?;
    let extended = state.sessions.extend(token, access)?;
    if let Err(e) = keep_session(state, token, &extended).await {
        tracing::warn!(error = %e, "activity: session non gardée en base");
    }
    Some(extended)
}

async fn auth_token(State(state): State<AppState>, source: ClientSource, body: Result<Json<TokenRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Response> {
    let Json(req) = body.map_err(|r| {
        if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large")
        } else {
            ApiError::bad_request("activity__invalid_request")
        }
    })?;
    if !valid_code(&req.code) || !valid_instance_id(&req.instance_id) {
        return Err(ApiError::bad_request("activity__invalid_request"));
    }
    state.auth_limiter.check(&format!("instance:{}", req.instance_id)).map_err(ApiError::too_many)?;
    // Audit n°3, A4 : avant, des codes bidons d'un seul poste, sur des instances inventées,
    // vidaient le plafond global et plus personne ne pouvait ouvrir l'activité. Désormais une
    // instance où quelqu'un est déjà connecté passe toujours (seule sa limite propre compte) ; les
    // autres paient d'abord le plafond de leur origine, puis le plafond global.
    if !state.known_instances.contains(&req.instance_id) {
        state.auth_source_limiter.check(&format!("source:{}", source.0)).map_err(ApiError::too_many)?;
        state.auth_global_limiter.check("global").map_err(ApiError::too_many)?;
    }

    // 1. Échange du code (client secret côté serveur uniquement).
    let grant = state.discord.exchange_code(&req.code).await.map_err(map_discord)?;
    if !grant.scope.split_whitespace().any(|s| s == "identify") {
        return Err(ApiError::forbidden("activity__missing_scope"));
    }
    // 2. Identité réelle de l'utilisateur.
    let user = state.discord.current_user(&grant.access_token).await.map_err(map_discord)?;
    // 3. L'instance existe, l'utilisateur y participe, et elle est dans une guilde.
    let instance = state.discord.activity_instance(&req.instance_id).await.map_err(map_discord)?;
    if !instance.users.contains(&user.id) {
        return Err(ApiError::forbidden("activity__not_in_instance"));
    }
    let guild_id = instance.location.as_ref().and_then(|l| l.guild_id).ok_or_else(|| ApiError::forbidden("activity__guild_only"))?;
    // 4. Guilde → serveur VerseEngine → univers. Un serveur sans univers est accepté (I2) : seul
    //    un administrateur du serveur pourra y importer ou générer une carte.
    let server = crate::database::server::get_server_by_id(guild_id).await?;
    let universe = match &server {
        Some(server) => Some(
            crate::database::universe::get_universe_by_id(server.universe_id)
                .await?
                .ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?,
        ),
        None => None,
    };
    // 5. Appartenance et droits, lus par le bot.
    let access = member_access(&state, guild_id, user.id, server.as_ref()).await?;
    if universe.is_none() && access < AccessLevel::Admin {
        return Err(ApiError::not_found("activity__server_not_linked"));
    }

    let session_token = state.sessions.create(Session {
        user_id: user.id,
        username: user.global_name.clone().unwrap_or_else(|| user.username.clone()),
        guild_id,
        universe_id: universe.as_ref().map(|u| u.universe_id),
        instance_id: req.instance_id.clone(),
        locale: normalize_locale(req.locale.as_deref()),
        access,
        recheck: None,
        expires_at: std::time::Instant::now(),
    });
    state.known_instances.insert(&req.instance_id, state.sessions.ttl());
    // Gardée en base : un redémarrage du bot ne déconnecte pas le joueur.
    if let Some(s) = state.sessions.get(&session_token) {
        if let Err(e) = keep_session(&state, &session_token, &s).await {
            tracing::warn!(error = %e, "activity: session non gardée en base");
        }
    }
    tracing::info!(user = user.id, guild = guild_id, ?access, "activity: session ouverte");
    // I1 : import et génération réservés au créateur de l'univers et aux administrateurs.
    let can_import = crate::activity::admin_import::may_import(access, universe.as_ref(), user.id);
    let universe_creator = universe.as_ref().is_some_and(|u| u.creator_id == user.id);
    let ban = universe.as_ref().and_then(|u| crate::characters::ban::view(u.universe_id, user.id));
    let universe_fog = universe.as_ref().is_some_and(|u| u.fog_enabled);

    Ok(Json(json!({
        "access_token": grant.access_token,
        "session_token": session_token,
        "expires_in": state.sessions.ttl().as_secs(),
        "user": UserDto { id: user.id.to_string(), username: user.username, global_name: user.global_name, avatar: user.avatar },
        "guild_id": guild_id.to_string(),
        "universe_clock": universe.as_ref().map(universe_clock).unwrap_or(serde_json::Value::Null),
        "weather": universe.as_ref().map(|u| crate::weather::activity_json(u, now_secs())).unwrap_or(serde_json::Value::Null),
        "universe": universe.map(|u| UniverseDto { id: u.universe_id.to_hex(), name: u.name }),
        "can_import": can_import,
        "is_creator": universe_creator,
        "fog_enabled": universe_fog,
        "access": access,
        "admin_mode_available": access.can_use_admin_mode(),
        "ban": ban,
        "server_time": now_secs(),
    }))
    .into_response())
}

// ---------------------------------------------------------------------------
// GET /api/me
// ---------------------------------------------------------------------------

/// Paramètres de l'horloge de l'univers ; le client calcule l'heure avec la même formule que
/// `/universe_time` (`universe::time::time_of_day`). `null` si le temps est à l'arrêt.
pub fn universe_clock(universe: &crate::database::universe::Universe) -> serde_json::Value {
    match crate::universe::time::universe_time_params(universe) {
        Some((origin, phase)) => json!({ "origin": origin, "phase_duration_secs": phase }),
        None => serde_json::Value::Null,
    }
}

async fn me(Authed(s): Authed) -> Json<serde_json::Value> {
    Json(json!({
        "user_id": s.user_id.to_string(),
        "username": s.username,
        "guild_id": s.guild_id.to_string(),
        "universe_id": s.universe_id.map(|u| u.to_hex()),
        "access": s.access,
        "admin_mode_available": s.access.can_use_admin_mode(),
        "server_time": now_secs(),
    }))
}

/// Informations de session à jour, mêmes champs que `/auth/token` sans les jetons.
///
/// Sert après un import : le serveur a relié la session à son nouvel univers
/// (`Sessions::link_universe`), le client n'a qu'à relire ceci. Refaire l'authentification
/// relancerait la poignée de main du SDK Discord, qui n'a lieu qu'une fois par page.
async fn me_session(Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let universe = match s.universe_id {
        Some(id) => crate::database::universe::get_universe_by_id(id).await?,
        None => None,
    };
    let can_import = crate::activity::admin_import::may_import(s.access, universe.as_ref(), s.user_id);
    let is_creator = universe.as_ref().is_some_and(|u| u.creator_id == s.user_id);
    let fog_enabled = universe.as_ref().is_some_and(|u| u.fog_enabled);
    Ok(Json(json!({
        "guild_id": s.guild_id.to_string(),
        "universe_clock": universe.as_ref().map(universe_clock).unwrap_or(serde_json::Value::Null),
        "weather": universe.as_ref().map(|u| crate::weather::activity_json(u, now_secs())).unwrap_or(serde_json::Value::Null),
        "universe": universe.map(|u| UniverseDto { id: u.universe_id.to_hex(), name: u.name }),
        "can_import": can_import,
        "is_creator": is_creator,
        "fog_enabled": fog_enabled,
        "access": s.access,
        "admin_mode_available": s.access.can_use_admin_mode(),
        "ban": s.universe_id.and_then(|u| crate::characters::ban::view(u, s.user_id)),
        "server_time": now_secs(),
    })))
}

// ---------------------------------------------------------------------------
// GET /api/me/character
// ---------------------------------------------------------------------------

async fn me_character(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<CharacterDto>> {
    Ok(Json(character_dto(&state, s.universe()?, s.user_id).await?))
}

/// Fiche d'un personnage, telle que son joueur la voit (statistiques visibles résolues, effets,
/// position). Aussi montrée aux modérateurs (fenêtre « Joueurs »).
pub(crate) async fn character_dto(state: &AppState, universe_id: mongodb::bson::oid::ObjectId, user_id: u64) -> ApiResult<CharacterDto> {
    use crate::database::characters::get_character_by_user_id;
    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or_else(|| ApiError::not_found("activity__no_character"))?;
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?;
    let all_stats: Vec<Stat> = universe.get_stats().await?.try_collect().await?;
    let hidden: Vec<(mongodb::bson::oid::ObjectId, String)> = all_stats.iter().filter(|st| st.hidden).map(|st| (st._id, st.name.clone())).collect();
    // Cachée ou non, la vitesse sert au calcul des temps de trajet (pas affichée si cachée).
    let speed_stat = all_stats.iter().find(|st| st.name == SPEED_STAT && st.hidden).cloned();
    let universe_stats = crate::database::stats::visible(all_stats);
    let group = character.clone().get_player_move().await?;

    // Statistiques résolues avec la même fonction que le bot (`Stat::resolve`).
    let space_id = group.as_ref().map(|g| g.actual_space_id).unwrap_or(0);
    let resolved = join_all(universe_stats.iter().map(|st| {
        let st = st.clone();
        async move {
            let r = st.clone().resolve_detailed(space_id, user_id).await.ok();
            (st, r)
        }
    }))
    .await;
    let mut speed = match speed_stat {
        Some(st) => st.resolve(space_id, user_id).await.ok().map(|(v, _)| v.as_f64()),
        None => None,
    };
    let stats = resolved
        .into_iter()
        .filter_map(|(st, r)| {
            let r = r?;
            if st.name == SPEED_STAT { speed = Some(r.value.as_f64()); }
            Some(StatDto {
                id: st._id.to_hex(),
                name: st.name.clone(),
                value: stat_value_json(&r.value),
                base: stat_value_json(&r.base),
                effects: r.modifiers.iter().map(|m| StatusDto::from_modifier(&st.name, m)).collect(),
            })
        })
        .collect();

    let statuses = character
        .stats
        .iter()
        .filter(|st| !hidden.iter().any(|(id, name)| *id == st._id || *name == st.name))
        .flat_map(|st| st.modifiers.iter().filter(|m| m.is_active() && !hidden.iter().any(|(id, _)| *id == m.stat_id)).map(move |m| StatusDto::from_modifier(&st.name, m)))
        .collect();

    let now = now_secs();
    let (location, travel, group_members) = group_state(universe_id, group.as_ref(), now).await?;
    let image_url = match (&character.image, &state.bot_http) {
        (Some(image), Some(http)) => state.images.resolve(http, image).await,
        _ => None,
    };

    Ok(CharacterDto {
        id: character._id.to_hex(),
        name: character.name,
        description: character.description,
        image_url,
        speed,
        stats,
        statuses,
        location,
        travel,
        group_members,
        server_time: now,
    })
}

/// Position, voyage et membres du groupe d'un joueur.
pub(crate) async fn group_state(universe_id: mongodb::bson::oid::ObjectId, group: Option<&TravelGroup>, now: u64) -> ApiResult<(Option<LocationDto>, Option<TravelView>, Vec<String>)> {
    let Some(g) = group else { return Ok((None, None, vec![])) };
    let (location, road_distance) = match g.actual_space_type {
        SpaceType::Place => {
            let place = crate::database::places::get_place_by_category_id(universe_id, g.actual_space_id).await?;
            (LocationDto { kind: "place", id: g.actual_space_id.to_string(), name: place.map(|p| p.name), source_id: None, destination_id: None, destination_name: None }, None)
        }
        SpaceType::Road => {
            let road = crate::database::road::get_road_by_channel_id(universe_id, g.actual_space_id).await?;
            let dest_name = match g.destination_id {
                Some(d) => crate::database::places::get_place_by_category_id(universe_id, d).await?.map(|p| p.name),
                None => None,
            };
            let dist = road.as_ref().map(|r| r.distance as f64);
            (
                LocationDto {
                    kind: "road",
                    id: g.actual_space_id.to_string(),
                    name: road.map(|r| r.road_name),
                    source_id: g.source_id.map(|d| d.to_string()),
                    destination_id: g.destination_id.map(|d| d.to_string()),
                    destination_name: dest_name,
                },
                dist,
            )
        }
    };
    // À bord d'une navette, le groupe roule sans être « en voyage ».
    let aboard = g.actual_space_type == SpaceType::Road && !g.is_in_move && crate::database::shuttles::ride_of_group(universe_id, g._id).await?.is_some();
    Ok((Some(location), Some(travel_view(g, road_distance, aboard, now)), g.members.iter().map(u64::to_string).collect()))
}

// ---------------------------------------------------------------------------
// GET /api/map : carte filtrée côté serveur (routes secrètes, lieux cachés).
// ---------------------------------------------------------------------------

/// `?view=admin` : vue du mode admin (toute la carte), prise en compte seulement si la session y a
/// droit (`can_use_admin_mode`). Sans elle, un modérateur ou un administrateur voit la carte comme
/// un joueur, brouillard compris.
#[derive(Deserialize, Default)]
pub struct MapQuery {
    #[serde(default)]
    view: Option<String>,
}

impl MapQuery {
    fn admin(&self) -> bool { self.view.as_deref() == Some("admin") }
    fn spectator(&self) -> bool { self.view.as_deref() == Some("spectator") }
    /// Vue spectateur (accordée seulement à une session sans personnage, voir `spectator_view`).
    pub fn spectator_query() -> Self { Self { view: Some("spectator".into()) } }
}

/// Vue spectateur accordée ? Demandée, et session sans personnage (ou ayant droit au mode admin).
async fn spectator_view(s: &Session, q: &MapQuery) -> ApiResult<bool> {
    Ok(q.spectator() && (s.access.can_use_admin_mode() || crate::activity::spectator::is_spectator(s).await?))
}

/// Compression gzip des réponses de l'API (carte vectorielle : ~350 Ko → ~140 Ko). Jamais pour
/// l'audio (lu par plages : la compression casserait `Content-Range`) ni les images.
fn api_compression() -> tower_http::compression::CompressionLayer<impl tower_http::compression::Predicate + Clone> {
    use tower_http::compression::predicate::{NotForContentType, Predicate as _};
    use tower_http::compression::{CompressionLayer, DefaultPredicate};
    CompressionLayer::new().compress_when(DefaultPredicate::new().and(NotForContentType::const_new("audio/")))
}

/// Fils pour les calculs de carte (placement, carte d'un joueur, brouillard), communs à tous les univers.
fn map_permits() -> &'static Arc<tokio::sync::Semaphore> {
    static S: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    S.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get() / 2).max(2))))
}

/// Premier calcul des contours d'une carte : une file à part. Des cartes piégées, longues à calculer,
/// n'y retardent que d'autres premiers calculs, jamais les cartes déjà prêtes (audit n°5, C1). Chaque
/// créateur d'univers y a sa part : celui qui a le moins calculé passe d'abord (audit n°7, P1).
static CONTOURS: std::sync::LazyLock<FairQueue> = std::sync::LazyLock::new(|| FairQueue::new(quarter_of_cores()));
/// File des cartes longues à calculer : elles ne retardent qu'elles-mêmes (audit n°6, C1n).
static LONG_CONTOURS: std::sync::LazyLock<FairQueue> = std::sync::LazyLock::new(|| FairQueue::new(1));

fn quarter_of_cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get() / 4).max(1)
}

/// Temps accordé dans la file commune : une carte honnête en demande une fraction.
const QUICK_CONTOURS: Duration = Duration::from_millis(300);
/// Durée pendant laquelle un univers dont la carte a dépassé ce temps passe tout de suite par la
/// file des cartes longues.
const LONG_CONTOURS_KEPT: Duration = Duration::from_secs(1800);

/// Univers dont une carte vient de dépasser [`QUICK_CONTOURS`].
fn long_contours() -> std::sync::MutexGuard<'static, std::collections::HashMap<mongodb::bson::oid::ObjectId, std::time::Instant>> {
    static U: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<mongodb::bson::oid::ObjectId, std::time::Instant>>> = std::sync::LazyLock::new(Default::default);
    let mut all = U.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|_, since| since.elapsed() < LONG_CONTOURS_KEPT);
    all
}

/// Calcule `f(budget)` dans la file commune, en temps court ; `None` (pas fini) : recommencé avec
/// `full` dans la file des cartes longues, où cet univers reste un moment.
///
/// `owner` : créateur de l'univers, dont ces calculs entament la part.
async fn quick_then_long<T: Send + 'static>(universe_id: mongodb::bson::oid::ObjectId, owner: u64, full: Duration, f: impl Fn(Duration) -> Option<T> + Clone + Send + 'static) -> ApiResult<Option<T>> {
    let known_long = long_contours().contains_key(&universe_id);
    if !known_long {
        let quick = f.clone();
        if let Some(done) = contour_work(&CONTOURS, universe_id, owner, move || quick(QUICK_CONTOURS)).await? {
            return Ok(Some(done));
        }
        long_contours().insert(universe_id, std::time::Instant::now());
    }
    contour_work(&LONG_CONTOURS, universe_id, owner, move || f(full)).await
}

async fn contour_work<T: Send + 'static>(queue: &'static FairQueue, universe_id: mongodb::bson::oid::ObjectId, owner: u64, f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    let universe = universe_map_lock(universe_id).lock_owned().await;
    let turn = queue.turn(owner).await;
    off_thread((universe, turn), f).await
}

/// Prépare les contours de `map` s'ils ne le sont pas encore, puis rend la carte.
async fn with_contours(universe_id: mongodb::bson::oid::ObjectId, map: crate::database::universe_maps::UniverseMap) -> ApiResult<crate::database::universe_maps::UniverseMap> {
    use crate::activity::map::vector;
    if map.style.as_ref().is_none_or(|s| s.pack.is_none()) || vector::is_ready(map.id, map.updated_at) {
        return Ok(map);
    }
    let owner = crate::database::universe::get_universe_by_id(universe_id).await?.map_or(0, |u| u.creator_id);
    let map = Arc::new(map);
    let shared = map.clone();
    quick_then_long(universe_id, owner, vector::SOURCE_BUDGET, move |budget| match shared.style.as_ref().and_then(|s| s.pack.as_ref()) {
        Some(pack) => vector::prepare(shared.id, shared.updated_at, pack, owner, budget).then_some(()),
        None => Some(()),
    })
    .await?;
    Ok(Arc::unwrap_or_clone(map))
}

/// Un seul calcul de carte à la fois par univers.
fn universe_map_lock(universe_id: mongodb::bson::oid::ObjectId) -> Arc<tokio::sync::Mutex<()>> {
    static L: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<mongodb::bson::oid::ObjectId, Arc<tokio::sync::Mutex<()>>>>> = std::sync::OnceLock::new();
    let mut locks = L.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    if locks.len() > 1024 {
        locks.retain(|_, l| Arc::strong_count(l) > 1);
    }
    locks.entry(universe_id).or_default().clone()
}

/// Calcul de carte hors des fils de l'exécuteur async (communs à Discord, à la base et au web),
/// sous deux plafonds : un calcul à la fois par univers, et au plus la moitié des cœurs pour tous.
/// Un univers ne peut donc pas occuper tous les fils, ni ceux de l'exécuteur (audit n°3, M1).
pub(crate) async fn map_work<T: Send + 'static>(universe_id: mongodb::bson::oid::ObjectId, f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    work_in(map_permits(), universe_id, f).await
}

async fn work_in<T: Send + 'static>(places: &Arc<tokio::sync::Semaphore>, universe_id: mongodb::bson::oid::ObjectId, f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    let lock = universe_map_lock(universe_id);
    let universe = lock.lock_owned().await;
    let permit = places.clone().acquire_owned().await.map_err(|_| ApiError::internal())?;
    off_thread((universe, permit), f).await
}

/// Places (`places`) gardées jusqu'à la fin du calcul, même si le joueur est parti (audit n°5, C1).
async fn off_thread<T: Send + 'static>(places: impl Send + 'static, f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(move || {
        let _places = places;
        f()
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "activity: échec du calcul de la carte");
        ApiError::internal()
    })
}

pub(crate) async fn map(Authed(s): Authed, axum::extract::Query(q): axum::extract::Query<MapQuery>) -> ApiResult<Json<MapDto>> {
    use crate::database::places::{get_places_by_universe_id, Place};
    use crate::database::road::{get_roads_by_universe, Road};
    use crate::database::universe_maps::{get_universe_map, save_universe_map};

    let universe_id = s.universe()?;
    let places: Vec<Place> = get_places_by_universe_id(universe_id).await?.try_collect().await?;
    let roads: Vec<Road> = get_roads_by_universe(universe_id).await?.try_collect().await?;
    let hash = graph_hash(&places, &roads);
    let stored = get_universe_map(universe_id).await?;
    let universe_map = match stored {
        Some(m) if !needs_layout(Some(&m), &hash) => m,
        _ => {
            // Calcul O(n²) : hors des threads de l'exécuteur async.
            let (p, r, now) = (places.clone(), roads.clone(), now_secs());
            let computed = map_work(universe_id, move || computed_map(universe_id, &p, &r, now)).await?;
            save_universe_map(&computed).await?;
            computed
        }
    };
    let universe_map = with_contours(universe_id, universe_map).await?;

    // Spectateur : toute la carte, sauf les routes secrètes ; pas de brouillard.
    if spectator_view(&s, &q).await? {
        let visible: HashSet<u64> = roads.iter().filter(|r| !r.secret).map(|r| r.channel_id).collect();
        let always: Vec<u64> = places.iter().map(|p| p.category_id).collect();
        let now = now_secs();
        let mut dto = map_work(universe_id, move || build_map_dto(&universe_map, &places, &roads, &visible, &always, now)).await?;
        if let Some(b) = dto.background.as_mut() {
            b.url.push_str("&view=spectator");
        }
        return Ok(Json(dto));
    }
    let group = get_group_of_user(universe_id, s.user_id).await?;
    let known = crate::database::known_roads::known_road_ids(universe_id, s.user_id).await?;
    let current_road = group.as_ref().filter(|g| g.actual_space_type == SpaceType::Road).map(|g| g.actual_space_id);
    let visible: HashSet<u64> =
        roads.iter().filter(|r| road_is_visible(r, &known, current_road)).map(|r| r.channel_id).collect();
    let always: Vec<u64> = group
        .iter()
        .flat_map(|g| {
            let here = (g.actual_space_type == SpaceType::Place).then_some(g.actual_space_id);
            [here, g.source_id, g.destination_id]
        })
        .flatten()
        .collect();
    // Brouillard (E8) : les joueurs ne reçoivent que ce qu'ils ont découvert.
    let fog = if fog_applies(&s, &q).await? {
        let discovery = crate::activity::fog::Discovery {
            here: group.as_ref().filter(|g| g.actual_space_type == SpaceType::Place).map(|g| g.actual_space_id),
            trip: group.as_ref().filter(|g| g.actual_space_type == SpaceType::Road).map(|g| [g.source_id, g.destination_id].into_iter().flatten().collect()).unwrap_or_default(),
            current_road,
            known_roads: known,
        };
        // Clé du cache : la carte enregistrée, le graphe, les routes visibles et les découvertes.
        let sorted = |set: &HashSet<u64>| {
            let mut v: Vec<u64> = set.iter().copied().collect();
            v.sort_unstable();
            v
        };
        let key = crate::activity::fog::cache_key((
            universe_map.id,
            universe_map.updated_at,
            &hash,
            sorted(&visible),
            &always,
            (discovery.here, &discovery.trip, discovery.current_road, sorted(&discovery.known_roads)),
        ));
        Some((key, discovery))
    } else {
        None
    };
    let (now, fogged) = (now_secs(), fog.is_some());
    let mut dto = map_work(universe_id, move || {
        let dto = build_map_dto(&universe_map, &places, &roads, &visible, &always, now);
        match fog {
            Some((key, discovery)) => crate::activity::fog::apply_fog_cached(universe_id, key, dto, &discovery),
            None => dto,
        }
    })
    .await?;
    // L'image de fond se demande dans la même vue que la carte.
    if q.admin() && !fogged {
        if let Some(b) = dto.background.as_mut() {
            b.url.push_str("&view=admin");
        }
    }
    Ok(Json(dto))
}

/// Le brouillard s'applique-t-il à cette requête ? Option de l'univers ; levé seulement en mode
/// admin pour une session qui y a droit (voir `fog::fog_applies`).
async fn fog_applies(s: &Session, q: &MapQuery) -> ApiResult<bool> {
    let enabled = crate::database::universe::get_universe_by_id(s.universe()?).await?.is_some_and(|u| u.fog_enabled);
    if enabled && spectator_view(s, q).await? {
        return Ok(false);
    }
    Ok(crate::activity::fog::fog_applies(enabled, s.access, q.admin()))
}

/// Image de fond (export Azgaar) de l'univers de la session.
///
/// Servie avec `Content-Security-Policy: sandbox` : même ouverte directement, elle ne peut rien
/// exécuter. Mise en cache côté client : l'URL change avec l'image (`?v=<empreinte>`).
async fn map_background(Authed(s): Authed, axum::extract::Query(q): axum::extract::Query<MapQuery>) -> ApiResult<Response> {
    // Sous brouillard, l'image entière dévoilerait la carte : jamais servie hors du mode admin.
    if fog_applies(&s, &q).await? {
        return Err(ApiError::not_found("activity__map_not_found"));
    }
    let background = crate::database::universe_maps::get_universe_map(s.universe()?)
        .await?
        .and_then(|m| m.background)
        .ok_or_else(|| ApiError::not_found("activity__map_not_found"))?;
    let bytes = crate::database::map_backgrounds::read_map_background(background.file_id).await?;
    let content_type = match background.content_type.as_str() {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => return Err(ApiError::internal()),
    };
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400, immutable"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    Ok(res)
}

// ---------------------------------------------------------------------------
// /api/me/travel* : mêmes services que les commandes slash (`travel::service`).
// ---------------------------------------------------------------------------

/// Vrai si `s` a la forme d'une clé Fluent (`domaine__message`).
pub fn is_fluent_key(s: &str) -> bool {
    match s.split_once("__") {
        Some((domain, rest)) => {
            let ok = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            ok(domain) && ok(rest) && s.len() <= 80
        }
        None => false,
    }
}

/// Erreur d'un service de jeu → réponse API. Une clé Fluent est renvoyée telle quelle (le client
/// affiche le même texte que la commande slash) ; tout autre message reste dans les logs.
pub fn service_error(e: &crate::discord::poise_structs::Error) -> ApiError {
    let message = e.to_string();
    if is_fluent_key(&message) {
        // `…_not_found`, `…_no_road_found` : ressource absente ; le reste : règle du jeu non respectée.
        let status = if message.ends_with("_found") { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT };
        ApiError::new(status, message)
    } else {
        tracing::error!(error = %message, "activity: erreur d'un service de jeu");
        ApiError::internal()
    }
}

/// Réserve le droit d'agir pour ce joueur jusqu'à la fin de l'action (libéré au `drop`).
pub(crate) struct ActionGuard {
    set: Arc<std::sync::Mutex<HashSet<u64>>>,
    user_id: u64,
}

impl ActionGuard {
    pub(crate) fn acquire(state: &AppState, user_id: u64) -> ApiResult<Self> {
        state.write_limiter.check(&format!("user:{user_id}")).map_err(ApiError::too_many)?;
        let mut set = state.actions_in_flight.lock().unwrap_or_else(|p| p.into_inner());
        if !set.insert(user_id) {
            return Err(ApiError::new(StatusCode::CONFLICT, "activity__action_in_progress"));
        }
        Ok(Self { set: state.actions_in_flight.clone(), user_id })
    }
}

impl Drop for ActionGuard {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.user_id);
    }
}

pub(crate) fn bot_http(state: &AppState) -> ApiResult<Arc<serenity::all::Http>> {
    state.bot_http.clone().ok_or_else(ApiError::upstream)
}

/// Corps JSON strict, avec les mêmes erreurs que `/api/auth/token`.
pub(crate) fn json_body<T>(body: Result<Json<T>, axum::extract::rejection::JsonRejection>) -> ApiResult<T> {
    body.map(|Json(v)| v).map_err(|r| {
        if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large")
        } else {
            ApiError::bad_request("activity__invalid_request")
        }
    })
}

/// Identifiant Discord transmis en chaîne : 1 à 20 chiffres, non nul.
pub fn parse_snowflake(s: &str) -> ApiResult<u64> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::bad_request("activity__invalid_request"));
    }
    s.parse::<u64>().ok().filter(|v| *v != 0).ok_or_else(|| ApiError::bad_request("activity__invalid_request"))
}

#[derive(Serialize)]
struct DestinationDto {
    id: String,
    name: String,
    distance_km: f64,
}

#[derive(Serialize)]
struct TravelStateDto {
    location: Option<LocationDto>,
    travel: Option<TravelView>,
    group_members: Vec<String>,
    /// Noms des membres du groupe (personnages), dans l'ordre de `group_members`.
    group_names: Vec<String>,
    destinations: Vec<DestinationDto>,
    /// Vitesse du groupe (km/h) : celle du membre le plus lent, effets compris.
    group_speed_kmh: Option<f64>,
    /// Vitesse cachée aux joueurs : `group_speed_kmh` sert aux calculs, pas à l'affichage.
    speed_hidden: bool,
    /// Groupes à la même position : on peut les rejoindre ou les inviter.
    nearby: Vec<NearbyGroupDto>,
    /// Invitations reçues, encore valides (« Créer un groupe » d'un autre joueur).
    invites: Vec<InviteDto>,
    /// Personnages au même endroit (son groupe et les groupes voisins), sans le joueur, par nom.
    present: Vec<PresentDto>,
    /// Fin du délai après une tentative de voyage sans chemin (secondes UNIX), s'il court.
    attempt_cooldown_until: Option<u64>,
    /// Moment où le joueur a découvert toute la carte disponible (brouillard), s'il l'a fait.
    map_completed_at: Option<u64>,
    /// Clé Fluent du résultat de l'action (réponses des POST uniquement).
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'static str>,
    server_time: u64,
}

#[derive(Serialize)]
struct MemberDto {
    user_id: String,
    name: String,
}

#[derive(Serialize)]
struct PresentDto {
    user_id: String,
    name: String,
    /// Avatar Discord, s'il en a un.
    avatar: Option<String>,
}

#[derive(Serialize)]
struct NearbyGroupDto {
    /// Chef du groupe : c'est lui qu'on rejoint (`/travel_join`).
    leader_id: String,
    members: Vec<MemberDto>,
    moving: bool,
}

#[derive(Serialize)]
struct InviteDto {
    from_user_id: String,
    from_name: String,
    expires_at: u64,
}

/// Vitesse actuelle d'un groupe : la plus petite de ses membres (même calcul que le voyage).
async fn group_speed(universe_id: mongodb::bson::oid::ObjectId, g: &TravelGroup) -> ApiResult<Option<f64>> {
    let Some(stat) = crate::database::stats::get_stat_by_name(universe_id, crate::database::stats::SPEED_STAT).await? else { return Ok(None) };
    let mut slowest: Option<f64> = None;
    for m in &g.members {
        match stat.clone().resolve(g.actual_space_id, *m).await {
            Ok((value, _)) => {
                let v = value.as_f64();
                slowest = Some(slowest.map_or(v, |s: f64| s.min(v)));
            }
            Err(e) => tracing::warn!(user = m, error = %e, "activity: vitesse non calculée"),
        }
    }
    Ok(slowest.filter(|v| v.is_finite() && *v >= 0.0))
}

/// Nom du personnage d'un joueur, sinon sa mention.
async fn character_name(universe_id: mongodb::bson::oid::ObjectId, user_id: u64) -> ApiResult<String> {
    Ok(crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.map(|c| c.name).unwrap_or_else(|| format!("<@{user_id}>")))
}

async fn travel_state(state: &AppState, s: &Session, result: Option<&'static str>) -> ApiResult<Json<TravelStateDto>> {
    let now = now_secs();
    let universe_id = s.universe()?;
    let group = get_group_of_user(universe_id, s.user_id).await?;
    let (location, travel, group_members) = group_state(universe_id, group.as_ref(), now).await?;
    let mut group_names = Vec::with_capacity(group_members.len());
    for m in group.iter().flat_map(|g| g.members.iter()) {
        group_names.push(character_name(universe_id, *m).await?);
    }
    let mut nearby = Vec::new();
    if let Some(mine) = &group {
        let all = crate::activity::admin_panel::groups_of(universe_id).await?;
        for g in crate::activity::group_invites::nearby(mine, &all) {
            let mut members = Vec::new();
            for m in &g.members {
                members.push(MemberDto { user_id: m.to_string(), name: character_name(universe_id, *m).await? });
            }
            nearby.push(NearbyGroupDto { leader_id: g.members[0].to_string(), members, moving: g.is_in_move });
        }
    }
    let mut people: Vec<(u64, String)> = Vec::new();
    for (m, name) in group.iter().flat_map(|g| g.members.iter()).zip(group_names.iter()) {
        people.push((*m, name.clone()));
    }
    for g in &nearby {
        for m in &g.members {
            if let Ok(id) = m.user_id.parse() {
                people.push((id, m.name.clone()));
            }
        }
    }
    let present = present_people(people, s.user_id);
    let http = state.bot_http.clone();
    let avatars = join_all(present.iter().map(|(id, _)| {
        let http = http.clone();
        async move { match http { Some(h) => crate::activity::avatars::avatar_of(&h, *id).await, None => None } }
    }))
    .await;
    let present = present.into_iter().zip(avatars).map(|((id, name), avatar)| PresentDto { user_id: id.to_string(), name, avatar }).collect();
    // En route, la vitesse de l'étape en cours ; sinon, celle qu'aurait le groupe en partant.
    let group_speed_kmh = match &group {
        Some(g) if g.is_in_move && g.modified_speed > 0.0 => Some(g.modified_speed),
        Some(g) => group_speed(universe_id, g).await?,
        None => None,
    };
    let speed_hidden = crate::database::stats::get_stat_by_name(universe_id, SPEED_STAT).await?.is_some_and(|st| st.hidden);
    let mut invites = Vec::new();
    for i in crate::activity::group_invites::pending(universe_id, s.user_id, now) {
        invites.push(InviteDto {
            from_user_id: i.from.to_string(),
            from_name: character_name(universe_id, i.from).await?,
            expires_at: i.at + crate::activity::group_invites::INVITE_TTL_SECS,
        });
    }
    let destinations = match &group {
        Some(_) => crate::travel::service::destinations(s.guild_id, s.user_id)
            .await
            .map_err(|e| service_error(&e))?
            .into_iter()
            .map(|d| DestinationDto { id: d.place.category_id.to_string(), name: d.place.name, distance_km: d.distance_km })
            .collect(),
        None => vec![],
    };
    let attempt_cooldown_until = crate::travel::service::attempt_cooldown(universe_id, s.user_id, now).await.map_err(|e| service_error(&e))?;
    let map_completed_at = crate::database::known_roads::map_completed_at(universe_id, s.user_id).await?;
    Ok(Json(TravelStateDto { location, travel, group_members, group_names, destinations, group_speed_kmh, speed_hidden, nearby, invites, present, attempt_cooldown_until, map_completed_at, result, server_time: now }))
}

/// Présents : tous sauf `me`, sans doublon, triés par nom.
fn present_people(mut people: Vec<(u64, String)>, me: u64) -> Vec<(u64, String)> {
    people.retain(|(id, _)| *id != me);
    people.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then(a.0.cmp(&b.0)));
    people.dedup_by_key(|p| p.0);
    people
}

/// Carte telle que ce joueur la reçoit : vue joueur, brouillard compris (même pour un admin) ;
/// la carte dévoilée pour un spectateur (sans personnage).
pub(crate) async fn player_map(s: &Session) -> ApiResult<MapDto> {
    let query = if crate::activity::spectator::is_spectator(s).await? { MapQuery::spectator_query() } else { MapQuery::default() };
    let Json(map) = map(Authed(s.clone()), axum::extract::Query(query)).await?;
    Ok(map)
}

async fn me_travel(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<TravelStateDto>> {
    travel_state(&state, &s, None).await
}

/// Lien Discord du salon où se trouve le joueur : salon d'annonce du lieu (comme les messages
/// d'arrivée), ou salon de la route. Lu au clic : la recherche du salon d'un lieu sans salon
/// générique connu interroge Discord.
async fn me_channel(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let universe_id = s.universe()?;
    let unknown = || ApiError::not_found("activity__channel_unknown");
    let group = get_group_of_user(universe_id, s.user_id).await?.ok_or_else(unknown)?;
    let (server_id, channel_id) = match group.actual_space_type {
        SpaceType::Place => {
            let place = crate::database::places::get_place_by_category_id(universe_id, group.actual_space_id).await?.ok_or_else(unknown)?;
            let http = bot_http(&state)?;
            let channel = crate::travel::service::place_channel(&http, &place).await.ok_or_else(unknown)?;
            (place.server_id, channel.get())
        }
        SpaceType::Road => {
            let road = crate::database::road::get_road_by_channel_id(universe_id, group.actual_space_id).await?.ok_or_else(unknown)?;
            (road.server_id, road.channel_id)
        }
    };
    Ok(Json(json!({ "url": format!("https://discord.com/channels/{server_id}/{channel_id}") })))
}

fn actor(s: &Session) -> crate::travel::service::Actor<'_> {
    crate::travel::service::Actor { user_id: s.user_id, fallback_name: &s.username, locale: s.locale }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    destination_id: String,
}

/// Fait une action de voyage dans une tâche à part : si le joueur ferme la connexion, l'action va
/// quand même au bout (audit n°6, V5). `guard` : une seule action à la fois, jusqu'à sa vraie fin.
async fn travel_action<F>(guard: ActionGuard, action: F) -> ApiResult<&'static str>
where
    F: std::future::Future<Output = Result<&'static str, crate::discord::poise_structs::Error>> + Send + 'static,
{
    let task = tokio::spawn(async move {
        let _guard = guard;
        action.await
    });
    task.await.map_err(|_| ApiError::internal())?.map_err(|e| service_error(&e))
}

async fn travel_start(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<StartRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    start_travel(state, s, parse_snowflake(&req.destination_id)?).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRequest {
    place: String,
}

/// Tentative vers un lieu que rien ne propose : son nom exact ou son identifiant, comme
/// `/travel_start`. Aucune liste n'aide à le deviner (audit n°9, G3).
async fn travel_attempt(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<AttemptRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    if req.place.trim().is_empty() || req.place.chars().count() > 200 {
        return Err(ApiError::bad_request("travel__place_not_found"));
    }
    let destination_id = crate::travel::start::named_destination(s.guild_id, &req.place).await.map_err(|e| service_error(&e))?;
    start_travel(state, s, destination_id).await
}

async fn start_travel(state: AppState, s: Session, destination_id: u64) -> ApiResult<Json<TravelStateDto>> {
    let guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let who = s.clone();
    let key = travel_action(guard, async move { crate::travel::service::start(&http, who.guild_id, actor(&who), destination_id, Announce::AtPosition).await }).await?;
    travel_state(&state, &s, Some(key)).await
}

async fn travel_stop(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<TravelStateDto>> {
    let guard = ActionGuard::acquire(&state, s.user_id)?;
    let key = travel_action(guard, crate::travel::service::stop(s.guild_id, s.user_id)).await?;
    travel_state(&state, &s, Some(key)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinRequest {
    target_user_id: String,
}

async fn travel_join(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<JoinRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    let target_id = parse_snowflake(&req.target_user_id)?;
    let guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let fallback = format!("<@{target_id}>");
    let who = s.clone();
    let key = travel_action(guard, async move { crate::travel::service::join(&http, who.guild_id, actor(&who), target_id, &fallback, Announce::AtPosition).await }).await?;
    travel_state(&state, &s, Some(key)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InviteRequest {
    user_id: String,
}

/// « Créer un groupe » : invite un joueur à la même position à rejoindre son groupe.
async fn travel_invite(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<InviteRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    let target = parse_snowflake(&req.user_id)?;
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let universe_id = s.universe()?;
    if target == s.user_id {
        return Err(ApiError::new(StatusCode::CONFLICT, "travel__cannot_join_self"));
    }
    // Pendant un échange, pas de gestion de groupe (TRADE_SPEC.md).
    if crate::trade::service::is_trading(universe_id, s.user_id).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "trade__busy"));
    }
    if crate::theft::service::is_stealing(universe_id, s.user_id).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "theft__busy"));
    }
    let mine = get_group_of_user(universe_id, s.user_id).await?.ok_or_else(|| ApiError::not_found("travel__character_not_found"))?;
    let theirs = get_group_of_user(universe_id, target).await?.ok_or_else(|| ApiError::not_found("travel__target_not_found"))?;
    if mine._id == theirs._id {
        return Err(ApiError::new(StatusCode::CONFLICT, "travel__already_in_same_group"));
    }
    if !crate::activity::group_invites::same_spot(&mine, &theirs) {
        return Err(ApiError::new(StatusCode::CONFLICT, "travel__too_far_different_place"));
    }
    crate::activity::group_invites::invite(universe_id, s.user_id, target, now_secs());
    // L'invité relit son état de voyage : l'invitation apparaît dans sa fenêtre.
    state.hub.publish(crate::activity::events::Event { kind: crate::activity::events::EventKind::TravelUpdated, universe_id: Some(universe_id), users: vec![target] });
    travel_state(&state, &s, Some("activity__group_invite_sent")).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InviteAnswer {
    from_user_id: String,
}

/// Accepter une invitation : rejoindre le groupe de l'invitant (service de `/travel_join`).
async fn travel_invite_accept(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<InviteAnswer>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    let from = parse_snowflake(&req.from_user_id)?;
    let universe_id = s.universe()?;
    let guard = ActionGuard::acquire(&state, s.user_id)?;
    if !crate::activity::group_invites::take(universe_id, from, s.user_id, now_secs()) {
        return Err(ApiError::not_found("activity__group_invite_not_found"));
    }
    let http = bot_http(&state)?;
    let fallback = format!("<@{from}>");
    let who = s.clone();
    let key = travel_action(guard, async move { crate::travel::service::join(&http, who.guild_id, actor(&who), from, &fallback, Announce::AtPosition).await }).await?;
    travel_state(&state, &s, Some(key)).await
}

async fn travel_invite_decline(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<InviteAnswer>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<TravelStateDto>> {
    let req = json_body(body)?;
    let from = parse_snowflake(&req.from_user_id)?;
    crate::activity::group_invites::take(s.universe()?, from, s.user_id, now_secs());
    travel_state(&state, &s, Some("activity__group_invite_declined")).await
}

async fn travel_leave(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<TravelStateDto>> {
    let guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let who = s.clone();
    let key = travel_action(guard, async move { crate::travel::service::leave(&http, who.guild_id, actor(&who), Announce::AtPosition).await }).await?;
    travel_state(&state, &s, Some(key)).await
}

// ---------------------------------------------------------------------------
// Inventaire, recettes, craft et farm : mêmes services que les commandes slash
// (`craft::service`, `loot::service`). Voyage, craft et farm s'excluent côté serveur
// (`occupation`) ; l'interface ne fait que le refléter.
// ---------------------------------------------------------------------------

use crate::activity::craft_view::{self, CraftStateDto, FarmStateDto, InventoryDto, LootedDto, RecipeBookDto};
use crate::craft::logic::MAX_CRAFT_QUANTITY;
use crate::craft::service::{RecipeRef, ToolSpot};
use crate::loot::service::{FarmOutcome, FarmSpot, LootLine};

/// `ObjectId` transmis en chaîne : exactement 24 chiffres hexadécimaux.
pub fn parse_object_id(s: &str) -> ApiResult<mongodb::bson::oid::ObjectId> {
    if s.len() != 24 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request("activity__invalid_request"));
    }
    mongodb::bson::oid::ObjectId::parse_str(s).map_err(|_| ApiError::bad_request("activity__invalid_request"))
}

/// Personnage de la session et son inventaire (lignes non vides).
async fn my_inventory(s: &Session) -> ApiResult<(crate::database::characters::Character, Vec<crate::database::inventory::Inventory>)> {
    let character = crate::database::characters::get_character_by_user_id(s.universe()?, s.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("activity__no_character"))?;
    let inventory = crate::database::inventory::Inventory::get_by_character_id(s.universe()?, character._id).await?;
    Ok((character, inventory))
}

async fn me_inventory(Authed(s): Authed) -> ApiResult<Json<InventoryDto>> {
    let (_, inventory) = my_inventory(&s).await?;
    let items = crate::database::items::get_items_by_universe(s.universe()?).await?;
    let universe = crate::database::universe::get_universe_by_id(s.universe()?).await?.ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?;
    let currency = universe.currency_item_id;
    let stats = crate::database::stats::visible(universe.get_stats().await?.try_collect().await?);
    let purse = craft_view::purse(currency, &inventory, &items);
    let now = now_secs();
    let cooldowns = crate::database::item_actions::cooldowns_of(s.universe()?, s.user_id).await?;
    let held: HashSet<mongodb::bson::oid::ObjectId> = inventory.iter().filter(|i| i.quantity > 0).map(|i| i.item_id).collect();
    let actions = crate::database::item_actions::of_universe(s.universe()?)
        .await?
        .into_iter()
        .filter(|a| held.contains(&a.item_id))
        .map(|a| craft_view::ItemActionDto {
            item_id: a.item_id.to_hex(),
            cooldown_until: cooldowns.iter().find(|c| c.item_id == a.item_id).map(|c| c.until).filter(|u| *u > now),
            consumed: a.consumed,
            needs_salon: a.effects.iter().chain(&a.fail_effects).any(|e| e.target == crate::item::action::ActionTarget::Salon && e.level.is_none()),
        })
        .collect();
    Ok(Json(InventoryDto { items: craft_view::inventory_cards(&inventory, &items, &stats), actions, purse, server_time: now }))
}

/// Salons du lieu où se trouve le joueur (choix d'un salon pour un effet `salon` sans nom) ;
/// aucun en voyage.
async fn my_salons(Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let position = crate::item::spot::Position::locate(s.universe()?, s.user_id, Default::default()).await.map_err(|e| service_error(&e))?;
    let salons = match position.place() {
        Some(p) => crate::item::spot::salons_of(p).await.map_err(|e| service_error(&e))?,
        None => vec![],
    };
    Ok(Json(serde_json::json!({ "salons": salons })))
}

#[derive(Serialize)]
struct ItemTargetDto {
    user_id: String,
    name: String,
}

/// Personnes au même endroit que le joueur : cibles possibles d'un objet.
async fn item_targets(Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let targets: Vec<ItemTargetDto> = crate::item::action_service::targets_near(s.universe()?, s.user_id)
        .await
        .map_err(|e| service_error(&e))?
        .into_iter()
        .map(|(u, name)| ItemTargetDto { user_id: u.to_string(), name })
        .collect();
    Ok(Json(serde_json::json!({ "targets": targets })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyItemRequest {
    item_id: String,
    /// Personne visée ; absente : sur soi.
    #[serde(default)]
    target_user_id: Option<String>,
    /// Salon choisi pour les effets `salon` sans nom.
    #[serde(default)]
    salon_id: Option<String>,
}

/// Utiliser un objet sur quelqu'un, sur soi ou sur le lieu (service partagé avec
/// `/item appliquer`). Le résultat est annoncé dans le salon du lieu ou de la route.
async fn inventory_apply(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<ApplyItemRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let req = json_body(body)?;
    let item_id = mongodb::bson::oid::ObjectId::parse_str(&req.item_id).map_err(|_| ApiError::bad_request("activity__invalid_request"))?;
    let target = match req.target_user_id.as_deref() {
        Some(t) => Some(t.parse::<u64>().map_err(|_| ApiError::bad_request("activity__invalid_request"))?),
        None => None,
    };
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let outcome = crate::item::action_service::use_item(s.universe()?, s.user_id, item_id, target, crate::item::spot::UseSpot { command_channel: None, salon: parse_salon(req.salon_id.as_deref())? }).await.map_err(|e| service_error(&e))?;
    let summary = crate::item::action_service::announcement(&outcome, s.locale);
    if let (Some(http), Some(channel)) = (state.bot_http.clone(), outcome.channel_id) {
        let text = crate::item::action_service::announcement(&outcome, "fr");
        tokio::spawn(async move {
            let _ = serenity::all::ChannelId::new(channel).send_message(&*http, quiet_message(text)).await;
        });
    }
    let Json(inventory) = me_inventory(Authed(s)).await?;
    Ok(Json(serde_json::json!({ "inventory": inventory, "success": outcome.success, "summary": summary })))
}

/// Message public sans aucune mention active : le nom d'un personnage (`@everyone`, `<@&rôle>`)
/// ne notifie personne (audit n°3, A7).
pub fn quiet_message(text: impl Into<String>) -> serenity::all::CreateMessage {
    serenity::all::CreateMessage::new().content(text).allowed_mentions(serenity::all::CreateAllowedMentions::new())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseItemRequest {
    item_id: String,
    /// Salon choisi pour les effets `salon` sans nom.
    #[serde(default)]
    salon_id: Option<String>,
}

/// Identifiant de salon envoyé par le front (texte) ; mal formé : requête refusée.
pub fn parse_salon(v: Option<&str>) -> ApiResult<Option<u64>> {
    v.map(|v| v.parse::<u64>().map_err(|_| ApiError::bad_request("activity__invalid_request"))).transpose()
}

/// Consommer un objet de son inventaire (service partagé avec `/consume`) : effets appliqués
/// tout de suite, vitesse d'un groupe en route recalculée. Renvoie l'inventaire à jour.
async fn inventory_use(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<UseItemRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let req = json_body(body)?;
    let item_id = mongodb::bson::oid::ObjectId::parse_str(&req.item_id).map_err(|_| ApiError::bad_request("activity__invalid_request"))?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let name = crate::item::service::consume_item(s.universe()?, s.user_id, item_id, crate::item::spot::UseSpot { command_channel: None, salon: parse_salon(req.salon_id.as_deref())? }).await.map_err(|e| service_error(&e))?;
    let Json(inventory) = me_inventory(Authed(s)).await?;
    Ok(Json(serde_json::json!({ "inventory": inventory, "result": "activity__item_used", "item_name": name })))
}

async fn me_recipes(Authed(s): Authed) -> ApiResult<Json<RecipeBookDto>> {
    let (_, inventory) = my_inventory(&s).await?;
    let tools = crate::craft::service::available_tools(s.universe()?, s.user_id, &inventory, ToolSpot::Position)
        .await
        .map_err(|e| service_error(&e))?;
    let recipes = crate::database::recipe::Recipe::get_by_universe(s.universe()?).await?;
    let names = crate::database::items::get_items_by_universe(s.universe()?).await?.into_iter().map(|i| (i._id, i.item_name)).collect();
    let stock = crate::craft::service::stock_of(&inventory);
    Ok(Json(RecipeBookDto { recipes: craft_view::recipe_book(&recipes, &names, &stock, &tools), max_quantity: MAX_CRAFT_QUANTITY, server_time: now_secs() }))
}

async fn craft_state(s: &Session, result: Option<&'static str>, stopped: Option<(u64, u64)>) -> ApiResult<Json<CraftStateDto>> {
    let now = now_secs();
    let craft = match crate::database::craft::PlayerCraft::get_by_user_id(s.universe()?, s.user_id).await? {
        Some(c) => {
            let name = crate::database::recipe::Recipe::get_by_id(s.universe()?, c.recipe_id).await?.map(|r| r.recipe_name);
            Some(craft_view::craft_view(&c, name, now))
        }
        None => None,
    };
    Ok(Json(CraftStateDto { craft, result, delivered: stopped.map(|s| s.0), refunded: stopped.map(|s| s.1), server_time: now }))
}

async fn me_craft(Authed(s): Authed) -> ApiResult<Json<CraftStateDto>> {
    craft_state(&s, None, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftStartRequest {
    recipe_id: String,
    quantity: u64,
}

async fn craft_start(
    State(state): State<AppState>,
    Authed(s): Authed,
    body: Result<Json<CraftStartRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<CraftStateDto>> {
    let req = json_body(body)?;
    let recipe_id = parse_object_id(&req.recipe_id)?;
    if !(1..=MAX_CRAFT_QUANTITY).contains(&req.quantity) {
        return Err(ApiError::bad_request("activity__invalid_request"));
    }
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let started = crate::craft::service::start(&http, s.guild_id, s.user_id, RecipeRef::Id(recipe_id), req.quantity, ToolSpot::Position)
        .await
        .map_err(|e| service_error(&e))?;
    let key = if started.delay > 0 { "recipe__craft_started" } else { "recipe__craft_success" };
    craft_state(&s, Some(key), None).await
}

async fn craft_stop(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<CraftStateDto>> {
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let stopped = crate::craft::service::stop(s.guild_id, s.user_id).await.map_err(|e| service_error(&e))?;
    craft_state(&s, Some("recipe__craft_stopped"), Some((stopped.delivered, stopped.refunded))).await
}

async fn farm_state(s: &Session) -> ApiResult<FarmStateDto> {
    let farm = crate::database::loot::PlayerLoot::get_by_user_id(s.universe()?, s.user_id).await?;
    let now = now_secs();
    let finished = crate::activity::farm_results::recent(s.universe()?, s.user_id, now).map(|f| craft_view::FinishedFarmDto {
        at: f.at,
        items: f.items.into_iter().map(|(name, quantity)| craft_view::LootedDto { name, quantity, unknown: false }).collect(),
    });
    Ok(FarmStateDto { farm: farm.as_ref().map(craft_view::farm_view), result: None, looted: vec![], finished, cooldown_secs: None, server_time: now })
}

async fn me_farm(Authed(s): Authed) -> ApiResult<Json<FarmStateDto>> {
    farm_state(&s).await.map(Json)
}

async fn farm_start(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<FarmStateDto>> {
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let outcome = crate::loot::service::start(&http, s.guild_id, s.user_id, s.locale, FarmSpot::Position).await.map_err(|e| service_error(&e))?;
    let mut dto = farm_state(&s).await?;
    match outcome {
        FarmOutcome::Started { .. } => dto.result = Some("loot_table__loot_started"),
        FarmOutcome::RateLimited { remaining_secs } => {
            dto.result = Some("loot_table__rate_limited");
            dto.cooldown_secs = Some(remaining_secs);
        }
        FarmOutcome::Looted(lines) => {
            dto.result = Some("loot_table__loot_success");
            dto.looted = lines
                .into_iter()
                .map(|line| match line {
                    LootLine::Given { item_name, quantity, .. } | LootLine::DatabaseError { item_name, quantity, .. } => {
                        LootedDto { name: item_name, quantity, unknown: false }
                    }
                    LootLine::UnknownItem { item_name, quantity } => LootedDto { name: item_name, quantity, unknown: true },
                })
                .collect();
        }
    }
    Ok(Json(dto))
}

async fn farm_stop(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<FarmStateDto>> {
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    crate::loot::service::stop(s.guild_id, s.user_id).await.map_err(|e| service_error(&e))?;
    let mut dto = farm_state(&s).await?;
    dto.result = Some("loot_table__stopped");
    Ok(Json(dto))
}

// ---------------------------------------------------------------------------
// GET /api/i18n/{locale} : fichiers Fluent du bot (source unique des traductions,
// y compris les clés d'erreur `travel__*` renvoyées par l'API). Public, liste blanche.
// ---------------------------------------------------------------------------

pub const LOCALES: [&str; 2] = ["fr", "en-US"];

/// Traductions préparées une fois au démarrage : texte, version gzip et empreinte (ETag). Le
/// client revalide à chaque lancement (`no-cache`) et reçoit un 304 vide tant que le fichier
/// n'a pas changé.
pub struct Ftl {
    pub text: String,
    pub gzip: Vec<u8>,
    pub etag: String,
}

impl Ftl {
    pub fn new(text: String) -> Self {
        use sha2::Digest;
        use std::io::Write;
        let digest = sha2::Sha256::digest(text.as_bytes());
        let etag = format!("\"{}\"", digest.iter().take(12).map(|b| format!("{b:02x}")).collect::<String>());
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let gzip = enc.write_all(text.as_bytes()).and_then(|_| enc.finish()).unwrap_or_default();
        Ftl { text, gzip, etag }
    }
}

static FTL_CACHE: once_cell::sync::Lazy<std::collections::HashMap<&'static str, Option<Ftl>>> = once_cell::sync::Lazy::new(|| {
    LOCALES.iter().map(|l| (*l, std::fs::read_to_string(format!("translations/{l}.ftl")).ok().map(Ftl::new))).collect()
});

/// Réponse pour un fichier de traductions : 304 si le client a déjà cette version, sinon le
/// texte, compressé d'avance si le client accepte gzip.
pub fn ftl_response(ftl: &Ftl, headers: &axum::http::HeaderMap) -> Response {
    let etag = HeaderValue::from_str(&ftl.etag).unwrap_or_else(|_| HeaderValue::from_static("\"0\""));
    let cache = HeaderValue::from_static("no-cache");
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == ftl.etag)) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag), (header::CACHE_CONTROL, cache)]).into_response();
    }
    let gzip_ok = !ftl.gzip.is_empty()
        && headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|e| e.trim().starts_with("gzip")));
    let mut res = if gzip_ok { ftl.gzip.clone().into_response() } else { ftl.text.clone().into_response() };
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, cache);
    h.insert(header::ETAG, etag);
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if gzip_ok {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    res
}

async fn i18n(axum::extract::Path(locale): axum::extract::Path<String>, headers: axum::http::HeaderMap) -> ApiResult<Response> {
    let ftl = LOCALES
        .iter()
        .find(|l| **l == locale)
        .and_then(|l| FTL_CACHE.get(l).and_then(|f| f.as_ref()))
        .ok_or_else(|| ApiError::not_found("activity__route_not_found"))?;
    Ok(ftl_response(ftl, &headers))
}

// ---------------------------------------------------------------------------
// WebSocket /api/ws : authentification par premier message, puis battements.
// Les évènements (change streams) arrivent en phase b.
// ---------------------------------------------------------------------------

const WS_MAX_MESSAGE: usize = 4 * 1024;

async fn ws_upgrade(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(WS_MAX_MESSAGE).max_frame_size(WS_MAX_MESSAGE).on_upgrade(move |socket| ws_session(state, socket))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Auth { token: String },
    Ping,
}

/// Droits du joueur relus (cache des rôles déjà vidé) et posés sur sa session. `None` : il n'est
/// plus membre du serveur, la session est close ; une erreur de Discord garde la session telle
/// quelle (les routes admin revérifient chacune).
async fn recheck_access(state: &AppState, token: &str, s: &Session, asked: std::time::Instant) -> Option<Session> {
    // Déjà close (serveur quitté par le bot) : Discord n'a rien à en dire.
    state.sessions.get(token)?;
    match access_since(state, s, asked).await {
        Ok(Some(access)) => {
            state.sessions.rechecked(token, asked);
            if access == s.access {
                return Some(s.clone());
            }
            let updated = state.sessions.set_access(token, access)?;
            if let Err(e) = keep_session(state, token, &updated).await {
                tracing::warn!(error = %e, "activity: session non gardée en base");
            }
            Some(updated)
        }
        Ok(None) => {
            state.sessions.revoke(token);
            if state.bot_http.is_some() {
                if let Err(e) = crate::database::activity_sessions::delete(token).await {
                    tracing::warn!(error = %e, "activity: session close non effacée en base");
                }
            }
            None
        }
        Err(_) => Some(s.clone()),
    }
}

/// Connexions `/api/ws` ouvertes en même temps par joueur, au plus.
const MAX_SOCKETS: usize = 8;

/// Une connexion ouverte d'un joueur, rendue à sa fermeture.
struct SocketPlace(u64);

impl SocketPlace {
    fn open() -> &'static std::sync::Mutex<std::collections::HashMap<u64, usize>> {
        static O: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u64, usize>>> = std::sync::LazyLock::new(Default::default);
        &O
    }

    fn take(user_id: u64) -> Option<Self> {
        let mut open = Self::open().lock().unwrap_or_else(|p| p.into_inner());
        let n = open.entry(user_id).or_default();
        if *n >= MAX_SOCKETS {
            return None;
        }
        *n += 1;
        Some(Self(user_id))
    }
}

impl Drop for SocketPlace {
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

/// Une relecture chez Discord à la fois par joueur : les autres connexions du même joueur, qui
/// attendent, reprennent ensuite le résultat posé sur la session.
static DISCORD_CHECKS: crate::utility::keyed::Locks<u64> = crate::utility::keyed::Locks::new();

/// Dernière relecture des droits par joueur et serveur : quand elle a commencé et ce qu'elle a
/// donné (`None` : plus membre).
type Rechecked = std::collections::HashMap<(u64, u64), (std::time::Instant, Option<AccessLevel>)>;
static RECHECKED: std::sync::LazyLock<std::sync::Mutex<Rechecked>> = std::sync::LazyLock::new(Default::default);

/// Dernier échec de Discord par joueur et serveur, et délai avant un nouvel essai.
static DISCORD_DOWN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(u64, u64), std::time::Instant>>> = std::sync::LazyLock::new(Default::default);
const DISCORD_RETRY: Duration = Duration::from_secs(5);

/// Droits du joueur chez Discord, relus après `since` : une seule lecture pour toutes ses
/// connexions (audit n°5, A6). `Err` : Discord n'a pas répondu.
async fn access_since(state: &AppState, s: &Session, since: std::time::Instant) -> Result<Option<AccessLevel>, ()> {
    let _one = DISCORD_CHECKS.lock(s.user_id).await;
    let key = (s.user_id, s.guild_id);
    if let Some((_, access)) = RECHECKED.lock().unwrap_or_else(|p| p.into_inner()).get(&key).filter(|(at, _)| *at >= since) {
        return Ok(*access);
    }
    // Discord vient d'échouer : pas de nouvel essai aussitôt, chaque requête l'attendrait.
    if DISCORD_DOWN.lock().unwrap_or_else(|p| p.into_inner()).get(&key).is_some_and(|at| at.elapsed() < DISCORD_RETRY) {
        return Err(());
    }
    let started = std::time::Instant::now();
    let server = crate::database::server::get_server_by_id(s.guild_id).await.map_err(|_| ())?;
    let member = state.discord.member(s.guild_id, s.user_id).await.map_err(|_| {
        let mut down = DISCORD_DOWN.lock().unwrap_or_else(|p| p.into_inner());
        down.retain(|_, at| at.elapsed() < DISCORD_RETRY);
        down.insert(key, std::time::Instant::now());
    })?;
    let access = member.map(|m| crate::activity::admin_import::member_level(s.guild_id, s.user_id, &m, server.as_ref()));
    let mut map = RECHECKED.lock().unwrap_or_else(|p| p.into_inner());
    map.retain(|_, (at, _)| started.duration_since(*at) < Duration::from_secs(60));
    map.insert(key, (started, access));
    Ok(access)
}

async fn ws_session(state: AppState, mut socket: WebSocket) {
    let auth = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await;
    let session = match auth {
        Ok(Some(Ok(Message::Text(t)))) => match serde_json::from_str::<ClientMessage>(&t) {
            Ok(ClientMessage::Auth { token }) => state.sessions.get(&token).map(|s| (token, s)),
            _ => None,
        },
        _ => None,
    };
    let Some((token, mut session)) = session else {
        let _ = socket.send(Message::Text(json!({"type": "error", "error": "activity__unauthorized"}).to_string().into())).await;
        let _ = socket.send(Message::Close(None)).await;
        return;
    };
    if socket.send(Message::Text(json!({"type": "hello", "server_time": now_secs()}).to_string().into())).await.is_err() {
        return;
    }
    // Plus de connexions que d'onglets raisonnables : refusée (audit n°5, A6).
    let Some(_place) = SocketPlace::take(session.user_id) else {
        let _ = socket.send(Message::Close(None)).await;
        return;
    };
    let mut events = state.hub.subscribe();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.tick().await;
    // Présence (« Pendant votre absence ») : notée au fil des battements et à la fermeture.
    let mut presence = crate::activity::away::Presence::new(&session);
    // En ligne : le bot ne lui envoie plus en privé ce que l'activité affiche, jusqu'à la fermeture.
    let _online = session.universe_id.map(|u| crate::activity::online::Online::enter(u, session.user_id));
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                presence.beat();
                // Dernier quart de la session : prolongée tant que le joueur est là et y a droit.
                if session.expires_at.saturating_duration_since(std::time::Instant::now()) < state.sessions.ttl() / 4 {
                    let _one = DISCORD_CHECKS.lock(session.user_id).await;
                    // Déjà prolongée par une autre connexion du joueur ?
                    match state.sessions.get(&token) {
                        Some(s) if s.expires_at.saturating_duration_since(std::time::Instant::now()) >= state.sessions.ttl() / 4 => session = s,
                        _ => if let Some(s) = extend_session(&state, &token, &session).await {
                            session = s;
                        }
                    }
                }
                // Expirée, ou close entre-temps.
                if session.expires_at <= std::time::Instant::now() || state.sessions.get(&token).is_none() { break; }
                if socket.send(Message::Text(json!({"type": "heartbeat", "server_time": now_secs()}).to_string().into())).await.is_err() { break; }
            }
            event = events.recv() => {
                let kind = match event {
                    // Rôles changés : droits relus chez Discord avant de prévenir l'activité, pour
                    // que la session (mode admin, évènements des modérateurs) suive aussitôt.
                    Ok(e) if e.kind == EventKind::AccessUpdated && e.is_visible_to(&session) => {
                        match recheck_access(&state, &token, &session, std::time::Instant::now()).await {
                            Some(s) => session = s,
                            None => break,
                        }
                        e.kind
                    }
                    Ok(e) if e.is_visible_to(&session) => e.kind,
                    Ok(_) => continue,
                    // Ce client n'a pas suivi : il relit tout plutôt que de rater un changement.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => EventKind::Resync,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if socket.send(Message::Text(json!({"type": kind, "server_time": now_secs()}).to_string().into())).await.is_err() { break; }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    if state.api_limiter.check(&format!("user:{}", session.user_id)).is_err() { break; }
                    if let Ok(ClientMessage::Ping) = serde_json::from_str::<ClientMessage>(&t) {
                        if socket.send(Message::Text(json!({"type": "pong", "server_time": now_secs()}).to_string().into())).await.is_err() { break; }
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::discord_api::*;
    use crate::activity::session::test_session;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    /// Faux Discord : compte les appels pour vérifier qu'une requête invalide n'atteint jamais Discord.
    #[derive(Default)]
    struct FakeDiscord {
        calls: AtomicUsize,
        scope: &'static str,
        instance_users: Vec<u64>,
        guild: Option<u64>,
    }

    impl DiscordGateway for FakeDiscord {
        fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let ok = code == "good";
            let scope = self.scope.to_string();
            Box::pin(async move {
                if ok { Ok(TokenGrant { access_token: "at".into(), expires_in: 600, scope }) } else { Err(DiscordError::Rejected) }
            })
        }
        fn current_user<'a>(&'a self, _t: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(DiscordUser { id: 42, username: "u".into(), global_name: None, avatar: None }) })
        }
        fn activity_instance<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let users = self.instance_users.clone();
            let guild = self.guild;
            let id = id.to_string();
            Box::pin(async move {
                Ok(ActivityInstance { instance_id: id, location: Some(InstanceLocation { guild_id: guild, channel_id: Some(5) }), users })
            })
        }
        fn member<'a>(&'a self, _g: u64, _u: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        }
        fn bot_guilds<'a>(&'a self, _limit: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn guild_counts<'a>(&'a self, _g: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>> {
            Box::pin(async { Ok(GuildCounts { channels: 0, roles: 1 }) })
        }
    }

    fn app_with(fake: Arc<FakeDiscord>) -> (Router, AppState) {
        let state = AppState::new(fake, Duration::from_secs(60));
        (router(state.clone()), state)
    }

    async fn call(app: Router, req: Request<Body>) -> (StatusCode, serde_json::Value, axum::http::HeaderMap) {
        let res = app.oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null), headers)
    }

    fn post_token(body: &str) -> Request<Body> {
        Request::post("/api/auth/token").header("content-type", "application/json").body(Body::from(body.to_owned())).unwrap()
    }

    /// Chaque clé `activity__*` utilisée dans le code existe dans les deux langues.
    #[test]
    fn every_activity_key_is_translated() {
        let re = regex::Regex::new(r#""(activity__[a-z_]+)""#).unwrap();
        let mut keys = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir("src/activity").unwrap().chain(std::fs::read_dir("src/activity/map").unwrap()) {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                let src = std::fs::read_to_string(&path).unwrap();
                keys.extend(re.captures_iter(&src).map(|c| c[1].to_string()));
            }
        }
        // Clés d'interface du front (`web/activity/src`), servies par `/api/i18n`.
        let ui = regex::Regex::new(r"(activity_ui__[a-z_]+)").unwrap();
        let mut stack = vec![std::path::PathBuf::from("web/activity/src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "ts" || e == "tsx") {
                    let src = std::fs::read_to_string(&path).unwrap();
                    keys.extend(ui.captures_iter(&src).map(|c| c[1].to_string()));
                }
            }
        }
        assert!(keys.len() > 10);
        crate::translation::read_ftl().expect("les fichiers Fluent du bot doivent rester valides");
        for locale in LOCALES {
            let ftl = std::fs::read_to_string(format!("translations/{locale}.ftl")).unwrap();
            for k in &keys {
                assert!(ftl.lines().any(|l| l.starts_with(&format!("{k} ="))), "clé {k} absente de {locale}.ftl");
            }
        }
    }

    #[tokio::test]
    async fn api_responses_are_gzipped_when_asked_but_never_audio() {
        let (app, _) = app_with(Arc::default());
        let res = app.clone().oneshot(Request::get("/api/i18n/fr").header("accept-encoding", "gzip").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.headers().get("content-encoding").map(|v| v.to_str().unwrap()), Some("gzip"));
        let plain = app.clone().oneshot(Request::get("/api/i18n/fr").body(Body::empty()).unwrap()).await.unwrap();
        assert!(plain.headers().get("content-encoding").is_none(), "only when the client accepts it");
        // L'audio (lu par plages) n'est jamais compressé.
        use tower::ServiceExt as _;
        let audio = axum::Router::new()
            .route("/a", axum::routing::get(|| async { ([(header::CONTENT_TYPE, "audio/mpeg")], vec![0u8; 4096]) }))
            .layer(api_compression());
        let res = audio.oneshot(Request::get("/a").header("accept-encoding", "gzip").body(Body::empty()).unwrap()).await.unwrap();
        assert!(res.headers().get("content-encoding").is_none());
    }

    #[test]
    fn translations_revalidate_with_an_etag() {
        let ftl = Ftl::new("hello = Bonjour\n".repeat(200));
        let mut h = axum::http::HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate, br"));
        let res = ftl_response(&ftl, &h);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
        assert_eq!(res.headers().get(header::CACHE_CONTROL).unwrap(), "no-cache");
        let etag = res.headers().get(header::ETAG).unwrap().clone();
        h.insert(header::IF_NONE_MATCH, etag);
        assert_eq!(ftl_response(&ftl, &h).status(), StatusCode::NOT_MODIFIED);
        let mut plain = axum::http::HeaderMap::new();
        plain.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"autre\""));
        let res = ftl_response(&ftl, &plain);
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
    }

    #[tokio::test]
    async fn i18n_serves_whitelisted_locales_only() {
        let (app, _) = app_with(Arc::default());
        let res = app.clone().oneshot(Request::get("/api/i18n/fr").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 1 << 22).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("activity_ui__inventory"));
        for bad in ["/api/i18n/de", "/api/i18n/..%2Fsrc%2Fmain.rs", "/api/i18n/fr.ftl"] {
            let (st, _, _) = call(app.clone(), Request::get(bad).body(Body::empty()).unwrap()).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
        }
    }

    #[test]
    fn input_validation() {
        assert!(valid_code("AbC_12-x"));
        assert!(!valid_code(""));
        assert!(!valid_code("a b"));
        assert!(!valid_code(&"a".repeat(129)));
        assert!(valid_instance_id("i-1234567890-gc-111-222"));
        assert!(!valid_instance_id("i/../../x"));
        assert!(!valid_instance_id(""));
    }

    #[tokio::test]
    async fn me_requires_session() {
        let (app, _) = app_with(Arc::default());
        let (st, body, _) = call(app.clone(), Request::get("/api/me").body(Body::empty()).unwrap()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "activity__unauthorized");
        let req = Request::get("/api/me").header("authorization", format!("Bearer {}", "a".repeat(64))).body(Body::empty()).unwrap();
        assert_eq!(call(app, req).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn me_returns_session_without_trusting_client() {
        let (app, state) = app_with(Arc::default());
        let token = state.sessions.create(test_session(77));
        let req = Request::get("/api/me").header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
        let (st, body, headers) = call(app, req).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["user_id"], "77");
        assert_eq!(body["admin_mode_available"], false);
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    }

    #[tokio::test]
    async fn token_rejects_malformed_bodies_without_calling_discord() {
        let fake = Arc::new(FakeDiscord::default());
        let (app, _) = app_with(fake.clone());
        for body in [
            "not json",
            r#"{"code":"good"}"#,
            r#"{"code":"good","instance_id":"i-1","guild_id":"123"}"#,
            r#"{"code":"bad code","instance_id":"i-1"}"#,
            r#"{"code":"good","instance_id":"../x"}"#,
        ] {
            let (st, b, _) = call(app.clone(), post_token(body)).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(b["error"], "activity__invalid_request");
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn token_rejects_bad_code_and_missing_scope() {
        let (app, _) = app_with(Arc::new(FakeDiscord { scope: "identify", ..Default::default() }));
        assert_eq!(call(app, post_token(r#"{"code":"nope","instance_id":"i-1"}"#)).await.0, StatusCode::UNAUTHORIZED);
        let (app, _) = app_with(Arc::new(FakeDiscord { scope: "guilds", ..Default::default() }));
        let (st, b, _) = call(app, post_token(r#"{"code":"good","instance_id":"i-1"}"#)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(b["error"], "activity__missing_scope");
    }

    #[tokio::test]
    async fn token_rejects_user_absent_from_instance_or_outside_guild() {
        let (app, _) = app_with(Arc::new(FakeDiscord { scope: "identify", instance_users: vec![1, 2], guild: Some(9), ..Default::default() }));
        let (st, b, _) = call(app, post_token(r#"{"code":"good","instance_id":"i-1"}"#)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(b["error"], "activity__not_in_instance");

        let (app, _) = app_with(Arc::new(FakeDiscord { scope: "identify", instance_users: vec![42], guild: None, ..Default::default() }));
        let (st, b, _) = call(app, post_token(r#"{"code":"good","instance_id":"i-1"}"#)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(b["error"], "activity__guild_only");
    }

    #[tokio::test]
    async fn token_endpoint_is_rate_limited_per_instance() {
        let (app, _) = app_with(Arc::new(FakeDiscord::default()));
        let mut last = StatusCode::OK;
        let mut headers = None;
        for _ in 0..11 {
            let (st, _, h) = call(app.clone(), post_token(r#"{"code":"nope","instance_id":"i-rl"}"#)).await;
            last = st;
            headers = Some(h);
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
        assert!(headers.unwrap().get("retry-after").is_some());
    }

    #[tokio::test]
    async fn oversized_body_is_rejected() {
        let (app, _) = app_with(Arc::new(FakeDiscord::default()));
        let big = format!(r#"{{"code":"{}","instance_id":"i-1"}}"#, "a".repeat(MAX_BODY_BYTES + 10));
        let (st, _, _) = call(app, post_token(&big)).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn unknown_api_route_is_json_404() {
        let (app, _) = app_with(Arc::new(FakeDiscord::default()));
        let (st, b, _) = call(app, Request::get("/api/nope").body(Body::empty()).unwrap()).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert_eq!(b["error"], "activity__route_not_found");
    }

    fn post_token_from(body: &str, source: &str) -> Request<Body> {
        Request::post("/api/auth/token").header("content-type", "application/json").header("x-forwarded-for", source).body(Body::from(body.to_owned())).unwrap()
    }

    /// Audit n°3, A4 : des codes bidons envoyés d'un seul poste, sur des instances inventées, ne
    /// bloquent plus les connexions des autres ; ni celles d'une instance où un joueur est déjà connecté.
    #[tokio::test]
    async fn junk_logins_from_one_source_do_not_lock_everyone_out() {
        let fake = Arc::new(FakeDiscord { scope: "identify", instance_users: vec![42], guild: None, ..Default::default() });
        let (app, state) = app_with(fake);
        let legit = |instance: &str, source: &str| post_token_from(&format!(r#"{{"code":"good","instance_id":"{instance}"}}"#), source);
        // Témoin : une connexion saine aboutit (refus `guild_only` du faux Discord, pas 429).
        let (st, b, _) = call(app.clone(), legit("i-before", "203.0.113.9")).await;
        assert_eq!((st, b["error"].as_str()), (StatusCode::FORBIDDEN, Some("activity__guild_only")));
        state.known_instances.insert("i-open", Duration::from_secs(60));
        let mut limited = 0;
        for i in 0..200 {
            let (st, _, _) = call(app.clone(), post_token_from(&format!(r#"{{"code":"junk","instance_id":"i-{i}"}}"#), "198.51.100.7, 10.0.0.1")).await;
            limited += usize::from(st == StatusCode::TOO_MANY_REQUESTS);
        }
        assert!(limited > 0, "the attacker is slowed down");
        let (st, _, _) = call(app.clone(), legit("i-new", "10.0.0.1")).await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "the same source stays limited");
        let (st, b, _) = call(app.clone(), legit("i-after", "203.0.113.9")).await;
        assert_eq!((st, b["error"].as_str()), (StatusCode::FORBIDDEN, Some("activity__guild_only")), "another source still logs in");
        let (st, b, _) = call(app.clone(), legit("i-open", "10.0.0.1")).await;
        assert_eq!((st, b["error"].as_str()), (StatusCode::FORBIDDEN, Some("activity__guild_only")), "an instance already open always gets in");
    }

    #[test]
    fn known_instances_expire() {
        let known = KnownInstances::default();
        known.insert("a", Duration::from_secs(60));
        known.insert("b", Duration::ZERO);
        assert!(known.contains("a") && !known.contains("b") && !known.contains("c"));
    }

    /// Audit n°3, A7 : l'annonce d'un objet ne notifie personne, quel que soit le nom du personnage.
    #[test]
    fn item_announcements_mention_nobody() {
        let msg = serde_json::to_value(quiet_message("@everyone a utilisé une potion <@&123>")).unwrap();
        assert_eq!(msg["allowed_mentions"]["parse"], serde_json::json!([]));
        assert_eq!(msg["content"], "@everyone a utilisé une potion <@&123>");
    }

    /// Audit n°3, M1 : un univers qui enchaîne des calculs de carte longs n'empêche pas ceux d'un
    /// autre univers de passer (un calcul à la fois par univers, hors de l'exécuteur).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_universe_cannot_hold_every_map_worker() {
        let (busy, other) = (mongodb::bson::oid::ObjectId::new(), mongodb::bson::oid::ObjectId::new());
        let slow: Vec<_> = (0..8).map(|_| tokio::spawn(map_work(busy, || std::thread::sleep(Duration::from_millis(500))))).collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let t = std::time::Instant::now();
        map_work(other, || ()).await.unwrap();
        assert!(t.elapsed() < Duration::from_millis(400), "the other universe waited {:?}", t.elapsed());
        // Témoin : les calculs du même univers passent l'un après l'autre.
        let t = std::time::Instant::now();
        map_work(busy, || ()).await.unwrap();
        assert!(t.elapsed() >= Duration::from_millis(1000), "queued behind its own universe");
        for h in slow {
            h.await.unwrap().unwrap();
        }
    }

    /// Audit n°5, C1 : des premiers calculs de contours interminables n'occupent pas les places des
    /// cartes déjà prêtes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_contours_do_not_hold_ready_maps() {
        let slow: Vec<_> = (0..12)
            .map(|_| tokio::spawn(contour_work(&CONTOURS, mongodb::bson::oid::ObjectId::new(), 1, || std::thread::sleep(Duration::from_millis(500)))))
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let t = std::time::Instant::now();
        map_work(mongodb::bson::oid::ObjectId::new(), || ()).await.unwrap();
        assert!(t.elapsed() < Duration::from_millis(400), "a ready map waited {:?}", t.elapsed());
        for h in slow {
            h.await.unwrap().unwrap();
        }
    }

    /// Audit n°6, C1n : une carte trop longue passe dans une autre file ; elle ne retarde ni les
    /// premiers calculs des autres univers, ni deux fois les siens.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn long_contours_move_to_their_own_queue() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let (quick_tries, trapped) = (Arc::new(AtomicU32::new(0)), mongodb::bson::oid::ObjectId::new());
        let tries = quick_tries.clone();
        // Le calcul long dure tant que le test ne l'a pas relâché : aucune mesure de temps.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Arc::new(std::sync::Mutex::new(gate));
        let long = move |budget: Duration| {
            if budget < Duration::from_secs(5) {
                tries.fetch_add(1, Ordering::SeqCst);
                return None;
            }
            gate.lock().unwrap().recv().unwrap();
            Some(())
        };
        let full = Duration::from_secs(5);
        let first = tokio::spawn(quick_then_long(trapped, 1, full, long.clone()));
        while !long_contours().contains_key(&trapped) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let other = quick_then_long(mongodb::bson::oid::ObjectId::new(), 2, full, |_| Some(1));
        assert_eq!(tokio::time::timeout(Duration::from_secs(20), other).await.expect("another first map does not wait").unwrap(), Some(1));
        assert!(!first.is_finished());
        release.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap(), Some(()));
        release.send(()).unwrap();
        assert_eq!(quick_then_long(trapped, 1, full, long).await.unwrap(), Some(()));
        assert_eq!(quick_tries.load(Ordering::SeqCst), 1, "known as long: straight to its queue");
    }

    /// Audit n°7, V3 : une écriture dont le joueur coupe la connexion va au bout ; une lecture, non.
    #[tokio::test]
    async fn a_write_survives_a_cut_connection() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static DONE: AtomicU32 = AtomicU32::new(0);
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            DONE.fetch_add(1, Ordering::SeqCst);
        };
        let app = Router::new().route("/", get(slow).post(slow)).layer(axum::middleware::from_fn(finish_writes));
        for method in ["GET", "POST"] {
            let call = app.clone().oneshot(Request::builder().method(method).uri("/").body(Body::empty()).unwrap());
            assert!(tokio::time::timeout(Duration::from_millis(20), call).await.is_err(), "cut");
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(DONE.load(Ordering::SeqCst), 1);
    }

    // ---- routes de voyage et carte ----

    fn authed(method: &str, uri: &str, token: &str, body: Option<&str>) -> Request<Body> {
        let b = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {token}"));
        match body {
            Some(json) => b.header("content-type", "application/json").body(Body::from(json.to_owned())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    }

    #[test]
    fn present_people_skip_me_and_sort_by_name() {
        let got = present_people(vec![(1, "Moi".into()), (3, "bruna".into()), (2, "Aldo".into()), (3, "bruna".into())], 1);
        assert_eq!(got, vec![(2, "Aldo".to_string()), (3, "bruna".to_string())]);
    }

    #[tokio::test]
    async fn travel_and_map_routes_require_a_session() {
        let (app, _) = app_with(Arc::default());
        for (method, uri) in [
            ("GET", "/api/map"),
            ("GET", "/api/me/travel"),
            ("GET", "/api/me/channel"),
            ("POST", "/api/me/travel/start"),
            ("POST", "/api/me/travel/attempt"),
            ("POST", "/api/me/travel/stop"),
            ("POST", "/api/me/travel/join"),
            ("POST", "/api/me/travel/leave"),
            ("GET", "/api/me/inventory"),
            ("POST", "/api/me/inventory/apply"),
            ("GET", "/api/me/item-targets"),
            ("GET", "/api/me/salons"),
            ("GET", "/api/me/recipes"),
            ("GET", "/api/me/craft"),
            ("POST", "/api/me/craft/start"),
            ("POST", "/api/me/craft/stop"),
            ("GET", "/api/me/farm"),
            ("POST", "/api/me/farm/start"),
            ("POST", "/api/me/farm/stop"),
        ] {
            let req = Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
            assert_eq!(call(app.clone(), req).await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
        }
    }

    #[tokio::test]
    async fn travel_bodies_are_validated_before_anything_else() {
        let (app, state) = app_with(Arc::default());
        let token = state.sessions.create(test_session(5));
        for (uri, body) in [
            ("/api/me/travel/start", "{}"),
            ("/api/me/travel/start", r#"{"destination_id":"12","extra":1}"#),
            ("/api/me/travel/start", r#"{"destination_id":"abc"}"#),
            ("/api/me/travel/start", r#"{"destination_id":"0"}"#),
            ("/api/me/travel/start", r#"{"destination_id":"123456789012345678901"}"#),
            ("/api/me/travel/start", r#"{"destination_id":12}"#),
            ("/api/me/travel/join", r#"{"target_user_id":"-1"}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"zz","quantity":1}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"0123456789abcdef01234567"}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"0123456789abcdef01234567","quantity":0}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"0123456789abcdef01234567","quantity":1000}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"0123456789abcdef01234567","quantity":-1}"#),
            ("/api/me/craft/start", r#"{"recipe_id":"0123456789abcdef01234567","quantity":1,"extra":true}"#),
        ] {
            let (st, b, _) = call(app.clone(), authed("POST", uri, &token, Some(body))).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{uri} {body}");
            assert_eq!(b["error"], "activity__invalid_request");
        }
        assert!(state.actions_in_flight.lock().unwrap().is_empty(), "no action was started");
    }

    #[tokio::test]
    async fn a_valid_action_without_the_bot_client_is_a_502() {
        let (app, state) = app_with(Arc::default());
        let token = state.sessions.create(test_session(5));
        let (st, b, _) = call(app, authed("POST", "/api/me/travel/start", &token, Some(r#"{"destination_id":"42"}"#))).await;
        assert_eq!(st, StatusCode::BAD_GATEWAY);
        assert_eq!(b["error"], "activity__discord_unavailable");
        assert!(state.actions_in_flight.lock().unwrap().is_empty(), "the guard is released");
    }

    #[tokio::test]
    async fn write_actions_are_rate_limited_per_user() {
        let (app, state) = app_with(Arc::default());
        let token = state.sessions.create(test_session(6));
        let mut statuses = vec![];
        for _ in 0..4 {
            statuses.push(call(app.clone(), authed("POST", "/api/me/travel/start", &token, Some(r#"{"destination_id":"42"}"#))).await.0);
        }
        assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS), "{statuses:?}");
    }

    #[test]
    fn a_second_action_of_the_same_player_waits_for_the_first() {
        let state = AppState::new(Arc::new(FakeDiscord::default()), Duration::from_secs(60));
        let first = ActionGuard::acquire(&state, 9).unwrap();
        let second = ActionGuard::acquire(&state, 9);
        assert_eq!(second.err().map(|e| e.key), Some("activity__action_in_progress".to_string()));
        assert!(ActionGuard::acquire(&state, 10).is_ok(), "another player is not blocked");
        drop(first);
        assert!(ActionGuard::acquire(&state, 9).is_ok());
    }

    #[test]
    fn the_universe_clock_matches_the_bot() {
        let mut u = crate::database::universe::Universe { weather_climate: None, year_days: None,
            universe_id: Default::default(), name: "u".into(), creator_id: 1,
            global_time_modifier: 200, time_origin_timestamp: 1_700_000_000_000, creation_timestamp: 0, fog_enabled: false, theft_delay_secs: crate::database::universe::DEFAULT_THEFT_DELAY_SECS, theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS
        };
        assert_eq!(universe_clock(&u), json!({"origin": 1_700_000_000u64, "phase_duration_secs": 10_800u64}));
        u.global_time_modifier = 0;
        assert_eq!(universe_clock(&u), serde_json::Value::Null, "time stopped");
    }

    #[tokio::test]
    async fn craft_and_farm_actions_without_the_bot_client_are_a_502() {
        let (app, state) = app_with(Arc::default());
        let token = state.sessions.create(test_session(8));
        for (uri, body) in [("/api/me/craft/start", Some(r#"{"recipe_id":"0123456789abcdef01234567","quantity":2}"#)), ("/api/me/farm/start", None)] {
            let (st, b, _) = call(app.clone(), authed("POST", uri, &token, body)).await;
            assert_eq!((st, b["error"].as_str()), (StatusCode::BAD_GATEWAY, Some("activity__discord_unavailable")), "{uri}");
        }
        assert!(state.actions_in_flight.lock().unwrap().is_empty(), "the guard is released");
    }

    #[test]
    fn object_ids_are_parsed_strictly() {
        assert!(parse_object_id("0123456789abcdef01234567").is_ok());
        for bad in ["", "0123456789abcdef0123456", "0123456789abcdef012345678", "0123456789abcdef0123456g", " 123456789abcdef01234567"] {
            assert!(parse_object_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn snowflakes_are_parsed_strictly() {
        assert_eq!(parse_snowflake("1080809463201677332").unwrap(), 1080809463201677332);
        for bad in ["", "0", "+1", " 1", "1e3", "18446744073709551616", "abc"] {
            assert!(parse_snowflake(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn service_errors_expose_only_fluent_keys() {
        let key: crate::discord::poise_structs::Error = "travel__no_road_found".into();
        let e = service_error(&key);
        assert_eq!((e.status, e.key.as_str()), (StatusCode::NOT_FOUND, "travel__no_road_found"));
        let rule: crate::discord::poise_structs::Error = "travel__only_leader_can_stop".into();
        assert_eq!(service_error(&rule).status, StatusCode::CONFLICT);
        let internal: crate::discord::poise_structs::Error = "Kind: Server selection timeout, mongodb://admin:secret@db".into();
        let e = service_error(&internal);
        assert_eq!((e.status, e.key.as_str()), (StatusCode::INTERNAL_SERVER_ERROR, "activity__internal_error"));
    }

    #[test]
    fn fluent_keys_are_recognised() {
        assert!(is_fluent_key("travel__cannot_move_while_crafting"));
        for bad in ["travel", "__x", "travel__", "Travel__x", "travel__a b", "No active move found for user 1"] {
            assert!(!is_fluent_key(bad), "{bad}");
        }
    }

    #[test]
    fn locales_are_normalised() {
        assert_eq!(normalize_locale(Some("en-GB")), "en-US");
        assert_eq!(normalize_locale(Some("en-US")), "en-US");
        assert_eq!(normalize_locale(Some("fr")), "fr");
        assert_eq!(normalize_locale(Some("de")), "fr");
        assert_eq!(normalize_locale(None), "fr");
    }

    #[tokio::test]
    async fn the_locale_field_is_accepted_by_the_token_route() {
        let fake = Arc::new(FakeDiscord::default());
        let (app, _) = app_with(fake.clone());
        let (st, _, _) = call(app, post_token(r#"{"code":"nope","instance_id":"i-1","locale":"en-GB"}"#)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "parsed, then rejected by Discord");
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    /// Bout en bout contre MongoDB : l'image Azgaar enregistrée est servie avec son type et sans
    /// pouvoir s'exécuter ; une autre session d'un autre univers ne l'obtient pas.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn the_map_background_is_served_to_its_universe_only() {
        use crate::database::universe_maps::{get_universe_map, save_universe_map};
        use crate::test_support::block_on;
        use mongodb::bson::oid::ObjectId;
        block_on(async {
            let universe_id = ObjectId::new();
            let map = computed_map(universe_id, &[], &[], 0);
            save_universe_map(&map).await.unwrap();
            let png = crate::database::map_backgrounds::tests::png(3000, 2000);
            assert!(crate::database::map_backgrounds::set_map_background(universe_id, b"<svg/>").await.is_err());
            let first = crate::database::map_backgrounds::set_map_background(universe_id, &png).await.unwrap();
            let mut second_png = png.clone();
            second_png.push(1);
            let second = crate::database::map_backgrounds::set_map_background(universe_id, &second_png).await.unwrap();

            let (app, state) = app_with(Arc::default());
            let mine = state.sessions.create(crate::activity::session::Session { universe_id: Some(universe_id), ..test_session(1) });
            let other = state.sessions.create(crate::activity::session::Session { universe_id: Some(ObjectId::new()), ..test_session(2) });
            let res = app.clone().oneshot(authed("GET", "/api/map/background", &mine, None)).await.unwrap();
            let status = res.status();
            let headers = res.headers().clone();
            let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            let (other_status, _, _) = call(app, authed("GET", "/api/map/background", &other, None)).await;
            let old_still_there = crate::database::map_backgrounds::read_map_background(first.file_id).await.is_ok();
            let stored = get_universe_map(universe_id).await.unwrap().unwrap();

            let db = crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME);
            db.collection::<mongodb::bson::Document>(crate::database::db_namespace::UNIVERSE_MAPS_COLLECTION_NAME)
                .delete_many(mongodb::bson::doc! {"universe_id": universe_id}).await.unwrap();
            let _ = db.gridfs_bucket(mongodb::options::GridFsBucketOptions::builder().bucket_name("map_backgrounds".to_string()).build())
                .delete(mongodb::bson::Bson::ObjectId(second.file_id)).await;

            assert_eq!(status, StatusCode::OK);
            assert_eq!(&body[..], &second_png[..]);
            assert_eq!(headers.get("content-type").unwrap(), "image/png");
            assert!(headers.get("content-security-policy").unwrap().to_str().unwrap().starts_with("sandbox"));
            assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
            assert_eq!(other_status, StatusCode::NOT_FOUND, "another universe gets nothing");
            assert!(!old_still_there, "the replaced background is deleted");
            assert_eq!(stored.background.unwrap().width, 3000);
        });
    }

    /// E8, bout en bout contre MongoDB : sous brouillard, un joueur ne reçoit que ce qu'il a
    /// découvert (ni lieu lointain, ni image de fond) ; un modérateur ou un administrateur voit
    /// comme lui hors du mode admin, et tout en mode admin ; seul le
    /// créateur peut couper le brouillard, et la carte redevient alors entière.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn under_fog_players_only_receive_what_they_discovered() {
        use crate::activity::permissions::AccessLevel;
        use crate::database::places::Place;
        use crate::test_support::{block_on, random_id};
        use mongodb::bson::{doc, oid::ObjectId};
        block_on(async {
            let universe_id = ObjectId::new();
            let creator = 9;
            let universe = crate::database::universe::Universe { weather_climate: None, year_days: None,
                universe_id, name: "Brume".into(), creator_id: creator, global_time_modifier: 100,
                time_origin_timestamp: 0, creation_timestamp: 0, fog_enabled: true, theft_delay_secs: crate::database::universe::DEFAULT_THEFT_DELAY_SECS, theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS,
            };
            universe.insert_universe().await.unwrap();
            let (a, b, c, d) = (random_id(), random_id(), random_id(), random_id());
            for (id, name) in [(a, "A"), (b, "B"), (c, "C"), (d, "D")] {
                Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id: id, role: 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
            }
            for (x, y) in [(a, b), (b, c), (c, d)] {
                crate::travel::service::tests_support_road(universe_id, random_id(), x, y, false).insert().await.unwrap();
            }
            crate::database::travel::TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![1], server_id: 1, ..Default::default() }
                .insert().await.unwrap();

            let (app, state) = app_with(Arc::default());
            let session = |user: u64, access: AccessLevel| crate::activity::session::Session { universe_id: Some(universe_id), access, ..test_session(user) };
            let player = state.sessions.create(session(1, AccessLevel::Player));
            let moderator = state.sessions.create(session(3, AccessLevel::Moderator));
            let creator_token = state.sessions.create(session(creator, AccessLevel::Player));
            let names = |v: &serde_json::Value| {
                let mut n: Vec<String> = v["places"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect();
                n.sort();
                n
            };

            let admin = state.sessions.create(session(4, AccessLevel::Admin));
            let (st, full, _) = call(app.clone(), authed("GET", "/api/map?view=admin", &moderator, None)).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(names(&full), vec!["A", "B", "C", "D"], "a moderator in admin mode sees everything");
            assert!(full["fog"].is_null());
            let png = crate::database::map_backgrounds::tests::png(30, 20);
            let bg = crate::database::map_backgrounds::set_map_background(universe_id, &png).await.unwrap();

            // Hors du mode admin, un modérateur ou un administrateur voit comme un joueur (sans
            // groupe : rien n'est découvert). Un joueur qui demande la vue admin n'obtient rien de plus.
            for (who, token) in [("moderator", &moderator), ("admin", &admin)] {
                let (_, as_player, _) = call(app.clone(), authed("GET", "/api/map", token, None)).await;
                assert!(as_player["fog"].is_object(), "{who} outside admin mode is under fog");
                assert!(names(&as_player).is_empty(), "{who} has discovered nothing");
                let (st, _, _) = call(app.clone(), authed("GET", "/api/map/background", token, None)).await;
                assert_eq!(st, StatusCode::NOT_FOUND, "{who} outside admin mode");
            }
            let (_, admin_view, _) = call(app.clone(), authed("GET", "/api/map?view=admin", &admin, None)).await;
            assert_eq!(names(&admin_view), vec!["A", "B", "C", "D"]);
            let bg_url = admin_view["background"]["url"].as_str().unwrap().to_string();
            assert!(bg_url.ends_with("&view=admin"), "{bg_url}");
            let (st, _, _) = call(app.clone(), authed("GET", &bg_url, &admin, None)).await;
            assert_eq!(st, StatusCode::OK, "the background in admin mode");
            let (_, cheat, _) = call(app.clone(), authed("GET", "/api/map?view=admin", &player, None)).await;
            assert_eq!(names(&cheat), vec!["A", "B"], "a player asking for the admin view stays under fog");
            let (st, _, _) = call(app.clone(), authed("GET", "/api/map/background?view=admin", &player, None)).await;
            assert_eq!(st, StatusCode::NOT_FOUND);

            let (_, fogged, _) = call(app.clone(), authed("GET", "/api/map", &player, None)).await;
            assert_eq!(names(&fogged), vec!["A", "B"], "here and the next place only");
            // Audits n°3, A8 et n°9, G3 : aucune liste des lieux de l'univers, et les propriétés ne
            // dévoilent pas les lieux cachés.
            let (_, spectator, _) = call(app.clone(), authed("GET", &format!("/api/property/place/{d}"), &player, None)).await;
            assert!(spectator["properties"].is_array(), "without a character: the spectator's whole map");
            let character = crate::database::characters::Character { _id: ObjectId::new(), user_id: 1, universe_id, name: "Testeur".into(), stats: vec![], description: None, image: None };
            let db = crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME);
            db.collection::<crate::database::characters::Character>(crate::database::db_namespace::CHARACTERS_COLLECTION_NAME).insert_one(&character).await.unwrap();
            let (st, _, _) = call(app.clone(), authed("GET", "/api/travel/places", &player, None)).await;
            assert_ne!(st, StatusCode::OK);
            let (st, props, _) = call(app.clone(), authed("GET", &format!("/api/property/place/{d}"), &player, None)).await;
            assert_eq!((st, props["error"].as_str()), (StatusCode::NOT_FOUND, Some("activity__place_not_found")), "a hidden place shows nothing");
            let (st, _, _) = call(app.clone(), authed("GET", &format!("/api/property/place/{a}"), &player, None)).await;
            assert_eq!(st, StatusCode::OK, "the place where the player is");
            assert_eq!(fogged["fog"]["discovered"], serde_json::json!([a.to_string()]));
            assert_eq!(fogged["fog"]["glimpsed"], serde_json::json!([b.to_string()]));
            assert!(fogged["background"].is_null());
            let (st, _, _) = call(app.clone(), authed("GET", "/api/map/background", &player, None)).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "the whole image would reveal the map");
            let (st, _, _) = call(app.clone(), authed("GET", "/api/map/background?view=admin", &moderator, None)).await;
            assert_eq!(st, StatusCode::OK);

            // Seul le créateur décide (I17).
            let (st, body, _) = call(app.clone(), authed("POST", "/api/admin/universe/fog", &player, Some(r#"{"enabled":false}"#))).await;
            assert_eq!((st, body["error"].as_str()), (StatusCode::FORBIDDEN, Some("activity__fog_creator_only")));
            let (st, _, _) = call(app.clone(), authed("POST", "/api/admin/universe/fog", &creator_token, Some(r#"{"enabled":false}"#))).await;
            assert_eq!(st, StatusCode::OK);
            let (_, clear, _) = call(app.clone(), authed("GET", "/api/map", &player, None)).await;
            assert_eq!(names(&clear), vec!["A", "B", "C", "D"]);
            assert!(clear["fog"].is_null());

            // Suppression de l'univers : créateur seulement, avec son nom exact.
            let (st, _, _) = call(app.clone(), authed("POST", "/api/admin/universe/delete", &player, Some(r#"{"name":"Brume"}"#))).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, body, _) = call(app.clone(), authed("POST", "/api/admin/universe/delete", &creator_token, Some(r#"{"name":"brume"}"#))).await;
            assert_eq!((st, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some("activity_ui__universe_delete_mismatch")));
            let (st, body, _) = call(app.clone(), authed("POST", "/api/admin/universe/delete", &creator_token, Some(r#"{"name":"Brume"}"#))).await;
            assert_eq!((st, body["result"].as_str()), (StatusCode::OK, Some("universe_delete__done")));
            let (_, after, _) = call(app.clone(), authed("GET", "/api/me/session", &creator_token, None)).await;
            assert!(after["universe"].is_null(), "the activity falls back to the screen without universe");

            let db = crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME);
            for name in ["places", "roads", "travels", "universe_maps", crate::database::db_namespace::CHARACTERS_COLLECTION_NAME] {
                db.collection::<mongodb::bson::Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }
            db.collection::<mongodb::bson::Document>("universes").delete_one(doc! {"_id": universe_id}).await.unwrap();
            let _ = db.gridfs_bucket(mongodb::options::GridFsBucketOptions::builder().bucket_name("map_backgrounds".to_string()).build())
                .delete(mongodb::bson::Bson::ObjectId(bg.file_id)).await;
        });
    }

    /// Bout en bout contre MongoDB : la route secrète inconnue n'apparaît pas dans la réponse.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn the_map_route_filters_secret_roads() {
        use crate::database::db_namespace::*;
        use crate::database::places::Place;
        use crate::database::travel::TravelGroup;
        use crate::test_support::{block_on, random_id};
        use mongodb::bson::{doc, oid::ObjectId};
        block_on(async {
            let universe_id = ObjectId::new();
            let user = random_id();
            let (a, b, c) = (random_id(), random_id(), random_id());
            for (id, name) in [(a, "A"), (b, "B"), (c, "C")] {
                Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id: id, role: 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
            }
            let (public, secret) = (random_id(), random_id());
            crate::travel::service::tests_support_road(universe_id, public, a, b, false).insert().await.unwrap();
            crate::travel::service::tests_support_road(universe_id, secret, a, c, true).insert().await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![user], server_id: 1, ..Default::default() }.insert().await.unwrap();

            let (app, state) = app_with(Arc::default());
            let token = state.sessions.create(crate::activity::session::Session { universe_id: Some(universe_id), ..test_session(user) });
            let (st, body, _) = call(app.clone(), authed("GET", "/api/map", &token, None)).await;
            let cached = crate::database::universe_maps::get_universe_map(universe_id).await.unwrap();

            let db = crate::database::db_client::get_db_client().await.database(VERSEENGINE_DB_NAME);
            for name in [PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, UNIVERSE_MAPS_COLLECTION_NAME] {
                db.collection::<mongodb::bson::Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }

            assert_eq!(st, StatusCode::OK, "{body}");
            let text = body.to_string();
            assert!(!text.contains(&secret.to_string()), "secret road leaked: {text}");
            assert!(!text.contains(&c.to_string()), "hidden place leaked: {text}");
            assert_eq!(body["roads"].as_array().unwrap().len(), 1);
            assert_eq!(body["places"].as_array().unwrap().len(), 2);
            assert_eq!(body["source"], "Computed");
            assert_eq!(cached.unwrap().positions.len(), 3, "the layout uses every place server-side");
        });
    }
}
