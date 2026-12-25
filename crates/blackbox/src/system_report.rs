//! What the system writes itself when a program crashes. It is all there is
//! about a program that does not know of a recorder.

use crate::report::Thread;

/// The system's words for the crash, and the stacks.
#[derive(Debug, Default)]
pub struct Found {
    pub reason: String,
    pub threads: Vec<Thread>,
}

/// Looks for the report about a process that has just ended. The system may
/// need some seconds to write it.
#[cfg(target_os = "macos")]
pub fn find(pid: u32) -> Option<Found> {
    use std::time::{Duration, Instant, SystemTime};

    let folder = std::env::home_dir()?.join("Library/Logs/DiagnosticReports");
    let since = SystemTime::now() - Duration::from_secs(60);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let is_new = entry.metadata().and_then(|data| data.modified()).is_ok_and(|at| at > since);
            if !is_new || entry.path().extension().is_none_or(|kind| kind != "ips") {
                continue;
            }
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            if let Some(found) = apple(&text, pid) {
                return Some(found);
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    None
}

#[cfg(target_os = "linux")]
pub fn find(pid: u32) -> Option<Found> {
    // It waits until the memory of the process is written.
    for _ in 0..20 {
        let output = std::process::Command::new("coredumpctl")
            .args(["info", "--no-pager", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if let Some(found) = systemd(&String::from_utf8_lossy(&output.stdout)) {
            return Some(found);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    None
}

#[cfg(windows)]
pub fn find(_: u32) -> Option<Found> {
    None
}

/// An `.ips` file: a line of JSON about the file, and the report as another.
#[cfg(any(target_os = "macos", test))]
fn apple(text: &str, pid: u32) -> Option<Found> {
    use crate::report::Frame;
    use serde_json::Value;

    let report: Value = serde_json::from_str(text.split_once('\n')?.1).ok()?;
    if report["pid"].as_u64() != Some(u64::from(pid)) {
        return None;
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let exception = &report["exception"];
    let mut reason = format!("{} / {}", text(&exception["type"]), text(&exception["signal"]));
    if let Some(subtype) = exception["subtype"].as_str() {
        reason = format!("{reason} / {subtype}");
    }
    let program = text(&report["procPath"]);
    let images = report["usedImages"].as_array()?;
    let frame = |frame: &Value| {
        let image = frame["imageIndex"].as_u64().and_then(|index| images.get(index as usize));
        Frame {
            function: text(&frame["symbol"]),
            file: frame["sourceFile"].as_str().map(str::to_owned),
            line: frame["sourceLine"].as_u64().map(|line| line as u32),
            module: image.map(|image| text(&image["name"])),
            offset: frame["imageOffset"].as_u64(),
            own: image.is_some_and(|image| image["path"].as_str() == Some(&program)),
        }
    };
    let threads = report["threads"].as_array()?.iter().enumerate().map(|(number, thread)| {
        let name = thread["name"].as_str().or(thread["queue"].as_str());
        Thread {
            name: name.map_or_else(|| format!("thread {number}"), str::to_owned),
            blamed: thread["triggered"].as_bool() == Some(true),
            frames: thread["frames"].as_array().into_iter().flatten().map(frame).collect(),
        }
    });
    let mut threads: Vec<Thread> = threads.collect();
    threads.sort_by_key(|thread| !thread.blamed);
    Some(Found { reason, threads })
}

/// The words of `coredumpctl info`.
#[cfg(any(target_os = "linux", test))]
fn systemd(text: &str) -> Option<Found> {
    use crate::report::Frame;
    use regex::Regex;

    let frame = Regex::new(r"^\s*#\d+\s+0x[0-9a-f]+ (.+?) \((.+?) \+ 0x([0-9a-f]+)\)").expect("it is valid");
    let mut found = Found::default();
    let mut program = String::new();
    for line in text.lines() {
        let line = line.trim_start_matches([' ', '│', '├', '└', '─']);
        if let Some(signal) = line.strip_prefix("Signal: ") {
            found.reason = signal.split_once('(').map_or(signal, |(_, name)| name.trim_end_matches(')')).into();
            found.reason.insert_str(0, "SIG");
        } else if let Some(path) = line.strip_prefix("Executable: ") {
            program = path.rsplit('/').next().unwrap_or_default().into();
        } else if let Some(id) = line.strip_prefix("Stack trace of thread ") {
            let name = format!("thread {}", id.trim_end_matches(':'));
            found.threads.push(Thread { name, blamed: found.threads.is_empty(), ..Default::default() });
        } else if let (Some(at), Some(thread)) = (frame.captures(line), found.threads.last_mut()) {
            thread.frames.push(Frame {
                function: Some(&at[1]).filter(|name| *name != "n/a").unwrap_or_default().into(),
                own: at[2] == program,
                module: Some(at[2].into()),
                offset: u64::from_str_radix(&at[3], 16).ok(),
                ..Default::default()
            });
        }
    }
    (!found.threads.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apples_report_is_read() {
        let text = r#"{"app_name":"tool"}
{"pid": 42, "procPath": "/x/tool", "exception": {"type":"EXC_BAD_ACCESS","signal":"SIGSEGV","subtype":"KERN_INVALID_ADDRESS at 0x10"},
"threads":[{"id":1,"queue":"com.apple.main-thread","frames":[{"imageOffset":4,"symbol":"__ulock_wait","imageIndex":1}]},
{"triggered":true,"name":"worker","frames":[{"imageOffset":3412,"sourceLine":50,"sourceFile":"main.rs","symbol":"tool::segv()","imageIndex":0}]}],
"usedImages":[{"path":"/x/tool","name":"tool"},{"path":"/usr/lib/system/libsystem_kernel.dylib","name":"libsystem_kernel.dylib"}]}"#;
        assert!(apple(text, 41).is_none());
        let found = apple(text, 42).unwrap();
        assert_eq!(found.reason, "EXC_BAD_ACCESS / SIGSEGV / KERN_INVALID_ADDRESS at 0x10");
        assert_eq!(found.threads[0].name, "worker");
        let frame = &found.threads[0].frames[0];
        assert_eq!((frame.function.as_str(), frame.line, frame.own), ("tool::segv()", Some(50), true));
        assert!(!found.threads[1].frames[0].own);
    }

    #[test]
    fn systemds_words_are_read() {
        let text = "           PID: 42 (tool)\n        Signal: 11 (SEGV)\n    Executable: /usr/bin/tool\n       Message: Process 42 (tool) of user 1000 dumped core.\n\n                Stack trace of thread 42:\n                #0  0x000055 crash_here (tool + 0x1139)\n                #1  0x00007f n/a (libc.so.6 + 0x25cd0)\n\n                Stack trace of thread 43:\n                #0  0x00007f __futex_abstimed_wait_common (libc.so.6 + 0x8a)\n";
        let found = systemd(text).unwrap();
        assert_eq!(found.reason, "SIGSEGV");
        assert_eq!(found.threads.len(), 2);
        assert!(found.threads[0].blamed && found.threads[0].frames[0].own);
        assert_eq!(found.threads[0].frames[0].function, "crash_here");
        assert_eq!(found.threads[0].frames[1].function, "");
    }
}
