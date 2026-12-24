// SPDX-License-Identifier: AGPL-3.0-only
//! Reads one audio with a model, as the Mac app does without a server:
//! `cargo run --features speech --example entendre -- model.bin audio.pcm`
//! (16 kHz, mono, 32-bit float).

fn main() {
    let mut args = std::env::args().skip(1).map(std::path::PathBuf::from);
    let (Some(model), Some(pcm)) = (args.next(), args.next()) else {
        eprintln!("entendre model.bin audio.pcm");
        std::process::exit(2);
    };
    match bridge::speech::transcribe(&model, &pcm, 8, |p| eprint!("{p}% ")) {
        Ok(heard) => {
            eprintln!();
            println!("{}", bridge::heard::clock(heard.seconds));
            for s in heard.segments {
                println!("[{}] {}", bridge::heard::clock(s.start), s.text);
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
