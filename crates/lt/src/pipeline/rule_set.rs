//! Select candidates by mandatory surface/lemma hints, in document order.
//! Each alternative can set the same hint bit. All hints of a rule must
//! match before its token program is needed.
use super::{pm, Arc, CompiledRule};
use lt_core::compact::StringTable;
use std::sync::OnceLock;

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
}

struct Slot {
    start: usize,
    end: usize,
    minimum: usize,
    active_at_default_level: bool,
    rule: OnceLock<Arc<CompiledRule>>,
    #[cfg(indexed_grammar)]
    source: &'static [u8],
    #[cfg(indexed_grammar)]
    anti: Option<Arc<Exceptions>>,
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
        self.all
            .get_or_init(|| self.slots.iter().map(|slot| slot.get().clone()).collect())
    }
}

impl Slot {
    fn get(&self) -> &Arc<CompiledRule> {
        #[cfg(indexed_grammar)]
        return self.rule.get_or_init(|| {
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
        });
        #[cfg(not(indexed_grammar))]
        self.rule.get().unwrap()
    }
}

impl RuleSet {
    pub fn len(&self) -> usize {
        self.all.get().map_or(self.slots.len(), Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn push(&mut self, rule: Arc<CompiledRule>) {
        let start = self.index.hints as usize;
        for h in &rule.hints {
            self.index.add(h.inflected, &h.values_lower);
        }
        self.raw_pos |= rule.raw_pos;
        self.slots.push(Slot {
            start,
            end: self.index.hints as usize,
            minimum: rule.min_token_count,
            active_at_default_level: rule.active_at_default_level,
            rule: OnceLock::from(rule),
            #[cfg(indexed_grammar)]
            source: &[],
            #[cfg(indexed_grammar)]
            anti: None,
        });
    }

    pub(super) fn candidates(
        &self,
        words: &pm::LowerIndexMap,
        lemmas: &pm::LowerIndexMap,
        n: usize,
        default_level: bool,
    ) -> impl Iterator<Item = &Arc<CompiledRule>> {
        let hits = self.index.matches(words, lemmas);
        let direct = if self.slots.is_empty() {
            self.all.get().map_or(&[][..], Vec::as_slice)
        } else {
            &[]
        };
        direct.iter().chain(
            self.slots
                .iter()
                .filter(move |slot| {
                    (!default_level || slot.active_at_default_level)
                        && n >= slot.minimum
                        && hits[slot.start..slot.end].iter().all(|&v| v)
                })
                .map(Slot::get),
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
struct Exceptions {
    data: &'static [u8],
    compiled: OnceLock<Vec<Arc<pm::CompiledPattern>>>,
}

#[cfg(indexed_grammar)]
impl Exceptions {
    fn get(&self) -> &[Arc<pm::CompiledPattern>] {
        self.compiled.get_or_init(|| {
            let mut compiler = pm::PatternCompiler::default();
            let mut result = Vec::new();
            let patterns: Vec<lt_pattern::Pattern> = decode(self.data);
            for pattern in patterns {
                result.extend_from_slice(compiler.antipattern(&pattern));
            }
            result
        })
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
        Option<(usize, bool, Vec<(bool, Vec<String>)>)>,
        Option<(usize, usize)>,
    );
    let (index, data, exceptions): (&[u8], &'static [u8], &'static [u8]) =
        match path.file_name()?.to_str()? {
            "grammar.xml" => (
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.index")),
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.rules")),
                include_bytes!(concat!(env!("OUT_DIR"), "/grammar.anti")),
            ),
            "style.xml" => (
                include_bytes!(concat!(env!("OUT_DIR"), "/style.index")),
                include_bytes!(concat!(env!("OUT_DIR"), "/style.rules")),
                include_bytes!(concat!(env!("OUT_DIR"), "/style.anti")),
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
    let mut groups = std::collections::HashMap::new();
    for (a, b, info, group) in entries {
        let anti = group.map(|(start, end)| {
            groups
                .entry(start)
                .or_insert_with(|| {
                    Arc::new(Exceptions {
                        data: &exceptions[start..end],
                        compiled: OnceLock::new(),
                    })
                })
                .clone()
        });
        let source = &data[a..b];
        if let Some((minimum, raw_pos, hints)) = info {
            let start = rules.index.hints as usize;
            for (inflected, values) in hints {
                rules.index.add(inflected, &values);
            }
            rules.raw_pos |= raw_pos;
            rules.slots.push(Slot {
                start,
                end: rules.index.hints as usize,
                minimum,
                source,
                anti,
                active_at_default_level: true,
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
    fn changed_source_falls_back_to_xml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/ru/rules/grammar.xml");
        assert!(load_index(&path, &mut RuleSet::default(), |_, _| panic!(
            "unexpected index hit"
        ))
        .is_none());
    }
}
