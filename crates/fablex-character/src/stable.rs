//! Stable randomness: the same actor gets the same pick on every load without storing it.
//!
//! Every draw hashes (persistent actor ID, rule ID, per-save seed, salt). Rule IDs are full
//! namespaced IDs, so installing or reordering unrelated mods never changes a pick.

/// FNV-1a 64 over `bytes`.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// SplitMix64 finaliser: spreads every input bit over the output.
#[must_use]
pub const fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The hash behind every stable draw.
#[must_use]
pub const fn draw(actor: u64, rule_hash: u64, seed: u64, salt: u64) -> u64 {
    mix(mix(mix(actor ^ rule_hash) ^ seed) ^ salt)
}

/// Maps a hash to `[0, 1)`.
#[must_use]
pub fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Picks an index from `weights` with the stable draw `h`. Non-finite or negative weights
/// count as zero. Returns `None` when every weight is zero.
#[must_use]
pub fn weighted_index(weights: impl Iterator<Item = f64> + Clone, h: u64) -> Option<usize> {
    let total: f64 = weights.clone().map(sanitize).sum();
    if total <= 0.0 {
        return None;
    }
    let target = unit(h) * total;
    let mut acc = 0.0;
    let mut last = None;
    for (i, w) in weights.enumerate() {
        let w = sanitize(w);
        if w <= 0.0 {
            continue;
        }
        acc += w;
        last = Some(i);
        if target < acc {
            return Some(i);
        }
    }
    last
}

fn sanitize(w: f64) -> f64 {
    if w.is_finite() && w > 0.0 {
        w
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_is_deterministic_and_spread() {
        assert_eq!(draw(1, 2, 3, 4), draw(1, 2, 3, 4));
        assert_ne!(draw(1, 2, 3, 4), draw(2, 2, 3, 4));
        assert_ne!(draw(1, 2, 3, 4), draw(1, 2, 4, 4));
        let picks: Vec<usize> = (0..1000u64)
            .map(|a| weighted_index([1.0, 1.0].into_iter(), draw(a, 9, 0, 0)).unwrap())
            .collect();
        let ones = picks.iter().filter(|&&p| p == 1).count();
        assert!((400..600).contains(&ones), "{ones}");
    }

    #[test]
    fn zero_weights_never_win() {
        for a in 0..200 {
            assert_eq!(
                weighted_index([0.0, 2.0, -1.0, f64::NAN].into_iter(), draw(a, 1, 1, 1)),
                Some(1)
            );
        }
        assert_eq!(weighted_index([0.0].into_iter(), 5), None);
    }
}
