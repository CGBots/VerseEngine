//! Rétention « grand-père / père / fils » des sauvegardes (logique pure, sans IO).
//!
//! Règles détaillées : `docs/activity/BACKUP_SPEC.md`, « Rétention ». Tout est calculé en UTC,
//! sur des cases calendaires (heure, jour, mois) : pas de changement d'heure.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, Utc};

use super::naming::Reason;

/// Une sauvegarde existante, telle que lue dans le nom de son archive.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub started_at: DateTime<Utc>,
    pub reason: Reason,
    /// Univers d'une sauvegarde annotée (lu dans ses métadonnées), s'il est connu.
    pub universe: Option<String>,
}

/// Paramètres de la rétention.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Policy {
    /// Nombre d'heures UTC gardées (heure en cours comprise).
    pub hours: i64,
    /// Nombre de jours UTC gardés (aujourd'hui compris).
    pub days: i64,
    /// Nombre de mois UTC gardés (mois en cours compris).
    pub months: i64,
    /// Durée minimale de conservation des sauvegardes annotées (imports).
    pub labeled_min_age: Duration,
    /// Sauvegardes annotées protégées au plus, par univers puis en tout (les plus récentes) :
    /// au-delà, elles suivent la règle des autres (audit n°3, S2 : sans ce plafond, des imports
    /// répétés remplissaient le disque de copies de toute la base).
    pub labeled_keep_per_universe: usize,
    pub labeled_keep_total: usize,
    /// Nombre de sauvegardes des musiques gardées (les plus récentes).
    pub music_keep: usize,
    /// Intervalle entre deux sauvegardes des musiques.
    pub music_every: Duration,
}

impl Default for Policy {
    /// 24 heures, 15 jours, 1 an ; imports gardés au moins 30 jours (les 6 derniers de chaque
    /// univers, 40 en tout) ; musiques : une par semaine, les 2 dernières.
    fn default() -> Self {
        Policy {
            hours: 24,
            days: 15,
            months: 12,
            labeled_min_age: Duration::days(30),
            labeled_keep_per_universe: 6,
            labeled_keep_total: 40,
            music_keep: 2,
            music_every: Duration::days(7),
        }
    }
}

fn hour_bucket(t: DateTime<Utc>) -> i64 {
    t.timestamp().div_euclid(3600)
}

fn day_bucket(t: DateTime<Utc>) -> i64 {
    t.timestamp().div_euclid(86_400)
}

fn month_bucket(t: DateTime<Utc>) -> i64 {
    i64::from(t.year()) * 12 + i64::from(t.month0())
}

/// Garde la plus ancienne sauvegarde de chaque case comprise dans les `count` dernières cases
/// (la case de `now` comprise).
fn keep_oldest_per_bucket(entries: &[&Entry], now: DateTime<Utc>, count: i64, bucket: fn(DateTime<Utc>) -> i64, keep: &mut HashSet<String>) {
    let current = bucket(now);
    let mut oldest: HashMap<i64, &Entry> = HashMap::new();
    for e in entries {
        let b = bucket(e.started_at);
        if b > current || b <= current - count {
            continue;
        }
        oldest
            .entry(b)
            .and_modify(|o| {
                if (e.started_at, &e.name) < (o.started_at, &o.name) {
                    *o = e;
                }
            })
            .or_insert(e);
    }
    keep.extend(oldest.into_values().map(|e| e.name.clone()));
}

/// Noms des sauvegardes à supprimer à l'instant `now`.
///
/// Les sauvegardes régulières (horaires et annotées) et celles des musiques sont traitées à part :
/// les unes ne prennent jamais la place des autres. Ne renvoie jamais la plus récente de chaque
/// groupe, ni une sauvegarde datée dans le futur. Le résultat est trié par date (puis par nom)
/// pour des journaux lisibles.
pub fn to_delete(entries: &[Entry], now: DateTime<Utc>, policy: &Policy) -> Vec<String> {
    let (music, regular): (Vec<Entry>, Vec<Entry>) = entries.iter().cloned().partition(|e| e.reason.is_music());
    let mut doomed = regular_to_delete(&regular, now, policy);
    doomed.extend(music_to_delete(&music, now, policy));
    doomed.sort_by(|a, b| (a.started_at, &a.name).cmp(&(b.started_at, &b.name)));
    doomed.into_iter().map(|e| e.name.clone()).collect()
}

/// Musiques : les `music_keep` plus récentes (datées dans le passé) restent, et toutes celles
/// datées dans le futur.
fn music_to_delete<'a>(entries: &'a [Entry], now: DateTime<Utc>, policy: &Policy) -> Vec<&'a Entry> {
    let mut past: Vec<&Entry> = entries.iter().filter(|e| e.started_at <= now).collect();
    past.sort_by(|a, b| (b.started_at, &b.name).cmp(&(a.started_at, &a.name)));
    past.into_iter().skip(policy.music_keep.max(1)).collect()
}

fn regular_to_delete<'a>(entries: &'a [Entry], now: DateTime<Utc>, policy: &Policy) -> Vec<&'a Entry> {
    let mut keep: HashSet<String> = HashSet::new();

    // Sécurité : horloge déréglée, on ne touche pas.
    let past: Vec<&Entry> = entries.iter().filter(|e| e.started_at <= now).collect();
    keep.extend(entries.iter().filter(|e| e.started_at > now).map(|e| e.name.clone()));
    // Sécurité : la plus récente reste toujours.
    if let Some(newest) = entries.iter().max_by(|a, b| (a.started_at, &a.name).cmp(&(b.started_at, &b.name))) {
        keep.insert(newest.name.clone());
    }

    keep_oldest_per_bucket(&past, now, policy.hours, hour_bucket, &mut keep);
    keep_oldest_per_bucket(&past, now, policy.days, day_bucket, &mut keep);
    keep_oldest_per_bucket(&past, now, policy.months, month_bucket, &mut keep);

    // Annotées récentes : les plus récentes d'abord, dans les plafonds par univers et en tout.
    let mut labeled: Vec<&&Entry> = past.iter().filter(|e| e.reason.is_labeled() && now - e.started_at < policy.labeled_min_age).collect();
    labeled.sort_by(|a, b| (b.started_at, &b.name).cmp(&(a.started_at, &a.name)));
    let mut per_universe: HashMap<Option<&str>, usize> = HashMap::new();
    let mut total = 0;
    for e in labeled {
        let n = per_universe.entry(e.universe.as_deref()).or_default();
        if *n >= policy.labeled_keep_per_universe || total >= policy.labeled_keep_total {
            continue;
        }
        *n += 1;
        total += 1;
        keep.insert(e.name.clone());
    }

    entries.iter().filter(|e| !keep.contains(&e.name)).collect()
}

/// Une sauvegarde régulière (horaire ou annotée) a-t-elle commencé il y a moins de `window` ?
/// Elle sert alors de sauvegarde « avant » d'un import : pas de deuxième copie de toute la base.
pub fn recent_backup(entries: &[Entry], now: DateTime<Utc>, window: Duration) -> bool {
    entries.iter().any(|e| !e.reason.is_music() && e.started_at <= now && now - e.started_at < window)
}

/// Une sauvegarde régulière (horaire ou annotée) existe-t-elle déjà dans l'heure UTC de `now` ?
pub fn has_backup_this_hour(entries: &[Entry], now: DateTime<Utc>) -> bool {
    let current = hour_bucket(now);
    entries.iter().any(|e| !e.reason.is_music() && hour_bucket(e.started_at) == current)
}

/// Faut-il une sauvegarde des musiques : aucune depuis `music_every` (ni dans le futur) ?
pub fn music_due(entries: &[Entry], now: DateTime<Utc>, policy: &Policy) -> bool {
    !entries.iter().any(|e| e.reason.is_music() && now - e.started_at < policy.music_every)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::naming::archive_name;
    use chrono::TimeZone;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    fn entry(t: DateTime<Utc>, reason: Reason) -> Entry {
        Entry { name: archive_name(t, reason), started_at: t, reason, universe: None }
    }

    fn sched(t: DateTime<Utc>) -> Entry {
        entry(t, Reason::Scheduled)
    }

    /// Simule le fonctionnement réel : une sauvegarde par heure (à `minute`) de `from` à `to`
    /// compris, avec la rétention appliquée après chacune. Renvoie ce qui reste.
    fn simulate(from: DateTime<Utc>, to: DateTime<Utc>, minute: u32) -> Vec<Entry> {
        let policy = Policy::default();
        let mut kept: Vec<Entry> = Vec::new();
        let mut t = from + Duration::minutes(i64::from(minute));
        while t <= to {
            kept.push(sched(t));
            let doomed = to_delete(&kept, t, &policy);
            kept.retain(|e| !doomed.contains(&e.name));
            t += Duration::hours(1);
        }
        kept
    }

    #[test]
    fn nothing_to_delete_in_an_empty_directory() {
        assert!(to_delete(&[], at(2026, 12, 1, 0, 0, 0), &Policy::default()).is_empty());
    }

    #[test]
    fn the_last_24_hours_keep_one_backup_per_hour() {
        let now = at(2026, 12, 1, 12, 30, 0);
        let entries: Vec<Entry> = (0..24).map(|h| sched(now - Duration::hours(h))).collect();
        assert!(to_delete(&entries, now, &Policy::default()).is_empty());
    }

    #[test]
    fn the_hourly_window_is_24_calendar_hours() {
        let now = at(2026, 12, 1, 12, 30, 0);
        // 23 heures avant, dans l'heure 13:00 de la veille : gardée.
        let inside = sched(at(2026, 11, 30, 13, 0, 0));
        // Heure 12:00 de la veille : hors de la fenêtre horaire (24e heure avant).
        let outside = sched(at(2026, 11, 30, 12, 59, 59));
        // Une plus ancienne le même jour (00:00) garde la case du 30/11 : `outside` n'est pas la
        // plus ancienne de son jour.
        let day_keeper = sched(at(2026, 11, 30, 0, 0, 0));
        let entries = vec![day_keeper, outside.clone(), inside, sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![outside.name]);
    }

    #[test]
    fn only_the_oldest_backup_of_an_hour_is_kept() {
        let now = at(2026, 12, 1, 12, 50, 0);
        let first = sched(at(2026, 12, 1, 10, 0, 1));
        let second = sched(at(2026, 12, 1, 10, 20, 0));
        let third = sched(at(2026, 12, 1, 10, 59, 59));
        let entries = vec![third.clone(), first, second.clone(), sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![second.name, third.name]);
    }

    #[test]
    fn the_first_backup_of_the_day_becomes_the_daily_one() {
        // Du 1er décembre 00:05 au 2 décembre 23:05 : de la veille ne reste que 00:05.
        let kept = simulate(at(2026, 12, 1, 0, 0, 0), at(2026, 12, 2, 23, 59, 0), 5);
        let dec1: Vec<_> = kept.iter().filter(|e| e.started_at.day() == 1).collect();
        assert_eq!(dec1.len(), 1);
        assert_eq!(dec1[0].started_at, at(2026, 12, 1, 0, 5, 0));
        // Le 2 : 24 heures, toutes gardées.
        assert_eq!(kept.iter().filter(|e| e.started_at.day() == 2).count(), 24);
    }

    #[test]
    fn daily_backups_are_kept_15_days() {
        let now = at(2026, 12, 20, 12, 0, 0);
        // Une sauvegarde à midi chaque jour du 1er au 20 décembre.
        let entries: Vec<Entry> = (1..=20).map(|d| sched(at(2026, 12, d, 12, 0, 0))).collect();
        let doomed = to_delete(&entries, now, &Policy::default());
        // Jours gardés : 6 → 20 (15 jours) ; le 1er décembre est la sauvegarde du mois.
        let expected: Vec<String> = (2..=5).map(|d| sched(at(2026, 12, d, 12, 0, 0)).name).collect();
        assert_eq!(doomed, expected);
    }

    #[test]
    fn the_daily_window_starts_at_midnight_utc() {
        let now = at(2026, 12, 20, 0, 0, 0);
        let first_kept_day = sched(at(2026, 12, 6, 0, 0, 0));
        let last_dropped_day = sched(at(2026, 12, 5, 23, 59, 59));
        let month = sched(at(2026, 12, 1, 0, 0, 0));
        let entries = vec![month, last_dropped_day.clone(), first_kept_day, sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![last_dropped_day.name]);
    }

    #[test]
    fn monthly_backups_are_kept_12_months() {
        let now = at(2026, 12, 15, 12, 0, 0);
        // Une sauvegarde le 1er de chaque mois, de janvier 2023 à décembre 2026 (48 mois).
        let entries: Vec<Entry> = (0..48).map(|i| sched(at(2023 + i / 12, (i % 12) as u32 + 1, 1, 0, 0, 0))).collect();
        let doomed = to_delete(&entries, now, &Policy::default());
        // Gardés : janvier → décembre 2026 (12 mois). Supprimés : 2023, 2024 et 2025.
        let expected: Vec<String> = (0..36).map(|i| sched(at(2023 + i / 12, (i % 12) as u32 + 1, 1, 0, 0, 0)).name).collect();
        assert_eq!(doomed, expected);
    }

    #[test]
    fn month_boundaries_are_calendar_months_utc() {
        let now = at(2027, 1, 1, 0, 0, 0);
        // 31 décembre 23:59:59 et 1er janvier 00:00:00 : deux mois différents.
        let dec = sched(at(2026, 12, 31, 23, 59, 59));
        let jan = sched(now);
        let entries = vec![dec, jan];
        assert!(to_delete(&entries, now, &Policy::default()).is_empty());
        // Fenêtre de 12 mois au 1er janvier 2027 : de février 2026 à janvier 2027.
        let jan_2026 = sched(at(2026, 1, 31, 23, 59, 59));
        let feb_2026 = sched(at(2026, 2, 1, 0, 0, 0));
        let entries = vec![jan_2026.clone(), feb_2026, sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![jan_2026.name]);
    }

    #[test]
    fn leap_days_and_the_end_of_march_need_no_special_case() {
        // 29 février et dernier dimanche de mars (heure d'été en Europe, sans effet en UTC).
        let now = at(2028, 3, 26, 3, 0, 0);
        let kept = simulate(at(2028, 2, 28, 0, 0, 0), now, 0);
        // Heures : 24 dernières, toutes présentes, sans trou ni doublon.
        let hours: Vec<i64> = kept.iter().filter(|e| now - e.started_at < Duration::hours(24)).map(|e| hour_bucket(e.started_at)).collect();
        assert_eq!(hours.len(), 24);
        assert_eq!(hours.iter().collect::<HashSet<_>>().len(), 24);
        // Le 29 février : hors des 15 jours (12 → 26 mars) et pas le premier de février.
        assert!(!kept.iter().any(|e| e.started_at.day() == 29 && e.started_at.month() == 2));
        // Février garde sa sauvegarde mensuelle (28/02 00:00), mars aussi (01/03 00:00).
        assert!(kept.iter().any(|e| e.started_at == at(2028, 2, 28, 0, 0, 0)));
        assert!(kept.iter().any(|e| e.started_at == at(2028, 3, 1, 0, 0, 0)));
    }

    #[test]
    fn a_long_simulation_keeps_the_expected_count() {
        // Deux mois de fonctionnement continu (heure par heure, rétention après chaque sauvegarde).
        let now = at(2027, 2, 10, 17, 0, 0);
        let kept = simulate(at(2026, 12, 1, 0, 0, 0), now, 0);
        // Horaires : du 09/02 18:00 au 10/02 17:00.
        let hourly = kept.iter().filter(|e| now - e.started_at < Duration::hours(24)).count();
        assert_eq!(hourly, 24);
        let days: HashSet<i64> = kept.iter().map(|e| day_bucket(e.started_at)).collect();
        // 15 jours (27/01 → 10/02) + 1er décembre + 1er janvier.
        assert_eq!(days.len(), 17);
        assert!(kept.iter().any(|e| e.started_at == at(2026, 12, 1, 0, 0, 0)));
        assert!(kept.iter().any(|e| e.started_at == at(2027, 1, 1, 0, 0, 0)));
        // Total : 24 horaires (dont le 10/02 00:00) + 14 quotidiennes (27/01 → 09/02, dont la
        // mensuelle du 01/02) + 2 mensuelles (01/12, 01/01) = 40.
        assert_eq!(kept.len(), 24 + 14 + 2);
    }

    #[test]
    fn labeled_backups_are_kept_at_least_30_days() {
        let now = at(2026, 12, 31, 12, 0, 0);
        let young = entry(at(2026, 12, 2, 12, 0, 1), Reason::BeforeImport);
        let young_after = entry(at(2026, 12, 2, 12, 5, 0), Reason::AfterImport);
        let old = entry(at(2026, 12, 1, 11, 59, 59), Reason::AfterImport);
        let month = sched(at(2026, 12, 1, 0, 0, 0));
        let entries = vec![month, old.clone(), young, young_after, sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![old.name]);
    }

    #[test]
    fn labeled_backups_also_fill_the_regular_slots() {
        // Une sauvegarde annotée première du mois reste comme mensuelle après 30 jours.
        let now = at(2027, 6, 1, 12, 0, 0);
        let labeled = entry(at(2026, 12, 1, 0, 0, 0), Reason::BeforeImport);
        let later = sched(at(2026, 12, 1, 1, 0, 0));
        let entries = vec![labeled, later.clone(), sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![later.name]);
    }

    #[test]
    fn the_newest_backup_is_never_deleted() {
        // Bot arrêté 4 ans : la dernière sauvegarde est hors de toutes les fenêtres.
        let now = at(2030, 12, 1, 0, 0, 0);
        let older = sched(at(2026, 1, 1, 0, 0, 0));
        let newest = sched(at(2026, 6, 1, 0, 0, 0));
        let entries = vec![older.clone(), newest];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![older.name]);
    }

    #[test]
    fn backups_dated_in_the_future_are_kept_and_do_not_steal_slots() {
        let now = at(2026, 12, 1, 12, 10, 0);
        let future = sched(at(2026, 12, 1, 12, 5, 0) + Duration::hours(1));
        let current = sched(at(2026, 12, 1, 12, 5, 0));
        let entries = vec![future, current];
        assert!(to_delete(&entries, now, &Policy::default()).is_empty());
    }

    /// Audit n°3 (système S2, univers U4) : des imports répétés ne gardent plus des dizaines de
    /// copies de la base pendant 30 jours ; les plus récentes de chaque univers restent.
    #[test]
    fn labeled_backups_are_capped_per_universe_and_in_total() {
        let now = at(2026, 12, 10, 12, 0, 0);
        let labeled = |minutes: i64, universe: &str| Entry { universe: Some(universe.into()), ..entry(now - Duration::minutes(minutes), Reason::BeforeImport) };
        let policy = Policy::default();
        // L'attaquant : 50 imports dans la dernière heure. Un autre univers : 2 imports hier.
        let mut entries: Vec<Entry> = (1..=50).map(|m| labeled(m, "attacker")).collect();
        entries.push(labeled(24 * 60, "honest"));
        entries.push(labeled(24 * 60 + 1, "honest"));
        let doomed: HashSet<String> = to_delete(&entries, now, &policy).into_iter().collect();
        let kept: Vec<&Entry> = entries.iter().filter(|e| !doomed.contains(&e.name)).collect();
        assert!(kept.iter().filter(|e| e.universe.as_deref() == Some("honest")).count() == 2, "the other universe keeps its backups");
        // 6 protégées pour l'attaquant, plus au plus une par case horaire ou journalière.
        let attacker = kept.iter().filter(|e| e.universe.as_deref() == Some("attacker")).count();
        assert!((6..=8).contains(&attacker), "{attacker}");
        // Plafond total : 100 univers différents.
        let many: Vec<Entry> = (1..=100).map(|m| labeled(m, &format!("u{m}"))).collect();
        assert!(many.len() - to_delete(&many, now, &policy).len() <= policy.labeled_keep_total + 3);
    }

    #[test]
    fn a_recent_backup_is_reused_before_an_import() {
        let now = at(2026, 12, 1, 12, 30, 0);
        let entries = vec![entry(now - Duration::minutes(4), Reason::AfterImport), music(now - Duration::minutes(1))];
        assert!(recent_backup(&entries, now, Duration::minutes(10)));
        assert!(!recent_backup(&entries, now, Duration::minutes(3)), "music backups do not count");
        assert!(!recent_backup(&[], now, Duration::minutes(10)));
    }

    #[test]
    fn identical_timestamps_are_decided_by_name() {
        let now = at(2026, 12, 1, 12, 30, 0);
        let t = at(2026, 12, 1, 11, 0, 0);
        let a = entry(t, Reason::AfterImport);
        let s = sched(t);
        // Annotée : gardée de toute façon ; la programmée perd la case (« after » < « scheduled »).
        let entries = vec![s.clone(), a, sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![s.name]);
    }

    fn music(t: DateTime<Utc>) -> Entry {
        entry(t, Reason::Music)
    }

    #[test]
    fn only_the_last_two_music_backups_are_kept() {
        let now = at(2026, 12, 29, 12, 0, 0);
        let weeks: Vec<Entry> = (0..4).map(|w| music(at(2026, 12, 1, 3, 0, 0) + Duration::weeks(w))).collect();
        let doomed = to_delete(&weeks, now, &Policy::default());
        assert_eq!(doomed, vec![weeks[0].name.clone(), weeks[1].name.clone()]);
        // Même très vieilles, les deux dernières restent (pas de limite d'âge).
        assert_eq!(to_delete(&weeks[2..], at(2035, 1, 1, 0, 0, 0), &Policy::default()), Vec::<String>::new());
    }

    #[test]
    fn music_and_regular_backups_never_take_each_other_s_slots() {
        let now = at(2026, 12, 1, 12, 30, 0);
        // La musique est la plus ancienne de l'heure, du jour et du mois : elle ne compte pas.
        let m = music(at(2026, 12, 1, 0, 0, 0));
        let first = sched(at(2026, 12, 1, 0, 0, 1));
        let second = sched(at(2026, 12, 1, 0, 30, 0));
        let entries = vec![m, first, second.clone(), sched(now)];
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![second.name]);
        // Une sauvegarde des musiques ne compte pas comme la sauvegarde de l'heure.
        assert!(!has_backup_this_hour(&[music(now)], now));
    }

    #[test]
    fn music_backups_dated_in_the_future_are_kept() {
        let now = at(2026, 12, 1, 12, 0, 0);
        let entries: Vec<Entry> = [-14, -7, -1, 1].iter().map(|d| music(now + Duration::days(*d))).collect();
        assert_eq!(to_delete(&entries, now, &Policy::default()), vec![entries[0].name.clone()]);
    }

    #[test]
    fn a_music_backup_is_due_once_a_week() {
        let now = at(2026, 12, 8, 12, 0, 0);
        let p = Policy::default();
        assert!(music_due(&[], now, &p));
        assert!(music_due(&[sched(now)], now, &p), "regular backups do not count");
        assert!(!music_due(&[music(now - Duration::days(7) + Duration::seconds(1))], now, &p));
        assert!(music_due(&[music(now - Duration::days(7))], now, &p));
    }

    #[test]
    fn has_backup_this_hour_uses_the_utc_hour() {
        let entries = vec![sched(at(2026, 12, 1, 11, 59, 59))];
        assert!(has_backup_this_hour(&entries, at(2026, 12, 1, 11, 0, 0)));
        assert!(!has_backup_this_hour(&entries, at(2026, 12, 1, 12, 0, 0)));
        assert!(!has_backup_this_hour(&[], at(2026, 12, 1, 12, 0, 0)));
    }
}
