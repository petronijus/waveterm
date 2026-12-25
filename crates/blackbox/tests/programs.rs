//! Real programs that really crash. Each test has a folder of its own, and
//! GitHub is a script that writes down what it is asked.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use blackbox::inbox::Inbox;
use blackbox::report::{Delivery, Kind, Report};

const BLACKBOX: &str = env!("CARGO_BIN_EXE_blackbox");

fn demo(how: &str, folder: &Path, set: &[(&str, &Path)]) -> Output {
    demo_of(Path::new(BLACKBOX), how, folder, set)
}

fn demo_of(program: &Path, how: &str, folder: &Path, set: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(program);
    run(command.arg("--folder").arg(folder).args(["demo", how]).envs(set.iter().copied()), folder)
}

/// Its guard ends after it.
fn run(command: &mut Command, folder: &Path) -> Output {
    let output = command.output().unwrap();
    let start = Instant::now();
    let sessions = folder.join("sessions");
    while fs::read_dir(&sessions).unwrap().count() > 0 {
        assert!(start.elapsed() < Duration::from_secs(90), "the guard of {command:?} does not end");
        std::thread::sleep(Duration::from_millis(50));
    }
    output
}

fn reports(folder: &Path) -> Vec<Report> {
    Inbox::at(folder).all()
}

/// A demo makes one report, of this kind, that blames this function.
fn tells(how: &str, kind: Kind, culprit: &str) -> (Report, Output) {
    let folder = tempfile::tempdir().unwrap();
    let output = demo(how, folder.path(), &[]);
    let mut reports = reports(folder.path());
    reports.retain(|report| report.kind == kind);
    assert_eq!(reports.len(), 1, "{how}: {reports:#?}");
    let report = reports.remove(0);
    let blamed = report.culprit().unwrap_or_else(|| panic!("{how} blames nobody: {report:#?}"));
    assert!(blamed.function.contains(culprit), "{how} blames {blamed:?}");
    assert!(blamed.own && blamed.line.is_some(), "{how}: {blamed:?}");
    assert_eq!(report.state["windows"], 2);
    assert!(report.trail.iter().any(|crumb| !crumb.private && crumb.text.contains("a demo of")));
    (report, output)
}

#[test]
fn a_crash() {
    let (report, output) = tells("crash", Kind::Crash, "demo::broken");
    assert!(!output.status.success());
    assert_eq!(report.blamed().unwrap().name, "worker");
    let loads = report.blamed().unwrap().frames.iter().filter(|frame| frame.function.contains("demo::load"));
    assert_eq!(loads.count(), 4);
    assert!(report.threads.iter().any(|thread| thread.name == "main"));
    #[cfg(target_os = "macos")]
    assert!(report.cause.reason.starts_with("EXC_BAD_ACCESS"), "{}", report.cause.reason);
    #[cfg(unix)]
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&output.status), Some(libc::SIGSEGV));
}

#[test]
fn an_abort() {
    let (report, output) = tells("abort", Kind::Crash, "demo::run");
    let frames = &report.blamed().unwrap().frames;
    assert!(!frames.iter().any(|frame| frame.function.contains("crash_handler::")), "{frames:#?}");
    #[cfg(unix)]
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&output.status), Some(libc::SIGABRT));
    #[cfg(not(unix))]
    assert!(!output.status.success());
}

#[cfg(unix)]
#[test]
fn an_abort_by_another_program() {
    let (_, output) = tells("aborted", Kind::Crash, "demo::run");
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&output.status), Some(libc::SIGABRT));
}

#[test]
fn a_full_stack() {
    let (report, _) = tells("overflow", Kind::Crash, "demo::deeper");
    let frames = &report.blamed().unwrap().frames;
    assert!(frames.len() < 1000, "{} frames", frames.len());
}

/// As it is with a packaged program: the symbols stayed with whoever built it.
#[cfg(target_os = "macos")]
#[test]
fn a_crash_of_a_program_whose_symbols_are_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("stripped");
    fs::copy(BLACKBOX, &program).unwrap();
    let run = |command: &mut Command| {
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    run(Command::new("strip").arg("-S").arg(&program));
    run(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&program));
    let broken = |folder: &Path| {
        demo_of(&program, "crash", folder, &[]);
        let report = reports(folder).remove(0);
        let frames = &report.blamed().unwrap().frames;
        frames.iter().find(|frame| frame.function.contains("demo::broken")).and_then(|frame| frame.file.clone())
    };
    let without = folder.path().join("without");
    assert_eq!(broken(&without), None);
    assert!(reports(&without)[0].culprit().unwrap().function.contains("demo::broken"));

    let with = folder.path().join("with");
    let symbols = with.join("symbols/any.dSYM");
    fs::create_dir_all(symbols.parent().unwrap()).unwrap();
    fs::write(with.join("symbols/broken.debug"), "not symbols").unwrap();
    fs::copy("/bin/ls", with.join("symbols/another")).unwrap();
    run(Command::new("dsymutil").arg(BLACKBOX).arg("-o").arg(&symbols));
    assert!(broken(&with).unwrap().ends_with("demo.rs"));

    // What somebody else sent can still be read by whoever has the symbols.
    let report = reports(&without).remove(0);
    let text = blackbox::issue::compose(&report, &blackbox::redact::Redactor::new()).body;
    let sent = folder.path().join("issue");
    fs::write(&sent, &text).unwrap();
    let mut resolve = Command::new(BLACKBOX);
    resolve.args(["resolve", "-", "--module", "stripped", "--symbols"]).arg(&symbols);
    let output = resolve.stdin(fs::File::open(&sent).unwrap()).output().unwrap();
    let resolved = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("demo.rs:") && resolved.contains("demo.rs:"), "{text}\n---\n{resolved}");
    assert_eq!(resolved.lines().next(), text.lines().next());
}

/// As the Finder starts one.
#[cfg(target_os = "macos")]
#[test]
fn a_program_with_a_small_environment() {
    let folder = tempfile::tempdir().unwrap();
    let mut command = Command::new(BLACKBOX);
    command.arg("--folder").arg(folder.path()).args(["demo", "hang"]).env_clear();
    assert!(run(&mut command, folder.path()).status.success());
    let report = reports(folder.path()).remove(0);
    let frames = &report.blamed().unwrap().frames;
    let function =
        |module: &str| frames.iter().find(|frame| frame.module.as_deref() == Some(module)).map(|f| &*f.function);
    assert!(function("blackbox").is_some(), "{frames:#?}");
    // It is only in the cache of Apple's libraries.
    assert_eq!(function("libsystem_c.dylib"), Some("nanosleep"));
}

#[test]
fn a_panic_that_was_survived() {
    let (report, output) = tells("panic", Kind::Panic, "demo::unlucky");
    assert!(output.status.success());
    assert_eq!(report.cause.message, "index out of bounds: the len is 3 but the index is 7");
    assert!(report.blamed().unwrap().frames[0].function.contains("demo::unlucky"));
}

#[test]
fn a_panic_that_ends_the_program() {
    let (report, output) = tells("panic-main", Kind::Crash, "demo::unlucky");
    assert_eq!(output.status.code(), Some(101));
    assert!(report.cause.message.starts_with("index out of bounds"));
}

#[test]
fn a_main_loop_that_waits() {
    let (report, output) = tells("hang", Kind::Hang, "demo::waits");
    assert!(output.status.success());
    assert!(report.cause.seconds.unwrap() >= 2.0, "{:?}", report.cause);
}

#[test]
fn a_main_loop_that_works() {
    tells("spin", Kind::Hang, "demo::works");
}

#[test]
fn an_error_that_the_program_tells() {
    let (report, output) = tells("error", Kind::Error, "demo::run");
    assert!(output.status.success());
    assert_eq!((report.cause.reason.as_str(), report.cause.message.as_str()), ("the store", "no room for \"a name\""));
}

#[test]
fn a_kill() {
    let folder = tempfile::tempdir().unwrap();
    demo("kill", folder.path(), &[]);
    let reports = reports(folder.path());
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].kind, Kind::Killed);
}

#[test]
fn an_end_as_it_should_be() {
    let folder = tempfile::tempdir().unwrap();
    assert!(demo("exit", folder.path(), &[]).status.success());
    assert!(reports(folder.path()).is_empty());
}

/// A `gh` that keeps one issue, and a list of what it was asked.
#[cfg(unix)]
struct GitHub {
    folder: tempfile::TempDir,
}

#[cfg(unix)]
impl GitHub {
    const ISSUE: &str = r#""number": 7, "html_url": "https://github.com/a/b/issues/7""#;

    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let script = format!(
            r#"#!/bin/sh
cd {0:?} || exit 9
echo "$3 $4" >> calls
case "$3 $4" in
    "POST repos/a/b/issues") cat > created; echo '{{{1}, "state": "open"}}' ;;
    "POST "*/comments) cat >> comments; echo '{{}}' ;;
    "PATCH "*) cat > changed; echo '{{{1}, "state": "open"}}' ;;
    "GET repos/a/b/issues/7") cat issue ;;
    "GET repos/a/b/issues"*) cat list 2>/dev/null || echo '[]' ;;
    "GET search/"*) echo '{{"items": []}}' ;;
    *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
esac
"#,
            folder.path(),
            Self::ISSUE
        );
        let gh = folder.path().join("gh");
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        Self { folder }
    }

    fn gh(&self) -> PathBuf {
        self.folder.path().join("gh")
    }

    fn set(&self) -> [(&'static str, PathBuf); 2] {
        [("BLACKBOX_GH", self.gh()), ("BLACKBOX_DEMO_REPO", "a/b".into())]
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.folder.path().join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.path().join(name)).unwrap_or_default()
    }

    fn calls(&self) -> Vec<String> {
        let calls = self.read("calls").lines().map(str::to_owned).collect();
        let _ = fs::remove_file(self.folder.path().join("calls"));
        calls
    }
}

#[cfg(unix)]
#[test]
fn a_crash_becomes_one_issue() {
    let github = GitHub::new();
    let set = github.set();
    let set: Vec<(&str, &Path)> = set.iter().map(|(name, value)| (*name, value.as_path())).collect();
    let folder = tempfile::tempdir().unwrap();
    demo("crash", folder.path(), &set);
    let created: serde_json::Value = serde_json::from_str(&github.read("created")).unwrap();
    let body = created["body"].as_str().unwrap();
    assert!(created["title"].as_str().unwrap().ends_with("in demo::broken"), "{created}");
    assert_eq!(created["labels"][0], "blackbox");
    assert!(body.contains("demo::load") && body.contains("a demo of Crash"), "{body}");
    assert!(!body.contains("a line of the log"), "{body}");
    let report = &reports(folder.path())[0];
    assert!(matches!(&report.delivery, Delivery::Sent { issue: 7, .. }), "{:?}", report.delivery);
    let mark = format!("<!-- blackbox:{} -->", report.fingerprint);
    assert!(body.contains(&mark));
    assert_eq!(github.calls().last().unwrap(), "POST repos/a/b/issues");

    // The same again, a moment later: nobody has to hear of it.
    demo("crash", folder.path(), &set);
    assert_eq!(github.calls(), Vec::<String>::new());
    assert_eq!(reports(folder.path())[0].count, 2);

    // Another computer finds the issue by its mark, and adds to it.
    let list = |state: &str| {
        format!(
            r#"[{{"number": 3, "html_url": "x", "state": "open", "body": "other"}}, {{{}, {state}, "body": "{mark}"}}]"#,
            GitHub::ISSUE
        )
    };
    github.write("list", &list(r#""state": "open""#));
    let other = tempfile::tempdir().unwrap();
    demo("crash", other.path(), &set);
    assert_eq!(github.calls().last().unwrap(), "POST repos/a/b/issues/7/comments");
    assert!(github.read("comments").contains("It happened in Demo"));

    // It was closed as fixed, and comes back in a version that is newer.
    github
        .write("list", &list(r#""state": "closed", "state_reason": "completed", "closed_at": "2026-01-02T03:04:05Z""#));
    let third = tempfile::tempdir().unwrap();
    demo("crash", third.path(), &set);
    assert!(github.calls().contains(&"PATCH repos/a/b/issues/7".to_owned()));
    assert!(github.read("comments").contains("It is back"));

    // Somebody decided that it is nothing to fix.
    github.write(
        "list",
        &list(r#""state": "closed", "state_reason": "not_planned", "closed_at": "2026-01-02T03:04:05Z""#),
    );
    let fourth = tempfile::tempdir().unwrap();
    demo("crash", fourth.path(), &set);
    assert!(github.calls().iter().all(|call| call.starts_with("GET")));
}

#[cfg(unix)]
#[test]
fn a_program_that_knows_nothing_of_it() {
    let github = GitHub::new();
    let folder = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("blackbox.toml"), "name = 'Script'\nversion = '3'\nrepo = 'a/b'\nwhen = 'always'\n")
        .unwrap();
    let run = |script: &str| {
        let mut command = Command::new(BLACKBOX);
        command.arg("--folder").arg(folder.path()).args(["run", "--", "sh", "-c", script]);
        command.current_dir(project.path()).env("BLACKBOX_GH", github.gh()).output().unwrap()
    };
    let traceback = r#"echo out; printf 'Traceback (most recent call last):\n  File "/x/tool.py", line 4, in run\n    x\nValueError: no\n' >&2; exit 1"#;
    let output = run(traceback);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"out\n");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.starts_with("Traceback") && said.contains("a new issue"), "{said}");
    let report = &reports(folder.path())[0];
    assert_eq!(report.title(), "crash: no in run");
    assert_eq!((report.program.name.as_str(), report.program.version.as_str()), ("Script", "3"));
    assert!(github.read("created").contains("Python program; it ended with status 1."));

    // A status is no fault, and neither is who ends it.
    for (script, code) in [("exit 0", 0), ("echo no >&2; exit 3", 3), ("kill -TERM $$", 143)] {
        assert_eq!(run(script).status.code(), Some(code), "{script}");
    }
    assert_eq!(reports(folder.path()).len(), 1);
    assert_eq!(run("kill -KILL $$").status.code(), Some(137));
    assert_eq!(reports(folder.path())[0].kind, Kind::Killed);
}

#[test]
fn the_tool_shows_and_dismisses() {
    let folder = tempfile::tempdir().unwrap();
    demo("error", folder.path(), &[]);
    let tool = |arguments: &[&str]| {
        let output = Command::new(BLACKBOX).arg("--folder").arg(folder.path()).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let id = reports(folder.path())[0].id.clone();
    assert!(tool(&["list"]).contains(&id));
    assert!(tool(&["show", &id]).contains("a line of the log"));
    assert!(!tool(&["show", &id, "--issue"]).contains("a line of the log"));
    assert!(
        tool(&["send", &id, "--repo", "a/b", "--link"]).starts_with("https://github.com/a/b/issues/new?title=error")
    );
    tool(&["dismiss", &id]);
    assert_eq!(reports(folder.path())[0].delivery, Delivery::Dismissed);
}
