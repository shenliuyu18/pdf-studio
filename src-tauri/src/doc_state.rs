use std::collections::HashMap;

pub const MAX_UNDO_STEPS: usize = 20;
pub const MAX_UNDO_BYTES: usize = 200 * 1024 * 1024;

#[derive(Debug)]
pub struct DocEntry {
    pub bytes: Vec<u8>,
    pub rev: u64,
    pub dirty: bool,
    pub original_encrypted: bool,
    pub undo: Vec<Vec<u8>>,
    pub redo: Vec<Vec<u8>>,
    pub undo_bytes: usize,
    pub redo_bytes: usize,
}

impl DocEntry {
    pub fn new(bytes: Vec<u8>, encrypted: bool) -> Self {
        Self {
            bytes,
            rev: 0,
            dirty: false,
            original_encrypted: encrypted,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            redo_bytes: 0,
        }
    }

    pub fn commit(&mut self, next: Vec<u8>) {
        let prev = std::mem::replace(&mut self.bytes, next);
        self.undo_bytes += prev.len();
        self.undo.push(prev);
        trim_stack(&mut self.undo, &mut self.undo_bytes, MAX_UNDO_STEPS, MAX_UNDO_BYTES);
        self.redo.clear();
        self.redo_bytes = 0;
        self.rev += 1;
        self.dirty = true;
    }

    pub fn undo(&mut self) -> Option<()> {
        let prev = self.undo.pop()?;
        self.undo_bytes = self.undo_bytes.saturating_sub(prev.len());
        let cur = std::mem::replace(&mut self.bytes, prev);
        self.redo_bytes += cur.len();
        self.redo.push(cur);
        self.rev += 1;
        self.dirty = true;
        Some(())
    }

    pub fn redo(&mut self) -> Option<()> {
        let next = self.redo.pop()?;
        self.redo_bytes = self.redo_bytes.saturating_sub(next.len());
        let cur = std::mem::replace(&mut self.bytes, next);
        self.undo_bytes += cur.len();
        self.undo.push(cur);
        self.rev += 1;
        self.dirty = true;
        Some(())
    }

    pub fn reset_decrypted(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
        self.undo.clear();
        self.undo_bytes = 0;
        self.redo.clear();
        self.redo_bytes = 0;
        self.rev += 1;
        self.dirty = true;
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }
}

pub fn map_bytes(docs: &HashMap<u64, DocEntry>, id: u64) -> Result<Vec<u8>, String> {
    docs.get(&id)
        .map(|e| e.bytes.clone())
        .ok_or_else(|| "document not found".to_string())
}

pub fn commit_map_bytes(docs: &mut HashMap<u64, DocEntry>, id: u64, next: Vec<u8>) -> Result<(), String> {
    let entry = docs.get_mut(&id).ok_or_else(|| "document not found".to_string())?;
    entry.commit(next);
    Ok(())
}

fn trim_stack(stack: &mut Vec<Vec<u8>>, sum: &mut usize, max_steps: usize, max_bytes: usize) {
    while stack.len() > max_steps || (*sum > max_bytes && !stack.is_empty()) {
        let removed = stack.remove(0);
        *sum = sum.saturating_sub(removed.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_undo_redo_roundtrip() {
        let mut e = DocEntry::new(b"v0".to_vec(), false);
        assert!(e.undo().is_none());
        assert!(e.redo().is_none());
        e.commit(b"v1".to_vec());
        e.commit(b"v2".to_vec());
        assert_eq!(e.rev, 2);
        assert!(e.dirty);
        assert!(e.undo().is_some());
        assert_eq!(e.bytes, b"v1");
        assert!(e.undo().is_some());
        assert_eq!(e.bytes, b"v0");
        assert!(e.undo().is_none());
        assert!(e.redo().is_some());
        assert_eq!(e.bytes, b"v1");
        assert!(e.redo().is_some());
        assert_eq!(e.bytes, b"v2");
        assert!(e.redo().is_none());
    }

    #[test]
    fn new_commit_clears_redo() {
        let mut e = DocEntry::new(b"a".to_vec(), false);
        e.commit(b"b".to_vec());
        e.undo();
        e.commit(b"c".to_vec());
        assert!(e.redo().is_none());
        assert_eq!(e.bytes, b"c");
        assert_eq!(e.undo(), Some(()));
        assert_eq!(e.bytes, b"a");
    }

    #[test]
    fn undo_steps_capped_at_max() {
        let mut e = DocEntry::new(b"v0".to_vec(), false);
        for i in 1..=30 {
            e.commit(format!("v{i}").into_bytes());
        }
        assert_eq!(e.undo.len(), MAX_UNDO_STEPS);
        let mut count = 0;
        while e.undo().is_some() {
            count += 1;
        }
        assert_eq!(count, MAX_UNDO_STEPS);
        assert_eq!(e.bytes, b"v10");
    }

    #[test]
    fn byte_budget_trims_oldest_snapshots() {
        let mut stack = vec![vec![1u8; 40], vec![2u8; 40], vec![3u8; 40]];
        let mut sum = 120usize;
        trim_stack(&mut stack, &mut sum, 10, 100);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack[0][0], 2);
        assert_eq!(sum, 80);
        trim_stack(&mut stack, &mut sum, 1, 1000);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0][0], 3);
        assert_eq!(sum, 40);
    }

    #[test]
    fn map_helpers_handle_missing_doc() {
        let mut map: HashMap<u64, DocEntry> = HashMap::new();
        assert!(map_bytes(&map, 99).is_err());
        assert!(commit_map_bytes(&mut map, 99, vec![1]).is_err());
        map.insert(1, DocEntry::new(vec![10], false));
        commit_map_bytes(&mut map, 1, vec![20]).unwrap();
        assert_eq!(map_bytes(&map, 1).unwrap(), vec![20]);
        assert!(map.get(&1).unwrap().dirty);
    }

    #[test]
    fn reset_decrypted_clears_stale_encrypted_history() {
        let mut e = DocEntry::new(vec![1, 2, 3], true);
        e.commit(vec![4, 5]);
        e.reset_decrypted(vec![9]);
        assert_eq!(e.bytes, vec![9]);
        assert_eq!(e.rev, 2);
        assert!(e.undo().is_none());
        assert!(e.original_encrypted);
    }
}
