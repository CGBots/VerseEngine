//! Service de l'éditeur de statistiques : lecture des usages, création, modification,
//! suppression ; journal et évènements. Utilisé par `/stat` et par l'API de l'activité
//! (`docs/activity/STATS_SPEC.md`).

use futures::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId, Bson, Document};
use mongodb::{ClientSession, Collection};

use crate::audit::Audit;
use crate::database::db_client::get_db_client;
use crate::database::characters::Character;
use crate::database::db_namespace::*;
use crate::database::modifiers::{Modifier, ModifierLevel};
use crate::database::stats::{Stat, StatValue};
use crate::discord::poise_structs::Error;
use crate::stats_admin::logic::{self, display_value, BaseImpact, CharacterScan, ModRef, StatDraft, StatKind, StatUses, UsageScan};

/// Tentatives d'une transaction interrompue par un conflit d'écriture.
const TRANSACTION_ATTEMPTS: u32 = 3;

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn coll(name: &str) -> impl std::future::Future<Output = Collection<Document>> + '_ {
    async move { get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(name) }
}

async fn stats_coll() -> Collection<Stat> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Stat>(STATS_COLLECTION_NAME)
}

async fn characters_coll() -> Collection<Character> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Character>(CHARACTERS_COLLECTION_NAME)
}

/// Statistiques de l'univers, triées par nom (sans casse).
pub async fn stats_of(universe_id: ObjectId) -> Result<Vec<Stat>, Error> {
    let mut stats: Vec<Stat> = stats_coll().await.find(doc! {"universe_id": universe_id}).await?.try_collect().await?;
    stats.sort_by_key(|s| s.name.to_lowercase());
    Ok(stats)
}

/// Statistique de l'univers par identifiant.
pub async fn stat_of(universe_id: ObjectId, stat_id: ObjectId) -> Result<Stat, Error> {
    Ok(stats_coll().await.find_one(doc! {"_id": stat_id, "universe_id": universe_id}).await?.ok_or("stat_admin__not_found")?)
}

/// Statistique désignée par son identifiant (autocomplétion) ou son nom (sans casse).
pub fn resolve<'a>(stats: &'a [Stat], input: &str) -> Option<&'a Stat> {
    let input = input.trim();
    ObjectId::parse_str(input).ok().and_then(|id| stats.iter().find(|s| s._id == id)).or_else(|| stats.iter().find(|s| logic::same_name(&s.name, input)))
}

// ---------------------------------------------------------------------------
// Usages
// ---------------------------------------------------------------------------

fn mod_refs(list: Option<&Vec<Bson>>, id_field: &str) -> Vec<ModRef> {
    list.into_iter()
        .flatten()
        .filter_map(|m| m.as_document())
        .filter_map(|m| {
            let stat_id = m.get_object_id(id_field).ok()?;
            let end = match m.get("end_timestamp") {
                Some(Bson::Int64(i)) => Some((*i).max(0) as u64),
                Some(Bson::Int32(i)) => Some((*i).max(0) as u64),
                Some(Bson::Double(f)) => Some(f.max(0.0) as u64),
                _ => None,
            };
            Some(ModRef { stat_id, end })
        })
        .collect()
}

async fn modifier_holders(collection: &str, universe_id: ObjectId) -> Result<Vec<Vec<ModRef>>, Error> {
    let docs: Vec<Document> = coll(collection).await.find(doc! {"universe_id": universe_id, "modifiers.0": {"$exists": true}}).projection(doc! {"modifiers": 1}).await?.try_collect().await?;
    Ok(docs.iter().map(|d| mod_refs(d.get_array("modifiers").ok(), "stat_id")).collect())
}

/// Lit tout ce qui peut viser une statistique dans l'univers.
pub async fn scan(universe_id: ObjectId) -> Result<UsageScan, Error> {
    let items: Vec<Document> = coll(ITEM_COLLECTION_NAME).await.find(doc! {"universe_id": universe_id, "effects.0": {"$exists": true}}).projection(doc! {"item_name": 1, "effects.stat_id": 1}).await?.try_collect().await?;
    let characters: Vec<Document> = coll(CHARACTERS_COLLECTION_NAME).await.find(doc! {"universe_id": universe_id}).projection(doc! {"stats._id": 1, "stats.name": 1, "stats.modifiers": 1}).await?.try_collect().await?;
    Ok(UsageScan {
        items: items
            .iter()
            .map(|d| (d.get_str("item_name").unwrap_or_default().to_string(), mod_refs(d.get_array("effects").ok(), "stat_id").into_iter().map(|m| m.stat_id).collect()))
            .collect(),
        characters: characters
            .iter()
            .map(|d| {
                let stats: Vec<&Document> = d.get_array("stats").map(|a| a.iter().filter_map(|s| s.as_document()).collect()).unwrap_or_default();
                CharacterScan {
                    copies: stats.iter().map(|s| (s.get_object_id("_id").ok(), s.get_str("name").unwrap_or_default().to_string())).collect(),
                    modifiers: stats.iter().flat_map(|s| mod_refs(s.get_array("modifiers").ok(), "stat_id")).collect(),
                }
            })
            .collect(),
        places: modifier_holders(PLACES_COLLECTION_NAME, universe_id).await?,
        areas: modifier_holders(AREAS_COLLECTION_NAME, universe_id).await?,
        roads: modifier_holders(ROADS_COLLECTION_NAME, universe_id).await?,
        stats: modifier_holders(STATS_COLLECTION_NAME, universe_id).await?,
    })
}

/// Une statistique et ses usages.
#[derive(Debug, Clone)]
pub struct StatRow {
    pub stat: Stat,
    pub uses: StatUses,
}

/// Statistiques de l'univers (triées par nom) avec leurs usages.
pub async fn list(universe_id: ObjectId) -> Result<Vec<StatRow>, Error> {
    let stats = stats_of(universe_id).await?;
    let scan = scan(universe_id).await?;
    let now = now_secs();
    Ok(stats
        .into_iter()
        .map(|stat| {
            let uses = logic::uses_of(&scan, stat._id, &stat.name, now);
            StatRow { stat, uses }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Écritures
// ---------------------------------------------------------------------------

fn bson_of(v: &StatValue) -> Bson {
    mongodb::bson::to_bson(v).unwrap_or(Bson::Null)
}

fn opt_bson(v: &Option<StatValue>) -> Bson {
    v.as_ref().map(bson_of).unwrap_or(Bson::Null)
}

fn is_duplicate(e: &mongodb::error::Error) -> bool {
    matches!(e.kind.as_ref(), mongodb::error::ErrorKind::Write(mongodb::error::WriteFailure::WriteError(w)) if w.code == 11000)
}

/// Joueurs de l'univers (ceux qui ont un personnage).
async fn players_of(universe_id: ObjectId) -> Vec<u64> {
    let Ok(cursor) = coll(CHARACTERS_COLLECTION_NAME).await.find(doc! {"universe_id": universe_id}).projection(doc! {"user_id": 1}).await else { return vec![] };
    let docs: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    docs.iter().filter_map(|d| d.get_str("user_id").ok()?.parse().ok()).collect()
}

/// Après une écriture : les fiches et les effets d'objets sont relus par tous les joueurs ; si la
/// vitesse a changé, les groupes en route recalculent leur étape.
fn after_change(universe_id: ObjectId, speed: bool) {
    tokio::spawn(async move {
        let users = players_of(universe_id).await;
        if !users.is_empty() {
            use crate::activity::events::{notify_users, EventKind};
            notify_users(EventKind::CharacterUpdated, universe_id, users.clone());
            notify_users(EventKind::InventoryUpdated, universe_id, users);
        }
        if speed {
            crate::travel::logic::refresh_moving_groups_of(universe_id).await;
        }
    });
}

/// Crée une statistique (`by` : l'administrateur).
pub async fn create(universe_id: ObjectId, by: u64, draft: StatDraft) -> Result<Stat, Error> {
    let all = stats_of(universe_id).await?;
    logic::check_draft(&draft, None, &all)?;
    let stat = Stat { _id: ObjectId::new(), universe_id, name: draft.name, base_value: draft.base, formula: None, min: draft.min, max: draft.max, modifiers: vec![], hidden: draft.hidden.unwrap_or(false) };
    match stats_coll().await.insert_one(&stat).await {
        Ok(_) => {}
        Err(e) if is_duplicate(&e) => return Err("stat_admin__name_taken".into()),
        Err(e) => return Err(e.into()),
    }
    Audit::new(universe_id, "settings.stat_create")
        .by(by)
        .target("stat", stat._id.to_hex(), stat.name.clone())
        .detail("type", StatKind::of(&stat.base_value).as_str())
        .detail("base", display_value(Some(&stat.base_value)))
        .detail("min", display_value(stat.min.as_ref()))
        .detail("max", display_value(stat.max.as_ref()))
        .detail("hidden", if stat.hidden { "true" } else { "false" })
        .record();
    after_change(universe_id, logic::is_speed(&stat.name));
    Ok(stat)
}

/// Entrée `settings.stat_update` : seulement ce qui a changé. `None` si rien n'a changé.
pub fn update_audit(before: &Stat, after: &Stat, by: u64) -> Option<Audit> {
    let a = Audit::new(after.universe_id, "settings.stat_update")
        .by(by)
        .target("stat", after._id.to_hex(), after.name.clone())
        .change("name", before.name.clone(), after.name.clone())
        .change("type", StatKind::of(&before.base_value).as_str(), StatKind::of(&after.base_value).as_str())
        .change("base", display_value(Some(&before.base_value)), display_value(Some(&after.base_value)))
        .change("min", display_value(before.min.as_ref()), display_value(after.min.as_ref()))
        .change("max", display_value(before.max.as_ref()), display_value(after.max.as_ref()))
        .change("hidden", before.hidden.to_string(), after.hidden.to_string());
    a.has_details().then_some(a)
}

/// Copies de la statistique dans les fiches : même `_id`, ou même nom (fiches anciennes).
fn copy_filter(stat_id: ObjectId, name: &str) -> Document {
    doc! {"$or": [{"s._id": stat_id}, {"s.name": name}]}
}

async fn run_update(session: &mut ClientSession, before: &Stat, after: &Stat) -> mongodb::error::Result<()> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let stats = db.collection::<Document>(STATS_COLLECTION_NAME);
    let characters = db.collection::<Document>(CHARACTERS_COLLECTION_NAME);
    let u = after.universe_id;
    stats
        .update_one(
            doc! {"_id": after._id, "universe_id": u},
            doc! {"$set": {"name": &after.name, "base_value": bson_of(&after.base_value), "min": opt_bson(&after.min), "max": opt_bson(&after.max), "hidden": after.hidden}},
        )
        .session(&mut *session)
        .await?;
    if before.name != after.name {
        characters
            .update_many(doc! {"universe_id": u, "stats": {"$elemMatch": {"$or": [{"_id": after._id}, {"name": &before.name}]}}}, doc! {"$set": {"stats.$[s].name": &after.name}})
            .array_filters(vec![copy_filter(after._id, &before.name)])
            .session(&mut *session)
            .await?;
        rename_in_formulas(session, u, &before.name, &after.name).await?;
    }
    // Les valeurs des personnages ne sont jamais modifiées (décision du 01/12/2026) : voir
    // [`impact_of`] pour prévenir l'admin.
    Ok(())
}

/// Réécrit les formules qui citent la statistique par son nom : conditions de franchissement des
/// routes et actions d'objets (condition, chance, valeurs des effets).
async fn rename_in_formulas(session: &mut ClientSession, u: ObjectId, old: &str, new: &str) -> mongodb::error::Result<()> {
    use crate::utility::formula::rename_stat;
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let roads = db.collection::<Document>(ROADS_COLLECTION_NAME);
    let found: Vec<Document> = roads.find(doc! {"universe_id": u, "crossing": {"$type": "string"}}).projection(doc! {"crossing": 1}).session(&mut *session).await?.stream(&mut *session).try_collect().await?;
    for r in found {
        let (Ok(id), Ok(text)) = (r.get_object_id("_id"), r.get_str("crossing")) else { continue };
        let renamed = rename_stat(text, old, new);
        if renamed != text {
            roads.update_one(doc! {"_id": id}, doc! {"$set": {"crossing": renamed}}).session(&mut *session).await?;
        }
    }
    let actions = db.collection::<crate::item::action::ItemAction>(ITEM_ACTIONS_COLLECTION_NAME);
    let all: Vec<crate::item::action::ItemAction> = actions.find(doc! {"universe_id": u}).session(&mut *session).await?.stream(&mut *session).try_collect().await?;
    for a in all {
        let mut b = a.clone();
        let fix = |f: &mut Option<String>| *f = f.as_deref().map(|t| rename_stat(t, old, new));
        fix(&mut b.condition);
        fix(&mut b.chance);
        for e in b.effects.iter_mut().chain(b.fail_effects.iter_mut()) {
            e.amount = rename_stat(&e.amount, old, new);
        }
        if b != a {
            actions.replace_one(doc! {"_id": a.item_id}, &b).session(&mut *session).await?;
        }
    }
    Ok(())
}

/// Personnages de l'univers et leur valeur propre pour la statistique (copie désignée par `_id`
/// ou par son nom), lus après l'enregistrement.
pub async fn impact_of(stat: &Stat) -> Result<BaseImpact, Error> {
    let docs: Vec<Document> = coll(CHARACTERS_COLLECTION_NAME).await
        .find(doc! {"universe_id": stat.universe_id})
        .projection(doc! {"name": 1, "stats._id": 1, "stats.name": 1, "stats.base_value": 1})
        .await?
        .try_collect()
        .await?;
    let characters: Vec<(String, Option<StatValue>)> = docs
        .iter()
        .map(|d| {
            let own = d.get_array("stats").ok().into_iter().flatten().filter_map(|s| s.as_document()).find_map(|s| {
                let is_copy = s.get_object_id("_id").ok() == Some(stat._id) || s.get_str("name").ok() == Some(stat.name.as_str());
                is_copy.then(|| s.get("base_value").and_then(|b| mongodb::bson::from_bson::<StatValue>(b.clone()).ok())).flatten()
            });
            (d.get_str("name").unwrap_or_default().to_string(), own)
        })
        .collect();
    Ok(logic::base_impact(&characters, stat))
}

/// Résultat d'une modification.
#[derive(Debug, Clone)]
pub struct Updated {
    pub stat: Stat,
    /// Base, type ou bornes changés : qui garde sa propre valeur, qui suit la nouvelle base.
    /// `None` pour un simple renommage.
    pub impact: Option<BaseImpact>,
}

/// Modifie une statistique (nom, type numérique, base, bornes ; la formule est conservée).
pub async fn update(universe_id: ObjectId, by: u64, stat_id: ObjectId, draft: StatDraft) -> Result<Updated, Error> {
    let before = stat_of(universe_id, stat_id).await?;
    let all = stats_of(universe_id).await?;
    logic::check_draft(&draft, Some(&before), &all)?;
    let after = Stat { name: draft.name, base_value: draft.base, min: draft.min, max: draft.max, hidden: draft.hidden.unwrap_or(before.hidden), ..before.clone() };

    let client = get_db_client().await;
    let mut attempt = 1;
    loop {
        let mut session = client.start_session().await?;
        session.start_transaction().await?;
        match run_update(&mut session, &before, &after).await {
            Ok(()) => match crate::trade::service::commit(&mut session).await {
                Ok(()) => break,
                Err(e) if is_duplicate(&e) => return Err("stat_admin__name_taken".into()),
                Err(e) => return Err(e.into()),
            },
            Err(e) => {
                let _ = session.abort_transaction().await;
                if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS {
                    attempt += 1;
                    continue;
                }
                if is_duplicate(&e) {
                    return Err("stat_admin__name_taken".into());
                }
                return Err(e.into());
            }
        }
    }
    if let Some(entry) = update_audit(&before, &after, by) {
        entry.record();
    }
    after_change(universe_id, logic::is_speed(&after.name));
    let impact = if logic::base_matters(&before, &after) {
        // Lecture seule : un échec ne remet pas en cause l'enregistrement.
        impact_of(&after).await.map_err(|e| tracing::warn!(error = %e, "stats : impact non calculé")).ok()
    } else {
        None
    };
    Ok(Updated { stat: after, impact })
}

// ---------------------------------------------------------------------------
// Valeurs des personnages (statistiques cachées)
// ---------------------------------------------------------------------------

/// Valeur d'une statistique pour un personnage, avant tout modificateur.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterValue {
    pub user_id: u64,
    pub name: String,
    pub value: StatValue,
    /// Sa propre valeur ; sinon il suit la base de l'univers.
    pub own: bool,
}

fn is_copy(s: &Stat, stat: &Stat) -> bool {
    s._id == stat._id || s.name == stat.name
}

/// Valeurs des personnages de l'univers, triées par nom.
pub async fn values_of(stat: &Stat) -> Result<Vec<CharacterValue>, Error> {
    let characters: Vec<Character> = characters_coll().await.find(doc! {"universe_id": stat.universe_id}).await?.try_collect().await?;
    let mut out: Vec<CharacterValue> = characters
        .into_iter()
        .map(|c| {
            let own = c.stats.iter().find(|s| is_copy(s, stat)).map(|s| s.base_value.clone());
            CharacterValue { user_id: c.user_id, name: c.name, own: own.is_some(), value: own.unwrap_or_else(|| stat.base_value.clone()) }
        })
        .collect();
    out.sort_by_key(|v| v.name.to_lowercase());
    Ok(out)
}

/// Règle la valeur d'une statistique cachée pour le personnage de `user_id` (ses modificateurs en
/// cours sont gardés). Renvoie le nom du personnage.
pub async fn set_value(universe_id: ObjectId, by: u64, stat_id: ObjectId, user_id: u64, value: StatValue) -> Result<String, Error> {
    let stat = stat_of(universe_id, stat_id).await?;
    logic::check_value(&stat, &value)?;
    let character = crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.ok_or("resolve_stat__character_not_found")?;
    let before = character.stats.iter().find(|s| is_copy(s, &stat)).map_or(&stat.base_value, |s| &s.base_value).clone();
    let same = Bson::Array(vec![Bson::Document(doc! {"_id": stat._id}), Bson::Document(doc! {"name": &stat.name})]);
    let coll = coll(CHARACTERS_COLLECTION_NAME).await;
    let updated = coll
        .update_one(doc! {"_id": character._id, "stats": {"$elemMatch": {"$or": same.clone()}}}, doc! {"$set": {"stats.$.base_value": bson_of(&value)}})
        .await?;
    if updated.matched_count == 0 {
        // Fiche plus ancienne que la statistique : elle reçoit sa copie.
        let copy = Stat { base_value: value.clone(), modifiers: vec![], ..stat.clone() };
        coll.update_one(doc! {"_id": character._id, "stats": {"$not": {"$elemMatch": {"$or": same}}}}, doc! {"$push": {"stats": mongodb::bson::to_bson(&copy)?}}).await?;
    }
    Audit::new(universe_id, "settings.stat_value")
        .by(by)
        .target("player", user_id, character.name.clone())
        .detail("stat", stat.name.clone())
        .change("value", display_value(Some(&before)), display_value(Some(&value)))
        .record();
    Ok(character.name)
}

/// Donne au personnage sa copie des statistiques que visent ces effets (cachées ou non) : les
/// effets d'un joueur sont rangés sur sa copie, et une fiche plus ancienne que la statistique
/// n'en a pas (l'effet serait perdu sans erreur). La copie part de la valeur de l'univers.
pub async fn add_effect_copies(character: &mut Character, effects: &[Modifier]) -> Result<(), Error> {
    for m in effects.iter().filter(|m| matches!(m.level, ModifierLevel::Player)) {
        if character.stats.iter().any(|s| s._id == m.stat_id) {
            continue;
        }
        if let Ok(stat) = stat_of(character.universe_id, m.stat_id).await {
            character.stats.push(Stat { modifiers: vec![], ..stat });
        }
    }
    Ok(())
}

/// Ce que la suppression a nettoyé.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Cleaned {
    /// Objets dont des effets ont été retirés.
    pub items: u64,
    /// Documents (lieux, zones, routes, statistiques, fiches) dont des modificateurs ont été retirés.
    pub modifier_holders: u64,
    /// Fiches dont la copie de la statistique a été retirée.
    pub character_values: u64,
}

/// Issue d'une demande de suppression.
#[derive(Debug, Clone)]
pub enum DeleteOutcome {
    Deleted { name: String, cleaned: Cleaned },
    /// Refusée : la statistique est utilisée (et la suppression n'est pas forcée).
    InUse(StatUses),
}

async fn run_delete(session: &mut ClientSession, stat: &Stat) -> mongodb::error::Result<Cleaned> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let (u, id) = (stat.universe_id, stat._id);
    let mut cleaned = Cleaned::default();
    db.collection::<Document>(STATS_COLLECTION_NAME).delete_one(doc! {"_id": id, "universe_id": u}).session(&mut *session).await?;
    cleaned.items = db
        .collection::<Document>(ITEM_COLLECTION_NAME)
        .update_many(doc! {"universe_id": u, "effects.stat_id": id}, doc! {"$pull": {"effects": {"stat_id": id}}})
        .session(&mut *session)
        .await?
        .modified_count;
    for name in [PLACES_COLLECTION_NAME, AREAS_COLLECTION_NAME, ROADS_COLLECTION_NAME, STATS_COLLECTION_NAME] {
        cleaned.modifier_holders += db
            .collection::<Document>(name)
            .update_many(doc! {"universe_id": u, "modifiers.stat_id": id}, doc! {"$pull": {"modifiers": {"stat_id": id}}})
            .session(&mut *session)
            .await?
            .modified_count;
    }
    let characters = db.collection::<Document>(CHARACTERS_COLLECTION_NAME);
    cleaned.character_values = characters
        .update_many(doc! {"universe_id": u, "stats": {"$elemMatch": {"$or": [{"_id": id}, {"name": &stat.name}]}}}, doc! {"$pull": {"stats": {"$or": [{"_id": id}, {"name": &stat.name}]}}})
        .session(&mut *session)
        .await?
        .modified_count;
    cleaned.modifier_holders += characters
        .update_many(doc! {"universe_id": u, "stats.modifiers.stat_id": id}, doc! {"$pull": {"stats.$[].modifiers": {"stat_id": id}}})
        .session(&mut *session)
        .await?
        .modified_count;
    Ok(cleaned)
}

/// Supprime une statistique. Sans `force`, refusée si elle est utilisée ([`StatUses::blocking`]) ;
/// `speed` ne se supprime jamais.
pub async fn delete(universe_id: ObjectId, by: u64, stat_id: ObjectId, force: bool) -> Result<DeleteOutcome, Error> {
    let stat = stat_of(universe_id, stat_id).await?;
    if logic::is_speed(&stat.name) {
        return Err("stat_admin__speed_protected".into());
    }
    let uses = logic::uses_of(&scan(universe_id).await?, stat._id, &stat.name, now_secs());
    if uses.blocking() && !force {
        return Ok(DeleteOutcome::InUse(uses));
    }
    let client = get_db_client().await;
    let mut attempt = 1;
    let cleaned = loop {
        let mut session = client.start_session().await?;
        session.start_transaction().await?;
        match run_delete(&mut session, &stat).await {
            Ok(cleaned) => {
                crate::trade::service::commit(&mut session).await?;
                break cleaned;
            }
            Err(e) => {
                let _ = session.abort_transaction().await;
                if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS {
                    attempt += 1;
                    continue;
                }
                return Err(e.into());
            }
        }
    };
    let n = |v: u64| v.min(i64::MAX as u64) as i64;
    Audit::new(universe_id, "settings.stat_delete")
        .by(by)
        .target("stat", stat._id.to_hex(), stat.name.clone())
        .detail("force", force)
        .detail("cleaned_items", n(cleaned.items))
        .detail("cleaned_modifiers", n(cleaned.modifier_holders))
        .detail("cleaned_characters", n(cleaned.character_values))
        .record();
    after_change(universe_id, false);
    Ok(DeleteOutcome::Deleted { name: stat.name, cleaned })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::modifiers::ModifierType;
    use crate::database::stats::SPEED_STAT;
    use crate::test_support::{block_on, random_id};

    fn stat(name: &str, base: StatValue) -> Stat {
        Stat { _id: ObjectId::new(), universe_id: ObjectId::new(), name: name.into(), base_value: base, formula: Some("x".into()), min: None, max: None, modifiers: vec![], hidden: false }
    }

    #[test]
    fn only_changed_fields_are_journaled() {
        let before = stat("Force", StatValue::I64(1));
        assert!(update_audit(&before, &before.clone(), 1).is_none());
        let after = Stat { name: "Puissance".into(), max: Some(StatValue::I64(10)), ..before.clone() };
        let a = update_audit(&before, &after, 7).unwrap();
        let e = a.entry();
        assert_eq!(e.kind, "settings.stat_update");
        assert_eq!(e.details, doc! {"name": {"before": "Force", "after": "Puissance"}, "max": {"before": "—", "after": "10"}});
        assert_eq!(e.target.as_ref().map(|t| (t.kind.as_str(), t.name.as_str())), Some(("stat", "Puissance")));
    }

    #[test]
    fn stats_are_found_by_id_or_name() {
        let stats = vec![stat("Force", StatValue::I64(1)), stat(SPEED_STAT, StatValue::I64(3))];
        assert_eq!(resolve(&stats, "force").map(|s| s.name.as_str()), Some("Force"));
        assert_eq!(resolve(&stats, &stats[1]._id.to_hex()).map(|s| s.name.as_str()), Some(SPEED_STAT));
        assert!(resolve(&stats, "Agilité").is_none());
    }

    #[test]
    fn modifiers_are_read_from_documents() {
        let id = ObjectId::new();
        let list = vec![Bson::Document(doc! {"stat_id": id, "end_timestamp": 5_i64}), Bson::Document(doc! {"stat_id": id, "end_timestamp": Bson::Null}), Bson::Document(doc! {"nope": 1})];
        assert_eq!(mod_refs(Some(&list), "stat_id"), vec![ModRef { stat_id: id, end: Some(5) }, ModRef { stat_id: id, end: None }]);
        assert!(mod_refs(None, "stat_id").is_empty());
    }

    // ---- intégration (base de test) ----

    async fn insert_universe() -> ObjectId {
        let universe_id = ObjectId::new();
        coll(UNIVERSES_COLLECTION_NAME).await
            .insert_one(doc! {"_id": universe_id, "name": "Stats test", "creator_id": "1", "global_time_modifier": "100", "time_origin_timestamp": "0", "creation_timestamp": "0"})
            .await
            .unwrap();
        universe_id
    }

    async fn cleanup(universe_id: ObjectId) {
        for name in [STATS_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME, ITEM_COLLECTION_NAME, PLACES_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME] {
            let _ = coll(name).await.delete_many(doc! {"universe_id": universe_id}).await;
        }
        let _ = coll(UNIVERSES_COLLECTION_NAME).await.delete_one(doc! {"_id": universe_id}).await;
    }

    fn draft(name: &str, base: StatValue, min: Option<StatValue>, max: Option<StatValue>) -> StatDraft {
        StatDraft { name: name.into(), kind: StatKind::of(&base), base, min, max, hidden: None }
    }

    /// Création, renommage (copies des fiches suivies), passage en décimal (copies converties),
    /// suppression refusée puis forcée (effets, modificateurs et copies nettoyés), `speed` protégée.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn stats_are_created_renamed_converted_and_deleted() {
        block_on(async {
            let u = insert_universe().await;
            let result = async {
                let speed = create(u, 1, draft(SPEED_STAT, StatValue::I64(3), Some(StatValue::I64(0)), Some(StatValue::I64(999)))).await.unwrap();
                let force = create(u, 1, draft("Force", StatValue::I64(2), Some(StatValue::I64(0)), None)).await.unwrap();
                assert_eq!(create(u, 1, draft("FORCE", StatValue::I64(1), None, None)).await.unwrap_err().to_string(), "stat_admin__name_taken");

                // Fiche avec une copie de Force et un modificateur ; objet et lieu qui la visent.
                let user = random_id();
                let m = Modifier { stat_id: force._id, value: StatValue::I64(1), modifier_type: ModifierType::Flats, end_timestamp: None, source: ObjectId::new(), level: ModifierLevel::Player };
                let mut copy = force.clone();
                copy.base_value = StatValue::I64(7);
                copy.modifiers = vec![m.clone()];
                let character = crate::database::characters::Character { _id: ObjectId::new(), user_id: user, universe_id: u, name: "Alice".into(), stats: vec![copy, speed.clone()], description: None, image: None };
                get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<crate::database::characters::Character>(CHARACTERS_COLLECTION_NAME).insert_one(&character).await.unwrap();
                coll(ITEM_COLLECTION_NAME).await
                    .insert_one(doc! {"_id": ObjectId::new(), "universe_id": u, "item_name": "Potion", "effects": [mongodb::bson::to_bson(&m).unwrap()]})
                    .await
                    .unwrap();
                coll(PLACES_COLLECTION_NAME).await
                    .insert_one(doc! {"_id": ObjectId::new(), "universe_id": u, "name": "Port", "modifiers": [mongodb::bson::to_bson(&m).unwrap()]})
                    .await
                    .unwrap();

                // `speed` : plafond retiré, nom protégé.
                let edited = update(u, 1, speed._id, draft(SPEED_STAT, StatValue::I64(3), Some(StatValue::I64(0)), None)).await.unwrap();
                assert_eq!(edited.stat.max, None);
                // Alice a sa propre vitesse (copie) : elle ne suit pas la base, on le signale.
                let impact = edited.impact.unwrap();
                assert_eq!((impact.keep.len(), impact.keep[0].name.as_str(), impact.follow), (1, "Alice", 0));
                assert_eq!(update(u, 1, speed._id, draft("vitesse", StatValue::I64(3), None, None)).await.unwrap_err().to_string(), "stat_admin__speed_protected");
                assert_eq!(delete(u, 1, speed._id, true).await.unwrap_err().to_string(), "stat_admin__speed_protected");

                // Renommage seul : pas d'impact annoncé ; la copie suit le nom.
                let renamed = update(u, 1, force._id, draft("Puissance", StatValue::I64(2), Some(StatValue::I64(0)), None)).await.unwrap();
                assert!(renamed.impact.is_none());
                // Passage en décimal, nouvelle base, maximum : la valeur propre d'Alice ne change pas.
                let retyped = update(u, 1, force._id, draft("Puissance", StatValue::F64(4.0), Some(StatValue::F64(0.0)), Some(StatValue::F64(5.0)))).await.unwrap();
                assert_eq!(retyped.stat.formula, None);
                let impact = retyped.impact.unwrap();
                assert_eq!(impact.keep, vec![crate::stats_admin::logic::OwnValue { name: "Alice".into(), value: StatValue::I64(7), clamped: true }]);
                let ch = crate::database::characters::get_character_by_user_id(u, user).await.unwrap().unwrap();
                let c = ch.stats.iter().find(|s| s._id == force._id).unwrap();
                assert_eq!((c.name.as_str(), &c.base_value), ("Puissance", &StatValue::I64(7)), "value never modified");
                assert_eq!(ch.stats.iter().find(|s| s._id == speed._id).unwrap().name, SPEED_STAT, "other copies untouched");

                // Usages, refus, puis suppression forcée.
                let rows = list(u).await.unwrap();
                let row = rows.iter().find(|r| r.stat._id == force._id).unwrap();
                assert_eq!(row.uses.items, vec!["Potion".to_string()]);
                assert_eq!((row.uses.modifiers.characters, row.uses.modifiers.places, row.uses.character_values), (1, 1, 1));
                assert!(matches!(delete(u, 1, force._id, false).await.unwrap(), DeleteOutcome::InUse(_)));
                assert!(stat_of(u, force._id).await.is_ok(), "nothing deleted");
                let DeleteOutcome::Deleted { name, cleaned } = delete(u, 1, force._id, true).await.unwrap() else { panic!("forced") };
                assert_eq!(name, "Puissance");
                assert_eq!(cleaned, Cleaned { items: 1, modifier_holders: 1, character_values: 1 });
                let ch = crate::database::characters::get_character_by_user_id(u, user).await.unwrap().unwrap();
                assert_eq!(ch.stats.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec![SPEED_STAT]);
                let list_after = list(u).await.unwrap();
                assert_eq!(list_after.len(), 1);
                assert_eq!(coll(ITEM_COLLECTION_NAME).await.count_documents(doc! {"universe_id": u, "effects.stat_id": force._id}).await.unwrap(), 0);
                assert_eq!(coll(PLACES_COLLECTION_NAME).await.count_documents(doc! {"universe_id": u, "modifiers.stat_id": force._id}).await.unwrap(), 0);

                // Statistique cachée créée après la fiche : réglée par joueur, dans ses bornes.
                let mut d = draft("Karma", StatValue::I64(0), Some(StatValue::I64(-5)), Some(StatValue::I64(5)));
                d.hidden = Some(true);
                let karma = create(u, 1, d).await.unwrap();
                assert!(!values_of(&karma).await.unwrap()[0].own);
                assert_eq!(set_value(u, 1, karma._id, user, StatValue::I64(9)).await.unwrap_err().to_string(), "stat_admin__value_out_of_bounds");
                assert_eq!(set_value(u, 1, speed._id, user, StatValue::I64(4)).await.unwrap_err().to_string(), "stat_admin__not_hidden");
                for v in [3, -2] {
                    assert_eq!(set_value(u, 1, karma._id, user, StatValue::I64(v)).await.unwrap(), "Alice");
                    assert_eq!(values_of(&karma).await.unwrap(), vec![CharacterValue { user_id: user, name: "Alice".into(), value: StatValue::I64(v), own: true }]);
                }
                let ch = crate::database::characters::get_character_by_user_id(u, user).await.unwrap().unwrap();
                assert_eq!(ch.stats.iter().filter(|s| s.name == "Karma").count(), 1, "one copy only");
                // Modifier sans préciser `hidden` la laisse cachée.
                let kept = update(u, 1, karma._id, draft("Karma", StatValue::I64(1), None, None)).await.unwrap();
                assert!(kept.stat.hidden && stat_of(u, karma._id).await.unwrap().hidden);

                // Statistique booléenne visible créée après la fiche : un effet « vrai 30s » (pancake)
                // lui donne une copie et s'applique ; la valeur finale est un booléen.
                let crossing = create(u, 1, draft("Franchissement", StatValue::Bool(false), None, None)).await.unwrap();
                let now = chrono::Utc::now().timestamp() as u64;
                let set = Modifier { stat_id: crossing._id, value: StatValue::Bool(true), modifier_type: ModifierType::Set, end_timestamp: Some(now + 30), source: ObjectId::new(), level: ModifierLevel::Player };
                let mut ch = crate::database::characters::get_character_by_user_id(u, user).await.unwrap().unwrap();
                add_effect_copies(&mut ch, &[set.clone()]).await.unwrap();
                ch.stats.iter_mut().find(|s| s._id == crossing._id).expect("copy added").modifiers.push(set);
                ch.update().await.unwrap();
                assert_eq!(stat_of(u, crossing._id).await.unwrap().resolve_detailed(0, user).await.unwrap().value, StatValue::Bool(true));

                // Une statistique inutilisée se supprime sans forcer.
                let free = create(u, 1, draft("Charisme", StatValue::Bool(false), None, None)).await.unwrap();
                assert!(matches!(delete(u, 1, free._id, false).await.unwrap(), DeleteOutcome::Deleted { .. }));
            }
            .await;
            cleanup(u).await;
            result
        });
    }
}
