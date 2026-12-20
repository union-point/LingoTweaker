//! Optional, read-only build cache for the zipped English models. A predicate
//! lookup reads one small hash bucket. A cache miss always compares the full
//! UTF-8 label. The original doubles, vote order and duplicates are preserved.
//! The ordinary model reader remains available for other packs and builds.
use super::{GenericModel, ModelFile};
use lt_core::Result;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

const MODELS: [(&str, &str); 3] = [
    ("en-token.bin", "token.model"),
    ("en-pos-maxent.bin", "pos.model"),
    ("en-chunker.bin", "chunker.model"),
];

fn hash(key: &str) -> usize {
    // Stable across build host and target.
    key.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    }) as usize
}

fn encode(model: &GenericModel) -> (Vec<u32>, Vec<u8>) {
    let n = model.starts.len() - 1;
    let mut buckets = vec![Vec::new(); (n / 4).next_power_of_two()];
    // A small negative filter avoids I/O on absent features. The low
    // bits address the bucket, so use the high bits for its bit mask.
    let mut bytes = vec![0u8; 4 * buckets.len()];
    for id in 0..n {
        let label = model.pred_index.key(id as u32);
        let h = hash(label);
        let slot = h & (buckets.len() - 1);
        bytes[slot * 4 + (h >> 30)] |= 1 << ((h >> 27) & 7);
        buckets[slot].push(id);
    }
    let mut offsets = Vec::with_capacity(buckets.len() + 1);
    for bucket in buckets {
        offsets.push(bytes.len() as u32);
        for id in bucket {
            let label = model.pred_index.key(id as u32);
            let range = model.starts[id] as usize..model.starts[id + 1] as usize;
            bytes.extend_from_slice(&(label.len() as u16).to_le_bytes());
            bytes.extend_from_slice(&(range.len() as u16).to_le_bytes());
            bytes.extend_from_slice(label.as_bytes());
            for i in range {
                bytes.extend_from_slice(&(model.outcomes[i] as u16).to_le_bytes());
                bytes.extend_from_slice(&model.weights[i].to_le_bytes());
            }
        }
    }
    offsets.push(bytes.len() as u32);
    (offsets, bytes)
}

/// Generate an optional native build artifact. The manifest contains the
/// source and artifact digests, labels and bucket offsets.
pub fn build(dir: &Path, out: &Path) -> Option<Vec<u8>> {
    let mut manifest = Vec::new();
    for (file, entry) in MODELS {
        let path = dir.join(file);
        let source = lt_data::fs::read(&path).ok()?;
        let zip = ModelFile::load(&path).ok()?;
        let model = GenericModel::read(zip.entries.get(entry)?).ok()?;
        if model.pred_index.len() + 1 != model.starts.len()
            || model.outcome_labels.len() > u16::MAX as usize
            || model.starts.windows(2).any(|r| r[1] - r[0] > 65535)
            || (0..model.pred_index.len()).any(|id| model.pred_index.key(id as u32).len() > 65535)
        {
            return None;
        }
        let (offsets, bytes) = encode(&model);
        if offsets.len() > (1 << 18) + 1 || offsets.windows(2).any(|w| w[1] - w[0] > 16384) {
            return None;
        }
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        let original: [u8; 32] = Sha256::digest(&source).into();
        let target = out.join(entry);
        let tmp = target.with_extension("tmp");
        std::fs::write(&tmp, bytes).ok()?;
        std::fs::rename(tmp, target).ok()?;
        manifest.push((original, digest, model.outcome_labels, offsets));
    }
    serde_json::to_vec(&manifest).ok()
}

type Entry = ([u8; 32], [u8; 32], Vec<String>, Vec<u32>);

/// Two ways per set avoid thrashing between colliding buckets on long-running
/// servers. Predicate IDs encode bucket and record position so an eviction
/// between feature generation and evaluation cannot invalidate an ID.
struct Page {
    number: usize,
    data: Vec<u8>,
}

pub(super) struct Index {
    offsets: Vec<u32>,
    masks: Vec<u8>,
    source: PathBuf,
    entry: &'static str,
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    file: Mutex<File>,
    // Independent locks let concurrent readers work on unrelated buckets.
    pages: Vec<Mutex<[Page; 2]>>,
    restored: OnceLock<Vec<u8>>,
}

impl Index {
    fn open(
        path: &Path,
        digest: &[u8; 32],
        offsets: Vec<u32>,
        source: PathBuf,
        entry: &'static str,
    ) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let mut actual = Sha256::new();
        std::io::copy(&mut file, &mut actual).ok()?;
        if actual.finalize()[..] != *digest {
            return None;
        }
        let n = offsets.len().checked_sub(1)?;
        if !n.is_power_of_two()
            || offsets[0] as usize != 4 * n
            || !offsets.is_sorted()
            || u64::from(offsets[n]) != file.metadata().ok()?.len()
        {
            return None;
        }
        let mut masks = vec![0; n * 4];
        file.rewind().ok()?;
        file.read_exact(&mut masks).ok()?;
        let pages = (0..512)
            .map(|_| {
                Mutex::new(std::array::from_fn(|_| Page {
                    number: usize::MAX,
                    data: Vec::new(),
                }))
            })
            .collect();
        Some(Self {
            offsets,
            masks,
            source,
            entry,
            #[cfg(unix)]
            file,
            #[cfg(not(unix))]
            file: Mutex::new(file),
            pages,
            restored: OnceLock::new(),
        })
    }

    fn page(&self, bucket: usize) -> MutexGuard<'_, [Page; 2]> {
        let mut set = self.pages[bucket % self.pages.len()].lock().unwrap();
        if set[0].number == bucket {
            return set;
        }
        set.swap(0, 1);
        let page = &mut set[0];
        if page.number != bucket {
            let start = self.offsets[bucket];
            let end = self.offsets[bucket + 1];
            let len = (end - start) as usize;
            if page.data.capacity() < len {
                page.data.clear();
                page.data.reserve_exact(len);
            }
            page.data.resize(len, 0);
            if self.restored.get().is_none() {
                #[cfg(unix)]
                let read = {
                    use std::os::unix::fs::FileExt;
                    self.file.read_exact_at(&mut page.data, u64::from(start))
                };
                #[cfg(not(unix))]
                let read = {
                    let mut file = self.file.lock().unwrap();
                    file.seek(std::io::SeekFrom::Start(u64::from(start)))
                        .and_then(|_| file.read_exact(&mut page.data))
                };
                if read.is_err() {
                    // The build cache is disposable. Reconstruct its stable
                    // offsets from the source if the open file fails.
                    self.restored.get_or_init(|| {
                        let zip =
                            ModelFile::load(&self.source).expect("lost model and build cache");
                        let model =
                            GenericModel::read(&zip.entries[self.entry]).expect("validated model");
                        let (offsets, data) = encode(&model);
                        assert_eq!(self.offsets, offsets, "model changed during use");
                        data
                    });
                }
            }
            if let Some(restored) = self.restored.get() {
                page.data
                    .copy_from_slice(&restored[start as usize..end as usize]);
            }
            page.number = bucket;
        }
        set
    }

    pub(super) fn id(&self, label: &str) -> Option<u32> {
        let h = hash(label);
        let bucket = h & (self.offsets.len() - 2);
        if self.masks[bucket * 4 + (h >> 30)] & (1 << ((h >> 27) & 7)) == 0 {
            return None;
        }
        let page = self.page(bucket);
        let mut data = page[0].data.as_slice();
        let mut pos = 0;
        while !data.is_empty() {
            let len = u16::from_le_bytes([data[0], data[1]]) as usize;
            let count = u16::from_le_bytes([data[2], data[3]]) as usize;
            if &data[4..4 + len] == label.as_bytes() {
                return Some(((bucket as u32) << 14) | pos);
            }
            let size = 4 + len + 10 * count;
            data = &data[size..];
            pos += size as u32;
        }
        None
    }

    pub(super) fn add(&self, ids: &[u32], sums: &mut [f64]) {
        for &id in ids {
            let page = self.page((id >> 14) as usize);
            let data = &page[0].data[(id & 16383) as usize..];
            let len = u16::from_le_bytes([data[0], data[1]]) as usize;
            let count = u16::from_le_bytes([data[2], data[3]]) as usize;
            for vote in data[4 + len..][..10 * count].as_chunks::<10>().0 {
                let outcome = u16::from_le_bytes([vote[0], vote[1]]) as usize;
                sums[outcome] += f64::from_le_bytes(vote[2..].try_into().unwrap());
            }
        }
    }
}

impl crate::EnglishChunker {
    /// Use the cache only when both the source models and all three cache
    /// files match the build manifest. Missing or stale caches are optional.
    pub fn load_with_index(dir: &Path, out: &Path, manifest: &[u8]) -> Result<Self> {
        let load = || -> Option<Self> {
            if out.as_os_str().is_empty() {
                return None;
            }
            let entries: [Entry; 3] = serde_json::from_slice(manifest).ok()?;
            let mut models = Vec::new();
            for ((file, entry), (original, digest, outcome_labels, offsets)) in
                MODELS.into_iter().zip(entries)
            {
                if Sha256::digest(lt_data::fs::read(dir.join(file)).ok()?)[..] != original {
                    return None;
                }
                let index = Index::open(&out.join(entry), &digest, offsets, dir.join(file), entry)?;
                models.push(GenericModel {
                    outcome_labels,
                    index: Some(index),
                    pred_index: Default::default(),
                    starts: vec![],
                    outcomes: vec![],
                    weights: vec![],
                });
            }
            let pos = lt_data::fs::open(dir.join("en-pos-maxent.bin")).ok()?;
            let mut zip = zip::ZipArchive::new(pos).ok()?;
            let mut tags = Vec::new();
            zip.by_name("tags.tagdict")
                .ok()?
                .read_to_end(&mut tags)
                .ok()?;
            let tagdict = crate::pos::PosDictionary::read(&tags).ok()?;
            let [token_model, pos_model, chunk_model] = models.try_into().ok()?;
            Some(Self {
                token_model,
                pos_model,
                chunk_model,
                tagdict,
            })
        };
        if let Some(chunker) = load() {
            Ok(chunker)
        } else {
            Self::load(dir)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_and_ordinary_models_agree_after_eviction_and_fallback() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/en/models");
        if !lt_data::fs::exists(dir.join("en-token.bin")) {
            return;
        }
        let out = std::env::temp_dir().join(format!("lt-model-test-{}", std::process::id()));
        std::fs::create_dir(&out).unwrap();
        let manifest = build(&dir, &out).unwrap();
        let indexed = crate::EnglishChunker::load_with_index(&dir, &out, &manifest).unwrap();
        let ordinary = crate::EnglishChunker::load(&dir).unwrap();
        for (a, b) in [
            (&ordinary.token_model, &indexed.token_model),
            (&ordinary.pos_model, &indexed.pos_model),
            (&ordinary.chunk_model, &indexed.chunk_model),
        ] {
            assert_eq!(a.outcome_labels, b.outcome_labels);
            assert!(b.index.is_some());
            assert!(b.pred_id("missing🙂").is_none());
            let mut x = vec![0.; a.num_outcomes()];
            let mut y = vec![0.; b.num_outcomes()];
            let mut pairs = vec![];
            for i in (0..a.pred_index.len()).step_by(7) {
                let feature = a.pred_index.key(i as u32);
                pairs.push((a.pred_id(feature).unwrap(), b.pred_id(feature).unwrap()));
            }
            for (i, j) in pairs {
                a.eval_ids(&[0, i, i], &mut x);
                let first = b.pred_id(a.pred_index.key(0)).unwrap();
                b.eval_ids(&[first, j, j], &mut y);
                assert_eq!(x, y);
                b.prior(&mut y);
                b.vote(&[first, j], &mut y);
                b.vote(&[j], &mut y);
                GenericModel::normalize(&mut y);
                assert_eq!(x, y);
            }
        }
        #[cfg(unix)]
        {
            let model = &indexed.pos_model;
            let reference = &ordinary.pos_model;
            std::fs::write(out.join("pos.model"), b"").unwrap();
            std::thread::scope(|scope| {
                for worker in 0..4 {
                    scope.spawn(move || {
                        let mut expected = vec![0.; reference.num_outcomes()];
                        let mut actual = expected.clone();
                        for i in (worker..4096).step_by(4) {
                            let label = reference.pred_index.key(i);
                            let id = model.pred_id(label).unwrap();
                            model.eval_ids(&[id], &mut actual);
                            reference.eval_ids(&[i], &mut expected);
                            assert_eq!(expected, actual);
                        }
                    });
                }
            });
            assert!(model.index.as_ref().unwrap().restored.get().is_some());
        }
        drop(indexed);
        std::fs::write(out.join("token.model"), b"invalid index").unwrap();
        let fallback = crate::EnglishChunker::load_with_index(&dir, &out, &manifest).unwrap();
        assert!(fallback.token_model.index.is_none());
        std::fs::remove_dir_all(out).unwrap();
    }
}
