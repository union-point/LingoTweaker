//! Russian correction runs after rule activation, before overlap resolution.
//! Only lexical retrieval is cached. A word can have different repairs even
//! within a single sentence.
mod context;
mod joint;
mod morphology;
mod real;
use super::{
    spelling::{RussianSpellingRule, RULE_ID},
    RussianPipeline,
};
use lt_core::{AnalyzedTokenReadings, Match, Suggestion};
use lt_spell::morfologik::{uppercase_first_char, SearchBudget};
pub(crate) use real::prepare;
use std::{collections::HashSet, sync::Arc};

use crate::correction::{literal, Source, ANALYZE, MAX_EXPANSIONS, MAX_LEN, MAX_WORDS};
pub(super) use crate::correction::{Budget, Candidate};

impl Candidate {
    pub(super) fn present(self, original: &str) -> Suggestion {
        let value = if original.chars().all(char::is_uppercase) {
            self.value.to_uppercase()
        } else if original.starts_with(char::is_uppercase) {
            uppercase_first_char(&self.value)
        } else {
            self.value
        };
        Suggestion {
            value,
            short_description: None,
        }
    }

    fn lexical_score(&self, word: &[char], common: bool) -> i32 {
        if self.source == Source::Repair {
            return 200;
        }
        // Morfologik includes frequency in the distance. Use only the residual
        // within its distance band when combining with literal edits.
        let frequency = (self.distance * 26 + 25 - self.weight).clamp(0, 25);
        let mut score = frequency + i32::from(common) * 14;
        // Confusable letters can cost zero in the automaton. A phonetic
        // substitution should not lose to an unrelated transposition.
        if self.source != Source::Inflected && self.distance == 0 {
            score += 13;
        }
        if self.source == Source::Split {
            return score - 35;
        }
        score += match self.literal {
            0 | 1 => 65,
            2 => 15,
            _ => 0,
        };
        if self.literal == 1 {
            let other: Vec<_> = self.value.chars().collect();
            let i = word.iter().zip(&other).take_while(|(a, b)| a == b).count();
            if word.get(i) == Some(&'ё') && other.get(i) == Some(&'е') && (frequency > 0 || common)
            {
                // Prefer a frequent unaccented spelling of an unknown ё
                // form. An obscure homograph is insufficient evidence.
                score += 52;
            } else if word.len() == other.len()
                && i + 1 < word.len()
                && word[i] == other[i + 1]
                && word[i + 1] == other[i]
            {
                score += 10;
            } else if other.len() == word.len() + 1 && i > 0 && other[i] == other[i - 1] {
                score += if i < word.len() { 16 } else { 0 };
            } else if other.len() == word.len() + 1
                && i > 0
                && i < word.len()
                && "аеёиоуыэюя".contains(other[i])
            {
                score += 9;
            } else if word.len() == other.len() + 1 && i > 0 && word[i - 1] == word[i] {
                score += 18;
            }
        }
        if self.literal == 2 && word.len() == self.value.chars().count() + 2 {
            // Multiple held keys can duplicate letters within one word.
            let mut chars = self.value.chars().peekable();
            let mut last = None;
            if word.iter().all(|&c| {
                if chars.next_if_eq(&c).is_some() {
                    last = Some(c);
                    true
                } else {
                    last == Some(c)
                }
            }) && chars.next().is_none()
            {
                score += 49;
            }
        }
        if self.value.starts_with(char::is_uppercase) {
            score -= 20;
        }
        score
    }
}

impl RussianSpellingRule {
    fn retrieve(&self, word: &str, tier: u8) -> Arc<[Candidate]> {
        let key = (word.to_owned(), tier);
        if let Some(hit) = self.cache.get(&key) {
            return hit;
        }
        let mut limit = match tier {
            1 => SearchBudget::new(32_000, 256, 16),
            2 => SearchBudget::new(110_000, 512, 16),
            _ => SearchBudget::new(160_000, 512, 16),
        };
        let letters: Vec<_> = word.chars().collect();
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for (idx, dict) in self.base.tier(tier).default_spellers().enumerate() {
            let mut forms = dict.search(word, false, &mut limit);
            if tier == 1 {
                forms.extend(dict.replace_run_on_word_candidates(word));
            }
            for f in forms {
                if !self.base.allowed(&f.word) || !seen.insert(f.word.clone()) {
                    continue;
                }
                let source = if f.word.contains(' ') {
                    Source::Split
                } else if idx == 0 {
                    Source::Binary
                } else {
                    Source::Added
                };
                let mut item = Candidate {
                    literal: literal(&letters, &f.word),
                    value: f.word,
                    source,
                    tier,
                    weight: f.distance,
                    distance: f.orig_distance,
                    order: result.len(),
                    score: 0,
                    grammar: 0,
                };
                item.score = item.lexical_score(&letters, self.common.contains(&item.value));
                result.push(item);
            }
        }
        result.sort_by_key(Candidate::key);
        #[cfg(test)]
        super::probe::observe(word, "raw", result.iter().map(|c| c.value.as_str()));
        result.truncate(ANALYZE);
        let items: Arc<[Candidate]> = result.into();
        self.cache.insert(key, &items, items.len());
        items
    }

    fn retrieve_checked_name(&self, original: &str, budget: &mut Budget) -> Vec<Suggestion> {
        if budget.words >= MAX_WORDS || original.chars().count() > MAX_LEN {
            return vec![];
        }
        budget.words += 1;
        self.retrieve(original, 1)
            .iter()
            .filter(|c| c.literal <= 1 && c.value.starts_with(char::is_uppercase))
            .take(5)
            .cloned()
            .map(|c| c.present(original))
            .collect()
    }

    pub(super) fn lexical(&self, original: &str, budget: &mut Budget) -> Vec<Candidate> {
        if budget.words >= MAX_WORDS || original.chars().count() > MAX_LEN {
            return Vec::new();
        }
        budget.words += 1;
        let word = original.to_lowercase();

        let mut candidates = self.retrieve(&word, 1).to_vec();
        let weak = candidates.iter().all(|c| {
            c.source == Source::Split || c.value.starts_with(char::is_uppercase) || c.literal > 1
        });
        let repair = Self::phrase(&word)
            .map(str::to_owned)
            .or_else(|| weak.then(|| self.soft_adjective(&word)).flatten());
        if let Some(value) = repair.filter(|v| self.base.allowed(v)) {
            #[cfg(test)]
            super::probe::observe(original, "raw", std::iter::once(value.as_str()));
            candidates.retain(|c| c.value != value);
            candidates.insert(
                0,
                Candidate {
                    literal: literal(&word.chars().collect::<Vec<_>>(), &value),
                    value,
                    source: Source::Repair,
                    tier: 0,
                    weight: 0,
                    distance: 0,
                    order: 0,
                    score: 200,
                    grammar: 0,
                },
            );
        } else if let Some(value) = self
            .doubled_adjective(&word)
            .filter(|v| self.base.allowed(v) && !candidates.iter().any(|c| &c.value == v))
        {
            let mut c = Candidate {
                tier: 1,
                weight: 25 - self.base.dict_speller().get_frequency(&value),
                distance: 0,
                literal: 2,
                order: candidates.len(),
                score: 0,
                grammar: 0,
                source: Source::Inflected,
                value,
            };
            c.score = c.lexical_score(
                &word.chars().collect::<Vec<_>>(),
                self.common.contains(&c.value),
            );
            #[cfg(test)]
            super::probe::observe(original, "generated", std::iter::once(c.value.as_str()));
            candidates.push(c);
        }
        candidates.sort_by_key(Candidate::key);
        candidates.truncate(ANALYZE);
        #[cfg(test)]
        super::probe::observe(
            original,
            "selected",
            candidates.iter().map(|c| c.value.as_str()),
        );
        candidates
    }
}

impl RussianPipeline {
    // Morphology runs first. Reserve the wider tiers for a missing word,
    // implausible names, conflicting readings or a cluster of weak edits.
    // Work is charged on hits as well as misses, so a warm cache cannot
    // change the result of a sentence.
    fn widen(
        &self,
        speller: &RussianSpellingRule,
        budget: &mut Budget,
        original: &str,
        context: &context::Context,
        items: &mut Vec<morphology::Analysis>,
    ) {
        let len = original.chars().count();
        if !(3..=MAX_LEN).contains(&len)
            || budget.expansions >= MAX_EXPANSIONS
            || items.len() >= ANALYZE
        {
            return;
        }
        let plausible = |item: &morphology::Analysis| {
            let c = &item.candidate;
            if c.source == Source::Repair {
                return true;
            }
            if c.source == Source::Split || c.value.starts_with(char::is_uppercase) {
                return false;
            }
            let fit = item
                .readings
                .iter()
                .filter_map(|r| r.pos_tag.as_deref())
                .map(|t| context.grammar(morphology::Features::observed(t, &c.value)))
                .max()
                .unwrap_or(0);
            fit >= 0
                && (c.literal <= 1
                    || fit >= 40
                    || c.score >= 24
                    || (c.distance <= 1 && c.literal <= 3 && c.weight <= 45))
        };
        if items.iter().any(plausible) {
            return;
        }
        let word = original.to_lowercase();
        let covered = items
            .iter()
            .any(|a| a.candidate.source != Source::Split && a.candidate.literal <= 3);
        for tier in 2..=3 {
            if budget.expansions >= MAX_EXPANSIONS
                || (tier == 3
                    && (len < 7
                        || items.iter().any(|a| {
                            a.candidate.source != Source::Split
                                && (a.candidate.literal <= 2 || a.candidate.distance <= 1)
                        })))
            {
                break;
            }
            budget.expansions += 1;
            #[cfg(test)]
            super::probe::observe(original, "expand", std::iter::empty());
            for c in speller.retrieve(&word, tier).iter() {
                if items.len() >= ANALYZE {
                    break;
                }
                if c.literal > 3 || items.iter().any(|a| a.candidate.value == c.value) {
                    continue;
                }
                #[cfg(test)]
                super::probe::observe(original, "selected", std::iter::once(c.value.as_str()));
                let readings = self.tagger.tag_word(&c.value);
                let mut candidate = c.clone();
                if covered || tier == 3 || len < 6 {
                    candidate.score -= i32::from(tier - 1) * 20;
                }
                items.push(morphology::Analysis {
                    candidate,
                    readings,
                });
            }
        }
    }

    pub(crate) fn correct(
        &self,
        tokens: &[&AnalyzedTokenReadings],
        text: &str,
        offset: usize,
        matches: &mut Vec<Match>,
        phrase_enabled: bool,
    ) {
        if matches.is_empty() {
            return;
        }
        let mut budget = Budget::default();
        self.grammar_repairs(tokens, text, offset, matches, &mut budget);
        let Some(speller) = &self.spelling else {
            return;
        };
        // The pipeline appends rules in activation order. Visit spelling
        // sites in text order without disturbing final overlap priorities.
        let mut sites: Vec<_> = matches
            .iter()
            .enumerate()
            .filter(|(_, m)| m.rule_id == RULE_ID)
            .take(MAX_WORDS)
            .map(|(n, m)| (m.range.start, n))
            .collect();
        sites.sort_unstable();
        let mut paired = None;
        for (start, id) in sites {
            let start = start - offset;
            let i = tokens.partition_point(|t| t.start_pos < start || t.is_sentence_start);
            let Some(t) = tokens
                .get(i)
                .filter(|t| t.start_pos == start && t.end_pos() + offset == matches[id].range.end)
            else {
                continue;
            };
            let original = t.surface();
            if let Some(stem) = original.strip_suffix('-') {
                // A suspended compound has no inflection at the hyphen.
                // Retain a verified standalone spelling, if available.
                if !stem.is_empty() && speller.base.allowed(stem) && !speller.is_misspelled(stem) {
                    matches[id].suggestions = vec![Suggestion {
                        value: stem.to_owned(),
                        short_description: None,
                    }];
                }
                continue;
            }
            if original.chars().count() <= 3
                && i > 1
                && tokens[i - 1].surface().chars().all(|c| c.is_ascii_digit())
                && tokens
                    .get(i + 1)
                    .is_some_and(|t| t.surface().chars().all(|c| c.is_ascii_digit()))
            {
                // Likely an abbreviation between numbers, e.g. a date.
                // There is no useful basis to guess a full word here.
                continue;
            }
            if i > 1 && lt_spell::morfologik::is_capitalized_word(original) {
                // A probable proper name: never widen into unrelated words.
                matches[id].suggestions = speller.retrieve_checked_name(original, &mut budget);
                continue;
            }
            let prior = matches
                .iter()
                .enumerate()
                .filter(|(n, m)| {
                    Some(*n) != paired && !m.suggestions.is_empty() && m.range.end <= start + offset
                })
                .max_by_key(|(_, m)| m.range.end)
                .map(|(n, _)| n);
            let mut analyses = self.rank_position(
                speller,
                tokens,
                i,
                &mut budget,
                prior.map(|n| &mut matches[n]),
                offset,
            );
            if prior.is_some_and(|n| {
                i > 1 && matches[n].range.end >= tokens[i.saturating_sub(2)].end_pos() + offset
            }) {
                paired = Some(id);
            }
            if phrase_enabled && i >= 3 && !real::quoted(text, start) {
                let from = offset + tokens[i - 1].start_pos;
                if !matches
                    .iter()
                    .any(|m| m.range.start < start + offset && m.range.end > from)
                {
                    let gap = &text[tokens[i - 1].end_pos()..start];
                    if let Some(value) = self.phrase_repair(speller, tokens, i, &analyses, gap) {
                        matches[id].range.start = from;
                        matches[id].suggestions = vec![Suggestion {
                            value,
                            short_description: None,
                        }];
                        continue;
                    }
                }
            }
            #[cfg(test)]
            super::probe::ranking(original, analyses.iter().map(|a| &a.candidate));
            analyses.retain(|a| {
                let c = &a.candidate;
                matches!(c.source, Source::Repair | Source::Split)
                    || (c.literal <= 3 && (c.literal <= 2 || c.distance <= 1 || c.grammar > 0))
            });
            let shown = crate::correction::display_count(analyses.iter().map(|a| &a.candidate), 0);
            matches[id].suggestions = analyses
                .into_iter()
                .take(shown)
                .map(|a| a.candidate.present(original))
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inflections_from_one_tier() {
        use crate::{Engine, Lang};
        let Ok(data) = crate::DataDir::discover() else {
            return;
        };
        let engine = Engine::builder(Lang::Ru)
            .unwrap()
            .data_dir(data)
            .build()
            .unwrap();
        let ru = engine.pipeline.russian.as_ref().unwrap();
        let speller = ru.spelling.as_ref().unwrap();
        for (typo, seed, left, right, expected) in [
            ("версой", "версий", "новой", "", &["версии", "версией"][..]),
            ("организацой", "организаций", "нашей", "", &["организацией"]),
            ("зимном", "зимним", "в", "лесу", &["зимнем"]),
            ("читаим", "читает", "мы", "", &["читаем"]),
        ] {
            let mut budget = Budget::default();
            let mut candidates = speller.lexical(typo, &mut budget);
            assert_eq!(budget.expansions, 0, "{typo}");
            candidates.retain(|c| c.value == seed);
            assert!(!candidates.is_empty(), "missing seed for {typo}");
            let tokens = ru.tagger.tag(&[left.into(), right.into()]);
            let recovered = ru.inflect(speller, typo, candidates, &tokens[0], Some(&tokens[1]));
            for value in expected {
                assert!(
                    recovered.iter().any(|a| a.candidate.value == *value),
                    "{typo} -> {value}"
                );
            }
        }
    }

    #[test]
    fn literal_edits_are_not_search_tiers() {
        let cost = |a: &str, b: &str| literal(&a.chars().collect::<Vec<_>>(), b);
        assert_eq!(cost("вресии", "версии"), 1);
        assert_eq!(cost("версой", "версии"), 2);
        assert_eq!(cost("малако", "молоко"), 2);
        assert_eq!(cost("слово", "слово"), 0);
    }
}
