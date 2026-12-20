//! English spelling uses the same bounded shortlist as Russian, with
//! Penn tagger readings and the English variant's dictionaries. Only
//! lexical evidence is reusable across sentences.
use super::{suggestion, SpellingRule, LC_DO_NOT_SUGGEST};
use crate::correction::{display_count, literal, Candidate, Source, DETAILED, MAX_LEN};
use lt_core::{AnalyzedToken, AnalyzedTokenReadings as Token, Match, Suggestion};
use lt_pattern::Synthesizer as _;
use lt_spell::morfologik::WeightedSuggestion;

pub(super) struct Choices {
    pub values: Vec<Suggestion>,
    candidates: Vec<Candidate>,
}

impl Choices {
    pub fn fixed(values: Vec<Suggestion>) -> Self {
        Self {
            values,
            candidates: Vec::new(),
        }
    }

    pub fn rankable(
        word: &str,
        values: Vec<Suggestion>,
        raw: &[WeightedSuggestion],
        first: usize,
        second: usize,
    ) -> Self {
        if !(3..=MAX_LEN).contains(&word.len()) || !word.bytes().all(|c| c.is_ascii_lowercase()) {
            return Self::fixed(values);
        }
        let chars = word.chars().collect::<Vec<_>>();
        let mut candidates = Vec::new();
        for (order, s) in values.iter().take(DETAILED).enumerate() {
            if !s.value.bytes().all(|c| c.is_ascii_lowercase()) {
                continue;
            }
            let Some(index) = raw.iter().position(|r| r.word == s.value) else {
                continue;
            };
            let weight = raw[index].weight;
            let cost = literal(&chars, &s.value);
            if cost > 2 {
                continue;
            }
            // The merged English speller encodes the edit distance and
            // frequency in one weight (26 values per distance band).
            let repeated = doubled(word)
                && word.strip_suffix(&word[word.len() - 1..]) == Some(s.value.as_str());
            candidates.push(Candidate {
                value: s.value.clone(),
                order,
                weight,
                distance: weight / 26,
                literal: cost,
                tier: if index < first {
                    1
                } else if index < second {
                    2
                } else {
                    3
                },
                source: Source::Merged,
                grammar: 0,
                score: 80 - cost as i32 * 24 + 25 - weight.rem_euclid(26)
                    + 18 * i32::from(repeated),
            });
        }
        Self { values, candidates }
    }
}

fn doubled(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 2 && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
}

fn noun_number(readings: &[AnalyzedToken]) -> Option<bool> {
    let mut number = None;
    for tag in readings.iter().filter_map(|r| r.pos_tag.as_deref()) {
        let plural = match tag {
            "NN" | "NNP" | "NN:U" | "NN:UN" => false,
            "NNS" | "NNPS" => true,
            _ => continue,
        };
        if number.replace(plural).is_some_and(|p| p != plural) {
            return None;
        }
    }
    number
}

fn determiner(word: &str) -> Option<bool> {
    match word {
        "a" | "an" | "one" | "each" | "every" | "another" | "this" | "that" | "1" => Some(false),
        "these" | "those" | "both" | "many" | "few" | "several" | "two" | "three" | "four"
        | "five" | "six" | "seven" | "eight" | "nine" | "ten" | "eleven" | "twelve" => Some(true),
        _ if word.parse::<u64>().is_ok() => Some(true),
        _ => None,
    }
}

// A wrong present-tense form may also be a valid noun. Only compare
// readings from the expected part of speech.
fn fits(tag: &str, wanted: &str) -> Option<bool> {
    match (wanted, tag) {
        ("NN" | "NNS", "NN" | "NN:UN" | "NN:U" | "NNS") => {
            Some((tag == "NNS") == (wanted == "NNS"))
        }
        ("VB" | "VBP" | "VBZ", "VB" | "VBP" | "VBZ") => Some((tag == "VBZ") == (wanted == "VBZ")),
        ("VBG" | "VBN" | "VB" | "VBD", "VBG" | "VBN" | "VBD") => Some(tag == wanted),
        _ => None,
    }
}

impl SpellingRule {
    fn target(
        &self,
        tokens: &[&Token],
        i: usize,
        previous: Option<&Match>,
    ) -> Option<&'static str> {
        let left = tokens[i.checked_sub(1)?];
        let word = left.surface().to_ascii_lowercase();
        if let Some(plural) = determiner(&word) {
            return Some(if plural { "NNS" } else { "NN" });
        }
        if word == "the" {
            return match tokens.get(i + 1)?.surface() {
                "is" | "was" => Some("NN"),
                "are" | "were" => Some("NNS"),
                _ => None,
            };
        }
        match word.as_str() {
            "he" | "she" | "it" | "i" | "we" | "you" | "they"
                if tokens[i.saturating_sub(4)..i]
                    .iter()
                    .any(|t| t.surface().eq_ignore_ascii_case("yesterday")) =>
            {
                Some("VBD")
            }
            "he" | "she" | "it" => Some("VBZ"),
            "i" | "you" | "we" | "they" => Some("VBP"),
            "to" | "do" | "does" | "did" => Some("VB"),
            "am" | "are" | "is" | "was" | "were" | "be" if tokens[i].surface().ends_with("ng") => {
                Some("VBG")
            }
            "has" | "have" | "had" => Some("VBN"),
            _ if left
                .readings
                .iter()
                .any(|r| r.pos_tag.as_deref() == Some("MD")) =>
            {
                Some("VB")
            }
            _ => {
                // Use a short sentence-initial noun phrase. A previous
                // spelling correction can supply an otherwise missing head.
                let det = tokens.get(i.checked_sub(2)?)?;
                if !det.is_sentence_start
                    && (i != 3
                        || !det.readings.iter().any(|r| {
                            matches!(r.pos_tag.as_deref(), Some("DT" | "PRP$" | "CD" | "JJ"))
                        }))
                {
                    return None;
                }
                let plural = if let Some(m) = previous
                    .filter(|m| m.range.start == left.start_pos && m.range.end == left.end_pos())
                {
                    let replacement = &m.suggestions.first()?.value;
                    let number = noun_number(&self.tagger.tag_word(replacement))?;
                    if determiner(&det.surface().to_ascii_lowercase()).is_some_and(|p| p != number)
                    {
                        return None;
                    }
                    number
                } else {
                    noun_number(&left.readings)?
                };
                Some(if plural { "VBP" } else { "VBZ" })
            }
        }
    }

    // Inflect a neighbouring stem only when its ending is suspect. The
    // variant speller, tagger and synthesis lists must all accept the form.
    fn inflected(
        &self,
        word: &str,
        tag: &str,
        seeds: &[AnalyzedToken],
        ranked: &mut Vec<Candidate>,
    ) {
        let Some(synth) = self.synthesizer.as_ref() else {
            return;
        };
        let chars: Vec<_> = word.chars().collect();
        for seed in seeds {
            // A repeated final letter can leave an exact dictionary stem.
            // Allow the inflection itself to change two more letters (e.g.
            // studyy -> study -> studies), without widening lexical search.
            let repeated_stem = matches!(tag, "VBZ" | "NNS")
                && doubled(word)
                && seed.stem.as_deref() == Some(&word[..word.len() - 1]);
            for value in synth.synthesize(seed, tag, false).into_iter().take(2) {
                let cost = literal(&chars, &value);
                if !(1..=2 + usize::from(repeated_stem)).contains(&cost)
                    || !value.bytes().all(|c| c.is_ascii_lowercase())
                    || self.is_prohibited(&value)
                    || self.is_misspelled(&value)
                    || LC_DO_NOT_SUGGEST.contains(&value.as_str())
                    || ranked.iter().any(|c| c.value == value)
                    || !self
                        .tagger
                        .tag_word(&value)
                        .iter()
                        .any(|r| r.stem == seed.stem && r.pos_tag.as_deref() == Some(tag))
                {
                    continue;
                }
                ranked.push(Candidate {
                    value,
                    source: Source::Inflected,
                    tier: 1,
                    weight: 0,
                    distance: cost as i32,
                    literal: cost,
                    order: ranked.len(),
                    score: 125 - cost as i32 * 10,
                    grammar: 65,
                });
            }
        }
    }

    // A competing number is strong evidence only for the same lemma.
    // In particular an unrelated verb beside a noun is not a conflict.
    fn agree(&self, word: &str, left: &str, tag: &str, ranked: &mut Vec<Candidate>) -> bool {
        let mut seeds = Vec::new();
        let mut matches = Vec::new();
        let mut conflicts = Vec::new();
        for c in ranked.iter_mut() {
            let readings = self.tagger.tag_word(&c.value);
            let fit = |r: &AnalyzedToken| fits(r.pos_tag.as_deref()?, tag);
            match readings.iter().filter_map(fit).max() {
                Some(true) => {
                    if matches!(left, "a" | "an")
                        && self.synthesizer.as_ref().is_some_and(|s| {
                            s.suggest_a_or_an(&c.value)
                                .split_once(' ')
                                .is_some_and(|(article, _)| article != left)
                        })
                    {
                        continue;
                    }
                    c.grammar = 65;
                    matches.extend(
                        readings
                            .into_iter()
                            .filter(|r| fit(r) == Some(true))
                            .filter_map(|r| r.stem),
                    );
                }
                Some(false) => {
                    c.grammar = -40;
                    for r in readings.into_iter().filter(|r| fit(r) == Some(false)) {
                        let Some(stem) = r.stem.as_ref() else {
                            continue;
                        };
                        conflicts.push(stem.clone());
                        if seeds.len() < 3
                            && c.literal == 1
                            && c.order < 3
                            && c.value.len() <= word.len()
                            && c.value.starts_with(&word[..word.len() - 1])
                        {
                            seeds.push(r);
                        }
                    }
                }
                None => {}
            }
            c.score += c.grammar;
        }
        if matches.is_empty() && !seeds.is_empty() {
            let before = ranked.len();
            self.inflected(word, tag, &seeds, ranked);
            return ranked.len() > before;
        }
        conflicts.iter().any(|s| matches.contains(s))
    }

    pub(super) fn rank_context(
        &self,
        tokens: &[&Token],
        i: usize,
        previous: Option<&Match>,
        choices: &Choices,
        suffix: &str,
        m: &mut Match,
    ) {
        let word = tokens[i].surface();
        if i == 0 || choices.candidates.is_empty() || m.range.start != tokens[i].start_pos {
            return;
        }
        let left = tokens[i - 1].surface().to_ascii_lowercase();
        let wanted = self.target(tokens, i, previous);
        if wanted.is_none() && !doubled(word) {
            return;
        }
        // Keep possible names, units after digits and fragments before
        // apostrophes. Only consider an all-consonant abbreviation as
        // a missing-vowel noun when an article supplies that reading.
        let first = &choices.values[0].value;
        let abbreviation = first.eq_ignore_ascii_case(word);
        let skeleton = abbreviation
            && matches!(left.as_str(), "a" | "an")
            && !word.contains(['a', 'e', 'i', 'o', 'u', 'y'])
            && choices.values.len() > DETAILED;
        let likely_name = first.starts_with(char::is_uppercase)
            && !choices
                .candidates
                .iter()
                .any(|c| c.value.eq_ignore_ascii_case(first));
        if (!skeleton && (abbreviation || likely_name || word.len() <= 3))
            || !left.is_ascii()
            || (left.ends_with(|c: char| c.is_ascii_digit()) && word.len() <= 4)
            || tokens
                .get(i + 1)
                .is_some_and(|t| t.surface().starts_with(['’', '\'']))
        {
            return;
        }
        let mut ranked = choices.candidates.clone();
        let competing = wanted.is_some_and(|tag| self.agree(word, &left, tag, &mut ranked));
        if skeleton {
            for c in &mut ranked {
                if c.literal == 1 && c.value.len() == word.len() + 1 && c.grammar > 0 {
                    c.score += 20;
                }
            }
        }
        ranked.sort_by_key(Candidate::key);
        let best = &ranked[0];
        let repeated =
            doubled(word) && word.starts_with(&best.value) && best.value.len() + 1 == word.len();
        let auxiliary = matches!(wanted, Some("VB" | "VBG" | "VBN" | "VBD"))
            && best.order > 0
            && best.literal == 1
            && best.value.starts_with(&word[..2])
            && !first.starts_with(char::is_uppercase);
        let strong = best.grammar > 0 && (skeleton || competing || auxiliary);
        if !(strong || repeated && (!suffix.is_empty() || best.order > 0)) {
            return;
        }
        // Preserve a short list that already leads with the expected
        // reading. Some plausible alternatives have no tagger entry.
        if suffix.is_empty() && *first == best.value && choices.values.len() <= 5 {
            return;
        }
        // Keep the original split span. A spelling fix that doesn't move
        // the boundary still needs to reproduce the untouched neighbour.
        let shown = display_count(ranked.iter(), 0);
        let mut values = Vec::new();
        if skeleton {
            values.extend(m.suggestions.first().cloned());
        }
        for c in ranked.into_iter().take(shown) {
            let value = suggestion(&format!("{}{suffix}", c.value));
            if c.source == Source::Inflected || m.suggestions.contains(&value) {
                values.push(value);
            }
        }
        if !values.is_empty() {
            if !suffix.is_empty() {
                values.extend(
                    m.suggestions
                        .iter()
                        .filter(|s| !s.value.ends_with(suffix))
                        .take(2)
                        .cloned(),
                );
            }
            values.truncate(5);
            m.suggestions = values;
        }
    }
}
