//! Avatars Discord des autres joueurs (liste des présents de l'activité). Lus chez Discord au
//! besoin et gardés 30 minutes, absence d'avatar comprise : un rafraîchissement de l'activité ne
//! refait pas d'appel.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use serenity::all::{Http, UserId};

const TTL: Duration = Duration::from_secs(30 * 60);

static CACHE: Lazy<Mutex<HashMap<u64, (Option<String>, Instant)>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// Adresse de l'avatar d'un utilisateur (`hash` Discord), au format accepté par la CSP des activités.
pub fn avatar_url(user_id: u64, hash: &str) -> String {
    format!("https://cdn.discordapp.com/avatars/{user_id}/{hash}.png?size=64")
}

/// Avatar de `user_id`, `None` s'il n'en a pas ou si Discord ne répond pas (l'échec n'est pas
/// gardé : réessayé au prochain appel).
pub async fn avatar_of(http: &Arc<Http>, user_id: u64) -> Option<String> {
    if let Some((url, at)) = CACHE.lock().ok()?.get(&user_id) {
        if at.elapsed() < TTL {
            return url.clone();
        }
    }
    let user = http.get_user(UserId::new(user_id)).await.ok()?;
    let url = user.avatar.map(|h| avatar_url(user_id, &h.to_string()));
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|_, (_, at)| at.elapsed() < TTL);
        cache.insert(user_id, (url.clone(), Instant::now()));
    }
    url
}

#[cfg(test)]
mod tests {
    #[test]
    fn urls_follow_the_activity_csp() {
        assert_eq!(super::avatar_url(42, "abc"), "https://cdn.discordapp.com/avatars/42/abc.png?size=64");
    }
}
