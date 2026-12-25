//! Draws one chart: the total as a filled line, the others as lines over it,
//! the axes, and the values under the pointer.

use std::rc::Rc;

use gpui_kit::base::plot::shape::{Area, Line};
use gpui_kit::base::plot::{Curve, Grid};
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use wave_backend::rpc::TimeSeriesData;

use super::series::Series;
use crate::theme::Colors;

const MARGIN: Edges<Pixels> = Edges { top: px(24.0), right: px(20.0), bottom: px(26.0), left: px(40.0) };
const TEXT: Pixels = px(10.0);
const LINE: Pixels = px(14.0);
/// Between two labels of an axis, about.
const X_STEP: f32 = 80.0;
const Y_STEP: f32 = 35.0;
/// The pointer shows the nearest sample if it is this near.
const REACH: f32 = 40.0;
/// Whole numbers of seconds that people count in.
const SECONDS: [i64; 15] = [1, 2, 5, 10, 15, 20, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200];

/// One line and its look.
pub struct Drawn {
    pub key: String,
    pub series: Series,
    pub pieces: Vec<Vec<(i64, f64)>>,
}

pub struct Plot {
    /// Empty for a chart that is alone in its pane.
    pub title: SharedString,
    pub lines: Vec<Drawn>,
    pub span: (i64, i64),
    pub highest: f64,
    /// Under the pointer, whose place in the window this is.
    pub pointer: Option<Point<Pixels>>,
    pub nearest: Rc<dyn Fn(i64) -> Option<TimeSeriesData>>,
}

/// Where values are in the frame, whose corner is the origin.
struct Scale {
    size: Size<Pixels>,
    span: (i64, i64),
    highest: f64,
}

impl Scale {
    fn x(&self, ts: i64) -> f32 {
        let part = (ts - self.span.0) as f64 / (self.span.1 - self.span.0).max(1) as f64;
        (part * f64::from(self.size.width.as_f32())) as f32
    }

    fn y(&self, value: f64) -> f32 {
        ((1.0 - value / self.highest) * f64::from(self.size.height.as_f32())) as f32
    }

    fn time(&self, x: f32) -> i64 {
        let part = f64::from(x) / f64::from(self.size.width.as_f32().max(1.0));
        self.span.0 + (part * (self.span.1 - self.span.0) as f64) as i64
    }
}

impl Plot {
    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let frame =
            bounds.extend(Edges { top: -MARGIN.top, right: -MARGIN.right, bottom: -MARGIN.bottom, left: -MARGIN.left });
        let (Some(total), true) = (self.lines.first(), frame.size.width > px(0.0) && frame.size.height > px(0.0))
        else {
            return;
        };
        let scale = Scale { size: frame.size, span: self.span, highest: self.highest };
        self.paint_axes(&scale, frame, bounds, window, cx);
        self.paint_lines(&scale, frame, total, window);
        if !self.title.is_empty() {
            let title = shaped(&self.title, Colors::get(cx).grey_text, window);
            paint(&title, frame.origin + point(px(4.0), px(-2.0)), window, cx);
        }
        self.paint_pointer(&scale, frame, bounds, total, window, cx);
    }

    fn paint_axes(
        &self,
        scale: &Scale,
        frame: Bounds<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let colors = Colors::get(cx);
        let color = colors.secondary_text;
        let (width, height) = (frame.size.width.as_f32(), frame.size.height.as_f32());
        let times = time_ticks(self.span, (width / X_STEP) as usize);
        let values = ticks(self.highest, (height / Y_STEP) as usize);
        Grid::new()
            .x(times.iter().map(|ts| px(scale.x(*ts))).collect::<Vec<_>>())
            .y(values.iter().map(|value| px(scale.y(*value))).collect::<Vec<_>>())
            .stroke(colors.border)
            .paint(&frame, window);
        for value in values {
            let label = shaped(&value.to_string().into(), color, window);
            let at = point(frame.left() - px(6.0) - label.width(), frame.top() + px(scale.y(value)) - LINE / 2.0);
            paint(&label, at, window, cx);
        }
        for ts in times {
            let label = shaped(&clock(ts).into(), color, window);
            let x = frame.left() + px(scale.x(ts)) - label.width() / 2.0;
            // The last one may not run into the window's edge.
            let x = x.min(bounds.right() - label.width());
            paint(&label, point(x, frame.bottom() + px(5.0)), window, cx);
        }
        let unit = self.lines.first().map_or("", |line| line.series.unit);
        let label = shaped(&format!("↑ {unit}").into(), color, window);
        paint(&label, bounds.origin + point(px(6.0), px(2.0)), window, cx);
    }

    fn paint_lines(&self, scale: &Scale, frame: Bounds<Pixels>, total: &Drawn, window: &mut Window) {
        let placed = |piece: &Vec<(i64, f64)>| -> Vec<(f32, f32)> {
            piece.iter().map(|(ts, value)| (scale.x(*ts), scale.y(*value))).collect()
        };
        let color = total.series.color;
        let fill = linear_gradient(
            180.0,
            linear_color_stop(color.opacity(0.7), 0.0),
            linear_color_stop(color.opacity(0.0), 1.0),
        );
        for piece in &total.pieces {
            Area::new()
                .data(placed(piece))
                .x(|(x, _)| Some(*x))
                .y1(|(_, y)| Some(*y))
                .y0(frame.size.height.as_f32())
                .fill(fill)
                .stroke(transparent_black())
                .curve(Curve::Linear)
                .paint(&frame, window);
        }
        for line in &self.lines {
            for piece in &line.pieces {
                Line::new()
                    .data(placed(piece))
                    .x(|(x, _)| Some(*x))
                    .y(|(_, y)| Some(*y))
                    .stroke(line.series.color)
                    .stroke_width(px(2.0))
                    .curve(Curve::Linear)
                    .paint(&frame, window);
            }
        }
    }

    fn paint_pointer(
        &self,
        scale: &Scale,
        frame: Bounds<Pixels>,
        bounds: Bounds<Pixels>,
        total: &Drawn,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(pointer) = self.pointer.filter(|at| bounds.contains(at)) else { return };
        let x = (pointer.x - frame.left()).as_f32();
        let Some(sample) = (self.nearest)(scale.time(x)) else { return };
        let Some(value) = sample.values.get(&total.key) else { return };
        let (at_x, at_y) = (scale.x(sample.ts), scale.y(*value));
        if (at_x - x).abs() > REACH {
            return;
        }
        let colors = Colors::get(cx);
        let at = frame.origin + point(px(at_x), px(at_y));
        Grid::new()
            .x([px(at_x)])
            .y([px(at_y)])
            .stroke(colors.grey_text)
            .dash_array(&[px(2.0), px(2.0)])
            .paint(&frame, window);
        let dot = Bounds::centered_at(at, size(px(7.0), px(7.0)));
        window.paint_quad(
            fill(dot, total.series.color).corner_radii(px(3.5)).border_widths(px(1.0)).border_color(colors.text),
        );

        let known = self.lines.iter().filter_map(|line| Some((&line.series, sample.values.get(&line.key)?)));
        let mut texts = vec![clock(sample.ts)];
        texts.extend(known.map(|(series, value)| {
            let Series { name, unit, decimals, .. } = series;
            format!("{name}: {value:.decimals$}{unit}")
        }));
        let texts: Vec<_> = texts.into_iter().map(|text| shaped(&text.into(), colors.text, window)).collect();
        let padding = px(5.0);
        let width = texts.iter().map(|text| text.width()).fold(px(0.0), Pixels::max) + padding * 2.0;
        let height = LINE * texts.len() as f32 + padding * 2.0;
        // Above the point, below it when there is no room, and always inside.
        let above = at.y - height - px(12.0);
        let y = if above >= bounds.top() { above } else { (at.y + px(12.0)).min(bounds.bottom() - height) };
        let x = (at.x - width / 2.0).min(bounds.right() - width).max(bounds.left());
        let tip = Bounds::new(point(x, y), size(width, height));
        window.paint_quad(
            fill(tip, colors.background).corner_radii(px(4.0)).border_widths(px(1.0)).border_color(colors.border),
        );
        for (line, text) in texts.iter().enumerate() {
            paint(text, tip.origin + point(padding, padding + LINE * line as f32), window, cx);
        }
    }
}

fn shaped(text: &SharedString, color: Hsla, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(text.clone(), TEXT, &[run], None)
}

fn paint(line: &ShapedLine, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if let Err(error) = line.paint(at, LINE, TextAlign::Left, None, window, cx) {
        tracing::debug!(%error, "a label is not drawn");
    }
}

fn clock(ts: i64) -> String {
    let time = Timestamp::from_millisecond(ts).unwrap_or_default().to_zoned_datetime(TimeZone::system());
    time.strftime("%H:%M:%S").to_string()
}

/// Round values from 0 up to `highest`, about `count` of them.
fn ticks(highest: f64, count: usize) -> Vec<f64> {
    let rough = highest / count.max(1) as f64;
    let magnitude = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|part| part * magnitude).find(|step| *step >= rough * 0.999);
    let step = step.unwrap_or(rough);
    let last = (highest / step * 1.0001).floor() as usize;
    // Through a string, so that 0.1 × 3 is not 0.30000000000000004.
    (0..=last).map(|at| format!("{:.6}", at as f64 * step).parse().unwrap_or_default()).collect()
}

/// Round moments in the span, at most about `count` of them.
fn time_ticks((start, end): (i64, i64), count: usize) -> Vec<i64> {
    let rough = (end - start) / count.max(1) as i64;
    let step = SECONDS.into_iter().map(|seconds| seconds * 1000).find(|step| *step >= rough);
    let step = step.unwrap_or(rough.max(1));
    let first = start.div_euclid(step) * step + if start.rem_euclid(step) == 0 { 0 } else { step };
    (0..).map(|at| first + at * step).take_while(|ts| *ts <= end).collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, size};

    use super::{Scale, ticks, time_ticks};

    #[test]
    fn values_are_round() {
        assert_eq!(ticks(100.0, 5), [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        assert_eq!(ticks(32.0, 4), [0.0, 10.0, 20.0, 30.0]);
        assert_eq!(ticks(0.7, 7), [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7]);
        assert_eq!(ticks(100.0, 0), [0.0, 100.0]);
    }

    #[test]
    fn moments_are_round_and_inside() {
        assert_eq!(time_ticks((1_500, 121_500), 4), [30_000, 60_000, 90_000, 120_000]);
        assert_eq!(time_ticks((0, 10_000), 10).len(), 11);
        assert_eq!(time_ticks((5, 6), 3), [] as [i64; 0]);
    }

    #[test]
    fn a_place_and_a_moment_are_the_same_thing() {
        let scale = Scale { size: size(px(200.0), px(50.0)), span: (1000, 11_000), highest: 100.0 };
        assert_eq!((scale.x(1000), scale.x(11_000), scale.x(6000)), (0.0, 200.0, 100.0));
        assert_eq!((scale.y(0.0), scale.y(100.0), scale.y(50.0)), (50.0, 0.0, 25.0));
        assert_eq!(scale.time(100.0), 6000);
    }
}
