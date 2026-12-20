//! Enrich active grammar matches. No neighbourhood search on clean words.
//! Reject a hypothesis if any coherent reading licenses the original or
//! the inflection would require guessing between different lemmas.
use super::context::{agree, government, verb_agreement};
use super::morphology::{readings, target, Case, Features, Gender, Pos, Tense};
use super::{literal, Budget, RussianPipeline, RussianSpellingRule, MAX_LEN};
use lt_core::{AnalyzedToken, AnalyzedTokenReadings as Token, Match, Suggestion};
use lt_spell::morfologik::{uppercase_first_char, SearchBudget};
use std::sync::Arc;

const DATIVE: &str = "PREP_K_and_Noun";
const PREP_VERB: &str = "Verb_and_PREP";
const TITLE: &[&str] = &["С", "Со", "Под", "За", "Над"];

// Keep the XML pattern, including its PREP-only and verb-only exceptions
// and MayMissingYO anti-pattern. Only admit additional initial spellings as
// tentative matches. They must pass the noun check below to survive.
pub(crate) fn prepare(grammar: &mut lt_pattern::Grammar) {
    for rule in grammar
        .rules
        .iter_mut()
        .filter(|r| matches!(r.id.as_str(), PREP_VERB | DATIVE))
    {
        if let Some(first) = rule.pattern.tokens.first_mut() {
            // Like the explicit "у|при" branch, this preposition can have
            // a homograph (перёд). Require the PREP reading, title case,
            // an intransitive predicate and a verified nominal neighbour.
            if rule.id == PREP_VERB {
                first.or_group.push(lt_pattern::PatternToken {
                    text: Some("Перед".into()),
                    case_sensitive: true,
                    case_sensitive_set: true,
                    postag: Some("PREP".into()),
                    ..Default::default()
                });
            }
            for token in std::iter::once(&mut first.text)
                .chain(first.or_group.iter_mut().map(|t| &mut t.text))
            {
                if rule.id == DATIVE && token.as_deref() == Some("к|ко") {
                    *token = Some("к|ко|К|Ко".to_owned());
                } else if rule.id == PREP_VERB && token.as_deref() == Some("[а-яё]*") {
                    *token = Some(format!("[а-яё]*|{}", TITLE.join("|")));
                }
            }
        }
    }
}

pub(super) fn protected(token: &Token) -> bool {
    token.is_immunized
        || token.is_ignore_spelling
        || token.surface().chars().count() > MAX_LEN
        || (readings(token).any(|f| f.pos == Pos::Name)
            && (token.surface().starts_with(char::is_uppercase)
                || !readings(token).any(|f| f.pos == Pos::Noun)))
}

// A balanced quotation elsewhere in the sentence is harmless. Check both
// sides so that a closing quote from a previous sentence also protects
// the match. Leave ambiguous and incomplete quotations alone.
pub(super) fn quoted(text: &str, start: usize) -> bool {
    fn unbalanced(part: &str) -> bool {
        let mut angle = 0;
        let mut straight = false;
        let mut curly = false;
        for c in part.chars() {
            match c {
                '«' => angle += 1,
                '»' if angle == 0 => return true,
                '»' => angle -= 1,
                '"' => straight = !straight,
                '“' | '”' | '„' | '‟' => curly = !curly,
                _ => {}
            }
        }
        angle != 0 || straight || curly
    }
    unbalanced(&text[..start]) || unbalanced(&text[start..])
}

fn replace(m: &mut Match, value: String) {
    // XML messages may echo multiple old alternatives. Keep the original
    // explanation, but render the new list only once.
    if let (Some(start), Some(end)) = (
        m.message.find("<suggestion>"),
        m.message.rfind("</suggestion>"),
    ) {
        m.message
            .replace_range(start + "<suggestion>".len()..end, &value);
    }
    m.suggestions = vec![Suggestion {
        value,
        short_description: None,
    }];
}

fn finite(f: Features) -> bool {
    f.pos == Pos::Verb && matches!(f.tense, Tense::Present | Tense::Future | Tense::Past)
}

// Score a verified replacement against keeping the original. One licensed
// reading vetoes a correction, even when other readings conflict. Missing
// grammatical evidence alone never makes the unchanged option worse.
fn improves(original: &str, form: &str, agreement: impl Iterator<Item = bool>) -> bool {
    let keep = match agreement.max() {
        Some(true) => 40,
        Some(false) => -80,
        None => 0,
    };
    let cost = literal(&original.to_lowercase().chars().collect::<Vec<_>>(), form);
    cost != 0 && -(cost as i32 * 8) >= keep + 32
}

impl RussianSpellingRule {
    // Search the binary dictionary including known words. Cache only its
    // unranked results. Case, head word and the unchanged hypothesis vary.
    fn known_neighbors(&self, word: &str) -> Arc<[String]> {
        if let Some(hit) = self.neighbors.get(word) {
            return hit;
        }
        let mut limit = SearchBudget::new(32_000, 128, 8);
        let result: Arc<[String]> = self
            .base
            .dict_speller()
            .speller()
            .search(word, true, &mut limit)
            .into_iter()
            .take(super::ANALYZE)
            .map(|n| n.word)
            .collect();
        self.neighbors
            .insert(word.to_owned(), &result, result.len());
        result
    }
}

impl RussianPipeline {
    pub(super) fn verified_forms(
        &self,
        speller: &RussianSpellingRule,
        seed: &AnalyzedToken,
        tag: &str,
    ) -> Vec<String> {
        self.synthesizer
            .synthesize_plain(seed, tag)
            .into_iter()
            .take(6)
            .filter(|v| {
                !v.starts_with(char::is_uppercase)
                    && speller.base.allowed(v)
                    && !speller.is_misspelled(v)
                    && self
                        .tagger
                        .tag_word(v)
                        .iter()
                        .any(|r| r.stem == seed.stem && r.pos_tag.as_deref() == Some(tag))
            })
            .collect()
    }

    fn conjugate(
        &self,
        speller: &RussianSpellingRule,
        subject: &Token,
        verb: &Token,
    ) -> Option<String> {
        let mut forms = Vec::new();
        let mut lemma = None;
        for r in &verb.readings {
            let Some(tag) = r.pos_tag.as_deref() else {
                continue;
            };
            let f = Features::parse(tag);
            if !finite(f) {
                continue;
            }
            let stem = r.stem.as_deref()?;
            if lemma.replace(stem).is_some_and(|other| other != stem) {
                return None;
            }
            for s in readings(subject).filter(|r| r.is_subject()) {
                match verb_agreement(s, f) {
                    Some(true) => return None,
                    None => continue,
                    Some(false) => {}
                }
                let Some(key) = target(tag, s) else {
                    continue;
                };
                if verb_agreement(s, Features::parse(&key)) != Some(true) {
                    continue;
                }
                for v in self.verified_forms(speller, r, &key) {
                    if improves(
                        verb.surface(),
                        &v,
                        readings(verb).filter_map(|r| verb_agreement(s, r)),
                    ) && !forms.contains(&v)
                    {
                        forms.push(v);
                    }
                }
            }
        }
        // Preserve an explicit ё. Otherwise keep the dictionary's preferred
        // variant. Two genuinely different inflections are ambiguous.
        let first = forms.first()?.replace('ё', "е");
        if forms.iter().any(|v| v.replace('ё', "е") != first) {
            return None;
        }
        if verb.surface().contains('ё') {
            forms.sort_by_key(|v| !v.contains('ё'));
        }
        forms.into_iter().next()
    }

    fn agree_adjective(
        &self,
        speller: &RussianSpellingRule,
        adj: &Token,
        noun: &Token,
        prep: Option<&Token>,
    ) -> Option<String> {
        let cases = prep.map_or(&[][..], |t| government(&t.surface().to_lowercase()));
        let same_case = readings(noun).any(|n| {
            n.pos == Pos::Noun && readings(adj).any(|a| a.case == n.case && a.case != Case::Unknown)
        });
        let predicative = prep.is_some_and(|t| {
            t.readings.iter().any(|r| {
                r.pos_tag
                    .as_deref()
                    .is_some_and(|tag| tag.starts_with("ADJ:Short:"))
            })
        });
        let masculine_predicate = prep.is_some_and(|t| {
            readings(t).any(|r| {
                r.gender == Gender::Masc
                    && r.plural == Some(false)
                    && (r.pos == Pos::Verb || predicative)
            })
        });
        let intransitive = prep.filter(|t| {
            t.readings.iter().any(|r| {
                r.pos_tag
                    .as_deref()
                    .is_some_and(|tag| tag.starts_with("VB:") && tag.contains(":INTR:"))
            })
        });
        let mut forms = Vec::new();
        for r in &adj.readings {
            let Some(tag) = r.pos_tag.as_deref().filter(|t| t.starts_with("ADJ:Posit:")) else {
                continue;
            };
            let a = Features::parse(tag);
            for n in readings(noun).filter(|n| n.pos == Pos::Noun && n.case != Case::Unknown) {
                if agree(a, n)
                    // A masculine animate role noun can denote a woman.
                    || (n.animate == Some(true)
                        && n.gender == Gender::Masc
                        && a.gender == Gender::Fem
                        && n.case == Case::Nom
                        && !readings(noun).any(|r| r.animate == Some(false))
                        && !masculine_predicate)
                    // Do not fix a modifier at the cost of leaving an
                    // adjacent intransitive predicate in conflict.
                    || (n.is_subject() && intransitive.is_some_and(|t| {
                        readings(t).filter_map(|r| verb_agreement(n, r)).max() == Some(false)
                    }))
                {
                    return None;
                }
                if (!cases.is_empty() && !cases.contains(&n.case))
                    || (same_case && n.case != a.case)
                    || (predicative && n.case != Case::Nom)
                {
                    continue;
                }
                let Some(key) = target(tag, n) else {
                    continue;
                };
                if !agree(Features::parse(&key), n) {
                    continue;
                }
                for v in self.verified_forms(speller, r, &key) {
                    if improves(
                        adj.surface(),
                        &v,
                        readings(adj)
                            .filter(|r| r.pos == Pos::Adj && r.case != Case::Unknown)
                            .map(|r| agree(r, n)),
                    ) && !forms.contains(&v)
                    {
                        forms.push(v);
                    }
                }
            }
        }
        // Long and short instrumental endings are equivalent.
        if forms.iter().any(|v| v.ends_with("ей") || v.ends_with("ой")) {
            forms.retain(|v| !v.ends_with("ею") && !v.ends_with("ою"));
        }
        if forms.len() != 1 {
            return None;
        }
        forms.pop()
    }

    fn noun_case(
        &self,
        speller: &RussianSpellingRule,
        prep: &Token,
        noun: &Token,
    ) -> Option<String> {
        let cases = government(&prep.surface().to_lowercase());
        let wanted = *cases.first()?;
        let mut forms = Vec::new();
        for r in &noun.readings {
            let Some(tag) = r.pos_tag.as_deref() else {
                continue;
            };
            let f = Features::parse(tag);
            if f.pos != Pos::Noun {
                continue;
            }
            // The disambiguator can remove the common lemma precisely
            // because the observed case is wrong. Never invent a form
            // from a rarer homograph in its place.
            let dict = speller.base.dict_speller();
            let frequency = dict.get_frequency(r.stem.as_deref()?);
            if self.tagger.tag_word(noun.surface()).iter().any(|alt| {
                alt.pos_tag
                    .as_deref()
                    .is_some_and(|t| Features::parse(t).pos == Pos::Noun)
                    && alt.stem != r.stem
                    && alt
                        .stem
                        .as_deref()
                        .is_some_and(|s| dict.get_frequency(s) > frequency)
            }) || cases.contains(&f.case)
                || f.case == Case::Unknown
            {
                return None;
            }
            let key = target(
                tag,
                Features {
                    pos: Pos::Adj,
                    case: wanted,
                    ..f
                },
            )?;
            for v in self.verified_forms(speller, r, &key) {
                if improves(
                    noun.surface(),
                    &v,
                    readings(noun)
                        .filter(|r| r.pos == Pos::Noun)
                        .map(|r| cases.contains(&r.case)),
                ) && !forms.contains(&v)
                {
                    forms.push(v);
                }
            }
        }
        // Inflected forms can have both plural and singular readings. In
        // that case retain the XML suggestion unless number is unambiguous.
        let plural = readings(noun)
            .filter(|r| r.pos == Pos::Noun)
            .find_map(|r| r.plural)?;
        if readings(noun).any(|r| r.pos == Pos::Noun && r.plural != Some(plural)) {
            return None;
        }
        forms.into_iter().next()
    }

    fn nominal_neighbor(
        &self,
        speller: &RussianSpellingRule,
        prep: &Token,
        verb: &Token,
        budget: &mut Budget,
    ) -> Option<String> {
        let word = verb.surface();
        let root = word
            .strip_suffix("им")
            .or_else(|| word.strip_suffix("ем"))?;
        if root.chars().count() < 3
            || !readings(verb).any(finite)
            || (prep.surface() == "Перед"
                && !verb
                    .readings
                    .iter()
                    .any(|r| r.pos_tag.as_deref().is_some_and(|t| t.contains(":INTR:"))))
            || readings(verb).any(|r| matches!(r.pos, Pos::Noun | Pos::Adj | Pos::Name))
        {
            return None;
        }
        let wanted = *government(&prep.surface().to_lowercase()).first()?;
        if budget.expansions >= super::MAX_EXPANSIONS {
            return None;
        }
        budget.expansions += 1;
        let dict = speller.base.dict_speller().speller();
        for near in speller.known_neighbors(word).iter() {
            if !near.starts_with(root) {
                continue;
            }
            for seed in self.tagger.tag_word(near) {
                let Some(tag) = seed.pos_tag.as_deref() else {
                    continue;
                };
                let f = Features::parse(tag);
                if f.pos != Pos::Noun
                    || seed.stem.as_deref() != Some(root)
                    || f.animate != Some(false)
                    || dict.get_frequency(root) < 4
                {
                    continue;
                }
                let Some(key) = target(
                    tag,
                    Features {
                        pos: Pos::Adj,
                        case: wanted,
                        plural: Some(false),
                        ..f
                    },
                ) else {
                    continue;
                };
                for v in self.verified_forms(speller, &seed, &key) {
                    if improves(
                        word,
                        &v,
                        readings(verb)
                            .filter(|r| finite(*r) || r.pos == Pos::Noun)
                            .map(|r| r.case == wanted),
                    ) && v.starts_with(root)
                    {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    pub(super) fn grammar_repairs(
        &self,
        tokens: &[&Token],
        text: &str,
        offset: usize,
        matches: &mut Vec<Match>,
        budget: &mut Budget,
    ) {
        let mut checked = 0;
        matches.retain_mut(|m| {
            let id = m.rule_id.as_str();
            if id == "Comma_before_kak" && text[..m.range.end - offset].ends_with('?') {
                // A greeting followed by "как + nominative?" introduces
                // an independent question, not a comparison. The greeting
                // rule itself requires a comma in this construction.
                let intro = text[..m.range.start - offset].trim().to_lowercase();
                return !matches!(
                    intro.as_str(),
                    "привет"
                        | "здравствуй"
                        | "здравствуйте"
                        | "доброе утро"
                        | "добрый день"
                        | "добрый вечер"
                );
            }
            if !matches!(
                id,
                "RU_VERB_CONJUGATION"
                    | "SoglasovanieNN_Verb"
                    | "Upotreblenije_predlogov"
                    | "Unify_Adj_NN_gender"
                    | PREP_VERB
                    | DATIVE
                    | "vopreki_NN"
                    | "PREP_Pri_and_Noun"
                    | "PREP_O_and_Noun"
                    | "PREP_C_and_Noun"
                    | "PREP_POD_And_NOUN"
            ) {
                return true;
            }
            let start = m.range.start - offset;
            let end = m.range.end - offset;
            let i = tokens.partition_point(|t| t.start_pos < start || t.is_sentence_start);
            let Some(&[first, second]) = tokens.get(i..i + 2) else {
                return true;
            };
            let tentative = (id == "RU_VERB_CONJUGATION"
                && second
                    .readings
                    .first()
                    .and_then(|r| r.pos_tag.as_deref())
                    .is_some_and(|tag| tag.starts_with("PT_Short:")))
                || (id == PREP_VERB
                    && (TITLE.contains(&first.surface()) || first.surface() == "Перед"))
                || (id == DATIVE && matches!(first.surface(), "К" | "Ко"));
            let keep = !tentative;
            let Some(speller) = &self.spelling else {
                return keep;
            };
            if first.start_pos != start
                || second.end_pos() != end
                || checked >= super::MAX_WORDS
                || protected(first)
                || protected(second)
                || second.surface().starts_with(char::is_uppercase)
                || (tentative && i != 1)
            {
                return keep;
            }
            checked += 1;
            if quoted(text, start) {
                return keep;
            }
            let gap = &text[first.end_pos()..second.start_pos];
            let value = match id {
                // The XML advice to remove a redundant preposition may
                // supply an infinitive. Preserve the already inflected verb.
                "Upotreblenije_predlogov"
                    if m.suggestions.len() == 1
                        && readings(second).any(|f| f.pos == Pos::Prep)
                        && first.readings.iter().any(|r| {
                            r.stem.as_deref() == Some(&m.suggestions[0].value.to_lowercase())
                                && r.pos_tag
                                    .as_deref()
                                    .is_some_and(|tag| finite(Features::parse(tag)))
                        }) =>
                {
                    replace(m, first.surface().to_string());
                    return true;
                }
                PREP_VERB => {
                    if !tokens
                        .get(i + 2)
                        .is_some_and(|t| t.surface().starts_with(char::is_alphabetic))
                    {
                        return keep;
                    }
                    self.nominal_neighbor(speller, first, second, budget)
                }
                "RU_VERB_CONJUGATION" | "SoglasovanieNN_Verb" if m.suggestions.is_empty() => {
                    self.conjugate(speller, first, second)
                }
                "Unify_Adj_NN_gender" if m.suggestions.is_empty() => {
                    if let Some(mut adj) =
                        self.agree_adjective(speller, first, second, tokens.get(i - 1).copied())
                    {
                        if first.surface().starts_with(char::is_uppercase) {
                            adj = uppercase_first_char(&adj);
                        }
                        replace(m, format!("{adj}{gap}{}", second.surface()));
                    }
                    return true;
                }
                DATIVE | "vopreki_NN" | "PREP_Pri_and_Noun" | "PREP_O_and_Noun"
                | "PREP_C_and_Noun" | "PREP_POD_And_NOUN" => self.noun_case(speller, first, second),
                _ => None,
            };
            if let Some(word) = value {
                let new = format!("{}{gap}{word}", first.surface());
                if m.suggestions.first().is_none_or(|s| s.value != new) {
                    replace(m, new);
                }
                true
            } else {
                keep
            }
        });
    }
}
