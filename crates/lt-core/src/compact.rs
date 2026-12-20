//! Dense, append-only string tables for read-mostly language data. Only
//! 32-bit indices occupy hash buckets. Keys and values live in insertion
//! order, without a heap allocation or spare capacity per string.

use hashbrown::HashTable;
use rustc_hash::FxBuildHasher;
use std::hash::BuildHasher;

pub struct StringTable<V> {
    index: HashTable<u32>,
    keys: String,
    ends: Vec<u32>,
    values: Vec<V>,
}

impl<V> Default for StringTable<V> {
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl<V> StringTable<V> {
    pub fn with_capacity(n: usize) -> Self {
        let mut ends = Vec::with_capacity(n + 1);
        ends.push(0);
        Self {
            index: HashTable::with_capacity(n),
            keys: String::new(),
            ends,
            values: Vec::with_capacity(n),
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.id(key).is_some()
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.id(key).map(|i| &self.values[i as usize])
    }

    pub fn id(&self, key: &str) -> Option<u32> {
        self.index
            .find(FxBuildHasher.hash_one(key), |&i| self.key(i) == key)
            .copied()
    }

    pub fn value(&self, id: u32) -> &V {
        &self.values[id as usize]
    }

    pub fn key(&self, i: u32) -> &str {
        let i = i as usize;
        &self.keys[self.ends[i] as usize..self.ends[i + 1] as usize]
    }

    pub fn get_or_insert(&mut self, key: &str, value: V) -> &mut V {
        let id = self.intern(key, value);
        &mut self.values[id as usize]
    }

    pub fn intern(&mut self, key: &str, value: V) -> u32 {
        if let Some(id) = self.id(key) {
            return id;
        }
        let id = u32::try_from(self.values.len()).expect("too many dictionary entries");
        self.keys.push_str(key);
        self.ends
            .push(u32::try_from(self.keys.len()).expect("dictionary exceeds 4 GiB"));
        self.values.push(value);
        let ends = &self.ends;
        let keys = &self.keys;
        self.index
            .insert_unique(FxBuildHasher.hash_one(key), id, |&i| {
                let i = i as usize;
                FxBuildHasher.hash_one(&keys[ends[i] as usize..ends[i + 1] as usize])
            });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_growth_and_duplicate_keys() {
        let mut table = StringTable::default();
        let a = table.intern("", 10);
        let b = table.intern("ёж🙂", 20);
        for i in 0..10000 {
            table.intern(&i.to_string(), i);
        }
        assert_eq!(table.intern("ёж🙂", 30), b);
        assert_eq!(table.key(a), "");
        assert_eq!(table.get("ёж🙂"), Some(&20));
        assert_eq!(table.get("еж🙂"), None);
    }
}
