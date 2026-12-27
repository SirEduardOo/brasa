//! Árbol binario de paneles divididos.

pub type PaneId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    /// Paneles uno al lado del otro.
    Row,
    /// Paneles uno encima del otro.
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug)]
pub enum Node {
    Leaf(PaneId),
    Split { axis: Axis, ratio: f32, a: Box<Node>, b: Box<Node> },
}

impl Node {
    pub fn contains(&self, id: PaneId) -> bool {
        match self {
            Node::Leaf(p) => *p == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    pub fn first(&self) -> PaneId {
        match self {
            Node::Leaf(p) => *p,
            Node::Split { a, .. } => a.first(),
        }
    }

    #[cfg(test)]
    pub fn leaves(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Leaf(p) => out.push(*p),
            Node::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            },
        }
    }

    pub fn split(&mut self, target: PaneId, new: PaneId, axis: Axis) -> bool {
        match self {
            Node::Leaf(p) if *p == target => {
                *self = Node::Split {
                    axis,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(target)),
                    b: Box::new(Node::Leaf(new)),
                };
                true
            },
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => a.split(target, new, axis) || b.split(target, new, axis),
        }
    }

    /// Quita un panel; su hermano ocupa el espacio. `None` si no queda ninguno.
    pub fn remove(self, id: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(p) => (p != id).then_some(Node::Leaf(p)),
            Node::Split { axis, ratio, a, b } => match (a.remove(id), b.remove(id)) {
                (Some(a), Some(b)) => {
                    Some(Node::Split { axis, ratio, a: Box::new(a), b: Box::new(b) })
                },
                (one, other) => one.or(other),
            },
        }
    }

    pub fn rects(&self, r: Rect, gap: f32, out: &mut Vec<(PaneId, Rect)>) {
        match self {
            Node::Leaf(p) => out.push((*p, r)),
            Node::Split { axis: Axis::Row, ratio, a, b } => {
                let w = ((r.w - gap) * ratio).round();
                a.rects(Rect { w, ..r }, gap, out);
                b.rects(Rect { x: r.x + w + gap, w: r.w - w - gap, ..r }, gap, out);
            },
            Node::Split { axis: Axis::Column, ratio, a, b } => {
                let h = ((r.h - gap) * ratio).round();
                a.rects(Rect { h, ..r }, gap, out);
                b.rects(Rect { y: r.y + h + gap, h: r.h - h - gap, ..r }, gap, out);
            },
        }
    }

    /// Mueve el divisor más cercano al panel en la dirección indicada.
    pub fn nudge(&mut self, id: PaneId, dir: Dir, step: f32) -> bool {
        let Node::Split { axis, ratio, a, b } = self else { return false };
        let child = if a.contains(id) {
            a
        } else if b.contains(id) {
            b
        } else {
            return false;
        };
        if child.nudge(id, dir, step) {
            return true;
        }
        let delta = match (axis, dir) {
            (Axis::Row, Dir::Left) | (Axis::Column, Dir::Up) => -step,
            (Axis::Row, Dir::Right) | (Axis::Column, Dir::Down) => step,
            _ => return false,
        };
        *ratio = (*ratio + delta).clamp(0.1, 0.9);
        true
    }
}

/// Panel vecino más próximo en una dirección.
pub fn neighbor(rects: &[(PaneId, Rect)], from: PaneId, dir: Dir) -> Option<PaneId> {
    let r = rects.iter().find(|(id, _)| *id == from)?.1;
    let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| a1.min(b1) - a0.max(b0);
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, o)| {
            let (dist, shared) = match dir {
                Dir::Left => (r.x - (o.x + o.w), overlap(r.y, r.y + r.h, o.y, o.y + o.h)),
                Dir::Right => (o.x - (r.x + r.w), overlap(r.y, r.y + r.h, o.y, o.y + o.h)),
                Dir::Up => (r.y - (o.y + o.h), overlap(r.x, r.x + r.w, o.x, o.x + o.w)),
                Dir::Down => (o.y - (r.y + r.h), overlap(r.x, r.x + r.w, o.x, o.x + o.w)),
            };
            (dist >= 0.0 && shared > 0.0).then_some((*id, dist, shared))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(id, ..)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = Rect { x: 0.0, y: 0.0, w: 101.0, h: 101.0 };

    /// 1 a la izquierda; 2 sobre 3 a la derecha.
    fn tree() -> Node {
        let mut n = Node::Leaf(1);
        assert!(n.split(1, 2, Axis::Row));
        assert!(n.split(2, 3, Axis::Column));
        n
    }

    fn rects(n: &Node) -> Vec<(PaneId, Rect)> {
        let mut v = vec![];
        n.rects(R, 1.0, &mut v);
        v
    }

    #[test]
    fn splits_fill_the_area() {
        let area: f32 = rects(&tree()).iter().map(|(_, r)| r.w * r.h).sum();
        // Total menos el divisor vertical (101) y el horizontal (50).
        assert_eq!(area, 101.0 * 101.0 - 101.0 - 50.0);
    }

    #[test]
    fn neighbors() {
        let r = rects(&tree());
        assert_eq!(neighbor(&r, 3, Dir::Left), Some(1));
        assert_eq!(neighbor(&r, 3, Dir::Up), Some(2));
        assert_eq!(neighbor(&r, 2, Dir::Down), Some(3));
        assert_eq!(neighbor(&r, 1, Dir::Left), None);
        assert!(matches!(neighbor(&r, 1, Dir::Right), Some(2 | 3)));
    }

    #[test]
    fn remove_collapses() {
        let n = tree().remove(1).unwrap();
        let mut l = vec![];
        n.leaves(&mut l);
        assert_eq!(l, [2, 3]);
        let n = n.remove(2).unwrap();
        assert_eq!(rects(&n), [(3, R)]);
        assert!(n.remove(3).is_none());
    }

    #[test]
    fn nudge_moves_matching_divider() {
        let mut n = tree();
        assert!(n.nudge(3, Dir::Left, 0.1));
        assert_eq!(rects(&n)[0].1.w, 40.0);
        assert!(!n.nudge(1, Dir::Up, 0.1));
    }
}
