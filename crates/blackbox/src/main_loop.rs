//! The main loop of a macOS app. The system tells when it wakes and when it
//! goes to sleep, so watching it wakes nobody.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::page::{Gauge, GaugeKind, Page};
use crate::recorder::{gauge, page};

type Observer = extern "C" fn(*mut c_void, usize, *mut c_void);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    safe fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddObserver(run_loop: *mut c_void, observer: *mut c_void, mode: *const c_void);
    fn CFRunLoopObserverCreate(
        allocator: *const c_void,
        activities: usize,
        repeats: u8,
        order: isize,
        callout: Observer,
        context: *mut c_void,
    ) -> *mut c_void;
}

const BEFORE_WAITING: usize = 1 << 5;
const AFTER_WAITING: usize = 1 << 6;
/// Longer than a few frames: somebody can see it.
const STALL_MS: f64 = 100.0;
const NOTED_MS: f64 = 500.0;

struct Meters {
    page: &'static Page,
    busy: Gauge,
    longest: Gauge,
    stalls: Gauge,
    after: RefCell<After>,
}

type After = Box<dyn FnMut(Duration)>;

thread_local! {
    static WOKE: Cell<Option<Instant>> = const { Cell::new(None) };
    static METERS: Cell<Option<&'static Meters>> = const { Cell::new(None) };
}

pub fn watch(after: After) {
    let Some(page) = page() else { return };
    let meters = Meters {
        page,
        busy: gauge("main_loop_ms", GaugeKind::Count),
        longest: gauge("main_loop_longest_ms", GaugeKind::Peak),
        stalls: gauge("main_loop_stalls", GaugeKind::Count),
        after: RefCell::new(after),
    };
    METERS.set(Some(Box::leak(Box::new(meters))));
    // The first to hear that it wakes, and the last to hear that it sleeps:
    // much of the work is done by other observers in between.
    observe(AFTER_WAITING, isize::MIN, woke);
    observe(BEFORE_WAITING, isize::MAX, sleeps);
}

fn observe(activity: usize, order: isize, callout: Observer) {
    // SAFETY: the observer lives as long as the loop, and the callouts take
    // nothing from their arguments.
    unsafe {
        let observer = CFRunLoopObserverCreate(std::ptr::null(), activity, 1, order, callout, std::ptr::null_mut());
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
    }
}

extern "C" fn woke(_: *mut c_void, _: usize, _: *mut c_void) {
    if let Some(meters) = METERS.get() {
        meters.page.turn(true);
        WOKE.set(Some(Instant::now()));
    }
}

extern "C" fn sleeps(_: *mut c_void, _: usize, _: *mut c_void) {
    let Some(meters) = METERS.get() else { return };
    meters.page.turn(false);
    let Some(woke) = WOKE.take() else { return };
    let turn = woke.elapsed();
    let ms = turn.as_secs_f64() * 1000.0;
    meters.busy.put(ms);
    meters.longest.put(ms);
    if ms >= STALL_MS {
        meters.stalls.put(1.0);
    }
    if ms >= NOTED_MS {
        crate::note(&format!("the main loop was busy for {ms:.0} ms"));
    }
    if let Ok(mut after) = meters.after.try_borrow_mut() {
        after(turn);
    }
}
