// SPDX-License-Identifier: AGPL-3.0-only
//! What was heard, once a speech model has read an audio: sentences with
//! their time, without what such a model makes up on a silence.

use serde::{Deserialize, Serialize};

/// One stretch of speech.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    /// Seconds from the start of the audio.
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A whole audio, read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Heard {
    /// How long the audio lasts, in seconds.
    pub seconds: f64,
    /// Empty when nobody speaks.
    pub segments: Vec<Segment>,
}

/// What Whisper makes up on a silence, learned from the subtitles it was
/// trained on.
const MADE_UP: [&str; 8] = [
    "sous-titr",
    "amara.org",
    "merci d'avoir regard",
    "merci d’avoir regard",
    "abonnez-vous",
    "thanks for watching",
    "sous titres réalisé",
    "sous titres par",
];

/// Whether a line is only a made up phrase: once it and what follows are
/// taken out, two letters at most are left. « Penser à vérifier les
/// sous-titres du film » is speech, and stays.
fn made_up(line: &str) -> bool {
    let mut rest = line.to_lowercase();
    let mut found = false;
    for phrase in MADE_UP {
        if let Some(at) = rest.find(phrase) {
            rest.truncate(at);
            found = true;
        }
    }
    found && rest.chars().filter(|c| c.is_alphanumeric()).count() < 3
}

/// Whether a line only names a sound: « [Musique] », « (rires) », « *toux* ».
fn sound(line: &str) -> bool {
    [('[', ']'), ('(', ')'), ('*', '*'), ('♪', '♪')]
        .iter()
        .any(|(open, close)| {
            line.starts_with(*open) && line.ends_with(*close) && line.matches(*close).count() <= 2
        })
}

/// The segments worth writing: no silence turned into words, no line without
/// a word, and a line the model repeats in a loop kept once.
pub fn clean(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for mut segment in segments {
        segment.text = segment
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !segment.text.chars().any(char::is_alphanumeric)
            || made_up(&segment.text)
            || sound(&segment.text)
        {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.text.to_lowercase() == segment.text.to_lowercase() => {
                last.end = segment.end;
            }
            _ => out.push(segment),
        }
    }
    out
}

/// Minutes and seconds, `04:07`; the hours come before them from an hour on.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    match s / 3600 {
        0 => format!("{:02}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(lines: &[&str]) -> Vec<String> {
        let segments = lines
            .iter()
            .enumerate()
            .map(|(i, text)| Segment {
                start: i as f64,
                end: i as f64 + 1.0,
                text: text.to_string(),
            })
            .collect();
        clean(segments).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn what_a_model_makes_up_on_a_silence_is_not_written() {
        assert!(said(&[
            "Sous-titrage Société Radio-Canada",
            " . . . ",
            "Merci d'avoir regardé cette vidéo !"
        ])
        .is_empty());
        assert_eq!(
            said(&["Penser à vérifier les sous-titres du film."]),
            ["Penser à vérifier les sous-titres du film."]
        );
        assert_eq!(
            said(&["[Musique]", "(rires)", "*toux*", "Oui (enfin, presque)."]),
            ["Oui (enfin, presque)."]
        );
    }

    #[test]
    fn a_line_said_in_a_loop_is_kept_once_and_lasts_as_long() {
        let loops = (0..4)
            .map(|i| Segment {
                start: f64::from(i),
                end: f64::from(i) + 1.0,
                text: " On y va. ".into(),
            })
            .collect();
        let kept = clean(loops);
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].start, kept[0].end), (0.0, 4.0));
        assert_eq!(kept[0].text, "On y va.");
    }

    #[test]
    fn the_time_is_readable_beyond_an_hour() {
        assert_eq!(clock(247.9), "04:07");
        assert_eq!(
            clock(3847.0).split(':').collect::<Vec<_>>(),
            ["1", "04", "07"]
        );
        assert_eq!(clock(-1.0), "00:00");
    }
}
