//! Où s'appliquent les effets d'un objet qui ne touchent pas un personnage
//! (`docs/activity/ITEM_ACTION_SPEC.md`, « Où ») :
//!
//! - `lieu` : toute la catégorie du lieu où se trouve le joueur ;
//! - `local` : le salon où il se trouve (celui de la commande, sinon le dernier salon du lieu où
//!   il a écrit, sinon le salon central) ;
//! - `salon "nom"` : le salon de ce nom dans le lieu (aucun effet s'il n'existe pas) ; `salon`
//!   seul : le salon que le joueur choisit en utilisant l'objet ;
//! - `lieu "Carca"`, `salon "Carca/forge"` : un lieu ou un salon précis, seulement si le joueur
//!   est à Carca, ou d'où qu'il soit avec `distance`.
//!
//! En voyage, les formes sans lieu précis désignent la route.

use std::collections::HashMap;

use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use serenity::all::ChannelType;

use crate::database::areas::{get_area_by_channel_id, Area};
use crate::database::modifiers::{Modifier, ModifierLevel};
use crate::database::places::Place;
use crate::database::road::Road;
use crate::database::travel::SpaceType;
use crate::discord::poise_structs::Error;

/// Ce que sait l'appelant de l'endroit d'utilisation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UseSpot {
    /// Salon où la commande a été tapée (Discord) ; aucun depuis l'activité.
    pub command_channel: Option<u64>,
    /// Salon choisi par le joueur pour les effets `salon` sans nom.
    pub salon: Option<u64>,
}

/// Salon d'un lieu, proposé au choix du joueur.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Salon {
    #[serde(serialize_with = "as_string")]
    pub id: u64,
    pub name: String,
}

fn as_string<S: serde::Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

/// Les effets demandent-ils au joueur de choisir un salon ?
pub fn needs_salon_choice<'a>(levels: impl IntoIterator<Item = &'a ModifierLevel>) -> bool {
    levels.into_iter().any(|l| matches!(l, ModifierLevel::Salon { name: None, .. }))
}

/// Nom de salon comparé comme Discord l'écrit (minuscules, tirets à la place des espaces).
fn normalized(name: &str) -> String {
    name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

/// Salons de texte d'un lieu, dans l'ordre de Discord.
pub async fn salons_of(place: &Place) -> Result<Vec<Salon>, Error> {
    let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone().ok_or("activity__discord_unavailable")?;
    let all = crate::discord::channels::guild_channels(&http, place.server_id).await?;
    let mut list: Vec<_> = all
        .iter()
        .filter(|c| c.parent_id.map(|p| p.get()) == Some(place.category_id))
        .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News | ChannelType::Forum))
        .collect();
    list.sort_by_key(|c| (c.position, c.id));
    Ok(list.into_iter().map(|c| Salon { id: c.id.get(), name: c.name.clone() }).collect())
}

/// Position du joueur et effets en attente d'écriture (route, lieux, salons).
pub struct Position {
    pub universe_id: ObjectId,
    pub user_id: u64,
    pub spot: UseSpot,
    pub road: Option<Road>,
    /// Catégorie du lieu où se trouve le joueur.
    pub here: Option<u64>,
    /// Lieux chargés (celui du joueur, ceux visés à distance), par catégorie.
    places: HashMap<u64, Place>,
    salons: HashMap<u64, Vec<Salon>>,
    areas: HashMap<u64, Area>,
    road_touched: bool,
    places_touched: Vec<u64>,
}

/// Nom de lieu comparé sans majuscules ni espaces en trop.
fn place_key(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

impl Position {
    /// Lieu ou route du groupe du joueur.
    pub async fn locate(universe_id: ObjectId, user_id: u64, spot: UseSpot) -> Result<Self, Error> {
        let group = crate::database::travel::get_group_of_user(universe_id, user_id).await?;
        let (mut road, mut places, mut here) = (None, HashMap::new(), None);
        if let Some(g) = &group {
            match g.actual_space_type {
                SpaceType::Road => road = crate::database::road::get_road_by_channel_id(universe_id, g.actual_space_id).await?,
                SpaceType::Place => {
                    if let Some(p) = crate::database::places::get_place_by_category_id(universe_id, g.actual_space_id).await? {
                        here = Some(p.category_id);
                        places.insert(p.category_id, p);
                    }
                }
            }
        }
        Ok(Self { universe_id, user_id, spot, road, here, places, salons: HashMap::new(), areas: HashMap::new(), road_touched: false, places_touched: vec![] })
    }

    /// Lieu où se trouve le joueur.
    pub fn place(&self) -> Option<&Place> {
        self.here.and_then(|c| self.places.get(&c))
    }

    async fn salons(&mut self, category: u64) -> Result<&[Salon], Error> {
        if !self.salons.contains_key(&category) {
            let list = match self.places.get(&category) {
                Some(p) => salons_of(p).await?,
                None => vec![],
            };
            self.salons.insert(category, list);
        }
        Ok(self.salons.get(&category).map(|v| v.as_slice()).unwrap_or_default())
    }

    /// Lieu précis `name` : celui du joueur s'il y est ; ailleurs, seulement à distance (`remote`).
    async fn named_place(&mut self, name: &str, remote: bool) -> Result<Option<u64>, Error> {
        let key = place_key(name);
        if let Some(p) = self.place() {
            if place_key(&p.name) == key {
                return Ok(Some(p.category_id));
            }
        }
        if !remote {
            return Ok(None);
        }
        if let Some(p) = self.places.values().find(|p| place_key(&p.name) == key) {
            return Ok(Some(p.category_id));
        }
        use futures::TryStreamExt;
        let all: Vec<Place> = crate::database::places::get_places_by_universe_id(self.universe_id).await?.try_collect().await?;
        Ok(all.into_iter().find(|p| place_key(&p.name) == key).map(|p| {
            let c = p.category_id;
            self.places.insert(c, p);
            c
        }))
    }

    /// Salon `local` du joueur dans son lieu.
    pub async fn local_channel(&mut self) -> Result<Option<u64>, Error> {
        let Some(place) = self.place() else { return Ok(None) };
        let (category, central) = (place.category_id, place.central_channel_id);
        if let Some(c) = self.spot.command_channel {
            if self.salons(category).await?.iter().any(|s| s.id == c) {
                return Ok(Some(c));
            }
        }
        let last = crate::database::player_channels::get(self.universe_id, self.user_id).await?;
        Ok(crate::database::player_channels::local_channel(last.as_ref(), category, central))
    }

    /// Salon d'un lieu : celui du nom donné (aucun s'il n'existe pas), sinon celui choisi par le
    /// joueur (obligatoire, et dans ce lieu).
    async fn salon_in(&mut self, category: u64, name: Option<&str>) -> Result<Option<u64>, Error> {
        let chosen = self.spot.salon;
        let salons = self.salons(category).await?;
        match name {
            Some(n) => Ok(salons.iter().find(|s| normalized(&s.name) == normalized(n)).map(|s| s.id)),
            None => {
                let c = chosen.ok_or("item__salon_required")?;
                salons.iter().any(|s| s.id == c).then_some(Some(c)).ok_or_else(|| "item__salon_not_here".into())
            }
        }
    }

    fn push_place(&mut self, category: u64, mut m: Modifier) -> bool {
        let Some(p) = self.places.get_mut(&category) else { return false };
        m.level = ModifierLevel::Place;
        p.modifiers.push(m);
        if !self.places_touched.contains(&category) {
            self.places_touched.push(category);
        }
        true
    }

    /// Pose un effet de lieu, de salon ou de route (selon `level`) ; `false` s'il ne touche rien
    /// (pas de lieu, lieu précis où le joueur n'est pas, salon absent). Les effets « joueur » et
    /// « univers » ne passent pas ici.
    pub async fn push(&mut self, level: &ModifierLevel, mut m: Modifier) -> Result<bool, Error> {
        // En voyage, `lieu`, `local` et `salon` (sans lieu précis) désignent la route.
        let generic = matches!(level, ModifierLevel::Place | ModifierLevel::Area | ModifierLevel::Salon { place: None, .. });
        if generic {
            if let Some(r) = self.road.as_mut() {
                m.level = ModifierLevel::Place;
                r.modifiers.push(m);
                self.road_touched = true;
                return Ok(true);
            }
        }
        let channel = match level {
            ModifierLevel::Player | ModifierLevel::Universe => return Ok(false),
            ModifierLevel::Place => return Ok(self.here.is_some_and(|c| self.push_place(c, m))),
            ModifierLevel::NamedPlace { place, remote } => {
                let Some(c) = self.named_place(place, *remote).await? else { return Ok(false) };
                return Ok(self.push_place(c, m));
            }
            ModifierLevel::Area => self.local_channel().await?,
            ModifierLevel::Salon { place, name, remote } => {
                let category = match place {
                    Some(p) => self.named_place(p, *remote).await?,
                    None => self.here,
                };
                match category {
                    Some(c) => self.salon_in(c, name.as_deref()).await?,
                    None => None,
                }
            }
        };
        let Some(channel) = channel else { return Ok(false) };
        m.level = ModifierLevel::Area;
        if !self.areas.contains_key(&channel) {
            let area = match get_area_by_channel_id(self.universe_id, channel).await? {
                Some(a) => a,
                None => Area::new(self.universe_id, channel).await,
            };
            self.areas.insert(channel, area);
        }
        if let Some(a) = self.areas.get_mut(&channel) {
            a.modifiers.push(m);
        }
        Ok(true)
    }

    /// Écrit ce que `push` a modifié, dans la transaction de l'appelant.
    pub async fn save(&self, session: &mut ClientSession) -> Result<(), Error> {
        if let (true, Some(r)) = (self.road_touched, &self.road) {
            r.clone().update_with_optional_session(Some(&mut *session)).await?;
        }
        for c in &self.places_touched {
            if let Some(p) = self.places.get(c) {
                p.update_with_optional_session(Some(&mut *session)).await?;
            }
        }
        for a in self.areas.values() {
            a.update_with_session(session).await?;
        }
        Ok(())
    }
}

/// Message écrit sur Discord : s'il l'est dans un salon du lieu où se trouve son auteur, ce salon
/// devient son salon `local`.
pub async fn on_message(ctx: &serenity::all::Context, msg: &serenity::all::Message) {
    if msg.author.bot {
        return;
    }
    let Some(guild_id) = msg.guild_id else { return };
    let Ok(Some(universe)) = crate::database::universe::get_universe_by_server_id(guild_id.get()).await else { return };
    let user_id = msg.author.id.get();
    let Ok(Some(group)) = crate::database::travel::get_group_of_user(universe.universe_id, user_id).await else { return };
    if group.actual_space_type != SpaceType::Place {
        return;
    }
    // Un fil compte pour son salon.
    let mut channel = match msg.channel(ctx).await {
        Ok(serenity::all::Channel::Guild(c)) => c,
        _ => return,
    };
    if channel.thread_metadata.is_some() {
        let Some(parent) = channel.parent_id else { return };
        channel = match parent.to_channel(ctx).await {
            Ok(serenity::all::Channel::Guild(c)) => c,
            _ => return,
        };
    }
    if channel.parent_id.map(|p| p.get()) != Some(group.actual_space_id) {
        return;
    }
    if let Err(e) = crate::database::player_channels::set(universe.universe_id, user_id, group.actual_space_id, channel.id.get()).await {
        tracing::warn!(error = %e, "salon local du joueur non retenu");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_compare_like_discord_writes_them() {
        assert_eq!(normalized("La Forge"), "la-forge");
        assert_eq!(normalized(" la-forge "), "la-forge");
        let salon = |name: Option<&str>| ModifierLevel::Salon { place: None, name: name.map(Into::into), remote: false };
        assert!(needs_salon_choice(&[ModifierLevel::Player, salon(None)]));
        assert!(!needs_salon_choice(&[salon(Some("forge"))]));
        assert_eq!(place_key("  Carca  la Rouge "), "carca la rouge");
    }
}
