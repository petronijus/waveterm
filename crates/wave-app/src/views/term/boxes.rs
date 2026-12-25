//! Lines and blocks that must meet those of the next cell. Glyphs of a font do
//! so only when the cell has exactly their size, so these are drawn.

use gpui_kit::*;

/// The lines that go left, up, right and down from the middle.
type Arms = [u8; 4];

const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// Whether [`paint`] draws it. Diagonals are left to the font.
pub fn is_drawn(sign: char) -> bool {
    matches!(sign, '\u{2580}'..='\u{259f}' | '\u{256d}'..='\u{2570}') || arms(sign).is_some() || dashes(sign).is_some()
}

pub fn paint(sign: char, cell: Bounds<Pixels>, color: Hsla, scale: f32, window: &mut Window) {
    if let '\u{256d}'..='\u{2570}' = sign {
        match arc(sign, cell, scale) {
            Ok(arc) => window.paint_path(arc, color),
            Err(error) => tracing::warn!(%error, "a round corner is missing"),
        }
        return;
    }
    for (part, opacity) in parts(sign, cell.size, scale) {
        window.paint_quad(fill(Bounds::new(cell.origin + part.origin, part.size), color.opacity(opacity)));
    }
}

/// What a sign is made of, in its cell, with how much of the colour each has.
fn parts(sign: char, cell: Size<Pixels>, scale: f32) -> Vec<(Bounds<Pixels>, f32)> {
    let snap = |length: Pixels| (length * scale).round() / scale;
    let area = |left: Pixels, top: Pixels, right: Pixels, bottom: Pixels| {
        Bounds::from_corners(point(snap(left), snap(top)), point(snap(right), snap(bottom)))
    };
    let zero = px(0.0);
    let (width, height) = (cell.width, cell.height);
    let eighths = |length: Pixels, count: u32| length * (count as f32 / 8.0);
    let light = light(width, scale);
    let thickness = |strength: u8| if strength == HEAVY { light * 2.0 } else { light };
    let middle = (snap((width - light) / 2.0), snap((height - light) / 2.0));

    let code = sign as u32;
    let solid = match code {
        0x2580 => Some(area(zero, zero, width, height / 2.0)),
        0x2581..=0x2588 => Some(area(zero, height - eighths(height, code - 0x2580), width, height)),
        0x2589..=0x258f => Some(area(zero, zero, eighths(width, 0x2590 - code), height)),
        0x2590 => Some(area(width / 2.0, zero, width, height)),
        0x2594 => Some(area(zero, zero, width, eighths(height, 1))),
        0x2595 => Some(area(width - eighths(width, 1), zero, width, height)),
        _ => None,
    };
    if let Some(solid) = solid {
        return vec![(solid, 1.0)];
    }
    if let 0x2591..=0x2593 = code {
        return vec![(area(zero, zero, width, height), (code - 0x2590) as f32 / 4.0)];
    }
    if let 0x2596..=0x259f = code {
        // Upper left, upper right, lower left and lower right.
        let quarters: u8 =
            [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111][(code - 0x2596) as usize];
        let places = [(0b1000, 0.0, 0.0), (0b0100, 0.5, 0.0), (0b0010, 0.0, 0.5), (0b0001, 0.5, 0.5)];
        let wanted = places.into_iter().filter(|(bit, ..)| quarters & bit != 0);
        return wanted
            .map(|(_, x, y)| (area(width * x, height * y, width * (x + 0.5), height * (y + 0.5)), 1.0))
            .collect();
    }
    if let Some((count, is_row, strength)) = dashes(sign) {
        let line = thickness(strength);
        let length = if is_row { width } else { height };
        let step = length / count as f32;
        let gap = snap(step / 3.0).max(px(1.0) / scale);
        return (0..count)
            .map(|index| {
                let (start, end) = (step * index as f32 + gap / 2.0, step * (index + 1) as f32 - gap / 2.0);
                let part = match is_row {
                    true => area(start, middle.1, end, middle.1 + line),
                    false => area(middle.0, start, middle.0 + line, end),
                };
                (part, 1.0)
            })
            .collect();
    }
    let Some(arms) = arms(sign) else { return Vec::new() };
    let mut parts = Vec::new();
    // Lying, then standing: the same with the axes exchanged.
    for (is_row, [back, across_back, forth, across_forth]) in
        [(true, arms), (false, [arms[1], arms[0], arms[3], arms[2]])]
    {
        let (length, along, across) = if is_row { (width, middle.0, middle.1) } else { (height, middle.1, middle.0) };
        let mut line = |from: Pixels, to: Pixels, side: Pixels, thickness: Pixels| {
            parts.push(match is_row {
                true => area(from, side, to, side + thickness),
                false => area(side, from, side + thickness, to),
            });
        };
        let reach = Reach { along, light, across_back, across_forth, is_through: back == forth };
        for (strength, is_back) in [(back, true), (forth, false)] {
            let (start, end) = if is_back { (px(0.0), reach.end(None)) } else { (reach.start(None), length) };
            match strength {
                LIGHT => line(start, end, across, light),
                HEAVY => line(start, end, across - light / 2.0, light * 2.0),
                DOUBLE => {
                    for (beside, side) in [(across_back, across - light), (across_forth, across + light)] {
                        let (start, end) = if is_back {
                            (px(0.0), reach.end(Some(beside)))
                        } else {
                            (reach.start(Some(beside)), length)
                        };
                        line(start, end, side, light);
                    }
                }
                _ => {}
            }
        }
    }
    parts.into_iter().map(|part| (part, 1.0)).collect()
}

/// How far a line goes into the middle, where others may cross it.
struct Reach {
    /// Where the light line across begins.
    along: Pixels,
    light: Pixels,
    across_back: u8,
    across_forth: u8,
    /// It goes on at the other side as it is here.
    is_through: bool,
}

impl Reach {
    /// Where a line from the start of the cell ends. `beside` is the arm across
    /// on the side of this half of a double line: they turn the corner together.
    fn end(&self, beside: Option<u8>) -> Pixels {
        if beside == Some(DOUBLE) { self.along } else { self.along + self.light + self.margin() }
    }

    fn start(&self, beside: Option<u8>) -> Pixels {
        if beside == Some(DOUBLE) { self.along + self.light } else { self.along - self.margin() }
    }

    fn margin(&self) -> Pixels {
        let has = |strength| self.across_back == strength || self.across_forth == strength;
        if has(HEAVY) {
            return self.light / 2.0;
        }
        // What only touches a double line ends at its nearer half.
        let is_crossed = self.across_back == self.across_forth;
        match has(DOUBLE) {
            true if !is_crossed || self.is_through => self.light,
            true => -self.light * 2.0,
            false => px(0.0),
        }
    }
}

fn light(width: Pixels, scale: f32) -> Pixels {
    (width * scale / 8.0).round().max(px(1.0)) / scale
}

/// A round corner, from the middle of one side to that of the next.
fn arc(sign: char, cell: Bounds<Pixels>, scale: f32) -> anyhow::Result<Path> {
    let (is_left, is_up) = match sign {
        '\u{256d}' => (false, false),
        '\u{256e}' => (true, false),
        '\u{256f}' => (true, true),
        _ => (false, true),
    };
    let (width, height) = (cell.size.width, cell.size.height);
    let light = light(width, scale);
    let snap = |length: Pixels| (length * scale).round() / scale;
    let middle = point(snap((width - light) / 2.0) + light / 2.0, snap((height - light) / 2.0) + light / 2.0);
    let radius = (width / 2.0).min(height / 2.0);
    let (side, across) = if is_left { (px(0.0), -radius) } else { (width, radius) };
    let (end, along) = if is_up { (px(0.0), -radius) } else { (height, radius) };
    let mut path = PathBuilder::stroke(light);
    path.move_to(cell.origin + point(middle.x, end));
    path.line_to(cell.origin + point(middle.x, middle.y + along));
    path.curve_to(cell.origin + point(middle.x + across, middle.y), cell.origin + middle);
    path.line_to(cell.origin + point(side, middle.y));
    path.build()
}

/// How many dashes, whether they are in a row, and how strong.
fn dashes(sign: char) -> Option<(usize, bool, u8)> {
    let (first, count) = match sign {
        '\u{2504}'..='\u{2507}' => (0x2504, 3),
        '\u{2508}'..='\u{250b}' => (0x2508, 4),
        '\u{254c}'..='\u{254f}' => (0x254c, 2),
        _ => return None,
    };
    let index = sign as u32 - first;
    Some((count, index < 2, 1 + (index % 2) as u8))
}

fn arms(sign: char) -> Option<Arms> {
    #[rustfmt::skip]
    const FROM_2500: [Arms; 4] = [[1, 0, 1, 0], [2, 0, 2, 0], [0, 1, 0, 1], [0, 2, 0, 2]];
    #[rustfmt::skip]
    const FROM_250C: [Arms; 64] = [
        [0,0,1,1], [0,0,2,1], [0,0,1,2], [0,0,2,2], [1,0,0,1], [2,0,0,1], [1,0,0,2], [2,0,0,2],
        [0,1,1,0], [0,1,2,0], [0,2,1,0], [0,2,2,0], [1,1,0,0], [2,1,0,0], [1,2,0,0], [2,2,0,0],
        [0,1,1,1], [0,1,2,1], [0,2,1,1], [0,1,1,2], [0,2,1,2], [0,2,2,1], [0,1,2,2], [0,2,2,2],
        [1,1,0,1], [2,1,0,1], [1,2,0,1], [1,1,0,2], [1,2,0,2], [2,2,0,1], [2,1,0,2], [2,2,0,2],
        [1,0,1,1], [2,0,1,1], [1,0,2,1], [2,0,2,1], [1,0,1,2], [2,0,1,2], [1,0,2,2], [2,0,2,2],
        [1,1,1,0], [2,1,1,0], [1,1,2,0], [2,1,2,0], [1,2,1,0], [2,2,1,0], [1,2,2,0], [2,2,2,0],
        [1,1,1,1], [2,1,1,1], [1,1,2,1], [2,1,2,1], [1,2,1,1], [1,1,1,2], [1,2,1,2], [2,2,1,1],
        [1,2,2,1], [2,1,1,2], [1,1,2,2], [2,2,2,1], [2,1,2,2], [2,2,1,2], [1,2,2,2], [2,2,2,2],
    ];
    #[rustfmt::skip]
    const FROM_2574: [Arms; 12] = [
        [1,0,0,0], [0,1,0,0], [0,0,1,0], [0,0,0,1], [2,0,0,0], [0,2,0,0], [0,0,2,0], [0,0,0,2],
        [1,0,2,0], [0,1,0,2], [2,0,1,0], [0,2,0,1],
    ];
    #[rustfmt::skip]
    const FROM_2550: [Arms; 29] = [
        [3,0,3,0], [0,3,0,3], [0,0,3,1], [0,0,1,3], [0,0,3,3], [3,0,0,1], [1,0,0,3], [3,0,0,3],
        [0,1,3,0], [0,3,1,0], [0,3,3,0], [3,1,0,0], [1,3,0,0], [3,3,0,0], [0,1,3,1], [0,3,1,3],
        [0,3,3,3], [3,1,0,1], [1,3,0,3], [3,3,0,3], [3,0,3,1], [1,0,1,3], [3,0,3,3], [3,1,3,0],
        [1,3,1,0], [3,3,3,0], [3,1,3,1], [1,3,1,3], [3,3,3,3],
    ];
    let at = |first: u32| (sign as u32 - first) as usize;
    match sign {
        '\u{2500}'..='\u{2503}' => Some(FROM_2500[at(0x2500)]),
        '\u{250c}'..='\u{254b}' => Some(FROM_250C[at(0x250c)]),
        '\u{2550}'..='\u{256c}' => Some(FROM_2550[at(0x2550)]),
        '\u{2574}'..='\u{257f}' => Some(FROM_2574[at(0x2574)]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, Pixels, Size, point, px, size};

    use super::{is_drawn, parts};

    const CELL: Size<Pixels> = Size { width: px(8.0), height: px(16.0) };

    /// Which sides of the cell the sign reaches: left, top, right and bottom.
    fn reached(sign: char) -> String {
        let parts: Vec<_> = parts(sign, CELL, 2.0).into_iter().map(|(part, _)| part).collect();
        let any = |test: fn(&Bounds<Pixels>) -> bool| parts.iter().any(test);
        [
            ("l", any(|part| part.left() <= px(0.0))),
            ("t", any(|part| part.top() <= px(0.0))),
            ("r", any(|part| part.right() >= CELL.width)),
            ("b", any(|part| part.bottom() >= CELL.height)),
        ]
        .into_iter()
        .filter_map(|(side, is_reached)| is_reached.then_some(side))
        .collect()
    }

    #[test]
    fn signs_reach_the_neighbours_they_connect_to() {
        for (sign, sides) in [
            ('─', "lr"),
            ('│', "tb"),
            ('┌', "rb"),
            ('┐', "lb"),
            ('└', "tr"),
            ('┘', "lt"),
            ('├', "trb"),
            ('┤', "ltb"),
            ('┬', "lrb"),
            ('┴', "ltr"),
            ('┼', "ltrb"),
            ('╋', "ltrb"),
            ('┏', "rb"),
            ('┛', "lt"),
            ('╴', "l"),
            ('╷', "b"),
            ('█', "ltrb"),
            ('▀', "ltr"),
            ('▄', "lrb"),
            ('▌', "ltb"),
            ('▐', "trb"),
            ('▖', "lb"),
            ('▝', "tr"),
            ('▚', "ltrb"),
            ('▔', "ltr"),
            ('▁', "lrb"),
            ('═', "lr"),
            ('║', "tb"),
            ('╔', "rb"),
            ('╝', "lt"),
            ('╠', "trb"),
            ('╬', "ltrb"),
            ('╧', "ltr"),
            ('╫', "ltrb"),
        ] {
            assert!(is_drawn(sign), "{sign}");
            assert_eq!(reached(sign), sides, "{sign}");
        }
        for sign in ['a', '╱', '■'] {
            assert!(!is_drawn(sign), "{sign}");
        }
    }

    /// The cell with a one for every pixel that is drawn.
    fn picture(sign: char) -> Vec<String> {
        let cell = size(px(7.0), px(7.0));
        let parts = parts(sign, cell, 1.0);
        let is_on = |x: usize, y: usize| {
            let middle = point(px(x as f32 + 0.5), px(y as f32 + 0.5));
            parts.iter().any(|(part, _)| part.contains(&middle))
        };
        (0..7).map(|y| (0..7).map(|x| if is_on(x, y) { '#' } else { '.' }).collect()).collect()
    }

    #[test]
    fn double_lines_turn_and_cross_as_two() {
        let [corner, cross, end] = ['╔', '╬', '╢'].map(picture);
        assert_eq!(corner, [".......", ".......", "..#####", "..#....", "..#.###", "..#.#..", "..#.#.."]);
        assert_eq!(cross, ["..#.#..", "..#.#..", "###.###", ".......", "###.###", "..#.#..", "..#.#.."]);
        assert_eq!(end, ["..#.#..", "..#.#..", "..#.#..", "###.#..", "..#.#..", "..#.#..", "..#.#.."]);
        assert_eq!(picture('╪')[3], "...#...");
        assert_eq!(picture('╤')[4..], ["#######", "...#...", "...#..."]);
    }

    #[test]
    fn halves_and_dashes_have_their_size() {
        let of = |sign| parts(sign, CELL, 1.0);
        assert_eq!(of('▄')[0].0, Bounds::new(point(px(0.0), px(8.0)), size(px(8.0), px(8.0))));
        assert_eq!(of('▎')[0].0.size.width, px(2.0));
        assert_eq!((of('┄').len(), of('┊').len(), of('╌').len(), of('▟').len()), (3, 4, 2, 3));
        assert_eq!(of('▒')[0].1, 0.5);
    }
}
