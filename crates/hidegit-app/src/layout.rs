//! How the window divides itself, and what dragging a divider does to it.
//!
//! Both dividers are held in **pixels**. What the column and a list of files need
//! is set by their contents — a branch name, a path — and that does not get longer
//! because the window did. One that grew with the window would take space from the
//! diff to show the same names in the same font.
//!
//! # Why a drag arrives as a delta
//!
//! A press on a divider says only that it happened, so the first movement
//! after the grab is the anchor, and every size is computed from the pointer's
//! distance from it rather than from its absolute position. That is also what
//! makes the arithmetic here testable without a window: nothing in this module
//! knows where anything is on screen.
//!
//! `extent` is the one measurement the view has to supply, because the width of the
//! window cannot be derived from a pointer delta. It is what bounds a width: while a
//! divider is dragged, and each time the panes are drawn, because a window can get
//! smaller after the drag.

/// A divider that can be dragged, named for the pane that moves when it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Split {
    /// Between the sidebar and everything to its right.
    Sidebar,
    /// Between the file list and the diff, inside the working directory.
    Files,
}

/// A drag in progress.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    split: Split,
    /// The width of the window, measured when the grab happened.
    extent: f32,
    /// What the split was when it was grabbed. Every position during the drag
    /// is computed from this rather than from the previous position, so a drag
    /// that leaves and re-enters the window does not accumulate error.
    base: f32,
    /// Where the pointer was when it first moved after the grab.
    anchor: Option<f32>,
}

/// How the window's panes are divided, and the drag that is changing it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    sidebar: f32,
    files: f32,
    wide_history: bool,
    drag: Option<Drag>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: Self::SIDEBAR,
            files: Self::FILES,
            wide_history: false,
            drag: None,
        }
    }
}

impl Layout {
    /// The sidebar's width before anyone drags it.
    pub const SIDEBAR: f32 = 300.0;
    /// The file list's width inside the working directory.
    pub const FILES: f32 = 280.0;

    /// Narrow enough to be worth doing, wide enough to still read a branch name.
    const SIDEBAR_BOUNDS: (f32, f32) = (160.0, 520.0);
    const FILES_BOUNDS: (f32, f32) = (180.0, 620.0);
    /// What the column leaves to the right of it, and the files to the diff beside
    /// them. Less, and there is nothing to be read and hardly a divider to drag back.
    const BESIDE_THE_SIDEBAR: f32 = 460.0;
    const BESIDE_THE_FILES: f32 = 240.0;

    /// The layout a config file asks for, made safe to use.
    ///
    /// A hand-edited file — or one written by a version that bounded these
    /// differently — must not be able to produce a sidebar wider than the
    /// window, so every value goes through the same clamp a drag does.
    pub fn restore(sidebar: f32, files: f32) -> Self {
        Self {
            sidebar: clamp(sidebar, Self::SIDEBAR_BOUNDS, Self::SIDEBAR),
            files: clamp(files, Self::FILES_BOUNDS, Self::FILES),
            ..Self::default()
        }
    }

    /// Whether the history, when it is what is shown, takes the whole window.
    pub fn wide_history(&self) -> bool {
        self.wide_history
    }

    pub fn widen_history(&mut self, wide: bool) {
        self.wide_history = wide;
    }

    /// The sidebar's width, in pixels, as somebody left it.
    pub fn sidebar(&self) -> f32 {
        self.sidebar
    }

    /// The file list's width, in pixels, as somebody left it.
    pub fn files(&self) -> f32 {
        self.files
    }

    /// How wide the sidebar is drawn in a window that is `window` wide. One left in a
    /// larger window gives way in a smaller one, and is back when there is room.
    pub fn sidebar_in(&self, window: f32) -> f32 {
        let (_, most) = Self::sidebar_bounds(window);
        self.sidebar.min(most)
    }

    /// The same for the file list, which shares what the sidebar leaves.
    pub fn files_in(&self, window: f32) -> f32 {
        let (_, most) = self.files_bounds(window);
        self.files.min(most)
    }

    fn sidebar_bounds(window: f32) -> (f32, f32) {
        leaving(Self::SIDEBAR_BOUNDS, window, Self::BESIDE_THE_SIDEBAR)
    }

    fn files_bounds(&self, window: f32) -> (f32, f32) {
        let shared = window - self.sidebar_in(window);
        leaving(Self::FILES_BOUNDS, shared, Self::BESIDE_THE_FILES)
    }

    /// Is this divider the one being dragged right now?
    ///
    /// Only so the divider can say so: a hairline that does not change under
    /// the pointer gives no sign that the drag was picked up at all.
    pub fn dragging(&self, split: Split) -> bool {
        self.drag.is_some_and(|drag| drag.split == split)
    }

    /// Is any divider being dragged?
    ///
    /// The pointer subscription is only alive while this is true: listening to
    /// every mouse movement in the session to serve a drag that is not
    /// happening is a message per frame for nothing.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// A divider was pressed, in a window that is `extent` wide.
    pub fn grab(&mut self, split: Split, extent: f32) {
        let extent = if extent.is_finite() && extent > 0.0 {
            extent
        } else {
            f32::INFINITY
        };
        // From where it is drawn, which is what was pressed.
        let base = match split {
            Split::Sidebar => self.sidebar_in(extent),
            Split::Files => self.files_in(extent),
        };

        self.drag = Some(Drag {
            split,
            extent,
            base,
            anchor: None,
        });
    }

    /// The pointer moved, to `x` of the window.
    pub fn drag_to(&mut self, x: f32) {
        if !x.is_finite() {
            return;
        }

        let Some(drag) = &mut self.drag else {
            return;
        };

        let Some(from) = drag.anchor else {
            drag.anchor = Some(x);
            return;
        };

        let drag = *drag;
        match drag.split {
            Split::Sidebar => {
                self.sidebar = clamp(
                    drag.base + (x - from),
                    Self::sidebar_bounds(drag.extent),
                    Self::SIDEBAR,
                );
            }
            Split::Files => {
                self.files = clamp(
                    drag.base + (x - from),
                    self.files_bounds(drag.extent),
                    Self::FILES,
                );
            }
        }
    }

    /// The pointer was released, wherever it was released.
    pub fn release(&mut self) {
        self.drag = None;
    }

    /// Double-clicking a divider puts it back where it shipped.
    ///
    /// The way out of a layout somebody has dragged into uselessness, and the
    /// reason this needs no settings entry: the control that broke it is the
    /// control that fixes it.
    pub fn reset(&mut self, split: Split) {
        match split {
            Split::Sidebar => self.sidebar = Self::SIDEBAR,
            Split::Files => self.files = Self::FILES,
        }
        // A double click is a press as well, so a grab is in flight by the time
        // this arrives. Leaving it would let the next pointer movement drag the
        // divider away from the default it was just put back to.
        self.drag = None;
    }
}

/// The bounds of a pane that shares `space` with one that keeps `rest` of it.
fn leaving((low, high): (f32, f32), space: f32, rest: f32) -> (f32, f32) {
    (low, high.min(space - rest).max(low))
}

/// Clamps, and refuses `NaN`.
///
/// `f32::clamp` panics on a `NaN` bound and propagates a `NaN` value, and a
/// size of `NaN` reaches the layout engine as a pane that never draws.
fn clamp(value: f32, (low, high): (f32, f32), fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grabs a divider and moves the pointer, which takes two movements: the
    /// first is the anchor, the second is the drag.
    fn dragged(split: Split, extent: f32, from: f32, to: f32) -> Layout {
        let mut layout = Layout::default();
        layout.grab(split, extent);
        layout.drag_to(from);
        layout.drag_to(to);
        layout
    }

    #[test]
    fn dragging_the_sidebar_right_widens_it_by_what_the_pointer_travelled() {
        let layout = dragged(Split::Sidebar, 1440.0, 230.0, 310.0);

        assert_eq!(layout.sidebar(), Layout::SIDEBAR + 80.0);
    }

    #[test]
    fn the_first_movement_is_the_anchor_and_moves_nothing() {
        // Otherwise the divider would jump to wherever the pointer happened to
        // be when the press was reported, which is not where it was pressed.
        let mut layout = Layout::default();
        layout.grab(Split::Sidebar, 1440.0);
        layout.drag_to(900.0);

        assert_eq!(layout.sidebar(), Layout::SIDEBAR);
    }

    #[test]
    fn the_sidebar_cannot_be_dragged_away_or_over_the_window() {
        let shrunk = dragged(Split::Sidebar, 1440.0, 230.0, -900.0);
        assert_eq!(shrunk.sidebar(), Layout::SIDEBAR_BOUNDS.0);

        let grown = dragged(Split::Sidebar, 1440.0, 230.0, 9000.0);
        assert_eq!(grown.sidebar(), Layout::SIDEBAR_BOUNDS.1);
    }

    #[test]
    fn a_narrow_window_bounds_the_sidebar_before_the_fixed_maximum_does() {
        // 520 of a 900-pixel window leaves 380 for a commit's files and their diff.
        let layout = dragged(Split::Sidebar, 900.0, 230.0, 9000.0);

        assert_eq!(layout.sidebar(), 440.0, "what is beside it keeps its room");
    }

    /// The files could take half of the window too, and the diff was 35 pixels.
    #[test]
    fn whatever_is_dragged_and_however_the_window_shrinks_there_is_a_diff() {
        for window in [900.0, 1040.0, 1600.0] {
            let mut layout = Layout::restore(9000.0, 9000.0);
            for split in [Split::Files, Split::Sidebar, Split::Files] {
                let left = window - layout.sidebar_in(window) - layout.files_in(window);
                assert!(left >= Layout::BESIDE_THE_FILES, "{window}: {left}");
                layout.grab(split, window);
                layout.drag_to(500.0);
                layout.drag_to(9000.0);
                layout.release();
            }
            let left = window - layout.sidebar_in(window) - layout.files_in(window);
            assert!(left >= Layout::BESIDE_THE_FILES, "{window}: {left}");
        }
    }

    #[test]
    fn a_width_left_in_a_larger_window_is_back_when_there_is_room() {
        let mut layout = Layout::restore(520.0, 500.0);
        assert_eq!(layout.sidebar_in(900.0), 440.0);
        assert_eq!((layout.sidebar_in(1600.0), layout.files()), (520.0, 500.0));

        // Taken where it is drawn, or the first pixels of the drag would do nothing.
        layout.grab(Split::Sidebar, 900.0);
        layout.drag_to(440.0);
        layout.drag_to(430.0);
        assert_eq!(layout.sidebar_in(900.0), 430.0);
    }

    #[test]
    fn a_release_ends_the_drag_and_later_movement_does_nothing() {
        let mut layout = Layout::default();
        layout.grab(Split::Sidebar, 1440.0);
        layout.drag_to(230.0);
        layout.drag_to(300.0);
        layout.release();
        layout.drag_to(600.0);

        assert_eq!(layout.sidebar(), Layout::SIDEBAR + 70.0);
        assert!(!layout.is_dragging());
    }

    #[test]
    fn every_drag_is_measured_from_where_it_started() {
        // Not from the previous position: a delta applied to the current size
        // every time drifts, because the size is clamped and the pointer is not.
        let mut layout = Layout::default();
        layout.grab(Split::Sidebar, 1440.0);
        layout.drag_to(230.0);
        layout.drag_to(-900.0);
        layout.drag_to(280.0);

        assert_eq!(
            layout.sidebar(),
            Layout::SIDEBAR + 50.0,
            "the excursion into the clamp did not move the origin"
        );
    }

    #[test]
    fn resetting_puts_a_divider_back_and_drops_the_drag_that_did_it() {
        let mut layout = dragged(Split::Files, 1200.0, 280.0, 500.0);
        assert_ne!(layout.files(), Layout::FILES);

        layout.grab(Split::Files, 1200.0);
        layout.reset(Split::Files);

        assert_eq!(layout.files(), Layout::FILES);
        assert!(
            !layout.is_dragging(),
            "a double click is a press too, and the drag it armed would undo the reset"
        );
    }

    #[test]
    fn only_the_divider_being_dragged_says_it_is() {
        let mut layout = Layout::default();
        layout.grab(Split::Files, 1000.0);

        assert!(layout.dragging(Split::Files));
        assert!(!layout.dragging(Split::Sidebar));
    }

    #[test]
    fn a_pointer_that_reports_nonsense_moves_nothing() {
        let layout = dragged(Split::Sidebar, 1440.0, 230.0, f32::NAN);

        assert_eq!(layout.sidebar(), Layout::SIDEBAR);
    }

    #[test]
    fn a_config_file_cannot_ask_for_a_pane_that_does_not_fit() {
        let restored = Layout::restore(9000.0, -5.0);

        assert_eq!(restored.sidebar(), Layout::SIDEBAR_BOUNDS.1);
        assert_eq!(restored.files(), Layout::FILES_BOUNDS.0);
    }

    #[test]
    fn a_config_file_full_of_nonsense_falls_back_to_the_defaults() {
        let restored = Layout::restore(f32::NAN, f32::INFINITY);

        assert_eq!(restored, Layout::default());
    }
}
