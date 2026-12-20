//! Port of `AbstractDashRule` and its language subclasses: compounds from a
//! compounds file written with an en/em dash instead of a hyphen
//! (`EN_DASH_RULE`, `PT_POSAO_DASH_RULE`, `PT_PREAO_DASH_RULE`).

use std::path::Path;

use lt_core::{AnalyzedSentence, Match, Result, Suggestion, TextRange};

fn dash_spaces_re() -> &'static regex::Regex {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(" ?[–—] ?").unwrap());
    &RE
}

/// Per-language parts of `AbstractDashRule`.
pub struct DashConfig {
    pub rule_id: &'static str,
    pub description: &'static str,
    pub message: &'static str,
    pub category_id: &'static str,
    pub category_name: &'static str,
    /// `setTags(singletonList(Tag.picky))` (all current subclasses inherit it)
    pub picky: bool,
    /// `isBoundary(s)`: `true` when the single character can bound a match.
    pub boundary: fn(char) -> bool,
}

pub struct DashRule {
    // Group by the component before the first hyphen. A sentence
    // without dashes can skip this index altogether.
    max_prefix: usize,
    prefixes: lt_core::compact::StringTable<u32>,
    suffixes: Vec<(Box<str>, u32)>,
    literal: Option<aho_corasick::AhoCorasick>,
    config: DashConfig,
}

impl DashRule {
    /// `AbstractDashRule.loadCompoundFile` over `data_file` (a path relative
    /// to the data directory).
    pub fn from_data(data_dir: &Path, data_file: &str, config: DashConfig) -> Result<Self> {
        let path = data_dir.join(data_file);
        let text = lt_data::fs::read_to_string(&path).map_err(|e| {
            lt_core::CoreError::Data(format!("cannot read {}: {e}", path.display()))
        })?;
        let mut max_prefix = 0;
        let mut prefixes = lt_core::compact::StringTable::default();
        let mut suffixes = Vec::new();
        let mut literals = Vec::new();
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.ends_with('+') || line.ends_with('?') {
                continue; // non-hyphenated suggestions
            }
            let word = if line.ends_with('*') || line.ends_with('$') {
                &line[..line.len() - 1]
            } else {
                line
            };
            if let Some((first, rest)) = word.split_once('-') {
                max_prefix = max_prefix.max(first.len());
                let head = prefixes.get_or_insert(first, u32::MAX);
                suffixes.push((Box::from(rest), *head));
                *head = (suffixes.len() - 1) as u32;
            } else {
                literals.push(word);
            }
        }
        let literal = if literals.is_empty() {
            None
        } else {
            Some(
                aho_corasick::AhoCorasick::new(literals)
                    .map_err(|e| lt_core::CoreError::Data(format!("dash automaton: {e}")))?,
            )
        };
        Ok(Self {
            max_prefix,
            prefixes,
            suffixes,
            literal,
            config,
        })
    }

    pub fn rule_id(&self) -> &str {
        self.config.rule_id
    }

    /// `AbstractDashRule.match` over one sentence.
    pub fn check_sentence(&self, sentence: &AnalyzedSentence) -> Vec<Match> {
        let text = &sentence.text;
        let mut hits: Vec<(usize, usize)> = Vec::new();
        if let Some(literal) = &self.literal {
            for m in literal.find_overlapping_iter(text) {
                hits.push((m.start(), m.end()));
            }
        }
        for (start, dash) in text.match_indices(['–', '—']) {
            for sep in [dash, if dash == "–" { " – " } else { " — " }] {
                let spaced = usize::from(sep != dash);
                let Some(end) = start.checked_sub(spaced) else {
                    continue;
                };
                let Some(tail) = text.get(end..).and_then(|t| t.strip_prefix(sep)) else {
                    continue;
                };
                // Try every possible start at a language-specific boundary.
                for begin in text[..end]
                    .char_indices()
                    .rev()
                    .take_while(|&(i, _)| end - i <= self.max_prefix + 4)
                    .filter(|&(_, c)| (self.config.boundary)(c))
                    .map(|(i, c)| i + c.len_utf8())
                    .chain([0])
                {
                    if end - begin > self.max_prefix {
                        continue;
                    }
                    let Some(&head) = self.prefixes.get(&text[begin..end]) else {
                        continue;
                    };
                    let mut link = head;
                    while link != u32::MAX {
                        let (suffix, next) = &self.suffixes[link as usize];
                        let mut rest = tail;
                        // All hyphens in a compound use the same variant.
                        if suffix.split('-').enumerate().all(|(i, part)| {
                            let Some(after) = (if i == 0 {
                                Some(rest)
                            } else {
                                rest.strip_prefix(sep)
                            })
                            .and_then(|r| r.strip_prefix(part)) else {
                                return false;
                            };
                            rest = after;
                            true
                        }) {
                            hits.push((begin, text.len() - rest.len()));
                        }
                        link = *next;
                    }
                }
            }
        }
        // Java reverses the Aho-Corasick hits (ordered by end position), so
        // later matches are processed first and win the overlap check.
        hits.sort_by_key(|(begin, end)| (*end, *begin));
        hits.reverse();
        let is_boundary = |c: char| (self.config.boundary)(c);
        let mut start_positions = std::collections::HashSet::new();
        let mut matches = Vec::new();
        for (begin, end) in hits {
            if start_positions.contains(&begin) {
                continue;
            }
            if begin > 0 && !text[..begin].chars().next_back().is_some_and(is_boundary) {
                continue;
            }
            if end < text.len() && !text[end..].chars().next().is_some_and(is_boundary) {
                continue;
            }
            let covered = &text[begin..end];
            let replacement = dash_spaces_re().replace_all(covered, "-").to_string();
            let mut m = Match::new(
                self.config.rule_id,
                Option::<String>::None,
                self.config.message,
                Option::<String>::None,
                TextRange::new(sentence.offset + begin, sentence.offset + end),
                vec![Suggestion {
                    value: replacement,
                    short_description: None,
                }],
                self.config.category_id,
                self.config.category_name,
            )
            .with_metadata(self.config.description, "typographical", 0);
            if self.config.picky {
                m = m.with_picky(true);
            }
            matches.push(m);
            start_positions.insert(begin);
        }
        matches
    }
}

/// `EnglishDashRule`: `en/words/compounds.txt`, ASCII-letter boundaries.
pub fn english(data_dir: &Path) -> Result<DashRule> {
    DashRule::from_data(
        data_dir,
        "en/words/compounds.txt",
        DashConfig {
            rule_id: "EN_DASH_RULE",
            description: "Checks if hyphenated words were spelled with dashes (e.g., 'T — shirt' instead 'T-shirt').",
            message: "A dash was used instead of a hyphen.",
            category_id: "TYPOGRAPHY",
            category_name: "Typography",
            picky: true,
            boundary: |c| !c.is_ascii_alphabetic(),
        },
    )
}

/// `pl.DashRule`: `pl/words/compounds.txt`, base `DASH_RULE` id, Polish
/// messages, TYPOGRAPHY, picky, ASCII-letter boundaries.
pub fn polish(data_dir: &Path) -> Result<DashRule> {
    DashRule::from_data(
        data_dir,
        "pl/words/compounds.txt",
        DashConfig {
            rule_id: "DASH_RULE",
            description: "Sprawdza, czy wyrazy pisane z łącznikiem zapisano z myślnikami (np. „Lądek — Zdrój” zamiast „Lądek-Zdrój”).",
            message: "Błędne użycie myślnika zamiast łącznika.",
            category_id: "TYPOGRAPHY",
            category_name: "Błędy typograficzne",
            picky: true,
            boundary: |c| !c.is_ascii_alphabetic(),
        },
    )
}

/// `PostReformPortugueseDashRule` / `PreReformPortugueseDashRule`.
pub fn portuguese(data_dir: &Path, pre_reform: bool) -> Result<DashRule> {
    // chars from http://unicode.e-workers.de/portugiesisch.php
    fn pt_boundary(c: char) -> bool {
        !matches!(
            c,
            'a'..='z'
                | 'A'..='Z'
                | 'Â' | 'â' | 'Ã' | 'ã' | 'Ç' | 'ç' | 'Ê' | 'ê'
                | 'Ó' | 'ó' | 'Ô' | 'ô' | 'Õ' | 'õ' | 'Ü'
        )
    }
    DashRule::from_data(
        data_dir,
        if pre_reform {
            "pt/words/pre-reform-compounds.txt"
        } else {
            "pt/words/post-reform-compounds.txt"
        },
        DashConfig {
            rule_id: if pre_reform {
                "PT_PREAO_DASH_RULE"
            } else {
                "PT_POSAO_DASH_RULE"
            },
            description: "Travessões no lugar de hífens",
            message: "Um travessão foi utilizado em vez de um hífen.",
            category_id: "TYPOGRAPHY",
            category_name: "Typography",
            picky: true,
            boundary: pt_boundary,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence(s: &str) -> AnalyzedSentence {
        AnalyzedSentence {
            text: s.to_owned(),
            offset: 7,
            tokens: vec![],
            pre_disambig_tokens: vec![],
            pre_disambig_detached: vec![],
        }
    }

    #[test]
    fn uniform_dashes_and_language_boundaries() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        if !lt_data::fs::exists(dir.join("en/words/compounds.txt")) {
            return;
        }
        let en = english(&dir).unwrap();
        for sep in ["—", "–", " — ", " – "] {
            let word = ["air", "to", "air"].join(sep);
            let s = sentence(&format!("🙂 {word}!"));
            let found = en.check_sentence(&s);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].range, TextRange::new(12, 12 + word.len()));
            assert_eq!(found[0].suggestions[0].value, "air-to-air");
        }
        for control in ["air-to-air", "air—to–air", "chair—to—air", "air—to—airship"] {
            assert!(
                en.check_sentence(&sentence(control)).is_empty(),
                "{control}"
            );
        }
        if !lt_data::fs::exists(dir.join("ru/words/compounds.txt")) {
            return;
        }
        let ru = crate::ru::rules::dash_instance(&dir).unwrap();
        let found = ru.check_sentence(&sentence("Из дома, из — за туч."));
        assert_eq!(found[0].suggestions[0].value, "из-за");
        assert!(ru.check_sentence(&sentence("из-за туч")).is_empty());
    }
}
