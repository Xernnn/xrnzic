//! What a sound is known by: the peaks of its spectrum in four bands, packed the way Shazam's own
//! app does. Worked out by SongRec (<https://github.com/marin-m/SongRec>, GPL-3.0), which this
//! follows step by step.

use realfft::RealFftPlanner;

pub const RATE: usize = 16_000;
const WINDOW: usize = 2048;
const HOP: usize = 128;
const BINS: usize = WINDOW / 2 + 1;
/// How many windows are kept, a power of two so an index wraps by its low bits.
const RING: usize = 256;
/// The least a peak's logarithm counts as.
const FLOOR: f32 = 1. / 64.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peak {
    /// Which window, 128 samples apart.
    pub pass: u32,
    pub magnitude: u16,
    /// 64ths of a bin.
    pub bin: u16,
}

pub struct Fingerprint {
    pub samples: u32,
    /// 250 to 519 Hz, to 1449, to 3499, to 5500.
    pub bands: [Vec<Peak>; 4],
}

type Rows = Vec<Vec<f32>>;

fn at(now: usize, back: i32) -> usize {
    (now as i32 + back).rem_euclid(RING as i32) as usize
}

pub fn of(sound: &[i16]) -> Fingerprint {
    let hann: Vec<f32> = (1..=WINDOW)
        .map(|i| {
            let turn = i as f64 / (WINDOW + 1) as f64 * std::f64::consts::TAU;
            (0.5 * (1. - turn.cos())) as f32
        })
        .collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let (mut input, mut spectrum) = (fft.make_input_vec(), fft.make_output_vec());
    let mut heard = [0i16; WINDOW];
    let mut plain: Rows = vec![vec![0.; BINS]; RING];
    let mut spread: Rows = vec![vec![0.; BINS]; RING];
    let mut bands: [Vec<Peak>; 4] = Default::default();
    for (n, hop) in sound.chunks_exact(HOP).enumerate() {
        heard.copy_within(HOP.., 0);
        heard[WINDOW - HOP..].copy_from_slice(hop);
        for (slot, (s, w)) in input.iter_mut().zip(heard.iter().zip(&hann)) {
            *slot = f32::from(*s) * w;
        }
        fft.process(&mut input, &mut spectrum).expect("the buffers are the planner's own");
        let row = n % RING;
        for (slot, c) in plain[row].iter_mut().zip(&spectrum) {
            *slot = ((c.re * c.re + c.im * c.im) / 131_072.).max(1e-10);
        }
        // Each bin takes the loudest of itself and the two above it, and lends it to three
        // windows before.
        let mut wide = plain[row].clone();
        for i in 0..BINS - 2 {
            wide[i] = wide[i].max(wide[i + 1]).max(wide[i + 2]);
        }
        for back in [-1, -3, -6] {
            for (slot, w) in spread[at(row, back)].iter_mut().zip(&wide) {
                *slot = slot.max(*w);
            }
        }
        spread[row] = wide;
        if n + 1 >= 46 {
            peaks(&plain, &spread, n + 1, &mut bands);
        }
    }
    Fingerprint { samples: sound.len() as u32, bands }
}

/// The peaks of the window 46 before `next`: louder than what surrounds it in pitch and in time.
fn peaks(plain: &Rows, spread: &Rows, next: usize, bands: &mut [Vec<Peak>; 4]) {
    let here = &plain[at(next, -46)];
    let before = &spread[at(next, -49)];
    for bin in 10..=1014usize {
        let loud = here[bin];
        if loud < FLOOR || loud < before[bin - 1] {
            continue;
        }
        let near = [-10i32, -7, -4, -3, 1, 2, 5, 8];
        let beside = near.iter().map(|o| before[(bin as i32 + o) as usize]).fold(0., f32::max);
        if loud <= beside {
            continue;
        }
        let times = [-53, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249];
        let around = times.iter().map(|o| spread[at(next, *o)][bin - 1]).fold(beside, f32::max);
        if loud <= around {
            continue;
        }
        let height = |b: usize| here[b].ln().max(FLOOR) * 1477.3 + 6144.;
        let (top, left, right) = (height(bin), height(bin - 1), height(bin + 1));
        let curve = top * 2. - left - right;
        let shift = if curve > 0. { (right - left) * 32. / curve } else { 0. };
        let fine = (bin as i32 * 64 + shift as i32) as u16;
        let band = match (f32::from(fine) * (RATE as f32 / 2. / 1024. / 64.)) as i32 {
            250..=519 => 0,
            520..=1449 => 1,
            1450..=3499 => 2,
            3500..=5500 => 3,
            _ => continue,
        };
        bands[band].push(Peak { pass: (next - 46) as u32, magnitude: top as u16, bin: fine });
    }
}

impl Fingerprint {
    pub fn millis(&self) -> u32 {
        (u64::from(self.samples) * 1000 / RATE as u64) as u32
    }

    /// The packed form, its checksum included.
    pub fn pack(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for (i, peaks) in self.bands.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
            let mut band = Vec::new();
            let mut pass = 0;
            for p in peaks {
                if p.pass - pass >= 255 {
                    band.push(0xff);
                    band.extend(p.pass.to_le_bytes());
                    pass = p.pass;
                }
                band.push((p.pass - pass) as u8);
                band.extend(p.magnitude.to_le_bytes());
                band.extend(p.bin.to_le_bytes());
                pass = p.pass;
            }
            body.extend((0x6003_0040 + i as u32).to_le_bytes());
            body.extend((band.len() as u32).to_le_bytes());
            body.extend(&band);
            body.resize(body.len().next_multiple_of(4), 0);
        }
        let size = body.len() as u32 + 8;
        let words = [
            size,
            0x9411_9c00,
            0,
            0,
            0,
            3 << 27,
            0,
            0,
            self.samples + 3840,
            (15 << 19) + 0x4_0000,
            0x4000_0000,
            size,
        ];
        let mut rest: Vec<u8> = words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
        rest.extend(body);
        let mut out = 0xcafe_2580u32.to_le_bytes().to_vec();
        out.extend(crc32(&rest).to_le_bytes());
        out.extend(rest);
        out
    }
}

/// The CRC-32 of zip and PNG.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn sample() -> serde_json::Value {
        serde_json::from_str(include_str!("../../../../docs/xrnzic/rec-sample.json")).unwrap()
    }

    fn bands(v: &serde_json::Value) -> [Vec<Peak>; 4] {
        let all: Vec<Vec<(u32, u16, u16)>> = serde_json::from_value(v.clone()).unwrap();
        let peak = |(pass, magnitude, bin)| Peak { pass, magnitude, bin };
        let all: Vec<Vec<Peak>> =
            all.into_iter().map(|b| b.into_iter().map(peak).collect()).collect();
        all.try_into().unwrap()
    }

    /// The made-up sound the sample describes.
    fn sound(v: &serde_json::Value) -> Vec<i16> {
        let (rate, n) = (v["rate"].as_f64().unwrap(), v["samples"].as_u64().unwrap());
        let notes: Vec<f64> = serde_json::from_value(v["notes"].clone()).unwrap();
        let voices: Vec<(usize, f64)> = serde_json::from_value(v["voices"].clone()).unwrap();
        let mut seed = v["seed"].as_u64().unwrap();
        (0..n)
            .map(|i| {
                let t = i as f64 / rate;
                let k = (t * 8.).floor();
                let fade = (-4. * (t * 8. - k)).exp();
                let mut s = 0.;
                for (m, gain) in &voices {
                    let f = notes[(k as usize * 7 + m) % 15];
                    s += gain * (std::f64::consts::TAU * f * t).sin() * fade;
                }
                seed = (seed * 1_103_515_245 + 12_345) & 0x7fff_ffff;
                s += ((seed >> 16) as f64 / 16_384. - 1.) * 0.05;
                (s * 7000. + 0.5).floor() as i16
            })
            .collect()
    }

    #[test]
    fn a_known_sound_has_its_known_peaks() {
        let v = sample();
        let sound = sound(&v["sound"]);
        let first: Vec<i16> = serde_json::from_value(v["sound"]["first"].clone()).unwrap();
        assert!(sound[1000..1008].iter().zip(&first).all(|(a, b)| (a - b).abs() <= 1));
        let (got, want) = (of(&sound).bands, bands(&v["peaks"]));
        let near = |a: &Peak, b: &Peak| {
            a.pass == b.pass && a.bin.abs_diff(b.bin) <= 2 && a.magnitude.abs_diff(b.magnitude) <= 3
        };
        let total: usize = want.iter().map(Vec::len).sum();
        let within = |a: &[Vec<Peak>; 4], b: &[Vec<Peak>; 4]| -> usize {
            let hits = |(a, b): (&Vec<Peak>, &Vec<Peak>)| {
                a.iter().filter(|p| b.iter().any(|q| near(p, q))).count()
            };
            a.iter().zip(b).map(hits).sum()
        };
        let found = within(&want, &got);
        assert!(found * 100 >= total * 97, "{found} of {total}");
        let extra = got.iter().map(Vec::len).sum::<usize>() - within(&got, &want);
        assert!(extra * 100 <= total * 3, "{extra} too many");
    }

    #[test]
    fn it_is_packed_the_way_the_service_reads_it() {
        let v = &sample()["encoding"];
        let print = Fingerprint {
            samples: v["samples"].as_u64().unwrap() as u32,
            bands: bands(&v["peaks"]),
        };
        let packed = base64::engine::general_purpose::STANDARD.encode(print.pack());
        assert_eq!(packed, v["base64"].as_str().unwrap());
        assert_eq!(print.millis(), 3000);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn silence_has_none() {
        assert!(of(&[0; RATE]).bands.iter().all(Vec::is_empty));
        assert!(of(&[]).bands.iter().all(Vec::is_empty));
    }
}
