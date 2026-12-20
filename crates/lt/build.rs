//! Pre-index the large standalone English XML files. No data files are
//! installed or modified. The runtime compares the input bytes before
//! using an index, and can always read an ordinary grammar instead.
use flate2::{write::DeflateEncoder, Compression};
use lt_pattern::{matcher, Grammar};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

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
                && !pat.tokens.is_empty()
                && matcher::compile_patterns(&pat.tokens, pat.marker_start, pat.marker_end).is_ok();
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
                            let mut encoder =
                                DeflateEncoder::new(&mut exceptions, Compression::fast());
                            serde_json::to_writer(&mut encoder, patterns).unwrap();
                            encoder.finish().unwrap();
                            (start, exceptions.len())
                        }),
                )
            };
            let start = payload.len();
            let mut encoder = DeflateEncoder::new(&mut payload, Compression::fast());
            serde_json::to_writer(&mut encoder, &rule).unwrap();
            encoder.finish().unwrap();
            let info = deferred.then(|| {
                (
                    minimum,
                    pat.raw_pos,
                    hints
                        .into_iter()
                        .map(|h| (h.inflected, h.values_lower))
                        .collect::<Vec<_>>(),
                )
            });
            entries.push((start, payload.len(), info, anti));
        }
        let mut index = Sha256::digest(&bytes).to_vec();
        let mut encoder = DeflateEncoder::new(&mut index, Compression::fast());
        serde_json::to_writer(&mut encoder, &(grammar, entries)).unwrap();
        encoder.finish().unwrap();
        fs::write(out.join(format!("{name}.index")), index).unwrap();
        fs::write(out.join(format!("{name}.rules")), payload).unwrap();
        fs::write(out.join(format!("{name}.anti")), exceptions).unwrap();
    }
    println!("cargo:rustc-cfg=indexed_grammar");
}
