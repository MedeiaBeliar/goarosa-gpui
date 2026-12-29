// Luma statistics inside the upper-left donation player, excluding chat, titles and the banner.
// 256x144 reference coordinates, limited-range luma.
pub fn features(y: &[u8], w: usize, h: usize, stride: usize) -> [u8; 40] {
    let at = |x: usize, r: usize| y[(r * h / 144) * stride + x * w / 256];
    let mut out = [0; 40];
    for (i, (cx, cy)) in [(54usize, 32usize), (66, 40), (47, 28), (60, 36)]
        .into_iter()
        .enumerate()
    {
        let (mut sum, mut sq, mut n, mut lit, mut max, mut hi, mut px, mut py) =
            (0u32, 0, 0, 0, 0, 0, 0, 0);
        for r in cy - 10..cy + 10 {
            for x in cx - 10..cx + 10 {
                let v = at(x, r) as u32;
                sum += v;
                sq += v * v;
                if v > 100 {
                    lit += 1
                }
                if v > 175 {
                    hi += 1
                }
                if v > max {
                    max = v;
                    px = x;
                    py = r;
                }
                n += 1;
            }
        }
        let mut bright = 0;
        let mut body = 0;
        for r in (12usize..50).step_by(2) {
            for x in (9usize..92).step_by(3) {
                if x.abs_diff(cx) < 11 && r.abs_diff(cy) < 11 {
                    continue;
                }
                let v = at(x, r);
                if v > 40 {
                    bright += 1;
                }
                body += v as usize;
            }
        }
        out[i * 10..i * 10 + 10].copy_from_slice(&[
            (sum / n) as u8,
            ((sq / n - (sum / n).pow(2)) as f32).sqrt() as u8,
            max as u8,
            lit.min(255) as u8,
            hi.min(255) as u8,
            px as u8,
            py as u8,
            (bright / 2).min(255) as u8,
            (body / 512) as u8,
            at(cx, cy),
        ]);
    }
    out
}

// Each region has center mean, deviation, peak, two bright counts, peak x/y,
// surrounding bright fraction and luma, and the center sample. No pixel buffers retained.
fn loading(f: &[u8]) -> bool {
    f[0] <= 48
        && f[1] < 48
        && f[2] >= 110
        && f[3] <= 30
        && (f[7] <= 18 || (f[7] <= 32 && f[8] <= 26))
        && (42..=74).contains(&f[5])
        && (24..=48).contains(&f[6])
}
fn content(f: &[u8]) -> bool {
    !loading(f)
        && (f[7] >= 22
            || (f[7] >= 5 && f[1] >= 10 && f[2] >= 62)
            || f[3] >= 50
            || (f[0] >= 30 && f[1] >= 12 && f[8] >= 19))
}
// Detect an animated central loading indicator on a dark background.
// The next persistent content, not the last spinner sample, marks playback.
pub fn starts(samples: &[[u8; 40]]) -> Vec<u32> {
    let mut found = Vec::new();
    for channel in [0, 1, 2, 3] {
        let get = |i: usize| &samples[i][channel * 10..channel * 10 + 10];
        let mut i = 0;
        while i < samples.len() {
            if !loading(get(i)) {
                i += 1;
                continue;
            }
            let first = i;
            let mut last = i;
            let mut count = 0;
            let mut peak = 0;
            let mut moving = false;
            let mut dark = false;
            let mut dim = 0;
            while i < samples.len() && i <= last + 4 {
                let f = get(i);
                if loading(f) {
                    last = i;
                    count += 1;
                    peak = peak.max(f[2]);
                    moving |= f[5..7] != get(first)[5..7];
                    dark |= f[7] <= 5;
                    // A larger player can leave a narrow bright rim around a dark loader.
                    if f[8] <= 22 {
                        dim += 1;
                    }
                }
                i += 1;
            }
            // A fade can hide the first moving arc while the outer player is still bright.
            if !moving && first > 0 {
                let prev = get(first - 1);
                moving = prev[2] >= 145
                    && prev[3] <= 30
                    && prev[0] <= 50
                    && (1..=6).contains(
                        &(prev[5].abs_diff(get(first)[5]) + prev[6].abs_diff(get(first)[6])),
                    );
            }
            if count < 3 || (!dark && dim < 5) || !moving || peak < 164 || last - first > 150 {
                continue;
            }
            let end = (last + 81).min(samples.len().saturating_sub(5));
            for j in last + 1..end {
                if loading(get(j)) {
                    break;
                }
                if content(get(j)) && (j..j + 5).filter(|&k| content(get(k))).count() >= 4 {
                    found.push(j as u32);
                    break;
                }
            }
        }
    }
    found.sort_unstable();
    // Overlapping player crops can pick up the same fade at slightly different times.
    found.dedup_by(|b, a| *b - *a <= 8);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(phase: u8) -> [u8; 40] {
        let mut f = [0; 40];
        let a = match phase {
            0 => [16, 0, 16, 0, 0, 44, 22, 0, 14, 16],
            1 | 2 => [21, 20, 213, 6, 4, 50 + phase, 37, 0, 16, 16],
            _ => [110, 58, 220, 144, 35, 52, 36, 172, 96, 60],
        };
        for r in f.chunks_exact_mut(10) {
            r.copy_from_slice(&a)
        }
        f
    }
    #[test]
    fn variable_loading_duration() {
        for t in [20, 30, 70] {
            let mut seq = vec![sample(0); t + 10];
            for i in 0..6 {
                seq[i] = sample(1 + i as u8 % 2)
            }
            seq[9] = sample(3);
            seq[t..].fill(sample(3));
            assert_eq!(starts(&seq), [t as u32]);
        }
    }
    #[test]
    fn static_logo_flash_dark_and_motion_alone_are_not_starts() {
        for mut seq in [
            vec![sample(1); 15],
            vec![sample(0); 15],
            vec![sample(3); 15],
            vec![sample(2); 1],
        ] {
            seq.extend([sample(3); 10]);
            assert!(starts(&seq).is_empty());
        }
        assert!(starts(&[sample(1), sample(2), sample(1), sample(0)]).is_empty());
    }
}
