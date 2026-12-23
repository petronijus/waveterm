//! How panes share the window: a tree of rows and columns, as Wave's
//! `frontend/layout` has it. No user interface here, only the tree, its
//! geometry, and the form in which Wave stores it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(pub u64);

/// The direction children are laid out in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Row,
    Column,
}

impl Axis {
    fn across(self) -> Self {
        if self == Self::Row { Self::Column } else { Self::Row }
    }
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

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }

    /// In the middle of this one, at `share` of its size.
    pub fn scaled(&self, share: f32) -> Self {
        let (width, height) = (self.width * share, self.height * share);
        Self { x: self.x + (self.width - width) / 2.0, y: self.y + (self.height - height) / 2.0, width, height }
    }

    /// The way from this one to `other`, of which `share` is done.
    pub fn towards(&self, other: &Self, share: f32) -> Self {
        let mix = |from: f32, to: f32| from + (to - from) * share;
        Self {
            x: mix(self.x, other.x),
            y: mix(self.y, other.y),
            width: mix(self.width, other.width),
            height: mix(self.height, other.height),
        }
    }
}

/// Which part of a pane something is dropped on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Center,
    Side(Direction),
    /// The outer fifth: beside the whole row or column the pane is in.
    Edge(Direction),
}

impl Zone {
    pub fn at(pane: Rect, x: f32, y: f32) -> Option<Self> {
        if !pane.contains(x, y) || pane.width <= 0.0 || pane.height <= 0.0 {
            return None;
        }
        let (x, y) = ((x - pane.x) / pane.width, (y - pane.y) / pane.height);
        let is_middle = |at: f32| at > 0.4 && at < 0.6;
        if is_middle(x) && is_middle(y) {
            return Some(Self::Center);
        }
        // The two diagonals cut the pane into its four sides.
        let direction = match (y > x, y > 1.0 - x) {
            (true, true) => Direction::Down,
            (true, false) => Direction::Left,
            (false, true) => Direction::Right,
            (false, false) => Direction::Up,
        };
        let is_outer = |at: f32| !(0.2..=0.8).contains(&at);
        Some(if is_outer(x) || is_outer(y) { Self::Edge(direction) } else { Self::Side(direction) })
    }
}

/// What dropping a pane would do.
#[derive(Debug, Clone, PartialEq)]
pub enum Drop {
    /// Change places with this pane.
    Swap(PaneId),
    /// Become child `index` of the node at `path`.
    Insert { path: Vec<usize>, index: usize },
}

/// The pane in a direction, or what lies there instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Neighbour {
    Pane(PaneId),
    Edge,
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

impl Divider {
    /// Whether it is between the same two, wherever they lie now.
    pub fn is_same(&self, other: &Self) -> bool {
        (&self.path, self.after) == (&other.path, other.after)
    }

    /// Unlike any other's in the layout.
    pub fn name(&self) -> String {
        let way = self.path.iter().chain([&self.after]).map(ToString::to_string);
        format!("divider-{}", way.collect::<Vec<_>>().join("-"))
    }
}

#[derive(Debug, Clone)]
enum Node {
    Pane(PaneId),
    /// Children with their sizes, which only mean something relative to each
    /// other.
    Split {
        axis: Axis,
        children: Vec<(f32, Node)>,
    },
}

impl Node {
    /// Without empty splits, splits of one, and splits along the axis of the
    /// split they are in.
    fn tidy(self) -> Option<Self> {
        let Self::Split { axis, children } = self else { return Some(self) };
        // Stored sizes are whatever was stored.
        let is_usable = |size: f32| size.is_finite() && size > 0.0;
        let all_usable = children.iter().all(|(size, _)| is_usable(*size));
        let mut kept: Vec<(f32, Self)> = Vec::new();
        for (size, child) in children {
            let size = if all_usable { size } else { NEW_SIZE };
            match child.tidy() {
                Some(Self::Split { axis: inner, children }) if inner == axis => {
                    let share = size / total(&children);
                    kept.extend(children.into_iter().map(|(size, child)| (size * share, child)));
                }
                Some(child) => kept.push((size, child)),
                None => {}
            }
        }
        if kept.len() < 2 {
            return kept.pop().map(|(_, only)| only);
        }
        Some(Self::Split { axis, children: kept })
    }

    fn without(self, target: PaneId) -> Option<Self> {
        match self {
            Self::Pane(id) => (id != target).then_some(self),
            Self::Split { axis, children } => {
                let kept = children.into_iter().filter_map(|(w, child)| Some((w, child.without(target)?)));
                Some(Self::Split { axis, children: kept.collect() })
            }
        }
    }

    fn panes_mut(&mut self, change: &mut impl FnMut(&mut PaneId)) {
        match self {
            Self::Pane(id) => change(id),
            Self::Split { children, .. } => children.iter_mut().for_each(|(_, child)| child.panes_mut(change)),
        }
    }

    fn path_to(&self, target: PaneId) -> Option<Vec<usize>> {
        match self {
            Self::Pane(id) => (*id == target).then(Vec::new),
            Self::Split { children, .. } => children.iter().enumerate().find_map(|(index, (_, child))| {
                let mut path = child.path_to(target)?;
                path.insert(0, index);
                Some(path)
            }),
        }
    }

    fn at(&self, path: &[usize]) -> Option<&Self> {
        let Some((&index, rest)) = path.split_first() else { return Some(self) };
        match self {
            Self::Pane(_) => None,
            Self::Split { children, .. } => children.get(index)?.1.at(rest),
        }
    }

    fn at_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        let Some((&index, rest)) = path.split_first() else { return Some(self) };
        match self {
            Self::Pane(_) => None,
            Self::Split { children, .. } => children.get_mut(index)?.1.at_mut(rest),
        }
    }

    /// Where the next pane goes: beside the last child of a split with room
    /// for it, or into a split of a pane's own. Shallow and short wins.
    fn next_place(&self, depth: i32, path: Vec<usize>) -> (f64, Vec<usize>, usize) {
        let score = |index: usize| f64::from(depth).powi((index + MOST_CHILDREN) as i32);
        let Self::Split { children, .. } = self else { return (score(1), path, 1) };
        let count = children.len();
        let own = (count < MOST_CHILDREN).then(|| (score(count), path.clone(), count));
        let nested = children.iter().enumerate().rev().map(|(index, (_, child))| {
            let path = path.iter().copied().chain([index]).collect();
            child.next_place(depth + 1, path)
        });
        let places = own.into_iter().chain(nested);
        // The first of equals.
        places.reduce(|best, next| if next.0 < best.0 { next } else { best }).unwrap_or((f64::MAX, path, count))
    }
}

fn total(children: &[(f32, Node)]) -> f32 {
    children.iter().map(|(size, _)| size).sum()
}

/// A node of the tree as Wave's interface stores it (`LayoutNode` in its
/// `frontend/layout/lib/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveNode {
    #[serde(default)]
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<WaveLeaf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<WaveNode>>,
    /// Where the children go. A node without any still has one, crosswise to
    /// the split it is in.
    #[serde(default)]
    flex_direction: String,
    #[serde(default)]
    size: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveLeaf {
    #[serde(default)]
    block_id: String,
}

/// The size of a new node.
const NEW_SIZE: f32 = 10.0;

/// A split takes no more when Wave looks for a place itself.
const MOST_CHILDREN: usize = 5;

/// No pane is dragged below this many points.
const MIN_PANE: f32 = 40.0;

/// Holds the new place of a pane that is still in its old one.
const MOVING: PaneId = PaneId(u64::MAX);

#[derive(Debug, Clone)]
pub struct Layout {
    root: Option<Node>,
    pub gap: f32,
}

impl Layout {
    pub fn new(gap: f32) -> Self {
        Self { root: None, gap }
    }

    /// The tree Wave stored, and the names its nodes have there. `pane` says
    /// which pane a block is in; what it does not know is left out.
    pub fn from_wave(
        tree: Value,
        gap: f32,
        mut pane: impl FnMut(&str) -> Option<PaneId>,
    ) -> (Self, Vec<(String, PaneId)>) {
        type Names = Vec<(String, PaneId)>;
        fn walk(node: WaveNode, pane: &mut impl FnMut(&str) -> Option<PaneId>, names: &mut Names) -> Option<Node> {
            if let Some(leaf) = node.data {
                let id = pane(&leaf.block_id)?;
                names.push((node.id, id));
                return Some(Node::Pane(id));
            }
            let axis = if node.flex_direction == "column" { Axis::Column } else { Axis::Row };
            let children = node.children.unwrap_or_default().into_iter();
            let children = children.filter_map(|child| Some((child.size, walk(child, pane, names)?))).collect();
            Some(Node::Split { axis, children })
        }
        let mut names = Vec::new();
        let root = match serde_json::from_value::<Option<WaveNode>>(tree) {
            Ok(root) => root.and_then(|root| walk(root, &mut pane, &mut names)).and_then(Node::tidy),
            Err(error) => {
                tracing::warn!(%error, "the stored layout is not one");
                None
            }
        };
        (Self { root, gap }, names)
    }

    /// The tree for Wave to store. A pane's node is named after its block; a
    /// pane without a block is left out.
    pub fn to_wave(&self, block: impl Fn(PaneId) -> Option<String>) -> Value {
        fn walk(node: &Node, outer: Axis, size: f32, id: String, block: &impl Fn(PaneId) -> String) -> WaveNode {
            let name = |axis| if axis == Axis::Row { "row" } else { "column" }.to_string();
            match node {
                Node::Pane(pane) => {
                    let block_id = block(*pane);
                    let (data, flex_direction) = (Some(WaveLeaf { block_id: block_id.clone() }), name(outer.across()));
                    WaveNode { id: block_id, data, children: None, flex_direction, size }
                }
                Node::Split { axis, children } => {
                    let children = children
                        .iter()
                        .enumerate()
                        .map(|(index, (size, child))| walk(child, *axis, *size, format!("{id}-{index}"), block));
                    let children = Some(children.collect());
                    WaveNode { id, data: None, children, flex_direction: name(*axis), size }
                }
            }
        }
        let mut root = self.root.clone();
        for pane in self.panes() {
            if block(pane).is_none() {
                root = root.and_then(|root| root.without(pane));
            }
        }
        let root = root.and_then(Node::tidy);
        let root = root
            .map(|root| walk(&root, Axis::Column, NEW_SIZE, "split".into(), &|pane| block(pane).unwrap_or_default()));
        serde_json::to_value(root).unwrap_or_default()
    }

    /// From the top left to the bottom right, which is also how Wave numbers
    /// them.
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

    pub fn contains(&self, pane: PaneId) -> bool {
        self.path_to(pane).is_some()
    }

    /// Put `new` where Wave has room for it.
    pub fn insert(&mut self, new: PaneId) {
        let Some(root) = &self.root else {
            self.root = Some(Node::Pane(new));
            return;
        };
        let (_, path, index) = root.next_place(1, Vec::new());
        self.insert_at(&path, index, NEW_SIZE, new);
    }

    /// Put `new` after the node that `way` leads to: a child index per level,
    /// counted from the end when negative.
    pub fn insert_after(&mut self, way: &[i64], size: Option<f32>, new: PaneId) {
        let Some(root) = &self.root else {
            self.root = Some(Node::Pane(new));
            return;
        };
        let (mut node, mut path, mut after) = (root, Vec::new(), None);
        for index in way {
            let count = match node {
                Node::Pane(_) => 1,
                Node::Split { children, .. } => children.len(),
            } as i64;
            let index = if *index < 0 { count + (*index).max(-count) } else { (*index).min(count - 1) } as usize;
            path.extend(after.replace(index));
            match node {
                Node::Split { children, .. } => node = &children[index].1,
                Node::Pane(_) => break,
            }
        }
        let after = after.map_or(usize::MAX, |after| after + 1);
        self.insert_at(&path, after, size.unwrap_or(NEW_SIZE), new);
    }

    /// Put `new` before or after `target`, which gives it half its place, or
    /// all of them a part when they lie along `axis` already. Returns whether
    /// `target` was there.
    pub fn split(&mut self, target: PaneId, axis: Axis, before: bool, size: Option<f32>, new: PaneId) -> bool {
        let Some(mut path) = self.path_to(target) else { return false };
        let size = size.unwrap_or(NEW_SIZE);
        let is_sibling = !path.is_empty() && self.axis_at(&path[..path.len() - 1]) == axis;
        if is_sibling {
            let index = path.pop().unwrap_or_default();
            self.insert_at(&path, if before { index } else { index + 1 }, size, new);
        } else if let Some(node) = self.root.as_mut().and_then(|root| root.at_mut(&path)) {
            let mut children = vec![(NEW_SIZE, Node::Pane(target)), (size, Node::Pane(new))];
            if before {
                children.reverse();
            }
            *node = Node::Split { axis, children };
        }
        true
    }

    /// Put `new` exactly where `old` is.
    pub fn replace(&mut self, old: PaneId, new: PaneId) -> bool {
        let mut found = false;
        self.change_panes(|id| {
            if *id == old {
                (*id, found) = (new, true);
            }
        });
        found
    }

    /// Take a pane out; its siblings share its space.
    pub fn remove(&mut self, target: PaneId) {
        self.root = self.root.take().and_then(|root| root.without(target)).and_then(Node::tidy);
    }

    /// What dropping `moved` on a part of `target` does; none when it would
    /// stay where it is.
    pub fn drop_on(&self, moved: PaneId, target: PaneId, zone: Zone) -> Option<Drop> {
        let (from, to) = (self.path_to(moved)?, self.path_to(target)?);
        if moved == target {
            return None;
        }
        let (Zone::Side(direction) | Zone::Edge(direction)) = zone else { return Some(Drop::Swap(target)) };
        let axis = if matches!(direction, Direction::Left | Direction::Right) { Axis::Row } else { Axis::Column };
        let after = usize::from(matches!(direction, Direction::Right | Direction::Down));
        let (&index, parent) = to.split_last()?;
        let drop = if self.axis_at(parent) == axis {
            Drop::Insert { path: parent.to_vec(), index: index + after }
        } else if let (Zone::Edge(_), Some((&index, outer))) = (zone, parent.split_last()) {
            Drop::Insert { path: outer.to_vec(), index: index + after }
        } else {
            Drop::Insert { path: to.clone(), index: after }
        };
        let (&own, own_parent) = from.split_last()?;
        let stays =
            matches!(&drop, Drop::Insert { path, index } if path == own_parent && (own..=own + 1).contains(index));
        (!stays).then_some(drop)
    }

    pub fn apply(&mut self, moved: PaneId, drop: &Drop) {
        match drop {
            Drop::Swap(other) => self.change_panes(|id| {
                if *id == moved {
                    *id = *other;
                } else if *id == *other {
                    *id = moved;
                }
            }),
            Drop::Insert { path, index } => {
                // Within its split a pane keeps its size.
                let from = self.path_to(moved).unwrap_or_default();
                let (own, parent) = from.split_last().map_or((0, &[][..]), |(own, parent)| (*own, parent));
                let size = match self.root.as_ref().and_then(|root| root.at(parent)) {
                    Some(Node::Split { children, .. }) if parent == path => children[own].0,
                    _ => NEW_SIZE,
                };
                self.insert_at(path, *index, size, MOVING);
                self.remove(moved);
                self.replace(MOVING, moved);
            }
        }
    }

    /// Where to show that a dropped pane would go.
    pub fn preview(&self, drop: &Drop, area: Rect) -> Option<Rect> {
        let root = self.root.as_ref()?;
        let (path, index) = match drop {
            Drop::Swap(other) => return self.rect_at(&self.path_to(*other)?, area),
            Drop::Insert { path, index } => (path, *index),
        };
        let count = match root.at(path)? {
            Node::Pane(_) => 1,
            Node::Split { children, .. } => children.len(),
        };
        let beside = index.saturating_sub(1).min(count - 1);
        let nested: Vec<usize> = path.iter().copied().chain([beside]).collect();
        let rect = self.rect_at(&nested, area).or_else(|| self.rect_at(path, area))?;
        let axis = self.axis_at(path);
        let offset = match index {
            index if index <= beside => 0.0,
            index if index >= count => 0.5,
            // Between two: half of it on either.
            _ => 0.75,
        };
        let length = rect.length(axis);
        Some(rect.slice(axis, rect.start(axis) + length * offset, length / 2.0))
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
        let (rects, space) = self.share(axis, children, area);
        for (index, ((_, child), rect)) in children.iter().zip(rects).enumerate() {
            if index > 0 {
                let rect = area.slice(axis, rect.start(axis) - self.gap, self.gap);
                dividers.push(Divider { path: path.clone(), after: index - 1, axis, rect, space });
            }
            path.push(index);
            self.arrange_node(child, rect, path, panes, dividers);
            path.pop();
        }
    }

    /// The children's parts of `area`, and what they share without the gaps.
    fn share(&self, axis: Axis, children: &[(f32, Node)], area: Rect) -> (Vec<Rect>, f32) {
        let space = (area.length(axis) - self.gap * children.len().saturating_sub(1) as f32).max(0.0);
        let (total, mut at) = (total(children), area.start(axis));
        let rects = children.iter().map(|(size, _)| {
            let length = space * size / total;
            let rect = area.slice(axis, at, length);
            at += length + self.gap;
            rect
        });
        (rects.collect(), space)
    }

    fn rect_at(&self, path: &[usize], area: Rect) -> Option<Rect> {
        let (mut node, mut area) = (self.root.as_ref()?, area);
        for &index in path {
            let Node::Split { axis, children } = node else { return None };
            area = *self.share(*axis, children, area).0.get(index)?;
            node = &children[index].1;
        }
        Some(area)
    }

    /// Move a divider by `delta` points along its axis.
    pub fn drag(&mut self, divider: &Divider, delta: f32) {
        let node = self.root.as_mut().and_then(|root| root.at_mut(&divider.path));
        let Some(Node::Split { children, .. }) = node else { return };
        if divider.space <= 0.0 || divider.after + 1 >= children.len() {
            return;
        }
        let per_point = total(children) / divider.space;
        let (before, after) = (children[divider.after].0, children[divider.after + 1].0);
        let least = (MIN_PANE * per_point).min((before + after) / 2.0);
        let moved = (before + delta * per_point).clamp(least, before + after - least);
        children[divider.after].0 = moved;
        children[divider.after + 1].0 = before + after - moved;
    }

    /// What lies in a direction from the middle of a pane, as the panes lie in
    /// `area`.
    pub fn neighbour(&self, from: PaneId, direction: Direction, area: Rect) -> Neighbour {
        const STEP: f32 = 10.0;
        let (panes, _) = self.arrange(area);
        let Some((_, own)) = panes.iter().find(|(id, _)| *id == from) else { return Neighbour::Edge };
        let (mut x, mut y) = own.center();
        // The gaps belong to the panes beside them.
        let half = self.gap / 2.0;
        let wide = |rect: &Rect| Rect {
            x: rect.x - half,
            y: rect.y - half,
            width: rect.width + self.gap,
            height: rect.height + self.gap,
        };
        while area.contains(x, y) {
            if let Some((id, _)) = panes.iter().find(|(id, rect)| *id != from && wide(rect).contains(x, y)) {
                return Neighbour::Pane(*id);
            }
            match direction {
                Direction::Left => x -= STEP,
                Direction::Right => x += STEP,
                Direction::Up => y -= STEP,
                Direction::Down => y += STEP,
            }
        }
        Neighbour::Edge
    }

    fn path_to(&self, pane: PaneId) -> Option<Vec<usize>> {
        self.root.as_ref()?.path_to(pane)
    }

    /// The axis children of the node have, or would have if it is a pane:
    /// crosswise to the split it is in.
    fn axis_at(&self, path: &[usize]) -> Axis {
        match self.root.as_ref().and_then(|root| root.at(path)) {
            Some(Node::Split { axis, .. }) => *axis,
            _ => path.split_last().map_or(Axis::Row, |(_, parent)| self.axis_at(parent).across()),
        }
    }

    fn insert_at(&mut self, path: &[usize], index: usize, size: f32, new: PaneId) {
        let axis = self.axis_at(path);
        let Some(node) = self.root.as_mut().and_then(|root| root.at_mut(path)) else { return };
        if let Node::Pane(id) = node {
            *node = Node::Split { axis, children: vec![(NEW_SIZE, Node::Pane(*id))] };
        }
        if let Node::Split { children, .. } = node {
            children.insert(index.min(children.len()), (size, Node::Pane(new)));
        }
    }

    fn change_panes(&mut self, mut change: impl FnMut(&mut PaneId)) {
        if let Some(root) = &mut self.root {
            root.panes_mut(&mut change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 0.0, y: 0.0, width: 1010.0, height: 610.0 };
    const A: PaneId = PaneId(1);
    const B: PaneId = PaneId(2);
    const C: PaneId = PaneId(3);
    const D: PaneId = PaneId(4);

    /// A on the left; B above C on the right.
    fn three() -> Layout {
        let mut layout = Layout::new(10.0);
        layout.insert(A);
        assert!(layout.split(A, Axis::Row, false, None, B));
        assert!(layout.split(B, Axis::Column, false, None, C));
        layout
    }

    fn rect(layout: &Layout, pane: PaneId) -> Rect {
        layout.arrange(AREA).0.into_iter().find(|(id, _)| *id == pane).unwrap().1
    }

    /// Rows in brackets, columns in braces.
    fn shape(layout: &Layout) -> String {
        fn walk(node: &Node) -> String {
            match node {
                Node::Pane(id) => ["?", "A", "B", "C", "D", "E", "F", "G", "H"][id.0 as usize].to_string(),
                Node::Split { axis, children } => {
                    let inner: String = children.iter().map(|(_, child)| walk(child)).collect();
                    if *axis == Axis::Row { format!("[{inner}]") } else { format!("{{{inner}}}") }
                }
            }
        }
        layout.root.as_ref().map(walk).unwrap_or_default()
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
        let mut layout = Layout::new(0.0);
        layout.insert(A);
        layout.split(A, Axis::Row, false, None, B);
        layout.split(A, Axis::Row, false, None, C);
        layout.split(A, Axis::Row, true, None, D);
        assert_eq!(shape(&layout), "[DACB]");
        assert_eq!(rect(&layout, C).width, AREA.width / 4.0);
        assert!(!layout.split(PaneId(9), Axis::Row, false, None, PaneId(8)));
    }

    #[test]
    fn splitting_crosswise_shares_the_place_of_the_pane() {
        let mut layout = three();
        layout.split(A, Axis::Column, true, Some(30.0), D);
        assert_eq!(shape(&layout), "[{DA}{BC}]");
        assert_eq!(rect(&layout, D).height, 450.0);
        assert_eq!(rect(&layout, D).width, 500.0);
    }

    #[test]
    fn new_panes_go_where_wave_puts_them() {
        let mut layout = Layout::new(0.0);
        let shapes = ["A", "[AB]", "[ABC]", "[ABCD]", "[ABCDE]", "[ABCD{EF}]", "[ABC{DG}{EF}]", "[AB{CH}{DG}{EF}]"];
        for (index, expected) in shapes.into_iter().enumerate() {
            layout.insert(PaneId(index as u64 + 1));
            assert_eq!(shape(&layout), expected);
        }
    }

    #[test]
    fn panes_can_go_to_an_index() {
        for (way, expected) in [
            (&[0][..], "[AD{BC}]"),
            (&[1], "[A{BC}D]"),
            (&[9], "[A{BC}D]"),
            (&[-1], "[A{BC}D]"),
            (&[-2], "[AD{BC}]"),
            (&[1, 0], "[A{BDC}]"),
            (&[1, 1], "[A{BCD}]"),
            (&[0, 0], "[{AD}{BC}]"),
            (&[], "[A{BC}D]"),
        ] {
            let mut layout = three();
            layout.insert_after(way, Some(20.0), D);
            assert_eq!(shape(&layout), expected, "{way:?}");
        }
        let mut empty = Layout::new(0.0);
        empty.insert_after(&[0], None, A);
        assert_eq!(shape(&empty), "A");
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
    fn a_replacement_has_the_same_place() {
        let mut layout = three();
        let place = rect(&layout, B);
        assert!(layout.replace(B, D));
        assert!(!layout.replace(B, D));
        assert_eq!(rect(&layout, D), place);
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
        assert_eq!(layout.neighbour(B, Direction::Left, AREA), Neighbour::Pane(A));
        assert_eq!(layout.neighbour(C, Direction::Up, AREA), Neighbour::Pane(B));
        assert_eq!(layout.neighbour(B, Direction::Down, AREA), Neighbour::Pane(C));
        assert_eq!(layout.neighbour(A, Direction::Left, AREA), Neighbour::Edge);
        assert!(matches!(layout.neighbour(A, Direction::Right, AREA), Neighbour::Pane(B | C)));
    }

    #[test]
    fn the_part_of_a_pane_under_the_pointer() {
        use Direction::{Down, Left, Right, Up};
        let pane = Rect { x: 100.0, y: 100.0, width: 100.0, height: 200.0 };
        for (x, y, zone) in [
            (150.0, 200.0, Some(Zone::Center)),
            (150.0, 160.0, Some(Zone::Side(Up))),
            (150.0, 110.0, Some(Zone::Edge(Up))),
            (150.0, 240.0, Some(Zone::Side(Down))),
            (150.0, 299.0, Some(Zone::Edge(Down))),
            (125.0, 200.0, Some(Zone::Side(Left))),
            (101.0, 200.0, Some(Zone::Edge(Left))),
            (175.0, 200.0, Some(Zone::Side(Right))),
            (199.0, 200.0, Some(Zone::Edge(Right))),
            (99.0, 200.0, None),
        ] {
            assert_eq!(Zone::at(pane, x, y), zone, "{x} {y}");
        }
    }

    #[test]
    fn dropped_panes_go_beside_the_target_or_its_split() {
        use Direction::{Down, Left, Right, Up};
        for (moved, target, zone, expected) in [
            (A, B, Zone::Center, "[B{AC}]"),
            (A, B, Zone::Side(Up), "{ABC}"),
            (A, B, Zone::Side(Down), "{BAC}"),
            (A, B, Zone::Side(Right), "{[BA]C}"),
            (A, B, Zone::Side(Left), "{[AB]C}"),
            (A, B, Zone::Edge(Right), "[{BC}A]"),
            (C, A, Zone::Side(Up), "[{CA}B]"),
            (C, A, Zone::Edge(Up), "[{CA}B]"),
            (C, A, Zone::Side(Left), "[CAB]"),
            (C, B, Zone::Edge(Left), "[ACB]"),
            (C, B, Zone::Side(Up), "[A{CB}]"),
        ] {
            let mut layout = three();
            let drop = layout.drop_on(moved, target, zone).unwrap();
            layout.apply(moved, &drop);
            assert_eq!(shape(&layout), expected, "{moved:?} {target:?} {zone:?}");
        }
    }

    #[test]
    fn dropping_a_pane_where_it_is_does_nothing() {
        let layout = three();
        for (moved, target, zone) in [
            (A, A, Zone::Center),
            (A, B, Zone::Edge(Direction::Left)),
            (B, C, Zone::Side(Direction::Up)),
            (C, B, Zone::Side(Direction::Down)),
        ] {
            assert_eq!(layout.drop_on(moved, target, zone), None, "{moved:?} {target:?} {zone:?}");
        }
    }

    #[test]
    fn the_preview_shows_the_half_a_pane_goes_to() {
        let mut layout = Layout::new(0.0);
        [A, B, C].into_iter().for_each(|pane| layout.insert(pane));
        let area = Rect { x: 0.0, y: 0.0, width: 1200.0, height: 600.0 };
        let preview =
            |moved, target, zone| layout.preview(&layout.drop_on(moved, target, zone).unwrap(), area).unwrap();
        assert_eq!(preview(A, C, Zone::Center), Rect { x: 800.0, y: 0.0, width: 400.0, height: 600.0 });
        assert_eq!(preview(A, C, Zone::Side(Direction::Right)).x, 1000.0);
        assert_eq!(preview(C, A, Zone::Side(Direction::Left)), Rect { x: 0.0, y: 0.0, width: 200.0, height: 600.0 });
        assert_eq!(preview(C, A, Zone::Side(Direction::Right)).x, 300.0);
        let below = Rect { x: 0.0, y: 300.0, width: 400.0, height: 300.0 };
        assert_eq!(preview(C, A, Zone::Side(Direction::Down)), below);
    }

    fn block(pane: PaneId) -> Option<String> {
        Some(format!("block-{}", pane.0))
    }

    fn pane(block: &str) -> Option<PaneId> {
        block.strip_prefix("block-")?.parse().ok().map(PaneId)
    }

    #[test]
    fn a_split_within_its_own_axis_becomes_part_of_it() {
        let mut layout = three();
        layout.split(C, Axis::Row, false, None, D);
        layout.remove(B);
        let (panes, dividers) = layout.arrange(Rect { width: 1020.0, ..AREA });
        assert_eq!(panes.iter().map(|(_, rect)| rect.width).collect::<Vec<_>>(), [500.0, 250.0, 250.0]);
        assert!(dividers.iter().all(|divider| divider.path.is_empty()));
    }

    #[test]
    fn wave_stores_the_tree_its_own_way() {
        let layout = three();
        let leaf = |block: &str, direction: &str| {
            serde_json::json!({
                "id": block, "data": { "blockId": block }, "flexDirection": direction, "size": 10.0
            })
        };
        let expected = serde_json::json!({
            "id": "split", "flexDirection": "row", "size": 10.0, "children": [
                leaf("block-1", "column"),
                { "id": "split-1", "flexDirection": "column", "size": 10.0,
                  "children": [leaf("block-2", "row"), leaf("block-3", "row")] },
            ]
        });
        let stored = layout.to_wave(block);
        assert_eq!(stored, expected);
        let (again, _) = Layout::from_wave(stored, 10.0, pane);
        assert_eq!(again.arrange(AREA), layout.arrange(AREA));
    }

    #[test]
    fn panes_without_a_block_are_not_stored() {
        let stored = three().to_wave(|pane| block(pane).filter(|_| pane != B));
        assert_eq!(Layout::from_wave(stored, 10.0, pane).0.panes(), [A, C]);
        assert_eq!(three().to_wave(|_| None), Value::Null);
    }

    #[test]
    fn a_stored_tree_may_be_anything() {
        for (tree, panes) in [
            (Value::Null, vec![]),
            (serde_json::json!("nonsense"), vec![]),
            (serde_json::json!({ "id": "x", "children": [], "flexDirection": "row", "size": 1 }), vec![]),
            (
                serde_json::json!({ "id": "x", "flexDirection": "row", "size": 1, "children": [
                    { "id": "a", "data": { "blockId": "block-1" }, "size": 0 },
                    { "id": "b", "data": { "blockId": "gone" }, "size": 5 },
                    { "id": "c", "data": { "blockId": "block-3" }, "size": -3 },
                ] }),
                vec![A, C],
            ),
        ] {
            let (layout, names) = Layout::from_wave(tree, 10.0, pane);
            assert_eq!(layout.panes(), panes);
            assert!(layout.arrange(AREA).0.iter().all(|(_, rect)| rect.width >= 500.0));
            assert!(names.is_empty() || names == [("a".to_string(), A), ("c".to_string(), C)]);
        }
    }
}
