//! Spacing, radius and type scale of the Warp Desktop design system.
//!
//! Radius nesting rule: an element inside a rounded container gets a smaller
//! radius than the container, never a larger one (a card at 12 holds an icon
//! tile at 8; a panel at 14 holds rows at 6).

#![allow(dead_code)] // The full scale is the contract, even where unused yet.

use gpui_kit::{FontWeight, Pixels, px};

pub(crate) const SPACE_1: Pixels = px(4.);
pub(crate) const SPACE_2: Pixels = px(8.);
pub(crate) const SPACE_3: Pixels = px(12.);
pub(crate) const SPACE_4: Pixels = px(16.);
pub(crate) const SPACE_5: Pixels = px(20.);
pub(crate) const SPACE_6: Pixels = px(24.);
pub(crate) const SPACE_8: Pixels = px(32.);
pub(crate) const SPACE_12: Pixels = px(48.);

/// Small square buttons, small tags, the ⌘K hint.
pub(crate) const RADIUS_XS: Pixels = px(4.);
/// Sidebar rows, tabs, inputs, search, tags, menu items, icon buttons.
pub(crate) const RADIUS_SM: Pixels = px(6.);
/// Host OS icon tiles, images.
pub(crate) const RADIUS_IMG: Pixels = px(8.);
/// Host cards, feature cards.
pub(crate) const RADIUS_MD: Pixels = px(12.);
/// Panels, the terminal pane, dialogs, the command palette, the window.
pub(crate) const RADIUS_LG: Pixels = px(14.);
/// The pill button.
pub(crate) const RADIUS_CTA: Pixels = px(50.);
/// Status dots, progress bars, avatars.
pub(crate) const RADIUS_FULL: Pixels = px(9999.);

pub(crate) const TEXT_MICRO: Pixels = px(11.);
pub(crate) const TEXT_LABEL: Pixels = px(12.);
pub(crate) const TEXT_CAPTION: Pixels = px(14.);
/// Sidebar rows: the size of body text in lists, so navigation doesn't
/// outweigh the content beside it.
pub(crate) const TEXT_NAV: Pixels = px(14.);
pub(crate) const TEXT_BUTTON: Pixels = px(16.);
pub(crate) const TEXT_BODY: Pixels = px(18.);
pub(crate) const TEXT_BODY_LG: Pixels = px(20.);
pub(crate) const TEXT_CARD_TITLE: Pixels = px(22.);
pub(crate) const TEXT_HEADING_SM: Pixels = px(24.);
pub(crate) const TEXT_HEADING_MD: Pixels = px(32.);
pub(crate) const TEXT_HEADING_LG: Pixels = px(48.);

/// Only two weights: regular, and medium for buttons and card titles.
pub(crate) const WEIGHT_REGULAR: FontWeight = FontWeight::NORMAL;
pub(crate) const WEIGHT_MEDIUM: FontWeight = FontWeight::MEDIUM;

/// Sidebar widths.
pub(crate) const SIDEBAR_WIDTH: Pixels = px(220.);
pub(crate) const SIDEBAR_COMPACT_WIDTH: Pixels = px(64.);
/// Sidebar rows: height with labels, the square of a compact row, the icon
/// and its gap to the label.
pub(crate) const SIDEBAR_ROW_HEIGHT: Pixels = px(32.);
pub(crate) const SIDEBAR_COMPACT_ROW: Pixels = px(40.);
pub(crate) const SIDEBAR_ICON: Pixels = px(16.);
pub(crate) const SIDEBAR_ICON_GAP: Pixels = px(10.);
/// Below this window width the sidebar is compact automatically.
pub(crate) const COMPACT_BELOW: Pixels = px(1100.);
