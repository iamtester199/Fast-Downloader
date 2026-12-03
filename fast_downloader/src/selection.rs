//! Main-list multi-selection (IDM / Explorer semantics), keyed by task id so it
//! survives list re-sorting and the 150 ms refresh.

use std::collections::HashSet;

#[derive(Debug, Default, Clone)]
pub struct Selection {
    pub ids: HashSet<String>,
    /// Last plain/ctrl-clicked row: drives the inspector and Shift ranges.
    pub anchor: Option<String>,
}

impl Selection {
    /// Left click on `index` of the currently visible rows `view`.
    pub fn press(&mut self, view: &[String], index: usize, ctrl: bool, shift: bool) {
        let Some(id) = view.get(index).cloned() else { return };
        let anchor_pos = self
            .anchor
            .as_ref()
            .and_then(|a| view.iter().position(|v| v == a));
        if shift && let Some(ap) = anchor_pos {
            let (lo, hi) = if ap <= index { (ap, index) } else { (index, ap) };
            if !ctrl {
                self.ids.clear();
            }
            self.ids.extend(view[lo..=hi].iter().cloned());
            return; // Shift keeps the anchor (Explorer behaviour).
        }
        if ctrl {
            if !self.ids.remove(&id) {
                self.ids.insert(id.clone());
            }
        } else {
            self.ids.clear();
            self.ids.insert(id.clone());
        }
        self.anchor = Some(id);
    }

    pub fn select_all(&mut self, view: &[String]) {
        self.ids.extend(view.iter().cloned());
        if self.anchor.is_none() {
            self.anchor = view.first().cloned();
        }
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    /// Rows a context-menu action applies to: the whole selection when the
    /// right-clicked row is part of it, otherwise just that row (which becomes
    /// the selection, like Explorer/IDM).
    pub fn targets_for(&mut self, clicked: &str) -> Vec<String> {
        if self.ids.contains(clicked) {
            return self.ids.iter().cloned().collect();
        }
        self.ids.clear();
        self.ids.insert(clicked.to_string());
        self.anchor = Some(clicked.to_string());
        vec![clicked.to_string()]
    }

    /// Selected ids in on-screen order.
    pub fn ordered(&self, view: &[String]) -> Vec<String> {
        view.iter().filter(|v| self.ids.contains(*v)).cloned().collect()
    }

    /// Drop ids that no longer exist anywhere.
    pub fn retain_existing(&mut self, all_ids: &HashSet<String>) {
        self.ids.retain(|id| all_ids.contains(id));
        if self.anchor.as_ref().is_some_and(|a| !all_ids.contains(a)) {
            self.anchor = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> Vec<String> {
        ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn plain_click_selects_only_that_row() {
        let mut s = Selection::default();
        s.press(&view(), 1, false, false);
        s.press(&view(), 3, false, false);
        assert_eq!(s.ordered(&view()), vec!["d"]);
        assert_eq!(s.anchor.as_deref(), Some("d"));
    }

    #[test]
    fn ctrl_toggles_and_shift_extends_from_anchor() {
        let mut s = Selection::default();
        s.press(&view(), 0, false, false);
        s.press(&view(), 2, true, false);
        assert_eq!(s.ordered(&view()), vec!["a", "c"]);
        s.press(&view(), 0, true, false);
        assert_eq!(s.ordered(&view()), vec!["c"]);
        // Shift from anchor "a" (last ctrl-click) to "d" → a..d, replacing the rest.
        s.press(&view(), 3, false, true);
        assert_eq!(s.ordered(&view()), vec!["a", "b", "c", "d"]);
        // Ctrl+Shift adds the range to the existing selection.
        s.press(&view(), 4, true, false);
        s.press(&view(), 4, false, false);
        s.press(&view(), 1, true, true);
        assert_eq!(s.ordered(&view()), vec!["b", "c", "d", "e"]);
    }

    #[test]
    fn shift_upwards_and_out_of_range_index() {
        let mut s = Selection::default();
        s.press(&view(), 4, false, false);
        s.press(&view(), 2, false, true);
        assert_eq!(s.ordered(&view()), vec!["c", "d", "e"]);
        s.press(&view(), 99, false, false);
        assert_eq!(s.ordered(&view()), vec!["c", "d", "e"], "bad index is ignored");
    }

    #[test]
    fn select_all_and_clear() {
        let mut s = Selection::default();
        s.press(&view(), 1, false, false);
        s.press(&view(), 1, true, false);
        assert!(s.ordered(&view()).is_empty(), "ctrl-deselected row is not a target");
        s.select_all(&view());
        assert_eq!(s.ordered(&view()).len(), 5);
        s.clear();
        assert!(s.ordered(&view()).is_empty());
        assert!(s.anchor.is_none());
    }

    #[test]
    fn context_targets_follow_explorer_rules() {
        let mut s = Selection::default();
        s.press(&view(), 0, false, false);
        s.press(&view(), 1, true, false);
        let mut t = s.targets_for("b");
        t.sort();
        assert_eq!(t, vec!["a", "b"], "right-click inside selection → whole selection");
        assert_eq!(s.targets_for("e"), vec!["e"], "outside → just that row");
        assert_eq!(s.ordered(&view()), vec!["e"]);
        assert_eq!(s.anchor.as_deref(), Some("e"));
    }

    #[test]
    fn retain_drops_deleted_ids() {
        let mut s = Selection::default();
        s.select_all(&view());
        s.anchor = Some("e".into());
        let alive: HashSet<String> = ["a", "c"].iter().map(|s| s.to_string()).collect();
        s.retain_existing(&alive);
        assert_eq!(s.ordered(&view()), vec!["a", "c"]);
        assert!(s.anchor.is_none());
    }
}
