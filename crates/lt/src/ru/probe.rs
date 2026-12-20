//! Development-only retrieval counters. Run with the JSONL export from
//! proofreader-benchmarks. Neither inputs nor suggestions are logged.
use crate::{Engine, Lang};
use lt_tagger::RussianTagger;
use serde::Deserialize;
use std::{cell::RefCell, collections::BTreeMap, io::BufRead};

#[derive(Deserialize)]
struct Trial {
    group: String,
    text: String,
    original: String,
    accepted: Vec<String>,
}

#[derive(Default)]
struct Trace {
    original: String,
    raw: Vec<String>,
    selected: Vec<String>,
    generated: Vec<String>,
    expansions: usize,
    shortlist: Vec<(String, i32, i32)>,
}
thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub(super) fn observe<'a>(word: &str, stage: &str, forms: impl Iterator<Item = &'a str>) {
    TRACE.with_borrow_mut(|trace| {
        let Some(t) = trace
            .as_mut()
            .filter(|t| t.original.to_lowercase() == word.to_lowercase())
        else {
            return;
        };
        let dest = match stage {
            "raw" => &mut t.raw,
            "selected" => &mut t.selected,
            "generated" => &mut t.generated,
            "expand" => {
                t.expansions += 1;
                return;
            }
            _ => unreachable!(),
        };
        dest.extend(forms.map(str::to_lowercase));
    })
}

pub(super) fn ranking<'a>(
    word: &str,
    candidates: impl Iterator<Item = &'a crate::correction::Candidate>,
) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace.as_mut().filter(|t| t.original == word) {
            t.shortlist = candidates
                .map(|a| (a.value.to_lowercase(), a.score, a.grammar))
                .collect();
        }
    });
}

fn lemmas(tagger: &RussianTagger, words: &[String]) -> Vec<String> {
    words
        .iter()
        .flat_map(|word| tagger.tag_word(word))
        .filter_map(|r| r.stem)
        .collect()
}

#[test]
#[ignore = "requires a benchmark export"]
fn retrieval() {
    let input = std::fs::File::open(std::env::var("LT_TRIALS").unwrap()).unwrap();
    let engine = Engine::builder(Lang::Ru).unwrap().build().unwrap();
    let tagger = &engine.pipeline.russian.as_ref().unwrap().tagger;
    let mut counts = BTreeMap::<String, [usize; 11]>::new();
    for line in std::io::BufReader::new(input).lines() {
        let trial: Trial = serde_json::from_str(&line.unwrap()).unwrap();
        TRACE.set(Some(Trace {
            original: trial.original,
            ..Trace::default()
        }));
        engine
            .pipeline
            .russian
            .as_ref()
            .unwrap()
            .spelling
            .as_ref()
            .unwrap()
            .cache
            .clear();
        engine.check(&trial.text).unwrap();
        let t = TRACE.take().unwrap();
        let targets: Vec<_> = trial.accepted.iter().map(|w| w.to_lowercase()).collect();
        let stems = lemmas(tagger, &targets);
        let exact = |forms: &[String]| forms.iter().any(|w| targets.contains(w));
        let found = |forms: &[String]| {
            exact(forms) || lemmas(tagger, forms).iter().any(|s| stems.contains(s))
        };
        let c = counts.entry(trial.group).or_default();
        c[0] += 1;
        c[1] += exact(&t.raw) as usize;
        c[2] += found(&t.raw) as usize;
        c[3] += found(&t.selected) as usize;
        c[4] += (exact(&t.raw) || exact(&t.generated)) as usize;
        c[5] += t.expansions;
        c[6] += t.raw.len();
        c[7] += (exact(&t.selected) || exact(&t.generated)) as usize;
        if let Some(n) = t.shortlist.iter().position(|(v, _, _)| targets.contains(v)) {
            c[8] += 1;
            if n > 0 {
                c[9] += 1;
                let (_, first, fit) = t.shortlist[0];
                let (_, score, grammar) = t.shortlist[n];
                // An optimistic ceiling: includes all same-evidence, near
                // ties, even if no n-gram could distinguish those forms.
                if fit >= 0
                    && grammar >= 0
                    && (fit - grammar).abs() <= 5
                    && (first - score).abs() <= 5
                {
                    c[10] += 1;
                }
            }
        }
    }
    println!("group trials raw_exact raw_lemma selected_lemma available expansions candidates selected_exact shortlist_exact below_first near_tie");
    for (group, c) in counts {
        println!("{group} {c:?}");
    }
}
