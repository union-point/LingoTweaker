//! Russian spelling rules: `MorfologikRussianSpellerRule`
//! (`MORFOLOGIK_RULE_RU_RU`, `/ru/hunspell/ru_RU.dict`) and the experimental
//! `MorfologikRussianYOSpellerRule` (`MORFOLOGIK_RULE_RU_RU_YO`,
//! `/ru/hunspell/ru_RU_yo.dict`, default off).
//!
//! Both use the KOI8-R morfologik dictionaries, `isLatinScript() = false`, the
//! `RUSSIAN_LETTERS` `ignoreToken` override (a token with anything but
//! Russian letters/hyphen/stress marks is ignored) and a
//! `filterNoSuggestWords` list.

use super::correction::{Budget, Candidate};
use crate::correction::LexicalCache;
use lt_core::compact::StringTable;
use std::path::Path;

use lt_core::{AnalyzedTokenReadings, Match, Result};

use crate::morfologik_spelling::{MorfologikSpellerConfig, MorfologikSpellingRule};

pub const RULE_ID: &str = "MORFOLOGIK_RULE_RU_RU";
pub const YO_RULE_ID: &str = "MORFOLOGIK_RULE_RU_RU_YO";

/// `MorfologikRussianSpellerRule.RUSSIAN_LETTERS` (full-match
/// `Matcher.matches()`): hyphen, Russian letters incl. `ё`, the combining
/// acute/grave stress marks, `ѝ`, `ʼ`, and `А-ЯЁ`.
const RUSSIAN_LETTERS: &str = "[-а-яёо\u{301}а\u{301}е\u{301}у\u{301}и\u{301}ы\u{301}э\u{301}ю\u{301}я\u{301}о\u{300}а\u{300}е\u{300}у\u{300}ѝы\u{300}э\u{300}ю\u{300}я\u{300}ʼА-ЯЁ]*";

/// `MorfologikRussianSpellerRule.lcDoNotSuggestWords`.
const RU_NO_SUGGEST: &[&str] = &["блоггер", "дрочим", "анальный", "орочем"];
/// `MorfologikRussianYOSpellerRule.lcDoNotSuggestWords`.
const RU_YO_NO_SUGGEST: &[&str] = &["блоггер", "елка", "дрочим", "анальный", "орочем"];

pub struct RussianSpellingRule {
    pub(crate) base: MorfologikSpellingRule,
    pub(super) common: StringTable<()>,
    // Each search tier has its own key. Keep a full typo-heavy replay
    // warm without increasing the bound on stored alternatives.
    pub(super) cache: LexicalCache<(String, u8), [Candidate], 1024>,
    pub(super) neighbors: LexicalCache<String, [String]>,
}
pub type RussianYOSpellingRule = MorfologikSpellingRule;

pub fn load(data_dir: &Path) -> Result<RussianSpellingRule> {
    let mut base = MorfologikSpellingRule::load(
        data_dir,
        MorfologikSpellerConfig {
            lang_dir: "ru",
            dict_stem: "ru_RU",
            rule_id: RULE_ID,
            description: "Проверка орфографии с исправлениями",
            message: "Возможно найдена орфографическая ошибка.",
            short_message: "Орфографическая ошибка",
            category_id: "TYPOS",
            category_name: "Проверка орфографии",
            is_latin_script: false,
            ignore_tagged_words: false,
            split_on_hyphen: false,
            no_suggest_words: RU_NO_SUGGEST,
            ignore_token_pattern: Some(RUSSIAN_LETTERS),
            ..Default::default()
        },
    )?;
    base.defer_suggestions = true;
    let mut common = StringTable::default();
    if let Ok(text) = lt_data::fs::read_to_string(data_dir.join("ru/words/common_words.txt")) {
        for word in text.lines() {
            common.intern(&word.to_lowercase(), ());
        }
    }
    Ok(RussianSpellingRule {
        base,
        common,
        cache: LexicalCache::default(),
        neighbors: LexicalCache::default(),
    })
}

pub(crate) fn load_yo(
    data_dir: &Path,
    shared: Option<&RussianSpellingRule>,
) -> Result<RussianYOSpellingRule> {
    MorfologikSpellingRule::load_with_lists(
        data_dir,
        MorfologikSpellerConfig {
            lang_dir: "ru",
            dict_stem: "ru_RU_yo",
            rule_id: YO_RULE_ID,
            description: "Проверка орфографии. Только «Ё» (экспериментальное правило).",
            message: "Возможно найдена орфографическая ошибка.",
            short_message: "Орфографическая ошибка",
            category_id: "TYPOS",
            category_name: "Проверка орфографии",
            is_latin_script: false,
            ignore_tagged_words: false,
            split_on_hyphen: false,
            no_suggest_words: RU_YO_NO_SUGGEST,
            ignore_token_pattern: Some(RUSSIAN_LETTERS),
            ..Default::default()
        },
        shared.map(|r| &r.base),
    )
}

impl RussianSpellingRule {
    pub(crate) fn is_misspelled(&self, word: &str) -> bool {
        self.base.is_misspelled(word)
    }

    pub fn check_sentence(&self, tokens: &[AnalyzedTokenReadings], offset: usize) -> Vec<Match> {
        let mut matches = self.base.check_sentence(tokens, offset);
        let mut budget = Budget::default();
        for m in &mut matches {
            let start = m.range.start - offset;
            let index = tokens.partition_point(|t| t.start_pos < start);
            if let Some(t) = tokens[index..]
                .iter()
                .take_while(|t| t.start_pos == start)
                .find(|t| t.end_pos() + offset == m.range.end)
            {
                m.suggestions = self
                    .lexical(t.surface(), &mut budget)
                    .into_iter()
                    .take(5)
                    .map(|c| c.present(t.surface()))
                    .collect();
            }
        }
        matches
    }

    fn soft_ending(word: &str) -> Option<(&str, &'static str)> {
        let (stem, ending) = [
            ("ном", "нем"),
            ("ного", "него"),
            ("ному", "нему"),
            ("ный", "ний"),
            ("ная", "няя"),
            ("ное", "нее"),
            ("ную", "нюю"),
            ("ным", "ним"),
            ("ных", "них"),
            ("ные", "ние"),
            ("ными", "ними"),
        ]
        .into_iter()
        .find_map(|(hard, soft)| word.strip_suffix(hard).map(|s| (s, soft)))?;
        if !(3..=20).contains(&stem.chars().count()) {
            return None;
        }
        Some((stem, ending))
    }

    pub(super) fn doubled_adjective(&self, word: &str) -> Option<String> {
        let (last, ch) = word.char_indices().next_back()?;
        let shortened = &word[..last];
        if !shortened.ends_with(ch) {
            return None;
        }
        let (stem, ending) = Self::soft_ending(shortened)?;
        let result = format!("{stem}{ending}");
        let dict = self.base.dict_speller();
        (dict.get_frequency(&format!("{stem}ний")) > 0 && !self.is_misspelled(&result))
            .then_some(result)
    }

    // A hard ending plus a stem typo can exhaust the speller's edit budget.
    // Try the corresponding soft adjective ending and one vowel change.
    // Frequency is recorded on the nominative, often zero on inflected forms.
    pub(super) fn soft_adjective(&self, word: &str) -> Option<String> {
        let (stem, ending) = Self::soft_ending(word)?;
        let dict = self.base.dict_speller();
        let mut best = None;
        let mut frequency = 0;
        let vowels = "аеиоуыэюяё";
        for (i, ch) in stem.char_indices().filter(|(_, c)| vowels.contains(*c)) {
            for vowel in vowels.chars().filter(|&v| v != ch) {
                let mut candidate = stem.to_owned();
                candidate.replace_range(i..i + ch.len_utf8(), &vowel.to_string());
                let score = dict.get_frequency(&format!("{candidate}ний"));
                if score > frequency {
                    candidate.push_str(ending);
                    if !dict.is_misspelled(&candidate) {
                        best = Some(candidate);
                        frequency = score;
                    }
                }
            }
        }
        best
    }

    pub(super) fn phrase(word: &str) -> Option<&'static str> {
        match word {
            "потомучто" | "патамучто" | "патамушта" | "потомушто" => {
                Some("потому что")
            }
            "покрайнеймере" => Some("по крайней мере"),
            "вобщем" => Some("в общем"),
            "впорядке" => Some("в порядке"),
            "впринципе" => Some("в принципе"),
            "незнаю" => Some("не знаю"),
            "немогу" => Some("не могу"),
            _ => None,
        }
    }
}
