//! A bounded suffix of entity type and availability writes. This is a
//! derived index in the transaction's State. A rollback discards the suffix,
//! a restore starts a new cursor, and forked branches cannot match by tick.
use nexus::{EntityHooks, HookCursor, HookKey, Label};
use std::{collections::VecDeque, sync::Arc};

const BLOCK: usize = 64;
const HISTORY: usize = 64;
type Writes = Vec<(HookCursor, Label)>;

#[derive(Clone)]
pub(crate) struct Availability {
    through: HookCursor,
    blocks: Arc<VecDeque<Arc<Writes>>>,
}

impl Default for Availability {
    fn default() -> Self {
        Self { through: HookCursor::fresh(), blocks: Default::default() }
    }
}

impl Availability {
    pub(crate) fn wrote(&mut self, subject: Label) {
        let blocks = Arc::make_mut(&mut self.blocks);
        if blocks.back().map_or(true, |b| b.len() == BLOCK) {
            if blocks.len() == HISTORY { blocks.pop_front(); }
            blocks.push_back(Arc::new(Vec::with_capacity(BLOCK)));
        }
        Arc::make_mut(blocks.back_mut().unwrap()).push((self.through, subject));
        self.through = HookCursor::fresh();
    }

    pub(crate) fn since(&self, after: Option<HookCursor>) -> EntityHooks {
        let changed = after.and_then(|cursor| {
            if cursor == self.through { return Some(Vec::new()); }
            let mut keys = Vec::new();
            for block in self.blocks.iter().rev() {
                for &(before, id) in block.iter().rev() {
                    keys.push(HookKey::subject(id));
                    if before == cursor {
                        keys.sort_unstable_by_key(|k| k.raw());
                        keys.dedup();
                        return Some(keys);
                    }
                }
            }
            None
        });
        EntityHooks { through: self.through, changed }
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
        for _ in 0..BLOCK { table.wrote(b); }
        table.wrote(a);
        assert_eq!(table.since(Some(cursor)).changed.unwrap(), [HookKey::subject(a), HookKey::subject(b)]);
        assert!(table.since(Some(other.through)).changed.is_none());
        assert!(other.since(Some(table.through)).changed.is_none());
        assert!(other.since(Some(other.through)).changed.unwrap().is_empty());
        for _ in 0..BLOCK * HISTORY { table.wrote(a); }
        assert!(table.since(Some(cursor)).changed.is_none());
    }
}
