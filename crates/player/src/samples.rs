//! The sound of a file or an address as plain samples, for listening to it in the app
//! (`limusic_core::twins`).

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use libmpv2::events::{Event, EventContext};
use libmpv2::Mpv;

/// The first `secs` of `input` at `rate`, mono, -1 to 1. Written to `part` on the way, which is gone
/// afterwards. An mpv of its own, as in `decode_to_wav`: `ao=pcm` is for the whole instance.
pub fn samples(
    input: &str,
    headers: &HashMap<String, String>,
    rate: u32,
    secs: f64,
    patience: Duration,
    part: &Path,
) -> anyhow::Result<Vec<f32>> {
    let done = write(input, headers, rate, secs, patience, part);
    let bytes = done.and_then(|()| Ok(std::fs::read(part)?));
    let _ = std::fs::remove_file(part);
    let pairs = bytes?;
    Ok(pairs
        .chunks_exact(2)
        .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.)
        .collect())
}

fn write(
    input: &str,
    headers: &HashMap<String, String>,
    rate: u32,
    secs: f64,
    patience: Duration,
    part: &Path,
) -> anyhow::Result<()> {
    let mpv = Mpv::new().map_err(|e| anyhow!("{e}"))?;
    let set = |name: &str, to: &str| mpv.set_property(name, to).map_err(|e| anyhow!("{name}: {e}"));
    let named = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name));
    if let Some((_, ua)) = named("user-agent") {
        set("user-agent", ua)?;
    }
    if let Some((_, proxy)) = named("http-proxy") {
        set("http-proxy", proxy)?;
    }
    let rest: Vec<String> = headers
        .iter()
        .filter(|(k, _)| !["user-agent", "http-proxy"].contains(&k.to_lowercase().as_str()))
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    if !rest.is_empty() {
        set("http-header-fields", &rest.join(","))?;
    }
    set("ao-pcm-file", part.to_str().ok_or_else(|| anyhow!("a path that is not text"))?)?;
    let (rate, secs) = (rate.to_string(), format!("{secs:.0}"));
    for (name, to) in [
        ("vid", "no"),
        ("ao", "pcm"),
        ("ao-pcm-waveheader", "no"),
        ("audio-samplerate", rate.as_str()),
        ("audio-channels", "mono"),
        // Two loud sides added up would be cut off.
        ("audio-normalize-downmix", "yes"),
        ("audio-format", "s16"),
        ("untimed", "yes"),
        ("end", secs.as_str()),
        ("idle", "no"),
        ("cache", "no"),
        ("audio-display", "no"),
        ("config", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("af", ""),
    ] {
        set(name, to)?;
    }
    mpv.command("loadfile", &[&super::quoted(input), "replace"])
        .map_err(|e| anyhow!("{}", super::friendly_error(&e)))?;
    let mut events = EventContext::new(mpv.ctx);
    events.disable_deprecated_events().ok();
    let begun = Instant::now();
    loop {
        match events.wait_event(0.1) {
            // The end of the file, or of `secs`.
            Some(Ok(Event::EndFile(reason))) if reason as i32 == 0 => return Ok(()),
            Some(Ok(Event::EndFile(reason))) => bail!("mpv ended with reason {}", reason as i32),
            Some(Err(e)) => bail!("{}", super::friendly_error(&e)),
            _ if begun.elapsed() > patience => bail!("took too long"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_as_it_sounds() {
        let dir = std::env::temp_dir().join(format!("xrnzic-samples-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A second of a loud 440 Hz tone in 48 kHz stereo.
        let (path, rate) = (dir.join("tone.wav"), 48_000u32);
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + rate * 4).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 2, 0]);
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 4).to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend((rate * 4).to_le_bytes());
        for i in 0..rate {
            let s = (f64::from(i) * 440. * std::f64::consts::TAU / f64::from(rate)).sin();
            let s = ((s * 16_000.) as i16).to_le_bytes();
            wav.extend([s[0], s[1], s[0], s[1]]);
        }
        std::fs::write(&path, wav).unwrap();
        let part = dir.join("tone.part");
        let read = |input: &str, secs: f64| {
            samples(input, &HashMap::new(), 16_000, secs, Duration::from_secs(20), &part)
        };
        let all = read(path.to_str().unwrap(), 60.).unwrap();
        assert!((15_900..=16_100).contains(&all.len()), "{}", all.len());
        let loudest = all.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!((0.45..0.53).contains(&loudest), "{loudest}");
        let turns = all.windows(2).filter(|w| w[0] < 0. && w[1] >= 0.).count();
        assert!((438..=442).contains(&turns), "{turns} turns a second");
        assert!(!part.exists() && read("/nowhere/at/all.wav", 60.).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
