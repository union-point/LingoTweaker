//! Derive exact synthesis keys from one reading at a time. The vocabulary
//! follows ru/rules/grammar.xml's <unification> definitions. An absent feature
//! is unknown, never a license to borrow that feature from another reading.
use super::{literal, Candidate, RussianPipeline, RussianSpellingRule, Source};
use lt_core::{AnalyzedToken, AnalyzedTokenReadings as Token};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Pos {
    Noun,
    Adverb,
    Adj,
    Pronoun,
    Verb,
    Prep,
    Name,
    #[default]
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Case {
    Nom,
    Gen,
    Dat,
    Acc,
    Ins,
    Loc,
    #[default]
    Unknown,
}

impl Case {
    fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Nom => "Nom",
            Self::Gen => "R",
            Self::Dat => "D",
            Self::Acc => "V",
            Self::Ins => "T",
            Self::Loc => "P",
            Self::Unknown => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Gender {
    Masc,
    Fem,
    Neut,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Tense {
    Present,
    Future,
    Past,
    Infinitive,
    Imperative,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Features {
    pub pos: Pos,
    pub case: Case,
    pub gender: Gender,
    pub plural: Option<bool>,
    pub person: Option<u8>,
    pub tense: Tense,
    pub animate: Option<bool>,
}

impl Features {
    pub fn parse(tag: &str) -> Self {
        let mut parts = tag.split(':');
        let mut f = Self {
            pos: match parts.next() {
                Some("NN") => Pos::Noun,
                Some("ADV") => Pos::Adverb,
                Some("ADJ" | "Ord" | "PT") => Pos::Adj,
                Some("VB") => Pos::Verb,
                Some("PNN") => Pos::Pronoun,
                Some("PREP") => Pos::Prep,
                _ => Pos::Other,
            },
            ..Self::default()
        };
        for p in parts {
            match p {
                "Fam" | "Patr" | "Name" => {
                    f.pos = Pos::Name;
                    f.animate = Some(true);
                }
                "Anim" => f.animate = Some(true),
                "Inanim" => f.animate = Some(false),
                "Sin" => f.plural = Some(false),
                "PL" => f.plural = Some(true),
                "Masc" => f.gender = Gender::Masc,
                "Fem" => f.gender = Gender::Fem,
                "Neut" => f.gender = Gender::Neut,
                "Nom" => f.case = Case::Nom,
                "V" => f.case = Case::Acc,
                "D" => f.case = Case::Dat,
                "R" | "2R" => f.case = Case::Gen,
                "T" => f.case = Case::Ins,
                "P" | "2P" => f.case = Case::Loc,
                "Real" => f.tense = Tense::Present,
                "Fut" => f.tense = Tense::Future,
                "Past" => f.tense = Tense::Past,
                "IMP" => f.tense = Tense::Imperative,
                "INF" => f.tense = Tense::Infinitive,
                "P1" => f.person = Some(1),
                "P2" => f.person = Some(2),
                "P3" => f.person = Some(3),
                _ => {}
            }
        }
        if f.gender != Gender::Unknown && matches!(f.pos, Pos::Adj | Pos::Pronoun | Pos::Verb) {
            f.plural.get_or_insert(false);
        }
        f
    }

    pub fn observed(tag: &str, word: &str) -> Self {
        let mut f = Self::parse(tag);
        // Russian tags use the same V slot for both accusative forms.
        // In the masculine and plural, the ending tells them apart.
        if f.pos == Pos::Adj
            && f.case == Case::Acc
            && (f.gender == Gender::Masc || f.plural == Some(true))
        {
            if ["ого", "его", "ых", "их"]
                .iter()
                .any(|end| word.ends_with(end))
            {
                f.animate = Some(true);
            } else if ["ий", "ой", "ый", "ые", "ие"]
                .iter()
                .any(|end| word.ends_with(end))
            {
                f.animate = Some(false);
            }
        }
        f
    }

    fn ending(self) -> Option<&'static str> {
        Some(if self.plural? {
            "PL"
        } else {
            match self.gender {
                Gender::Masc => "Masc",
                Gender::Fem => "Fem",
                Gender::Neut => "Neut",
                Gender::Unknown => return None,
            }
        })
    }

    pub fn is_subject(self) -> bool {
        self.case == Case::Nom && matches!(self.pos, Pos::Pronoun | Pos::Noun)
    }
}

pub(super) fn readings(token: &Token) -> impl Iterator<Item = Features> + '_ {
    token.readings.iter().filter_map(|r| {
        r.pos_tag
            .as_deref()
            .map(|t| Features::observed(t, &r.token))
    })
}

// Replace only agreement slots. Preserve animacy and declension for nouns,
// transitivity, aspect and tense for verbs, adjective class for modifiers.
pub(super) fn target(tag: &str, other: Features) -> Option<String> {
    let f = Features::parse(tag);
    let (stem, _) = tag.rsplit_once(':')?;
    let base = || stem.rsplit_once(':').map(|(base, _)| base);
    match f.pos {
        Pos::Noun if other.pos == Pos::Adj && f.case != Case::Unknown && f.plural.is_some() => {
            if !other.plural? && other.gender != Gender::Unknown && other.gender != f.gender {
                return None;
            }
            Some(format!(
                "{}:{}:{}",
                base()?,
                if other.plural? { "PL" } else { "Sin" },
                other.case.label()?
            ))
        }
        Pos::Adj if other.pos == Pos::Noun && f.case != Case::Unknown => Some(format!(
            "{}:{}:{}",
            base()?,
            other.ending()?,
            other.case.label()?
        )),
        Pos::Verb if other.is_subject() => match f.tense {
            Tense::Past => Some(format!("{stem}:{}", other.ending()?)),
            Tense::Present | Tense::Future if f.person.is_some() => {
                let person = if other.pos == Pos::Noun {
                    3
                } else {
                    other.person?
                };
                Some(format!(
                    "{}:{}:P{person}",
                    base()?,
                    if other.plural? { "PL" } else { "Sin" }
                ))
            }
            _ => None,
        },
        _ => None,
    }
}

pub(super) struct Analysis {
    pub candidate: Candidate,
    pub readings: Vec<AnalyzedToken>,
}

struct Lemma<'a> {
    stem: &'a str,
    pos: Pos,
    seed: &'a AnalyzedToken,
    frequency: i32,
    prefix: usize,
    tags: Vec<String>,
}

impl RussianPipeline {
    pub(super) fn inflect(
        &self,
        speller: &RussianSpellingRule,
        original: &str,
        candidates: Vec<Candidate>,
        before: &Token,
        after: Option<&Token>,
    ) -> Vec<Analysis> {
        let word = original.to_lowercase();
        let letters: Vec<_> = word.chars().collect();
        let mut items: Vec<_> = candidates
            .into_iter()
            .map(|candidate| {
                let readings = if candidate.value.contains(' ') {
                    Vec::new()
                } else {
                    self.tagger.tag_word(&candidate.value)
                };
                Analysis {
                    candidate,
                    readings,
                }
            })
            .collect();
        let left: Vec<_> = readings(before)
            .filter(|r| r.pos == Pos::Adj || r.is_subject())
            .collect();
        let right: Vec<_> = after
            .into_iter()
            .flat_map(readings)
            .filter(|r| r.pos == Pos::Noun)
            .collect();
        if items.len() >= crate::correction::ANALYZE || (left.is_empty() && right.is_empty()) {
            return items;
        }
        let mut groups: Vec<Lemma<'_>> = Vec::new();
        for item in &items {
            for seed in &item.readings {
                let (Some(stem), Some(tag)) = (seed.stem.as_deref(), seed.pos_tag.as_deref())
                else {
                    continue;
                };
                let pos = Features::parse(tag).pos;
                if !matches!(pos, Pos::Noun | Pos::Adj | Pos::Verb)
                    || stem.starts_with(char::is_uppercase)
                {
                    continue;
                }
                let neighbors = if pos == Pos::Adj { &right } else { &left };
                for &other in neighbors {
                    let Some(key) = target(tag, other) else {
                        continue;
                    };
                    if tag == key {
                        continue;
                    }
                    let ix = groups
                        .iter()
                        .position(|g| g.stem == stem && g.pos == pos)
                        .unwrap_or_else(|| {
                            groups.push(Lemma {
                                seed,
                                stem,
                                pos,
                                frequency: speller.base.dict_speller().get_frequency(stem),
                                prefix: word
                                    .chars()
                                    .zip(stem.chars())
                                    .take_while(|(x, y)| x == y)
                                    .count(),
                                tags: vec![],
                            });
                            groups.len() - 1
                        });
                    let keys = &mut groups[ix].tags;
                    if keys.len() < 6 && !keys.contains(&key) {
                        keys.push(key);
                    }
                }
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse((g.prefix, g.frequency)));
        let mut extra = Vec::<Analysis>::new();
        'lemmas: for g in groups.into_iter().take(8) {
            let mut remaining = 6;
            for tag in g.tags {
                if remaining == 0 {
                    break;
                }
                for value in self
                    .synthesizer
                    .synthesize_plain(g.seed, &tag)
                    .into_iter()
                    .take(remaining)
                {
                    remaining -= 1;
                    if value == word
                        || value.starts_with(char::is_uppercase)
                        || items
                            .iter()
                            .chain(&extra)
                            .any(|a| a.candidate.value == value)
                    {
                        continue;
                    }
                    let cost = literal(&letters, &value);
                    if cost > 3 || !speller.base.allowed(&value) || speller.is_misspelled(&value) {
                        continue;
                    }
                    let readings = self.tagger.tag_word(&value);
                    if !readings.iter().any(|r| {
                        r.stem.as_deref() == Some(g.stem) && r.pos_tag.as_deref() == Some(&tag)
                    }) {
                        continue;
                    }
                    let freq = speller.base.dict_speller().get_frequency(&value);
                    let mut c = Candidate {
                        value,
                        source: Source::Inflected,
                        tier: 1,
                        weight: 25 - freq,
                        distance: 0,
                        literal: cost,
                        order: items.len() + extra.len(),
                        score: 0,
                        grammar: 0,
                    };
                    c.score = c.lexical_score(&letters, speller.common.contains(&c.value)) - 2;
                    extra.push(Analysis {
                        candidate: c,
                        readings,
                    });
                    if items.len() + extra.len() == crate::correction::ANALYZE {
                        break 'lemmas;
                    }
                }
            }
        }
        #[cfg(test)]
        crate::ru::probe::observe(
            original,
            "generated",
            extra.iter().map(|a| a.candidate.value.as_str()),
        );
        items.extend(extra);
        items
    }
}
