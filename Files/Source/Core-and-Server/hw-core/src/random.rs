//! Fair enough dice without another dependency.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};

/// A number from 0 to `n - 1`, or 0 when `n` is 0.
pub fn below(n: u64) -> u64 {
    // Every RandomState has its own random key.
    RandomState::new().build_hasher().finish().checked_rem(n).unwrap_or(0)
}

/// Position of the drawn weight. `None` when nothing can be drawn.
pub fn weighted(weights: impl Iterator<Item = u32> + Clone) -> Option<usize> {
    let mut rest = below(weights.clone().map(u64::from).sum());
    weights.enumerate().find_map(|(i, w)| {
        let hit = rest < u64::from(w);
        rest = rest.saturating_sub(w.into());
        hit.then_some(i)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_follow_the_weights_and_stay_in_range() {
        let mut hits = [0; 4];
        for _ in 0..40_000 {
            hits[weighted([1, 0, 2, 1].into_iter()).unwrap()] += 1;
        }
        assert_eq!(hits[1], 0);
        for (hit, expected) in [(hits[0], 10_000), (hits[2], 20_000), (hits[3], 10_000)] {
            assert!((expected - 800..expected + 800).contains(&hit), "{hits:?}");
        }
        assert_eq!((weighted([].into_iter()), weighted([0, 0].into_iter()), below(0), below(1)), (None, None, 0, 0));
    }
}
