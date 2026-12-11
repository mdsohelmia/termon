//! The main window's tabs and splits, saved so they come back at launch
//! (shown, not connected). Only host ids, split directions and sizes are
//! kept: nothing secret, nothing typed, no output.

use serde::{Deserialize, Serialize};
use termon_hosts::HostId;
use termon_storage::LayoutRepository;

use crate::{AppCore, CoreError};

/// Bounds on what's restored; anything beyond is dropped.
pub const MAX_TABS: usize = 32;
pub const MAX_PANES_PER_TAB: usize = 16;
const MAX_DEPTH: usize = 8;
/// The smallest share a pane can have of its split.
const MIN_SHARE: f32 = 0.05;

/// How a split arranges its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Side by side.
    Horizontal,
    /// One above the other.
    Vertical,
}

/// A tab's contents: one pane, or a split of several.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LayoutNode {
    Pane {
        host: HostId,
        /// Showing only the server's files.
        #[serde(default)]
        files_only: bool,
    },
    Split {
        axis: SplitAxis,
        children: Vec<LayoutNode>,
        /// Each child's share, summing to 1.
        sizes: Vec<f32>,
    },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Layout {
    pub tabs: Vec<LayoutNode>,
    /// The tab shown: `0` is the library, `n` is `tabs[n - 1]`.
    #[serde(default)]
    pub active: usize,
}

impl LayoutNode {
    /// The panes, in order.
    pub fn panes(&self) -> Vec<HostId> {
        match self {
            LayoutNode::Pane { host, .. } => vec![*host],
            LayoutNode::Split { children, .. } => children.iter().flat_map(Self::panes).collect(),
        }
    }

    /// Keeps panes for `known` hosts, at most `budget` of them, and fixes
    /// splits: one child is just that child, sizes are normalized. `None`
    /// when nothing is left.
    fn sanitized(
        self,
        known: &dyn Fn(HostId) -> bool,
        depth: usize,
        budget: &mut usize,
    ) -> Option<LayoutNode> {
        match self {
            LayoutNode::Pane { host, files_only } => (known(host) && *budget > 0).then(|| {
                *budget -= 1;
                LayoutNode::Pane { host, files_only }
            }),
            LayoutNode::Split { .. } if depth >= MAX_DEPTH => None,
            LayoutNode::Split {
                axis,
                children,
                sizes,
            } => {
                let mut kept = Vec::new();
                let mut kept_sizes = Vec::new();
                for (i, child) in children.into_iter().enumerate() {
                    if let Some(child) = child.sanitized(known, depth + 1, budget) {
                        kept.push(child);
                        kept_sizes.push(sizes.get(i).copied().unwrap_or(f32::NAN));
                    }
                }
                match kept.len() {
                    0 => None,
                    1 => kept.pop(),
                    _ => Some(LayoutNode::Split {
                        axis,
                        sizes: normalized(&kept_sizes),
                        children: kept,
                    }),
                }
            }
        }
    }
}

/// Shares that are finite, at least [`MIN_SHARE`] and sum to 1; equal when
/// they can't be made so.
pub fn normalized(sizes: &[f32]) -> Vec<f32> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let equal = vec![1.0 / n as f32; n];
    if sizes.iter().any(|s| !s.is_finite() || *s <= 0.0) {
        return equal;
    }
    let clamped: Vec<f32> = sizes.iter().map(|s| s.max(MIN_SHARE)).collect();
    let total: f32 = clamped.iter().sum();
    clamped.iter().map(|s| s / total).collect()
}

impl Layout {
    /// What can be restored of `self` given the hosts that exist now.
    pub fn sanitized(self, known: &dyn Fn(HostId) -> bool) -> Layout {
        let count = self.tabs.len();
        let tabs: Vec<LayoutNode> = self
            .tabs
            .into_iter()
            .take(MAX_TABS)
            .filter_map(|tab| {
                let mut budget = MAX_PANES_PER_TAB;
                tab.sanitized(known, 0, &mut budget)
            })
            .collect();
        // The active tab keeps pointing at the same tab when only later ones
        // were dropped; otherwise the library.
        let active = if self.active <= tabs.len() && tabs.len() == count.min(MAX_TABS) {
            self.active
        } else {
            0
        };
        Layout { tabs, active }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{\"tabs\":[]}".into())
    }

    /// A stored document; unreadable ones are an empty layout.
    pub fn from_json(json: &str) -> Layout {
        serde_json::from_str(json).unwrap_or_else(|error| {
            tracing::warn!(%error, "saved layout is unreadable; starting empty");
            Layout::default()
        })
    }
}

/// Loads and saves the window layout.
#[derive(Clone)]
pub struct LayoutService {
    core: AppCore,
    repo: LayoutRepository,
}

impl LayoutService {
    pub(crate) fn new(core: AppCore, repo: LayoutRepository) -> Self {
        Self { core, repo }
    }

    /// The saved layout, without panes for hosts that no longer exist.
    pub fn load(&self) -> impl Future<Output = Result<Layout, CoreError>> + use<> {
        let repo = self.repo.clone();
        let hosts = self.core.hosts();
        self.core.run(async move {
            let Some(json) = repo.load().await? else {
                return Ok(Layout::default());
            };
            let known: std::collections::HashSet<HostId> =
                hosts.catalog().await?.hosts.iter().map(|h| h.id).collect();
            Ok(Layout::from_json(&json).sanitized(&|id| known.contains(&id)))
        })
    }

    pub fn save(&self, layout: &Layout) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        let json = layout.to_json();
        self.core.run(async move { Ok(repo.save(&json).await?) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(n: u8) -> HostId {
        serde_json::from_str(&format!("\"01900000-0000-7000-8000-0000000000{n:02}\"")).unwrap()
    }

    fn pane(n: u8) -> LayoutNode {
        LayoutNode::Pane {
            host: host(n),
            files_only: false,
        }
    }

    #[test]
    fn layouts_round_trip_and_drop_what_cant_be_restored() {
        let layout = Layout {
            tabs: vec![
                LayoutNode::Split {
                    axis: SplitAxis::Horizontal,
                    sizes: vec![0.7, 0.3],
                    children: vec![
                        pane(1),
                        LayoutNode::Split {
                            axis: SplitAxis::Vertical,
                            sizes: vec![0.5, 0.5],
                            children: vec![pane(2), pane(9)],
                        },
                    ],
                },
                pane(9),
            ],
            active: 1,
        };
        let json = layout.to_json();
        assert_eq!(Layout::from_json(&json), layout);
        assert!(!json.contains("password"));

        // Host 9 was deleted: its tab goes, and its split collapses.
        let restored = layout.sanitized(&|id| id != host(9));
        assert_eq!(
            restored.tabs,
            vec![LayoutNode::Split {
                axis: SplitAxis::Horizontal,
                sizes: vec![0.7, 0.3],
                children: vec![pane(1), pane(2)],
            }]
        );
        assert_eq!(restored.active, 0, "a tab went: back to the library");
    }

    #[test]
    fn sizes_and_garbage_are_made_safe() {
        assert_eq!(normalized(&[2.0, 2.0]), vec![0.5, 0.5]);
        assert_eq!(normalized(&[f32::NAN, 1.0]), vec![0.5, 0.5]);
        let tiny = normalized(&[0.0001, 1.0]);
        assert!(tiny[0] > 0.04 && (tiny.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert_eq!(Layout::from_json("not json"), Layout::default());
        assert_eq!(
            Layout::from_json("{\"tabs\":[{\"kind\":\"rm -rf\"}]}"),
            Layout::default()
        );

        // Too many panes in a tab: the rest are dropped.
        let wide = LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            sizes: vec![],
            children: (0..40).map(|_| pane(1)).collect(),
        };
        let kept = Layout {
            tabs: vec![wide],
            active: 0,
        }
        .sanitized(&|_| true);
        assert_eq!(kept.tabs[0].panes().len(), MAX_PANES_PER_TAB);
    }
}
