//! Evaluate two nearby matches without retokenizing or rechecking a
//! sentence. The beam contains the unchanged reading and up to three
//! verified alternatives. Each member can condition the next position.
use super::context::Context;
use super::morphology::{readings, Analysis, Features, Pos};
use super::{Budget, RussianPipeline, RussianSpellingRule, RULE_ID};
use lt_core::{AnalyzedTokenReadings as Token, Match};

const WIDTH: usize = 4;

struct Hypothesis {
    token: Token,
    rank: usize,
    score: i32,
}

pub(super) struct Beam {
    left: Vec<Hypothesis>,
    // Only the left neighbour or its head can license the right word.
    gap: usize,
}

impl Beam {
    pub fn new(
        ru: &RussianPipeline,
        tokens: &[&Token],
        i: usize,
        left: &Match,
        offset: usize,
    ) -> Option<Self> {
        let end = left.range.end.checked_sub(offset)?;
        let gap = (1..=2).find(|&d| i > d && tokens[i - d].end_pos() == end)?;
        let spelling = left.rule_id == RULE_ID;
        if spelling
            && left
                .suggestions
                .first()?
                .value
                .contains(char::is_whitespace)
        {
            return None;
        }
        if !spelling
            && !matches!(
                left.rule_id.as_str(),
                "Verb_and_PREP"
                    | "RU_VERB_CONJUGATION"
                    | "PREP_U_and_ADJ"
                    | "PREP_Nad_and_ADJ"
                    | "PREP_K_and_ADJ"
                    | "PREP_C_and_ADJ"
                    | "PREP_O_and_ADJ"
                    | "PREP_Pri_and_ADJ"
            )
        {
            return None;
        }
        let original = tokens[i - gap];
        let mut lefts = Vec::new();
        for (rank, suggestion) in left
            .suggestions
            .iter()
            .take(if spelling { 5 } else { 1 })
            .enumerate()
        {
            let value = if spelling {
                if original.start_pos + offset != left.range.start {
                    return None;
                }
                suggestion.value.as_str()
            } else {
                // Only the inflected word changes. Discard XML alternatives
                // that delete or transpose a token.
                let head = tokens[i - gap - 1];
                let Some(rest) = suggestion.value.strip_prefix(head.surface()) else {
                    continue;
                };
                rest.trim_start()
            };
            if value.is_empty() || value.contains(char::is_whitespace) {
                continue;
            }
            let tags = ru.tagger.tag_word(value);
            let mut score = -(rank as i32 * 10);
            // A common soft-stem adjective can be obscured by nearby
            // hard-stem forms before the noun has been recovered.
            if spelling
                && tags.iter().any(|r| {
                    r.stem
                        .as_deref()
                        .and_then(|w| w.strip_suffix("ний"))
                        .is_some_and(|s| original.surface().starts_with(s))
                })
            {
                score += 36;
            }
            lefts.push(Hypothesis {
                token: Token::new(tags),
                rank,
                score,
            });
        }
        lefts.sort_by_key(|h| std::cmp::Reverse(h.score));
        lefts.truncate(WIDTH - 1);
        if lefts.is_empty() {
            return None;
        }
        if gap == 2 && !readings(tokens[i - 1]).any(|r| r.pos == Pos::Adj) {
            return None;
        }
        if gap == 1
            && !lefts.iter().any(|h| {
                readings(&h.token).any(|r| matches!(r.pos, Pos::Adj | Pos::Verb) || r.is_subject())
            })
        {
            return None;
        }
        Some(Self { left: lefts, gap })
    }

    pub fn neighbor<'a>(&'a self, tokens: &[&'a Token], i: usize) -> &'a Token {
        if self.gap == 1 {
            &self.left[0].token
        } else {
            tokens[i - 1]
        }
    }

    fn context(&self, tokens: &[&Token], i: usize, left: &Token) -> Context {
        let mut window = [
            tokens[i - 2],
            tokens[i - 1],
            tokens[i],
            tokens.get(i + 1).copied().unwrap_or(tokens[0]),
        ];
        window[2 - self.gap] = left;
        Context::new(&window, 2)
    }

    pub fn rank(
        &self,
        tokens: &[&Token],
        i: usize,
        speller: &RussianSpellingRule,
        items: &mut Vec<Analysis>,
        m: &mut Match,
    ) {
        let original = tokens[i].surface();
        // Retrieve the right shortlist under the most likely left inflection.
        // Then compare the same shortlist under every remaining hypothesis.
        let preferred = self.context(tokens, i, &self.left[0].token);
        preferred.rank(speller, original, items);
        items.sort_by_key(|a| a.candidate.key());
        let mut pairs = Vec::with_capacity(WIDTH * WIDTH);
        for (prior, left) in self
            .left
            .iter()
            .map(|h| (Some(h), &h.token))
            .chain(std::iter::once((None, tokens[i - self.gap])))
        {
            let context = self.context(tokens, i, left);
            let score = prior.map_or(-80, |h| h.score);
            let index = prior.map(|h| h.rank);
            // Unknown words may stay unchanged when no repair is credible.
            pairs.push((score, index, None));
            for (n, a) in items.iter().take(WIDTH - 1).enumerate() {
                let fit = |ctx: &Context| {
                    a.readings
                        .iter()
                        .filter_map(|r| r.pos_tag.as_deref())
                        .map(|tag| ctx.grammar(Features::observed(tag, &a.candidate.value)))
                        .max()
                        .unwrap_or(0)
                };
                let adjusted = a.candidate.score - fit(&preferred) + fit(&context);
                pairs.push((score + adjusted, index, Some(n)));
            }
        }
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0));
        pairs.truncate(WIDTH);
        if let Some(&(_, first, second)) = pairs.first() {
            if let Some(n) = second {
                items[..=n].rotate_right(1);
            } else {
                items.clear();
            }
            if m.rule_id == RULE_ID {
                if let Some(n) = first {
                    m.suggestions[..=n].rotate_right(1);
                } else {
                    m.suggestions.clear();
                }
            }
        }
    }
}

impl RussianPipeline {
    pub(super) fn rank_position(
        &self,
        speller: &RussianSpellingRule,
        tokens: &[&Token],
        i: usize,
        budget: &mut Budget,
        previous: Option<&mut Match>,
        offset: usize,
    ) -> Vec<Analysis> {
        let original = tokens[i].surface();
        let beam = previous
            .as_deref()
            .and_then(|m| Beam::new(self, tokens, i, m, offset));
        let before = beam
            .as_ref()
            .map_or(tokens[i - 1], |b| b.neighbor(tokens, i));
        let lexical = speller.lexical(original, budget);
        let mut items = self.inflect(
            speller,
            original,
            lexical,
            before,
            tokens.get(i + 1).copied(),
        );
        let context = beam.as_ref().map_or_else(
            || Context::new(tokens, i),
            |b| b.context(tokens, i, &b.left[0].token),
        );
        self.widen(speller, budget, original, &context, &mut items);
        if let (Some(beam), Some(m)) = (beam, previous) {
            beam.rank(tokens, i, speller, &mut items, m);
        } else {
            context.rank(speller, original, &mut items);
            items.sort_by_key(|a| a.candidate.key());
        }
        items
    }
}

// When fixing only the noun would leave a broken governed phrase, try
// inflecting the existing modifier with that noun. This can only extend a
// spelling warning. It cannot fire on a sentence without such a warning.
impl RussianPipeline {
    pub(super) fn phrase_repair(
        &self,
        speller: &RussianSpellingRule,
        tokens: &[&Token],
        i: usize,
        items: &[Analysis],
        gap: &str,
    ) -> Option<String> {
        use super::context::agree;
        use super::morphology::{target, Case};
        use super::real::protected;
        let adj = tokens[i - 1];
        if i < 3
            || protected(adj)
            || adj.surface().starts_with(char::is_uppercase)
            || !gap.chars().all(char::is_whitespace)
            || !readings(adj).any(|a| a.pos == Pos::Adj && a.case != Case::Unknown)
            || readings(adj).any(|a| matches!(a.pos, Pos::Noun | Pos::Prep | Pos::Verb))
        {
            return None;
        }
        let cases = Context::new(tokens, i).governed_cases();
        let preferred = *cases.first()?;
        let original = tokens[i].surface();
        // Consider only close dictionary nouns. A plausible reading that
        // already agrees with the modifier vetoes changing the modifier.
        let mut best = None;
        let mut best_score = i32::MIN;
        for item in items {
            let c = &item.candidate;
            if c.literal > 2 || c.value.contains(' ') || c.value.starts_with(char::is_uppercase) {
                continue;
            }
            for r in &item.readings {
                let (Some(tag), Some(stem)) = (r.pos_tag.as_deref(), r.stem.as_deref()) else {
                    continue;
                };
                let f = Features::parse(tag);
                if f.pos != Pos::Noun || !cases.contains(&f.case) {
                    continue;
                }
                if readings(adj).any(|a| agree(a, f)) {
                    return None;
                }
                if f.case != preferred {
                    continue;
                }
                let same = original
                    .chars()
                    .zip(c.value.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                if same < 3 || same + 3 < original.chars().count() {
                    continue;
                }
                let score = (same as i32) * 12 + speller.base.dict_speller().get_frequency(stem)
                    - c.literal as i32 * 9
                    - i32::from(c.value.ends_with("ею")) * 14;
                if score > best_score {
                    best = Some((c.value.as_str(), f));
                    best_score = score;
                }
            }
        }
        let (noun, features) = best?;
        let mut forms = Vec::new();
        for r in &adj.readings {
            let Some(tag) = r
                .pos_tag
                .as_deref()
                .filter(|t| t.starts_with("ADJ:Posit:") || t.starts_with("ADJ:MPR:"))
            else {
                continue;
            };
            let Some(key) = target(tag, features) else {
                continue;
            };
            if !agree(Features::parse(&key), features) {
                continue;
            }
            let freq = speller
                .base
                .dict_speller()
                .get_frequency(r.stem.as_deref()?);
            for v in self.verified_forms(speller, r, &key) {
                if super::literal(&adj.surface().chars().collect::<Vec<_>>(), &v) > 3 {
                    continue;
                }
                let score = freq - 8 * i32::from(v.ends_with("ою") || v.ends_with("ею"));
                if !forms.contains(&(score, v.clone())) {
                    forms.push((score, v));
                }
            }
        }
        forms.sort_by_key(|a| std::cmp::Reverse(a.0));
        let (score, form) = forms.first()?;
        if forms
            .get(1)
            .is_some_and(|(next, v)| v != form && next == score)
        {
            return None;
        }
        Some(format!("{form}{gap}{noun}"))
    }
}
