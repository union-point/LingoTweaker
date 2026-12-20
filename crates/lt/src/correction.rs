//! Evidence shared by contextual spelling passes. Morphology and grammar
//! stay in their respective language pipelines. Scores are deterministic
//! integers, with insertion order as the final tie breaker.
use std::borrow::Borrow;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};

pub(crate) const DETAILED: usize = 12;
pub(crate) const MAX_WORDS: usize = 32;
pub(crate) const MAX_EXPANSIONS: usize = 3;
pub(crate) const ANALYZE: usize = 32;
pub(crate) const MAX_LEN: usize = 32;

// Bound both the number of spellings and the total number of stored
// alternatives. A few English abbreviations have thousands of neighbours.
// The caller computes misses and drops evictions outside the lock.
pub(crate) struct LexicalCache<K, V: ?Sized, const KEYS: usize = 512> {
    entries: Mutex<Entries<K, V>>,
}

struct Entries<K, V: ?Sized> {
    words: HashMap<K, Arc<V>>,
    items: usize,
}

impl<K, V: ?Sized, const KEYS: usize> Default for LexicalCache<K, V, KEYS> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(Entries {
                words: HashMap::new(),
                items: 0,
            }),
        }
    }
}

impl<K: Eq + Hash, V: ?Sized, const KEYS: usize> LexicalCache<K, V, KEYS> {
    pub(crate) fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<Arc<V>>
    where
        K: Borrow<Q>,
    {
        self.entries.lock().ok()?.words.get(key).cloned()
    }

    pub(crate) fn insert(&self, key: K, value: &Arc<V>, items: usize) {
        const MAX_ITEMS: usize = 8192;
        if items > MAX_ITEMS {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        if entries.words.contains_key(&key) {
            return;
        }
        let evicted =
            (entries.words.len() >= KEYS || entries.items + items > MAX_ITEMS).then(|| {
                entries.items = 0;
                std::mem::take(&mut entries.words)
            });
        entries.words.insert(key, Arc::clone(value));
        entries.items += items;
        drop(entries);
        drop(evicted);
    }

    #[cfg(test)]
    pub(crate) fn clear(&self) {
        let mut entries = self.entries.lock().unwrap();
        entries.words.clear();
        entries.items = 0;
    }
}

#[derive(Default)]
pub(crate) struct Budget {
    pub(crate) words: usize,
    pub(crate) expansions: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Binary,
    Added,
    /// An already merged spelling dictionary (English).
    Merged,
    Split,
    Repair,
    Inflected,
}

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub(crate) value: String,
    pub(crate) source: Source,
    pub(crate) tier: u8,
    pub(crate) weight: i32,
    pub(crate) distance: i32,
    pub(crate) literal: usize,
    pub(crate) order: usize,
    pub(crate) score: i32,
    pub(crate) grammar: i32,
}

impl Candidate {
    pub(crate) fn key(&self) -> (Reverse<i32>, u8, i32, usize) {
        (Reverse(self.score), self.tier, self.weight, self.order)
    }
}

// Optimal string alignment distance. A replacement pair in the automaton
// can cover several real edits. Keep this independent of that search tier.
pub(crate) fn literal(a: &[char], b: &str) -> usize {
    if a.len() > MAX_LEN {
        return MAX_LEN + 1;
    }
    let mut prev2 = [0; MAX_LEN + 1];
    let mut prev = std::array::from_fn::<_, { MAX_LEN + 1 }, _>(|i| i);
    let mut row = [0; MAX_LEN + 1];
    let mut last = None;
    for (j, y) in b.chars().enumerate() {
        row[0] = j + 1;
        for (i, &x) in a.iter().enumerate() {
            row[i + 1] = (row[i] + 1)
                .min(prev[i + 1] + 1)
                .min(prev[i] + usize::from(x != y));
            if i > 0 && Some(x) == last && a[i - 1] == y {
                row[i + 1] = row[i + 1].min(prev2[i - 1] + 1);
            }
        }
        last = Some(y);
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut row);
    }
    prev[a.len()]
}

// Caller supplies a language-specific score for leaving the text alone.
// A clear lead with positive grammatical or lexical evidence warrants a
// single correction. Preserve close ties even in positions four and five.
pub(crate) fn display_count<'a>(
    mut ordered: impl Iterator<Item = &'a Candidate>,
    keep: i32,
) -> usize {
    let Some(first) = ordered.next() else {
        return 0;
    };
    if first.score <= keep && first.source != Source::Split {
        return 0;
    }
    let confident = first.grammar >= 40 || first.score >= 110;
    let mut count = 1;
    for next in ordered.take(4) {
        let gap = first.score - next.score;
        if (count == 1 && confident && gap >= 38)
            || gap > if count < 3 { 65 } else { 28 }
            || (next.score < keep && next.source != Source::Split)
        {
            break;
        }
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_cache_counts_words_and_values_and_leaves_readers_valid() {
        let cache = LexicalCache::<usize, [u8], 2>::default();
        let big: Arc<[u8]> = vec![1; 5000].into();
        cache.insert(1, &big, big.len());
        let snapshot = cache.get(&1).unwrap();
        cache.insert(2, &big, big.len());
        assert!(cache.get(&1).is_none());
        assert_eq!(snapshot.len(), 5000);
        assert!(cache.get(&2).is_some());

        // Empty searches consume a key even when they return no proposals.
        let empty: Arc<[u8]> = Arc::default();
        cache.clear();
        for n in 0..=2 {
            cache.insert(n, &empty, 0);
        }
        assert!(cache.get(&0).is_none());
        assert!(cache.get(&2).is_some());
    }
}
