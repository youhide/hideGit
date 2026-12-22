//! The lanes of the commit graph: where they go, and painting them.
//!
//! What connects to what comes from `hidegit-core`. This knows pixels and
//! colours. See `docs/COMMIT_GRAPH.md#rendering`.

use gpui::{Bounds, Hsla, PathBuilder, Pixels, Point, Window, fill, point, px, quad, size};
use hidegit_core::graph::{EdgeRole, GraphRow, NodeKind};

use crate::theme::Theme;

/// Between two lanes.
const LANE: f32 = 14.;
/// Before the first lane, and after the last.
const MARGIN: f32 = 16.;
const LINE: f32 = 2.;
const NODE: f32 = 4.;
/// A dash and the gap after it, in the lane the rest are folded into.
const DASH: f32 = 6.;

/// How the lanes share the space they have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Columns {
    /// How many are in use, and how many are drawn as themselves.
    lanes: usize,
    most: usize,
}

impl Columns {
    /// As many of `lanes` as fit in `room`.
    ///
    /// Shrinking every lane until dozens of them fit makes all of them
    /// illegible, so the ones that do not fit share one more, drawn dashed.
    pub fn new(lanes: usize, room: f32) -> Self {
        let most = ((room - 2. * MARGIN) / LANE).max(2.) as usize;
        Self { lanes, most }
    }

    /// The width of the graph, which is where the text starts.
    pub fn width(self) -> f32 {
        2. * MARGIN + self.lanes.saturating_sub(1).min(self.most) as f32 * LANE
    }

    fn x(self, lane: usize) -> f32 {
        MARGIN + lane.min(self.most) as f32 * LANE
    }

    /// Whether this lane is one of those that share the last column.
    fn folds(self, lane: usize) -> bool {
        self.lanes > self.most + 1 && lane >= self.most
    }

    fn color(self, lane: usize, theme: &Theme) -> Hsla {
        if self.folds(lane) {
            theme.muted
        } else {
            theme.lane(lane)
        }
    }
}

/// A row on screen: what is in it, and where its top is.
#[derive(Debug)]
pub struct Band {
    pub row: GraphRow,
    pub top: f32,
}

/// Paints the lanes and nodes of `bands` inside `bounds`.
///
/// `ground` is what is behind them, for the middle of a merge.
pub fn paint(
    bands: &[Band],
    columns: Columns,
    height: f32,
    ground: Hsla,
    theme: &Theme,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));

    // All of the lines first: a node sits on top of what passes through it, and
    // a curve that ends in the next row reaches that row's node.
    for Band { row, top } in bands {
        let (top, middle, bottom) = (*top, top + height / 2., top + height);
        if row.incoming {
            let color = columns.color(row.lane, theme);
            upright(at(columns.x(row.lane), top), height / 2., color, window);
        }
        for edge in &row.edges {
            let (from, to) = (columns.x(edge.from), columns.x(edge.to));
            // The lane an edge joins or leaves, never the one it shares.
            let color = columns.color(edge.from.max(edge.to), theme);
            match edge.role {
                EdgeRole::Continue if columns.folds(edge.from) => {
                    let mut y = 0.;
                    while y < height {
                        let dash = (DASH / 2.).min(height - y);
                        upright(at(from, top + y), dash, color, window);
                        y += DASH;
                    }
                }
                EdgeRole::Continue => upright(at(from, top), height, color, window),
                EdgeRole::Parent => upright(at(from, middle), height / 2., color, window),
                EdgeRole::Merge => bend(at(from, middle), at(to, bottom), color, window),
                EdgeRole::Close => bend(at(from, top), at(to, middle), color, window),
            }
        }
    }
    for Band { row, top } in bands {
        let center = at(columns.x(row.lane), top + height / 2.);
        let color = columns.color(row.lane, theme);
        node(row.kind, center, color, ground, window);
    }
}

fn upright(from: Point<Pixels>, length: f32, color: Hsla, window: &mut Window) {
    let bounds = Bounds::new(
        from - point(px(LINE / 2.), px(0.)),
        size(px(LINE), px(length)),
    );
    window.paint_quad(fill(bounds, color));
}

/// A line from one lane to another, upright where it meets each of them.
fn bend(from: Point<Pixels>, to: Point<Pixels>, color: Hsla, window: &mut Window) {
    // Two lanes folded into one column have nothing between them.
    if from.x == to.x {
        return upright(from, f32::from(to.y - from.y), color, window);
    }
    let mut path = PathBuilder::stroke(px(LINE));
    path.move_to(from);
    // To the next lane it leans over. Further than that it runs level, or it
    // would cross the lanes between at a slant and look like part of them.
    let (tall, far) = (to.y - from.y, (to.x - from.x).abs());
    let turn = if far <= tall * 1.5 { tall / 2. } else { tall };
    path.cubic_bezier_to(to, point(from.x, from.y + turn), point(to.x, to.y - turn));
    // Fails only for a path with no length, which there is no line for.
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// The shape says what kind of commit it is without its colour: a merge is
/// hollow, a root is square, and one whose parents are not here is faded.
fn node(kind: NodeKind, center: Point<Pixels>, color: Hsla, ground: Hsla, window: &mut Window) {
    let around = |radius: f32| {
        let corner = center - point(px(radius), px(radius));
        Bounds::new(corner, size(px(2. * radius), px(2. * radius)))
    };
    let solid = |radius: f32, corners: f32, color: Hsla| {
        fill(around(radius), color).corner_radii(px(corners))
    };
    match kind {
        NodeKind::Normal => window.paint_quad(solid(NODE, NODE, color)),
        NodeKind::Merge => window.paint_quad(quad(
            around(NODE + 1.),
            px(NODE + 1.),
            ground,
            px(LINE),
            color,
            Default::default(),
        )),
        NodeKind::Root => window.paint_quad(solid(NODE, 1., color)),
        NodeKind::Boundary => {
            window.paint_quad(solid(NODE, NODE, ground));
            window.paint_quad(solid(NODE, NODE, color.opacity(0.35)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_that_do_not_fit_share_the_last_column() {
        let columns = Columns::new(20, 100.);
        assert!(columns.width() <= 100. + LANE);
        assert!(!columns.folds(0));
        assert_eq!(columns.x(10), columns.x(19));
        assert!(columns.folds(10) && columns.folds(19));
    }

    #[test]
    fn a_lane_is_never_folded_when_all_of_them_fit() {
        for lanes in 0..5 {
            let columns = Columns::new(lanes, 100.);
            assert!((0..lanes).all(|lane| !columns.folds(lane)), "{lanes}");
        }
    }

    #[test]
    fn the_text_starts_past_the_last_lane() {
        for lanes in 1..30 {
            let columns = Columns::new(lanes, 200.);
            let last = columns.x(lanes - 1);
            assert_eq!(columns.width() - last, MARGIN, "{lanes}");
        }
    }
}
