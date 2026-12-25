//! What only the app can measure: its frames, how long a key press takes until
//! it is on the screen, and what the main thread did while it was too slow.
//!
//! GPUI keeps the numbers anyway. They are read at the end of something that
//! the main loop did, at most every ten seconds, so an app that does nothing is
//! not woken for them.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use ::gpui::profiler::hang::{HangDetector, HangIncident, HangTrigger};
use ::gpui::profiler::journal::{ForegroundEvent, ForegroundJournal};
use ::gpui::profiler::{FrameDurationSnapshot, InputLatencySnapshot};
use blackbox::stack::short_file;
use blackbox::{Gauge, GaugeKind, gauge};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::views;
use crate::windows;

/// Longer than a few frames: somebody can see it.
const STALL: Duration = Duration::from_millis(100);
const EVERY: Duration = Duration::from_secs(10);
/// The frame that ends a stall is noted a moment later.
const SETTLED: Duration = Duration::from_millis(200);
const SLOW_KEPT: usize = 100;

/// Something that held up the main thread, every time it did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slow {
    pub what: String,
    pub count: u32,
    pub total: Duration,
    pub longest: Duration,
}

static SLOW: Mutex<BTreeMap<String, Slow>> = Mutex::new(BTreeMap::new());

/// What took the most time in stalls of this run, the worst first.
pub fn slowest() -> Vec<Slow> {
    let mut slow: Vec<Slow> = SLOW.lock().values().cloned().collect();
    slow.sort_by_key(|slow| std::cmp::Reverse(slow.total));
    slow
}

struct Meters {
    frames: Gauge,
    late: Gauge,
    frame_ms: Gauge,
    input_ms: Gauge,
    seen: HashMap<WindowId, (FrameDurationSnapshot, InputLatencySnapshot)>,
}

impl Global for Meters {}

pub fn start(cx: &mut App) {
    cx.set_global(Meters {
        frames: gauge("frames", GaugeKind::Count),
        late: gauge("late_frames", GaugeKind::Count),
        frame_ms: gauge("frame_p99_ms", GaugeKind::Peak),
        input_ms: gauge("input_p99_ms", GaugeKind::Peak),
        seen: HashMap::new(),
    });
    let stalled = name_stalls(cx.foreground_journal());
    let (wanted, mut wishes) = unbounded::<()>();
    cx.spawn(async move |cx| {
        while wishes.next().await.is_some() {
            cx.update(measure);
        }
    })
    .detach();
    let mut last = Instant::now();
    #[cfg_attr(target_os = "macos", expect(unused_mut, reason = "the other systems call it here"))]
    let mut after = move |turn: Duration| {
        if turn >= STALL {
            let _ = stalled.send(());
        }
        if last.elapsed() >= EVERY {
            last = Instant::now();
            let _ = wanted.unbounded_send(());
        }
    };
    #[cfg(target_os = "macos")]
    blackbox::watch_main_loop(after);
    // Nothing tells there when the loop sleeps. It gets a little work every two
    // seconds, and the time until that is done is the turn.
    #[cfg(not(target_os = "macos"))]
    {
        let (post, mut posted) = unbounded::<(Instant, Box<dyn FnOnce() + Send>)>();
        blackbox::watch_loop(move |work| drop(post.unbounded_send((Instant::now(), work))));
        cx.spawn(async move |_| {
            while let Some((at, work)) = posted.next().await {
                work();
                after(at.elapsed());
            }
        })
        .detach();
    }
}

fn measure(cx: &mut App) {
    let mut seen = HashMap::new();
    let mut hertz = 0.0_f64;
    for window in cx.windows() {
        let now = window.update(cx, |_, window, _| (window.frame_duration_snapshot(), window.input_latency_snapshot()));
        let Ok((mut frames, mut input)) = now else { continue };
        let meters = cx.global::<Meters>();
        let kept = (frames.clone(), input.clone());
        let count = |frames: &FrameDurationSnapshot| {
            frames
                .by_refresh_interval
                .iter()
                .fold((0, 0), |(drawn, late), of| (drawn + of.frames_drawn, late + of.frames_late))
        };
        let (mut drawn, mut late) = count(&frames);
        let refresh = frames.by_refresh_interval.iter().filter_map(|of| of.refresh_interval);
        hertz = refresh.map(|interval| 1.0 / interval.as_secs_f64()).fold(hertz, f64::max);
        if let Some((before, input_before)) = meters.seen.get(&window.window_id()) {
            let (drawn_before, late_before) = count(before);
            (drawn, late) = (drawn.saturating_sub(drawn_before), late.saturating_sub(late_before));
            let _ = frames.dirty_to_present_histogram.subtract(&before.dirty_to_present_histogram);
            let _ = input.latency_histogram.subtract(&input_before.latency_histogram);
        }
        meters.frames.put(drawn as f64);
        meters.late.put(late as f64);
        for (gauge, times) in
            [(meters.frame_ms, &frames.dirty_to_present_histogram), (meters.input_ms, &input.latency_histogram)]
        {
            if !times.is_empty() {
                gauge.put(times.value_at_quantile(0.99) as f64 / 1e6);
            }
        }
        seen.insert(window.window_id(), kept);
    }
    cx.global_mut::<Meters>().seen = seen;

    let all: Vec<_> = windows::all(cx).into_iter().filter_map(|(_, view)| view.upgrade()).collect();
    let mut panes = BTreeMap::<&str, u32>::new();
    for kind in all.iter().flat_map(|view| view.read(cx).kinds(cx)) {
        *panes.entry(views::known(&kind)).or_default() += 1;
    }
    blackbox::set("windows", all.len());
    blackbox::set("tabs", all.iter().map(|view| view.read(cx).workspace().tab_ids.len()).sum::<usize>());
    blackbox::set("open panes", serde_json::json!(panes));
    if hertz > 0.0 {
        blackbox::set("display hertz", hertz.round() as u64);
    }
}

/// A thread that sleeps until there was a stall, and then finds out in GPUI's
/// journal what the main thread did.
fn name_stalls(journal: ForegroundJournal) -> Sender<()> {
    let (sender, stalls) = channel::<()>();
    let body = move || {
        let mut detector = HangDetector::new(journal, STALL, STALL);
        while stalls.recv().is_ok() {
            std::thread::sleep(SETTLED);
            while stalls.try_recv().is_ok() {}
            for incident in detector.poll().iter().filter(|incident| incident.trigger != HangTrigger::LateFrame) {
                keep(incident);
            }
        }
    };
    let _ = std::thread::Builder::new().name("stalls".into()).spawn(body);
    sender
}

fn keep(incident: &HangIncident) {
    let Some(outer) = incident.contributors.first() else { return };
    let took = outer.duration();
    // The view that did most of a slow frame says more than the frame.
    let view = incident.snapshot.events.iter().filter_map(|event| match event {
        ForegroundEvent::View(view) => Some((view.self_duration, event)),
        _ => None,
    });
    let view = view.max_by_key(|(own, _)| *own).filter(|(own, _)| *own * 3 >= took).map(|(_, event)| event);
    let what = name(view.unwrap_or(outer));
    let around = view.map(|_| format!(", in {}", name(outer))).unwrap_or_default();
    blackbox::note(&format!("a stall of {} ms: {what}{around}", took.as_millis()));
    let mut slow = SLOW.lock();
    if slow.len() >= SLOW_KEPT && !slow.contains_key(&what) {
        return;
    }
    let kept = slow.entry(what.clone()).or_insert(Slow { what, ..Default::default() });
    kept.count += 1;
    kept.total += took;
    kept.longest = kept.longest.max(took);
}

fn name(event: &ForegroundEvent) -> String {
    match event {
        ForegroundEvent::TaskPoll(task) => {
            format!("a task of {}:{}", short_file(task.location.file()), task.location.line())
        }
        ForegroundEvent::Action(action) => format!("the action {}", action.name),
        ForegroundEvent::Input(input) => format!("an input ({})", input.kind),
        ForegroundEvent::Draw(_) => "drawing a frame".into(),
        ForegroundEvent::View(view) => {
            format!("{} of {}", view.phase.as_str().replace('_', " "), blackbox::stack::short(view.name))
        }
        ForegroundEvent::Present(_) => "giving a frame to the system".into(),
        ForegroundEvent::SmallPolls(_) => "many small tasks".into(),
    }
}
