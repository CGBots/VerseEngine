use std::env;
use anyhow::Context as _;
use mongodb::bson::{doc, Document};
use mongodb::IndexModel;
use mongodb::options::IndexOptions;
use tokio::sync::OnceCell;
use urlencoding::encode;
use crate::database::db_namespace::{KNOWN_ROADS_COLLECTION_NAME, UNIVERSE_MAPS_COLLECTION_NAME, VERSEENGINE_DB_NAME, SERVERS_COLLECTION_NAME, ITEM_COLLECTION_NAME, STATS_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, AREAS_COLLECTION_NAME, LOOTS_COLLECTION_NAME, CRAFTS_COLLECTION_NAME, PLACED_ITEMS_COLLECTION_NAME, MUSIC_TRACKS_COLLECTION_NAME};
use crate::database::recipe::RECIPE_COLLECTION_NAME;

/// Reads a mandatory environment variable and turns its absence into a readable error
/// (instead of panicking).
fn required_env(name: &str) -> anyhow::Result<String> {
    env::var(name).map_err(|_| anyhow::anyhow!("missing environment variable {name}"))
}

/// Builds the MongoDB connection string from already-read connection parameters.
///
/// The user and the password are percent-encoded so special characters cannot break the URI.
fn build_mongo_uri(user: &str, password: &str, host: &str, port: &str, auth_source: &str) -> String {
    format!(
        "mongodb://{}:{}@{host}:{port}/?authSource={}",
        encode(user),
        encode(password),
        encode(auth_source),
    )
}

/// Connexions ouvertes au plus vers MongoDB : `MONGODB_MAX_POOL`, sinon 50 (10 à 500).
fn max_pool_size(value: Option<&str>) -> u32 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(50).clamp(10, 500)
}

/// Opens a connection to MongoDB using the `MONGODB_*` environment variables and checks that the
/// database is really reachable.
///
/// # Environment
/// - `MONGODB_USER` and `MONGODB_PASSWORD` (required)
/// - `MONGODB_HOST` (default `127.0.0.1`), `MONGODB_PORT` (default `27017`),
///   `MONGODB_AUTH_SOURCE` (default `admin`)
///
/// # Errors
/// Returns an error if a required variable is missing, if the client cannot be created or if the
/// database does not answer. The password is never part of the error message.
pub async fn connect_db() -> anyhow::Result<mongodb::Client> {
    let user = required_env("MONGODB_USER")?;
    let password = required_env("MONGODB_PASSWORD")?;
    let host = env::var("MONGODB_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = env::var("MONGODB_PORT").unwrap_or_else(|_| "27017".to_string());
    let auth_source = env::var("MONGODB_AUTH_SOURCE").unwrap_or_else(|_| "admin".to_string());
    let url = build_mongo_uri(&user, &password, &host, &port, &auth_source);

    println!("Connecting to MongoDB at {host}:{port} with authSource={auth_source}...");
    let mut options = mongodb::options::ClientOptions::parse(&url).await.with_context(|| format!("invalid MongoDB settings for {host}:{port}"))?;
    // Le pilote n'ouvre que 10 connexions par défaut, pour tous les univers à la fois (audit n°5, D1).
    options.max_pool_size = Some(max_pool_size(env::var("MONGODB_MAX_POOL").ok().as_deref()));
    crate::metrics::counters::watch_pool(&mut options);
    let client = mongodb::Client::with_options(options)
        .with_context(|| format!("cannot create the MongoDB client for {host}:{port}"))?;

    // Verify the connection by really talking to the server.
    client
        .database(VERSEENGINE_DB_NAME)
        .list_collection_names()
        .await
        .with_context(|| format!("cannot reach MongoDB at {host}:{port} (authSource={auth_source})"))?;

    println!("Connected to MongoDB successfully!");
    Ok(client)
}

/// Initializes the global MongoDB client, or returns the already initialized one.
///
/// To be called once at startup so a connection problem is reported as a normal error
/// (see `main`) rather than as a panic deep inside a command.
pub async fn init_db_client() -> anyhow::Result<mongodb::Client> {
    DB_CLIENT.get_or_try_init(connect_db).await.cloned()
}

/// Erreur passagère d'une transaction (conflit d'écriture) : la recommencer suffit.
pub fn is_transient(e: &crate::discord::poise_structs::Error) -> bool {
    e.downcast_ref::<mongodb::error::Error>().is_some_and(|e| e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR))
}

/// Fait `once` (une transaction entière, relectures comprises) et la recommence sur un conflit
/// d'écriture ou de clé : le joueur ne voit pas une erreur brute parce qu'un autre agissait au même
/// instant (audit n°6, E4).
pub async fn retrying<T, F, Fut>(mut once: F) -> Result<T, crate::discord::poise_structs::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, crate::discord::poise_structs::Error>>,
{
    let mut attempt = 1;
    loop {
        match once().await {
            Err(e) if attempt < crate::trade::service::TRANSACTION_ATTEMPTS as u32 && (is_transient(&e) || e.downcast_ref::<mongodb::error::Error>().is_some_and(crate::database::trades::is_duplicate_key)) => {
                before_retry(attempt).await;
                attempt += 1;
            }
            done => return done,
        }
    }
}

/// Courte attente avant de recommencer une transaction : de plus en plus longue, et tirée au hasard
/// pour que deux rivales ne se retrouvent pas au même instant.
pub async fn before_retry(attempt: u32) {
    let base = 20_u64 << attempt.saturating_sub(1).min(4);
    tokio::time::sleep(std::time::Duration::from_millis(base + rand::random::<u64>() % base)).await;
}

/// Creates the unique indexes the data model relies on.
///
/// A failure to create one index (for instance because existing documents already violate it) is
/// reported on stderr but does not stop the bot, as before. Only a failure to reach the database
/// is returned as an error.
pub async fn constraint() -> anyhow::Result<()> {
    let db_client = init_db_client().await?;
    let db = db_client.database(VERSEENGINE_DB_NAME);
    let unique = IndexOptions::builder().unique(true).build();

    // Une table de butin par salon ou lieu : les doublons d'avant l'index sont fusionnés.
    if let Err(e) = crate::database::loot_tables::merge_duplicates().await {
        eprintln!("Could not merge duplicate loot tables: {e:?}");
    }

    let unique_indexes: [(&str, Document); 8] = [
        (crate::database::db_namespace::LOOT_TABLES_COLLECTION_NAME, doc! {"universe_id": 1, "channel_id": 1}),
        (SERVERS_COLLECTION_NAME, doc! {"server_id": 1}),
        (ITEM_COLLECTION_NAME, doc! {"universe_id": 1, "item_name": 1}),
        (STATS_COLLECTION_NAME, doc! {"universe_id": 1, "name": 1}),
        (CHARACTERS_COLLECTION_NAME, doc! {"universe_id": 1, "user_id": 1}),
        (RECIPE_COLLECTION_NAME, doc! {"universe_id": 1, "recipe_name": 1}),
        (KNOWN_ROADS_COLLECTION_NAME, doc! {"universe_id": 1, "user_id": 1}),
        (UNIVERSE_MAPS_COLLECTION_NAME, doc! {"universe_id": 1}),
    ];

    for (collection, keys) in unique_indexes {
        let model = IndexModel::builder()
            .keys(keys)
            .options(unique.clone())
            .build();
        if let Err(e) = db.collection::<Document>(collection).create_index(model).await {
            eprintln!("Could not create the unique index on `{collection}`: {e:?}");
        }
    }

    // Un joueur n'est que dans un groupe de voyage par univers (audit n°5, I1). Partiel : un groupe
    // qui vient de perdre son dernier membre ne compte pas.
    match crate::database::travel::merge_duplicates().await {
        Ok(0) => {}
        Ok(n) => println!("{n} player(s) were in several travel groups: only the first one is kept"),
        Err(e) => eprintln!("Could not merge duplicate travel groups: {e:?}"),
    }
    let one_group = IndexOptions::builder()
        .name("one_group_per_player".to_string())
        .unique(true)
        .partial_filter_expression(doc! {"members.0": {"$exists": true}})
        .build();
    let model = IndexModel::builder().keys(doc! {"universe_id": 1, "members": 1}).options(one_group).build();
    if let Err(e) = db.collection::<Document>(TRAVELS_COLLECTION_NAME).create_index(model).await {
        eprintln!("Could not create the unique index on `{TRAVELS_COLLECTION_NAME}`: {e:?}");
    }

    // Lectures fréquentes : sans index, elles relisent la collection de tous les univers.
    for (collection, keys) in lookup_indexes() {
        if let Err(e) = db.collection::<Document>(collection).create_index(IndexModel::builder().keys(keys).build()).await {
            eprintln!("Could not create an index on `{collection}`: {e:?}");
        }
    }
    Ok(())
}

/// Index (non uniques) des recherches faites à chaque commande ou à chaque écran.
fn lookup_indexes() -> Vec<(&'static str, Document)> {
    vec![
        (TRAVELS_COLLECTION_NAME, doc! {"universe_id": 1, "actual_space_id": 1}),
        (TRAVELS_COLLECTION_NAME, doc! {"members": 1, "universe_id": 1}),
        (PLACES_COLLECTION_NAME, doc! {"universe_id": 1, "category_id": 1}),
        (ROADS_COLLECTION_NAME, doc! {"universe_id": 1, "channel_id": 1}),
        (AREAS_COLLECTION_NAME, doc! {"universe_id": 1, "channel_id": 1}),
        (LOOTS_COLLECTION_NAME, doc! {"universe_id": 1, "user_id": 1}),
        (LOOTS_COLLECTION_NAME, doc! {"is_finished": 1}),
        (CRAFTS_COLLECTION_NAME, doc! {"universe_id": 1, "user_id": 1}),
        (CRAFTS_COLLECTION_NAME, doc! {"is_finished": 1}),
        (PLACED_ITEMS_COLLECTION_NAME, doc! {"universe_id": 1, "category_id": 1}),
        (PLACED_ITEMS_COLLECTION_NAME, doc! {"universe_id": 1, "channel_id": 1}),
        (MUSIC_TRACKS_COLLECTION_NAME, doc! {"universe_id": 1}),
    ]
}

/// Returns the global MongoDB client.
///
/// `main` calls [`init_db_client`] at startup, so in production this is a plain read. If it is
/// called before (as the tests do), the client is created lazily.
///
/// # Panics
/// Only if the lazy initialization fails, i.e. when the database is unreachable and
/// [`init_db_client`] was never called. Call [`init_db_client`] first to get an error instead.
pub async fn get_db_client() -> mongodb::Client {
    DB_CLIENT
        .get_or_init(|| async {
            connect_db()
                .await
                .expect("MongoDB is not initialized: call init_db_client() at startup")
        })
        .await
        .clone()
}

pub static DB_CLIENT: OnceCell<mongodb::Client> = OnceCell::const_new();

#[cfg(test)]
mod test {
    use super::build_mongo_uri;
    use crate::database::db_client::{DB_CLIENT, connect_db};
    use crate::database::db_namespace::VERSEENGINE_DB_NAME;

    /// Ensures that the database connection initializes correctly.
    /// (Needs a reachable MongoDB configured through the `MONGODB_*` variables.)
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn test_connect_db() {
        crate::test_support::block_on(async {
            let client = DB_CLIENT.get_or_init(|| async { connect_db().await.unwrap() }).await;
            client.database(VERSEENGINE_DB_NAME).list_collection_names().await.expect("list collections");
        });
    }

    #[test]
    fn the_pool_is_wide_enough_and_bounded() {
        let size = super::max_pool_size;
        assert_eq!((size(None), size(Some("80")), size(Some("1")), size(Some("9999")), size(Some("x"))), (50, 80, 10, 500, 50));
    }

    /// Audit n°5, I1 : deux groupes ne peuvent pas porter le même joueur, même créés ensemble ; un
    /// joueur séparé de son groupe, si.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_player_is_in_one_group_only() {
        use crate::database::travel::TravelGroup;
        use mongodb::bson::{doc, oid::ObjectId};
        crate::test_support::block_on(async {
            super::constraint().await.unwrap();
            let u = ObjectId::new();
            let group = |members: Vec<u64>| TravelGroup { _id: ObjectId::new(), universe_id: u, members, ..Default::default() };
            let (a, b) = (group(vec![1, 2]), group(vec![2, 3]));
            let (a, b) = tokio::join!(a.upsert(), b.upsert());
            assert!(a.is_ok() != b.is_ok(), "one of the two");
            let coll = super::get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<TravelGroup>(crate::database::db_namespace::TRAVELS_COLLECTION_NAME);
            let left = coll.find_one(doc! {"universe_id": u}).await.unwrap().unwrap();
            // Nouveau personnage accepté : il quitte son groupe pour le sien.
            group(vec![2]).insert_alone().await.unwrap();
            assert_eq!(coll.count_documents(doc! {"universe_id": u, "members": "2"}).await.unwrap(), 1);
            assert_eq!(coll.find_one(doc! {"_id": left._id}).await.unwrap().unwrap().members.len(), 1);
            group(vec![2]).insert_alone().await.unwrap();
            assert_eq!(coll.count_documents(doc! {"universe_id": u}).await.unwrap(), 2, "his empty group is gone");
            coll.delete_many(doc! {"universe_id": u}).await.unwrap();

            // Doublon d'avant l'index : réparé au démarrage, le premier groupe est gardé.
            coll.drop_index("one_group_per_player").await.unwrap();
            let (first, second) = (group(vec![5]), group(vec![5, 6]));
            first.upsert().await.unwrap();
            second.upsert().await.unwrap();
            super::constraint().await.unwrap();
            assert_eq!(coll.find_one(doc! {"_id": first._id}).await.unwrap().unwrap().members, vec![5]);
            assert_eq!(coll.find_one(doc! {"_id": second._id}).await.unwrap().unwrap().members, vec![6]);
            assert!(group(vec![5]).upsert().await.is_err(), "the index is back");
            coll.delete_many(doc! {"universe_id": u}).await.unwrap();
        });
    }

    #[test]
    fn uri_percent_encodes_credentials() {
        let uri = build_mongo_uri("admin", "p@ss:w/rd", "db", "27017", "admin");
        assert_eq!(uri, "mongodb://admin:p%40ss%3Aw%2Frd@db:27017/?authSource=admin");
    }

    #[test]
    fn uri_uses_given_host_port_and_auth_source() {
        let uri = build_mongo_uri("u", "p", "mongo", "27018", "verse");
        assert_eq!(uri, "mongodb://u:p@mongo:27018/?authSource=verse");
    }

    #[test]
    fn required_env_reports_the_missing_variable() {
        let err = super::required_env("VERSEENGINE_TEST_SURELY_UNSET_VARIABLE").unwrap_err();
        assert!(err.to_string().contains("VERSEENGINE_TEST_SURELY_UNSET_VARIABLE"));
    }
}
