use std::fmt;

/// A strongly-typed index into a script's block list.
#[derive(Copy, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockId(usize);

impl BlockId {
    /// Constructs an ID from an index into a block list.
    #[inline]
    pub fn new(index: usize) -> Self {
        Self(index)
    }

    /// Gets the block list index corresponding to this ID.
    #[inline]
    pub fn index(&self) -> usize {
        self.0
    }

    /// Uses this ID to get a reference to an object in a slice.
    #[inline]
    pub fn get<'a, T>(&self, slice: &'a [T]) -> &'a T {
        &slice[self.index()]
    }

    /// Uses this ID to get a mutable reference to an object in a slice.
    #[inline]
    pub fn get_mut<'a, T>(&self, slice: &'a mut [T]) -> &'a mut T {
        &mut slice[self.index()]
    }
}

impl fmt::Debug for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.index())
    }
}

impl From<usize> for BlockId {
    #[inline]
    fn from(index: usize) -> Self {
        Self::new(index)
    }
}

impl From<BlockId> for usize {
    #[inline]
    fn from(id: BlockId) -> Self {
        id.index()
    }
}

/// A simple bitset of block IDs. Only supports basic operations and no iteration.
pub struct BlockIdSet {
    len: usize,
    bits: Box<[usize]>,
}

impl BlockIdSet {
    /// Constructs an empty `BlockIdSet` with room for up to `len` block IDs.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self { len, bits: vec![0; len.div_ceil(usize::BITS as usize)].into_boxed_slice() }
    }

    /// Removes all block IDs from the set.
    pub fn clear(&mut self) {
        self.bits = vec![0; self.bits.len()].into_boxed_slice();
    }

    /// Inserts a block ID into the set. Returns true if the block was newly added to the set, false
    /// if it was already present.
    ///
    /// ***Panics*** if the block ID is past the end of the set.
    pub fn insert(&mut self, id: BlockId) -> bool {
        let (index, mask) = self.index_and_mask(id);
        let old = self.bits[index];
        self.bits[index] = old | mask;
        old & mask == 0
    }

    /// Removes a block ID from the set. Returns true if the block was successfully removed from the
    /// set, false if it was not present.
    ///
    /// ***Panics*** if the block ID is past the end of the set.
    pub fn remove(&mut self, id: BlockId) -> bool {
        let (index, mask) = self.index_and_mask(id);
        let old = self.bits[index];
        self.bits[index] = old & !mask;
        old & mask != 0
    }

    /// Returns true if a block ID is in the set, false if it is not.
    ///
    /// ***Panics*** if the block ID is past the end of the set.
    #[must_use]
    pub fn contains(&self, id: BlockId) -> bool {
        let (index, mask) = self.index_and_mask(id);
        self.bits[index] & mask != 0
    }

    fn index_and_mask(&self, id: BlockId) -> (usize, usize) {
        assert!(id.index() < self.len, "Block ID {id:?} is too large");
        (id.index() / usize::BITS as usize, 1 << (id.index() % usize::BITS as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_block_id_new_index() {
        assert_eq!(BlockId::new(123).index(), 123);
    }

    #[test]
    fn test_block_id_get() {
        let mut values = [1, 2, 3];
        assert_eq!(*BlockId::new(1).get(&values), 2);
        *BlockId::new(1).get_mut(&mut values) = 4;
        assert_eq!(values[1], 4);
    }

    #[test]
    fn test_block_id_to_from_usize() {
        assert_eq!(usize::from(BlockId::new(1)), 1);
        assert_eq!(BlockId::from(1usize), BlockId::new(1));
    }

    #[test]
    fn test_compare_block_ids() {
        assert_eq!(BlockId::new(1), BlockId::new(1));
        assert_ne!(BlockId::new(0), BlockId::new(1));
        assert!(BlockId::new(0) < BlockId::new(1));
        assert!(BlockId::new(1) > BlockId::new(0));
    }

    #[test]
    fn test_block_id_set_insert_remove_contains() {
        let len = 100;
        let mut set = BlockIdSet::new(len);
        for i in 0..len {
            let id = BlockId::new(i);
            assert!(!set.contains(id), "id = {id:?}");
            assert!(set.insert(id));
            assert!(set.contains(id), "id = {id:?}");
            assert!(!set.insert(id));
            assert!(set.contains(id), "id = {id:?}");
            assert!(set.remove(id));
            assert!(!set.contains(id), "id = {id:?}");
            assert!(!set.remove(id));
            assert!(!set.contains(id), "id = {id:?}");
        }
    }

    #[test]
    fn test_block_id_set_clear() {
        let len = 100;
        let mut set = BlockIdSet::new(len);
        for i in 0..len {
            let id = BlockId::new(i);
            assert!(set.insert(id));
            assert!(set.contains(id));
        }
        set.clear();
        for i in 0..len {
            let id = BlockId::new(i);
            assert!(!set.contains(id));
        }
    }

    #[test]
    #[should_panic]
    fn test_block_id_set_add_invalid_id() {
        let mut set = BlockIdSet::new(127);
        set.insert(BlockId::new(127));
    }

    #[test]
    #[should_panic]
    fn test_block_id_set_remove_invalid_id() {
        let mut set = BlockIdSet::new(127);
        set.remove(BlockId::new(127));
    }

    #[test]
    #[should_panic]
    fn test_block_id_set_contains_invalid_id() {
        let set = BlockIdSet::new(127);
        let _ = set.contains(BlockId::new(127));
    }
}
