//! Collection `player_channels` : dernier salon d'un lieu où chaque joueur a écrit. C'est son salon
//! « local » : les effets d'objets de niveau `local` s'y appliquent et y comptent pour lui. Sans
//! message depuis son arrivée dans le lieu, son salon est le salon d'arrivée (salon central).

use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::Collection;
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::VERSEENGINE_DB_NAME;

const COLLECTION: &str = "player_channels";

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PlayerChannel {
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    /// Catégorie du lieu où le message a été écrit.
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub channel_id: u64,
}

async fn collection() -> Collection<PlayerChannel> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(COLLECTION)
}

/// Retient le salon où le joueur vient d'écrire (un document par joueur et par univers).
pub async fn set(universe_id: ObjectId, user_id: u64, place_id: u64, channel_id: u64) -> mongodb::error::Result<()> {
    let entry = PlayerChannel { universe_id, user_id, place_id, channel_id };
    collection().await.replace_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}, entry).upsert(true).await.map(|_| ())
}

pub async fn get(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<PlayerChannel>> {
    collection().await.find_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}).await
}

/// Salon « local » du joueur dans le lieu `category_id` : le dernier où il a écrit dans ce lieu, sinon le salon
/// central (salon d'arrivée).
pub fn local_channel(last: Option<&PlayerChannel>, category_id: u64, central_channel_id: Option<u64>) -> Option<u64> {
    match last {
        Some(c) if c.place_id == category_id => Some(c.channel_id),
        _ => central_channel_id,
    }
}

pub async fn delete_universe(universe_id: ObjectId) -> mongodb::error::Result<()> {
    collection().await.delete_many(doc! {"universe_id": universe_id}).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_channel_is_the_last_one_written_in_this_place() {
        let here = PlayerChannel { universe_id: ObjectId::new(), user_id: 1, place_id: 10, channel_id: 12 };
        let elsewhere = PlayerChannel { place_id: 20, channel_id: 21, ..here.clone() };
        assert_eq!(local_channel(Some(&here), 10, Some(11)), Some(12));
        assert_eq!(local_channel(Some(&elsewhere), 10, Some(11)), Some(11));
        assert_eq!(local_channel(None, 10, Some(11)), Some(11));
    }
}
