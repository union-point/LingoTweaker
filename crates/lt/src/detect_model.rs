//! The bundled statistical language identifier.
//!
//! Implements [`lt_core::detect::Model`] on top of fastText's `lid.176.ftz`,
//! committed at `assets/lid.176.ftz` (see the README beside it for provenance and
//! licence). The model is embedded with `include_bytes!`, so the browser build
//! never fetches it.
//!
//! It is loaded lazily: parsing 2 M bucket vectors costs ~8 ms and memory, which
//! a caller that only ever needs the Nordum lexicon should not pay. `OnceLock`
//! means the cost is paid once per process and the 900 kB is stored once.

use std::io::Read;
use std::sync::OnceLock;

use lt_core::detect::Model;
use lt_core::Lang;

/// The model, quantised and compressed by its authors. Unmodified.
const LID_176: &[u8] = include_bytes!("../assets/lid.176.ftz");

/// Labels to ask for. The full 176 would be wasted work; the caller only ever
/// displays a handful.
const TOP_K: usize = 5;

/// Sorted UTF-8 rows from tools/detection/generate.py. A sparse index avoids
/// allocating a string and a language set for each of ~195,000 words.
struct CommonWords {
    rows: String,
    blocks: Vec<usize>,
}

impl CommonWords {
    const BLOCK: usize = 32;

    fn load() -> Option<Self> {
        let data = include_bytes!("../assets/common_words.tsv.gz");
        let mut rows = String::new();
        flate2::read::GzDecoder::new(&data[..])
            .read_to_string(&mut rows)
            .ok()?;
        let blocks = std::iter::once(0)
            .chain(rows.match_indices('\n').map(|(offset, _)| offset + 1))
            .step_by(Self::BLOCK)
            .collect();
        Some(Self { rows, blocks })
    }

    fn languages(&self, word: &str) -> Vec<Lang> {
        let end = self.blocks.partition_point(|&offset| {
            self.rows[offset..]
                .split_once('\t')
                .is_some_and(|(key, _)| key <= word)
        });
        let Some(&start) = self.blocks[..end].last() else {
            return Vec::new();
        };
        self.rows[start..]
            .lines()
            .take(Self::BLOCK)
            .filter_map(|line| line.split_once('\t'))
            .find(|(key, _)| *key == word)
            .map(|(_, codes)| {
                codes
                    .split_ascii_whitespace()
                    .filter_map(Lang::from_long_code)
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct FastTextModel(fasttext_pure_rs::FastText);

fn model() -> Option<&'static FastTextModel> {
    static MODEL: OnceLock<Option<FastTextModel>> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            fasttext_pure_rs::FastText::load_from_reader(std::io::Cursor::new(LID_176))
                .ok()
                .map(FastTextModel)
        })
        .as_ref()
}

/// The bundled model, or `None` if it could not be parsed.
///
/// A failure here is not fatal: detection still works through the lexicon, and
/// every gate in `lt_core::detect` abstains rather than guessing when this is
/// unavailable.
pub fn bundled() -> Option<&'static dyn Model> {
    model().map(|inner| inner as &dyn Model)
}

impl Model for FastTextModel {
    fn common_word_languages(&self, word: &str) -> Vec<Lang> {
        static WORDS: OnceLock<Option<CommonWords>> = OnceLock::new();
        WORDS
            .get_or_init(CommonWords::load)
            .as_ref()
            .map(|index| index.languages(word))
            .unwrap_or_default()
    }

    fn predict(&self, text: &str, k: usize) -> Vec<(String, f32)> {
        let k = k.clamp(1, TOP_K);
        self.0
            .predict(text, k, 0.0)
            .map(|predictions| {
                predictions
                    .into_iter()
                    .map(|p| {
                        let label = p.label.strip_prefix("__label__").unwrap_or(&p.label);
                        (label.to_string(), p.probability)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_words_preserve_shared_entries_and_block_boundaries() {
        let index = CommonWords::load().expect("bundled word index");
        assert_eq!(index.languages("привет"), [Lang::Ru]);
        assert_eq!(index.languages("мир"), [Lang::Ru, Lang::Uk]);
        assert!(index.languages("notawordinanylist").is_empty());
        for (i, row) in index.rows.lines().enumerate() {
            if i % CommonWords::BLOCK == 0 || i % CommonWords::BLOCK == CommonWords::BLOCK - 1 {
                let (word, codes) = row.split_once('\t').unwrap();
                let expected: Vec<_> = codes
                    .split_whitespace()
                    .map(|code| Lang::from_long_code(code).unwrap())
                    .collect();
                assert_eq!(index.languages(word), expected, "{word}");
            }
        }
    }

    #[test]
    fn the_model_loads() {
        assert!(model().is_some(), "bundled lid.176.ftz failed to parse");
    }

    #[test]
    fn predicts_a_confident_language_for_long_text() {
        let model = bundled().expect("model");
        let text = "Jag arbetar inte i dag, men jag kommer hem efter jobbet.";
        let got = model.predict(text, TOP_K);
        assert_eq!(got.first().map(|(l, _)| l.as_str()), Some("sv"));
        assert!(got.first().is_some_and(|(_, p)| *p > 0.5));
    }

    #[test]
    fn labels_have_no_prefix() {
        let model = bundled().expect("model");
        for (label, _) in model.predict("Hej och välkommen till vår butik.", TOP_K) {
            assert!(!label.starts_with("__"), "prefix left on {label}");
        }
    }
}
