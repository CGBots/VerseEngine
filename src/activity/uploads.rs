//! Lecture des grands corps de requête (musiques, cartes, fichiers d'univers) sans qu'un compte
//! ou un univers prenne la mémoire de tous (audit n°5).
//!
//! La place d'un corps est prise dans un plafond commun **au fil de sa lecture**, jamais sur sa
//! taille annoncée : une connexion muette ne réserve rien. Chaque compte et chaque serveur Discord
//! n'a qu'une part de ce plafond, et un envoi qui n'avance plus est coupé.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::{Body, Bytes, BodyDataStream};
use axum::http::StatusCode;
use futures::StreamExt;

use crate::activity::error::{ApiError, ApiResult};

/// Attente maximale entre deux morceaux d'un même corps.
const IDLE: Duration = Duration::from_secs(20);
/// Débit moyen minimal accepté, après [`GRACE`] : un corps goutte à goutte finit par être coupé.
const MIN_BYTES_PER_SEC: u64 = 32 * 1024;
const GRACE: Duration = Duration::from_secs(60);

/// Qui envoie : le compte et le serveur Discord, chacun avec sa part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sender {
    User(u64),
    Guild(u64),
}

#[derive(Default)]
struct Used {
    total: usize,
    by: HashMap<Sender, usize>,
}

/// Mémoire commune à une famille d'envois.
pub struct Pool {
    max_total: usize,
    max_each: usize,
    busy_key: &'static str,
    used: Mutex<Used>,
}

/// Places prises par un corps, rendues quand il tombe.
pub struct Lease<'a> {
    pool: &'a Pool,
    senders: [Sender; 2],
    bytes: usize,
}

impl Pool {
    pub fn new(max_total: usize, max_each: usize, busy_key: &'static str) -> Self {
        Self { max_total, max_each, busy_key, used: Mutex::default() }
    }

    pub fn lease(&self, user_id: u64, guild_id: u64) -> Lease<'_> {
        Lease { pool: self, senders: [Sender::User(user_id), Sender::Guild(guild_id)], bytes: 0 }
    }

    /// Lit `body` (au plus `max` octets) et rend ses octets avec la place qu'ils occupent, à
    /// garder jusqu'à la fin de leur traitement.
    pub async fn read(&self, body: Body, announced: Option<usize>, max: usize, user_id: u64, guild_id: u64) -> ApiResult<(Bytes, Lease<'_>)> {
        self.read_within(body, announced, max, user_id, guild_id, IDLE).await
    }

    async fn read_within(&self, body: Body, announced: Option<usize>, max: usize, user_id: u64, guild_id: u64, idle: Duration) -> ApiResult<(Bytes, Lease<'_>)> {
        let too_large = || ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "activity__payload_too_large");
        let too_slow = || ApiError::new(StatusCode::REQUEST_TIMEOUT, "activity__upload_too_slow");
        if announced.is_some_and(|n| n > max) {
            return Err(too_large());
        }
        let mut lease = self.lease(user_id, guild_id);
        // Capacité d'un coup : pas de recopie en route. Le système ne donne la mémoire qu'à
        // l'écriture, une annonce sans octets n'en occupe donc pas.
        let mut out: Vec<u8> = Vec::with_capacity(announced.unwrap_or(0));
        let mut stream: BodyDataStream = body.into_data_stream();
        let started = tokio::time::Instant::now();
        loop {
            let chunk = match tokio::time::timeout(idle, stream.next()).await {
                Err(_) => return Err(too_slow()),
                Ok(None) => break,
                Ok(Some(Err(_))) => return Err(ApiError::bad_request("activity__invalid_request")),
                Ok(Some(Ok(c))) => c,
            };
            if out.len() + chunk.len() > max {
                return Err(too_large());
            }
            lease.grow(chunk.len())?;
            out.extend_from_slice(&chunk);
            let late = started.elapsed().saturating_sub(GRACE);
            if (out.len() as u64) < late.as_secs() * MIN_BYTES_PER_SEC {
                return Err(too_slow());
            }
        }
        Ok((Bytes::from(out), lease))
    }
}

impl Lease<'_> {
    fn grow(&mut self, bytes: usize) -> ApiResult<()> {
        let mut used = self.pool.used.lock().unwrap_or_else(|p| p.into_inner());
        let fits = used.total + bytes <= self.pool.max_total && self.senders.iter().all(|s| used.by.get(s).copied().unwrap_or(0) + bytes <= self.pool.max_each);
        if !fits {
            return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, self.pool.busy_key));
        }
        used.total += bytes;
        for s in self.senders {
            *used.by.entry(s).or_default() += bytes;
        }
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut used = self.pool.used.lock().unwrap_or_else(|p| p.into_inner());
        used.total -= self.bytes;
        for s in self.senders {
            if let Some(n) = used.by.get_mut(&s) {
                *n -= self.bytes;
                if *n == 0 {
                    used.by.remove(&s);
                }
            }
        }
    }
}

/// Taille annoncée par la requête.
pub fn announced(headers: &axum::http::HeaderMap) -> Option<usize> {
    headers.get(axum::http::header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> Pool {
        Pool::new(100, 60, "activity__import_busy")
    }

    fn body(n: usize) -> Body {
        Body::from(vec![1u8; n])
    }

    /// Une connexion muette ne prend rien, puis elle est coupée.
    #[tokio::test]
    async fn a_silent_upload_reserves_nothing_and_is_cut() {
        let p = pool();
        let silent = Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
        let stuck = p.read_within(silent, Some(60), 60, 1, 1, Duration::from_millis(80));
        let honest = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            p.read(body(60), Some(60), 60, 2, 2).await.map(|(b, _)| b.len())
        };
        let (stuck, honest) = tokio::join!(stuck, honest);
        assert_eq!(stuck.err().map(|e| e.key), Some("activity__upload_too_slow".into()));
        assert_eq!(honest.ok(), Some(60));
    }

    /// Un compte ou un serveur ne prend que sa part ; tout est rendu à la fin.
    #[tokio::test]
    async fn each_account_and_guild_has_its_share() {
        let p = pool();
        let first = p.read(body(50), None, 60, 1, 10).await.unwrap();
        assert!(p.read(body(20), None, 60, 1, 11).await.is_err(), "same account");
        assert!(p.read(body(20), None, 60, 2, 10).await.is_err(), "same guild");
        let second = p.read(body(50), None, 60, 3, 12).await.unwrap();
        assert!(p.read(body(1), None, 60, 4, 13).await.is_err(), "nothing left");
        assert!(p.read(body(61), None, 60, 4, 13).await.is_err_and(|e| e.key == "activity__payload_too_large"));
        drop((first, second));
        let used = p.used.lock().unwrap();
        assert!(used.total == 0 && used.by.is_empty());
    }
}
