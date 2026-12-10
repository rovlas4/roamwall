use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// Lightweight SplitMix64 PRNG seeded from system time (avoids `rand` crate for core shuffle).
// shortcut: non-cryptographic SplitMix64; replace with `rand` if cryptographically uniform distribution is ever needed.
pub struct Rng(u64);

impl Rng {
    pub fn from_clock() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(nanos ^ 0x9E37_79B9_7F4A_7C15)
    }

    #[cfg(test)]
    pub fn from_seed(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn gen_range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() % upper as u64) as usize
    }
}

/// Persistent shuffle-bag state: guarantees a full cycle without repeats
/// and injects newly added files at the front of the queue.
#[derive(Debug, Clone, Default)]
pub struct ShuffleState {
    pub queue: Vec<String>,
    pub known: HashSet<String>,
}

impl ShuffleState {
    pub fn next(
        &mut self,
        existing: &[String],
        current: Option<&str>,
        rng: &mut Rng,
    ) -> Option<String> {
        if existing.is_empty() {
            self.queue.clear();
            return None;
        }

        let existing_set: HashSet<&str> = existing.iter().map(String::as_str).collect();
        let mut seen_in_queue = HashSet::new();
        self.queue.retain(|name| {
            existing_set.contains(name.as_str()) && seen_in_queue.insert(name.clone())
        });

        if !self.queue.is_empty() && !self.known.is_empty() {
            let mut brand_new: Vec<String> = existing
                .iter()
                .filter(|n| !self.known.contains(n.as_str()) && !seen_in_queue.contains(n.as_str()))
                .cloned()
                .collect();
            if !brand_new.is_empty() {
                fisher_yates(&mut brand_new, rng);
                brand_new.append(&mut self.queue);
                self.queue = brand_new;
            }
        }

        if self.queue.is_empty() {
            let mut cycle = existing.to_vec();
            fisher_yates(&mut cycle, rng);
            self.queue = cycle;
            if self.queue.len() > 1
                && let Some(cur) = current
                && self.queue[0].eq_ignore_ascii_case(cur)
            {
                let swap_idx = 1 + rng.gen_range(self.queue.len() - 1);
                self.queue.swap(0, swap_idx);
            }
        }

        let pick = self.queue.remove(0);
        self.known = existing.iter().cloned().collect();
        Some(pick)
    }
}

fn fisher_yates<T>(items: &mut [T], rng: &mut Rng) {
    for i in (1..items.len()).rev() {
        let j = rng.gen_range(i + 1);
        items.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_repeats_within_full_cycle() {
        let pool: Vec<String> = (0..12).map(|i| format!("img_{i}.jpg")).collect();
        let mut state = ShuffleState::default();
        let mut rng = Rng::from_seed(42);

        let mut seen = HashSet::new();
        for _ in 0..pool.len() {
            let pick = state.next(&pool, None, &mut rng).unwrap();
            assert!(seen.insert(pick), "repeated item before cycle finished");
        }
        assert_eq!(seen.len(), pool.len());
        assert!(state.queue.is_empty());
    }

    #[test]
    fn boundary_never_repeats_last_seen() {
        let pool = vec!["a.jpg".into(), "b.jpg".into()];
        let mut state = ShuffleState::default();
        let mut rng = Rng::from_seed(99);

        let mut prev: Option<String> = None;
        for _ in 0..20 {
            let pick = state.next(&pool, prev.as_deref(), &mut rng).unwrap();
            if let Some(p) = &prev {
                assert_ne!(&pick, p);
            }
            prev = Some(pick);
        }
    }

    #[test]
    fn newly_added_files_are_prioritized_first() {
        let mut pool: Vec<String> = (0..6).map(|i| format!("old_{i}.jpg")).collect();
        let mut state = ShuffleState::default();
        let mut rng = Rng::from_seed(7);

        let first = state.next(&pool, None, &mut rng).unwrap();
        assert!(!state.queue.is_empty());

        pool.push("brand_new.jpg".into());
        let next = state.next(&pool, Some(&first), &mut rng).unwrap();
        assert_eq!(next, "brand_new.jpg");
    }
}
