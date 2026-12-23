//! Utiliser un objet sur quelqu'un, sur soi ou sur le lieu (`docs/activity/ITEM_ACTION_SPEC.md`).
//! Service partagé par `/item appliquer` et l'activité.

use std::collections::HashMap;

use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use rand::RngExt;

use crate::database::characters::Character;
use crate::database::db_namespace::{STATS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::inventory::{HolderType, Inventory};
use crate::database::item_actions;
use crate::database::modifiers::{Modifier, ModifierLevel, ModifierType};
use crate::database::stats::{Stat, StatValue};
use crate::database::travel::{SpaceType, TravelGroup};
use crate::discord::poise_structs::Error;
use crate::item::action::{ActionEffect, ActionTarget, EffectMode, ItemAction};
use crate::utility::formula::{stat_key, Formula, Roll, Value, Who};

/// Un effet appliqué, pour l'annonce.
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedEffect {
    pub target: ActionTarget,
    /// Personnage touché (lanceur ou cible) ; aucun pour le lieu, la zone ou l'univers.
    pub character: Option<String>,
    pub stat: String,
    pub mode: EffectMode,
    /// Valeur calculée (pour un effet immédiat : la variation réellement appliquée).
    pub value: f64,
    /// Valeur imposée (`Set`, `Assign`) telle qu'affichée : « vrai », « mage », « 10 ».
    pub shown: Option<String>,
    pub duration_secs: Option<u64>,
    /// Statistique cachée : absente de l'annonce publique.
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub struct UseOutcome {
    pub item_name: String,
    pub caster_name: String,
    /// Personne visée, si ce n'est pas le lanceur.
    pub target_name: Option<String>,
    pub success: bool,
    /// Chance de réussite (0-100) et jet (1-100), s'il y avait une formule de réussite.
    pub chance: Option<(u32, u32)>,
    pub effects: Vec<AppliedEffect>,
    pub rolls: Vec<Roll>,
    #[cfg_attr(not(test), allow(dead_code))] // lu par les tests
    pub consumed: bool,
    #[cfg_attr(not(test), allow(dead_code))] // lu par les tests
    pub cooldown_until: Option<u64>,
    /// Salon où annoncer le résultat : route, ou salon central du lieu.
    pub channel_id: Option<u64>,
}

fn now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// Même endroit : même lieu ou même route, et le même groupe s'il est en route.
fn same_spot(a: &TravelGroup, b: &TravelGroup) -> bool {
    if a._id == b._id {
        return true;
    }
    a.actual_space_type == b.actual_space_type && a.actual_space_id == b.actual_space_id && !a.is_in_move && !b.is_in_move
}

fn stat_value(v: &StatValue) -> Value {
    match v {
        StatValue::I64(i) => Value::Num(*i as f64),
        StatValue::F64(f) => Value::Num(*f),
        StatValue::Bool(b) => Value::Bool(*b),
        StatValue::String(s) => Value::Text(s.clone()),
    }
}

/// Formules d'une action : condition, réussite, valeurs des effets.
fn formulas(a: &ItemAction) -> Result<Vec<Formula>, Error> {
    let mut texts: Vec<&str> = a.condition.iter().chain(a.chance.iter()).map(String::as_str).collect();
    texts.extend(a.effects.iter().chain(a.fail_effects.iter()).map(|e| e.amount.as_str()));
    texts.into_iter().map(|t| Formula::parse(t).map_err(|_| Error::from("item_action__broken"))).collect()
}

/// Deux statistiques s'écrivent pareil dans une formule.
pub const AMBIGUOUS_STAT: &str = "formula__ambiguous_stat";

/// Valeurs des statistiques citées par les formules, pour le lanceur et la cible.
pub(crate) async fn values(universe_stats: &[Stat], refs: &[(Who, String)], space_id: u64, people: [(&Character, Who); 2]) -> Result<HashMap<(Who, String), Value>, Error> {
    let mut out = HashMap::new();
    for (who, key) in refs {
        if out.contains_key(&(*who, key.clone())) {
            continue;
        }
        let mut named = universe_stats.iter().filter(|s| stat_key(&s.name) == *key);
        let Some(stat) = named.next() else { continue };
        // Deux statistiques d'avant l'audit n°8 (F3) portent ce nom : aucune ne décide à la place de l'autre.
        if named.next().is_some() {
            return Err(AMBIGUOUS_STAT.into());
        }
        let ch = people.iter().find(|(_, w)| w == who).map(|(c, _)| *c).ok_or("item_action__broken")?;
        // Valeur finale, effets compris (texte et booléen : la dernière valeur imposée).
        let value = stat_value(&stat.clone().resolve(space_id, ch.user_id).await?.0);
        out.insert((*who, key.clone()), value);
    }
    Ok(out)
}

/// Valeur imposée dans le type de la statistique : booléen (vrai si non nul / non vide), texte,
/// ou nombre ramené dans ses bornes.
pub fn imposed_value(stat: &Stat, v: &Value) -> Option<StatValue> {
    Some(match &stat.base_value {
        StatValue::Bool(_) => StatValue::Bool(v.truthy()),
        StatValue::String(_) => StatValue::String(match v {
            Value::Text(t) => t.clone(),
            Value::Bool(b) => (if *b { "vrai" } else { "faux" }).to_string(),
            Value::Num(n) => n.to_string(),
        }),
        StatValue::I64(_) => StatValue::I64(bounded(stat, v.num().ok()?).round() as i64),
        StatValue::F64(_) => StatValue::F64(bounded(stat, v.num().ok()?)),
    })
}

fn show_value(v: &StatValue) -> String {
    match v {
        StatValue::Bool(b) => (if *b { "vrai" } else { "faux" }).to_string(),
        StatValue::String(t) => t.clone(),
        StatValue::I64(i) => i.to_string(),
        StatValue::F64(f) => f.to_string(),
    }
}

/// Copie de la statistique sur la fiche (ajoutée si la fiche est plus ancienne que la statistique).
pub(crate) fn sheet_stat<'a>(ch: &'a mut Character, stat: &Stat) -> &'a mut Stat {
    if let Some(i) = ch.stats.iter().position(|s| s._id == stat._id) {
        return &mut ch.stats[i];
    }
    ch.stats.push(Stat { modifiers: vec![], ..stat.clone() });
    ch.stats.last_mut().expect("pushed")
}

/// Changement d'une statistique d'une fiche, rejoué sur la fiche relue dans la transaction.
enum SheetChange {
    Assign(StatValue),
    Add(f64),
    Modifier(Modifier),
}

impl SheetChange {
    /// Renvoie la variation réelle (immédiat), bornes comprises.
    fn apply(&self, ch: &mut Character, stat: &Stat) -> f64 {
        let copy = sheet_stat(ch, stat);
        match self {
            SheetChange::Assign(v) => copy.base_value = v.clone(),
            SheetChange::Add(v) => {
                let before = copy.base_value.as_f64();
                let after = bounded(stat, before + v);
                copy.base_value = match stat.base_value {
                    StatValue::I64(_) => StatValue::I64(after.round() as i64),
                    _ => StatValue::F64(after),
                };
                return copy.base_value.as_f64() - before;
            }
            SheetChange::Modifier(m) => copy.modifiers.push(m.clone()),
        }
        0.0
    }
}

fn bounded(stat: &Stat, v: f64) -> f64 {
    let lo = stat.min.as_ref().map(|m| m.as_f64()).unwrap_or(f64::NEG_INFINITY);
    let hi = stat.max.as_ref().map(|m| m.as_f64()).unwrap_or(f64::INFINITY);
    v.max(lo).min(hi)
}

/// Utilise un objet de l'inventaire de `caster` sur `target` (un joueur au même endroit ;
/// aucun, ou lui-même : sur soi). Condition fausse : rien n'est dépensé.
pub async fn use_item(universe_id: ObjectId, caster: u64, item_id: ObjectId, target: Option<u64>, spot: crate::item::spot::UseSpot) -> Result<UseOutcome, Error> {
    use crate::database::characters::get_character_by_user_id;

    // Un usage à la fois pour le lanceur et la cible : la condition et les montants sont calculés sur
    // des fiches que personne d'autre ne change avant l'écriture (audit n°6, E2).
    let locks = crate::occupation::lock_pair(universe_id, caster, target.unwrap_or(caster)).await;
    let mut caster_ch = get_character_by_user_id(universe_id, caster).await?.ok_or("item_action__no_character")?;
    crate::trade::service::ensure_not_trading(universe_id, caster).await?;
    crate::theft::service::ensure_not_stealing(universe_id, caster).await?;
    let item = crate::database::items::get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("item_action__no_item")?;
    let action = item_actions::get(item_id).await?.ok_or("item_action__not_usable")?;
    let held: u64 = Inventory::get_by_holder(universe_id, caster_ch._id, HolderType::Character).await?.iter().filter(|i| i.item_id == item_id).map(|i| i.quantity).sum();
    if held == 0 {
        return Err("item_action__no_item".into());
    }
    let t = now();
    if item_actions::cooldown_until(universe_id, caster, item_id).await?.is_some_and(|u| u > t) {
        return Err("item_action__cooldown".into());
    }

    let group = crate::database::travel::get_group_of_user(universe_id, caster).await?;
    let target = target.filter(|u| *u != caster);
    let mut target_ch = match target {
        Some(u) => {
            let ch = get_character_by_user_id(universe_id, u).await?.ok_or("item_action__target_not_found")?;
            let other = crate::database::travel::get_group_of_user(universe_id, u).await?;
            match (&group, &other) {
                (Some(a), Some(b)) if same_spot(a, b) => {}
                _ => return Err("item_action__target_not_here".into()),
            }
            Some(ch)
        }
        None => None,
    };

    let parsed = formulas(&action)?;
    let refs: Vec<(Who, String)> = parsed.iter().flat_map(|f| f.refs()).collect();
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("item_action__no_character")?;
    // Variables natives (heure, groupe, présents, lieu, en_route, objet("…")) : celles du lanceur,
    // avant que l'objet utilisé ne soit dépensé.
    let cited: Vec<String> = parsed.iter().flat_map(|f| f.items()).collect();
    let ctx = crate::utility::formula_context::context_for(&universe, group.as_ref(), caster_ch._id, &cited, t).await?;
    let universe_stats: Vec<Stat> = futures::TryStreamExt::try_collect(universe.get_stats().await?).await?;
    let space_id = group.as_ref().map(|g| g.actual_space_id).unwrap_or(0);
    let vars = {
        let tgt = target_ch.as_ref().unwrap_or(&caster_ch);
        values(&universe_stats, &refs, space_id, [(&caster_ch, Who::Caster), (tgt, Who::Target)]).await?
    };
    let var = |w: Who, n: &str| vars.get(&(w, n.to_string())).cloned();
    // Générateur repris à chaque jet : rien de non-`Send` n'est gardé d'un `await` à l'autre.
    let mut roll = |n: u32| rand::rng().random_range(1..=n.max(1));
    let mut rolls = Vec::new();
    let run = |f: &str, roll: &mut dyn FnMut(u32) -> u32, rolls: &mut Vec<Roll>| -> Result<Value, Error> {
        Formula::parse(f).and_then(|f| f.eval_at(&var, &ctx, roll, rolls)).map_err(|e| Error::from(match e.key {
            "formula__division_by_zero" => "item_action__division_by_zero",
            "formula__no_clock" => "item_action__no_clock",
            _ => "item_action__broken",
        }))
    };

    if let Some(c) = &action.condition {
        if !run(c, &mut roll, &mut rolls)?.truthy() {
            return Err("item_action__condition_failed".into());
        }
    }
    let (success, chance) = match &action.chance {
        Some(c) => {
            let pct = run(c, &mut roll, &mut rolls)?.num().map_err(|_| Error::from("item_action__broken"))?;
            let pct = if pct.is_finite() { pct.round().clamp(0.0, 100.0) as u32 } else { 0 };
            let dice: u32 = roll(100);
            (dice <= pct, Some((pct, dice)))
        }
        None => (true, None),
    };

    // Lieu, route et salons du lanceur (`item::spot`).
    let effects: &[ActionEffect] = if success { &action.effects } else { &action.fail_effects };
    let mut position = crate::item::spot::Position::locate(universe_id, caster, spot).await?;
    let mut touched_spot = false;

    let mut applied = Vec::new();
    let mut universe_mods: Vec<Modifier> = Vec::new();
    // Changements des fiches (`true` : la cible), rejoués dans la transaction.
    let mut sheet_changes: Vec<(bool, &Stat, SheetChange)> = Vec::new();
    for e in effects {
        let Some(stat) = universe_stats.iter().find(|s| s._id == e.stat_id) else { continue };
        let computed = run(&e.amount, &mut roll, &mut rolls)?;
        let imposed = matches!(e.mode, EffectMode::Set | EffectMode::Assign);
        // Valeur imposée : convertie dans le type de la statistique.
        let set_value = if imposed { Some(imposed_value(stat, &computed).ok_or("item_action__broken")?) } else { None };
        let value = match &set_value {
            Some(v) => v.as_f64(),
            None => computed.num().map_err(|_| Error::from("item_action__broken"))?,
        };
        if !value.is_finite() {
            return Err("item_action__broken".into());
        }
        let modifier = |level: ModifierLevel| Modifier {
            stat_id: stat._id,
            value: set_value.clone().unwrap_or(StatValue::F64(value)),
            modifier_type: match e.mode {
                EffectMode::Multiplier => ModifierType::Multiplier,
                EffectMode::Flats => ModifierType::Flats,
                EffectMode::Set | EffectMode::Assign => ModifierType::Set,
                EffectMode::Base | EffectMode::Instant => ModifierType::Base,
            },
            end_timestamp: e.duration_secs.map(|d| t + d),
            source: item_id,
            level,
        };
        let mut shown = value;
        let character = match e.target {
            ActionTarget::Target | ActionTarget::Caster => {
                let (ch, on_target) = match (e.target, target_ch.as_mut()) {
                    (ActionTarget::Target, Some(c)) => (c, true),
                    _ => (&mut caster_ch, false),
                };
                let name = ch.name.clone();
                let change = match e.mode {
                    EffectMode::Assign => SheetChange::Assign(set_value.clone().expect("imposed value")),
                    EffectMode::Instant => SheetChange::Add(value),
                    _ => SheetChange::Modifier(modifier(ModifierLevel::Player)),
                };
                let varied = change.apply(ch, stat);
                if e.mode == EffectMode::Instant {
                    shown = varied;
                }
                sheet_changes.push((on_target, stat, change));
                Some(name)
            }
            ActionTarget::Place | ActionTarget::Area | ActionTarget::Salon => {
                let level = e.spot().unwrap_or(ModifierLevel::Place);
                if !position.push(&level, modifier(ModifierLevel::Area)).await? {
                    continue;
                }
                touched_spot = true;
                None
            }
            ActionTarget::Universe => {
                universe_mods.push(modifier(ModifierLevel::Universe));
                None
            }
        };
        let shown_text = set_value.as_ref().map(show_value);
        applied.push(AppliedEffect { target: e.target, character, stat: stat.name.clone(), mode: e.mode, value: shown, shown: shown_text, duration_secs: e.duration_secs, hidden: stat.hidden });
    }

    let cooldown_until = (action.cooldown_secs > 0).then_some(t + action.cooldown_secs);
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    let mut attempt = 1;
    loop {
        session.start_transaction().await?;
        let written: Result<(), Error> = async {
            if action.consumed && !Inventory::remove_item_from_holder_with_session(&mut session, universe_id, caster_ch._id, HolderType::Character, item_id, 1).await? {
                return Err("item_action__no_item".into());
            }
            // Recharge relue dans la transaction : la règle a pu laisser passer d'autres usages
            // entre-temps (audit n°3, J8).
            if cooldown_until.is_some() && item_actions::cooldown_until_with_session(&mut session, universe_id, caster, item_id).await?.is_some_and(|u| u > t) {
                return Err("item_action__cooldown".into());
            }
            if let Some(until) = cooldown_until {
                item_actions::set_cooldown_with_session(&mut session, universe_id, caster, item_id, until).await?;
            }
            for (on_target, character) in [(false, Some(&caster_ch)), (true, target_ch.as_ref())] {
                let Some(id) = character.map(|c| c._id).filter(|_| sheet_changes.iter().any(|(t, ..)| *t == on_target)) else { continue };
                let changes = || sheet_changes.iter().filter(|(t, ..)| *t == on_target);
                let found = Character::change_with_session(&mut session, id, |c| changes().for_each(|(_, stat, change)| { change.apply(c, stat); })).await?;
                if !found {
                    return Err("item_action__target_not_found".into());
                }
            }
            position.save(&mut session).await?;
            let stats = client.database(VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(STATS_COLLECTION_NAME);
            for m in &universe_mods {
                let m = mongodb::bson::to_bson(m)?;
                let found = stats.update_one(doc! {"_id": match &m { mongodb::bson::Bson::Document(d) => d.get_object_id("stat_id")?, _ => unreachable!() }, "universe_id": universe_id}, doc! {"$push": {"modifiers": m}}).session(&mut session).await?;
                if found.matched_count == 0 {
                    return Err("item_action__broken".into());
                }
            }
            Ok(())
        }
        .await;
        let written = match written {
            Ok(()) => crate::trade::service::commit(&mut session).await.map_err(Error::from),
            Err(e) => {
                let _ = session.abort_transaction().await;
                Err(e)
            }
        };
        match written {
            Ok(()) => break,
            // Une fiche ou un lieu a changé en même temps : on recommence sur le nouvel état.
            Err(e) if crate::database::db_client::is_transient(&e) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS => {
                crate::database::db_client::before_retry(attempt as u32).await;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }

    drop(locks);

    let target_name = target_ch.as_ref().map(|c| c.name.clone());
    let mut audit = crate::audit::Audit::new(universe_id, "item.use_on")
        .by_named(caster, caster_ch.name.clone())
        .at_position_of(caster)
        .named_item(Some(item_id), item.item_name.clone(), if action.consumed { 1 } else { 0 }, action.consumed.then_some(crate::audit::Dir::Out))
        .detail("success", if success { "true" } else { "false" })
        .detail_n("effects", applied.len() as u64);
    audit = match (target, &target_name) {
        (Some(u), Some(n)) => audit.target("player", u, n.clone()),
        _ => audit.target("item", item_id, item.item_name.clone()),
    };
    audit.record();

    // Vitesse des groupes en route et fiches ouvertes dans l'activité.
    let mut people = vec![caster];
    people.extend(target.filter(|_| target_ch.is_some()));
    let everyone_moves = !universe_mods.is_empty() || touched_spot;
    for u in &people {
        if let Err(e) = crate::travel::logic::refresh_moving_group(universe_id, *u).await {
            tracing::warn!(user = u, error = %e, "objet utilisé : vitesse du groupe non recalculée");
        }
    }
    if everyone_moves {
        crate::travel::logic::refresh_moving_groups_of(universe_id).await;
    }
    {
        use crate::activity::events::{notify_users, EventKind};
        notify_users(EventKind::CharacterUpdated, universe_id, people.clone());
        notify_users(EventKind::InventoryUpdated, universe_id, vec![caster]);
    }

    let channel_id = match &group {
        Some(g) if g.actual_space_type == SpaceType::Road => Some(g.actual_space_id),
        Some(g) => crate::database::places::get_place_by_category_id(universe_id, g.actual_space_id).await?.and_then(|p| p.central_channel_id),
        None => None,
    };
    Ok(UseOutcome {
        item_name: item.item_name,
        caster_name: caster_ch.name,
        target_name,
        success,
        chance,
        effects: applied,
        rolls,
        consumed: action.consumed,
        cooldown_until,
        channel_id,
    })
}

/// `90 s`, `10 min`, `2 h`, `1 j`.
fn short_duration(secs: u64) -> String {
    match secs {
        s if s % 86_400 == 0 => format!("{} j", s / 86_400),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

fn number(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 { format!("{}", r as i64) } else { format!("{r}") }
}

fn signed(v: f64) -> String {
    if v >= 0.0 { format!("+{}", number(v)) } else { number(v) }
}

/// Annonce publique du résultat (sans les statistiques cachées), dans la langue `locale`.
pub fn announcement(o: &UseOutcome, locale: &str) -> String {
    use crate::translation::get_by_locale;
    use fluent::FluentArgs;
    let mut args = FluentArgs::new();
    args.set("caster", o.caster_name.clone());
    args.set("item", o.item_name.clone());
    let mut lines = vec![match &o.target_name {
        Some(t) => {
            args.set("target", t.clone());
            get_by_locale(locale, "item_action__used_on", None, Some(&args))
        }
        None => get_by_locale(locale, "item_action__used", None, Some(&args)),
    }];
    let mut verdict = FluentArgs::new();
    if let Some((pct, dice)) = o.chance {
        verdict.set("chance", pct);
        verdict.set("roll", dice);
        lines.push(get_by_locale(locale, if o.success { "item_action__success_roll" } else { "item_action__failure_roll" }, None, Some(&verdict)));
    }
    for e in o.effects.iter().filter(|e| !e.hidden) {
        let who = match (&e.character, e.target) {
            (Some(n), _) => n.clone(),
            (None, t) => get_by_locale(locale, &format!("item_action__on_{}", t.word()), None, None),
        };
        let value = match e.mode {
            EffectMode::Set | EffectMode::Assign => format!("= {}", e.shown.clone().unwrap_or_else(|| number(e.value))),
            EffectMode::Multiplier => format!("×{}", number(e.value)),
            EffectMode::Flats => format!("{} (flat)", signed(e.value)),
            _ => signed(e.value),
        };
        let duration = e.duration_secs.map(|d| format!(" · {}", short_duration(d))).unwrap_or_default();
        lines.push(format!("• **{who}** — {} {value}{duration}", e.stat));
    }
    if o.effects.iter().all(|e| e.hidden) {
        lines.push(get_by_locale(locale, "item_action__nothing_visible", None, None));
    }
    if !o.rolls.is_empty() {
        let rolls = o.rolls.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(", ");
        lines.push(format!("-# 🎲 {rolls}"));
    }
    lines.join("\n")
}

/// Joueurs au même endroit que `user` (son groupe compris, lui exclu) : cibles possibles.
pub async fn targets_near(universe_id: ObjectId, user: u64) -> Result<Vec<(u64, String)>, Error> {
    use futures::TryStreamExt;
    let Some(mine) = crate::database::travel::get_group_of_user(universe_id, user).await? else { return Ok(vec![]) };
    let groups: Vec<TravelGroup> = crate::database::db_client::get_db_client()
        .await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(crate::database::db_namespace::TRAVELS_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id, "actual_space_id": mine.actual_space_id as i64})
        .await?
        .try_collect()
        .await?;
    let mut out = Vec::new();
    for g in groups.iter().filter(|g| same_spot(&mine, g)) {
        for m in g.members.iter().filter(|m| **m != user) {
            if let Some(ch) = crate::database::characters::get_character_by_user_id(universe_id, *m).await? {
                out.push((*m, ch.name));
            }
        }
    }
    out.sort_by_key(|(_, n)| n.to_lowercase());
    Ok(out)
}

/// Lit le texte d'action d'un objet avec les statistiques de l'univers.
pub async fn check_text(universe_id: ObjectId, item_id: ObjectId, text: &str) -> Result<Result<Option<ItemAction>, crate::item::action::ActionError>, Error> {
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("item_action__no_character")?;
    let stats: Vec<Stat> = futures::TryStreamExt::try_collect(universe.get_stats().await?).await?;
    let items: Vec<String> = crate::database::items::get_items_by_universe(universe_id).await?.into_iter().map(|i| i.item_name).collect();
    Ok(crate::item::action::parse_action(text, item_id, universe_id, &stats, &items))
}

/// Enregistre (ou retire) l'action d'un objet ; journalisé si elle change.
pub async fn save(universe_id: ObjectId, item_id: ObjectId, item_name: &str, action: Option<ItemAction>, by: u64) -> Result<(), Error> {
    let before = item_actions::get(item_id).await?;
    let action = action.map(|a| ItemAction { item_id, universe_id, ..a });
    if before == action {
        return Ok(());
    }
    item_actions::set(universe_id, item_id, action.as_ref()).await?;
    crate::audit::Audit::new(universe_id, "item.action")
        .by(by)
        .target("item", item_id, item_name.to_string())
        .detail("enabled", if action.is_some() { "true" } else { "false" })
        .record();
    Ok(())
}

/// Texte d'action d'un objet ; vide s'il n'en a pas.
pub fn text_of(action: Option<&ItemAction>, stats: &[Stat]) -> String {
    action.map(|a| crate::item::action::action_text(a, stats)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::characters::Character;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::database::items::Item;
    use crate::item::ItemUsage;
    use crate::test_support::{block_on, random_id};

    /// Sans les marques d'isolation de Fluent.
    fn plain(o: &UseOutcome) -> String {
        announcement(o, "fr").replace(['\u{2068}', '\u{2069}'], "")
    }

    #[test]
    fn announcements_hide_hidden_stats() {
        let effect = |stat: &str, value: f64, hidden: bool| AppliedEffect { target: ActionTarget::Target, character: Some("Bob".into()), stat: stat.into(), mode: EffectMode::Instant, value, shown: None, duration_secs: None, hidden };
        let mut o = UseOutcome {
            item_name: "Épée".into(),
            caster_name: "Alice".into(),
            target_name: Some("Bob".into()),
            success: true,
            chance: Some((65, 12)),
            effects: vec![effect("vie", -6.0, false), effect("karma", -1.0, true)],
            rolls: vec![Roll { count: 1, sides: 4, total: 3 }],
            consumed: false,
            cooldown_until: None,
            channel_id: None,
        };
        let text = plain(&o);
        assert!(text.contains("**Alice** utilise **Épée** sur **Bob**"), "{text}");
        assert!(text.contains("12 sur 65") && text.contains("vie -6") && text.contains("1d4 → 3"), "{text}");
        assert!(!text.contains("karma"), "{text}");
        o.effects = vec![effect("karma", 1.0, true), AppliedEffect { target: ActionTarget::Place, character: None, stat: "speed".into(), mode: EffectMode::Multiplier, value: 0.5, shown: None, duration_secs: Some(600), hidden: false }];
        let text = plain(&o);
        assert!(text.contains("**le lieu** — speed ×0.5 · 10 min"), "{text}");
        o.effects.pop();
        assert!(plain(&o).contains("Aucun effet visible"));
    }

    async fn coll(name: &str) -> mongodb::Collection<mongodb::bson::Document> {
        get_db_client().await.database(VERSEENGINE_DB_NAME).collection(name)
    }

    fn stat(u: ObjectId, name: &str, base: StatValue, min: Option<i64>, max: Option<i64>, hidden: bool) -> Stat {
        Stat { _id: ObjectId::new(), universe_id: u, name: name.into(), base_value: base, formula: None, min: min.map(StatValue::I64), max: max.map(StatValue::I64), modifiers: vec![], hidden }
    }

    async fn item(u: ObjectId, name: &str, text: &str, stats: &[Stat]) -> ObjectId {
        let id = ObjectId::new();
        let item = Item { _id: id, universe_id: u, item_name: name.into(), item_usage: ItemUsage::Usable, effects: vec![], description: None, secret_informations: None, image: None, wiki_post_id: None, inventory_id: None, inventory_size: 0, value: 0 };
        item.save().await.unwrap();
        let action = crate::item::action::parse_action(text, id, u, stats, &[]).unwrap();
        item_actions::set(u, id, action.as_ref()).await.unwrap();
        id
    }

    async fn group(u: ObjectId, space: u64, members: &[u64]) {
        TravelGroup { _id: ObjectId::new(), universe_id: u, actual_space_type: SpaceType::Place, actual_space_id: space, members: members.to_vec(), ..Default::default() }.insert().await.unwrap();
    }

    async fn sheet(u: ObjectId, user: u64) -> Character {
        crate::database::characters::get_character_by_user_id(u, user).await.unwrap().unwrap()
    }

    async fn held(u: ObjectId, ch: ObjectId, item: ObjectId) -> u64 {
        Inventory::get_by_holder(u, ch, HolderType::Character).await.unwrap().iter().filter(|i| i.item_id == item).map(|i| i.quantity).sum()
    }

    /// Épée sur une cible (dégâts immédiats, recharge, variable cachée), potion (buff temporaire),
    /// fiole (effet de lieu), condition non remplie (rien dépensé), échec, cible hors de portée.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn items_are_used_on_people_and_places() {
        block_on(async {
            let u = ObjectId::new();
            coll(UNIVERSES_COLLECTION_NAME).await
                .insert_one(doc! {"_id": u, "name": "Action test", "creator_id": "1", "global_time_modifier": "100", "time_origin_timestamp": "0", "creation_timestamp": "0"})
                .await
                .unwrap();
            let result = async {
                let vie = stat(u, "vie", StatValue::I64(20), Some(0), Some(20), false);
                let force = stat(u, "force", StatValue::I64(3), None, None, false);
                let speed = stat(u, "speed", StatValue::F64(3.0), None, None, false);
                let karma = stat(u, "karma", StatValue::I64(0), None, None, true);
                let stats = vec![vie.clone(), force.clone(), speed.clone(), karma.clone()];
                for s in &stats {
                    coll(STATS_COLLECTION_NAME).await.insert_one(mongodb::bson::to_document(s).unwrap()).await.unwrap();
                }
                let (alice, bob, carol) = (random_id(), random_id(), random_id());
                let (here, elsewhere, central) = (random_id(), random_id(), random_id());
                for (user, name) in [(alice, "Alice"), (bob, "Bob"), (carol, "Carol")] {
                    let ch = Character { _id: ObjectId::new(), user_id: user, universe_id: u, name: name.into(), stats: vec![vie.clone(), force.clone()], description: None, image: None };
                    coll(CHARACTERS_COLLECTION_NAME).await.insert_one(mongodb::bson::to_document(&ch).unwrap()).await.unwrap();
                }
                coll(PLACES_COLLECTION_NAME).await
                    .insert_one(doc! {"_id": ObjectId::new(), "universe_id": u, "server_id": "1", "category_id": here.to_string(), "role": "1", "name": "Port", "modifiers": [], "central_channel_id": central.to_string()})
                    .await
                    .unwrap();
                coll(PLACES_COLLECTION_NAME).await
                    .insert_one(doc! {"_id": ObjectId::new(), "universe_id": u, "server_id": "1", "category_id": elsewhere.to_string(), "role": "1", "name": "Ailleurs", "modifiers": []})
                    .await
                    .unwrap();
                group(u, here, &[alice]).await;
                group(u, here, &[bob]).await;
                group(u, elsewhere, &[carol]).await;

                let sword = item(u, "Épée", "consommé: non\nrecharge: 1h\ncondition: lanceur.force >= 3\ncible vie: -(1d4 + lanceur.force) immédiat\ncible karma: -1 immédiat", &stats).await;
                let potion = item(u, "Potion", "cible vie: +5 10m", &stats).await;
                let oil = item(u, "Fiole", "lieu speed: x0.5 10m", &stats).await;
                let key = item(u, "Clé", "condition: lanceur.force > 10\nlanceur vie: 1 immédiat", &stats).await;
                let staff = item(u, "Bâton", "consommé: non\nréussite: 0\ncible vie: -5 immédiat\néchec lanceur vie: -2 immédiat", &stats).await;
                let torch = item(u, "Torche", "consommé: non\nlocal force: +1 1h", &stats).await;
                let banner = item(u, "Bannière", "consommé: non\nlieu \"port\" force: +2 1h\nlieu \"Ailleurs\" force: +3 1h", &stats).await;
                let curse = item(u, "Malédiction", "consommé: non\nlieu \"Ailleurs\" distance force: -1 1h", &stats).await;
                let a = sheet(u, alice).await;
                for (id, n) in [(sword, 1), (potion, 2), (oil, 1), (key, 1), (staff, 1), (torch, 1), (banner, 1), (curse, 1)] {
                    Inventory::add_item_to_inventory(u, a._id, HolderType::Character, id, n).await.unwrap();
                }

                assert_eq!(targets_near(u, alice).await.unwrap(), vec![(bob, "Bob".to_string())]);
                assert_eq!(use_item(u, alice, sword, Some(carol), Default::default()).await.unwrap_err().to_string(), "item_action__target_not_here");

                // Épée : 4 à 7 de dégâts sur Bob, variable cachée touchée, épée gardée, recharge.
                let o = use_item(u, alice, sword, Some(bob), Default::default()).await.unwrap();
                assert!(o.success && o.chance.is_none() && !o.consumed && o.cooldown_until.is_some());
                assert_eq!(o.channel_id, Some(central));
                let b = sheet(u, bob).await;
                let life = b.stats.iter().find(|s| s._id == vie._id).unwrap().base_value.as_f64();
                assert!((13.0..=16.0).contains(&life), "{life}");
                assert_eq!(b.stats.iter().find(|s| s._id == karma._id).unwrap().base_value, StatValue::I64(-1));
                assert!(o.effects.iter().any(|e| e.stat == "karma" && e.hidden));
                assert!(!announcement(&o, "fr").contains("karma"));
                assert_eq!(held(u, a._id, sword).await, 1);
                assert_eq!(use_item(u, alice, sword, Some(bob), Default::default()).await.unwrap_err().to_string(), "item_action__cooldown");

                // Potion : +5 pendant 10 minutes, potion consommée.
                use_item(u, alice, potion, Some(bob), Default::default()).await.unwrap();
                let b = sheet(u, bob).await;
                let m = b.stats.iter().find(|s| s._id == vie._id).unwrap().modifiers.last().cloned().unwrap();
                assert_eq!((m.value.as_f64(), m.modifier_type, m.end_timestamp.is_some()), (5.0, ModifierType::Base, true));
                assert_eq!(held(u, a._id, potion).await, 1);

                // Fiole sans cible : vitesse du lieu divisée par deux.
                let o = use_item(u, alice, oil, None, Default::default()).await.unwrap();
                assert!(o.target_name.is_none());
                let place = crate::database::places::get_place_by_category_id(u, here).await.unwrap().unwrap();
                assert_eq!(place.modifiers.iter().map(|m| (m.stat_id, m.value.as_f64(), m.modifier_type.clone())).collect::<Vec<_>>(), vec![(speed._id, 0.5, ModifierType::Multiplier)]);
                assert_eq!(held(u, a._id, oil).await, 0);

                // Torche : salon « local » = salon central tant qu'Alice n'a rien écrit, puis le
                // dernier salon du lieu où elle a écrit ; il compte dans ses statistiques.
                let force_of = |user: u64| { let f = force.clone(); async move { f.resolve(here, user).await.unwrap().0.as_f64() } };
                use_item(u, alice, torch, None, Default::default()).await.unwrap();
                let area_force = |channel: u64| async move { crate::database::areas::get_area_by_channel_id(u, channel).await.unwrap().map(|a| a.modifiers.len()).unwrap_or(0) };
                assert_eq!(area_force(central).await, 1);
                assert_eq!(force_of(alice).await, 4.0);
                let tavern = random_id();
                crate::database::player_channels::set(u, alice, here, tavern).await.unwrap();
                assert_eq!(force_of(alice).await, 3.0, "l'effet du salon central ne la suit pas");
                use_item(u, alice, torch, None, Default::default()).await.unwrap();
                assert_eq!(area_force(tavern).await, 1);
                assert_eq!(force_of(alice).await, 4.0);

                // Lieux précis : sur place seulement, ou à distance.
                let o = use_item(u, alice, banner, None, Default::default()).await.unwrap();
                assert_eq!(o.effects.len(), 1, "Ailleurs, sans « distance », n'est pas touché");
                let port = crate::database::places::get_place_by_category_id(u, here).await.unwrap().unwrap();
                assert!(port.modifiers.iter().any(|m| m.stat_id == force._id && m.value.as_f64() == 2.0));
                use_item(u, alice, curse, None, Default::default()).await.unwrap();
                let far = crate::database::places::get_place_by_category_id(u, elsewhere).await.unwrap().unwrap();
                assert_eq!(far.modifiers.iter().map(|m| m.value.as_f64()).collect::<Vec<_>>(), vec![-1.0]);

                // Condition fausse : rien n'est dépensé.
                assert_eq!(use_item(u, alice, key, None, Default::default()).await.unwrap_err().to_string(), "item_action__condition_failed");
                assert_eq!(held(u, a._id, key).await, 1);

                // 0 % de réussite : effets d'échec sur le lanceur seulement.
                let o = use_item(u, alice, staff, Some(bob), Default::default()).await.unwrap();
                assert!(!o.success);
                assert_eq!(o.chance.map(|c| c.0), Some(0));
                assert_eq!(sheet(u, alice).await.stats.iter().find(|s| s._id == vie._id).unwrap().base_value, StatValue::I64(18));
                assert_eq!(use_item(u, carol, staff, None, Default::default()).await.unwrap_err().to_string(), "item_action__no_item");
            }
            .await;
            for name in [STATS_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME, ITEM_COLLECTION_NAME, PLACES_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, ITEM_ACTIONS_COLLECTION_NAME, ITEM_COOLDOWNS_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME] {
                let _ = coll(name).await.delete_many(doc! {"universe_id": u}).await;
            }
            let _ = coll(UNIVERSES_COLLECTION_NAME).await.delete_one(doc! {"_id": u}).await;
            result
        });
    }

    /// Audit n°5, E11 : des coups simultanés comptent tous.
    #[test]
    #[ignore = "needs MongoDB"]
    fn simultaneous_blows_all_count() {
        block_on(async {
            crate::database::item_actions::ensure_indexes().await;
            let u = ObjectId::new();
            coll(UNIVERSES_COLLECTION_NAME).await.insert_one(doc! {"_id": u, "name": "A5", "creator_id": "1", "global_time_modifier": "100", "time_origin_timestamp": "0", "creation_timestamp": "0"}).await.unwrap();
            let vie = stat(u, "vie", StatValue::I64(100), Some(0), Some(100), false);
            coll(STATS_COLLECTION_NAME).await.insert_one(mongodb::bson::to_document(&vie).unwrap()).await.unwrap();
            let (here, users) = (random_id(), [random_id(), random_id(), random_id(), random_id()]);
            let club = item(u, "Gourdin", "consommé: non\ncible vie: -1 immédiat", std::slice::from_ref(&vie)).await;
            for user in users {
                let ch = Character { _id: ObjectId::new(), user_id: user, universe_id: u, name: "T".into(), stats: vec![vie.clone()], description: None, image: None };
                coll(CHARACTERS_COLLECTION_NAME).await.insert_one(mongodb::bson::to_document(&ch).unwrap()).await.unwrap();
                Inventory::add_item_to_inventory(u, ch._id, HolderType::Character, club, 1).await.unwrap();
                group(u, here, &[user]).await;
            }
            let mut landed = 0;
            for _ in 0..4 {
                let blows = users[1..].iter().map(|by| use_item(u, *by, club, Some(users[0]), Default::default()));
                landed += futures::future::join_all(blows).await.iter().filter(|r| r.is_ok()).count() as i64;
            }
            let left = sheet(u, users[0]).await.stats[0].base_value.clone();
            crate::erasure::erase_universe(u).await.unwrap();
            assert!(landed >= 8, "{landed}");
            assert_eq!(left, StatValue::I64(100 - landed));
        });
    }
}

#[cfg(test)]
mod audit6_tests {
    use super::*;
    use crate::database::characters::get_character_by_user_id;
    use crate::database::stats::{Stat, StatValue};
    use crate::item::eco_test_support as eco;
    use crate::test_support::{block_on, random_id};

    /// Audit n°6, E2 : des usages simultanés d'un objet non consommé relisent la condition ; 10 mana à
    /// 5 par usage en permettent deux.
    #[test]
    #[ignore = "needs MongoDB"]
    fn simultaneous_uses_check_the_condition_again() {
        block_on(async {
            let (u, _) = eco::universe().await;
            let mana = Stat {
                _id: ObjectId::new(), universe_id: u, name: "mana".into(), base_value: StatValue::I64(10), formula: None, min: Some(StatValue::I64(0)),
                max: Some(StatValue::I64(100)), modifiers: vec![], hidden: false,
            };
            mana.insert_stat().await.unwrap();
            let stats = vec![mana];
            let wand = eco::item(u, "Baguette").await;
            let action = crate::item::action::parse_action("consommé: non\ncondition: lanceur.mana >= 5\nlanceur mana: -5 immédiat", wand, u, &stats, &[]).unwrap();
            crate::database::item_actions::set(u, wand, action.as_ref()).await.unwrap();
            let user = random_id();
            let me = eco::player(u, user, 5).await;
            Inventory::add_item_to_inventory(u, me, HolderType::Character, wand, 1).await.unwrap();
            let mut sheet = get_character_by_user_id(u, user).await.unwrap().unwrap();
            sheet.stats = stats;
            sheet.update_with_optional_session(None).await.unwrap();
            let nowhere = crate::item::spot::UseSpot { command_channel: None, salon: None };
            let uses = (0..5).map(|_| tokio::spawn(async move { use_item(u, user, wand, None, nowhere).await.is_ok() }));
            let accepted = futures::future::join_all(uses).await.into_iter().filter(|r| *r.as_ref().unwrap()).count();
            let sheet = get_character_by_user_id(u, user).await.unwrap().unwrap();
            assert_eq!((accepted, &sheet.stats[0].base_value), (2, &StatValue::I64(0)));
        });
    }
}
