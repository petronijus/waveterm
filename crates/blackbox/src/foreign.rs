//! What a program in another language says when it dies: the traceback on its
//! standard error. One reader for each language, and no help from the program.

use std::sync::LazyLock;

use regex::Regex;

use crate::report::Frame;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Traceback {
    pub language: &'static str,
    pub reason: String,
    pub message: String,
    /// The innermost first.
    pub frames: Vec<Frame>,
}

macro_rules! pattern {
    ($name:ident, $text:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("it is valid"));
    };
}

// A signal, such as from C code, has a line of its own form: `SIGSEGV: …`.
pattern!(GO, r"^(panic|fatal error|SIG[A-Z]+): (.*)$");
pattern!(GO_PLACE, r"^\s+(\S.*\.(?:go|s|c)):(\d+)(?: \+0x[0-9a-f]+)?(?: fp=.*)?$");
pattern!(PYTHON_PLACE, r#"^\s+File "(.+)", line (\d+)(?:, in (.+))?$"#);
pattern!(
    ERROR,
    r"^(?:Uncaught )?([A-Za-z_][\w.$]*(?:Error|Exception|Exit|Interrupt|Warning|Iteration|Throwable)?)(?: \[\w+\])?(?:: ?(.*))?$"
);
pattern!(NODE_PLACE, r"^\s+at (?:(?:async )?(.+?) \()?((?:file://|node:|/|[A-Za-z]:\\)?[^\s()]*?):(\d+):\d+\)?$");
pattern!(JAVA, r#"^(?:Exception in thread "[^"]*" |Caused by: )([\w.$]+)(?:: (.*))?$"#);
pattern!(JAVA_PLACE, r"^\s+at (?:[\w.@-]+/)*([\w.$<>]+)\((?:([\w$]+\.\w+):(\d+)|[^)]*)\)$");
pattern!(RUST, r"^thread '(?:.*)'(?: \(\d+\))? panicked at (.+?)(?::(\d+):\d+)?:?$");
pattern!(RUST_FRAME, r"^\s+\d+: (?:0x[0-9a-f]+ - )?(.+)$");
pattern!(RUST_PLACE, r"^\s+at (.+?):(\d+)(?::\d+)?$");
pattern!(DART_FRAME, r"^#\d+\s+(.+?) \((.+?)(?::(\d+)(?::\d+)?)?\)$");
pattern!(
    TERMINATE,
    r"^(?:libc\+\+abi: )?terminat(?:e called|ing).*? (?:instance of|exception of type) '?([\w:<>, ]+?)'?(?:: (.*))?$"
);
pattern!(SWIFT, r"^(?:(.+\.swift):(\d+): )?Fatal error: (.*)$");

/// The last traceback in the text.
pub fn read(text: &str) -> Option<Traceback> {
    let lines: Vec<&str> = text.lines().map(|line| line.trim_end_matches('\r')).collect();
    let found = [go, python, node, java, rust, dart, native].into_iter().filter_map(|read| read(&lines));
    found.max_by_key(|(at, _)| *at).map(|(_, traceback)| traceback)
}

type Found = Option<(usize, Traceback)>;

fn last(lines: &[&str], pattern: &Regex) -> Option<usize> {
    lines.iter().rposition(|line| pattern.is_match(line))
}

fn frame(function: &str, file: Option<&str>, line: Option<&str>, own: bool) -> Frame {
    Frame {
        function: function.trim().to_owned(),
        file: file.map(str::to_owned),
        line: line.and_then(|line| line.parse().ok()),
        own,
        ..Default::default()
    }
}

fn go_frames(lines: &[&str]) -> Vec<Frame> {
    let mut frames = Vec::new();
    for pair in lines.chunks(2) {
        let [function, place] = pair else { break };
        let Some(at) = GO_PLACE.captures(place) else { break };
        let function = function
            .strip_prefix("created by ")
            .map_or(*function, |rest| rest.rsplit_once(" in goroutine").map_or(rest, |(name, _)| name));
        let function = match function.rfind('(') {
            Some(arguments) if function.ends_with(')') => &function[..arguments],
            _ => function,
        };
        let file = &at[1];
        let is_library = ["/pkg/mod/", "/libexec/src/", "/go/src/", "@v"].iter().any(|part| file.contains(part));
        let package = function.split('/').next().unwrap_or_default();
        // The standard library's packages have no dot before the first slash.
        let is_std = function.contains('/') && !package.contains('.')
            || !function.contains('/') && !function.starts_with("main.");
        frames.push(frame(function, Some(file), at.get(2).map(|line| line.as_str()), !is_library && !is_std));
    }
    frames
}

fn go(lines: &[&str]) -> Found {
    // A panic that a second one interrupted is told first: that is the cause.
    let start = lines.iter().position(|line| GO.is_match(line))?;
    let found = GO.captures(lines[start])?;
    let stacks = lines[start..].iter().enumerate().filter(|(_, line)| line.starts_with("goroutine "));
    let stacks: Vec<_> = stacks.map(|(at, line)| (line, go_frames(&lines[start + at + 1..]))).collect();
    // After a signal none is running; the one that got it comes first, but
    // behind the scheduler's own, which is number 0.
    let (_, mut frames) = stacks
        .iter()
        .find(|(line, _)| line.contains("[running"))
        .or_else(|| stacks.iter().find(|(_, frames)| frames.iter().any(|frame| frame.own)))
        .or(stacks.first())?
        .clone();
    // What raised it says nothing about where.
    if let Some(at) = frames.iter().rposition(|frame| ["panic", "runtime.gopanic"].contains(&frame.function.as_str())) {
        frames.drain(..=at);
    }
    let message = found[2].trim_end_matches(" [recovered]").to_owned();
    Some((start, Traceback { language: "Go", reason: found[1].into(), message, frames }))
}

fn python(lines: &[&str]) -> Found {
    let start = lines.iter().rposition(|line| line.starts_with("Traceback (most recent call last):"))?;
    let mut frames = Vec::new();
    let mut end = None;
    for (at, line) in lines.iter().enumerate().skip(start + 1) {
        if let Some(found) = PYTHON_PLACE.captures(line) {
            let file = &found[1];
            let is_library =
                ["/site-packages/", "/lib/python", "\\Lib\\", "<frozen"].iter().any(|at| file.contains(at));
            let function = found.get(3).map_or("<module>", |name| name.as_str());
            frames.push(frame(function, Some(file), Some(&found[2]), !is_library));
        } else if !line.starts_with(' ') {
            end = Some(at);
            break;
        }
    }
    frames.reverse();
    let found = ERROR.captures(lines[end?])?;
    let message = found.get(2).map_or("", |message| message.as_str()).to_owned();
    Some((start, Traceback { language: "Python", reason: found[1].into(), message, frames }))
}

fn node(lines: &[&str]) -> Found {
    let is_place = |line: &&str| NODE_PLACE.is_match(line) && !JAVA_PLACE.is_match(line);
    let bottom = lines.iter().rposition(is_place)?;
    let top = lines[..bottom].iter().rposition(|line| !is_place(line))?;
    let start = lines[..=top].iter().rposition(|line| ERROR.is_match(line) && line.contains("Error"))?;
    // The message can have lines of its own, but not many.
    if top - start > 20 {
        return None;
    }
    let found = ERROR.captures(lines[start])?;
    let frames = lines[top + 1..=bottom].iter().filter_map(|line| {
        let at = NODE_PLACE.captures(line)?;
        let file = &at[2];
        let is_library = file.starts_with("node:") || file.contains("node_modules");
        let function = at.get(1).map_or("<anonymous>", |name| name.as_str());
        Some(frame(function, Some(file), Some(&at[3]), !is_library))
    });
    let message = found.get(2).map_or("", |message| message.as_str()).to_owned();
    Some((start, Traceback { language: "JavaScript", reason: found[1].into(), message, frames: frames.collect() }))
}

fn java(lines: &[&str]) -> Found {
    // The last `Caused by` is where it began.
    let start = last(lines, &JAVA)?;
    let found = JAVA.captures(lines[start])?;
    let frames = lines[start + 1..].iter().map_while(|line| JAVA_PLACE.captures(line)).map(|at| {
        let function = &at[1];
        let is_library = ["java.", "javax.", "jdk.", "sun.", "kotlin.", "kotlinx.", "scala.", "android.", "androidx."];
        let is_library = is_library.iter().any(|start| function.starts_with(start));
        frame(function, at.get(2).map(|file| file.as_str()), at.get(3).map(|line| line.as_str()), !is_library)
    });
    let message = found.get(2).map_or("", |message| message.as_str()).to_owned();
    Some((start, Traceback { language: "Java", reason: found[1].into(), message, frames: frames.collect() }))
}

fn rust(lines: &[&str]) -> Found {
    let start = lines.iter().position(|line| RUST.is_match(line))?;
    let found = RUST.captures(lines[start])?;
    let message = lines.get(start + 1).copied().unwrap_or_default();
    let mut frames: Vec<Frame> = Vec::new();
    if let Some(at) = lines[start..].iter().position(|line| *line == "stack backtrace:") {
        for line in &lines[start + at + 1..] {
            if let (Some(place), Some(frame)) = (RUST_PLACE.captures(line), frames.last_mut()) {
                let file = &place[1];
                frame.own = !["/rustc/", "/.cargo/", "/rustlib/"].iter().any(|at| file.contains(at));
                frame.file = Some(file.into());
                frame.line = place[2].parse().ok();
            } else if let Some(function) = RUST_FRAME.captures(line) {
                frames.push(frame(&function[1], None, None, false));
            } else {
                break;
            }
        }
        crate::stack::trim_panic(&mut frames);
    } else {
        frames.push(frame("", Some(&found[1]), found.get(2).map(|line| line.as_str()), true));
    }
    Some((start, Traceback { language: "Rust", reason: "panic".into(), message: message.into(), frames }))
}

fn dart(lines: &[&str]) -> Found {
    let bottom = last(lines, &DART_FRAME)?;
    let top = lines[..bottom].iter().rposition(|line| !DART_FRAME.is_match(line))?;
    let message = lines[top];
    let frames = lines[top + 1..=bottom].iter().filter_map(|line| {
        let at = DART_FRAME.captures(line)?;
        let file = &at[2];
        let is_library = file.starts_with("dart:") || file.starts_with("package:flutter");
        Some(frame(&at[1], Some(file), at.get(3).map(|line| line.as_str()), !is_library))
    });
    let (reason, message) = message.split_once(": ").unwrap_or(("Exception", message));
    Some((
        top,
        Traceback { language: "Dart", reason: reason.into(), message: message.into(), frames: frames.collect() },
    ))
}

fn native(lines: &[&str]) -> Found {
    if let Some(at) = last(lines, &SWIFT) {
        let found = SWIFT.captures(lines[at])?;
        let place = found.get(1).map(|file| frame("", Some(file.as_str()), Some(&found[2]), true));
        let frames = place.into_iter().collect();
        return Some((
            at,
            Traceback { language: "Swift", reason: "Fatal error".into(), message: found[3].into(), frames },
        ));
    }
    let at = last(lines, &TERMINATE)?;
    let found = TERMINATE.captures(lines[at])?;
    let what = lines.get(at + 1).and_then(|line| line.trim_start().strip_prefix("what():"));
    let message = found.get(2).map_or(what.unwrap_or_default(), |message| message.as_str()).trim().to_owned();
    Some((at, Traceback { language: "C++", reason: found[1].trim().into(), message, frames: Vec::new() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Language, reason, message, the frames as `function file:line` with a
    /// star at the program's own.
    fn told(text: &str) -> (String, Vec<String>) {
        let found = read(text).unwrap();
        let frames = found.frames.iter().map(|frame| {
            let place = frame.file.as_ref().map(|file| format!(" {file}:{}", frame.line.unwrap_or_default()));
            format!("{}{}{}", if frame.own { "*" } else { "" }, frame.function, place.unwrap_or_default())
        });
        (format!("{} | {} | {}", found.language, found.reason, found.message), frames.collect())
    }

    #[test]
    fn go_panics() {
        let (what, frames) = told(
            "2026/12/25 started\npanic: runtime error: index out of range [5] with length 3 [recovered]\n\tpanic: again\n\ngoroutine 7 [select]:\nmain.other()\n\t/src/other.go:1 +0x1\n\ngoroutine 34 [running]:\npanic({0x1, 0x2})\n\t/opt/homebrew/Cellar/go/1.26/libexec/src/runtime/panic.go:785 +0x124\ngithub.com/x/wave/pkg/wcore.(*Block).Close(0xc000, {0x1, 0x2})\n\t/home/me/wave/pkg/wcore/block.go:41 +0x1d\nnet/http.HandlerFunc.ServeHTTP(0x0?)\n\t/usr/local/go/src/net/http/server.go:2220 +0x29\ngithub.com/gorilla/mux.(*Router).ServeHTTP(...)\n\t/home/me/go/pkg/mod/github.com/gorilla/mux@v1.8.1/mux.go:212\ncreated by main.main in goroutine 1\n\t/home/me/wave/main.go:9 +0x20\nexit status 2\n",
        );
        assert_eq!(what, "Go | panic | runtime error: index out of range [5] with length 3");
        assert_eq!(
            frames,
            [
                "*github.com/x/wave/pkg/wcore.(*Block).Close /home/me/wave/pkg/wcore/block.go:41",
                "net/http.HandlerFunc.ServeHTTP /usr/local/go/src/net/http/server.go:2220",
                "github.com/gorilla/mux.(*Router).ServeHTTP /home/me/go/pkg/mod/github.com/gorilla/mux@v1.8.1/mux.go:212",
                "*main.main /home/me/wave/main.go:9",
            ]
        );
        assert_eq!(
            told("fatal error: concurrent map writes\n\ngoroutine 1 [running]:\nmain.f()\n\t/a/m.go:3 +0x1\n").0,
            "Go | fatal error | concurrent map writes"
        );
        let signal = "SIGABRT: abort\nPC=0x18 m=0 sigcode=0\n\ngoroutine 0 gp=0x10 m=0 mp=0x10 [idle]:\nruntime.mcall()\n\t/go/pkg/mod/golang.org/toolchain@v0.0.1/src/runtime/asm_arm64.s:339 +0x54 fp=0x16 sp=0x16 pc=0x10\n\ngoroutine 1 gp=0x14 m=nil [IO wait]:\nruntime.gopark(0x0?, 0x1)\n\t/usr/local/go/src/runtime/proc.go:435 +0xc8 fp=0x1e sp=0x1e pc=0x10\nmain.main()\n\t/a/m.go:3 +0x1 fp=0x1e sp=0x1e pc=0x10\n";
        let (what, frames) = told(signal);
        assert_eq!(what, "Go | SIGABRT | abort");
        assert_eq!(frames, ["runtime.gopark /usr/local/go/src/runtime/proc.go:435", "*main.main /a/m.go:3"]);
    }

    #[test]
    fn python_tracebacks() {
        let (what, frames) = told(
            "Traceback (most recent call last):\n  File \"/x/tool.py\", line 9, in <module>\n    run()\n    ~~~^^\n  File \"/usr/lib/python3.12/json/decoder.py\", line 337, in decode\n    x\n  File \"/x/tool.py\", line 4, in run\n    raise ValueError(\"no\")\nValueError: no\n",
        );
        assert_eq!(what, "Python | ValueError | no");
        assert_eq!(
            frames,
            ["*run /x/tool.py:4", "decode /usr/lib/python3.12/json/decoder.py:337", "*<module> /x/tool.py:9"]
        );
    }

    #[test]
    fn node_errors() {
        let (what, frames) = told(
            "/x/a.js:3\n  null.x\n       ^\n\nTypeError: Cannot read properties of null (reading 'x')\n    at load (/x/a.js:3:8)\n    at async Object.run (file:///x/node_modules/b/i.mjs:7:1)\n    at node:internal/main/run_main_module:36:49\n\nNode.js v24.1.0\n",
        );
        assert_eq!(what, "JavaScript | TypeError | Cannot read properties of null (reading 'x')");
        assert_eq!(
            frames,
            [
                "*load /x/a.js:3",
                "Object.run file:///x/node_modules/b/i.mjs:7",
                "<anonymous> node:internal/main/run_main_module:36"
            ]
        );
    }

    #[test]
    fn java_exceptions() {
        let (what, frames) = told(
            "Exception in thread \"main\" java.lang.RuntimeException: outer\n\tat com.x.Main.main(Main.java:5)\nCaused by: java.lang.NullPointerException: inner\n\tat java.base/java.util.Objects.requireNonNull(Objects.java:233)\n\tat com.x.Main.load(Main.java:9)\n\t... 1 more\n",
        );
        assert_eq!(what, "Java | java.lang.NullPointerException | inner");
        assert_eq!(frames, ["java.util.Objects.requireNonNull Objects.java:233", "*com.x.Main.load Main.java:9"]);
    }

    #[test]
    fn rust_panics() {
        let (what, frames) = told(
            "thread 'main' (4711) panicked at src/main.rs:2:5:\nno luck\nstack backtrace:\n   0: __rustc::rust_begin_unwind\n             at /rustc/20ddd/library/std/src/panicking.rs:689:5\n   1: core::panicking::panic_fmt\n             at /rustc/20ddd/library/core/src/panicking.rs:80:14\n   2: tool::load\n             at ./src/main.rs:2:5\n   3: tool::main\n             at ./src/main.rs:7:5\nnote: Some details are omitted\n",
        );
        assert_eq!(what, "Rust | panic | no luck");
        assert_eq!(frames, ["*tool::load ./src/main.rs:2", "*tool::main ./src/main.rs:7"]);
        let (_, frames) = told("thread 'a b' panicked at src/lib.rs:7:1:\noh\nnote: run with\n");
        assert_eq!(frames, ["* src/lib.rs:7"]);
    }

    #[test]
    fn others() {
        let (what, frames) = told(
            "Unhandled exception:\nBad state: closed\n#0      Store.read (package:app/store.dart:12:5)\n#1      _run (dart:isolate-patch/isolate_patch.dart:297:19)\n",
        );
        assert_eq!(what, "Dart | Bad state | closed");
        assert_eq!(frames, ["*Store.read package:app/store.dart:12", "_run dart:isolate-patch/isolate_patch.dart:297"]);
        let cpp = "terminate called after throwing an instance of 'std::runtime_error'\n  what():  boom\n";
        assert_eq!(told(cpp).0, "C++ | std::runtime_error | boom");
        let apple = "libc++abi: terminating due to uncaught exception of type std::runtime_error: boom\n";
        assert_eq!(told(apple).0, "C++ | std::runtime_error | boom");
        assert_eq!(
            told("App/main.swift:3: Fatal error: Index out of range\n"),
            ("Swift | Fatal error | Index out of range".into(), vec!["* App/main.swift:3".into()])
        );
    }

    #[test]
    fn a_log_is_no_traceback() {
        for text in ["", "listening on 8080\nError: port taken\n", "done: 3 files\nat noon:12:30\n"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn the_last_one_counts() {
        let text = "Traceback (most recent call last):\n  File \"a.py\", line 1, in a\nKeyError: 1\nretry\nTypeError: x\n    at f (/a.js:1:1)\n";
        assert_eq!(read(text).unwrap().language, "JavaScript");
    }
}
