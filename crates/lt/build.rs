//! Pre-index the large standalone English XML files. No data files are
//! installed or modified. The runtime compares the input bytes before
//! using an index, and can always read an ordinary grammar instead.
use flate2::{write::DeflateEncoder, Compression};
use lt_pattern::{matcher, Grammar};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

// Lower prevalidated patterns into sequences of shared token IDs. The
// matcher still owns OR expansion, anchors and all token semantics.
#[derive(Default)]
struct TokenPool {
    tokens: std::collections::HashMap<lt_pattern::PatternToken, u32>,
    data: Vec<u8>,
    counts: Vec<u32>,
}

impl TokenPool {
    fn write(
        &mut self,
        out: &mut Vec<u8>,
        pat: &lt_pattern::Pattern,
        compiled: Vec<matcher::CompiledPattern>,
    ) {
        let alternatives = matcher::expand_or_groups(&pat.tokens);
        assert_eq!(alternatives.len(), compiled.len());
        for (seq, program) in alternatives.into_iter().zip(compiled) {
            let header = (
                program.marker_start,
                program.marker_end,
                program.min_len,
                program.has_unification,
                program.anchor,
            );
            let bytes = serde_json::to_vec(&header).unwrap();
            out.extend(u32::try_from(bytes.len()).unwrap().to_le_bytes());
            out.extend(bytes);
            out.extend(u32::try_from(seq.len()).unwrap().to_le_bytes());
            for token in seq {
                let id = *self.tokens.entry(token).or_insert_with_key(|token| {
                    let id = u32::try_from(self.counts.len()).unwrap();
                    self.counts.push(0);
                    let mut record = serde_json::to_value(token).unwrap();
                    let defaults =
                        serde_json::to_value(lt_pattern::PatternToken::default()).unwrap();
                    record
                        .as_object_mut()
                        .unwrap()
                        .retain(|k, v| defaults.get(k) != Some(v));
                    let bytes = serde_json::to_vec(&record).unwrap();
                    self.data
                        .extend(u32::try_from(bytes.len()).unwrap().to_le_bytes());
                    self.data.extend(bytes);
                    id
                });
                self.counts[id as usize] += 1;
                out.extend(id.to_le_bytes());
            }
        }
    }
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(indexed_grammar)");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "wasm32" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Locate build artifacts relative to the binary. Do not require or
    // look up the build machine's absolute path after installation.
    let build_id = out.parent().unwrap().file_name().unwrap().to_str().unwrap();
    println!("cargo:rustc-env=LT_BUILD_ID={build_id}");
    let dir = std::path::Path::new("../../data/en/models");
    println!("cargo:rerun-if-changed={}", dir.display());
    let manifest = lt_chunk::model::index::build(dir, &out).unwrap_or_default();
    fs::write(out.join("models.index"), manifest).unwrap();
    for name in ["grammar", "style"] {
        let path = PathBuf::from(format!("../../data/en/rules/{name}.xml"));
        println!("cargo:rerun-if-changed={}", path.display());
        let Ok(bytes) = fs::read(&path) else { return };
        // An index keyed by a single digest cannot cover external entities.
        if String::from_utf8_lossy(&bytes)
            .split("<!ENTITY")
            .skip(1)
            .any(|e| e.trim_start().starts_with('%'))
        {
            return;
        }
        let Ok(mut grammar) = Grammar::load_file(&path) else {
            return;
        };
        let mut pool = TokenPool::default();
        let mut payload = Vec::new();
        let mut entries = Vec::new();
        let mut exceptions = Vec::new();
        let mut groups = std::collections::HashMap::new();
        // Estimate how selective each hint is from the grammar itself.
        // A common article or pronoun can select hundreds of rules on its
        // first occurrence. Compile those broad candidates at startup.
        let mut frequency = std::collections::HashMap::new();
        for rule in &grammar.rules {
            for hint in matcher::pattern_hints(&rule.pattern.tokens).1 {
                for v in hint.values_lower {
                    *frequency.entry(v).or_insert(0usize) += 1;
                }
            }
        }
        let defaults = serde_json::to_value(lt_pattern::RuleDef::default()).unwrap();
        for mut rule in std::mem::take(&mut grammar.rules) {
            rule.examples.clear();
            rule.source_file.clear();
            let pat = &rule.pattern;
            let (minimum, hints, _) = matcher::pattern_hints(&pat.tokens);
            // Run the ordinary compiler now to guarantee a deferred rule
            // would not contribute a failure to the engine inventory.
            let deferred = rule.default_on
                && !rule.complex_pattern
                && rule.regexp.is_none()
                && !rule.is_regexp_rule
                && rule.filter.is_none()
                && hints
                    .iter()
                    .any(|h| h.values_lower.iter().all(|v| frequency[v] < 150))
                && !pat.tokens.is_empty();
            let program = deferred
                .then(|| {
                    matcher::compile_patterns(&pat.tokens, pat.marker_start, pat.marker_end).ok()
                })
                .flatten();
            // A group can contain hundreds of shared exceptions. None of
            // these are needed until the main pattern actually matched.
            let anti = if rule.antipatterns.is_empty() {
                None
            } else {
                Some(
                    *groups
                        .entry(std::mem::take(&mut rule.antipatterns))
                        .or_insert_with_key(|patterns| {
                            let start = exceptions.len();
                            for p in patterns {
                                if let Ok(program) = matcher::compile_patterns(
                                    &p.tokens,
                                    p.marker_start,
                                    p.marker_end,
                                ) {
                                    pool.write(&mut exceptions, p, program);
                                }
                            }
                            (start, exceptions.len())
                        }),
                )
            };
            let start = payload.len();
            let info = program.map(|program| {
                pool.write(&mut payload, pat, program);
                let offset = payload.len();
                let active = rule.category_default_on
                    && !rule.tags.iter().any(|t| t == "picky")
                    && !(rule.goal_specific && !rule.tone_tags.is_empty());
                (minimum, pat.raw_pos, active, offset)
            });
            if info.is_some() {
                rule.pattern.tokens.clear();
                // Keep the message metadata separate from the binary program.
                let mut metadata = serde_json::to_value(&rule).unwrap();
                metadata
                    .as_object_mut()
                    .unwrap()
                    .retain(|k, v| defaults.get(k) != Some(v));
                serde_json::to_writer(&mut payload, &(metadata, &hints)).unwrap();
            } else {
                let mut encoder = DeflateEncoder::new(&mut payload, Compression::fast());
                serde_json::to_writer(&mut encoder, &rule).unwrap();
                encoder.finish().unwrap();
            }
            entries.push((
                start,
                payload.len(),
                info.map(|(n, raw, active, offset)| (n, raw, active, hints, offset)),
                anti,
            ));
        }
        let mut index = Sha256::digest(&bytes).to_vec();
        let mut encoder = DeflateEncoder::new(&mut index, Compression::fast());
        serde_json::to_writer(&mut encoder, &(grammar, entries)).unwrap();
        encoder.finish().unwrap();
        let mut tokens = Vec::new();
        for count in pool.counts {
            tokens.extend(count.to_le_bytes());
        }
        let mut token_data = u32::try_from(tokens.len()).unwrap().to_le_bytes().to_vec();
        token_data.extend(tokens);
        token_data.extend(pool.data);
        fs::write(out.join(format!("{name}.tokens")), token_data).unwrap();
        fs::write(out.join(format!("{name}.index")), index).unwrap();
        fs::write(out.join(format!("{name}.rules")), payload).unwrap();
        fs::write(out.join(format!("{name}.anti")), exceptions).unwrap();
    }
    println!("cargo:rustc-cfg=indexed_grammar");
}
