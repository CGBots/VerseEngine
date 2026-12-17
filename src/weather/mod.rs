//! Météo de l'univers (`docs/activity/WEATHER_SPEC.md`) : un temps par jour de l'univers, le même
//! partout, tiré selon le climat choisi par l'admin et la saison.
//!
//! Cinq temps : canicule, beau, nuageux, pluie, tempête. Le calcul est déterministe : il ne
//! dépend que de l'univers, du climat et du numéro du jour. Rien n'est enregistré, le temps
//! d'hier, d'aujourd'hui et de demain se recalcule à tout moment (même après un redémarrage).
//!
//! - **Saisons :** une année de [`DEFAULT_YEAR_DAYS`] jours (réglable par univers), quatre
//!   saisons de même longueur ; le jour 0 ouvre le printemps.
//! - **Persistance :** chaque jour, le temps de la veille se maintient avec une probabilité propre
//!   à chaque temps (la pluie dure peu, la tempête jamais plus d'un jour) ; sinon un nouveau temps
//!   est tiré selon les proportions du climat pour la saison.
//! - **Calcul borné :** la chaîne repart d'un tirage neuf tous les [`SEGMENT_DAYS`] jours, pour que
//!   le temps d'un jour lointain se calcule en quelques dizaines d'étapes.

use mongodb::bson::oid::ObjectId;
use serde::Serialize;

/// Jours d'une année de l'univers, par défaut.
pub const DEFAULT_YEAR_DAYS: u64 = 364;
/// Longueurs d'année acceptées (au moins un jour par saison).
pub const YEAR_DAYS_RANGE: std::ops::RangeInclusive<u32> = 4..=10_000;

/// Jours d'une année de l'univers (réglage, sinon [`DEFAULT_YEAR_DAYS`]).
pub fn year_days(universe: &crate::database::universe::Universe) -> u64 {
    universe.year_days.filter(|d| YEAR_DAYS_RANGE.contains(d)).map_or(DEFAULT_YEAR_DAYS, u64::from)
}

/// Rang de la saison du jour `day` (0 à `seasons - 1`) dans une année de `year` jours, saisons de
/// même longueur.
pub fn season_index(day: u64, year: u64, seasons: u64) -> usize {
    let year = year.max(1);
    (((day % year) * seasons / year) as usize).min(seasons.saturating_sub(1) as usize)
}
/// Longueur d'un segment de calcul (voir le module).
const SEGMENT_DAYS: u64 = 64;

/// Temps qu'il fait. Ordre : du plus sec au plus humide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Weather {
    Canicule,
    Beau,
    Nuageux,
    Pluie,
    Tempete,
}

pub const ALL_WEATHERS: [Weather; 5] = [Weather::Canicule, Weather::Beau, Weather::Nuageux, Weather::Pluie, Weather::Tempete];

impl Weather {
    /// Valeur de la variable `meteo` des formules (sans accent).
    pub fn id(self) -> &'static str {
        match self {
            Weather::Canicule => "canicule",
            Weather::Beau => "beau",
            Weather::Nuageux => "nuageux",
            Weather::Pluie => "pluie",
            Weather::Tempete => "tempete",
        }
    }

    /// Clé de traduction du nom affiché.
    pub fn label_key(self) -> &'static str {
        match self {
            Weather::Canicule => "weather__canicule",
            Weather::Beau => "weather__beau",
            Weather::Nuageux => "weather__nuageux",
            Weather::Pluie => "weather__pluie",
            Weather::Tempete => "weather__tempete",
        }
    }

    /// Probabilité que ce temps se maintienne le lendemain.
    fn stay(self) -> f64 {
        match self {
            Weather::Canicule => 0.6,
            Weather::Beau => 0.65,
            Weather::Nuageux => 0.5,
            Weather::Pluie => 0.4,
            Weather::Tempete => 0.0,
        }
    }
}

/// Saison, selon le jour de l'année.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Season {
    Printemps,
    Ete,
    Automne,
    Hiver,
}

impl Season {
    pub fn of_day(day: u64, year: u64) -> Season {
        match season_index(day, year, 4) {
            0 => Season::Printemps,
            1 => Season::Ete,
            2 => Season::Automne,
            _ => Season::Hiver,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Season::Printemps => "weather__season_printemps",
            Season::Ete => "weather__season_ete",
            Season::Automne => "weather__season_automne",
            Season::Hiver => "weather__season_hiver",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Climat de l'univers, choisi par l'admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Climate {
    Tempere,
    Aride,
    Tropical,
    Froid,
}

pub const ALL_CLIMATES: [Climate; 4] = [Climate::Tempere, Climate::Aride, Climate::Tropical, Climate::Froid];

impl Climate {
    pub fn id(self) -> &'static str {
        match self {
            Climate::Tempere => "tempere",
            Climate::Aride => "aride",
            Climate::Tropical => "tropical",
            Climate::Froid => "froid",
        }
    }

    pub fn from_id(id: &str) -> Option<Climate> {
        ALL_CLIMATES.into_iter().find(|c| c.id() == id)
    }

    /// Proportions des tirages (canicule, beau, nuageux, pluie, tempête), par saison
    /// (printemps, été, automne, hiver). Les tempêtes ne durent qu'un jour : elles restent rares.
    fn weights(self) -> [[u32; 5]; 4] {
        match self {
            Climate::Tempere => [[0, 38, 35, 24, 3], [8, 50, 27, 13, 2], [0, 28, 38, 30, 4], [0, 28, 42, 26, 4]],
            Climate::Aride => [[15, 63, 15, 6, 1], [40, 48, 8, 3, 1], [12, 65, 15, 7, 1], [2, 68, 20, 9, 1]],
            Climate::Tropical => [[5, 32, 26, 31, 6], [10, 28, 24, 30, 8], [5, 32, 26, 30, 7], [3, 42, 30, 21, 4]],
            Climate::Froid => [[0, 32, 40, 25, 3], [0, 47, 35, 16, 2], [0, 22, 42, 30, 6], [0, 28, 42, 24, 6]],
        }
    }
}

/// Nombre pseudo-aléatoire dans [0, 1) pour (univers, jour, canal) : SplitMix64.
fn unit(seed: u64, day: u64, salt: u64) -> f64 {
    let mut z = seed ^ day.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt.wrapping_mul(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

fn seed_of(universe_id: ObjectId) -> u64 {
    let b = universe_id.bytes();
    let mut s = 0xCBF2_9CE4_8422_2325u64;
    for x in b {
        s = (s ^ x as u64).wrapping_mul(0x0100_0000_01B3);
    }
    s
}

/// Tirage d'un temps selon les proportions de la saison.
fn draw(climate: Climate, season: Season, r: f64) -> Weather {
    let w = climate.weights()[season.index()];
    let total: u32 = w.iter().sum();
    let mut target = r * total as f64;
    for (i, &n) in w.iter().enumerate() {
        if target < n as f64 {
            return ALL_WEATHERS[i];
        }
        target -= n as f64;
    }
    Weather::Beau
}

/// Temps du jour `day` de l'univers (année de `year` jours).
pub fn weather_on(universe_id: ObjectId, climate: Climate, day: u64, year: u64) -> Weather {
    let seed = seed_of(universe_id);
    let start = day - day % SEGMENT_DAYS;
    let mut today = draw(climate, Season::of_day(start, year), unit(seed, start, 1));
    for d in start + 1..=day {
        if unit(seed, d, 2) >= today.stay() {
            let next = draw(climate, Season::of_day(d, year), unit(seed, d, 1));
            // Une tempête ne dure jamais plus d'un jour : elle laisse place à la pluie.
            today = if today == Weather::Tempete && next == Weather::Tempete { Weather::Pluie } else { next };
        }
    }
    today
}

/// Climat d'un univers (`None` : pas de météo).
pub fn climate_of(universe: &crate::database::universe::Universe) -> Option<Climate> {
    universe.weather_climate.as_deref().and_then(Climate::from_id)
}

/// Temps qu'il fait maintenant dans l'univers. `None` sans météo ou si le temps est à l'arrêt.
pub fn current(universe: &crate::database::universe::Universe, now: u64) -> Option<Weather> {
    let climate = climate_of(universe)?;
    let day = crate::universe::time::world_time(universe, now)?.day;
    Some(weather_on(universe.universe_id, climate, day, year_days(universe)))
}

/// Météo envoyée à l'activité : aujourd'hui et les deux jours suivants (l'activité choisit le jour
/// d'après son horloge et relit la session quand elle n'en a plus).
pub fn activity_json(universe: &crate::database::universe::Universe, now: u64) -> serde_json::Value {
    let (Some(climate), Some(time)) = (climate_of(universe), crate::universe::time::world_time(universe, now)) else {
        return serde_json::Value::Null;
    };
    let year = year_days(universe);
    let days: Vec<_> = (time.day..time.day + 3)
        .map(|d| serde_json::json!({ "day": d, "weather": weather_on(universe.universe_id, climate, d, year), "season": Season::of_day(d, year) }))
        .collect();
    serde_json::json!({ "climate": climate.id(), "days": days })
}

pub mod command;

/// Météo du jour (saison et temps) : réponse de `/météo`. `None` sans météo.
pub fn announcement(universe: &crate::database::universe::Universe, now: u64, locale: &str) -> Option<String> {
    let weather = current(universe, now)?;
    let day = crate::universe::time::world_time(universe, now)?.day;
    let season = crate::tr_locale!(locale, Season::of_day(day, year_days(universe)).label_key());
    let weather = crate::tr_locale!(locale, weather.label_key());
    Some(crate::tr_locale!(locale, "weather__announcement", season: season.as_str(), weather: weather.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(climate: Climate, season: Option<Season>, days: u64) -> [f64; 5] {
        let u = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let mut n = [0u32; 5];
        let mut total = 0;
        for d in 0..days {
            if season.is_some_and(|s| Season::of_day(d, DEFAULT_YEAR_DAYS) != s) {
                continue;
            }
            let w = weather_on(u, climate, d, DEFAULT_YEAR_DAYS);
            n[ALL_WEATHERS.iter().position(|x| *x == w).unwrap()] += 1;
            total += 1;
        }
        n.map(|x| x as f64 / total as f64)
    }

    #[test]
    fn the_year_length_sets_the_seasons() {
        assert_eq!(Season::of_day(0, 40), Season::Printemps);
        assert_eq!(Season::of_day(10, 40), Season::Ete);
        assert_eq!(Season::of_day(39, 40), Season::Hiver);
        assert_eq!(Season::of_day(40, 40), Season::Printemps);
        assert_eq!(Season::of_day(5, 6), Season::Hiver, "année courte : saisons d'un ou deux jours");
        assert_eq!(season_index(9, 10, 5), 4, "cinq saisons");
    }

    #[test]
    fn the_same_day_always_gives_the_same_weather() {
        let u = ObjectId::new();
        for d in [0, 1, 63, 64, 1000, 123_456] {
            assert_eq!(weather_on(u, Climate::Tempere, d, DEFAULT_YEAR_DAYS), weather_on(u, Climate::Tempere, d, DEFAULT_YEAR_DAYS));
        }
    }

    #[test]
    fn seasons_follow_the_year() {
        assert_eq!(Season::of_day(0, DEFAULT_YEAR_DAYS), Season::Printemps);
        assert_eq!(Season::of_day(91, DEFAULT_YEAR_DAYS), Season::Ete);
        assert_eq!(Season::of_day(182, DEFAULT_YEAR_DAYS), Season::Automne);
        assert_eq!(Season::of_day(363, DEFAULT_YEAR_DAYS), Season::Hiver);
        assert_eq!(Season::of_day(364, DEFAULT_YEAR_DAYS), Season::Printemps);
    }

    #[test]
    fn climates_are_recognised_by_their_id() {
        for c in ALL_CLIMATES {
            assert_eq!(Climate::from_id(c.id()), Some(c));
        }
        assert_eq!(Climate::from_id("lunaire"), None);
    }

    #[test]
    fn storms_are_rare_and_the_desert_still_sees_rain() {
        let years = 30 * DEFAULT_YEAR_DAYS;
        for c in ALL_CLIMATES {
            let s = share(c, None, years);
            assert!(s[4] < 0.06, "{c:?} : trop de tempêtes ({:.3})", s[4]);
        }
        let desert = share(Climate::Aride, None, years);
        assert!(desert[3] > 0.02, "il pleut parfois dans le désert ({:.3})", desert[3]);
        assert!(desert[1] > 0.5);
        assert_eq!(share(Climate::Froid, None, years)[0], 0.0, "jamais de canicule dans le froid");
    }

    #[test]
    fn heatwaves_come_in_summer() {
        let years = 30 * DEFAULT_YEAR_DAYS;
        assert!(share(Climate::Tempere, Some(Season::Ete), years)[0] > 0.05);
        assert_eq!(share(Climate::Tempere, Some(Season::Hiver), years)[0], 0.0);
    }

    #[test]
    fn the_weather_often_stays_the_same_and_rain_is_short() {
        let u = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let days = 20 * DEFAULT_YEAR_DAYS;
        let (mut same, mut rain_days, mut rain_spells) = (0, 0, 0);
        let mut prev = weather_on(u, Climate::Tempere, 0, DEFAULT_YEAR_DAYS);
        for d in 1..days {
            let w = weather_on(u, Climate::Tempere, d, DEFAULT_YEAR_DAYS);
            if w == prev {
                same += 1;
            }
            if w == Weather::Pluie {
                rain_days += 1;
                if prev != Weather::Pluie {
                    rain_spells += 1;
                }
            }
            assert!(!(w == Weather::Tempete && prev == Weather::Tempete), "une tempête ne dure qu'un jour");
            prev = w;
        }
        let same = same as f64 / days as f64;
        assert!((0.5..0.75).contains(&same), "même temps que la veille : {same:.2}");
        let rain = rain_days as f64 / rain_spells as f64;
        assert!(rain < 2.5, "épisodes de pluie : {rain:.2} jours");
    }
}
