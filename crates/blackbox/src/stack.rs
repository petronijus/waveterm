//! Stacks: read from a minidump, made readable, and boiled down to what tells
//! one cause from another.

use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::sync::LazyLock;

use anyhow::Result;
use minidump::{
    Minidump, MinidumpException, MinidumpModule, MinidumpModuleList, MinidumpSystemInfo, MinidumpThreadList,
    MinidumpThreadNames, Module,
};
use minidump_unwind::{CallStack, StackFrame, SystemInfo, walk_stack};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::report::{Frame, Kind, Thread};
use crate::symbols::{self, Symbols, file_name};

/// A stack overflow has a million frames of the same function.
const LONGEST: usize = 160;
/// The type arguments of a longer one are left out where somebody reads it.
const LONG_NAME: usize = 100;

/// Whose code is the program's own. Without names it is what is neither from
/// the toolchain nor from a package cache.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Own(pub Vec<String>);

impl Own {
    fn has(&self, frame: &Frame, is_program: bool) -> bool {
        if !self.0.is_empty() {
            return self.0.iter().any(|name| name == origin(&frame.function));
        }
        let is_foreign = |file: &String| {
            let file = file.replace('\\', "/");
            ["/rustc/", "/.cargo/registry/", "/.cargo/git/", "/rustlib/"].iter().any(|part| file.contains(part))
        };
        is_program && frame.file.as_ref().is_some_and(|file| !is_foreign(file))
    }
}

/// The crate or namespace that a function comes from.
fn origin(function: &str) -> &str {
    let start = function.trim_start_matches(['<', '&', '*', '(', '[', ' ']);
    let start = start.trim_start_matches("dyn ").trim_start_matches("mut ").trim_start_matches("const ");
    &start[..start.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(start.len())]
}

/// The stacks of a dump, and why it was made, in the system's words.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Dump {
    pub reason: String,
    pub threads: Vec<Thread>,
}

/// Whom a dump is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Blamed {
    /// The one that crashed.
    Crashed,
    Main,
    /// One that works while the others wait.
    Busy,
    Thread(u32),
}

/// Reads a dump on the computer that wrote it, as the symbols come from the
/// program and the libraries there. `symbols` is a folder with more of them.
pub fn read(dump: &Path, blamed: Blamed, main_thread: u32, own: &Own, symbols: &Path) -> Result<Dump> {
    let dump = Minidump::read_path(dump)?;
    let system: MinidumpSystemInfo = dump.get_stream()?;
    let modules = whole(&dump.get_stream()?);
    let threads: MinidumpThreadList = dump.get_stream()?;
    let names: MinidumpThreadNames = dump.get_stream().unwrap_or_default();
    let exception: Option<MinidumpException> = dump.get_stream().ok();
    let memory = dump.get_memory().unwrap_or_default();
    let program = modules.main_module().map(|module| module.code_file().into_owned());

    let crashed = exception.as_ref().map(MinidumpException::get_crashing_thread_id);
    let main = if cfg!(target_os = "macos") { None } else { Some(main_thread) };
    let first = threads.threads.first().map(|thread| thread.raw.thread_id);
    let main = main.or(first);
    let is_busy = blamed == Blamed::Busy;
    let blamed = match blamed {
        Blamed::Crashed => crashed,
        Blamed::Main => main,
        Blamed::Busy => None,
        Blamed::Thread(id) => Some(id),
    };

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let provider = runtime.block_on(Symbols::new(&system, &modules, symbols));
    let info = SystemInfo {
        os: system.os,
        os_version: None,
        os_build: None,
        cpu: system.cpu,
        cpu_info: None,
        cpu_microcode_version: None,
        cpu_count: 1,
    };
    let mut stacks = Vec::new();
    for thread in &threads.threads {
        let id = thread.raw.thread_id;
        let of_crash = exception.as_ref().filter(|_| crashed == Some(id));
        let context = match of_crash {
            Some(exception) => exception.context(&system, None),
            None => thread.context(&system, None),
        };
        let Some(context) = context else { continue };
        let mut stack = CallStack::with_context(context.into_owned());
        let memory = thread.stack_memory(&memory);
        runtime.block_on(walk_stack(0, (), &mut stack, memory, &modules, &info, &provider));
        let name = names.get_name(id).map(|name| name.trim_end_matches('\0').to_owned());
        // Linux gives it the name of the program.
        let name = if main == Some(id) { Some("main".into()) } else { name.filter(|name| !name.is_empty()) };
        let mut frames = frames(&stack.frames, program.as_deref(), own);
        if of_crash.is_some() {
            trim_handler(&mut frames);
        }
        let name = name.unwrap_or_else(|| format!("thread {id}"));
        stacks.push(Thread { name, blamed: blamed == Some(id), frames });
    }
    if is_busy && let Some(thread) = stacks.iter_mut().find(|thread| !waits(&thread.frames)) {
        thread.blamed = true;
    }
    stacks.sort_by_key(|thread| !thread.blamed);
    let reason = exception.map(|exception| exception.get_crash_reason(system.os, system.cpu).to_string());
    // So the kernel names a signal that the program sent to itself, and the
    // only one of them that is caught is this.
    let reason = reason.map(|reason| if reason == "EXC_SOFTWARE / 0x00010003" { "SIGABRT".into() } else { reason });
    Ok(Dump { reason: reason.unwrap_or_default(), threads: stacks })
}

/// On Linux a file with gaps between its segments, as every program for arm64
/// has them, is a module for each part. Places count from the first one.
fn whole(parts: &MinidumpModuleList) -> MinidumpModuleList {
    let mut modules: Vec<MinidumpModule> = Vec::new();
    for part in parts.iter() {
        let Some(module) = modules.iter_mut().find(|module| module.name == part.name) else {
            modules.push(part.clone());
            continue;
        };
        let end = |module: &MinidumpModule| module.base_address() + module.size();
        let end = end(module).max(end(part));
        if part.base_address() < module.base_address() {
            *module = part.clone();
        }
        module.raw.size_of_image = u32::try_from(end - module.base_address()).unwrap_or(u32::MAX);
    }
    MinidumpModuleList::from_modules(modules)
}

fn frames(found: &[StackFrame], program: Option<&str>, own: &Own) -> Vec<Frame> {
    let mut frames = Vec::new();
    // Of a very deep stack both ends matter.
    let skipped = if found.len() > LONGEST { LONGEST / 2..found.len() - LONGEST / 2 } else { 0..0 };
    for (number, frame) in found.iter().enumerate() {
        if skipped.contains(&number) {
            if number == skipped.start {
                frames.push(Frame { function: format!("… {} more …", skipped.len()), ..Default::default() });
            }
            continue;
        }
        let module = frame.module.as_ref();
        let path = module.map(|module| module.code_file().into_owned());
        let is_program = path.is_some() && path.as_deref() == program;
        let place = |function: &str, file: Option<&String>, line| {
            let mut made = Frame {
                function: function.to_owned(),
                file: file.cloned(),
                line,
                module: path.as_ref().map(|path| file_name(path).to_owned()),
                offset: module.map(|module| frame.instruction.saturating_sub(module.base_address())),
                own: false,
            };
            made.own = own.has(&made, is_program);
            made
        };
        for inline in &frame.inlines {
            frames.push(place(&inline.function_name, inline.source_file_name.as_ref(), inline.source_line));
        }
        let function = frame.function_name.as_deref().unwrap_or_default();
        frames.push(place(function, frame.source_file_name.as_ref(), frame.source_line));
    }
    frames
}

/// On macOS a signal handler notices an abort, and is above it on the stack.
fn trim_handler(frames: &mut Vec<Frame>) {
    let Some(end) = frames.iter().position(|frame| frame.function == "_sigtramp") else { return };
    if frames[..end].iter().any(|frame| frame.function.contains("crash_handler::")) {
        frames.drain(..=end);
    }
}

/// Fills in files and lines from a symbol file: a program or library with its
/// symbols, a `.debug` file or a `.dSYM` folder. `module` is the name it has in
/// the report. Tells how many frames it knew.
pub fn resolve(threads: &mut [Thread], module: &str, symbols: &Path, own: &Own) -> Result<usize> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let manager = wholesym::SymbolManager::with_config(wholesym::SymbolManagerConfig::default());
    let map = runtime.block_on(symbols::load(&manager, symbols))?;
    let mut known = 0;
    for thread in threads {
        let mut frames: Vec<Frame> = Vec::new();
        let mut last = None;
        for frame in std::mem::take(&mut thread.frames) {
            let offset = frame.offset.filter(|_| frame.module.as_deref() == Some(module));
            let Some(offset) = offset.and_then(|offset| u32::try_from(offset).ok()) else {
                last = None;
                frames.push(frame);
                continue;
            };
            // The functions that were built into one share its place.
            if last == Some(offset) {
                continue;
            }
            let Some(found) = runtime.block_on(map.lookup(wholesym::LookupAddress::Relative(offset))) else {
                frames.push(frame);
                continue;
            };
            last = Some(offset);
            known += 1;
            let place = |function: String, file: Option<String>, line| {
                let mut made = Frame { function, file, line, offset: frame.offset, ..frame.clone() };
                made.own = own.has(&made, true);
                made
            };
            let Some(inner) = found.frames.filter(|inner| !inner.is_empty()) else {
                frames.push(place(found.symbol.name, None, None));
                continue;
            };
            // The last one is the function itself, whose symbol has the whole
            // name.
            let outer = inner.len() - 1;
            for (number, at) in inner.into_iter().enumerate() {
                let function = at.function.filter(|_| number < outer);
                let function = function.unwrap_or_else(|| found.symbol.name.clone());
                frames.push(place(function, at.file_path.map(|path| path.raw_path().to_owned()), at.line_number));
            }
        }
        thread.frames = frames;
    }
    Ok(known)
}

/// The program or library that symbols belong to: a `.dSYM` has its name.
pub fn module_of(symbols: &Path) -> Option<String> {
    let file = symbols::file(symbols).ok()?;
    let is_split = file.extension().is_some_and(|kind| kind == "debug" || kind == "pdb");
    let name = if is_split { file.file_stem() } else { file.file_name() };
    Some(name?.to_string_lossy().into_owned())
}

/// A function's name without what changes from build to build or says little:
/// type arguments, closures, hashes, and the trait of `<Type as Trait>::name`.
pub fn plain(function: &str) -> String {
    static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"::h[0-9a-f]{16}$").expect("it is valid"));
    static CLOSURE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"::\{[^{}]*\}|::\{\{[^{}]*\}\}|\.func\d+(\.\d+)*").expect("it is valid"));
    let function = HASH.replace(function, "");
    let function = CLOSURE.replace_all(&function, "");
    let mut name = function.trim();
    let mut rest = "";
    if let Some(inner) = name.strip_prefix('<') {
        let mut depth = 1;
        let end = inner.char_indices().find(|&(at, c)| {
            depth += match c {
                '<' => 1,
                '>' if !inner[..at].ends_with('-') => -1,
                _ => 0,
            };
            depth == 0
        });
        if let Some((end, _)) = end {
            name = &inner[..end];
            rest = &inner[end + 1..];
            depth = 0;
            for (at, c) in name.char_indices() {
                match c {
                    '<' => depth += 1,
                    '>' if !name[..at].ends_with('-') => depth -= 1,
                    ' ' if depth == 0 && name[at..].starts_with(" as ") => {
                        name = &name[..at];
                        break;
                    }
                    _ => (),
                }
            }
        }
    }
    let mut plain = String::new();
    let mut depth = 0;
    for c in name.chars().chain(rest.chars()) {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => (),
        }
    }
    plain.replace("::::", "::").trim_end_matches("::").to_owned()
}

/// Its last two parts: enough for a title.
pub fn short(function: &str) -> String {
    let plain = plain(function);
    let plain = plain.rsplit('/').next().unwrap_or_default();
    let parts: Vec<&str> = plain.split("::").collect();
    parts[parts.len().saturating_sub(2)..].join("::")
}

/// A thread that waits is in the kernel, in one of few functions.
fn waits(frames: &[Frame]) -> bool {
    const WAITS: [&str; 13] = [
        "wait",
        "poll",
        "select",
        "kevent",
        "mach_msg",
        "sleep",
        "read",
        "recv",
        "accept",
        "workq_kernreturn",
        "futex",
        "sigsuspend",
        "syscall",
    ];
    frames.first().is_none_or(|frame| {
        let name = frame.function.to_lowercase();
        name.is_empty() || WAITS.iter().any(|wait| name.contains(wait))
    })
}

/// What a language puts between two functions that somebody wrote.
fn is_plumbing(function: &str) -> bool {
    let name = plain(function);
    [
        "std::panicking::",
        "std::panic::",
        "std::rt::",
        "std::sys::backtrace::",
        "std::thread::lifecycle::",
        "std::sys::thread::",
        "core::panic::unwind_safe::",
        "core::ops::function::",
        "alloc::boxed::Box::call_once",
        "__rust_try",
    ]
    .iter()
    .any(|start| name.starts_with(start))
        || name.ends_with("::call_once")
}

/// The frames to show somebody. All are in the report.
pub fn telling(frames: &[Frame]) -> Vec<Frame> {
    // Without a file the name is only that of the outermost function here.
    // Somebody with the symbols can find the ones built into it by the place.
    let is_only_a_place = |frame: &Frame| frame.file.is_none() && frame.module.is_some() && frame.offset.is_some();
    let says_something = |frame: &Frame| !frame.function.is_empty() && !is_plumbing(&frame.function);
    let is_telling = |frame: &&Frame| frame.own || is_only_a_place(frame) || says_something(frame);
    let mut frames: Vec<Frame> = frames.iter().filter(is_telling).cloned().collect();
    for frame in &mut frames {
        if frame.function.chars().count() > LONG_NAME {
            frame.function = plain(&frame.function);
        }
    }
    frames
}

/// Functions that are at the top of every panic or abort, and say nothing.
fn is_boring(function: &str) -> bool {
    const NAMES: [&str; 26] = [
        "abort",
        "raise",
        "kill",
        "exit",
        "pthread_kill",
        "tgkill",
        "gsignal",
        "memcpy",
        "memmove",
        "memset",
        "malloc",
        "free",
        "realloc",
        "strlen",
        "semaphore_wait_trap",
        "semaphore_timedwait_trap",
        "mach_msg_trap",
        "mach_msg2_trap",
        "psynch_cvwait",
        "psynch_mutexwait",
        "ulock_wait",
        "syscall",
        "poll",
        "panic",
        "throw",
        "rust_try",
    ];
    const ORIGINS: [&str; 8] =
        ["std", "core", "alloc", "crash_handler", "crash_context", "backtrace", "rust_panic", "runtime"];
    let name = plain(function);
    name.is_empty()
        || name.starts_with('…')
        || NAMES.contains(&name.trim_start_matches('_'))
        || ORIGINS.contains(&origin(&name))
        || is_recorder(&name)
        || name.contains("rust_begin_unwind")
        || name.contains("rust_foreign_exception")
}

/// This library, as a part of the program that uses it.
fn is_recorder(plain: &str) -> bool {
    ["recorder", "line", "page", "main_loop", "tracing"]
        .iter()
        .any(|module| plain.strip_prefix("blackbox::").is_some_and(|rest| rest.starts_with(&format!("{module}::"))))
}

/// The function to look at first: the innermost of the program itself, or else
/// the innermost that says something.
pub fn culprit(frames: &[Frame]) -> Option<&Frame> {
    let own = frames.iter().find(|frame| frame.own && !is_boring(&frame.function));
    own.or_else(|| frames.iter().find(|frame| !is_boring(&frame.function)))
}

/// Takes off what a panic and its report put on top of the stack.
pub fn trim_panic(frames: &mut Vec<Frame>) {
    let is_panic = |frame: &Frame| {
        let name = plain(&frame.function);
        // This is at the bottom of each thread, and not a panic.
        if name.contains("catch_unwind") || name.starts_with("std::panicking::try") {
            return false;
        }
        ["std::panicking::", "core::panicking::", "std::panic::"].iter().any(|at| name.starts_with(at))
            || is_recorder(&name)
            || ["__rustc::rust_begin_unwind", "rust_begin_unwind", "rust_panic"].contains(&name.as_str())
            || name.ends_with("::panic_fmt")
            || name.ends_with("::unwrap_failed")
            || name.ends_with("::expect_failed")
    };
    let top = frames.iter().take(64).position(|frame| frame.own && !is_boring(&frame.function));
    let top = top.unwrap_or(frames.len().min(40));
    if let Some(last) = frames[..top].iter().rposition(is_panic) {
        frames.drain(..=last);
    }
}

/// The outer part that two stacks of one thread share: what it was doing all
/// the time, whatever it did inside of that.
pub fn common(first: &[Frame], second: &[Frame]) -> Vec<Frame> {
    let is_same = |(a, b): &(&Frame, &Frame)| a.function == b.function && (a.offset == b.offset || a.own);
    let shared = first.iter().rev().zip(second.iter().rev()).take_while(is_same).count();
    second[second.len() - shared..].to_vec()
}

/// The same for the same cause, whatever the version, the computer and the
/// lines.
pub fn fingerprint(kind: Kind, part: Option<&str>, reason: &str, message: &str, frames: &[Frame]) -> String {
    let names = |is_wanted: &dyn Fn(&&Frame) -> bool| {
        let mut names: Vec<String> = Vec::new();
        for frame in frames.iter().filter(is_wanted) {
            let name = plain(&frame.function);
            // A recursion is as deep as it happens to be.
            if !names.contains(&name) {
                names.push(name);
            }
            if names.len() == 3 {
                break;
            }
        }
        names
    };
    let mut names = names(&|frame| frame.own && !is_boring(&frame.function));
    if names.is_empty() {
        names = frames.iter().filter(|frame| !is_boring(&frame.function)).take(3).map(|f| plain(&f.function)).collect();
    }
    if names.is_empty() {
        names = vec![reason.to_owned(), without_values(message)];
    }
    let key = format!("1\n{}\n{}\n{}", kind.name(), part.unwrap_or_default(), names.join("\n"));
    // FNV-1a: it has to stay the same for years, which `Hash` does not promise.
    let hash = key
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

/// A message without the numbers and texts that differ each time.
fn without_values(message: &str) -> String {
    static VALUES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""[^"]*"|'[^']*'|`[^`]*`|0x[0-9a-fA-F]+|(/[\w.@-]+){2,}|\d+"#).expect("it is valid")
    });
    VALUES.replace_all(message.lines().next().unwrap_or_default(), "_").into_owned()
}

/// The names of the threads that did something of the program's own.
pub fn busy_threads(threads: &[Thread]) -> impl Iterator<Item = &Thread> {
    let mut seen = BTreeSet::new();
    threads.iter().filter(move |thread| {
        let culprit = thread.frames.iter().find(|frame| frame.own && !is_boring(&frame.function));
        !thread.blamed && culprit.is_some_and(|frame| seen.insert(plain(&frame.function)))
    })
}

/// A source file as it reads best: relative to the package it belongs to.
pub fn short_file(file: &str) -> String {
    let file = file.replace('\\', "/");
    for marker in ["/registry/src/", "/git/checkouts/", "/pkg/mod/", "/site-packages/", "/node_modules/"] {
        if let Some((_, rest)) = file.split_once(marker) {
            return if marker == "/registry/src/" {
                rest.split_once('/').map_or(rest, |(_, rest)| rest).to_owned()
            } else {
                rest.to_owned()
            };
        }
    }
    if let Some((_, rest)) =
        file.split_once("/library/").filter(|_| file.contains("/rustc/") || file.contains("rustlib"))
    {
        return rest.to_owned();
    }
    let parts: Vec<_> = Path::new(&file).components().filter(|part| matches!(part, Component::Normal(_))).collect();
    let start = parts
        .iter()
        .position(|part| matches!(part.as_os_str().to_str(), Some("crates" | "src" | "cmd" | "pkg" | "lib")));
    let start = start.unwrap_or(parts.len().saturating_sub(3));
    parts[start..].iter().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_in_parts_is_one_module() {
        let parts = [(0x5000, 0x2000, "tool"), (0x1000, 0x3000, "tool"), (0x9000, 0x1000, "libc")];
        let parts = parts.map(|(base, size, name)| MinidumpModule::new(base, size, name));
        let modules = whole(&MinidumpModuleList::from_modules(parts.into()));
        let main = modules.main_module().unwrap();
        assert_eq!((main.name.as_str(), main.base_address(), main.size()), ("tool", 0x1000, 0x6000));
        assert_eq!(modules.iter().count(), 2);
        assert_eq!(modules.module_at_address(0x5500).unwrap().base_address(), 0x1000);
    }

    use super::*;

    fn frame(function: &str, own: bool) -> Frame {
        Frame { function: function.into(), own, ..Default::default() }
    }

    #[test]
    fn names_lose_what_changes() {
        for (name, expected) in [
            ("wave_app::views::open::{closure#0}", "wave_app::views::open"),
            ("<wave_app::term::View as gpui::Render>::render", "wave_app::term::View::render"),
            ("<wave_app::Shared<core::option::Option<u32>>>::get::<u8>", "wave_app::Shared::get"),
            ("core::ptr::drop_in_place::<alloc::vec::Vec<u8>>::h0123456789abcdef", "core::ptr::drop_in_place"),
            ("<fn() -> u32 as core::ops::FnOnce<()>>::call_once", "fn() -> u32::call_once"),
            ("github.com/x/wave/pkg/wcore.(*Block).Close.func1.2", "github.com/x/wave/pkg/wcore.(*Block).Close"),
            ("main", "main"),
        ] {
            assert_eq!(plain(name), expected);
        }
        assert_eq!(short("<wave_app::term::View as gpui::Render>::render"), "View::render");
        assert_eq!(short("github.com/x/wave/pkg/wcore.(*Block).Close.func1"), "wcore.(*Block).Close");
    }

    #[test]
    fn the_innermost_own_function_is_blamed() {
        let frames = [frame("abort", false), frame("gpui::paint", false), frame("app::draw", true)];
        assert_eq!(culprit(&frames).unwrap().function, "app::draw");
        assert_eq!(culprit(&frames[..2]).unwrap().function, "gpui::paint");
        assert_eq!(culprit(&frames[..1]), None);
        let own = Own(vec!["app".into()]);
        assert!(own.has(&frame("<app::View as gpui::Render>::render", false), true));
        assert!(!own.has(&frame("<alloc::boxed::Box<app::View>>::drop", false), true));
        let mut found = frame("anything::run", false);
        assert!(!Own::default().has(&found, true));
        found.file = Some("/home/me/tool/src/main.rs".into());
        assert!(Own::default().has(&found, true));
        assert!(!Own::default().has(&found, false));
        found.file = Some(r"C:\Users\me\.cargo\registry\src\index\gpui\src\app.rs".into());
        assert!(!Own::default().has(&found, true));
    }

    #[test]
    fn a_fingerprint_names_the_cause() {
        let stack = |line, closure: &str| {
            let mut own = frame(&format!("app::load::{{closure#{closure}}}"), true);
            own.line = Some(line);
            vec![frame("abort", false), own, frame("app::main", true)]
        };
        let of = |kind, frames: &[Frame], message| fingerprint(kind, None, "SIGABRT", message, frames);
        assert_eq!(of(Kind::Crash, &stack(1, "0"), "a"), of(Kind::Crash, &stack(90, "3"), "b"));
        assert_ne!(of(Kind::Crash, &stack(1, "0"), ""), of(Kind::Hang, &stack(1, "0"), ""));
        assert_ne!(of(Kind::Crash, &stack(1, "0"), ""), of(Kind::Crash, &stack(1, "0")[2..], ""));
        assert_eq!(of(Kind::Error, &[], "no file \"a b\" at 12"), of(Kind::Error, &[], "no file \"c\" at 7"));
        assert_ne!(of(Kind::Error, &[], "no file"), of(Kind::Error, &[], "no folder"));
        let deep: Vec<Frame> = std::iter::repeat_n(frame("app::walk", true), 50).collect();
        assert_eq!(of(Kind::Crash, &deep, ""), of(Kind::Crash, &deep[..9], ""));
    }

    #[test]
    fn a_panic_is_taken_off_the_top() {
        let mut frames = vec![
            frame("mach_msg2_trap", false),
            frame("blackbox::recorder::on_panic", false),
            frame("std::panicking::rust_panic_with_hook", false),
            frame("core::panicking::panic_fmt", false),
            frame("core::option::unwrap_failed", false),
            frame("app::open", true),
            frame("std::panicking::catch_unwind", false),
        ];
        trim_panic(&mut frames);
        assert_eq!(frames[0].function, "app::open");
        assert_eq!(frames.len(), 2);
    }

    #[test]
    fn what_a_hang_did_all_the_time() {
        let first = [frame("read", false), frame("app::a", true), frame("app::load", true), frame("main", false)];
        let second = [frame("app::b", true), frame("app::load", true), frame("main", false)];
        assert_eq!(common(&first, &second), second[1..]);
        assert_eq!(common(&first, &first), first);
    }

    #[test]
    fn files_are_told_from_their_package_on() {
        for (file, expected) in [
            ("/Users/me/dev/one/crates/wave-app/src/main.rs", "crates/wave-app/src/main.rs"),
            ("/Users/me/.cargo/registry/src/index.crates.io-1949/gpui-0.1/src/app.rs", "gpui-0.1/src/app.rs"),
            ("/rustc/20ddd017/library/std/src/panic.rs", "std/src/panic.rs"),
            ("/usr/lib/python3/site-packages/flask/app.py", "flask/app.py"),
            ("/home/me/very/deep/tool.py", "very/deep/tool.py"),
        ] {
            assert_eq!(short_file(file), expected);
        }
    }
}
