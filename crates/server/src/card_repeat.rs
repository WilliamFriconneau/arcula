// SPDX-License-Identifier: AGPL-3.0-only
//! Les tâches qui reviennent : quand une carte marquée « chaque jour », « chaque semaine » ou
//! « chaque mois » arrive dans « fait », la suivante est créée avec la même consigne et une
//! échéance avancée. Rien ne revient tout seul si la personne retire la répétition : c'est elle
//! qui décide. Aucune autre carte n'est touchée, aucune donnée d'autrui n'est lue.

use arcula_core::{NewCard, Store};

use crate::civil::{civil_from_days, days_from_civil, format_date, parse_date, paris_today};

/// Les trois rythmes connus, écrits tels quels dans la base et dans les outils.
pub(crate) const REPEATS: [&str; 3] = ["day", "week", "month"];

/// Le nom porté par l'historique d'une carte née d'une répétition.
pub(crate) const ACTOR: &str = "répétition";

pub(crate) fn valid(repeat: &str) -> bool {
    REPEATS.contains(&repeat)
}

/// La première échéance de la période suivante, jamais dans le passé : une tâche de la semaine
/// dernière revient demain, pas avant-hier.
pub(crate) fn next_due(due: Option<&str>, repeat: &str, today: i64) -> String {
    let start = due.and_then(parse_date).unwrap_or(today);
    let mut next = advance(start, repeat);
    // Une carte très en retard ne rend pas une échéance très ancienne.
    for _ in 0..400 {
        if next > today {
            break;
        }
        next = advance(next, repeat);
    }
    format_date(next)
}

/// Une date avancée d'un jour, d'une semaine ou d'un mois calendaire (le 31 janvier devient le
/// 28 ou le 29 février, jamais le 3 mars).
fn advance(days: i64, repeat: &str) -> i64 {
    match repeat {
        "month" => {
            let (year, month, day) = civil_from_days(days);
            let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
            let (after_year, after_month) = if next_month == 12 {
                (next_year + 1, 1)
            } else {
                (next_year, next_month + 1)
            };
            // Longueur du mois visé : du 1er de ce mois au 1er du suivant.
            let length = days_from_civil(after_year, after_month, 1) - days_from_civil(next_year, next_month, 1);
            days_from_civil(next_year, next_month, day.min(length))
        }
        "week" => days + 7,
        _ => days + 1,
    }
}

/// Crée la carte suivante si celle-ci revient ; renvoie son identifiant et sa nouvelle échéance.
/// Une carte sans répétition, ou retirée entre-temps, ne crée rien.
pub(crate) fn after_done(store: &Store, account: &str, id: &str, now: i64) -> Option<(String, String)> {
    let card = store.card(account, id, now).ok().flatten()?;
    let repeat = card.repeats.as_deref().filter(|repeat| valid(repeat))?;
    let due = next_due(card.due.as_deref(), repeat, paris_today(now));
    let new = NewCard {
        space: &card.space,
        title: &card.title,
        body: &card.body,
        priority: card.priority,
        due: Some(&due),
        repeats: Some(repeat),
    };
    let ids = store.card_add_many(account, &[(new, Vec::new())], ACTOR, now).ok()?;
    ids.into_iter().next().map(|created| (created, due))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> i64 {
        parse_date(text).expect("date d'essai")
    }

    #[test]
    fn a_week_adds_seven_days_and_a_day_adds_one() {
        let today = day("2026-12-25");
        assert_eq!(next_due(Some("2027-01-04"), "week", today), "2027-01-11");
        assert_eq!(next_due(Some("2026-12-25"), "day", today), "2026-12-26");
    }

    #[test]
    fn a_month_keeps_the_day_and_stops_at_the_end_of_a_shorter_month() {
        let today = day("2027-01-31");
        assert_eq!(next_due(Some("2027-01-31"), "month", today), "2027-02-28");
        let leap = day("2028-01-31");
        assert_eq!(next_due(Some("2028-01-31"), "month", leap), "2028-02-29");
        let march = day("2027-01-15");
        assert_eq!(next_due(Some("2027-01-15"), "month", march), "2027-02-15");
    }

    #[test]
    fn a_late_task_comes_back_after_today_never_in_the_past() {
        let today = day("2026-12-25");
        assert_eq!(next_due(Some("2026-12-15"), "day", today), "2026-12-26");
        assert_eq!(next_due(Some("2026-11-01"), "week", today), "2026-12-27");
    }

    #[test]
    fn a_task_without_a_date_starts_from_today() {
        let today = day("2026-12-25");
        assert_eq!(next_due(None, "day", today), "2026-12-26");
        assert_eq!(next_due(None, "month", today), "2027-01-25");
    }

    #[test]
    fn only_the_three_known_rhythms_are_accepted() {
        assert!(valid("day") && valid("week") && valid("month"));
        assert!(!valid("hour") && !valid("") && !valid("Day"));
    }
}
