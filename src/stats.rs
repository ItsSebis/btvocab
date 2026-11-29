//! Statistics: weighted log-odds (Fightin' Words), speaker bootstrap.
#![allow(dead_code)]

use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct WordScore {
    pub word: String,
    /// z-score of the log-odds difference.
    pub zeta: f64,
    /// log-odds difference (group vs rest).
    pub delta: f64,
    pub count_group: u64,
    pub count_rest: u64,
}

/// Weighted log-odds with informative Dirichlet prior (Monroe, Colaresi & Quinn 2008).
///
/// `prior` holds pooled corpus counts; `alpha_w = prior_scale * prior_w / sum(prior)`,
/// so the total prior mass alpha0 equals `prior_scale` (typical values 1000-10000;
/// larger = stronger shrinkage of rare words). Result is sorted by zeta descending.
pub fn log_odds(
    group: &HashMap<String, u64>,
    rest: &HashMap<String, u64>,
    prior: &HashMap<String, u64>,
    prior_scale: f64,
) -> Vec<WordScore> {
    let sum_prior: f64 = prior.values().map(|&c| c as f64).sum();
    if sum_prior <= 0.0 {
        return Vec::new();
    }
    let a0 = prior_scale;
    let ni: f64 = group.values().map(|&c| c as f64).sum();
    let nj: f64 = rest.values().map(|&c| c as f64).sum();
    let mut out: Vec<WordScore> = prior
        .iter()
        .filter(|&(_, &p)| p > 0)
        .map(|(w, &p)| {
            let a = a0 * p as f64 / sum_prior;
            let cg = group.get(w).copied().unwrap_or(0);
            let cr = rest.get(w).copied().unwrap_or(0);
            let yi = cg as f64 + a;
            let yj = cr as f64 + a;
            let delta = (yi / (ni + a0 - yi)).ln() - (yj / (nj + a0 - yj)).ln();
            let var = 1.0 / yi + 1.0 / yj;
            WordScore {
                word: w.clone(),
                zeta: delta / var.sqrt(),
                delta,
                count_group: cg,
                count_rest: cr,
            }
        })
        .collect();
    out.sort_by(|a, b| b.zeta.total_cmp(&a.zeta).then_with(|| a.word.cmp(&b.word)));
    out
}

/// Returns (top n by zeta, bottom n by zeta; lowest first), among words with
/// `count_group + count_rest >= min_count`. Expects `scores` sorted by zeta descending.
pub fn top_words(scores: &[WordScore], n: usize, min_count: u64) -> (Vec<&WordScore>, Vec<&WordScore>) {
    let ok = |s: &&WordScore| s.count_group + s.count_rest >= min_count;
    let top = scores.iter().filter(ok).take(n).collect();
    let bottom = scores.iter().rev().filter(ok).take(n).collect();
    (top, bottom)
}

#[derive(Debug, Clone)]
pub struct BootstrapCi {
    pub estimate: f64,
    pub lo: f64,
    pub hi: f64,
    pub n_speakers: usize,
    pub n_obs: usize,
}

pub fn mean(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() {
        None
    } else {
        Some(xs.iter().sum::<f64>() / xs.len() as f64)
    }
}

pub fn median(xs: &mut [f64]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    Some(quantile_sorted(xs, 0.5))
}

/// Quantile with linear interpolation; `sorted` ascending and non-empty (NaN if empty).
pub fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

/// Speaker-cluster bootstrap of the mean of per-speaker means (percentile CI).
pub fn speaker_bootstrap(obs: &[(&str, f64)], iters: usize, level: f64, seed: u64) -> Option<BootstrapCi> {
    // BTreeMap: deterministic speaker order → reproducible resamples for a given seed.
    let mut acc: std::collections::BTreeMap<&str, (f64, usize)> = std::collections::BTreeMap::new();
    let mut n_obs = 0;
    for &(k, v) in obs {
        if v.is_finite() {
            let e = acc.entry(k).or_insert((0.0, 0));
            e.0 += v;
            e.1 += 1;
            n_obs += 1;
        }
    }
    if acc.is_empty() {
        return None;
    }
    let means: Vec<f64> = acc.values().map(|&(s, c)| s / c as f64).collect();
    let n = means.len();
    let estimate = mean(&means)?;
    let mut rng = StdRng::seed_from_u64(seed);
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let mut s = 0.0;
        for _ in 0..n {
            s += means[rng.random_range(0..n)];
        }
        samples.push(s / n as f64);
    }
    let (lo, hi) = if samples.is_empty() {
        (estimate, estimate)
    } else {
        samples.sort_by(|a, b| a.total_cmp(b));
        let tail = (1.0 - level) / 2.0;
        (quantile_sorted(&samples, tail), quantile_sorted(&samples, 1.0 - tail))
    };
    Some(BootstrapCi { estimate, lo, hi, n_speakers: n, n_obs })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pairs: &[(&str, u64)]) -> HashMap<String, u64> {
        pairs.iter().map(|&(w, c)| (w.to_string(), c)).collect()
    }

    #[test]
    fn log_odds_symmetric() {
        let g = m(&[("a", 10), ("b", 5)]);
        let p = m(&[("a", 20), ("b", 10)]);
        let s = log_odds(&g, &g, &p, 1000.0);
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|x| x.delta.abs() < 1e-9 && x.zeta.abs() < 1e-6));
    }

    #[test]
    fn log_odds_extremes() {
        let g = m(&[("x", 50), ("c", 20), ("y", 0)]);
        let r = m(&[("y", 50), ("c", 20)]);
        let p = m(&[("x", 50), ("y", 50), ("c", 40)]);
        let s = log_odds(&g, &r, &p, 100.0);
        assert_eq!(s[0].word, "x");
        assert_eq!(s.last().unwrap().word, "y");
        assert!(s[0].zeta > 0.0 && s.last().unwrap().zeta < 0.0);
    }

    #[test]
    fn top_words_limits() {
        let g = m(&[("x", 50), ("c", 20), ("rare", 1)]);
        let r = m(&[("y", 50), ("c", 20)]);
        let p = m(&[("x", 50), ("y", 50), ("c", 40), ("rare", 1)]);
        let s = log_odds(&g, &r, &p, 100.0);
        let (t, b) = top_words(&s, 2, 5);
        assert_eq!(t.len(), 2);
        assert_eq!(b.len(), 2);
        assert!(t.iter().chain(b.iter()).all(|w| w.word != "rare"));
        assert_eq!(t[0].word, "x");
        assert_eq!(b[0].word, "y");
        let (t, _) = top_words(&s, 10, 5);
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn bootstrap_single_speaker() {
        let c = speaker_bootstrap(&[("a", 1.0), ("a", 3.0)], 200, 0.95, 1).unwrap();
        assert_eq!(c.estimate, 2.0);
        assert_eq!(c.lo, c.hi);
        assert_eq!(c.lo, c.estimate);
        assert_eq!((c.n_speakers, c.n_obs), (1, 2));
    }

    #[test]
    fn bootstrap_equal_weight_and_determinism() {
        let mut obs: Vec<(&str, f64)> = vec![("A", 1.0); 10];
        obs.push(("B", 3.0));
        let c = speaker_bootstrap(&obs, 1000, 0.95, 42).unwrap();
        assert!((c.estimate - 2.0).abs() < 1e-12);
        assert!(c.lo <= c.estimate && c.estimate <= c.hi);
        let d = speaker_bootstrap(&obs, 1000, 0.95, 42).unwrap();
        assert_eq!((c.lo, c.hi), (d.lo, d.hi));
        assert!(speaker_bootstrap(&[], 100, 0.95, 1).is_none());
        assert!(speaker_bootstrap(&[("a", f64::NAN)], 100, 0.95, 1).is_none());
    }

    #[test]
    fn median_quantile() {
        let mut v = [3.0, 1.0, 2.0, 4.0];
        assert_eq!(median(&mut v), Some(2.5));
        assert_eq!(median(&mut []), None);
        assert_eq!(mean(&[1.0, 2.0]), Some(1.5));
        assert_eq!(quantile_sorted(&[0.0, 10.0], 0.25), 2.5);
        assert_eq!(quantile_sorted(&[1.0, 2.0, 3.0], 1.0), 3.0);
    }
}
