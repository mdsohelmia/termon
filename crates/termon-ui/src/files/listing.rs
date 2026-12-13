//! What a file pane shows, independent of where the files are: sorting,
//! hidden files, the selection and type-to-jump. Both the "This Mac" and the
//! server pane use it, so they behave alike.

use std::{
    cmp::Ordering,
    collections::HashSet,
    time::{Duration, Instant, SystemTime},
};

/// Typing pauses longer than this start a new type-to-jump search.
const TYPE_AHEAD_PAUSE: Duration = Duration::from_millis(900);

/// One file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) name: String,
    pub(crate) folder: bool,
    /// A regular file (or a link to one): the only kind that's copied.
    pub(crate) file: bool,
    pub(crate) link: bool,
    pub(crate) size: u64,
    pub(crate) modified: Option<SystemTime>,
}

impl Item {
    /// Dot files, hidden as in the Finder unless asked for.
    pub(crate) fn hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Column {
    Name,
    Size,
    Modified,
}

/// Folders always come first; within them, this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sort {
    pub(crate) column: Column,
    pub(crate) descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: Column::Name,
            descending: false,
        }
    }
}

impl Sort {
    /// A click on `column`'s heading: the same column flips; another starts
    /// with the natural order (A–Z, largest, newest).
    pub(crate) fn clicked(self, column: Column) -> Self {
        if self.column == column {
            Self {
                column,
                descending: !self.descending,
            }
        } else {
            Self {
                column,
                descending: column != Column::Name,
            }
        }
    }

    fn compare(self, a: &Item, b: &Item) -> Ordering {
        let by_name = || {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        };
        let order = match self.column {
            Column::Name => by_name(),
            Column::Size => a.size.cmp(&b.size).then_with(by_name),
            Column::Modified => a.modified.cmp(&b.modified).then_with(by_name),
        };
        let order = if self.descending {
            order.reverse()
        } else {
            order
        };
        b.folder.cmp(&a.folder).then(order)
    }
}

/// How a click changes the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pick {
    /// A plain click: just this one.
    Only,
    /// ⌘-click: add or remove this one.
    Toggle,
    /// ⇧-click: everything from the last plain click to this one.
    Range,
}

#[derive(Debug, Default)]
pub(crate) struct Listing {
    items: Vec<Item>,
    /// Indexes into `items` of what's shown, in order.
    shown: Vec<usize>,
    sort: Sort,
    show_hidden: bool,
    selected: HashSet<String>,
    /// The row the keyboard moves from.
    cursor: Option<String>,
    /// Where ⇧-selection extends from.
    anchor: Option<String>,
    typed: String,
    typed_at: Option<Instant>,
}

impl Listing {
    pub(crate) fn new(show_hidden: bool) -> Self {
        Self {
            show_hidden,
            ..Self::default()
        }
    }

    /// New contents (a folder listed or refreshed). The selection keeps the
    /// names that are still shown.
    pub(crate) fn set_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.reorder();
    }

    /// Empties the selection, for a different folder.
    pub(crate) fn clear(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
    }

    pub(crate) fn sort(&self) -> Sort {
        self.sort
    }

    pub(crate) fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        self.reorder();
    }

    pub(crate) fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub(crate) fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = show;
        self.reorder();
    }

    fn reorder(&mut self) {
        let mut shown: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.show_hidden || !self.items[i].hidden())
            .collect();
        shown.sort_by(|&a, &b| self.sort.compare(&self.items[a], &self.items[b]));
        self.shown = shown;
        let visible: HashSet<String> = self.visible().map(|i| i.name.clone()).collect();
        self.selected.retain(|name| visible.contains(name));
        for mark in [&mut self.cursor, &mut self.anchor] {
            if mark.as_deref().is_some_and(|n| !visible.contains(n)) {
                *mark = None;
            }
        }
    }

    /// What's shown, in order.
    pub(crate) fn visible(&self) -> impl Iterator<Item = &Item> {
        self.shown.iter().map(|&i| &self.items[i])
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// How many items are shown.
    pub(crate) fn len(&self) -> usize {
        self.shown.len()
    }

    /// The shown items in `range` (clamped), in order: the rows a list has
    /// in view.
    pub(crate) fn visible_in(
        &self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = &Item> + '_ {
        let end = range.end.min(self.shown.len());
        let start = range.start.min(end);
        self.shown[start..end].iter().map(|&i| &self.items[i])
    }

    /// Any item by name, shown or not.
    pub(crate) fn item(&self, name: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.name == name)
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.visible().position(|i| i.name == name)
    }

    pub(crate) fn is_selected(&self, name: &str) -> bool {
        self.selected.contains(name)
    }

    pub(crate) fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    /// The selected items, in the order shown.
    pub(crate) fn selection(&self) -> Vec<&Item> {
        self.visible()
            .filter(|i| self.selected.contains(&i.name))
            .collect()
    }

    pub(crate) fn pick(&mut self, name: &str, how: Pick) {
        if self.position(name).is_none() {
            return;
        }
        match how {
            Pick::Only => {
                self.selected = HashSet::from([name.to_owned()]);
                self.anchor = Some(name.to_owned());
            }
            Pick::Toggle => {
                if !self.selected.remove(name) {
                    self.selected.insert(name.to_owned());
                }
                self.anchor = Some(name.to_owned());
            }
            Pick::Range => {
                let from = self
                    .anchor
                    .as_deref()
                    .and_then(|a| self.position(a))
                    .unwrap_or(0);
                let to = self.position(name).unwrap_or(0);
                let (lo, hi) = (from.min(to), from.max(to));
                self.selected = self
                    .visible()
                    .skip(lo)
                    .take(hi - lo + 1)
                    .map(|i| i.name.clone())
                    .collect();
            }
        }
        self.cursor = Some(name.to_owned());
    }

    /// ↑/↓ (`delta` −1/+1): moves the cursor and selects it; with ⇧
    /// (`extend`) the selection grows from the anchor instead.
    pub(crate) fn step(&mut self, delta: isize, extend: bool) {
        let len = self.shown.len();
        if len == 0 {
            return;
        }
        let next = match self.cursor.as_deref().and_then(|c| self.position(c)) {
            None if delta < 0 => len - 1,
            None => 0,
            Some(at) => at.saturating_add_signed(delta).min(len - 1),
        };
        let name = self.items[self.shown[next]].name.clone();
        if extend && self.anchor.is_some() {
            self.pick(&name, Pick::Range);
        } else {
            self.pick(&name, Pick::Only);
        }
    }

    pub(crate) fn select_all(&mut self) {
        self.selected = self.visible().map(|i| i.name.clone()).collect();
    }

    /// Selects `name` alone if it's shown (after a rename, or the folder we
    /// came up from).
    pub(crate) fn reveal(&mut self, name: &str) {
        self.pick(name, Pick::Only);
    }

    /// Type-to-jump: letters typed in quick succession select the first
    /// name starting with them (ignoring case). Returns whether one matched.
    pub(crate) fn type_ahead(&mut self, text: &str, now: Instant) -> bool {
        if self
            .typed_at
            .is_none_or(|at| now.saturating_duration_since(at) > TYPE_AHEAD_PAUSE)
        {
            self.typed.clear();
        }
        self.typed.push_str(&text.to_lowercase());
        self.typed_at = Some(now);
        let found = self
            .visible()
            .find(|i| i.name.to_lowercase().starts_with(&self.typed))
            .map(|i| i.name.clone());
        match found {
            Some(name) => {
                self.pick(&name, Pick::Only);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, folder: bool, size: u64, age: u64) -> Item {
        Item {
            name: name.into(),
            folder,
            file: !folder,
            link: false,
            size,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 - age)),
        }
    }

    fn names(listing: &Listing) -> Vec<&str> {
        listing.visible().map(|i| i.name.as_str()).collect()
    }

    fn sample() -> Listing {
        let mut listing = Listing::new(false);
        listing.set_items(vec![
            item("b.txt", false, 30, 5),
            item("src", true, 0, 1),
            item(".env", false, 1, 0),
            item("A.md", false, 10, 9),
            item("docs", true, 0, 7),
            item("c.log", false, 20, 2),
        ]);
        listing
    }

    #[test]
    fn folders_come_first_in_any_order_and_dot_files_are_optional() {
        let mut listing = sample();
        assert_eq!(names(&listing), ["docs", "src", "A.md", "b.txt", "c.log"]);
        listing.set_sort(listing.sort().clicked(Column::Size));
        assert_eq!(
            names(&listing),
            ["src", "docs", "b.txt", "c.log", "A.md"],
            "largest first; folders (size 0) by name, reversed"
        );
        listing.set_sort(listing.sort().clicked(Column::Size));
        assert_eq!(names(&listing), ["docs", "src", "A.md", "c.log", "b.txt"]);
        listing.set_sort(listing.sort().clicked(Column::Modified));
        assert_eq!(
            names(&listing),
            ["src", "docs", "c.log", "b.txt", "A.md"],
            "newest first"
        );
        listing.set_show_hidden(true);
        assert_eq!(names(&listing)[2], ".env");
    }

    #[test]
    fn clicks_and_keys_select_like_the_finder() {
        let mut listing = sample();
        listing.step(1, false);
        assert_eq!(listing.cursor(), Some("docs"));
        listing.step(1, true);
        listing.step(1, true);
        let picked: Vec<_> = listing.selection().iter().map(|i| i.name.clone()).collect();
        assert_eq!(picked, ["docs", "src", "A.md"]);
        listing.pick("c.log", Pick::Toggle);
        assert_eq!(listing.selection().len(), 4);
        listing.pick("src", Pick::Toggle);
        assert!(!listing.is_selected("src"));
        listing.pick("b.txt", Pick::Only);
        listing.pick("docs", Pick::Range);
        let picked: Vec<_> = listing.selection().iter().map(|i| i.name.clone()).collect();
        assert_eq!(picked, ["docs", "src", "A.md", "b.txt"]);
        listing.step(-1, false);
        assert_eq!(listing.cursor(), Some("docs"), "stops at the top");
        listing.select_all();
        assert_eq!(listing.selection().len(), 5);

        // Hiding a selected row drops it from the selection.
        listing.set_show_hidden(true);
        listing.pick(".env", Pick::Only);
        listing.set_show_hidden(false);
        assert!(listing.selection().is_empty());
        assert_eq!(listing.cursor(), None);
    }

    #[test]
    fn typing_jumps_to_a_name() {
        let mut listing = sample();
        let now = Instant::now();
        assert!(listing.type_ahead("s", now));
        assert_eq!(listing.cursor(), Some("src"));
        assert!(listing.type_ahead("B", now + Duration::from_millis(1_500)));
        assert_eq!(listing.cursor(), Some("b.txt"), "a pause starts over");
        assert!(listing.type_ahead("d", now + Duration::from_millis(3_000)));
        assert!(listing.type_ahead("o", now + Duration::from_millis(3_100)));
        assert_eq!(listing.cursor(), Some("docs"));
        assert!(!listing.type_ahead("z", now + Duration::from_millis(3_200)));
        assert_eq!(
            listing.cursor(),
            Some("docs"),
            "no match keeps the selection"
        );
    }
}
