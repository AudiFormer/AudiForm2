// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Snapshot-based undo history. Each entry holds the state before an
//! edit plus a label shown in the History panel. States are usually
//! `Arc`-wrapped so unchanged data is shared, not copied.

#[derive(Debug, Clone)]
pub struct History<T: Clone> {
    undo: Vec<(String, T)>,
    redo: Vec<(String, T)>,
    limit: usize,
}

impl<T: Clone> Default for History<T> {
    fn default() -> Self {
        Self::new(200)
    }
}

impl<T: Clone> History<T> {
    pub fn new(limit: usize) -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
        }
    }

    /// Records `before` as the state to return to, under `label`.
    pub fn push(&mut self, label: impl Into<String>, before: T) {
        self.undo.push((label.into(), before));
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Steps back: takes the current state, returns the earlier one.
    pub fn undo(&mut self, current: T) -> Option<T> {
        let (label, prev) = self.undo.pop()?;
        self.redo.push((label, current));
        Some(prev)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let (label, next) = self.redo.pop()?;
        self.undo.push((label, current));
        Some(next)
    }

    /// [`History::undo`] for states kept as changes: `f` gets the earlier
    /// state and gives back what redo keeps and what to return.
    pub fn undo_with<R>(&mut self, f: impl FnOnce(T) -> (T, R)) -> Option<R> {
        let (label, prev) = self.undo.pop()?;
        let (keep, out) = f(prev);
        self.redo.push((label, keep));
        Some(out)
    }

    /// [`History::redo`] likewise: `f` gets the later state and gives back
    /// what undo keeps and what to return.
    pub fn redo_with<R>(&mut self, f: impl FnOnce(T) -> (T, R)) -> Option<R> {
        let (label, next) = self.redo.pop()?;
        let (keep, out) = f(next);
        self.undo.push((label, keep));
        Some(out)
    }

    /// Every state kept, undo and redo (to weigh them).
    pub fn states(&self) -> impl Iterator<Item = &T> {
        self.undo.iter().chain(&self.redo).map(|(_, s)| s)
    }

    /// Undo steps kept.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Forgets the oldest undo step; false when there is none.
    pub fn drop_oldest(&mut self) -> bool {
        if self.undo.is_empty() {
            return false;
        }
        self.undo.remove(0);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|(l, _)| l.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|(l, _)| l.as_str())
    }
    /// Labels oldest first, for the History panel.
    pub fn labels(&self) -> impl Iterator<Item = &str> {
        self.undo.iter().map(|(l, _)| l.as_str())
    }
    /// Redo labels, the next one first, for the History panel.
    pub fn redo_labels(&self) -> impl Iterator<Item = &str> {
        self.redo.iter().rev().map(|(l, _)| l.as_str())
    }
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redo_labels_come_next_first() {
        let mut h = History::new(10);
        h.push("one", 0);
        h.push("two", 1);
        h.push("three", 2);
        let s = h.undo(3).unwrap();
        let _ = h.undo(s).unwrap();
        assert_eq!(h.labels().collect::<Vec<_>>(), vec!["one"]);
        assert_eq!(h.redo_labels().collect::<Vec<_>>(), vec!["two", "three"]);
    }

    #[test]
    fn undo_redo_walk() {
        let mut h = History::new(10);
        h.push("one", 0);
        h.push("two", 1);
        let mut state = 2;
        state = h.undo(state).unwrap();
        assert_eq!(state, 1);
        state = h.undo(state).unwrap();
        assert_eq!(state, 0);
        assert!(h.undo(state).is_none());
        state = h.redo(state).unwrap();
        assert_eq!(state, 1);
        h.push("three", state);
        assert!(!h.can_redo());
    }

    #[test]
    fn undo_with_keeps_what_it_is_given() {
        let mut h = History::new(10);
        h.push("one", 10);
        // Kept as a change: redo keeps the difference.
        let got = h.undo_with(|prev| (15 - prev, prev)).unwrap();
        assert_eq!(got, 10);
        assert_eq!(h.states().copied().collect::<Vec<_>>(), vec![5]);
        let got = h.redo_with(|d| (10, 10 + d)).unwrap();
        assert_eq!(got, 15);
        assert_eq!(h.undo_len(), 1);
        assert!(h.drop_oldest());
        assert!(!h.can_undo() && !h.drop_oldest());
    }

    #[test]
    fn limit_drops_oldest() {
        let mut h = History::new(2);
        for i in 0..5 {
            h.push(format!("{i}"), i);
        }
        assert_eq!(h.labels().collect::<Vec<_>>(), vec!["3", "4"]);
    }
}
