//! Which row of a list is selected, while rows come and go.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub id: Option<String>,
    /// Where it was last seen, for when it is gone.
    at: usize,
}

impl Selection {
    pub fn pick(&mut self, id: impl Into<String>) {
        self.id = Some(id.into());
    }

    /// Keeps the row that was selected. When that is gone, selects the one
    /// that took its place. Returns whether another row is selected now.
    pub fn follow(&mut self, rows: &[&str]) -> bool {
        let found = rows.iter().position(|row| Some(*row) == self.id.as_deref());
        if let Some(at) = found {
            self.at = at;
            return false;
        }
        self.at = self.at.min(rows.len().saturating_sub(1));
        let id = rows.get(self.at).map(|row| row.to_string());
        let moved = id != self.id;
        self.id = id;
        moved
    }

    /// Moves up or down, stopping at the ends. Returns whether it moved.
    pub fn step(&mut self, rows: &[&str], by: isize) -> bool {
        self.follow(rows);
        let to = self
            .at
            .saturating_add_signed(by)
            .min(rows.len().saturating_sub(1));
        let moved = to != self.at;
        if moved {
            self.at = to;
            self.id = Some(rows[to].to_string());
        }
        moved
    }

    pub fn at(&self) -> usize {
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, rows: &[&str]) -> Selection {
        let mut selection = Selection::default();
        selection.pick(id);
        selection.follow(rows);
        selection
    }

    #[test]
    fn starts_at_the_first_row() {
        let mut selection = Selection::default();
        assert!(selection.follow(&["a", "b"]));
        assert_eq!(selection.id.as_deref(), Some("a"));
    }

    #[test]
    fn a_new_row_does_not_move_it() {
        let mut selection = at("b", &["a", "b"]);
        assert!(!selection.follow(&["new", "a", "b"]));
        assert_eq!((selection.id.as_deref(), selection.at()), (Some("b"), 2));
    }

    #[test]
    fn the_next_row_takes_over() {
        let mut selection = at("b", &["a", "b", "c"]);
        assert!(selection.follow(&["a", "c"]));
        assert_eq!(selection.id.as_deref(), Some("c"));
        assert!(selection.follow(&["a"]));
        assert_eq!(selection.id.as_deref(), Some("a"));
        assert!(selection.follow(&[]));
        assert_eq!(selection.id, None);
        assert!(!selection.follow(&[]));
    }

    #[test]
    fn stops_at_the_ends() {
        let rows = ["a", "b"];
        let mut selection = at("a", &rows);
        assert!(!selection.step(&rows, -1));
        assert!(selection.step(&rows, 1));
        assert!(!selection.step(&rows, 1));
        assert_eq!(selection.id.as_deref(), Some("b"));
        assert!(!Selection::default().step(&[], 1));
    }
}
