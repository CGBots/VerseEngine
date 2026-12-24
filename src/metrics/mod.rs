//! Sondes de surveillance : `GET /metrics` au format texte de Prometheus (`docs/MONITORING.md`).
//!
//! Éteintes par défaut (`METRICS_BIND` absent). Elles ont leur propre port, à part de l'activité, et
//! un jeton dès que ce port n'est pas réservé à la machine. Presque tout est lu au moment de la
//! demande dans ce que le bot tient déjà en mémoire ; la base n'est interrogée qu'une fois toutes les
//! [`collect::DB_TTL`]. Aucun nom ni identifiant de joueur, de serveur ou d'univers n'en sort.

mod collect;
pub mod counters;
mod edition;
mod system;
mod text;

use std::net::SocketAddr;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

pub use collect::{activity_started, discord_ready};

/// Longueur minimale du jeton.
const MIN_TOKEN: usize = 24;

#[derive(Debug, PartialEq)]
enum ConfigError {
    /// `METRICS_BIND` absent : pas de sondes.
    Disabled,
    Bind,
    TokenMissing,
    TokenTooShort,
}

#[derive(Debug)]
struct Config {
    bind: SocketAddr,
    /// Empreinte du jeton attendu.
    token: Option<[u8; 32]>,
}

fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

impl Config {
    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let value = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let bind: SocketAddr = value("METRICS_BIND").ok_or(ConfigError::Disabled)?.parse().map_err(|_| ConfigError::Bind)?;
        let token = value("METRICS_TOKEN");
        match &token {
            Some(t) if t.len() < MIN_TOKEN => return Err(ConfigError::TokenTooShort),
            None if !bind.ip().is_loopback() => return Err(ConfigError::TokenMissing),
            _ => {}
        }
        Ok(Self { bind, token: token.as_deref().map(digest) })
    }
}

/// Démarre les sondes si `METRICS_BIND` est défini. Une erreur de réglage n'arrête pas le bot.
pub fn spawn() {
    let cfg = match Config::from_lookup(|k| std::env::var(k).ok()) {
        Ok(c) => c,
        Err(ConfigError::Disabled) => return,
        Err(e) => {
            tracing::error!(?e, "sondes : réglage invalide, /metrics non démarré (docs/MONITORING.md)");
            return;
        }
    };
    std::sync::LazyLock::force(&collect::STARTED);
    counters::enable();
    tokio::spawn(async move {
        let listener = match tokio::net::TcpListener::bind(cfg.bind).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(error = %e, bind = %cfg.bind, "sondes : impossible d'écouter");
                return;
            }
        };
        tracing::info!(bind = %cfg.bind, "sondes : /metrics démarré");
        if let Err(e) = axum::serve(listener, router(cfg.token)).await {
            tracing::error!(error = %e, "sondes : arrêt du serveur");
        }
    });
}

fn router(token: Option<[u8; 32]>) -> axum::Router {
    axum::Router::new().route("/metrics", axum::routing::get(metrics)).with_state(token)
}

/// Les empreintes sont comparées, pas les jetons : la durée ne dit rien du jeton.
fn authorized(token: Option<[u8; 32]>, headers: &HeaderMap) -> bool {
    let Some(expected) = token else { return true };
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).is_some_and(|t| digest(t.trim()) == expected)
}

async fn metrics(State(token): State<Option<[u8; 32]>>, headers: HeaderMap) -> Response {
    if !authorized(token, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], collect::page().await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef01234567";

    fn config(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::from_lookup(|k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
    }

    #[test]
    fn a_port_open_to_others_needs_a_token() {
        assert_eq!(config(&[]).unwrap_err(), ConfigError::Disabled);
        assert_eq!(config(&[("METRICS_BIND", " ")]).unwrap_err(), ConfigError::Disabled);
        assert_eq!(config(&[("METRICS_BIND", "9464")]).unwrap_err(), ConfigError::Bind);
        assert_eq!(config(&[("METRICS_BIND", "0.0.0.0:9464")]).unwrap_err(), ConfigError::TokenMissing);
        assert_eq!(config(&[("METRICS_BIND", "0.0.0.0:9464"), ("METRICS_TOKEN", "court")]).unwrap_err(), ConfigError::TokenTooShort);
        assert!(config(&[("METRICS_BIND", "0.0.0.0:9464"), ("METRICS_TOKEN", TOKEN)]).unwrap().token.is_some());
        assert!(config(&[("METRICS_BIND", "127.0.0.1:9464")]).unwrap().token.is_none());
    }

    #[tokio::test]
    async fn the_page_is_refused_without_the_token() {
        let app = router(Some(digest(TOKEN)));
        for auth in [None, Some("Bearer autre"), Some(TOKEN), Some("Bearer ")] {
            let mut req = Request::builder().uri("/metrics");
            if let Some(a) = auth {
                req = req.header("authorization", a);
            }
            let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{auth:?}");
            assert!(to_bytes(res.into_body(), 1024).await.unwrap().is_empty());
        }
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn the_page_is_readable_by_prometheus() {
        crate::test_support::block_on(async {
            crate::audit::Audit::new(mongodb::bson::oid::ObjectId::new(), "test.metrics").write().await.unwrap();
            let req = Request::builder().uri("/metrics").header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
            let res = router(Some(digest(TOKEN))).oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let page = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
            println!("{page}");
            let mut typed = std::collections::HashSet::new();
            for line in page.lines() {
                if let Some(rest) = line.strip_prefix("# TYPE ") {
                    assert!(typed.insert(rest.split(' ').next().unwrap()), "declared twice: {line}");
                } else if !line.starts_with('#') {
                    let (name, value) = line.rsplit_once(' ').unwrap();
                    value.parse::<f64>().unwrap_or_else(|_| panic!("{line}"));
                    let family = name.split('{').next().unwrap();
                    let base = ["_bucket", "_sum", "_count"].iter().find_map(|s| family.strip_suffix(s)).unwrap_or(family);
                    assert!(typed.contains(family) || typed.contains(base), "no type: {line}");
                }
            }
            for name in ["ve_database_up 1", "ve_active_players{window=\"5m\"}", "ve_operations{kind=\"trade\"}", "ve_universes ", "ve_servers{state=\"linked\"}", "ve_host_load1 ", "ve_actions_total{kind=\"test.metrics\"} 1\n", "ve_actions_total{kind=\"craft.done\"} ", "ve_database_connections_max 50\n", "ve_database_connection_wait_seconds_count ", "process_resident_memory_bytes "] {
                assert!(page.contains(name), "{name} is missing from:\n{page}");
            }
        });
    }
}
