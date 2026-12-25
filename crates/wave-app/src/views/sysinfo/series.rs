//! What the graphs show: the kinds of plots, the series they draw, and the
//! samples of the last minutes.

use std::collections::VecDeque;

use gpui_kit::Hsla;
use wave_backend::rpc::TimeSeriesData;

use crate::theme::{Colors, parse};

/// As they are called in the menu, and in `sysinfo:type` of the block.
pub const KINDS: [&str; 7] =
    ["CPU", "Mem", "CPU + Mem", "CPU + Project", "Mem + Project", "CPU & Mem + Project", "All CPU"];

/// Samples come every second; a longer silence is a hole in the line.
pub const LONGEST_STEP: i64 = 2000;

const CPU_AND_PROJECT: &[&str] = &["cpu", "cpu:proj:host", "cpu:proj:docker"];
const MEM_AND_PROJECT: &[&str] = &["mem:used", "mem:proj:host", "mem:proj:docker"];

/// The series of one chart; the first is the total, the others lie over it.
pub type Chart = Vec<String>;

pub fn charts(kind: &str, latest: Option<&TimeSeriesData>) -> Vec<Chart> {
    let fixed =
        |charts: &[&[&str]]| charts.iter().map(|chart| chart.iter().map(ToString::to_string).collect()).collect();
    match (kind, latest) {
        ("Mem", _) => fixed(&[&["mem:used"]]),
        ("CPU + Mem", _) => fixed(&[&["cpu"], &["mem:used"]]),
        ("CPU + Project", _) => fixed(&[CPU_AND_PROJECT]),
        ("Mem + Project", _) => fixed(&[MEM_AND_PROJECT]),
        ("CPU & Mem + Project", _) => fixed(&[CPU_AND_PROJECT, MEM_AND_PROJECT]),
        ("All CPU", Some(latest)) => {
            let mut cores: Vec<u32> = latest.values.keys().filter_map(|key| core(key)).collect();
            cores.sort_unstable();
            cores.into_iter().map(|core| vec![format!("cpu:{core}")]).collect()
        }
        _ => fixed(&[&["cpu"]]),
    }
}

fn core(key: &str) -> Option<u32> {
    key.strip_prefix("cpu:")?.parse().ok()
}

/// How a series is drawn and called.
pub struct Series {
    pub name: String,
    pub unit: &'static str,
    pub decimals: usize,
    pub color: Hsla,
}

pub fn describe(key: &str, colors: &Colors) -> Series {
    let docker = parse("#38bdf8").unwrap_or(colors.link);
    // The total's colour is the accent already.
    let project = colors.success;
    let (name, color) = match key {
        "cpu" => ("CPU %", colors.accent),
        "mem:total" => ("Memory Total", colors.link),
        "mem:used" => ("Memory Used", colors.link),
        "mem:free" => ("Memory Free", colors.link),
        "mem:available" => ("Memory Available", colors.link),
        "cpu:proj:host" => ("Project CPU %", project),
        "mem:proj:host" => ("Project Memory", project),
        "cpu:proj:docker" => ("Project CPU (Docker) %", docker),
        "mem:proj:docker" => ("Project Memory (Docker)", docker),
        key => (key, colors.accent),
    };
    let name = core(key).map_or_else(|| name.to_string(), |core| format!("Core {core}"));
    let (unit, decimals) = if is_memory(key) { ("GB", 1) } else { ("%", 0) };
    Series { name, unit, decimals, color }
}

fn is_memory(key: &str) -> bool {
    key.starts_with("mem:")
}

/// The upper end of the axis: all of the computer's memory, or 100 %.
pub fn highest(key: &str, latest: Option<&TimeSeriesData>) -> f64 {
    let total = latest.filter(|_| is_memory(key)).and_then(|latest| latest.values.get("mem:total"));
    total.copied().filter(|total| *total > 0.0).unwrap_or(100.0)
}

/// The samples of the last `points` seconds.
#[derive(Clone)]
pub struct History {
    points: i64,
    samples: VecDeque<TimeSeriesData>,
}

impl History {
    pub fn new(points: i64) -> Self {
        Self { points, samples: VecDeque::new() }
    }

    pub fn points(&self) -> i64 {
        self.points
    }

    pub fn latest(&self) -> Option<&TimeSeriesData> {
        self.samples.back()
    }

    /// The first and last moment on the time axis.
    pub fn span(&self) -> Option<(i64, i64)> {
        let end = self.latest()?.ts;
        Some((end - self.length(), end))
    }

    fn length(&self) -> i64 {
        (self.points + 1) * 1000
    }

    pub fn replace(&mut self, samples: impl IntoIterator<Item = TimeSeriesData>) {
        self.samples = samples.into_iter().collect();
        self.forget();
    }

    /// Whether it belongs right after the last one. If not, some are missing,
    /// and the server has them.
    pub fn push(&mut self, sample: TimeSeriesData) -> bool {
        let Some(last) = self.latest().map(|latest| latest.ts) else { return false };
        if sample.ts - last > LONGEST_STEP {
            return false;
        }
        if sample.ts > last {
            self.samples.push_back(sample);
            self.forget();
        }
        true
    }

    fn forget(&mut self) {
        let Some((start, _)) = self.span() else { return };
        let old = self.samples.iter().take_while(|sample| sample.ts < start).count();
        self.samples.drain(..old);
    }

    /// The values of a series, in pieces wherever samples are missing.
    pub fn pieces(&self, key: &str) -> Vec<Vec<(i64, f64)>> {
        pieces(self.samples.iter(), key, LONGEST_STEP)
    }

    /// The sample nearest to a moment that has a value for the series.
    pub fn nearest(&self, key: &str, ts: i64) -> Option<&TimeSeriesData> {
        nearest(self.samples.iter(), key, ts)
    }
}

/// See [`History::pieces`]; more than `longest_step` between two samples is a
/// hole.
pub fn pieces<'a>(
    samples: impl Iterator<Item = &'a TimeSeriesData>,
    key: &str,
    longest_step: i64,
) -> Vec<Vec<(i64, f64)>> {
    let mut pieces: Vec<Vec<(i64, f64)>> = Vec::new();
    let mut before = None;
    for sample in samples {
        let value = sample.values.get(key).filter(|value| value.is_finite());
        if let Some(value) = value {
            match pieces.last_mut() {
                Some(piece) if before.is_some_and(|ts| sample.ts - ts <= longest_step) => {
                    piece.push((sample.ts, *value));
                }
                _ => pieces.push(vec![(sample.ts, *value)]),
            }
        }
        before = value.map(|_| sample.ts);
    }
    pieces
}

/// See [`History::nearest`].
pub fn nearest<'a>(
    samples: impl Iterator<Item = &'a TimeSeriesData>,
    key: &str,
    ts: i64,
) -> Option<&'a TimeSeriesData> {
    samples.filter(|sample| sample.values.contains_key(key)).min_by_key(|sample| (sample.ts - ts).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts: i64, values: &[(&str, f64)]) -> TimeSeriesData {
        TimeSeriesData { ts, values: values.iter().map(|(key, value)| ((*key).to_string(), *value)).collect() }
    }

    fn cpu(ts: i64) -> TimeSeriesData {
        sample(ts, &[("cpu", 1.0)])
    }

    #[test]
    fn cores_are_in_the_order_of_their_numbers() {
        let latest =
            sample(0, &[("cpu", 1.0), ("cpu:10", 1.0), ("cpu:2", 1.0), ("cpu:proj:host", 1.0), ("mem:used", 1.0)]);
        assert_eq!(charts("All CPU", Some(&latest)), [["cpu:2"], ["cpu:10"]]);
        assert_eq!(charts("All CPU", None), [["cpu"]]);
        assert_eq!(charts("something else", Some(&latest)), [["cpu"]]);
        assert_eq!(charts("CPU & Mem + Project", None).len(), 2);
    }

    #[test]
    fn memory_goes_up_to_all_there_is() {
        let latest = sample(0, &[("mem:total", 32.0)]);
        assert_eq!(highest("mem:used", Some(&latest)), 32.0);
        assert_eq!(highest("cpu", Some(&latest)), 100.0);
        assert_eq!(highest("mem:used", None), 100.0);
    }

    #[test]
    fn a_silence_breaks_the_line_and_asks_for_the_history() {
        let mut history = History::new(10);
        assert!(!history.push(cpu(1000)), "nothing to follow on");
        history.replace([cpu(1000), cpu(2000), cpu(6000), cpu(7000)]);
        assert!(history.push(cpu(7000)), "one that is there already");
        assert!(history.push(cpu(8100)));
        assert!(!history.push(cpu(12000)));
        let pieces = history.pieces("cpu");
        assert_eq!(pieces.iter().map(Vec::len).collect::<Vec<_>>(), [2, 3]);
        assert!(history.pieces("mem:used").is_empty());
    }

    #[test]
    fn a_missing_value_breaks_the_line() {
        let mut history = History::new(10);
        history.replace([cpu(1000), sample(2000, &[]), cpu(3000)]);
        assert_eq!(history.pieces("cpu").len(), 2);
        assert_eq!(history.nearest("cpu", 2100).map(|sample| sample.ts), Some(3000));
    }

    #[test]
    fn old_samples_are_forgotten() {
        let mut history = History::new(3);
        history.replace((0..10).map(|second| cpu(second * 1000)));
        assert_eq!(history.span(), Some((5000, 9000)));
        assert_eq!(history.pieces("cpu")[0].first(), Some(&(5000, 1.0)));
        history.push(cpu(10_000));
        assert_eq!(history.pieces("cpu")[0].len(), 5);
    }
}
