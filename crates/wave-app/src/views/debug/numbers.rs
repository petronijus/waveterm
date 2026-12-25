//! The samples of the guard as numbers and graphs.

use blackbox::vitals::{PROGRAM, Sample};
use gpui_kit::Hsla;
use wave_backend::rpc::TimeSeriesData;

use crate::flight::{SERVER, WEB};
use crate::theme::Colors;
use crate::views::sysinfo::series::Series;

/// A sample comes every ten seconds; a longer silence is a hole in the line.
pub const LONGEST_STEP: i64 = 25_000;
/// A graph starts with this much time, however little has passed.
const SHORTEST: i64 = 10 * 60 * 1000;

/// The graphs, by the keys of their lines; the first line is the one that is
/// filled.
pub const CHARTS: [(&str, &[&str]); 4] = [
    ("Memory, MB", &["memory", "memory app", "memory server", "memory web"]),
    ("Processor, %", &["cpu", "cpu app", "cpu server", "cpu web"]),
    ("Slowest 1 % of key presses and frames, ms", &["input", "frame"]),
    ("Wake-ups a second", &["wakeups"]),
];

pub fn point(sample: &Sample) -> TimeSeriesData {
    let total = sample.total();
    let mut values = vec![("memory", total.memory_mb), ("cpu", total.cpu)];
    for (group, memory, cpu) in
        [(PROGRAM, "memory app", "cpu app"), (SERVER, "memory server", "cpu server"), (WEB, "memory web", "cpu web")]
    {
        let usage = sample.of(group);
        if usage.processes > 0 {
            values.extend([(memory, usage.memory_mb), (cpu, usage.cpu)]);
        }
    }
    values.extend(sample.wakeups.map(|wakeups| ("wakeups", wakeups)));
    let measured = [("input", "input_p99_ms"), ("frame", "frame_p99_ms")];
    // Zero says that there was none.
    let measured = measured.into_iter().filter_map(|(key, gauge)| Some((key, *sample.gauges.get(gauge)? as f32)));
    values.extend(measured.filter(|(_, value)| *value > 0.0));
    let values = values.into_iter().map(|(key, value)| (key.to_owned(), f64::from(value))).collect();
    TimeSeriesData { ts: sample.at.as_millisecond(), values }
}

pub fn describe(key: &str, colors: &Colors) -> Series {
    let (name, unit, decimals, color): (_, _, _, Hsla) = match key {
        "memory" => ("All of Wave", " MB", 0, colors.accent),
        "cpu" => ("All of Wave", " %", 1, colors.accent),
        "memory app" => ("App", " MB", 0, colors.success),
        "cpu app" => ("App", " %", 1, colors.success),
        "memory server" => ("wavesrv", " MB", 0, colors.warning),
        "cpu server" => ("wavesrv", " %", 1, colors.warning),
        "memory web" => ("Web pages", " MB", 0, colors.link),
        "cpu web" => ("Web pages", " %", 1, colors.link),
        "input" => ("Key to screen", " ms", 1, colors.accent),
        "frame" => ("Change to screen", " ms", 1, colors.warning),
        _ => ("Wake-ups", "", 0, colors.accent),
    };
    Series { name: name.into(), unit, decimals, color }
}

/// The first and last moment of the graphs.
pub fn span(points: &[TimeSeriesData]) -> Option<(i64, i64)> {
    let (first, last) = (points.first()?.ts, points.last()?.ts);
    Some((first.min(last - SHORTEST), last))
}

/// A round number that no line of the graph goes over.
pub fn highest(points: &[TimeSeriesData], keys: &[&str]) -> f64 {
    let values = points.iter().flat_map(|point| keys.iter().filter_map(|key| point.values.get(*key)));
    let most = values.copied().fold(1.0, f64::max) * 1.05;
    let magnitude = 10_f64.powf(most.log10().floor());
    let steps = [1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0].map(|step| step * magnitude);
    steps.into_iter().find(|step| *step >= most).unwrap_or(most)
}

/// A large number with what it is, and a smaller line about it.
pub struct Tile {
    pub name: &'static str,
    pub value: String,
    pub detail: String,
    pub is_bad: bool,
}

/// The state of things in the last sample that has a word on each.
pub fn tiles(samples: &[Sample]) -> Vec<Tile> {
    let Some(last) = samples.last() else { return Vec::new() };
    let total = last.total();
    let part = |name: &str, group: &str| {
        let usage = last.of(group);
        (usage.processes > 0).then(|| format!("{name} {:.0}", usage.memory_mb))
    };
    let parts = [part("app", PROGRAM), part("wavesrv", SERVER), part("web", WEB)];
    let gauge = |name: &str| samples.iter().rev().find_map(|sample| sample.gauges.get(name).filter(|at| **at > 0.0));
    let sum = |name: &str| samples.iter().filter_map(|sample| sample.gauges.get(name)).sum::<f64>();
    let (frames, late) = (sum("frames"), sum("late_frames"));
    let late = if frames > 0.0 { late / frames * 100.0 } else { 0.0 };
    let ms = |value: Option<&f64>| value.map_or_else(|| "–".into(), |value| format!("{value:.1} ms"));
    let wakeups = last.wakeups.unwrap_or_default();
    vec![
        Tile {
            name: "Memory",
            value: format!("{:.0} MB", total.memory_mb),
            detail: parts.into_iter().flatten().collect::<Vec<_>>().join(" · "),
            is_bad: false,
        },
        Tile {
            name: "Processor",
            value: format!("{:.1} %", total.cpu),
            detail: "of one core".into(),
            is_bad: total.cpu > 90.0,
        },
        Tile {
            name: "Wake-ups",
            value: format!("{wakeups:.0}"),
            detail: "a second; none when idle".into(),
            is_bad: wakeups > 500.0,
        },
        Tile {
            name: "Key to screen",
            value: ms(gauge("input_p99_ms")),
            detail: "99 of 100 are faster".into(),
            is_bad: gauge("input_p99_ms").is_some_and(|value| *value > 50.0),
        },
        Tile {
            name: "Late frames",
            value: format!("{late:.1} %"),
            detail: "of all that were drawn".into(),
            is_bad: late > 5.0,
        },
        Tile {
            name: "Computer",
            value: format!("{:.1}", last.load),
            detail: format!("load a core · {:.1} GB swapped", last.swap_mb as f64 / 1024.0),
            is_bad: last.load > 2.0,
        },
    ]
}

#[cfg(test)]
mod tests {
    use blackbox::vitals::Usage;

    use super::*;

    fn sample(second: i64, memory: f32, input: f64) -> Sample {
        let usage = Usage { memory_mb: memory, cpu: 2.0, processes: 1 };
        Sample {
            at: jiff::Timestamp::from_second(second).unwrap(),
            usage: [(PROGRAM.to_owned(), usage)].into(),
            gauges: [("input_p99_ms".to_owned(), input), ("frames".into(), 10.0), ("late_frames".into(), 1.0)].into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_part_that_does_not_run_has_no_line() {
        let point = point(&sample(0, 200.0, 0.0));
        assert_eq!(point.values.get("memory app"), Some(&200.0));
        assert!(!point.values.contains_key("memory web"));
        assert!(!point.values.contains_key("input"), "nobody typed");
    }

    #[test]
    fn a_graph_is_never_shorter_than_ten_minutes_nor_too_low() {
        let points = [point(&sample(1000, 200.0, 7.0)), point(&sample(1010, 291.0, 7.0))];
        assert_eq!(span(&points), Some((410_000, 1_010_000)));
        assert_eq!(highest(&points, &["memory"]), 400.0);
        assert_eq!(highest(&points, &["input"]), 8.0);
        assert_eq!(span(&[]), None);
    }

    #[test]
    fn a_tile_shows_the_last_time_somebody_typed() {
        let tiles = tiles(&[sample(0, 100.0, 12.0), sample(10, 100.0, 0.0)]);
        let value = |name: &str| tiles.iter().find(|tile| tile.name == name).unwrap().value.clone();
        assert_eq!(value("Key to screen"), "12.0 ms");
        assert_eq!(value("Late frames"), "10.0 %");
    }
}
