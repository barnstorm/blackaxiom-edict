//! Bounded suffixes of the writes that can change a public answer: entity type and availability, and
//! relationship values. Each is a derived index in the transaction's State. A rollback discards the suffix,
//! a restore starts a new cursor, and forked branches cannot match by tick.
use crate::dims::DimKey;
use nexus::{EntityHooks, HookCursor, HookKey, Label, RelationHooks, RelationKey};
use std::{collections::VecDeque, sync::Arc};

/// The last `BLOCK * HISTORY` writes, by what was written.
#[derive(Clone)]
pub(crate) struct Writes<K, const BLOCK: usize, const HISTORY: usize> {
    through: HookCursor,
    blocks: Arc<VecDeque<Arc<Vec<(HookCursor, K)>>>>,
}

pub(crate) type Availability = Writes<Label, 64, 64>;
/// Longer, because a tick of decay writes every value that is moving.
pub(crate) type Relations = Writes<DimKey, 256, 256>;

impl<K, const BLOCK: usize, const HISTORY: usize> Default for Writes<K, BLOCK, HISTORY> {
    fn default() -> Self {
        Self { through: HookCursor::fresh(), blocks: Default::default() }
    }
}

impl<K: Copy + Ord, const BLOCK: usize, const HISTORY: usize> Writes<K, BLOCK, HISTORY> {
    pub(crate) fn wrote(&mut self, key: K) {
        let blocks = Arc::make_mut(&mut self.blocks);
        if blocks.back().map_or(true, |b| b.len() == BLOCK) {
            if blocks.len() == HISTORY { blocks.pop_front(); }
            blocks.push_back(Arc::new(Vec::with_capacity(BLOCK)));
        }
        Arc::make_mut(blocks.back_mut().unwrap()).push((self.through, key));
        self.through = HookCursor::fresh();
    }

    /// What was written since the cursor, each once; `None` when the suffix no longer reaches back to it.
    fn written(&self, after: Option<HookCursor>) -> Option<Vec<K>> {
        let cursor = after?;
        if cursor == self.through { return Some(Vec::new()); }
        let mut keys = Vec::new();
        for block in self.blocks.iter().rev() {
            for &(before, key) in block.iter().rev() {
                keys.push(key);
                if before == cursor {
                    keys.sort_unstable();
                    keys.dedup();
                    return Some(keys);
                }
            }
        }
        None
    }
}

impl Availability {
    pub(crate) fn since(&self, after: Option<HookCursor>) -> EntityHooks {
        let changed = self.written(after).map(|ids| ids.into_iter().map(HookKey::subject).collect());
        EntityHooks { through: self.through, changed }
    }
}

impl Relations {
    pub(crate) fn since(&self, after: Option<HookCursor>) -> RelationHooks {
        let changed = self.written(after).map(|keys| keys.into_iter().map(|(dimension, from, to)| RelationKey { dimension, from, to }).collect());
        RelationHooks { through: self.through, changed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_track_writes_across_blocks_and_divergent_transactions() {
        let mut table = Availability::default();
        let cursor = table.since(None).through;
        let mut other = table.clone();
        let a = Label::from_index(1);
        let b = Label::from_index(2);
        other.wrote(a);
        for _ in 0..64 { table.wrote(b); }
        table.wrote(a);
        assert_eq!(table.since(Some(cursor)).changed.unwrap(), [HookKey::subject(a), HookKey::subject(b)]);
        assert!(table.since(Some(other.through)).changed.is_none());
        assert!(other.since(Some(table.through)).changed.is_none());
        assert!(other.since(Some(other.through)).changed.unwrap().is_empty());
        for _ in 0..64 * 64 { table.wrote(a); }
        assert!(table.since(Some(cursor)).changed.is_none());
    }
}
