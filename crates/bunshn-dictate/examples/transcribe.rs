//! `cargo run -p bunshn-dictate --release --example transcribe -- MODEL.gguf AUDIO.wav`
//! (16 kHz 16-bit WAV), or `-- MODEL.gguf --mic SECONDS` to dictate from the microphone.

use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, src, rest @ ..] = args.as_slice() else {
        return Err("usage: transcribe MODEL.gguf (AUDIO.wav | --mic SECONDS)".into());
    };
    let t0 = Instant::now();
    let m = bunshn_dictate::Model::load(model.as_ref())?;
    eprintln!("loaded in {:.2?}", t0.elapsed());
    let audio = if src == "--mic" {
        let secs: u64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(5);
        eprintln!("recording {secs} s…");
        let r = bunshn_dictate::mic::Recorder::start()?;
        std::thread::sleep(std::time::Duration::from_secs(secs));
        r.stop()
    } else {
        bunshn_dictate::read_wav(&std::fs::read(src)?)?
    };
    let t1 = Instant::now();
    let text = m.transcribe(&audio);
    eprintln!(
        "{:.1} s of audio in {:.2?}",
        audio.len() as f32 / bunshn_dictate::SAMPLE_RATE as f32,
        t1.elapsed()
    );
    println!("{text}");
    Ok(())
}
