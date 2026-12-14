//! Motion of the design system: short, eased, never bouncy.
//!
//! Every transition runs 120–200 ms. GPUI's animation element honours
//! [`App::reduce_motion`](gpui_kit::App::reduce_motion) on its own, showing the
//! end state (or the start of a loop) without animating.

use std::time::Duration;

use gpui_kit::Animation;

/// Hover fills.
pub(crate) const HOVER: Duration = Duration::from_millis(120);
/// Things appearing: a new tab.
pub(crate) const APPEAR: Duration = Duration::from_millis(150);
/// Layout changes: the sidebar's width (and the title bar above it).
pub(crate) const RESIZE: Duration = Duration::from_millis(180);
/// One breath of a pulsing status dot. A loop, not a transition, so slower.
pub(crate) const PULSE: Duration = Duration::from_millis(1600);

/// Cubic ease-out: starts quickly, settles gently.
pub(crate) fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// A one-shot ease-out animation of `duration`.
pub(crate) fn ease_out_over(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease_out)
}

/// A one-shot ease-in-out animation of `duration`.
pub(crate) fn ease_in_out_over(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(gpui_kit::ease_in_out)
}

/// A gentle, endless pulse between `min` and full opacity.
pub(crate) fn pulse(min: f32) -> Animation {
    Animation::new(PULSE)
        .repeat()
        .with_easing(gpui_kit::pulsating_between(min, 1.))
}

/// Where an item stands in its hover transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hover {
    /// Not hovered, and not just left: drawn at rest, no animation.
    Rest,
    /// Under the mouse: the hover look eases in.
    Entering,
    /// The mouse just left: the hover look eases out.
    Leaving,
}

/// Which item of a list is hovered and which was just left, so both can
/// ease ([`HOVER`]) rather than snap. Feed it every `on_hover` event.
#[derive(Debug)]
pub(crate) struct HoverFade<T> {
    hovered: Option<T>,
    left: Option<T>,
}

impl<T> Default for HoverFade<T> {
    fn default() -> Self {
        Self {
            hovered: None,
            left: None,
        }
    }
}

impl<T: PartialEq + Clone> HoverFade<T> {
    /// Records a hover change; returns whether anything changed (notify then).
    pub(crate) fn set(&mut self, item: T, hovered: bool) -> bool {
        if hovered {
            if self.hovered.as_ref() == Some(&item) {
                return false;
            }
            if let Some(previous) = self.hovered.take() {
                self.left = Some(previous);
            }
            self.hovered = Some(item);
        } else if self.hovered.as_ref() == Some(&item) {
            self.hovered = None;
            self.left = Some(item);
        } else {
            return false;
        }
        true
    }

    /// The item under the mouse.
    pub(crate) fn hovered(&self) -> Option<&T> {
        self.hovered.as_ref()
    }

    pub(crate) fn phase(&self, item: &T) -> Hover {
        if self.hovered.as_ref() == Some(item) {
            Hover::Entering
        } else if self.left.as_ref() == Some(item) {
            Hover::Leaving
        } else {
            Hover::Rest
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Hover, HoverFade, ease_out};

    #[test]
    fn hover_fade_eases_in_the_hovered_item_and_out_the_one_left() {
        let mut fade = HoverFade::default();
        assert_eq!(fade.phase(&1), Hover::Rest);
        assert!(fade.set(1, true));
        assert_eq!(fade.phase(&1), Hover::Entering);
        assert_eq!(fade.hovered(), Some(&1));
        // Straight onto a neighbour: the first eases out as the second eases in.
        assert!(fade.set(2, true));
        assert_eq!(fade.phase(&1), Hover::Leaving);
        assert_eq!(fade.phase(&2), Hover::Entering);
        // A late leave from the first changes nothing.
        assert!(!fade.set(1, false));
        assert!(fade.set(2, false));
        assert_eq!(fade.phase(&2), Hover::Leaving);
        assert_eq!(fade.phase(&1), Hover::Rest);
        assert_eq!(fade.hovered(), None);
    }

    #[test]
    fn ease_out_runs_from_zero_to_one_without_overshoot() {
        assert_eq!(ease_out(0.), 0.);
        assert_eq!(ease_out(1.), 1.);
        let mut last = 0.;
        for step in 1..=20 {
            let value = ease_out(step as f32 / 20.);
            assert!(value >= last && value <= 1.);
            last = value;
        }
    }
}
