//! Reader for Java `DataInputStream` "modified UTF-8" strings and the
//! OpenNLP `GenericModel` binary format (`opennlp.tools.ml.model.*`, the
//! `pos.model` / `chunker.model` / `token.model` entries of LT's vendored
//! 1.5-era OpenNLP models).

pub mod index;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use lt_core::compact::StringTable;
use lt_core::{CoreError, Result};

/// Sequential reader over a model entry's bytes (Java `DataInputStream`
/// semantics: big-endian ints/doubles, `readUTF` modified UTF-8).
pub struct DataReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> DataReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub fn read_int(&mut self) -> Result<i32> {
        let b: [u8; 4] = self
            .bytes
            .get(self.pos..self.pos + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| CoreError::Data("model entry truncated (int)".into()))?;
        self.pos += 4;
        Ok(i32::from_be_bytes(b))
    }

    pub fn read_double(&mut self) -> Result<f64> {
        let b: [u8; 8] = self
            .bytes
            .get(self.pos..self.pos + 8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| CoreError::Data("model entry truncated (double)".into()))?;
        self.pos += 8;
        Ok(f64::from_be_bytes(b))
    }

    /// Java `DataInputStream.readUTF`: 2-byte unsigned length prefix, then
    /// modified UTF-8 (NUL as 0xC0 0x80, supplementary chars as surrogate
    /// pairs of 3-byte CESU-8 sequences).
    pub fn read_utf(&mut self) -> Result<String> {
        let b: [u8; 2] = self
            .bytes
            .get(self.pos..self.pos + 2)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| CoreError::Data("model entry truncated (utf len)".into()))?;
        self.pos += 2;
        let len = u16::from_be_bytes(b) as usize;
        let start = self.pos;
        let end = start
            .checked_add(len)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| CoreError::Data("model entry truncated (utf)".into()))?;
        let raw = &self.bytes[start..end];
        self.pos = end;
        decode_modified_utf8(raw)
    }
}

fn decode_modified_utf8(raw: &[u8]) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        let ch = if b & 0x80 == 0 {
            i += 1;
            b as char
        } else if b & 0xE0 == 0xC0 {
            let b2 = *raw
                .get(i + 1)
                .ok_or_else(|| CoreError::Data("bad modified utf8".into()))?;
            i += 2;
            let cp = (((b & 0x1F) as u32) << 6) | ((b2 & 0x3F) as u32);
            char::from_u32(cp).unwrap_or('\u{FFFD}')
        } else if b & 0xF0 == 0xE0 {
            // 3-byte sequence; may be a surrogate half (CESU-8)
            let b2 = *raw
                .get(i + 1)
                .ok_or_else(|| CoreError::Data("bad modified utf8".into()))?;
            let b3 = *raw
                .get(i + 2)
                .ok_or_else(|| CoreError::Data("bad modified utf8".into()))?;
            i += 3;
            let cp =
                (((b & 0x0F) as u32) << 12) | (((b2 & 0x3F) as u32) << 6) | ((b3 & 0x3F) as u32);
            match char::from_u32(cp) {
                Some(c) => c,
                None => {
                    // surrogate pair: combine with the next 3-byte half
                    let b4 = *raw
                        .get(i)
                        .ok_or_else(|| CoreError::Data("bad surrogate pair".into()))?;
                    let b5 = *raw
                        .get(i + 1)
                        .ok_or_else(|| CoreError::Data("bad surrogate pair".into()))?;
                    let b6 = *raw
                        .get(i + 2)
                        .ok_or_else(|| CoreError::Data("bad surrogate pair".into()))?;
                    if (b4 & 0xF0) == 0xE0 {
                        i += 3;
                        let low = (((b4 & 0x0F) as u32) << 12)
                            | (((b5 & 0x3F) as u32) << 6)
                            | ((b6 & 0x3F) as u32);
                        let combined = 0x10000 + (((cp & 0x3FF) << 10) | (low & 0x3FF));
                        char::from_u32(combined).unwrap_or('\u{FFFD}')
                    } else {
                        '\u{FFFD}'
                    }
                }
            }
        } else {
            return Err(CoreError::Data("bad modified utf8 lead byte".into()));
        };
        out.push(ch);
    }
    Ok(out)
}

/// Reusable feature buffer resolving feature names to predicate ids: the
/// context generators build their feature strings in `buf` (one allocation,
/// reused) and never materialize a `Vec<String>` per beam candidate.
pub struct FeatureSink<'m> {
    model: &'m GenericModel,
    pub ids: Vec<u32>,
    buf: String,
}

impl<'m> FeatureSink<'m> {
    pub fn new(model: &'m GenericModel) -> Self {
        Self {
            model,
            ids: Vec::with_capacity(64),
            buf: String::with_capacity(256),
        }
    }

    /// Resolve a feature name and add it (duplicates are kept, like Java's
    /// `eval` adding a predicate's weights once per occurrence).
    pub fn push(&mut self, feature: &str) -> Result<()> {
        if let Some(id) = self.model.pred_id(feature)? {
            self.ids.push(id);
        }
        Ok(())
    }

    pub fn push2(&mut self, a: &str, b: &str) -> Result<()> {
        self.buf.clear();
        self.buf.push_str(a);
        self.buf.push_str(b);
        let id = self.model.pred_id(&self.buf)?;
        if let Some(id) = id {
            self.ids.push(id);
        }
        Ok(())
    }

    pub fn push3(&mut self, a: &str, b: &str, c: &str) -> Result<()> {
        self.buf.clear();
        self.buf.push_str(a);
        self.buf.push_str(b);
        self.buf.push_str(c);
        let id = self.model.pred_id(&self.buf)?;
        if let Some(id) = id {
            self.ids.push(id);
        }
        Ok(())
    }

    pub fn push4(&mut self, a: &str, b: &str, c: &str, d: &str) -> Result<()> {
        self.buf.clear();
        self.buf.push_str(a);
        self.buf.push_str(b);
        self.buf.push_str(c);
        self.buf.push_str(d);
        let id = self.model.pred_id(&self.buf)?;
        if let Some(id) = id {
            self.ids.push(id);
        }
        Ok(())
    }

    /// Build `a + b + c` (used for the tokenizer's character predicates,
    /// where the pieces are single chars or `&str` names).
    pub fn buf_push3(&mut self, a: &str, b: &str, c: &str) -> Result<()> {
        self.push3(a, b, c)
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.buf.clear();
    }
}

/// One predicate's parameters: the outcomes it votes for and their weights.
pub struct Context {
    pub outcomes: Vec<usize>,
    pub parameters: Vec<f64>,
}

/// `opennlp.tools.ml.maxent.GISModel` loaded from the binary format:
/// type tag "GIS", outcome labels, outcome patterns, predicate labels,
/// then the parameter matrix.
pub struct GenericModel {
    outcome_labels: Vec<String>,
    index: Option<index::Index>,
    pred_index: StringTable<u32>,
    // One range per predicate. Keep votes in file order, including repeated
    // outcomes, so floating-point accumulation is identical to GISModel.
    starts: Vec<u32>,
    outcomes: Vec<u32>,
    weights: Vec<f64>,
}

impl GenericModel {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut r = DataReader::new(bytes);
        let model_type = r.read_utf()?;
        if model_type != "GIS" {
            return Err(CoreError::Data(format!(
                "unsupported model type {model_type} (only GIS maxent models are supported)"
            )));
        }
        // correction constant / correction parameter (not used anymore)
        let _correction_constant = r.read_int()?;
        let _correction_param = r.read_double()?;

        let num_outcomes = r.read_int()? as usize;
        let mut outcome_labels = Vec::with_capacity(num_outcomes);
        for _ in 0..num_outcomes {
            outcome_labels.push(r.read_utf()?);
        }

        let num_patterns = r.read_int()? as usize;
        let mut patterns = Vec::with_capacity(num_patterns);
        let mut outcomes = Vec::new();
        let mut starts = Vec::new();
        for _ in 0..num_patterns {
            let spec = r.read_utf()?;
            let invalid = || CoreError::Data(format!("bad outcome pattern '{spec}'"));
            let mut ints = spec.split(' ');
            let count: usize = ints
                .next()
                .and_then(|n| n.parse().ok())
                .ok_or_else(invalid)?;
            let pattern = ints
                .map(|n| {
                    n.parse::<u32>()
                        .ok()
                        .filter(|&id| (id as usize) < num_outcomes)
                        .ok_or_else(invalid)
                })
                .collect::<Result<Vec<_>>>()?;
            patterns.push((count, pattern));
        }
        let num_preds = r.read_int()? as usize;
        if num_preds > bytes.len() / 2 {
            return Err(CoreError::Data("invalid predicate count".into()));
        }
        let mut pred_index = StringTable::with_capacity(num_preds);
        for i in 0..num_preds {
            let label = r.read_utf()?;
            *pred_index.get_or_insert(&label, i as u32) = i as u32;
        }

        let votes = (bytes.len() - r.pos) / 8;
        starts.reserve_exact(num_preds + 1);
        outcomes.reserve_exact(votes);
        for (count, pattern) in patterns {
            if count > num_preds - starts.len()
                || count.saturating_mul(pattern.len()) > votes - outcomes.len()
            {
                return Err(CoreError::Data("invalid parameter count".into()));
            }
            for _ in 0..count {
                starts.push(outcomes.len() as u32);
                outcomes.extend_from_slice(&pattern);
            }
        }
        if starts.len() != num_preds || outcomes.len() > u32::MAX as usize {
            return Err(CoreError::Data("invalid parameter count".into()));
        }
        starts.push(outcomes.len() as u32);
        let mut weights = Vec::with_capacity(outcomes.len());
        for _ in 0..outcomes.len() {
            weights.push(r.read_double()?);
        }
        Ok(Self {
            index: None,
            outcome_labels,
            pred_index,
            starts,
            outcomes,
            weights,
        })
    }

    pub fn num_outcomes(&self) -> usize {
        self.outcome_labels.len()
    }

    pub fn outcome(&self, index: u32) -> &str {
        &self.outcome_labels[index as usize]
    }

    /// Predicate index of a feature name (`null` when the model has none).
    pub fn pred_id(&self, feature: &str) -> Result<Option<u32>> {
        if let Some(index) = &self.index {
            return index.id(feature);
        }
        Ok(self.pred_index.get(feature).copied())
    }

    /// `GISModel.eval` with the uniform prior: log(1/numOutcomes) plus the
    /// weighted votes of all active predicates, then softmax. The prior
    /// constant cancels out but is kept for faithfulness. `sums` is filled
    /// with the normalized probabilities (len == num outcomes).
    pub fn eval_ids(&self, ids: &[u32], sums: &mut [f64]) -> Result<()> {
        self.prior(sums);
        self.vote(ids, sums)?;
        Self::normalize(sums);
        Ok(())
    }

    pub(crate) fn prior(&self, sums: &mut [f64]) {
        debug_assert_eq!(sums.len(), self.num_outcomes());
        sums.fill(-(1.0 / self.num_outcomes() as f64).ln());
    }

    pub(crate) fn vote(&self, ids: &[u32], sums: &mut [f64]) -> Result<()> {
        if let Some(index) = &self.index {
            return index.add(ids, sums);
        }
        for &pid in ids {
            let pid = pid as usize;
            let range = self.starts[pid] as usize..self.starts[pid + 1] as usize;
            for (&o, &weight) in self.outcomes[range.clone()]
                .iter()
                .zip(&self.weights[range])
            {
                sums[o as usize] += weight;
            }
        }
        Ok(())
    }

    pub(crate) fn normalize(sums: &mut [f64]) {
        let mut normal = 0.0;
        for s in sums.iter_mut() {
            *s = s.exp();
            normal += *s;
        }
        if normal != 0.0 {
            for s in sums.iter_mut() {
                *s /= normal;
            }
        }
    }

    /// `model.getBestOutcome`: first argmax.
    pub fn best_outcome(&self, probs: &[f64]) -> usize {
        let mut max = 0usize;
        for (i, &p) in probs.iter().enumerate().skip(1) {
            if p > probs[max] {
                max = i;
            }
        }
        max
    }
}

/// Read one named entry out of an OpenNLP model "zip" file.
pub struct ModelFile {
    pub entries: HashMap<String, Vec<u8>>,
}

impl ModelFile {
    pub fn load(path: &Path) -> Result<Self> {
        let file = lt_data::fs::open(path)
            .map_err(|e| CoreError::Data(format!("cannot open {}: {e}", path.display())))?;
        Self::from_reader(path, file)
    }

    fn from_reader(path: &Path, file: impl Read + std::io::Seek) -> Result<Self> {
        let mut zip = zip::ZipArchive::new(file).map_err(|e| {
            CoreError::Data(format!("{}: not an OpenNLP model: {e}", path.display()))
        })?;
        let mut entries = HashMap::new();
        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|e| CoreError::Data(format!("{}: bad zip entry: {e}", path.display())))?;
            let name = entry.name().to_string();
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut buf)
                .map_err(|e| CoreError::Data(format!("{name}: read error: {e}")))?;
            entries.insert(name, buf);
        }
        Ok(Self { entries })
    }
}
