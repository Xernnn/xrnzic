//! "Even voices" (`docs/xrnzic/listening.md`): in an episode, a quiet guest as easy to hear as a
//! loud host.

/// The rumble out, 3:1 above -30 dBFS, 8 dB up and a limiter: the phone's `VoicesAudioProcessor`
/// does the same.
pub(crate) const FILTER: &str = "@voices:lavfi=[highpass=f=80,acompressor=threshold=-30dB:ratio=3:\
    attack=10:release=250:makeup=8dB,alimiter=limit=1:level=disabled:latency=1]";

#[cfg(test)]
mod tests {
    use crate::{spectrum_hz, EqCurve, Player};
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// The spectrum's band the tones are in.
    const BAND: usize = 13;

    /// A tone, its peaks at `db` below full scale.
    fn tone(path: &Path, db: f64) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..48_000 * 30 {
            let turn = std::f64::consts::TAU * spectrum_hz(BAND) * i as f64 / 48_000.;
            let v = (10f64.powf(db / 20.) * turn.sin()) as f32;
            w.write_sample(v).unwrap();
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
    }

    /// The tone's level, once two readings in a row agree.
    fn level(p: &Player) -> f32 {
        let (end, mut last) = (Instant::now() + Duration::from_secs(6), f32::NAN);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
            let Some(now) = p.spectrum().map(|s| s[BAND]) else { continue };
            if (now - last).abs() < 0.1 {
                return now;
            }
            last = now;
        }
        panic!("the level never settled (last {last})");
    }

    #[test]
    fn a_quiet_voice_comes_up_and_a_loud_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let p = Player::new(dir.path().to_str().unwrap()).unwrap();
        p.mpv().set_property("ao", "null").unwrap();
        let chain = || p.mpv().get_property::<String>("af").unwrap();
        let play = |db: f64| {
            let path = dir.path().join(format!("{db}.wav"));
            tone(&path, db);
            p.load(path.to_str().unwrap(), &Default::default(), None, None, false).unwrap();
            p.play().unwrap();
        };
        let near = |got: f32, want: f32, what: &str| {
            assert!((got - want).abs() < 1.5, "{what}: {got} dB, not {want}");
        };

        play(-36.);
        p.set_spectrum(true);
        near(level(&p), -36., "a quiet voice as it is");
        p.set_voices(true).unwrap();
        near(level(&p), -28., "a quiet voice, evened");
        // Every other change writes the chain again.
        p.set_gain(Some(-2.)).unwrap();
        p.set_playback_params(1.5, 0, Default::default()).unwrap();
        assert!(chain().contains("@voices"), "{}", chain());
        p.set_playback_params(1., 0, Default::default()).unwrap();
        p.set_equalizer(&EqCurve::default()).unwrap();
        assert!(chain().contains("@voices"), "{}", chain());

        play(-6.);
        let loud = level(&p);
        assert!((-14. ..-6.).contains(&loud), "a loud voice, evened: {loud} dB");
        p.set_voices(false).unwrap();
        near(level(&p), -6., "a loud voice as it is");
        assert!(!chain().contains("@voices"), "{}", chain());
    }
}
