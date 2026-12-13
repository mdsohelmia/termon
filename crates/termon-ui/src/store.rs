//! State shared by the catalog stores (hosts, keys, snippets).

use gpui_kit::SharedString;

/// Load state of a store's first read from storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoadState {
    Loading,
    Ready,
    Failed(SharedString),
}
