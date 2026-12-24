//! Collection `activity_sessions` : sessions de l'activité encore valides, relues au démarrage pour
//! qu'un redémarrage du bot ne déconnecte personne. Seule l'empreinte du jeton y figure ; MongoDB
//! efface une session expirée (index TTL).

use std::time::{Duration, Instant};

use mongodb::bson::{doc, DateTime};
use mongodb::options::IndexOptions;
use mongodb::{Collection, IndexModel};
use serde::{Deserialize, Serialize};

use crate::activity::permissions::AccessLevel;
use crate::activity::session::{token_digest, Session, SessionStore};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{ACTIVITY_SESSIONS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[derive(Serialize, Deserialize)]
struct StoredSession {
    /// Empreinte SHA-256 du jeton (hexadécimal).
    _id: String,
    user_id: String,
    username: String,
    guild_id: String,
    instance_id: String,
    locale: String,
    access: AccessLevel,
    expires_at: DateTime,
}

async fn collection() -> Collection<StoredSession> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(ACTIVITY_SESSIONS_COLLECTION_NAME)
}

pub async fn ensure_indexes() {
    let model = IndexModel::builder()
        .keys(doc! {"expires_at": 1})
        .options(IndexOptions::builder().expire_after(Duration::ZERO).build())
        .build();
    if let Err(e) = collection().await.create_index(model).await {
        tracing::warn!(error = %e, "activity: index des sessions non créé");
    }
}

/// Garde la session (nouvelle ou prolongée) ; celle qu'elle remplace est effacée.
pub async fn save(token: &str, s: &Session) -> mongodb::error::Result<()> {
    let remaining = s.expires_at.saturating_duration_since(Instant::now());
    let stored = StoredSession {
        _id: token_digest(token),
        user_id: s.user_id.to_string(),
        username: s.username.clone(),
        guild_id: s.guild_id.to_string(),
        instance_id: s.instance_id.clone(),
        locale: s.locale.to_string(),
        access: s.access,
        expires_at: DateTime::from_millis(DateTime::now().timestamp_millis() + remaining.as_millis() as i64),
    };
    let coll = collection().await;
    coll.delete_many(doc! {"user_id": &stored.user_id, "instance_id": &stored.instance_id, "_id": {"$ne": &stored._id}}).await?;
    coll.replace_one(doc! {"_id": &stored._id}, &stored).upsert(true).await.map(|_| ())
}

/// Efface une session close (membre parti du serveur) : un redémarrage ne la rétablit pas.
pub async fn delete(token: &str) -> mongodb::error::Result<()> {
    collection().await.delete_one(doc! {"_id": token_digest(token)}).await.map(|_| ())
}

/// Efface les sessions d'un serveur que le bot a quitté.
pub async fn delete_guild(guild_id: u64) -> mongodb::error::Result<()> {
    collection().await.delete_many(doc! {"guild_id": guild_id.to_string()}).await.map(|_| ())
}

/// Remet en mémoire les sessions encore valides. L'univers est relu : le serveur a pu être relié.
pub async fn restore_all(store: &SessionStore) -> mongodb::error::Result<usize> {
    use futures::TryStreamExt;
    let mut cursor = collection().await.find(doc! {"expires_at": {"$gt": DateTime::now()}}).await?;
    let mut n = 0;
    while let Some(d) = cursor.try_next().await? {
        let (Ok(user_id), Ok(guild_id)) = (d.user_id.parse(), d.guild_id.parse()) else { continue };
        let remaining = d.expires_at.timestamp_millis() - DateTime::now().timestamp_millis();
        let Ok(remaining) = u64::try_from(remaining) else { continue };
        let universe_id = crate::database::server::get_server_by_id(guild_id).await?.map(|s| s.universe_id);
        let session = Session {
            user_id,
            username: d.username,
            guild_id,
            universe_id,
            instance_id: d.instance_id,
            locale: crate::activity::http::normalize_locale(Some(&d.locale)),
            access: d.access,
            // Un rôle a pu changer pendant l'arrêt : relu à la première requête (audit n°9, G4).
            recheck: Some(Instant::now()),
            expires_at: Instant::now(),
        };
        store.restore(&d._id, session, Duration::from_millis(remaining));
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::session::test_session;
    use crate::test_support::{block_on, random_id};

    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn sessions_are_found_again_after_a_restart() {
        block_on(async {
            let user = random_id();
            let store = SessionStore::new(Duration::from_secs(60));
            let old = store.create(test_session(user));
            save(&old, &store.get(&old).unwrap()).await.unwrap();
            // Nouvelle session du même joueur dans la même instance : l'ancienne est effacée.
            let token = store.create(test_session(user));
            save(&token, &store.get(&token).unwrap()).await.unwrap();
            let after = SessionStore::new(Duration::from_secs(60));
            assert!(restore_all(&after).await.unwrap() >= 1);
            assert_eq!(after.get(&token).unwrap().user_id, user);
            assert!(after.get(&old).is_none());
            assert!(after.get(&token).unwrap().recheck.is_some(), "rights are read again (audit n°9, G4)");
            collection().await.delete_many(doc! {"user_id": user.to_string()}).await.unwrap();
        });
    }

    /// Audit n°11, N1.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_server_without_the_bot_is_not_found_again() {
        block_on(async {
            let (user, left, kept) = (random_id(), random_id(), random_id());
            let store = SessionStore::new(Duration::from_secs(60));
            let mut tokens = vec![];
            for (guild_id, instance) in [(left, "i-1"), (kept, "i-2")] {
                let t = store.create(Session { guild_id, instance_id: instance.into(), ..test_session(user) });
                save(&t, &store.get(&t).unwrap()).await.unwrap();
                tokens.push(t);
            }
            delete_guild(left).await.unwrap();
            let after = SessionStore::new(Duration::from_secs(60));
            restore_all(&after).await.unwrap();
            assert!(after.get(&tokens[0]).is_none());
            assert!(after.get(&tokens[1]).is_some());
            delete_guild(kept).await.unwrap();
        });
    }
}
