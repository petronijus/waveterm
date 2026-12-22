//! How panes share the window: a tree of rows and columns. No user interface
//! here, only the tree and its geometry.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(pub u64);

/// The direction children are laid out in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn start(&self, axis: Axis) -> f32 {
        if axis == Axis::Row { self.x } else { self.y }
    }

    fn length(&self, axis: Axis) -> f32 {
        if axis == Axis::Row { self.width } else { self.height }
    }

    fn slice(&self, axis: Axis, start: f32, length: f32) -> Self {
        match axis {
            Axis::Row => Self { x: start, width: length, ..*self },
            Axis::Column => Self { y: start, height: length, ..*self },
        }
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// The gap between two neighbours, which resizes them when dragged.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// The way to the split: a child index per level.
    path: Vec<usize>,
    /// It sits after this child.
    after: usize,
    /// The axis its neighbours are laid out along.
    pub axis: Axis,
    pub rect: Rect,
    /// The space all children of the split share, without the gaps.
    space: f32,
}

#[derive(Debug, Clone)]
enum Node {
    Pane(PaneId),
    /// Weights are shares of the whole and add up to 1.
    Split {
        axis: Axis,
        children: Vec<(f32, Node)>,
    },
}

/// No pane is dragged below this many points.
const MIN_PANE: f32 = 80.0;

#[derive(Debug, Clone)]
pub struct Layout {
    root: Option<Node>,
    pub gap: f32,
}

impl Layout {
    pub fn new(pane: PaneId, gap: f32) -> Self {
        Self { root: Some(Node::Pane(pane)), gap }
    }

    pub fn panes(&self) -> Vec<PaneId> {
        fn walk(node: &Node, out: &mut Vec<PaneId>) {
            match node {
                Node::Pane(id) => out.push(*id),
                Node::Split { children, .. } => children.iter().for_each(|(_, child)| walk(child, out)),
            }
        }
        let mut out = Vec::new();
        self.root.iter().for_each(|root| walk(root, &mut out));
        out
    }

    /// Put `new` after `target`, which gives up half its space. Returns
    /// whether `target` was there.
    pub fn split(&mut self, target: PaneId, axis: Axis, new: PaneId) -> bool {
        fn walk(node: &mut Node, target: PaneId, axis: Axis, new: PaneId) -> bool {
            match node {
                Node::Pane(id) if *id == target => {
                    let children = vec![(0.5, Node::Pane(target)), (0.5, Node::Pane(new))];
                    *node = Node::Split { axis, children };
                    true
                }
                Node::Pane(_) => false,
                Node::Split { axis: own, children } => {
                    // Splitting along the same axis adds a sibling, not a level.
                    let at = children.iter().position(|(_, c)| matches!(c, Node::Pane(id) if *id == target));
                    if let Some(at) = at.filter(|_| *own == axis) {
                        children[at].0 /= 2.0;
                        children.insert(at + 1, (children[at].0, Node::Pane(new)));
                        return true;
                    }
                    children.iter_mut().any(|(_, child)| walk(child, target, axis, new))
                }
            }
        }
        self.root.as_mut().is_some_and(|root| walk(root, target, axis, new))
    }

    /// Take a pane out; its siblings share its space.
    pub fn remove(&mut self, target: PaneId) {
        fn walk(node: Node, target: PaneId) -> Option<Node> {
            match node {
                Node::Pane(id) => (id != target).then_some(node),
                Node::Split { axis, children } => {
                    let mut kept: Vec<_> =
                        children.into_iter().filter_map(|(w, child)| Some((w, walk(child, target)?))).collect();
                    if kept.len() == 1 {
                        return kept.pop().map(|(_, only)| only);
                    }
                    let total: f32 = kept.iter().map(|(w, _)| w).sum();
                    kept.iter_mut().for_each(|(w, _)| *w /= total);
                    Some(Node::Split { axis, children: kept })
                }
            }
        }
        self.root = self.root.take().and_then(|root| walk(root, target));
    }

    /// Where every pane and divider goes within `area`.
    pub fn arrange(&self, area: Rect) -> (Vec<(PaneId, Rect)>, Vec<Divider>) {
        let (mut panes, mut dividers) = (Vec::new(), Vec::new());
        if let Some(root) = &self.root {
            self.arrange_node(root, area, &mut Vec::new(), &mut panes, &mut dividers);
        }
        (panes, dividers)
    }

    fn arrange_node(
        &self,
        node: &Node,
        area: Rect,
        path: &mut Vec<usize>,
        panes: &mut Vec<(PaneId, Rect)>,
        dividers: &mut Vec<Divider>,
    ) {
        let (axis, children) = match node {
            Node::Pane(id) => return panes.push((*id, area)),
            Node::Split { axis, children } => (*axis, children),
        };
        let space = (area.length(axis) - self.gap * (children.len() - 1) as f32).max(0.0);
        let mut at = area.start(axis);
        for (index, (weight, child)) in children.iter().enumerate() {
            if index > 0 {
                let rect = area.slice(axis, at, self.gap);
                dividers.push(Divider { path: path.clone(), after: index - 1, axis, rect, space });
                at += self.gap;
            }
            let length = space * weight;
            path.push(index);
            self.arrange_node(child, area.slice(axis, at, length), path, panes, dividers);
            path.pop();
            at += length;
        }
    }

    /// Move a divider by `delta` points along its axis.
    pub fn drag(&mut self, divider: &Divider, delta: f32) {
        let mut node = self.root.as_mut();
        for &index in &divider.path {
            node = match node {
                Some(Node::Split { children, .. }) => children.get_mut(index).map(|(_, child)| child),
                _ => None,
            };
        }
        let Some(Node::Split { children, .. }) = node else { return };
        if divider.space <= 0.0 || divider.after + 1 >= children.len() {
            return;
        }
        let (before, after) = (children[divider.after].0, children[divider.after + 1].0);
        let least = (MIN_PANE / divider.space).min((before + after) / 2.0);
        let moved = (before + delta / divider.space).clamp(least, before + after - least);
        children[divider.after].0 = moved;
        children[divider.after + 1].0 = before + after - moved;
    }

    /// The nearest pane in a direction, as the panes lie in `area`.
    pub fn neighbour(&self, from: PaneId, direction: Direction, area: Rect) -> Option<PaneId> {
        let (panes, _) = self.arrange(area);
        let own = panes.iter().find(|(id, _)| *id == from)?.1;
        let (x, y) = own.center();
        let distance = |rect: &Rect| {
            let (along, across) = match direction {
                Direction::Left => (own.x - (rect.x + rect.width), (rect.y, rect.height, y)),
                Direction::Right => (rect.x - (own.x + own.width), (rect.y, rect.height, y)),
                Direction::Up => (own.y - (rect.y + rect.height), (rect.x, rect.width, x)),
                Direction::Down => (rect.y - (own.y + own.height), (rect.x, rect.width, x)),
            };
            let (start, length, middle) = across;
            let aside = (start - middle).max(middle - (start + length)).max(0.0);
            // Half a gap of tolerance for rounding.
            (along >= -self.gap / 2.0).then_some(along.max(0.0) + aside * 2.0)
        };
        panes
            .iter()
            .filter(|(id, _)| *id != from)
            .filter_map(|(id, rect)| Some((*id, distance(rect)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 0.0, y: 0.0, width: 1010.0, height: 610.0 };
    const A: PaneId = PaneId(1);
    const B: PaneId = PaneId(2);
    const C: PaneId = PaneId(3);

    /// A on the left; B above C on the right.
    fn three() -> Layout {
        let mut layout = Layout::new(A, 10.0);
        assert!(layout.split(A, Axis::Row, B));
        assert!(layout.split(B, Axis::Column, C));
        layout
    }

    fn rect(layout: &Layout, pane: PaneId) -> Rect {
        layout.arrange(AREA).0.into_iter().find(|(id, _)| *id == pane).unwrap().1
    }

    #[test]
    fn panes_fill_the_area_around_the_gaps() {
        let layout = three();
        assert_eq!(rect(&layout, A), Rect { x: 0.0, y: 0.0, width: 500.0, height: 610.0 });
        assert_eq!(rect(&layout, B), Rect { x: 510.0, y: 0.0, width: 500.0, height: 300.0 });
        assert_eq!(rect(&layout, C), Rect { x: 510.0, y: 310.0, width: 500.0, height: 300.0 });
    }

    #[test]
    fn splitting_along_the_same_axis_adds_a_sibling() {
        let mut layout = Layout::new(A, 0.0);
        layout.split(A, Axis::Row, B);
        layout.split(A, Axis::Row, C);
        assert_eq!(layout.panes(), [A, C, B]);
        let (_, dividers) = layout.arrange(AREA);
        assert!(dividers.iter().all(|d| d.path.is_empty()));
        assert_eq!(rect(&layout, C).width, AREA.width / 4.0);
    }

    #[test]
    fn removing_a_pane_collapses_its_split() {
        let mut layout = three();
        layout.remove(B);
        assert_eq!(rect(&layout, C), Rect { x: 510.0, y: 0.0, width: 500.0, height: 610.0 });
        layout.remove(A);
        assert_eq!(rect(&layout, C), AREA);
        layout.remove(C);
        assert!(layout.panes().is_empty());
    }

    #[test]
    fn dragging_moves_only_the_two_neighbours() {
        let mut layout = three();
        let (_, dividers) = layout.arrange(AREA);
        let nested = dividers.iter().find(|d| d.axis == Axis::Column).unwrap();
        layout.drag(nested, 60.0);
        assert!((rect(&layout, B).height - 360.0).abs() < 0.01);
        assert!((rect(&layout, C).height - 240.0).abs() < 0.01);
        assert_eq!(rect(&layout, A).width, 500.0);
    }

    #[test]
    fn dragging_stops_at_the_smallest_pane() {
        let mut layout = three();
        let (_, dividers) = layout.arrange(AREA);
        let outer = dividers.iter().find(|d| d.axis == Axis::Row).unwrap();
        layout.drag(outer, -5000.0);
        assert!((rect(&layout, A).width - MIN_PANE).abs() < 0.01);
    }

    #[test]
    fn focus_moves_to_what_lies_that_way() {
        let layout = three();
        assert_eq!(layout.neighbour(B, Direction::Left, AREA), Some(A));
        assert_eq!(layout.neighbour(C, Direction::Up, AREA), Some(B));
        assert_eq!(layout.neighbour(B, Direction::Down, AREA), Some(C));
        assert_eq!(layout.neighbour(A, Direction::Left, AREA), None);
        assert!(matches!(layout.neighbour(A, Direction::Right, AREA), Some(B | C)));
    }
}
