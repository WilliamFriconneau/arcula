// SPDX-License-Identifier: AGPL-3.0-only
//! The days of the home page: the civil day of the person reading, and the cards of what
//! arrived besides notes (files and tables).

use arcula_core::{Base, FileRecord, State};
use axum::http::{header, HeaderMap};
use jiff::{tz::TimeZone, Timestamp};

use crate::civil::{days_from_civil, paris_clock, paris_today};
use crate::i18n::{self, Language};
use crate::site::escape;

/// Cookie holding the IANA time zone of the browser, written by the home page script.
pub(crate) const ZONE_COOKIE: &str = "scribe_tz";
const DEFAULT_ZONE: &str = "Europe/Paris";

/// The time zone days are cut in: the one the browser announced, else Europe/Paris.
pub(crate) struct Zone {
    zone: Option<TimeZone>,
    name: String,
}

impl Zone {
    pub(crate) fn from_headers(headers: &HeaderMap) -> Self {
        let asked = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .find_map(|pair| pair.trim().strip_prefix(ZONE_COOKIE)?.strip_prefix('='));
        Self::named(asked.unwrap_or(DEFAULT_ZONE))
    }

    fn named(name: &str) -> Self {
        let plausible = !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('/')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b));
        match plausible.then(|| TimeZone::get(name).ok()).flatten() {
            Some(zone) => Self { zone: Some(zone), name: name.to_string() },
            None => Self { zone: TimeZone::get(DEFAULT_ZONE).ok(), name: DEFAULT_ZONE.to_string() },
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    fn zoned(&self, at: i64) -> Option<jiff::Zoned> {
        Some(Timestamp::from_second(at).ok()?.to_zoned(self.zone.clone()?))
    }

    /// Day number (days since 1970-01-01) of an instant.
    pub(crate) fn day(&self, at: i64) -> i64 {
        // Without a time zone database, the built-in Paris rule still holds.
        self.zoned(at).map_or_else(
            || paris_today(at),
            |z| days_from_civil(z.year().into(), z.month().into(), z.day().into()),
        )
    }

    /// Wall-clock time, as `HH:MM`.
    pub(crate) fn clock(&self, at: i64) -> String {
        self.zoned(at).map_or_else(|| paris_clock(at), |z| format!("{:02}:{:02}", z.hour(), z.minute()))
    }
}

/// Something that arrived in the memory, besides a note.
#[derive(Clone, Copy)]
pub(crate) enum Arrival<'a> {
    File(&'a FileRecord),
    Table(&'a Base),
}

impl<'a> Arrival<'a> {
    pub(crate) fn at(&self) -> i64 {
        match self {
            Self::File(file) => file.created_at,
            Self::Table(base) => base.created_at,
        }
    }

    pub(crate) fn space(&self) -> &'a str {
        match self {
            Self::File(file) => &file.space,
            Self::Table(base) => &base.space,
        }
    }

    pub(crate) fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }
}

/// Files and tables of the account that its owner can read, newest first.
pub(crate) fn arrivals<'a>(state: &'a State, account: &'a str) -> Vec<Arrival<'a>> {
    let mut all: Vec<Arrival<'a>> = crate::derive::home_files(state, account)
        .into_iter()
        .map(Arrival::File)
        .chain(
            state
                .live_bases(account)
                .filter(|base| !state.is_retired(account, &base.space))
                .map(Arrival::Table),
        )
        .collect();
    all.sort_by_key(|a| {
        let order = match a {
            Arrival::File(file) => file.seq,
            Arrival::Table(_) => 0,
        };
        std::cmp::Reverse((a.at(), order))
    });
    all
}

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.chars().take(5).collect::<String>().to_uppercase()).unwrap_or_default()
}

/// The badge of a file: what it is for the person, from its extension.
fn file_kind(extension: &str, language: Language) -> (&'static str, String) {
    match extension {
        "STL" | "3MF" | "GLB" | "GLTF" | "OBJ" | "STEP" | "STP" => ("solid", "3D".to_string()),
        "PDF" => ("report", "PDF".to_string()),
        "HTML" | "HTM" => ("report", language.text(i18n::KIND_REPORT).to_string()),
        "PNG" | "JPG" | "JPEG" | "WEBP" | "GIF" | "HEIC" => ("image", language.text(i18n::KIND_IMAGE).to_string()),
        "" => ("other", language.text(i18n::KIND_FILE).to_string()),
        other => ("other", other.to_string()),
    }
}

/// The first rows of a table, drawn small.
pub(crate) fn table_visual(base: &Base) -> String {
    let cells = |values: Vec<String>, class: &str| {
        let cells: String = values
            .iter()
            .take(3)
            .map(|value| format!("<span>{}</span>", escape(&value.chars().take(24).collect::<String>())))
            .collect();
        format!(r#"<span class="{class}">{cells}</span>"#)
    };
    let mut rows = cells(base.columns.iter().map(|c| crate::words::label(&c.name)).collect(), "obj-row head");
    for row in base.rows.iter().take(4) {
        rows.push_str(&cells(row.clone(), "obj-row"));
    }
    format!(r#"<span class="obj-visual obj-table" aria-hidden="true">{rows}</span>"#)
}

/// One card: a picture, a badge, the name, then where and when.
pub(crate) fn card(arrival: Arrival<'_>, space: &str, zone: &Zone, language: Language) -> String {
    let (href, class, badge, name, visual, detail) = match arrival {
        Arrival::File(file) => {
            let extension = extension(&file.name);
            let (class, badge) = file_kind(&extension, language);
            let visual = crate::derive::picture(file, &extension).unwrap_or_else(|| {
                format!(r#"<span class="obj-visual obj-plain" aria-hidden="true">{}</span>"#, escape(&extension))
            });
            let href = format!("/app/files/{}", crate::ui::enc(&file.space));
            (href, class, badge, file.name.clone(), visual, None)
        }
        Arrival::Table(base) => {
            let count = base.active_count();
            let rows = if count > 1 { i18n::TABLES_ROW_MANY } else { i18n::TABLES_ROW_ONE };
            let href = format!("/app/base/{}/{}", crate::ui::enc(&base.space), crate::ui::enc(&base.id));
            let detail = language.format(rows, &[("count", &count.to_string())]);
            let badge = language.text(i18n::KIND_TABLE).to_string();
            (href, "table", badge, crate::words::label(&base.name), table_visual(base), Some(detail))
        }
    };
    let mut meta = vec![space.to_string()];
    meta.extend(detail);
    meta.push(zone.clock(arrival.at()));
    format!(
        r#"<li><a href="{href}">{visual}<span class="obj-kind k-{class}">{badge}</span><span class="obj-name" title="{name}">{name}</span><span class="obj-meta">{meta}</span></a></li>"#,
        href = escape(&href),
        badge = escape(&badge),
        name = escape(&name),
        meta = escape(&meta.join(" · ")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_cut_at_the_midnight_of_the_announced_zone() {
        // 23:30 UTC on 1 December 2026: already the 2nd in Paris, still the 1st in Montreal.
        let at = days_from_civil(2026, 12, 1) * 86_400 + 23 * 3_600 + 1_800;
        let paris = Zone::named("Europe/Paris");
        let montreal = Zone::named("America/Montreal");
        assert_eq!(paris.day(at), days_from_civil(2026, 12, 2));
        assert_eq!(montreal.day(at), days_from_civil(2026, 12, 1));
        assert_eq!((paris.clock(at).as_str(), montreal.clock(at).as_str()), ("00:30", "18:30"));
        assert_eq!(paris.day(at - 1_801), days_from_civil(2026, 12, 1));
    }

    #[test]
    fn an_unknown_or_hostile_zone_falls_back_to_paris() {
        for name in ["", "Nowhere/Nothing", "../../etc/passwd", "/etc/localtime", "Europe/Paris\"><x"] {
            assert_eq!(Zone::named(name).name(), "Europe/Paris", "{name}");
        }
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "a=1; scribe_tz=Asia/Tokyo; b=2".parse().unwrap());
        assert_eq!(Zone::from_headers(&headers).name(), "Asia/Tokyo");
    }
}
