//! A file in the memory of both the program and its guard. What the program
//! writes there is there after its death, without a system call for each line.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use memmap2::MmapMut;
use parking_lot::Mutex;

const MAGIC: u64 = u64::from_le_bytes(*b"blackbx1");
const KB: usize = 1 << 10;

const HEADER: usize = 4 * KB;
const GAUGES: Part = Part { at: HEADER, size: 4 * KB };
/// The registers at the moment of a crash, as `crash-context` keeps them.
#[cfg_attr(target_os = "macos", allow(dead_code))]
const CONTEXT: Part = Part { at: GAUGES.end(), size: 8 * KB };
/// What the program says to a request for a report.
const WORDS: Part = Part { at: CONTEXT.end(), size: 8 * KB };
/// The state of the program, replaced as a whole.
const STATE: Part = Part { at: WORDS.end(), size: 32 * KB };
/// What happened, line by line. The newest replace the oldest.
const TRAIL: Part = Part { at: STATE.end(), size: 64 * KB };
/// The same for private lines, which are many: they must not push out others.
const LOG: Part = Part { at: TRAIL.end(), size: 128 * KB };
/// What it cost, a line for each sample. Only the guard writes there.
const VITALS: Part = Part { at: LOG.end(), size: 256 * KB };
const SIZE: usize = VITALS.end();

#[derive(Clone, Copy)]
struct Part {
    at: usize,
    size: usize,
}

impl Part {
    const fn end(self) -> usize {
        self.at + self.size
    }
}

/// Something that is replaced as a whole. The turn is odd while it is written.
#[repr(C)]
struct Whole {
    turn: AtomicU32,
    length: AtomicU32,
}

/// One question to the guard at a time, and its answer.
#[repr(C)]
pub struct Call {
    asked: AtomicU32,
    answered: AtomicU32,
    kind: AtomicU32,
    thread: AtomicU32,
}

#[repr(C)]
struct Header {
    magic: AtomicU64,
    trail: AtomicU64,
    log: AtomicU64,
    vitals: AtomicU64,
    state: Whole,
    words: Whole,
    context: Whole,
    report: Call,
    crash: Call,
    /// How often the main loop began or ended a turn: odd while it works.
    turns: AtomicU64,
    main_thread: AtomicU32,
    farewell: AtomicU32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum GaugeKind {
    /// How it is now.
    Level = 1,
    /// How often something happened. A sample has it for each second.
    Count = 2,
    /// The highest since the last sample.
    Peak = 3,
}

const NAME: usize = 48;
const SLOTS: usize = GAUGES.size / size_of::<Slot>();

#[repr(C)]
struct Slot {
    kind: AtomicU32,
    length: AtomicU32,
    value: AtomicU64,
    name: [u8; NAME],
}

/// A number that the program keeps up to date without telling anybody. It
/// costs as much as an atomic.
#[derive(Clone, Copy)]
pub struct Gauge {
    slot: Option<&'static AtomicU64>,
    kind: GaugeKind,
}

impl Gauge {
    pub const fn none(kind: GaugeKind) -> Self {
        Self { slot: None, kind }
    }

    pub fn put(&self, value: f64) {
        let Some(slot) = self.slot else { return };
        let join = |bits: u64| {
            let now = f64::from_bits(bits);
            match self.kind {
                GaugeKind::Level => value,
                GaugeKind::Count => now + value,
                GaugeKind::Peak => now.max(value),
            }
            .to_bits()
        };
        slot.update(Ordering::Relaxed, Ordering::Relaxed, join);
    }
}

pub struct Page {
    memory: MmapMut,
    writing: Mutex<()>,
}

impl Page {
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        file.set_len(SIZE as u64)?;
        let page = Self::map(&file)?;
        page.header().magic.store(MAGIC, Ordering::Release);
        Ok(page)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        if file.metadata()?.len() != SIZE as u64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let page = Self::map(&file)?;
        if page.header().magic.load(Ordering::Acquire) != MAGIC {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(page)
    }

    fn map(file: &File) -> io::Result<Self> {
        // SAFETY: only this type maps the file. Both processes change it only
        // through atomics, or where these say that nobody else does; a torn
        // line is thrown away by its reader.
        let memory = unsafe { MmapMut::map_mut(file)? };
        Ok(Self { memory, writing: Mutex::new(()) })
    }

    fn header(&self) -> &Header {
        // SAFETY: the mapping starts at a page, is larger than the header and
        // consists of plain bytes, for which every atomic is valid.
        unsafe { &*self.memory.as_ptr().cast::<Header>() }
    }

    fn put(&self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= SIZE);
        // SAFETY: it stays within the mapping, and only one thread at a time
        // writes a part. A reader copies and checks afterwards.
        unsafe {
            let start = self.memory.as_ptr().cast_mut().add(at);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
        }
    }

    fn get(&self, at: usize, length: usize) -> Vec<u8> {
        assert!(at + length <= SIZE);
        let mut bytes = vec![0; length];
        // SAFETY: it stays within the mapping. A writer may be at work; who
        // calls this checks what it got.
        unsafe { std::ptr::copy_nonoverlapping(self.memory.as_ptr().add(at), bytes.as_mut_ptr(), length) };
        bytes
    }

    fn add_line(&self, part: Part, written: &AtomicU64, line: &str) {
        let mut bytes: Vec<u8> = line.bytes().map(|byte| if byte == b'\n' { b' ' } else { byte }).collect();
        bytes.truncate(part.size / 8);
        bytes.push(b'\n');
        let _writing = self.writing.lock();
        let before = written.load(Ordering::Relaxed);
        let at = (before % part.size as u64) as usize;
        let first = bytes.len().min(part.size - at);
        self.put(part.at + at, &bytes[..first]);
        self.put(part.at, &bytes[first..]);
        written.store(before + bytes.len() as u64, Ordering::Release);
    }

    fn lines(&self, part: Part, written: &AtomicU64) -> Vec<String> {
        let written = written.load(Ordering::Acquire);
        let ring = self.get(part.at, part.size);
        let at = (written % part.size as u64) as usize;
        let bytes = if written > part.size as u64 {
            let mut bytes = ring[at..].to_vec();
            bytes.extend_from_slice(&ring[..at]);
            // The oldest line lost its start.
            let whole = bytes.iter().position(|&byte| byte == b'\n').map_or(0, |end| end + 1);
            bytes.split_off(whole)
        } else {
            ring[..written as usize].to_vec()
        };
        String::from_utf8_lossy(&bytes).lines().map(str::to_owned).collect()
    }

    /// Adds a line to the trail. Line ends in it become spaces.
    pub fn note(&self, line: &str) {
        self.add_line(TRAIL, &self.header().trail, line);
    }

    /// The lines of the trail, oldest first.
    pub fn trail(&self) -> Vec<String> {
        self.lines(TRAIL, &self.header().trail)
    }

    /// The same for a private line.
    pub fn log(&self, line: &str) {
        self.add_line(LOG, &self.header().log, line);
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.lines(LOG, &self.header().log)
    }

    pub fn add_vitals(&self, line: &str) {
        self.add_line(VITALS, &self.header().vitals, line);
    }

    pub fn vitals(&self) -> Vec<String> {
        self.lines(VITALS, &self.header().vitals)
    }

    /// Called in a crash too: it takes no lock and no memory.
    fn replace(&self, part: Part, whole: &Whole, bytes: &[u8]) -> bool {
        if bytes.len() > part.size {
            return false;
        }
        whole.turn.fetch_add(1, Ordering::AcqRel);
        self.put(part.at, bytes);
        whole.length.store(bytes.len() as u32, Ordering::Release);
        whole.turn.fetch_add(1, Ordering::AcqRel);
        true
    }

    fn whole(&self, part: Part, whole: &Whole) -> Option<Vec<u8>> {
        for _ in 0..50 {
            let turn = whole.turn.load(Ordering::Acquire);
            let length = whole.length.load(Ordering::Acquire) as usize;
            if turn.is_multiple_of(2) && length <= part.size {
                let bytes = self.get(part.at, length);
                if whole.turn.load(Ordering::Acquire) == turn {
                    return Some(bytes);
                }
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        None
    }

    /// Replaces the state. One that is too long is not stored.
    pub fn set_state(&self, state: &[u8]) -> bool {
        let _writing = self.writing.lock();
        self.replace(STATE, &self.header().state, state)
    }

    /// The last state that was stored completely, or nothing when the program
    /// died while it wrote one.
    pub fn state(&self) -> Option<Vec<u8>> {
        self.whole(STATE, &self.header().state)
    }

    pub fn set_words(&self, words: &[u8]) {
        self.replace(WORDS, &self.header().words, words);
    }

    pub fn words(&self) -> Option<Vec<u8>> {
        self.whole(WORDS, &self.header().words)
    }

    #[cfg(any(not(target_os = "macos"), test))]
    pub fn set_context(&self, context: &[u8]) -> bool {
        self.replace(CONTEXT, &self.header().context, context)
    }

    #[cfg(any(not(target_os = "macos"), test))]
    pub fn context(&self) -> Option<Vec<u8>> {
        self.whole(CONTEXT, &self.header().context)
    }

    /// For reports of a program that lives on.
    pub fn report_call(&self) -> &Call {
        &self.header().report
    }

    /// For its death. It has its own, as the thread that dies may be the one
    /// that waits for a report.
    pub fn crash_call(&self) -> &Call {
        &self.header().crash
    }

    /// The main loop starts to work, or is done and waits.
    pub fn turn(&self, works: bool) {
        let turns = &self.header().turns;
        // Loops can be nested: only a change counts.
        if (turns.load(Ordering::Relaxed) % 2 == 1) != works {
            turns.fetch_add(1, Ordering::Release);
        }
    }

    pub fn turns(&self) -> u64 {
        self.header().turns.load(Ordering::Acquire)
    }

    pub fn set_main_thread(&self, id: u32) {
        self.header().main_thread.store(id, Ordering::Release);
    }

    pub fn main_thread(&self) -> u32 {
        self.header().main_thread.load(Ordering::Acquire)
    }

    /// The program ends because it wants to.
    pub fn say_goodbye(&self) {
        self.header().farewell.store(1, Ordering::Release);
    }

    pub fn said_goodbye(&self) -> bool {
        self.header().farewell.load(Ordering::Acquire) == 1
    }

    fn slots(&self) -> &[Slot; SLOTS] {
        // SAFETY: the part has room for as many, starts at a page and consists
        // of plain bytes. A name is written before its length says so.
        unsafe { &*self.memory.as_ptr().add(GAUGES.at).cast::<[Slot; SLOTS]>() }
    }

    /// The gauge of that name. Without a free slot it leads nowhere.
    pub fn gauge(&'static self, name: &str, kind: GaugeKind) -> Gauge {
        let name = &name.as_bytes()[..name.len().min(NAME)];
        let _writing = self.writing.lock();
        for (number, slot) in self.slots().iter().enumerate() {
            let length = slot.length.load(Ordering::Acquire) as usize;
            if length == 0 {
                let at = GAUGES.at + number * size_of::<Slot>() + std::mem::offset_of!(Slot, name);
                self.put(at, name);
                slot.kind.store(kind as u32, Ordering::Relaxed);
                slot.length.store(name.len() as u32, Ordering::Release);
            } else if &slot.name[..length.min(NAME)] != name {
                continue;
            }
            return Gauge { slot: Some(&slot.value), kind };
        }
        Gauge::none(kind)
    }

    /// Name, kind and value of every gauge. Peaks start again.
    pub fn read_gauges(&self) -> Vec<(String, GaugeKind, f64)> {
        let mut gauges = Vec::new();
        for slot in self.slots() {
            let length = slot.length.load(Ordering::Acquire) as usize;
            if length == 0 {
                break;
            }
            let kind = match slot.kind.load(Ordering::Relaxed) {
                1 => GaugeKind::Level,
                2 => GaugeKind::Count,
                _ => GaugeKind::Peak,
            };
            let bits = match kind {
                GaugeKind::Peak => slot.value.swap(0, Ordering::Relaxed),
                _ => slot.value.load(Ordering::Relaxed),
            };
            let name = String::from_utf8_lossy(&slot.name[..length.min(NAME)]).into_owned();
            gauges.push((name, kind, f64::from_bits(bits)));
        }
        gauges
    }
}

impl Call {
    /// Called in a crash too: it takes no lock and no memory.
    pub fn ask(&self, kind: u32, thread: u32) -> u32 {
        self.kind.store(kind, Ordering::Relaxed);
        self.thread.store(thread, Ordering::Relaxed);
        self.asked.fetch_add(1, Ordering::Release) + 1
    }

    /// The question that has no answer yet: its number, kind and thread.
    pub fn pending(&self) -> Option<(u32, u32, u32)> {
        let asked = self.asked.load(Ordering::Acquire);
        let is_open = asked != self.answered.load(Ordering::Relaxed);
        is_open.then(|| (asked, self.kind.load(Ordering::Relaxed), self.thread.load(Ordering::Relaxed)))
    }

    pub fn was_asked(&self) -> bool {
        self.asked.load(Ordering::Acquire) > 0
    }

    pub fn answer(&self, number: u32) {
        self.answered.store(number, Ordering::Release);
    }

    pub fn is_answered(&self, number: u32) -> bool {
        self.answered.load(Ordering::Acquire) >= number
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> (tempfile::TempDir, &'static Page, Page) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("page");
        let mine = Page::create(&path).unwrap();
        let theirs = Page::open(&path).unwrap();
        (folder, Box::leak(Box::new(mine)), theirs)
    }

    #[test]
    fn the_other_side_reads_what_was_written() {
        let (_folder, mine, theirs) = pages();
        assert_eq!(theirs.trail(), Vec::<String>::new());
        mine.note("one");
        mine.note("two\nlines");
        mine.log("private");
        assert_eq!(theirs.trail(), ["one", "two lines"]);
        assert_eq!(theirs.log_lines(), ["private"]);
        assert!(mine.set_state(b"{\"a\":1}"));
        assert_eq!(theirs.state().unwrap(), b"{\"a\":1}");
        assert!(!mine.set_state(&vec![0; STATE.size + 1]));
        assert_eq!(theirs.state().unwrap(), b"{\"a\":1}");
        assert!(mine.set_context(&[7; 2000]));
        assert_eq!(theirs.context().unwrap(), [7; 2000]);
        assert!(!theirs.said_goodbye());
        mine.say_goodbye();
        assert!(theirs.said_goodbye());
    }

    #[test]
    fn a_full_trail_keeps_the_newest_whole_lines() {
        let (_folder, mine, theirs) = pages();
        for number in 0..20_000 {
            mine.note(&format!("line {number} ščř"));
        }
        let trail = theirs.trail();
        assert_eq!(trail.last().unwrap(), "line 19999 ščř");
        let first: usize = trail[0].split(' ').nth(1).unwrap().parse().unwrap();
        assert_eq!(trail.len(), 20_000 - first);
        assert!(trail.iter().all(|line| line.starts_with("line ") && line.ends_with(" ščř")));
    }

    #[test]
    fn gauges_count_hold_and_peak() {
        let (_folder, mine, theirs) = pages();
        let frames = mine.gauge("frames", GaugeKind::Count);
        let blocks = mine.gauge("blocks", GaugeKind::Level);
        let worst = mine.gauge("worst_ms", GaugeKind::Peak);
        mine.gauge("frames", GaugeKind::Count).put(1.0);
        frames.put(2.0);
        blocks.put(9.0);
        blocks.put(7.0);
        worst.put(12.5);
        worst.put(3.0);
        let read = |page: &Page| page.read_gauges().into_iter().map(|(_, _, value)| value).collect::<Vec<_>>();
        assert_eq!(read(&theirs), [3.0, 7.0, 12.5]);
        assert_eq!(read(&theirs), [3.0, 7.0, 0.0]);
        for number in 0..2 * SLOTS {
            mine.gauge(&format!("more {number}"), GaugeKind::Level).put(1.0);
        }
        assert_eq!(theirs.read_gauges().len(), SLOTS);
    }

    #[test]
    fn a_call_is_open_until_its_answer() {
        let (_folder, mine, theirs) = pages();
        assert_eq!(theirs.crash_call().pending(), None);
        let number = mine.crash_call().ask(4, 77);
        assert_eq!(theirs.crash_call().pending(), Some((number, 4, 77)));
        assert!(!mine.crash_call().is_answered(number));
        theirs.crash_call().answer(number);
        assert!(mine.crash_call().is_answered(number));
        assert_eq!(theirs.crash_call().pending(), None);
    }

    #[test]
    fn nested_loops_are_one_turn() {
        let (_folder, mine, theirs) = pages();
        for works in [true, true, false, false, true] {
            mine.turn(works);
        }
        assert_eq!(theirs.turns(), 3);
    }

    #[test]
    fn something_else_is_no_page() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("page");
        std::fs::write(&path, vec![0; SIZE]).unwrap();
        assert!(Page::open(&path).is_err());
        std::fs::write(&path, b"short").unwrap();
        assert!(Page::open(&path).is_err());
    }
}
