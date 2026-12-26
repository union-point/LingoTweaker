//! Select candidates by mandatory surface/lemma hints, in document order.
//! Each alternative can set the same hint bit. All hints of a rule must
//! match before its token program is needed.
use super::{pm, Arc, CompiledRule};
use lt_core::compact::StringTable;
use std::borrow::Cow;
#[cfg(indexed_grammar)]
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::Relaxed};
#[cfg(indexed_grammar)]
use std::sync::Mutex;
use std::sync::OnceLock;

// Reuse programs which actually recur. A one-off match should not pin
// the entire rule and its exception group for the lifetime of the engine.
#[cfg(indexed_grammar)]
#[derive(Default)]
struct Admission(AtomicU8);

#[cfg(indexed_grammar)]
impl Admission {
    fn admit(&self, used: &AtomicUsize, limit: usize) -> bool {
        // Each candidate has a single chance to reserve a permanent slot.
        if self
            .0
            .fetch_update(Relaxed, Relaxed, |hits| (hits < 3).then_some(hits + 1))
            != Ok(2)
        {
            return false;
        }
        used.fetch_update(Relaxed, Relaxed, |n| (n < limit).then_some(n + 1))
            .is_ok()
    }
}

/// Cargo builds keep the model cache in the build script's output
/// directory. An installed binary can carry a sibling lt-models directory.
#[cfg(indexed_grammar)]
pub(super) fn model_cache_dir() -> std::path::PathBuf {
    use lt_data::PathExt;
    let Ok(mut root) = std::env::current_exe() else {
        return std::path::PathBuf::new();
    };
    root.pop();
    let installed = root.join("lt-models");
    if installed.lt_is_dir() {
        return installed;
    }
    if root.ends_with("deps") || root.ends_with("examples") {
        root.pop();
    }
    root.join("build").join(env!("LT_BUILD_ID")).join("out")
}

#[derive(Default)]
pub struct RuleSet {
    all: OnceLock<Vec<Arc<CompiledRule>>>,
    pub(super) raw_pos: bool,
    slots: Vec<Slot>,
    index: Index,
    #[cfg(indexed_grammar)]
    cache: [Mutex<Vec<CachedRule>>; 16],
    #[cfg(indexed_grammar)]
    groups: AtomicUsize,
}

#[cfg(indexed_grammar)]
struct CachedRule {
    slot: usize,
    hits: u8,
    rule: Arc<CompiledRule>,
}

struct Slot {
    start: u32,
    end: u32,
    minimum: usize,
    active_at_default_level: bool,
    rule: OnceLock<Arc<CompiledRule>>,
    #[cfg(indexed_grammar)]
    source: &'static [u8],
    #[cfg(indexed_grammar)]
    binary: Option<Box<BinaryRule>>,
    #[cfg(indexed_grammar)]
    anti: Option<Arc<Exceptions>>,
    #[cfg(indexed_grammar)]
    hits: AtomicU8,
}

#[derive(Default)]
struct Index {
    heads: StringTable<u32>,
    links: Vec<(u32, u32)>,
    hints: u32,
}

impl Index {
    fn add(&mut self, inflected: bool, alternatives: &[String]) {
        let bit = self.hints * 2 + u32::from(inflected);
        for value in alternatives {
            let head = self.heads.get_or_insert(value, u32::MAX);
            self.links.push((bit, *head));
            *head = (self.links.len() - 1) as u32;
        }
        self.hints += 1;
    }

    fn matches(&self, words: &pm::LowerIndexMap, lemmas: &pm::LowerIndexMap) -> Vec<bool> {
        let mut hits = vec![false; self.hints as usize];
        for (kind, map) in [(0, words), (1, lemmas)] {
            for word in map.keys() {
                let Some(&head) = self.heads.get(word) else {
                    continue;
                };
                let mut link = head;
                while link != u32::MAX {
                    let (bit, next) = self.links[link as usize];
                    if bit % 2 == kind {
                        hits[(bit / 2) as usize] = true;
                    }
                    link = next;
                }
            }
        }
        hits
    }
}

impl From<Vec<Arc<CompiledRule>>> for RuleSet {
    fn from(rules: Vec<Arc<CompiledRule>>) -> Self {
        Self {
            raw_pos: rules.iter().any(|r| r.raw_pos),
            all: OnceLock::from(rules),
            ..Self::default()
        }
    }
}

impl std::ops::Deref for RuleSet {
    type Target = [Arc<CompiledRule>];
    fn deref(&self) -> &Self::Target {
        self.all.get_or_init(|| {
            self.slots
                .iter()
                .enumerate()
                .map(|(i, slot)| slot.get(self, i).clone())
                .collect()
        })
    }
}

impl Slot {
    fn get(&self, _set: &RuleSet, _index: usize) -> &Arc<CompiledRule> {
        #[cfg(indexed_grammar)]
        return self.rule.get_or_init(|| _set.cached_rule(_index));
        #[cfg(not(indexed_grammar))]
        self.rule.get().unwrap()
    }

    fn candidate<'a>(&'a self, set: &RuleSet, index: usize) -> Cow<'a, Arc<CompiledRule>> {
        #[cfg(indexed_grammar)]
        if self.rule.get().is_none() {
            return Cow::Owned(set.cached_rule(index));
        }
        Cow::Borrowed(self.get(set, index))
    }

    #[cfg(indexed_grammar)]
    fn compile(&self) -> Arc<CompiledRule> {
        if let Some(binary) = &self.binary {
            let (rule, hints) = serde_json::from_slice(self.source).unwrap();
            let compiled = binary.pool.patterns(binary.program, true);
            let context = compiled
                .iter()
                .map(pm::CompiledPattern::estimate_context_for_sure_match)
                .max()
                .unwrap_or(0);
            let anti = match &self.anti {
                Some(group) => Antipatterns(Storage::Deferred(group.clone())),
                None => Vec::new().into(),
            };
            return super::assemble_pattern(
                &rule,
                compiled,
                anti,
                None,
                context,
                self.minimum,
                hints,
            );
        }
        let grammar = super::Grammar {
            rules: vec![decode(self.source)],
            ..Default::default()
        };
        // Only validated, default-on rules without filters are deferred.
        let mut rule = super::compile_rules(&grammar, &Default::default(), &[])
            .0
            .pop()
            .expect("prevalidated rule");
        if let Some(anti) = &self.anti {
            Arc::get_mut(&mut rule).unwrap().antipatterns =
                Antipatterns(Storage::Deferred(anti.clone()));
        }
        rule
    }
}

impl RuleSet {
    // Retain at most 160 deferred rules. Only the third and later selections
    // compete for space. Age the least-used resident on a rejected miss so
    // late arrivals can displace an early burst of popular rules.
    #[cfg(indexed_grammar)]
    fn cached_rule(&self, index: usize) -> Arc<CompiledRule> {
        let slot = &self.slots[index];
        let previous = slot
            .hits
            .fetch_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .unwrap_or(u8::MAX);
        if previous < 2 {
            return slot.compile();
        }
        let hits = previous.saturating_add(1);
        let mut cache = self.cache[index % self.cache.len()].lock().unwrap();
        if let Some(entry) = cache.iter_mut().find(|entry| entry.slot == index) {
            entry.hits = entry.hits.saturating_add(1);
            return entry.rule.clone();
        }
        if cache.len() == 10 {
            let (i, victim) = cache
                .iter_mut()
                .enumerate()
                .min_by_key(|(_, e)| e.hits)
                .unwrap();
            if hits <= victim.hits {
                victim.hits -= 1;
                drop(cache);
                return slot.compile();
            }
            cache.swap_remove(i);
        }
        let rule = slot.compile();
        cache.push(CachedRule {
            slot: index,
            hits,
            rule: rule.clone(),
        });
        rule
    }

    pub(super) fn exceptions<'a>(
        &self,
        patterns: &'a Antipatterns,
    ) -> Cow<'a, [Arc<pm::CompiledPattern>]> {
        #[cfg(indexed_grammar)]
        if let Storage::Deferred(group) = &patterns.0 {
            if group.compiled.get().is_none() && !group.admission.admit(&self.groups, 24) {
                return Cow::Owned(group.compile());
            }
        }
        Cow::Borrowed(patterns)
    }

    pub fn len(&self) -> usize {
        self.all.get().map_or(self.slots.len(), Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn push(&mut self, rule: Arc<CompiledRule>) {
        let start = self.index.hints;
        for h in &rule.hints {
            self.index.add(h.inflected, &h.values_lower);
        }
        self.raw_pos |= rule.raw_pos;
        self.slots.push(Slot {
            start,
            end: self.index.hints,
            minimum: rule.min_token_count,
            active_at_default_level: rule.active_at_default_level,
            rule: OnceLock::from(rule),
            #[cfg(indexed_grammar)]
            source: &[],
            #[cfg(indexed_grammar)]
            binary: None,
            #[cfg(indexed_grammar)]
            anti: None,
            #[cfg(indexed_grammar)]
            hits: AtomicU8::new(0),
        });
    }

    pub(super) fn candidates(
        &self,
        words: &pm::LowerIndexMap,
        lemmas: &pm::LowerIndexMap,
        n: usize,
        default_level: bool,
    ) -> impl Iterator<Item = Cow<'_, Arc<CompiledRule>>> {
        let hits = self.index.matches(words, lemmas);
        let direct = if self.slots.is_empty() {
            self.all.get().map_or(&[][..], Vec::as_slice)
        } else {
            &[]
        };
        direct.iter().map(Cow::Borrowed).chain(
            self.slots
                .iter()
                .enumerate()
                .filter(move |(_, slot)| {
                    (!default_level || slot.active_at_default_level)
                        && n >= slot.minimum
                        && hits[slot.start as usize..slot.end as usize]
                            .iter()
                            .all(|&v| v)
                })
                .map(|(i, s)| s.candidate(self, i)),
        )
    }
}

impl<'a> IntoIterator for &'a RuleSet {
    type Item = &'a Arc<CompiledRule>;
    type IntoIter = std::slice::Iter<'a, Arc<CompiledRule>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Indexed exceptions are shared by every member of their rule group.
/// Explicit inspection materializes the same patterns as the matcher.
pub struct Antipatterns(Storage);

enum Storage {
    Ready(Vec<Arc<pm::CompiledPattern>>),
    #[cfg(indexed_grammar)]
    Deferred(Arc<Exceptions>),
}

impl From<Vec<Arc<pm::CompiledPattern>>> for Antipatterns {
    fn from(value: Vec<Arc<pm::CompiledPattern>>) -> Self {
        Self(Storage::Ready(value))
    }
}

impl std::ops::Deref for Antipatterns {
    type Target = [Arc<pm::CompiledPattern>];
    fn deref(&self) -> &Self::Target {
        match &self.0 {
            Storage::Ready(items) => items,
            #[cfg(indexed_grammar)]
            Storage::Deferred(group) => group.get(),
        }
    }
}

impl<'a> IntoIterator for &'a Antipatterns {
    type Item = &'a Arc<pm::CompiledPattern>;
    type IntoIter = std::slice::Iter<'a, Arc<pm::CompiledPattern>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(indexed_grammar)]
struct BinaryRule {
    pool: Arc<TokenPool>,
    program: &'static [u8],
}

// Trusted build output only. External XML and packs never supply bytecode.
#[cfg(indexed_grammar)]
struct TokenPool {
    tokens: Vec<TokenEntry>,
    shared: Vec<OnceLock<Arc<pm::CompiledToken>>>,
}

#[cfg(indexed_grammar)]
struct TokenEntry {
    source: &'static [u8],
    shared_index: usize,
}

#[cfg(indexed_grammar)]
fn word(input: &mut &'static [u8]) -> usize {
    u32::from_le_bytes(input.split_off(..4).unwrap().try_into().unwrap()) as usize
}

#[cfg(indexed_grammar)]
fn record(input: &mut &'static [u8]) -> &'static [u8] {
    let len = word(input);
    input.split_off(..len).unwrap()
}

#[cfg(indexed_grammar)]
impl TokenPool {
    fn new(mut input: &'static [u8]) -> Self {
        let counts = record(&mut input);
        let mut shared = Vec::new();
        let tokens = counts
            .as_chunks::<4>()
            .0
            .iter()
            .map(|count| TokenEntry {
                source: record(&mut input),
                // A token used by many sequences is worth keeping even
                // when none of those rules recur on its own.
                // Allocate cache cells only for those shared tokens.
                shared_index: if u32::from_le_bytes(*count) >= 4 {
                    shared.push(OnceLock::new());
                    shared.len() - 1
                } else {
                    usize::MAX
                },
            })
            .collect();
        Self { tokens, shared }
    }

    fn patterns(&self, mut data: &'static [u8], skip_immunized: bool) -> Vec<pm::CompiledPattern> {
        let mut result = Vec::new();
        while !data.is_empty() {
            let (marker_start, marker_end, min_len, has_unification, anchor) =
                serde_json::from_slice(record(&mut data)).unwrap();
            let tokens = (0..word(&mut data))
                .map(|_| {
                    let token = &self.tokens[word(&mut data)];
                    let build = || {
                        Arc::new(
                            pm::compile_token(&serde_json::from_slice(token.source).unwrap())
                                .expect("validated token"),
                        )
                    };
                    if let Some(cell) = self.shared.get(token.shared_index) {
                        cell.get_or_init(build).clone()
                    } else {
                        build()
                    }
                })
                .collect();
            result.push(pm::CompiledPattern {
                tokens,
                marker_start,
                marker_end,
                min_len,
                has_unification,
                anchor,
                skip_immunized,
            });
        }
        result
    }
}

#[cfg(indexed_grammar)]
struct Exceptions {
    pool: Arc<TokenPool>,
    admission: Admission,
    data: &'static [u8],
    compiled: OnceLock<Vec<Arc<pm::CompiledPattern>>>,
}

#[cfg(indexed_grammar)]
impl Exceptions {
    fn get(&self) -> &[Arc<pm::CompiledPattern>] {
        self.compiled.get_or_init(|| self.compile())
    }

    fn compile(&self) -> Vec<Arc<pm::CompiledPattern>> {
        self.pool
            .patterns(self.data, false)
            .into_iter()
            .map(Arc::new)
            .collect()
    }
}

#[cfg(indexed_grammar)]
fn decode<T: serde::de::DeserializeOwned>(data: &[u8]) -> T {
    use std::io::Read;
    let mut buf = Vec::new();
    flate2::read::DeflateDecoder::new(data)
        .read_to_end(&mut buf)
        .unwrap();
    serde_json::from_slice(&buf).unwrap()
}

#[cfg(indexed_grammar)]
pub(super) fn load_index(
    path: &std::path::Path,
    rules: &mut RuleSet,
    mut compile: impl FnMut(&mut super::Grammar, &mut RuleSet),
) -> Option<super::Grammar> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    type Entry = (
        usize,
        usize,
        Option<(usize, bool, bool, Vec<pm::CompiledHint>, usize)>,
        Option<(usize, usize)>,
    );
    let (index, data, exceptions, tokens): (&[u8], &'static [u8], &'static [u8], &'static [u8]) =
        match path.file_name()?.to_str()? {
            "grammar.xml" => (
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.index")),
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.rules")),
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.anti")),
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.tokens")),
            ),
            "style.xml" => (
                include_bytes!(concat!(env!("OUT_DIR"), "/style.index")),
                include_bytes!(concat!(env!("OUT_DIR"), "/style.rules")),
                include_bytes!(concat!(env!("OUT_DIR"), "/style.anti")),
                include_bytes!(concat!(env!("OUT_DIR"), "/style.tokens")),
            ),
            _ => return None,
        };
    let (hash, index) = index.split_at(32);
    if Sha256::digest(lt_data::fs::read(path).ok()?)[..] != *hash {
        return None;
    }
    let mut buf = Vec::new();
    flate2::read::DeflateDecoder::new(index)
        .read_to_end(&mut buf)
        .ok()?;
    let (mut grammar, entries): (super::Grammar, Vec<Entry>) = serde_json::from_slice(&buf).ok()?;
    grammar.rules_loaded = entries.len();
    rules.slots.reserve_exact(entries.len());
    let pool = Arc::new(TokenPool::new(tokens));
    let mut groups = std::collections::HashMap::new();
    for (a, b, info, group) in entries {
        let anti = group.map(|(start, end)| {
            groups
                .entry(start)
                .or_insert_with(|| {
                    Arc::new(Exceptions {
                        pool: pool.clone(),
                        admission: Admission::default(),
                        data: &exceptions[start..end],
                        compiled: OnceLock::new(),
                    })
                })
                .clone()
        });
        let source = &data[a..b];
        if let Some((minimum, raw_pos, active_at_default_level, hints, offset)) = info {
            let start = rules.index.hints;
            for hint in &hints {
                rules.index.add(hint.inflected, &hint.values_lower);
            }
            rules.raw_pos |= raw_pos;
            rules.slots.push(Slot {
                start,
                end: rules.index.hints,
                minimum,
                source: &data[offset..b],
                binary: Some(Box::new(BinaryRule {
                    pool: pool.clone(),
                    program: &data[a..offset],
                })),
                anti,
                hits: AtomicU8::new(0),
                active_at_default_level,
                rule: OnceLock::new(),
            });
        } else {
            grammar.rules.push(decode(source));
            let first = rules.slots.len();
            compile(&mut grammar, rules);
            for slot in &mut rules.slots[first..] {
                let rule = Arc::get_mut(slot.rule.get_mut().unwrap()).unwrap();
                if let (None, Some(group)) = (&rule.regex, &anti) {
                    rule.antipatterns = Antipatterns(Storage::Deferred(group.clone()));
                }
                // Picky and category-off regexp programs can be large.
                // After validation only keep the source until requested.
                if !rule.active_at_default_level
                    && rule.regex.is_some()
                    && rule.filter.is_none()
                    && grammar.rules[0].default_on
                {
                    slot.source = source;
                    slot.rule.take();
                }
            }
            grammar.rules.clear();
        }
    }
    Some(grammar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(indexed_grammar)]
    #[test]
    fn admission_is_bounded_and_one_shot() {
        let used = AtomicUsize::new(0);
        let hot = Admission::default();
        assert!(!hot.admit(&used, 1));
        assert!(!hot.admit(&used, 1));
        assert!(hot.admit(&used, 1));
        let cold = Admission::default();
        for _ in 0..300 {
            assert!(!hot.admit(&used, 1));
            assert!(!cold.admit(&used, 1));
        }
        assert_eq!(used.load(Relaxed), 1);
    }

    #[cfg(indexed_grammar)]
    #[test]
    fn hot_late_rule_replaces_cold_rule_without_invalidating_readers() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/en/rules/grammar.xml");
        let mut set = RuleSet::default();
        load_index(&path, &mut set, |_, _| {}).unwrap();
        let stride = set.cache.len();
        for i in 0..10 {
            for _ in 0..3 {
                set.cached_rule(i * stride);
            }
        }
        let first = set.cached_rule(0);
        let late = 10 * stride;
        for _ in 0..5 {
            set.cached_rule(late);
        }
        let cache = set.cache[0].lock().unwrap();
        assert_eq!(cache.len(), 10);
        assert!(cache.iter().any(|entry| entry.slot == late));
        assert!(cache.iter().any(|entry| Arc::ptr_eq(&entry.rule, &first)));
    }

    #[test]
    fn alternative_hints_distinguish_lemmas_and_surface_forms() {
        let mut index = Index::default();
        index.add(false, &["a".into(), "an".into()]);
        index.add(true, &["be".into()]);
        index.add(false, &["be".into()]);
        index.add(false, &["an".into()]);
        let mut words = pm::lower_index_map(2);
        words.insert("an".into(), vec![0]);
        let mut lemmas = pm::lower_index_map(1);
        lemmas.insert("be".into(), vec![1]);
        assert_eq!(index.matches(&words, &lemmas), [true, true, false, true]);
        assert_eq!(index.matches(&lemmas, &words), [false, false, true, false]);
    }

    #[cfg(indexed_grammar)]
    #[test]
    fn indexed_pattern_metadata_matches_xml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/en/rules/grammar.xml");
        let mut set = RuleSet::default();
        // Load only precompiled entries. Each slot has a corresponding
        // rule in the source and materializing the inventory is repeatable.
        load_index(&path, &mut set, |_, _| {}).unwrap();
        assert!(!set.is_empty());
        let xml = lt_pattern::Grammar::load_file(&path).unwrap();
        let mut rules = xml.rules.iter();
        let inventory = &set[..];
        assert!(std::ptr::eq(inventory, &set[..]));
        for rule in inventory {
            let def = rules
                .find(|r| r.id == rule.rule_id && r.sub_id == rule.sub_id)
                .unwrap();
            assert_eq!(rule.message, def.message.as_deref().unwrap_or_default());
            assert_eq!(rule.suggestions, def.suggestions);
            assert_eq!(rule.raw_pos, def.pattern.raw_pos);
            let (min, hints, _) = pm::pattern_hints(&def.pattern.tokens);
            assert_eq!(rule.min_token_count, min);
            assert_eq!(rule.hints.len(), hints.len());
            for (a, b) in rule.hints.iter().zip(hints) {
                assert_eq!(a.values_lower, b.values_lower);
                assert_eq!((a.inflected, a.token_index), (b.inflected, b.token_index));
            }
            let seqs = pm::expand_or_groups(&def.pattern.tokens);
            assert_eq!(rule.compiled.len(), seqs.len());
            for (program, seq) in rule.compiled.iter().zip(seqs) {
                assert_eq!(program.tokens.len(), seq.len());
                assert_eq!(program.marker_start, def.pattern.marker_start);
                assert_eq!(program.marker_end, def.pattern.marker_end);
                assert!(program.skip_immunized);
            }
        }
    }

    #[cfg(indexed_grammar)]
    #[test]
    fn changed_source_falls_back_to_xml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/ru/rules/grammar.xml");
        assert!(load_index(&path, &mut RuleSet::default(), |_, _| panic!(
            "unexpected index hit"
        ))
        .is_none());
    }
}
