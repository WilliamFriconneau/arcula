// SPDX-License-Identifier: AGPL-3.0-only
//! Whisper inside the app (whisper.cpp, on the Mac's GPU): the mode without a
//! server reads its audios here, and nothing leaves the machine. The app
//! decodes the audio first: 16 kHz, mono, 32-bit float, little-endian, no
//! header.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::heard::{clean, Heard, Segment};

const RATE: f64 = 16_000.0;

/// Below this peak (-50 dB) there is no sound at all: the microphone was off.
const SILENCE: f32 = 0.003_16;

/// Reads `pcm` with the model at `model`. `progress` is told the percent done.
pub fn transcribe(
    model: &Path,
    pcm: &Path,
    threads: u32,
    progress: impl FnMut(i32) + 'static,
) -> Result<Heard, String> {
    let samples = samples(pcm).map_err(|e| format!("the audio cannot be read: {e}"))?;
    let seconds = samples.len() as f64 / RATE;
    if samples.iter().fold(0f32, |m, s| m.max(s.abs())) < SILENCE {
        return Ok(Heard {
            seconds,
            segments: Vec::new(),
        });
    }
    let model = model.to_str().ok_or("the model's path is not text")?;
    let context = WhisperContext::new_with_params(model, WhisperContextParameters::default())
        .map_err(|e| format!("the speech model cannot be read: {e}"))?;
    let mut state = context
        .create_state()
        .map_err(|e| format!("whisper: {e}"))?;
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    // The language is heard, not asked: a meeting is not always in the
    // language of the Mac.
    params.set_language(Some("auto"));
    params.set_n_threads(i32::try_from(threads).unwrap_or(4).max(1));
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_print_special(false);
    params.set_progress_callback_safe(progress);
    state
        .full(params, &samples)
        .map_err(|e| format!("whisper failed: {e}"))?;
    let segments = state
        .as_iter()
        .map(|s| Segment {
            // Hundredths of a second.
            start: s.start_timestamp() as f64 / 100.0,
            end: s.end_timestamp() as f64 / 100.0,
            text: s.to_string(),
        })
        .collect();
    Ok(Heard {
        seconds,
        segments: clean(segments),
    })
}

fn samples(pcm: &Path) -> std::io::Result<Vec<f32>> {
    let file = File::open(pcm)?;
    let count = file.metadata()?.len() as usize / 4;
    let mut file = BufReader::with_capacity(1 << 20, file);
    let mut samples = Vec::with_capacity(count);
    let mut four = [0u8; 4];
    for _ in 0..count {
        file.read_exact(&mut four)?;
        samples.push(f32::from_le_bytes(four));
    }
    Ok(samples)
}
