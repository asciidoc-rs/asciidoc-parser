use std::fmt;

use rpds::HashTrieMapSync;

/// A persistent (immutable, structurally-shared) map from attribute name to
/// `V`, used for the parser's document-attribute and counter tables.
///
/// The parser hands a [`ResolvedAttributes`] snapshot of these tables to every
/// piece of content it builds, and keeps mutating its own copy as the document
/// defines new attributes and counters. With a plain copy-on-write
/// `Arc<HashMap>` each such mutation, while any earlier snapshot was still
/// alive, deep-cloned the whole table — so a document defining *n* distinct
/// attributes between *n* paragraphs retained *n* tables of up to *n* entries
/// each, and memory grew quadratically (see issue #1463).
///
/// A hash array mapped trie instead shares everything but the path to the
/// changed entry: cloning is `O(1)`, and an insert or removal copies only
/// `O(log n)` nodes, so each snapshot costs a small, bounded amount on top of
/// the tables it shares.
///
/// The API mirrors the subset of `HashMap` the parser uses. Keys are hashed
/// with [`ahash`] for the same reason the parser's other tables are (see the
/// comment at the top of `parser.rs`).
///
/// [`ResolvedAttributes`]: crate::parser::ResolvedAttributes
#[derive(Clone, Eq, PartialEq)]
pub(crate) struct AttrMap<V: Clone>(HashTrieMapSync<String, V, ahash::RandomState>);

impl<V: Clone> AttrMap<V> {
    /// Creates an empty map.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Returns the value stored under `key`, if any.
    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        self.0.get(key)
    }

    /// Returns a mutable reference to the value stored under `key`, if any.
    ///
    /// Copies the trie path to `key` first, so other maps sharing structure
    /// with this one are unaffected.
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.0.get_mut(key)
    }

    /// Returns `true` if the map holds an entry for `key`.
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// Inserts `value` under `key`, replacing any previous value.
    pub(crate) fn insert(&mut self, key: String, value: V) {
        self.0.insert_mut(key, value);
    }

    /// Removes the entry for `key`, if any.
    pub(crate) fn remove(&mut self, key: &str) {
        self.0.remove_mut(key);
    }

    /// Removes every entry.
    pub(crate) fn clear(&mut self) {
        *self = Self::new();
    }

    /// Returns `true` if `self` and `other` share the same trie root, i.e. one
    /// is an unmodified clone of the other.
    #[cfg(test)]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }

    /// Iterates over the map's entries in an unspecified order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.0.iter()
    }
}

impl<V: Clone> Default for AttrMap<V> {
    fn default() -> Self {
        Self(HashTrieMapSync::new_with_hasher_and_ptr_kind(
            ahash::RandomState::default(),
        ))
    }
}

impl<V: Clone + fmt::Debug> fmt::Debug for AttrMap<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Sorted, so the output is deterministic (the trie's iteration order
        // depends on the per-process hash seed) and reads like a `HashMap`'s.
        let mut entries: Vec<_> = self.0.iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
        f.debug_map().entries(entries).finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::AttrMap;

    #[test]
    fn debug_lists_entries_sorted_by_key() {
        let mut map = AttrMap::new();
        map.insert("b".to_string(), 2);
        map.insert("c".to_string(), 3);
        map.insert("a".to_string(), 1);

        assert_eq!(format!("{map:?}"), r#"{"a": 1, "b": 2, "c": 3}"#);
        assert_eq!(format!("{:?}", AttrMap::<u8>::new()), "{}");
    }

    #[test]
    fn mutating_a_clone_leaves_the_original_intact() {
        let mut original = AttrMap::new();
        original.insert("kept".to_string(), "v".to_string());
        original.insert("changed".to_string(), "old".to_string());

        let mut clone = original.clone();
        assert!(clone.ptr_eq(&original));

        clone.insert("added".to_string(), "new".to_string());
        clone.remove("kept");
        if let Some(value) = clone.get_mut("changed") {
            *value = "new".to_string();
        }

        assert!(!clone.ptr_eq(&original));
        assert_eq!(original.get("kept").map(String::as_str), Some("v"));
        assert_eq!(original.get("changed").map(String::as_str), Some("old"));
        assert!(!original.contains_key("added"));

        assert!(!clone.contains_key("kept"));
        assert_eq!(clone.get("changed").map(String::as_str), Some("new"));
        assert_eq!(clone.get("added").map(String::as_str), Some("new"));

        clone.clear();
        assert_eq!(clone.iter().count(), 0);
        assert_eq!(original.iter().count(), 2);
    }
}
