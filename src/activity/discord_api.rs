//! Appels à l'API Discord nécessaires à l'authentification de l'activité.
//! Le client secret et le token bot ne sortent jamais de ce module.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_with::{serde_as, DisplayFromStr};
use serenity::all::{GuildId, Http, UserId};

use crate::activity::config::{ActivityConfig, Secret};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug)]
pub enum DiscordError {
    /// Code OAuth refusé / instance inconnue : erreur imputable au client.
    Rejected,
    /// Discord indisponible ou réponse inattendue.
    Upstream(String),
}

#[serde_as]
#[derive(Debug, Clone, Deserialize)]
pub struct DiscordUser {
    #[serde_as(as = "DisplayFromStr")]
    pub id: u64,
    pub username: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
}

#[serde_as]
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct InstanceLocation {
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default)]
    pub guild_id: Option<u64>,
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default)]
    pub channel_id: Option<u64>,
}

#[serde_as]
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct ActivityInstance {
    pub instance_id: String,
    pub location: Option<InstanceLocation>,
    #[serde_as(as = "Vec<DisplayFromStr>")]
    #[serde(default)]
    pub users: Vec<u64>,
}

#[derive(Debug, Clone)]
pub struct MemberInfo {
    pub roles: Vec<u64>,
    pub guild_owner_id: u64,
    /// (id du rôle, permissions) pour tous les rôles de la guilde.
    pub guild_roles: Vec<(u64, u64)>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TokenGrant {
    pub access_token: String,
    pub expires_in: u64,
    pub scope: String,
}

/// Serveur où le bot est présent.
#[derive(Debug, Clone, PartialEq)]
pub struct GuildSummary {
    pub id: u64,
    pub name: String,
}

/// Nombre de salons et de rôles d'un serveur (budget de l'import, limites de Discord).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuildCounts {
    pub channels: u32,
    pub roles: u32,
}

/// Abstraction pour pouvoir tester les routes sans appeler Discord.
pub trait DiscordGateway: Send + Sync {
    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>>;
    fn current_user<'a>(&'a self, access_token: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>>;
    fn activity_instance<'a>(&'a self, instance_id: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>>;
    /// `Ok(None)` si l'utilisateur n'est pas membre de la guilde.
    fn member<'a>(&'a self, guild_id: u64, user_id: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>>;
    /// Serveurs du bot (au plus `limit`).
    fn bot_guilds<'a>(&'a self, limit: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>>;
    /// Salons et rôles actuels d'un serveur.
    fn guild_counts<'a>(&'a self, guild_id: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>>;
}

/// Rôles d'un membre et rôles de son serveur, gardés au plus [`ROLES_TTL`] : chaque requête admin
/// revérifie les droits, Discord n'est pas appelé à chaque fois. Les évènements Discord (rôle
/// retiré, permissions changées, membre parti, nouveau propriétaire) vident aussitôt le cache
/// ([`forget_member`], [`forget_guild`]) : un retrait de droits agit tout de suite ; le délai ne
/// sert que de filet si un évènement se perdait.
pub const ROLES_TTL: Duration = Duration::from_secs(30);

static MEMBER_ROLES: std::sync::LazyLock<TtlCache<(u64, u64), Vec<u64>>> = std::sync::LazyLock::new(|| TtlCache::new(ROLES_TTL));
/// (propriétaire, (id du rôle, permissions)) par serveur.
static GUILD_ROLES: std::sync::LazyLock<TtlCache<u64, (u64, Vec<(u64, u64)>)>> = std::sync::LazyLock::new(|| TtlCache::new(ROLES_TTL));

/// Rôles d'un membre changés, ou membre parti : relus chez Discord à la prochaine vérification.
pub fn forget_member(guild_id: u64, user_id: u64) { MEMBER_ROLES.remove(&(guild_id, user_id)); }

/// Rôles ou propriétaire d'un serveur changés : relus chez Discord à la prochaine vérification.
pub fn forget_guild(guild_id: u64) { GUILD_ROLES.remove(&guild_id); }

/// Le bot n'est plus sur ce serveur : plus rien n'en est gardé.
pub fn forget_server(guild_id: u64) {
    MEMBER_ROLES.remove_where(|(g, _)| *g == guild_id);
    GUILD_ROLES.remove(&guild_id);
}

/// Réponse de Discord qui dit que le membre ou le serveur n'est plus là : introuvable, ou accès
/// refusé parce que le bot a quitté le serveur (`50001`). Tout autre échec est une panne : les droits
/// déjà connus restent (audit n°11, N1).
fn is_gone(status: u16, code: isize) -> bool {
    status == 404 || (status == 403 && code == 50001)
}

fn gone(e: &serenity::Error) -> bool {
    matches!(e, serenity::Error::Http(serenity::all::HttpError::UnsuccessfulRequest(r)) if is_gone(r.status_code.as_u16(), r.error.code as isize))
}

/// Petit cache à durée de vie fixe. Une valeur lue avant un oubli n'y entre pas après lui
/// (génération), pour qu'une lecture lente ne rétablisse pas des droits retirés entre-temps.
pub struct TtlCache<K, V> {
    ttl: Duration,
    entries: std::sync::Mutex<(u64, std::collections::HashMap<K, (std::time::Instant, V)>)>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> TtlCache<K, V> {
    pub fn new(ttl: Duration) -> Self { Self { ttl, entries: Default::default() } }

    fn lock(&self) -> std::sync::MutexGuard<'_, (u64, std::collections::HashMap<K, (std::time::Instant, V)>)> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Valeur encore fraîche, ou la génération à rendre à [`TtlCache::put`] après la lecture.
    pub fn get(&self, key: &K) -> Result<V, u64> {
        let entries = self.lock();
        entries.1.get(key).filter(|(at, _)| at.elapsed() < self.ttl).map(|(_, v)| v.clone()).ok_or(entries.0)
    }

    /// Garde `value`, sauf si un oubli a eu lieu depuis `generation`.
    pub fn put(&self, generation: u64, key: K, value: V) {
        let mut entries = self.lock();
        if entries.0 != generation {
            return;
        }
        let ttl = self.ttl;
        entries.1.retain(|_, (at, _)| at.elapsed() < ttl);
        entries.1.insert(key, (std::time::Instant::now(), value));
    }

    pub fn remove(&self, key: &K) {
        let mut entries = self.lock();
        entries.0 += 1;
        entries.1.remove(key);
    }

    pub fn remove_where(&self, gone: impl Fn(&K) -> bool) {
        let mut entries = self.lock();
        entries.0 += 1;
        entries.1.retain(|k, _| !gone(k));
    }
}

pub struct LiveDiscord {
    client: reqwest::Client,
    base: String,
    client_id: u64,
    client_secret: Secret,
    bot_token: Secret,
    bot_http: Arc<Http>,
}

impl LiveDiscord {
    pub fn new(cfg: &ActivityConfig, bot_http: Arc<Http>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("VerseEngine-Activity (https://github.com/CGBots/VerseEngine)")
            .build()
            .expect("client HTTP");
        Self {
            client,
            base: cfg.discord_api_base.clone(),
            client_id: cfg.client_id,
            client_secret: cfg.client_secret.clone(),
            bot_token: cfg.bot_token.clone(),
            bot_http,
        }
    }
}

fn upstream(e: impl std::fmt::Display) -> DiscordError { DiscordError::Upstream(e.to_string()) }

#[derive(Deserialize)]
struct RawGrant {
    access_token: String,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    scope: String,
}

impl DiscordGateway for LiveDiscord {
    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>> {
        Box::pin(async move {
            let body = format!(
                "client_id={}&client_secret={}&grant_type=authorization_code&code={}",
                self.client_id,
                urlencoding::encode(self.client_secret.expose()),
                urlencoding::encode(code)
            );
            let res = self
                .client
                .post(format!("{}/oauth2/token", self.base))
                .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(body)
                .send()
                .await
                .map_err(upstream)?;
            match res.status() {
                s if s.is_success() => {
                    let g: RawGrant = res.json().await.map_err(upstream)?;
                    Ok(TokenGrant { access_token: g.access_token, expires_in: g.expires_in, scope: g.scope })
                }
                s if s.is_client_error() && s.as_u16() != 429 => Err(DiscordError::Rejected),
                s => Err(DiscordError::Upstream(format!("oauth2/token: {s}"))),
            }
        })
    }

    fn current_user<'a>(&'a self, access_token: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>> {
        Box::pin(async move {
            let res = self.client.get(format!("{}/users/@me", self.base)).bearer_auth(access_token).send().await.map_err(upstream)?;
            if res.status().as_u16() == 401 { return Err(DiscordError::Rejected); }
            if !res.status().is_success() { return Err(DiscordError::Upstream(format!("users/@me: {}", res.status()))); }
            res.json().await.map_err(upstream)
        })
    }

    fn activity_instance<'a>(&'a self, instance_id: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>> {
        Box::pin(async move {
            let url = format!(
                "{}/applications/{}/activity-instances/{}",
                self.base,
                self.client_id,
                urlencoding::encode(instance_id)
            );
            let res = self
                .client
                .get(url)
                .header(reqwest::header::AUTHORIZATION, format!("Bot {}", self.bot_token.expose()))
                .send()
                .await
                .map_err(upstream)?;
            if res.status().as_u16() == 404 { return Err(DiscordError::Rejected); }
            if !res.status().is_success() { return Err(DiscordError::Upstream(format!("activity-instances: {}", res.status()))); }
            res.json().await.map_err(upstream)
        })
    }

    fn member<'a>(&'a self, guild_id: u64, user_id: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>> {
        Box::pin(async move {
            let (guild, user) = (GuildId::new(guild_id), UserId::new(user_id));
            // Ce qui manque est lu chez Discord, les deux lectures en parallèle.
            let member = async {
                match MEMBER_ROLES.get(&(guild_id, user_id)) {
                    Ok(roles) => Ok(Some(roles)),
                    Err(generation) => match self.bot_http.get_member(guild, user).await {
                        Ok(m) => {
                            let roles: Vec<u64> = m.roles.iter().map(|r| r.get()).collect();
                            MEMBER_ROLES.put(generation, (guild_id, user_id), roles.clone());
                            Ok(Some(roles))
                        }
                        Err(e) if gone(&e) => Ok(None),
                        Err(e) => Err(upstream(e)),
                    },
                }
            };
            let server = async {
                match GUILD_ROLES.get(&guild_id) {
                    Ok(v) => Ok(Some(v)),
                    Err(generation) => {
                        let g = match self.bot_http.get_guild(guild).await {
                            Ok(g) => g,
                            Err(e) if gone(&e) => return Ok(None),
                            Err(e) => return Err(upstream(e)),
                        };
                        let v = (g.owner_id.get(), g.roles.values().map(|r| (r.id.get(), r.permissions.bits())).collect::<Vec<_>>());
                        GUILD_ROLES.put(generation, guild_id, v.clone());
                        Ok(Some(v))
                    }
                }
            };
            let (member, server) = tokio::join!(member, server);
            let Some(roles) = member? else { return Ok(None) };
            let Some((guild_owner_id, guild_roles)) = server? else { return Ok(None) };
            Ok(Some(MemberInfo { roles, guild_owner_id, guild_roles }))
        })
    }

    fn bot_guilds<'a>(&'a self, limit: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>> {
        Box::pin(async move {
            let mut out = vec![];
            let mut after = None;
            while out.len() < limit {
                let page = self
                    .bot_http
                    .get_guilds(after.map(serenity::all::GuildPagination::After), Some(200))
                    .await
                    .map_err(upstream)?;
                let last = page.last().map(|g| g.id);
                out.extend(page.into_iter().map(|g| GuildSummary { id: g.id.get(), name: g.name }));
                match last {
                    Some(id) if out.len() % 200 == 0 => after = Some(id),
                    _ => break,
                }
            }
            out.truncate(limit);
            Ok(out)
        })
    }

    fn guild_counts<'a>(&'a self, guild_id: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>> {
        Box::pin(async move {
            let channels = self.bot_http.get_channels(GuildId::new(guild_id)).await.map_err(upstream)?.len() as u32;
            let roles = self.bot_http.get_guild_roles(GuildId::new(guild_id)).await.map_err(upstream)?.len() as u32;
            Ok(GuildCounts { channels, roles })
        })
    }
}

#[cfg(test)]
mod ttl_tests {
    use super::*;

    /// Audit n°11, N1 : un bot retiré du serveur reçoit « accès refusé », ce n'est pas une panne.
    #[test]
    fn a_server_the_bot_has_left_is_not_an_outage() {
        assert!(is_gone(404, 10007), "unknown member");
        assert!(is_gone(404, 10004), "unknown server");
        assert!(is_gone(403, 50001), "missing access");
        for (status, code) in [(401, 0), (403, 0), (403, 50013), (429, 0), (500, 0), (503, 0)] {
            assert!(!is_gone(status, code), "{status} {code}");
        }
    }

    #[test]
    fn a_server_is_forgotten_with_all_its_members() {
        let cache = TtlCache::new(Duration::from_secs(60));
        for key in [(1, 10), (1, 11), (2, 10)] {
            cache.put(0, key, ());
        }
        let slow = cache.get(&(1, 12)).unwrap_err();
        cache.remove_where(|(g, _)| *g == 1);
        cache.put(slow, (1, 12), ());
        assert!([(1, 10), (1, 11), (1, 12)].iter().all(|k| cache.get(k).is_err()));
        assert!(cache.get(&(2, 10)).is_ok());
    }

    #[test]
    fn entries_expire_after_their_ttl() {
        let fresh = TtlCache::new(Duration::from_secs(60));
        fresh.put(fresh.get(&1).unwrap_err(), 1, "a");
        assert_eq!(fresh.get(&1), Ok("a"));
        assert!(fresh.get(&2).is_err());
        let stale = TtlCache::new(Duration::ZERO);
        stale.put(0, 1, "a");
        assert!(stale.get(&1).is_err());
    }

    #[test]
    fn a_read_started_before_a_forget_is_not_kept() {
        let cache = TtlCache::new(Duration::from_secs(60));
        let generation = cache.get(&1).unwrap_err();
        cache.remove(&1); // droits changés pendant la lecture chez Discord
        cache.put(generation, 1, "admin");
        assert!(cache.get(&1).is_err());
        cache.remove(&1);
        assert!(cache.get(&1).is_err());
    }
}
