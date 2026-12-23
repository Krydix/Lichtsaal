//! Arrow-key focus for the big-picture view. Every control records where it
//! was painted, and an arrow moves to the nearest control in that direction.
use gpui::{App, Bounds, FocusHandle, Pixels};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Which scrolling pane a control lives in, so a move can bring it into view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Zone {
    /// The top bar and page header. They never scroll.
    Chrome,
    /// The page or form body.
    Content,
    /// The categories beside the page. They don't scroll with it.
    Side,
    /// The horizontal Continue watching row inside the page.
    Rail,
}

#[derive(Clone)]
pub(super) struct Stop {
    pub bounds: Option<Bounds<Pixels>>,
    pub zone: Zone,
    /// The title a card stands for. Drives the spotlight and the C and I keys.
    pub item: Option<Value>,
}

#[derive(Default)]
pub(super) struct Nav {
    handles: RefCell<Vec<FocusHandle>>,
    pub stops: Rc<RefCell<Vec<Option<Stop>>>>,
    /// The control that held focus during the last render.
    pub focused: Cell<Option<usize>>,
    /// A control to focus once the page has loaded, after Back.
    pub restore: Cell<Option<usize>>,
    /// The last card that had focus. The library hero shows it.
    pub spotlight: RefCell<Value>,
}

impl Nav {
    pub fn handle(&self, id: usize, cx: &App) -> FocusHandle {
        let mut handles = self.handles.borrow_mut();
        while handles.len() <= id {
            handles.push(cx.focus_handle());
        }
        handles[id].clone()
    }
    pub fn get(&self, id: usize) -> Option<FocusHandle> {
        self.handles.borrow().get(id).cloned()
    }
    pub fn current(&self, window: &gpui::Window) -> Option<usize> {
        let stops = self.stops.borrow();
        self.handles
            .borrow()
            .iter()
            .position(|h| h.is_focused(window))
            .filter(|&i| stops.get(i).is_some_and(|s| s.as_ref().is_some_and(|s| s.bounds.is_some())))
    }
    pub fn begin(&self) {
        self.stops.borrow_mut().clear();
        self.focused.set(None);
    }
    pub fn reset(&self) {
        *self.spotlight.borrow_mut() = Value::Null;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Direction {
    Up,
    Down,
    Left,
    Right,
}
impl Direction {
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }
}

type Rect = (f32, f32, f32, f32); // left, top, right, bottom

fn rect(b: Bounds<Pixels>) -> Rect {
    (
        f32::from(b.left()),
        f32::from(b.top()),
        f32::from(b.right()),
        f32::from(b.bottom()),
    )
}

// The gap between two ranges on one axis. Zero when they overlap.
fn gap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (b0 - a1).max(a0 - b1).max(0.)
}

fn score(from: Rect, to: Rect, direction: Direction) -> Option<f32> {
    let (l, t, r, b) = from;
    let (cl, ct, cr, cb) = to;
    let (fx, fy) = ((l + r) / 2., (t + b) / 2.);
    let (tx, ty) = ((cl + cr) / 2., (ct + cb) / 2.);
    // A candidate must start beyond the current control's centre. Controls in
    // the same row never count as being above or below one another.
    let (ahead, primary, across, offset) = match direction {
        Direction::Down => (ct > fy && ty > fy + 1., (ct - b).max(0.), gap(l, r, cl, cr), (tx - fx).abs()),
        Direction::Up => (cb < fy && ty < fy - 1., (t - cb).max(0.), gap(l, r, cl, cr), (tx - fx).abs()),
        Direction::Right => (cl > fx && tx > fx + 1., (cl - r).max(0.), gap(t, b, ct, cb), (ty - fy).abs()),
        Direction::Left => (cr < fx && tx < fx - 1., (l - cr).max(0.), gap(t, b, ct, cb), (ty - fy).abs()),
    };
    ahead.then_some(primary + across * 3. + offset * 0.1)
}

/// The best control to move to from `from` in `direction`. From the page,
/// arrows stay on the page and only reach the top bar when nothing else is there.
pub(super) fn nearest(stops: &[Option<Stop>], from: usize, direction: Direction) -> Option<usize> {
    let start = stops.get(from)?.as_ref()?;
    // Up and down stay within a column: the categories or the page beside them.
    let vertical = matches!(direction, Direction::Up | Direction::Down);
    let crosses = |to: Zone| {
        to != Zone::Chrome && start.zone != Zone::Chrome && (to == Zone::Side) != (start.zone == Zone::Side)
    };
    let origin = rect(start.bounds?);
    let best = |page_only: bool| {
        stops
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != from)
            .filter_map(|(i, s)| {
                let s = s.as_ref()?;
                if (page_only && s.zone == Zone::Chrome) || (vertical && crosses(s.zone)) {
                    return None;
                }
                Some((i, score(origin, rect(s.bounds?), direction)?))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    if start.zone == Zone::Chrome {
        best(false)
    } else {
        best(true).or_else(|| best(false))
    }
}

/// Where focus lands when nothing has it yet: the first visible control on the page.
pub(super) fn first(stops: &[Option<Stop>], view: Bounds<Pixels>) -> Option<usize> {
    let (_, top, _, bottom) = rect(view);
    let visible = |s: &Stop| {
        let (_, t, _, b) = rect(s.bounds.unwrap());
        !matches!(s.zone, Zone::Chrome | Zone::Side) && b > top && t < bottom
    };
    let candidates = stops
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.as_ref().filter(|s| s.bounds.is_some()).map(|s| (i, s)));
    let pick = |it: &mut dyn Iterator<Item = (usize, &Stop)>| {
        it.min_by(|(_, a), (_, b)| {
            let (al, at, ..) = rect(a.bounds.unwrap());
            let (bl, bt, ..) = rect(b.bounds.unwrap());
            (at.round(), al).partial_cmp(&(bt.round(), bl)).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
    };
    pick(&mut candidates.clone().filter(|(_, s)| visible(s))).or_else(|| pick(&mut candidates.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn stop(x: f32, y: f32, w: f32, h: f32) -> Option<Stop> {
        Some(Stop {
            bounds: Some(Bounds::new(point(px(x), px(y)), size(px(w), px(h)))),
            zone: Zone::Content,
            item: None,
        })
    }

    #[test]
    fn arrows_follow_the_poster_grid() {
        // Two rows of three posters, then a wide button below the first column.
        let mut stops = vec![];
        for row in 0..2 {
            for col in 0..3 {
                stops.push(stop(col as f32 * 160., row as f32 * 260., 140., 240.));
            }
        }
        stops.push(stop(0., 540., 300., 36.));
        assert_eq!(nearest(&stops, 0, Direction::Right), Some(1));
        assert_eq!(nearest(&stops, 1, Direction::Down), Some(4));
        assert_eq!(nearest(&stops, 4, Direction::Up), Some(1));
        assert_eq!(nearest(&stops, 3, Direction::Right), Some(4));
        assert_eq!(nearest(&stops, 2, Direction::Right), None);
        assert_eq!(nearest(&stops, 5, Direction::Down), Some(6));
        assert_eq!(nearest(&stops, 0, Direction::Left), None);
    }

    #[test]
    fn a_row_of_buttons_stays_in_its_row() {
        // Play and Mark watched beside each other, a tall poster to their left.
        let stops = vec![stop(0., 0., 160., 237.), stop(200., 180., 80., 31.), stop(290., 180., 110., 31.)];
        assert_eq!(nearest(&stops, 1, Direction::Right), Some(2));
        assert_eq!(nearest(&stops, 2, Direction::Left), Some(1));
        assert_eq!(nearest(&stops, 1, Direction::Left), Some(0));
        assert_eq!(nearest(&stops, 1, Direction::Down), None);
    }

    #[test]
    fn the_page_keeps_focus_before_the_top_bar() {
        // A tab straight above the poster, a hero button up and to the left.
        let mut stops = vec![stop(400., 0., 80., 40.), stop(0., 200., 80., 36.), stop(400., 400., 140., 240.)];
        stops[0].as_mut().unwrap().zone = Zone::Chrome;
        assert_eq!(nearest(&stops, 2, Direction::Up), Some(1));
        assert_eq!(nearest(&stops, 1, Direction::Up), Some(0));
        assert_eq!(nearest(&stops, 0, Direction::Down), Some(2));
    }

    #[test]
    fn categories_and_the_page_beside_them_are_separate_columns() {
        // Two categories, two settings with their controls far right, and a tab above.
        let mut stops = vec![
            stop(500., 20., 80., 40.),
            stop(0., 150., 200., 40.),
            stop(0., 194., 200., 40.),
            stop(700., 170., 200., 40.),
            stop(700., 600., 200., 40.),
        ];
        stops[0].as_mut().unwrap().zone = Zone::Chrome;
        stops[1].as_mut().unwrap().zone = Zone::Side;
        stops[2].as_mut().unwrap().zone = Zone::Side;
        assert_eq!(nearest(&stops, 1, Direction::Down), Some(2));
        assert_eq!(nearest(&stops, 2, Direction::Down), None);
        assert_eq!(nearest(&stops, 1, Direction::Right), Some(3));
        assert_eq!(nearest(&stops, 3, Direction::Left), Some(1));
        assert_eq!(nearest(&stops, 3, Direction::Down), Some(4));
        assert_eq!(nearest(&stops, 3, Direction::Up), Some(0));
        assert_eq!(nearest(&stops, 1, Direction::Up), Some(0));
    }

    #[test]
    fn first_focus_skips_chrome_and_offscreen_controls() {
        let mut stops = vec![stop(0., 0., 80., 30.), stop(0., -400., 100., 100.), stop(300., 120., 100., 100.), stop(40., 120., 100., 100.)];
        stops[0].as_mut().unwrap().zone = Zone::Chrome;
        let view = Bounds::new(point(px(0.), px(100.)), size(px(800.), px(500.)));
        assert_eq!(first(&stops, view), Some(3));
    }
}
