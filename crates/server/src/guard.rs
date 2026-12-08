// SPDX-License-Identifier: AGPL-3.0-only
//! Content guard for spaces that must not hold personal data. A deployment names the guarded
//! spaces (exact names or prefixes ending with `*`, like a grant), each with a mode (`name`
//! or `name:refuse`; the default mode is `warn`): `warn` writes the note and adds a warning
//! to the answer, `refuse` rejects the write. The guard looks for
//! structured identifiers only (email address, French phone number, social security number,
//! IBAN, date of birth); it never reads meaning, so it is a safety net and not a proof that a
//! note holds no personal data. An admin key may pass `allow_personal: true` to write anyway.

/// What happens when a guarded space receives a note that looks like personal data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GuardMode {
    /// The note is written and the answer carries a warning.
    #[default]
    Warn,
    /// The write is refused.
    Refuse,
}

/// The guarded spaces, each with its own mode or the default one. The default guards nothing.
#[derive(Clone, Debug, Default)]
pub struct ContentGuard {
    spaces: Vec<(String, GuardMode)>,
    mode: GuardMode,
}

impl ContentGuard {
    /// Each entry is a `*`-free name or a `prefix*` pattern (3 characters minimum before the
    /// `*`), optionally followed by `:warn` or `:refuse`; `default_mode` applies to the others.
    /// Blank entries are ignored.
    pub fn new(entries: Vec<String>, default_mode: GuardMode) -> Result<Self, String> {
        let mut spaces = Vec::new();
        for entry in entries {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (space, mode) = match entry.rsplit_once(':') {
                Some((space, "warn")) => (space.trim(), GuardMode::Warn),
                Some((space, "refuse")) => (space.trim(), GuardMode::Refuse),
                Some((_, other)) => {
                    return Err(format!(
                        "invalid content guard mode {other:?} in {entry:?}: use warn or refuse"
                    ))
                }
                None => (entry, default_mode),
            };
            validate_pattern(space)?;
            spaces.push((space.to_owned(), mode));
        }
        Ok(Self {
            spaces,
            mode: default_mode,
        })
    }

    /// Read from the environment: `ARCULA_GUARD` (comma separated entries) and
    /// `ARCULA_GUARD_MODE` (`warn` or `refuse`, default `warn`). A malformed value leaves
    /// the guard empty: the memory keeps working, the deployment logs the error.
    pub fn from_env() -> Self {
        let entries = std::env::var("ARCULA_GUARD")
            .unwrap_or_default()
            .split(',')
            .map(str::to_string)
            .collect();
        let mode = match std::env::var("ARCULA_GUARD_MODE").as_deref() {
            Ok("refuse") => GuardMode::Refuse,
            _ => GuardMode::Warn,
        };
        match Self::new(entries, mode) {
            Ok(guard) => guard,
            Err(error) => {
                eprintln!("arcula: content guard disabled: {error}");
                Self::default()
            }
        }
    }

    /// The mode of the entries that do not name one.
    pub fn mode(&self) -> GuardMode {
        self.mode
    }

    pub fn is_active(&self) -> bool {
        !self.spaces.is_empty()
    }

    /// The mode applying to a space, given its chain (the space and its ancestors), or `None`
    /// when the space is not guarded. When several entries cover it, `refuse` wins.
    pub fn mode_for(&self, chain: &[String]) -> Option<GuardMode> {
        let mut found = None;
        for (space, mode) in &self.spaces {
            if covers(space, chain) {
                if *mode == GuardMode::Refuse {
                    return Some(GuardMode::Refuse);
                }
                found = Some(*mode);
            }
        }
        found
    }

    /// Whether the space is guarded.
    pub fn covers(&self, chain: &[String]) -> bool {
        self.mode_for(chain).is_some()
    }
}

/// Checks the shape of a guarded space: `*`, an exact name, or a prefix of at least 3
/// characters followed by `*`.
fn validate_pattern(space: &str) -> Result<(), String> {
    if space == "*" {
        return Ok(());
    }
    let name = space.strip_suffix('*').unwrap_or(space);
    if name.is_empty() || name.contains('*') || name.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid content guard space {space:?}: use *, a space name or a prefix followed by *"
        ));
    }
    if space.ends_with('*') && name.chars().count() < 3 {
        return Err(format!(
            "invalid content guard space {space:?}: a prefix needs at least 3 characters before the *"
        ));
    }
    Ok(())
}

/// Whether a pattern (`*`, an exact name or a `prefix*`) covers one name of the chain.
fn covers(pattern: &str, chain: &[String]) -> bool {
    if pattern == "*" {
        return true;
    }
    match pattern.strip_suffix('*') {
        Some(prefix) => chain.iter().any(|name| name.starts_with(prefix)),
        None => chain.iter().any(|name| name == pattern),
    }
}

/// The kinds of personal identifier found in a text, without the values. The text is
/// normalised first: invisible format characters are dropped, any white space becomes one
/// space, full-width and Arabic-Indic digits become ASCII digits.
pub fn scan(text: &str) -> Vec<&'static str> {
    let chars = normalize(text);
    let normalized: String = chars.iter().collect();
    let mut found = Vec::new();
    if has_email(&chars) {
        found.push("email");
    }
    if has_number(&chars, is_phone) {
        found.push("phone");
    }
    if has_number(&chars, is_social_security) {
        found.push("social_security");
    }
    if has_iban(&normalized) {
        found.push("iban");
    }
    if has_birth_date(&normalized) {
        found.push("birth_date");
    }
    found
}

fn normalize(text: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());

    for c in text.chars() {
        let c = match c {
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{FEFF}'
            | '\u{00AD}' => continue,
            '\u{FF10}'..='\u{FF19}' => char::from(b'0' + (c as u32 - 0xFF10) as u8),
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
            '\u{FF20}' => '@',
            '\u{FF0E}' | '\u{3002}' => '.',
            c if c.is_whitespace() && c != '\n' && c != '\r' => ' ',
            c => c,
        };
        if c == ' ' && out.last() == Some(&' ') {
            continue;
        }
        // "+33 (0)6": the optional zero is not part of the number.
        if c == ')' && out.ends_with(&['(', '0']) {
            out.truncate(out.len() - 2);
            continue;
        }
        out.push(c);
    }
    out
}

fn has_email(chars: &[char]) -> bool {
    let local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let domain = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-');
    for (at, _) in chars.iter().enumerate().filter(|(_, c)| **c == '@') {
        let has_local = at > 0 && local(chars[at - 1]);
        let mut end = at + 1;
        while end < chars.len() && domain(chars[end]) {
            end += 1;
        }
        let host: String = chars[at + 1..end].iter().collect();
        let host = host.trim_end_matches('.');
        if has_local && host.contains('.') && !host.starts_with('.') {
            let tld = host.rsplit('.').next().unwrap_or("");
            if tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic) {
                return true;
            }
        }
    }
    false
}

/// A run of digits, with whether a single separator links it to the next one.
struct Group {
    start: usize,
    end: usize,
    plus: bool,
    linked: bool,
}

fn groups(chars: &[char]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if let Some(previous) = groups.last_mut() {
            previous.linked =
                previous.end + 1 == start && matches!(chars[previous.end], ' ' | '.' | '-' | '/');
        }
        groups.push(Group {
            start,
            end: i,
            plus: start > 0 && chars[start - 1] == '+',
            linked: false,
        });
    }
    groups
}

/// Whether some run of consecutive digit groups (split by single separators) forms a number
/// that `valid(plus, digits)` accepts, with no letter or digit glued to either end.
fn has_number(chars: &[char], valid: fn(bool, &str) -> bool) -> bool {
    let all = groups(chars);
    for first in 0..all.len() {
        let mut digits = String::new();
        for last in first..all.len().min(first + 8) {
            digits.extend(&chars[all[last].start..all[last].end]);
            if digits.len() > 16 {
                break;
            }
            let before = all[first]
                .start
                .checked_sub(1 + usize::from(all[first].plus));
            let glued = before.is_some_and(|at| chars[at].is_alphanumeric())
                || chars
                    .get(all[last].end)
                    .is_some_and(|c| c.is_alphanumeric());
            if !glued && valid(all[first].plus, &digits) {
                return true;
            }
            if !all[last].linked {
                break;
            }
        }
    }
    false
}

fn is_phone(plus: bool, digits: &str) -> bool {
    let national = |rest: &str| rest.len() == 9 && rest.starts_with(|c| ('1'..='9').contains(&c));
    match digits {
        d if plus && d.starts_with("33") => national(&d[2..]),
        d if d.starts_with("0033") => national(&d[4..]),
        d if d.len() == 10 && d.starts_with('0') => national(&d[1..]),
        _ => false,
    }
}

fn is_social_security(_plus: bool, digits: &str) -> bool {
    if digits.len() != 15 || !digits.starts_with(['1', '2']) {
        return false;
    }
    let month: u32 = digits[3..5].parse().unwrap_or(0);
    if !(1..=12).contains(&month) && !(20..=99).contains(&month) {
        return false;
    }
    let number: u64 = digits[..13].parse().unwrap_or(0);
    let key: u64 = digits[13..].parse().unwrap_or(0);
    97 - number % 97 == key
}

fn iban_valid(compact: &str) -> bool {
    let bytes = compact.as_bytes();
    if !(15..=34).contains(&bytes.len())
        || !bytes[..2].iter().all(u8::is_ascii_uppercase)
        || !bytes[2..4].iter().all(u8::is_ascii_digit)
        || !bytes.iter().all(u8::is_ascii_alphanumeric)
    {
        return false;
    }
    let mut remainder: u32 = 0;
    for &byte in bytes[4..].iter().chain(&bytes[..4]) {
        let value = if byte.is_ascii_digit() {
            u32::from(byte - b'0')
        } else {
            u32::from(byte - b'A') + 10
        };
        remainder = if value >= 10 {
            (remainder * 100 + value) % 97
        } else {
            (remainder * 10 + value) % 97
        };
    }
    remainder == 1
}

fn has_iban(text: &str) -> bool {
    let upper = text.to_uppercase();
    let tokens: Vec<&str> = upper
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|token| !token.is_empty())
        .collect();
    for start in 0..tokens.len() {
        let first = tokens[start].as_bytes();
        if first.len() < 4
            || !first[..2].iter().all(u8::is_ascii_uppercase)
            || !first[2..4].iter().all(u8::is_ascii_digit)
        {
            continue;
        }
        let mut compact = String::new();
        for token in tokens.iter().skip(start).take(9) {
            let token = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            compact.push_str(token);
            if compact.len() > 34 {
                break;
            }
            if iban_valid(&compact) {
                return true;
            }
        }
    }
    false
}

fn has_birth_date(text: &str) -> bool {
    let lower = text.to_lowercase();
    let markers = [
        "né le",
        "née le",
        "né(e) le",
        "nee le",
        "date de naissance",
        "ddn",
        "born on",
        "dob",
    ];
    markers.iter().any(|marker| {
        lower.match_indices(marker).any(|(at, _)| {
            let bounded = lower[..at]
                .chars()
                .next_back()
                .is_none_or(|before| !before.is_alphanumeric());
            if !bounded {
                return false;
            }
            let window: String = lower[at + marker.len()..].chars().take(30).collect();
            window_has_date(&window)
        })
    })
}

const MONTHS: [&str; 12] = [
    "janvier",
    "février",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "août",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
];

fn numeric_date(token: &str) -> bool {
    let parts: Vec<&str> = token.split(['/', '.', '-']).collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| (1..=4).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// A date written with digits (31/12/1980, 1980-12-31, 31.12.80, 31 12 1980) or as a day, a
/// month name and a year (4 mars 1982, 1er mars 1982).
fn window_has_date(window: &str) -> bool {
    let tokens: Vec<&str> = window
        .split_whitespace()
        .map(|token| token.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '(' | ')')))
        .collect();
    let digits = |token: &str, min: usize, max: usize| {
        (min..=max).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_digit())
    };
    tokens.iter().any(|token| numeric_date(token))
        || tokens.windows(3).any(|w| {
            let day = digits(w[0], 1, 2) || w[0] == "1er";
            day && (MONTHS.contains(&w[1]) || digits(w[1], 1, 2)) && digits(w[2], 2, 4)
        })
}

/// The kinds, joined for a message.
pub fn describe(kinds: &[&str]) -> String {
    kinds.join(", ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn emails_are_found_and_plain_at_signs_are_not() {
        assert_eq!(scan("Contact: jane.doe@example.org for details"), ["email"]);
        assert_eq!(scan("write to a+b@mail.example.co."), ["email"]);
        assert!(scan("meet @ 5 pm, price 3 @ 2 euros").is_empty());
        assert!(scan("user@localhost").is_empty());
        assert!(scan("name@domain.c0m1").is_empty());
    }

    #[test]
    fn french_phone_numbers_are_found_in_their_usual_forms() {
        for text in [
            "call 06 12 34 56 78",
            "call 06.12.34.56.78 now",
            "tel 0612345678",
            "tel +33 6 12 34 56 78",
            "tel +33612345678",
            "tel 0033 6 12 34 56 78",
            "tel 01-23-45-67-89.",
        ] {
            assert_eq!(scan(text), ["phone"], "{text}");
        }
        for text in [
            "date 2026-12-02",
            "ref 0012345678",
            "id a0612345678",
            "0612345678a",
            "amount 1 234 567,89",
            "12 34 56 78",
            "06 12 34 56",
        ] {
            assert!(scan(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_social_security_number_needs_a_valid_key() {
        // The key of 1 80 12 75 123 456 is 97 - (1801275123456 mod 97).
        let number: u64 = 1_801_275_123_456;
        let key = 97 - number % 97;
        let valid = format!("1 80 12 75 123 456 {key:02}");
        assert_eq!(scan(&valid), ["social_security"]);
        assert_eq!(scan(&format!("1801275123456{key:02}")), ["social_security"]);
        let wrong = format!("1 80 12 75 123 456 {:02}", (key + 1) % 97);
        assert!(!scan(&wrong).contains(&"social_security"));
        assert!(scan("3 80 12 75 123 456 00").is_empty());
    }

    #[test]
    fn an_iban_needs_a_valid_checksum() {
        assert_eq!(scan("IBAN FR76 3000 6000 0112 3456 7890 189 ok"), ["iban"]);
        assert_eq!(scan("FR7630006000011234567890189"), ["iban"]);
        assert!(scan("DE89 3704 0044 0532 0130 00").contains(&"iban"));
        assert!(scan("FR76 3000 6000 0112 3456 7890 188").is_empty());
        assert!(scan("FR12 is a code").is_empty());
    }

    #[test]
    fn a_birth_date_needs_its_marker() {
        assert_eq!(scan("Née le 14/03/1982 à Lyon"), ["birth_date"]);
        assert_eq!(scan("date de naissance : 1982-03-14"), ["birth_date"]);
        assert_eq!(scan("né le 4 mars 1982"), ["birth_date"]);
        assert!(scan("the meeting is on 14/03/1982").is_empty());
        assert!(scan("né le matin").is_empty());
        assert!(scan("terminé le 12/03/2024, personne le 12/03/2024").is_empty());
        assert!(scan("Adobe 12/03/2021").is_empty());
    }

    #[test]
    fn hidden_characters_and_odd_spaces_do_not_hide_an_identifier() {
        assert_eq!(
            scan("06\u{200B}12\u{200B}34\u{200B}56\u{200B}78"),
            ["phone"]
        );
        assert_eq!(scan("06\u{a0}12\u{a0}34\u{a0}56\u{a0}78"), ["phone"]);
        assert_eq!(scan("+33 (0)6 12 34 56 78"), ["phone"]);
        assert_eq!(scan("06  12  34  56  78 puis 12 rue"), ["phone"]);
        assert_eq!(scan("jane\u{FF20}example.org"), ["email"]);
        assert_eq!(scan("n\u{e9}\u{a0}le 14 03 1982"), ["birth_date"]);
        assert_eq!(scan("ddn 1er mars 1982"), ["birth_date"]);
        assert_eq!(scan("fr76 3000 6000 0112 3456 7890 189"), ["iban"]);
        assert_eq!(scan("FR76-3000-6000-0112-3456-7890-189"), ["iban"]);
    }

    #[test]
    fn a_corsican_department_letter_is_not_read_as_digits() {
        // Department 2A counts as 19 in the key (2A) and 2B as 18.
        let number: u64 = 1_801_219_123_456;
        let key = 97 - number % 97;
        assert_eq!(scan(&format!("1 80 12 2A 123 456 {key:02}")).len(), 0);
        assert_eq!(
            scan(&format!("1 80 12 19 123 456 {key:02}")),
            ["social_security"]
        );
    }

    #[test]
    fn entries_carry_their_own_mode_and_blanks_are_ignored() {
        let guard = ContentGuard::new(
            vec!["work".into(), "pro-*:refuse".into(), "".into(), "care".into()],
            GuardMode::Warn,
        )
        .unwrap();
        let chain = |name: &str| vec![name.to_string()];
        assert_eq!(guard.mode_for(&chain("work")), Some(GuardMode::Warn));
        assert_eq!(guard.mode_for(&chain("pro-a")), Some(GuardMode::Refuse));
        assert_eq!(guard.mode_for(&chain("care")), Some(GuardMode::Warn));
        assert_eq!(guard.mode_for(&chain("home")), None);
        assert!(ContentGuard::new(vec!["work:block".into()], GuardMode::Warn).is_err());
        assert!(!ContentGuard::new(vec!["".into()], GuardMode::Warn)
            .unwrap()
            .is_active());
    }

    #[test]
    fn several_kinds_are_reported_in_order() {
        assert_eq!(scan("jane@example.org, 06 12 34 56 78"), ["email", "phone"]);
        assert!(scan("A method note with no identifier. Rules 2026-12-02.").is_empty());
    }

    #[test]
    fn patterns_follow_the_grant_rules() {
        assert!(ContentGuard::new(vec!["work".into(), "pro-*".into()], GuardMode::Warn).is_ok());
        assert!(ContentGuard::new(vec!["a*b".into()], GuardMode::Warn).is_err());
        assert!(ContentGuard::new(vec!["ab*".into()], GuardMode::Warn).is_err());
        let guard =
            ContentGuard::new(vec!["work".into(), "pro-*".into()], GuardMode::Warn).unwrap();
        assert!(guard.covers(&["work".into()]));
        assert!(guard.covers(&["sub".into(), "work".into()]));
        assert!(guard.covers(&["pro-care".into()]));
        assert!(!guard.covers(&["home".into()]));
        assert!(!ContentGuard::default().is_active());
        assert!(!ContentGuard::default().covers(&["work".into()]));
    }
}
