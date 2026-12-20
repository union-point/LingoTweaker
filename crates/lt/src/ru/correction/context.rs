//! Local Russian compatibility. All tests for a candidate refer to the same
//! reading. Alternatives on a neighbouring token are existential, not votes.
use super::morphology::{readings, Analysis, Case, Features, Gender, Pos, Tense};
use super::{RussianSpellingRule, Source};
use crate::correction::DETAILED;
use lt_core::AnalyzedTokenReadings as Token;
use Case::*;

pub(super) fn government(prep: &str) -> &'static [Case] {
    match prep {
        "для" | "из" | "изо" | "без" | "безо" | "у" | "от" | "ото" | "до" | "около" | "после"
        | "возле" | "вместо" | "вокруг" | "против" | "среди" | "ради" | "кроме" | "из-за"
        | "из-под" => &[Gen],
        "к" | "ко" | "благодаря" | "согласно" | "вопреки" | "навстречу" => {
            &[Dat]
        }
        "по" => &[Dat, Acc, Loc],
        "о" | "об" | "обо" => &[Loc, Acc],
        "при" => &[Loc],
        "в" | "во" | "на" => &[Loc, Acc],
        "над" | "надо" | "перед" | "передо" | "между" => &[Ins],
        "с" | "со" => &[Ins, Gen, Acc],
        "под" | "подо" | "за" => &[Ins, Acc],
        "про" | "через" | "сквозь" => &[Acc],
        _ => &[],
    }
}

pub(super) fn agree(a: Features, n: Features) -> bool {
    a.pos == Pos::Adj
        && n.pos == Pos::Noun
        && a.case != Unknown
        && a.case == n.case
        && a.plural == n.plural
        && a.animate.zip(n.animate).is_none_or(|(a, b)| a == b)
        && (a.plural == Some(true) || (a.gender != Gender::Unknown && a.gender == n.gender))
}

pub(super) fn verb_agreement(subject: Features, verb: Features) -> Option<bool> {
    if !subject.is_subject() || verb.pos != Pos::Verb {
        return None;
    }
    if subject.plural? != verb.plural? {
        return Some(false);
    }
    match verb.tense {
        Tense::Present | Tense::Future => Some(
            verb.person?
                == if subject.pos == Pos::Noun {
                    3
                } else {
                    subject.person?
                },
        ),
        Tense::Past if verb.plural? => Some(true),
        Tense::Past if subject.gender != Gender::Unknown => Some(subject.gender == verb.gender),
        Tense::Past if matches!(subject.person, Some(1 | 2)) => {
            Some(matches!(verb.gender, Gender::Masc | Gender::Fem))
        }
        _ => None,
    }
}

fn governed(t: &Token) -> &'static [Case] {
    if readings(t).any(|r| r.pos == Pos::Prep) {
        government(&t.surface().to_lowercase())
    } else {
        &[]
    }
}

fn takes_instrumental(stem: &str) -> bool {
    matches!(
        stem,
        "управлять"
            | "руководить"
            | "заведовать"
            | "гордиться"
            | "располагать"
            | "любоваться"
            | "владеть"
            | "наслаждаться"
            | "заниматься"
            | "стать"
    )
}

// A deverbal noun can inherit its verb's instrumental complement (e.g.
// владеть -> владение языком). Genitive remains a legitimate alternative.
fn predicate_cases(head: &Token) -> &'static [Case] {
    for r in &head.readings {
        let (Some(tag), Some(stem)) = (r.pos_tag.as_deref(), r.stem.as_deref()) else {
            continue;
        };
        if tag.starts_with("VB:") && takes_instrumental(stem) {
            return &[Ins];
        }
        if tag.starts_with("NN:") && stem.ends_with("ние") {
            for (ending, infinitive) in [("ние", "ть"), ("ение", "ять"), ("ние", "ться")]
            {
                if let Some(root) = stem.strip_suffix(ending) {
                    if takes_instrumental(&format!("{root}{infinitive}")) {
                        return &[Ins, Gen];
                    }
                }
            }
        }
    }
    &[]
}

pub(super) struct Context {
    left: Vec<Features>,
    right: Vec<Features>,
    cases: &'static [Case],
    modifier: bool,
    dependent: bool,
    verb_chunk: bool,
    after_verb: bool,
    transitive: bool,
    predicative: bool,
    prior_subject: bool,
    after_short: bool,
    quantity: bool,
}

impl Context {
    pub fn new(tokens: &[&Token], i: usize) -> Self {
        let prev = tokens[i - 1];
        let left: Vec<_> = readings(prev).collect();
        let right: Vec<_> = tokens
            .get(i + 1)
            .into_iter()
            .flat_map(|t| readings(t))
            .collect();
        let modifier = !prev
            .readings
            .iter()
            .any(|r| r.pos_tag.as_deref() == Some("PARTICLE"))
            && !left.iter().any(|r| {
                r.pos == Pos::Noun
                    && ((r.case == Nom && r.animate == Some(true)) || r.gender == Gender::Unknown)
            })
            && left.iter().any(|f| f.pos == Pos::Adj && f.case != Unknown);
        let head = tokens.get(i.wrapping_sub(2)).copied().filter(|_| modifier);
        let mut cases = governed(head.unwrap_or(prev));
        let before_prep = i.saturating_sub(if modifier { 3 } else { 2 });
        if cases == [Loc, Acc]
            && tokens[before_prep].readings.iter().any(|r| {
                matches!(
                    r.stem.as_deref(),
                    Some(
                        "пойти"
                            | "поехать"
                            | "приехать"
                            | "прийти"
                            | "направиться"
                            | "зайти"
                            | "войти"
                            | "идти"
                    )
                )
            })
        {
            cases = &[Acc, Loc];
        }
        if cases.is_empty()
            && !modifier
            && !left
                .iter()
                .any(|f| f.pos == Pos::Verb && f.person.is_some())
            && prev.readings.iter().any(|r| {
                r.pos_tag.as_deref().is_some_and(|t| {
                    t.starts_with("PT_Short:")
                        && i >= 2
                        && readings(tokens[i - 2]).any(|f| f.is_subject())
                }) || matches!(
                    r.stem.as_deref(),
                    Some(
                        "покрыться"
                            | "зарасти"
                            | "пользоваться"
                            | "стать"
                            | "являться"
                            | "казаться"
                    )
                )
            })
        {
            cases = &[Ins];
        }
        // In a chain PREP + NOUN + ADJ + ?, the preposition governs
        // the first noun. The second group is often a dependent genitive.
        let dependent = head.is_some_and(|h| {
            readings(h).any(|f| f.pos == Pos::Noun)
                && !readings(h).any(|f| matches!(f.pos, Pos::Prep | Pos::Adj | Pos::Verb))
        });
        if cases.is_empty() && head.is_some_and(|h| matches!(h.surface(), "нет" | "Нет")) {
            cases = &[Gen];
        }
        if cases.is_empty() {
            cases = predicate_cases(head.unwrap_or(prev));
        }
        Self {
            left,
            right,
            cases,
            modifier,
            dependent,
            verb_chunk: prev.chunk_tags.iter().any(|s| s.ends_with("-VP")),
            after_verb: readings(prev).any(|f| f.pos == Pos::Verb),
            quantity: matches!(
                prev.surface(),
                "много" | "мало" | "несколько" | "сколько" | "столько" | "немало"
            ),
            prior_subject: i >= 2 && readings(tokens[i - 2]).any(|s| s.is_subject()),
            after_short: prev.readings.iter().any(|r| {
                r.pos_tag
                    .as_deref()
                    .is_some_and(|t| t.starts_with("PT_Short:") || t.starts_with("ADJ:Short:"))
            }),
            predicative: prev
                .readings
                .iter()
                .any(|r| r.pos_tag.as_deref() == Some("PRDC")),
            transitive: !prev.readings.iter().any(|r| {
                r.pos_tag
                    .as_deref()
                    .is_some_and(|s| s.starts_with("VB:") && s.contains(":INTR:"))
            }) && prev.readings.iter().any(|r| {
                r.pos_tag
                    .as_deref()
                    .is_some_and(|s| s.starts_with("VB:") && s.contains(":TRANS:"))
            }),
        }
    }

    pub(super) fn governed_cases(&self) -> &'static [Case] {
        self.cases
    }

    pub(super) fn grammar(&self, f: Features) -> i32 {
        let mut score = 0;
        let noun = f.pos == Pos::Noun;
        let adj = f.pos == Pos::Adj && f.case != Unknown;
        if self.modifier {
            if noun {
                if self.left.iter().any(|&a| agree(a, f)) {
                    score += 76;
                } else if f.case != Unknown && f.plural.is_some() {
                    score -= 76;
                }
            } else if !adj || !self.right.iter().any(|&n| agree(f, n)) {
                score -= 35;
            }
        }
        if adj
            && self
                .right
                .iter()
                .any(|n| n.pos == Pos::Noun && n.case != Unknown)
        {
            score += if self.right.iter().any(|&n| agree(f, n)) {
                69
            } else {
                -67
            };
        }
        if f.pos == Pos::Adj
            && f.case == Unknown
            && f.gender != Gender::Unknown
            && self.right.iter().any(|n| {
                n.pos == Pos::Noun && n.case == Nom && n.gender == f.gender && n.plural == f.plural
            })
        {
            score += 24;
        }
        if self.quantity && noun && f.case == Gen {
            score += if f.plural == Some(true) { 64 } else { 30 };
        }
        if self.predicative && f.tense == Tense::Infinitive {
            score += 58;
        }
        if !self.predicative && !self.cases.is_empty() {
            if (noun || adj) && f.case != Unknown {
                score += if self.cases.contains(&f.case) {
                    if self.cases.first() == Some(&f.case) {
                        61
                    } else {
                        55
                    }
                } else {
                    -74
                };
            } else if matches!(f.pos, Pos::Verb) {
                score -= 55;
            }
        }
        if self.after_short
            && !self.prior_subject
            && noun
            && f.case == Nom
            && self
                .left
                .iter()
                .any(|l| l.plural == f.plural && (f.plural == Some(true) || l.gender == f.gender))
        {
            score += 30;
        }
        let next_verb = self
            .right
            .iter()
            .any(|r| matches!(r.tense, Tense::Present | Tense::Future | Tense::Past));
        if f.pos == Pos::Adverb && (self.after_verb || next_verb) {
            score += if (self.after_verb && self.prior_subject && !self.transitive)
                || (!self.prior_subject
                    && self
                        .left
                        .iter()
                        .any(|r| r.pos == Pos::Verb && r.gender == Gender::Neut))
            {
                45
            } else if next_verb {
                32
            } else {
                12
            };
        }
        if f.pos == Pos::Verb && !next_verb && !self.predicative {
            if let Some(valid) = self.left.iter().filter_map(|&s| verb_agreement(s, f)).max() {
                // A pronoun is a much stronger subject cue than an
                // ambiguous nominative/accusative noun.
                let strong = self
                    .left
                    .iter()
                    .any(|l| l.pos == Pos::Pronoun && l.is_subject());
                score += match (strong, valid) {
                    (true, true) => 55,
                    (true, false) => -62,
                    (false, true) => 26,
                    _ => -16,
                };
            }
        } else if noun && self.after_verb && !self.modifier {
            if !self.transitive
                && !self.prior_subject
                && f.case == Nom
                && self
                    .left
                    .iter()
                    .any(|&v| verb_agreement(f, v) == Some(true))
            {
                score += if self.verb_chunk { 24 } else { 16 };
            }
            if self.transitive && f.case == Acc {
                score += 25;
            }
        }
        if self.dependent && noun && self.left.iter().any(|r| r.pos == Pos::Adj && r.case == Gen) {
            score += if f.case == Gen { 42 } else { -12 };
        }
        score
    }

    pub fn rank(&self, speller: &RussianSpellingRule, original: &str, items: &mut Vec<Analysis>) {
        let word = original.to_lowercase();
        // Cheap agreement screening precedes frequency lookups and
        // stem comparisons. Only the strongest twelve get full scores.
        if items.len() > DETAILED {
            for a in &mut *items {
                a.candidate.grammar = a
                    .readings
                    .iter()
                    .filter_map(|r| r.pos_tag.as_deref())
                    .map(|t| {
                        let f = Features::observed(t, &a.candidate.value);
                        if f.pos == Pos::Noun && self.modifier {
                            if self.left.iter().any(|&l| agree(l, f)) {
                                55
                            } else {
                                -40
                            }
                        } else if self.cases.contains(&f.case)
                            || (f.pos == Pos::Adj && self.right.iter().any(|&n| agree(f, n)))
                        {
                            40
                        } else if (f.is_subject()
                            && self
                                .left
                                .iter()
                                .any(|&v| verb_agreement(f, v) == Some(true)))
                            || (f.pos == Pos::Verb
                                && self
                                    .left
                                    .iter()
                                    .any(|&l| verb_agreement(l, f) == Some(true)))
                        {
                            35
                        } else {
                            0
                        }
                    })
                    .max()
                    .unwrap_or(0);
            }
            items.sort_by_key(|a| std::cmp::Reverse(a.candidate.score + a.candidate.grammar));
            items.truncate(DETAILED);
        }
        for item in items {
            let c = &mut item.candidate;
            if matches!(c.source, Source::Repair | Source::Split) {
                continue;
            }
            c.grammar = 0;
            let mut best = None;
            for r in &item.readings {
                let (Some(stem), Some(tag)) = (r.stem.as_deref(), r.pos_tag.as_deref()) else {
                    continue;
                };
                let f = Features::observed(tag, &c.value);
                let gram = self.grammar(f);
                let mut bonus = gram;
                if f.pos == Pos::Name {
                    bonus -= 38;
                } else if matches!(f.pos, Pos::Noun | Pos::Adj | Pos::Verb) {
                    let dict = speller.base.dict_speller();
                    let mut freq = dict
                        .get_frequency(stem)
                        .clamp(0, if f.pos == Pos::Verb { 20 } else { 13 });
                    if freq == 0 && stem.contains('ё') {
                        freq = dict.get_frequency(&stem.replace('ё', "е")).clamp(0, 11);
                    }
                    let form = (c.distance * 26 + 25 - c.weight).clamp(0, 25);

                    if f.pos == Pos::Adj
                        && stem
                            .strip_suffix("ний")
                            .is_some_and(|s| word.starts_with(s))
                    {
                        bonus += 10;
                    }
                    // Unstressed о and final devoicing make the plural
                    // genitive ending -ов sound like -аф.
                    if f.pos == Pos::Noun
                        && f.case == Gen
                        && f.plural == Some(true)
                        && word
                            .strip_suffix("аф")
                            .is_some_and(|s| c.value.strip_suffix("ов") == Some(s))
                    {
                        bonus += 54;
                    }
                    if gram > 0 {
                        // Use the stronger of form and lemma evidence, never
                        // the sum of two correlated frequencies.
                        bonus += (freq * 2 - form).max(0);
                        // Favour a preserved inflectional stem. A malformed
                        // ending can require two edits even for a good lemma.
                        let common = word
                            .chars()
                            .zip(stem.chars())
                            .take_while(|(a, b)| a == b)
                            .count();
                        bonus += common.min(12) as i32 * 3;
                        if f.pos == Pos::Noun
                            && f.case == Ins
                            && word.ends_with('й')
                            && c.value.ends_with('й')
                        {
                            bonus += 14;
                        }
                        if f.pos == Pos::Adj
                            && stem.ends_with("ний")
                            && common >= stem.chars().count() - 2
                        {
                            bonus += 14;
                        }
                        if f.pos == Pos::Verb {
                            bonus += word
                                .chars()
                                .zip(c.value.chars())
                                .take_while(|(a, b)| a == b)
                                .count() as i32
                                * 5;
                        }
                        if c.literal == 2 {
                            bonus += 29;
                        }
                        if f.pos == Pos::Noun && stem.ends_with("ия") && c.value.ends_with("ею")
                        {
                            bonus -= 14;
                        }
                        if stem.strip_suffix("ия").is_some_and(|root| {
                            word.strip_prefix(root).is_some_and(|end| {
                                matches!(end, "ой" | "ый" | "ую" | "ие" | "ием" | "ые" | "ою")
                            })
                        }) {
                            bonus += 42;
                        }
                    }
                }
                if best.is_none_or(|b| bonus > b) {
                    best = Some(bonus);
                    c.grammar = gram;
                }
            }
            c.score += best.unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, Lang};
    #[test]
    fn compact_agreement_matches_grammar() {
        let Ok(data) = crate::DataDir::discover() else {
            return;
        };
        let engine = Engine::builder(Lang::Ru)
            .unwrap()
            .data_dir(data)
            .build()
            .unwrap();
        let ru = engine.pipeline.russian.as_ref().unwrap();
        let features = ["gender", "number", "case"]
            .into_iter()
            .map(|label| (label.to_owned(), vec![]))
            .collect();
        for (adj, noun) in [
            ("новой", "версии"),
            ("новой", "версией"),
            ("новом", "здании"),
            ("новый", "книга"),
            ("новые", "версии"),
            ("нового", "издания"),
        ] {
            for a in ru.tagger.tag_word(adj) {
                for n in ru.tagger.tag_word(noun) {
                    let af = Features::parse(a.pos_tag.as_deref().unwrap());
                    let nf = Features::parse(n.pos_tag.as_deref().unwrap());
                    if af.pos != Pos::Adj || nf.pos != Pos::Noun {
                        continue;
                    }
                    let mut xml = engine.pipeline.unify_config.create_unifier();
                    xml.is_unified(&a, &features, true);
                    assert_eq!(
                        agree(af, nf),
                        xml.is_unified(&n, &features, true),
                        "{a:?} {n:?}"
                    );
                }
            }
        }
    }
}
