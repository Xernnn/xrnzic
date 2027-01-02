//! Where a song's moments are in its music video, found by listening to both. `docs/xrnzic/twins.md`
//! has the steps, which the phone app follows too; `twins-sample.json` holds both to them.

use innertube::Segment;
use realfft::RealFftPlanner;

pub const RATE: usize = 16_000;

/// A step of the coarse look: 200 ms, each four windows of 256 ms.
const STEP_MS: i64 = 200;
const STEP: usize = RATE / 5;
const WINDOW: usize = 4096;
const WINDOWS: usize = 4;
/// What the coarse look pays, against how alike two moments are (1 at most): to drift by a step,
/// to jump elsewhere in the song, and for a moment of the video that is not in the song.
const DRIFT: f32 = 0.5;
const JUMP: f32 = 6.;
const OUTSIDE: f32 = 0.75;
/// The least alike two moments of one song are, and the least a stretch is as a whole.
const ALIKE: f32 = 0.3;
const ALIKE_ALL: f32 = 0.5;
/// The shortest stretch believed, in steps: 4 s.
const SHORTEST: usize = 20;
/// Two versions of one song: this much of the shorter is found, this much alike.
const FOUND: f32 = 0.5;
const FOUND_ALIKE: f32 = 0.6;

/// The fine look: 8 bands every 10 ms.
const FINE: usize = RATE / 100;
const FINE_WINDOW: usize = 512;
const BANDS: [usize; 9] = [3, 6, 10, 16, 26, 42, 68, 110, 180];

type Tones = Vec<[f32; 12]>;
type Rises = Vec<[f32; 8]>;

/// The stretches `song` and `video` share, in the song's order, or `None` when the video plays
/// something else. Both mono at [`RATE`].
pub fn align(song: &[f32], video: &[f32]) -> Option<Vec<Segment>> {
    let (s, v) = (tones(song), tones(video));
    if s.len() < SHORTEST || v.len() < SHORTEST {
        return None;
    }
    let path = follow(&s, &v);
    let runs = forward(stretches(&path), &path);
    let found: usize = runs.iter().map(|r| r.1 - r.0).sum();
    let mut alike: Vec<f32> =
        runs.iter().flat_map(|r| path[r.0..r.1].iter().map(|p| p.alike)).collect();
    if (found as f32) < FOUND * s.len().min(v.len()) as f32 || median(&mut alike) < FOUND_ALIKE {
        return None;
    }
    let (fs, fv) = (rises(song), rises(video));
    let mut list: Vec<(Segment, bool)> = Vec::new();
    for &(from, to) in &runs {
        place(&path, from, to, &fs, &fv, &mut list);
    }
    for i in 1..list.len() {
        if list[i - 1].1 && list[i].1 {
            let (a, b) = list.split_at_mut(i);
            cut(&mut a[i - 1].0, &mut b[0].0, &fs, &fv);
        }
    }
    let mut list: Vec<Segment> =
        list.into_iter().map(|(s, _)| s).filter(|s| s.duration_ms > 0).collect();
    // The first stretch begins where the song or the video does.
    let first = list.first_mut()?;
    let more = first.start_ms.min(first.twin_start_ms);
    first.start_ms -= more;
    first.twin_start_ms -= more;
    first.duration_ms += more;
    Some(list)
}

fn hann(n: usize) -> Vec<f32> {
    let turn = std::f64::consts::TAU / (n - 1) as f64;
    (0..n).map(|i| (0.5 - 0.5 * (turn * i as f64).cos()) as f32).collect()
}

/// How loud each of the twelve tones is, every step: what it has more of than the rest of the
/// track, so that two recordings of other instruments still compare.
fn tones(sound: &[f32]) -> Tones {
    let reach = WINDOW + (WINDOWS - 1) * STEP / WINDOWS;
    if sound.len() < reach {
        return Vec::new();
    }
    let n = (sound.len() - reach) / STEP + 1;
    let window = hann(WINDOW);
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let (mut input, mut out) = (fft.make_input_vec(), fft.make_output_vec());
    let hz = |bin: usize| bin as f64 * RATE as f64 / WINDOW as f64;
    let bins: Vec<(usize, usize)> = (1..=WINDOW / 2)
        .filter(|b| (110.0..=3520.0).contains(&hz(*b)))
        .map(|b| (b, (12. * (hz(b) / 440.).log2()).round().rem_euclid(12.) as usize))
        .collect();
    let mut list: Tones = Vec::with_capacity(n);
    for i in 0..n {
        let mut t = [0f32; 12];
        for w in 0..WINDOWS {
            let at = i * STEP + w * STEP / WINDOWS;
            for (slot, (s, w)) in input.iter_mut().zip(sound[at..at + WINDOW].iter().zip(&window)) {
                *slot = s * w;
            }
            fft.process(&mut input, &mut out).expect("the buffers are the planner's own");
            for (bin, tone) in &bins {
                t[*tone] += (20. * out[*bin].norm()).ln_1p() / WINDOWS as f32;
            }
        }
        let mean = t.iter().sum::<f32>() / 12.;
        list.push(t.map(|x| x - mean));
    }
    let mut mean = [0f64; 12];
    for t in &list {
        mean.iter_mut().zip(t).for_each(|(m, x)| *m += f64::from(*x) / n as f64);
    }
    for t in &mut list {
        t.iter_mut().zip(&mean).for_each(|(x, m)| *x -= *m as f32);
        let long = t.iter().map(|x| x * x).sum::<f32>().sqrt();
        // Silence is like nothing.
        let scale = if long > 0.2 { 1. / long } else { 0. };
        t.iter_mut().for_each(|x| *x *= scale);
    }
    list
}

/// What a step of the video is: `off` steps later than the song's moment it sounds like.
#[derive(Clone, Copy)]
struct At {
    off: i64,
    alike: f32,
    /// The song is playing at all.
    inside: bool,
}

/// The cheapest way through the video: at every step one offset to the song, which may stay, drift
/// by a step or jump.
fn follow(s: &Tones, v: &Tones) -> Vec<At> {
    let (ns, width) = (s.len(), s.len() + v.len());
    let mut cost = vec![0f32; width];
    let mut next = vec![0f32; width];
    let mut back = vec![0u8; width * v.len()];
    let mut best = vec![0usize; v.len()];
    for (i, tone) in v.iter().enumerate() {
        let cheapest = least(&cost);
        best[i] = cheapest;
        let jump = cost[cheapest] + JUMP;
        let back = &mut back[i * width..(i + 1) * width];
        for o in 0..width {
            let (mut c, mut from) = (cost[o], 0);
            if o > 0 && cost[o - 1] + DRIFT < c {
                (c, from) = (cost[o - 1] + DRIFT, 1);
            }
            if o + 1 < width && cost[o + 1] + DRIFT < c {
                (c, from) = (cost[o + 1] + DRIFT, 2);
            }
            if jump < c {
                (c, from) = (jump, 3);
            }
            // The song's step under this offset, when it has one.
            let at = (i + ns).checked_sub(o).filter(|at| *at < ns);
            next[o] = c + at.map_or(OUTSIDE, |at| 1. - dot(&s[at], tone));
            back[o] = from;
        }
        std::mem::swap(&mut cost, &mut next);
    }
    let mut o = least(&cost);
    let mut path = vec![At { off: 0, alike: 0., inside: false }; v.len()];
    for i in (0..v.len()).rev() {
        let at = (i + ns).checked_sub(o).filter(|at| *at < ns);
        path[i] = At {
            off: o as i64 - ns as i64,
            alike: at.map_or(0., |at| dot(&s[at], &v[i])),
            inside: at.is_some(),
        };
        o = match back[i * width + o] {
            1 => o - 1,
            2 => o + 1,
            3 => best[i],
            _ => o,
        };
    }
    path
}

fn least(list: &[f32]) -> usize {
    let mut at = 0;
    for (i, x) in list.iter().enumerate() {
        if *x < list[at] {
            at = i;
        }
    }
    at
}

fn dot<const N: usize>(a: &[f32; N], b: &[f32; N]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn median(list: &mut [f32]) -> f32 {
    list.sort_by(f32::total_cmp);
    list.get(list.len() / 2).copied().unwrap_or(0.)
}

/// The stretches of the video, in steps, in which the song plays on.
fn stretches(path: &[At]) -> Vec<(usize, usize)> {
    let mut list = Vec::new();
    let mut from = 0;
    for i in 1..=path.len() {
        let on = path.get(i).is_some_and(|p| p.inside && (p.off - path[i - 1].off).abs() <= 1);
        if on {
            continue;
        }
        let (mut a, mut b) = (from, i);
        while a < b && path[a].alike < ALIKE {
            a += 1;
        }
        while b > a && path[b - 1].alike < ALIKE {
            b -= 1;
        }
        let sum: f32 = path[a..b].iter().map(|p| p.alike).sum();
        if b - a >= SHORTEST && sum >= ALIKE_ALL * (b - a) as f32 {
            list.push((a, b));
        }
        from = i;
    }
    list
}

/// Those of them that tell the song in its order, the heaviest such choice: noise and a chorus sung
/// again are left out.
fn forward(runs: Vec<(usize, usize)>, path: &[At]) -> Vec<(usize, usize)> {
    let weight = |r: &(usize, usize)| path[r.0..r.1].iter().map(|p| p.alike).sum::<f32>();
    let song = |i: usize| i as i64 - path[i].off;
    let mut best: Vec<(f32, Option<usize>)> = runs.iter().map(|r| (weight(r), None)).collect();
    for b in 0..runs.len() {
        let own = best[b].0;
        for a in 0..b {
            let sum = best[a].0 + own;
            if song(runs[a].1 - 1) <= song(runs[b].0) + 1 && sum > best[b].0 {
                best[b] = (sum, Some(a));
            }
        }
    }
    let mut at = (0..runs.len()).max_by(|a, b| best[*a].0.total_cmp(&best[*b].0));
    let mut list = Vec::new();
    while let Some(i) = at {
        list.push(runs[i]);
        at = best[i].1;
    }
    list.reverse();
    list
}

/// How much louder each band got, every 10 ms: where notes and drums begin.
fn rises(sound: &[f32]) -> Rises {
    if sound.len() < FINE_WINDOW {
        return Vec::new();
    }
    let window = hann(FINE_WINDOW);
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FINE_WINDOW);
    let (mut input, mut out) = (fft.make_input_vec(), fft.make_output_vec());
    let mut last: Option<[f32; 8]> = None;
    (0..(sound.len() - FINE_WINDOW) / FINE + 1)
        .map(|i| {
            let part = &sound[i * FINE..i * FINE + FINE_WINDOW];
            for (slot, (s, w)) in input.iter_mut().zip(part.iter().zip(&window)) {
                *slot = s * w;
            }
            fft.process(&mut input, &mut out).expect("the buffers are the planner's own");
            let now: [f32; 8] = std::array::from_fn(|b| {
                (20. * out[BANDS[b]..BANDS[b + 1]].iter().map(|c| c.norm()).sum::<f32>()).ln_1p()
            });
            let before = last.replace(now).unwrap_or(now);
            std::array::from_fn(|b| (now[b] - before[b]).max(0.))
        })
        .collect()
}

/// A stretch of the video with its moments in the song: one piece when it is the same recording, a
/// piece a second when it is another performance. With each piece, whether it is exact.
fn place(
    path: &[At],
    from: usize,
    to: usize,
    fs: &Rises,
    fv: &Rises,
    list: &mut Vec<(Segment, bool)>,
) {
    let mut lags = Vec::new();
    let mut sure = Vec::new();
    let mut i = from;
    while i < (from + 1).max(to.saturating_sub(30)) {
        let end = (i + 30).min(to);
        let near = path[((i + end) / 2).min(path.len() - 1)].off * 20;
        let (ms, c) = lag(fs, fv, i * 20, (end * 20).min(fv.len()), near);
        lags.push(ms);
        sure.push(c);
        i += 15;
    }
    let middle = median(&mut lags.clone());
    let agree = lags.iter().filter(|l| (**l - middle).abs() < 30.).count();
    let long = (to - from) as i64 * STEP_MS;
    let start = from as i64 * STEP_MS;
    if median(&mut sure) >= 0.5 && agree * 5 > lags.len() * 4 {
        let off = middle.round() as i64;
        list.push((
            Segment { start_ms: start - off, twin_start_ms: start, duration_ms: long },
            true,
        ));
        return;
    }
    // The steps of a slow drift, smoothed over 6 s.
    let off = |i: i64| -> f64 {
        let last = (to - from) as i64 - 1;
        let at = |i: i64| (path[from + i as usize].off * STEP_MS) as f64;
        match i {
            i if i < 0 => 2. * at(0) - at((-i).min(last)),
            i if i > last => 2. * at(last) - at((2 * last - i).max(0)),
            i => at(i),
        }
    };
    for i in (from..to).step_by(5) {
        let mid = (i - from) as i64 + 2;
        let smooth = (-15..=15).map(|k| off(mid + k)).sum::<f64>() / 31.;
        let at = i as i64 * STEP_MS;
        let duration_ms = (to - i).min(5) as i64 * STEP_MS;
        let start_ms = at - smooth.round() as i64;
        list.push((Segment { start_ms, twin_start_ms: at, duration_ms }, false));
    }
}

/// The offset near `near` (in 10 ms) at which the video's `from..to` and the song rise together, in
/// milliseconds, and how well they do.
fn lag(fs: &Rises, fv: &Rises, from: usize, to: usize, near: i64) -> (f32, f32) {
    const REACH: i64 = 30;
    let part = &fv[from.min(to)..to];
    let whole = |r: &[[f32; 8]]| r.iter().map(|x| dot(x, x)).sum::<f32>();
    let own = whole(part);
    let c: Vec<f32> = (near - REACH..=near + REACH)
        .map(|l| {
            let (a, b) = (from as i64 - l, to as i64 - l);
            if a < 0 || b > fs.len() as i64 {
                return -1.;
            }
            let there = &fs[a as usize..b as usize];
            let both: f32 = there.iter().zip(part).map(|(x, y)| dot(x, y)).sum();
            both / (whole(there) * own + 1e-9).sqrt()
        })
        .collect();
    let k = (0..c.len()).max_by(|a, b| c[*a].total_cmp(&c[*b])).unwrap_or(0);
    // Between two looks: the top of the curve through the best and its neighbours.
    let mut fine = 0.;
    if k > 0 && k + 1 < c.len() && c[k - 1] > -1. && c[k + 1] > -1. {
        fine = (c[k + 1] - c[k - 1]) / (2. * (2. * c[k] - c[k - 1] - c[k + 1]) + 1e-9);
    }
    (((near - REACH + k as i64) as f32 + fine) * 10., c[k])
}

/// Where between two exact stretches one ends and the other begins, to 10 ms: in the song when the
/// video has more there, in the video when it leaves some of the song out.
fn cut(a: &mut Segment, b: &mut Segment, fs: &Rises, fv: &Rises) {
    let (oa, ob) = (a.twin_start_ms - a.start_ms, b.twin_start_ms - b.start_ms);
    let more = ob >= oa;
    let of = |s: &Segment| if more { s.start_ms } else { s.twin_start_ms };
    let (end, start, last) = (of(a) + a.duration_ms, of(b), of(b) + b.duration_ms);
    let lo = (end.min(start) / 10 - 60).max(of(a) / 10 + 1);
    let hi = (end.max(start) / 10 + 60).min(last / 10);
    if lo >= hi {
        return;
    }
    let far = |off: i64, at: i64| {
        let (i, j) = if more { (at, at + off) } else { (at - off, at) };
        let pair = usize::try_from(i).ok().zip(usize::try_from(j).ok());
        match pair.and_then(|(i, j)| Some((fs.get(i)?, fv.get(j)?))) {
            Some((x, y)) => x.iter().zip(y).map(|(x, y)| (x - y).abs()).sum::<f32>(),
            None => 9.,
        }
    };
    let (oa10, ob10) = ((oa as f64 / 10.).round() as i64, (ob as f64 / 10.).round() as i64);
    // Everything before the cut under the first, everything after it under the second.
    let mut sum: f32 = (lo..hi).map(|at| far(ob10, at)).sum();
    let (mut best, mut at) = (sum, lo);
    for t in lo..hi {
        sum += far(oa10, t) - far(ob10, t);
        if sum < best {
            (best, at) = (sum, t + 1);
        }
    }
    let at = at * 10;
    a.duration_ms = at - of(a);
    (b.start_ms, b.twin_start_ms) = if more { (at, at + ob) } else { (at - ob, at) };
    b.duration_ms = last - at;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::twin_position;
    use serde_json::Value;

    fn tune(v: &Value) -> Vec<f32> {
        let (secs, beat) = (v["secs"].as_f64().unwrap(), v["beat"].as_f64().unwrap());
        let mut out = vec![0f32; (secs * RATE as f64) as usize];
        let mut x = v["seed"].as_u64().unwrap();
        for k in 0..(secs / beat) as usize + 1 {
            x = (x * 1_103_515_245 + 12_345) & 0x7fff_ffff;
            let hz = 220. * 2f64.powf(((x >> 16) % 24) as f64 / 12.) * std::f64::consts::TAU;
            let from = (k as f64 * beat * RATE as f64).round() as usize;
            for (i, slot) in out.iter_mut().skip(from).take(RATE * 6 / 5).enumerate() {
                let t = i as f64 / RATE as f64;
                let wave = (hz * t).sin() + (2. * hz * t).sin() / 2. + (3. * hz * t).sin() / 4.;
                *slot += (0.2 * (-3. * t).exp() * wave) as f32;
            }
        }
        out
    }

    fn sound(song: &[f32], parts: &Value) -> Vec<f32> {
        let mut out = Vec::new();
        for p in parts.as_array().unwrap() {
            if let Some(secs) = p["hum"].as_f64() {
                let turn = 97. * std::f64::consts::TAU / RATE as f64;
                let n = (secs * RATE as f64) as usize;
                out.extend((0..n).map(|i| (0.1 * (turn * i as f64).sin()) as f32));
            } else if p["tune"].is_object() {
                out.extend(tune(&p["tune"]));
            } else {
                let at = |i: usize| p["song"][i].as_u64().unwrap() as usize * RATE;
                out.extend(&song[at(0)..at(1).min(song.len())]);
            }
        }
        out
    }

    #[test]
    fn other_versions_are_followed_as_the_sample_says() {
        let text = include_str!("../../../../docs/xrnzic/twins-sample.json");
        let sample: Value = serde_json::from_str(text).unwrap();
        let song = tune(&sample["song"]);
        for case in sample["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let got = align(&song, &sound(&song, &case["parts"]));
            let Some(at) = case["at"].as_array() else {
                assert!(got.is_none(), "{name}: {got:?}");
                continue;
            };
            let got = got.unwrap_or_else(|| panic!("{name}: not found"));
            if let Some(n) = case["stretches"].as_u64() {
                assert_eq!(got.len() as u64, n, "{name}: {got:?}");
            }
            for pair in at {
                let (from, to) = (pair[0].as_f64().unwrap(), pair[1].as_f64().unwrap());
                let there = twin_position(from / 1000., &got) * 1000.;
                let off = (there - to).abs();
                assert!(off <= case["within"].as_f64().unwrap(), "{name}: {from} at {there}");
            }
        }
    }

    #[test]
    fn a_song_is_itself_and_a_moment_is_nothing() {
        let sample = serde_json::json!({ "seed": 3, "secs": 30, "beat": 0.4 });
        let song = tune(&sample);
        let got = align(&song, &song).unwrap();
        assert_eq!((got.len(), got[0].start_ms, got[0].twin_start_ms), (1, 0, 0));
        assert!(align(&song, &song[..RATE]).is_none() && align(&[], &[]).is_none());
        assert!(align(&song, &vec![0.; song.len()]).is_none(), "silence is no version of it");
    }
}
