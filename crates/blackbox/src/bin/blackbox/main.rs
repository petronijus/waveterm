//! `blackbox`: reports of crashes for programs in any language, and the tool
//! for the reports that a recorder wrote.

mod demo;
mod run;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use blackbox::inbox::Inbox;
use blackbox::issue::{self, GitHub, Outcome};
use blackbox::redact::Redactor;
use blackbox::report::{Delivery, Frame, Report, Thread};
use blackbox::vitals::Sampler;
use blackbox::{Sending, When, stack};
use clap::{Parser, Subcommand};

/// Finds out why a program crashed, and makes a GitHub issue of it.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Where the reports are, instead of the usual place
    #[arg(long, global = true)]
    folder: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Runs a program and reports how it crashed
    ///
    /// What is not given here comes from `blackbox.toml` in this folder or one
    /// above it: name, version, repo, when.
    Run(run::Arguments),
    /// Shows the memory and processor time of a running program
    Watch {
        pid: u32,
        /// Seconds between two lines
        #[arg(long, default_value_t = 2.0)]
        every: f64,
    },
    /// Lists the reports
    List,
    /// Shows a report
    Show {
        report: String,
        /// Exactly what an issue would say
        #[arg(long)]
        issue: bool,
    },
    /// Makes an issue of a report, or adds to the one with the same cause
    Send {
        report: String,
        /// owner/name
        #[arg(long)]
        repo: String,
        /// Print the address of a filled in page instead of using `gh`
        #[arg(long)]
        link: bool,
    },
    /// Marks a report as nothing to send
    Dismiss { report: String },
    /// Fills in files and lines from a symbol file
    Resolve {
        /// Or `-` for the text of an issue: `gh issue view 12 | blackbox resolve - …`
        report: String,
        /// A program with symbols, a `.debug` file or a `.dSYM` folder
        #[arg(long)]
        symbols: PathBuf,
        /// The name of the program or library in the report, when it differs
        #[arg(long)]
        module: Option<String>,
        /// The crates that are the program's own code
        #[arg(long, value_delimiter = ',')]
        own: Vec<String>,
    },
    /// Breaks on purpose, to see that a report comes of it
    Demo { how: demo::How },
}

fn main() -> ExitCode {
    blackbox::guard_if_asked();
    match command(Arguments::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("blackbox: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn command(arguments: Arguments) -> Result<ExitCode> {
    let folder = arguments.folder;
    let find = |report: &str| -> Result<(Inbox, Report)> {
        let found: Vec<_> = inboxes(folder.as_ref())?
            .into_iter()
            .filter_map(|inbox| inbox.find(report).ok().map(|found| (inbox, found)))
            .collect();
        match found.len() {
            1 => Ok(found.into_iter().next().context("it was there")?),
            0 => bail!("there is no single report {report}"),
            _ => bail!("more than one report starts with {report}"),
        }
    };
    match arguments.command {
        Commands::Run(run) => return run::run(run, folder),
        Commands::Demo { how } => demo::run(how, folder.unwrap_or(home()?.join("demo")))?,
        Commands::Watch { pid, every } => watch(pid, every)?,
        Commands::List => list(&inboxes(folder.as_ref())?),
        Commands::Show { report, issue } => {
            let (inbox, report) = find(&report)?;
            let text = issue::compose(&report, &Redactor::new());
            println!("{}\n\n{}", text.title, text.body);
            if !issue {
                let private = report.trail.iter().filter(|crumb| crumb.private);
                println!("--- only on this computer: {} ---", inbox.folder(&report.id).display());
                for crumb in private {
                    println!(
                        "{} {}",
                        crumb.at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%H:%M:%S%.3f"),
                        crumb.text
                    );
                }
            }
        }
        Commands::Send { report, repo, link } => {
            let (inbox, report) = find(&report)?;
            if link {
                println!("{}", issue::link(&repo, &issue::compose(&report, &Redactor::new())));
            } else {
                println!("{}", told(&GitHub::new(&repo)?.tell(&inbox, &report, &Redactor::new())?));
            }
        }
        Commands::Dismiss { report } => {
            let (inbox, report) = find(&report)?;
            inbox.set_delivery(&report.id, Delivery::Dismissed)?;
        }
        Commands::Resolve { report, symbols, module, own } if report == "-" => {
            let text = std::io::read_to_string(std::io::stdin())?;
            print!("{}", resolve_text(&text, module, &symbols, &stack::Own(own))?);
        }
        Commands::Resolve { report, symbols, module, own } => {
            let (inbox, mut report) = find(&report)?;
            let module = module.unwrap_or_else(|| {
                let mut frames = report.threads.iter().flat_map(|thread| &thread.frames);
                let own = frames.find(|frame| frame.own).and_then(|frame| frame.module.clone());
                own.unwrap_or_else(|| report.program.name.clone())
            });
            let known = stack::resolve(&mut report.threads, &module, &symbols, &stack::Own(own))?;
            if known == 0 {
                bail!("{} knows nothing in {module}", symbols.display());
            }
            inbox.save(&report)?;
            println!("{known} frames of {module} have a name now");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A line of a stack without symbols ends with `module+0x12ab`.
fn resolve_text(text: &str, module: Option<String>, symbols: &Path, own: &stack::Own) -> Result<String> {
    let place = |line: &str| -> Option<Frame> {
        let (function, place) = line.get(2..)?.rsplit_once("  ")?;
        let (at, offset) = place.split_once("+0x")?;
        let offset = u64::from_str_radix(offset, 16).ok()?;
        Some(Frame { function: function.into(), module: Some(at.into()), offset: Some(offset), ..Default::default() })
    };
    let module = module.or_else(|| stack::module_of(symbols)).context("--module is missing")?;
    let found = text.lines().map(place);
    let mut lines: Vec<Thread> =
        found.map(|frame| Thread { frames: frame.into_iter().collect(), ..Default::default() }).collect();
    let known = stack::resolve(&mut lines, &module, symbols, own)?;
    if known == 0 {
        bail!("{} knows nothing of {module} in it", symbols.display());
    }
    let is_known = |thread: &&Thread| thread.frames.iter().any(|frame| frame.file.is_some());
    let lines = text.lines().zip(&lines).filter_map(|(line, thread)| {
        let Some(thread) = Some(thread).filter(is_known) else { return Some(line.to_owned() + "\n") };
        let frames = stack::telling(&thread.frames);
        (!frames.is_empty()).then(|| issue::listed(&frames, usize::MAX) + "\n")
    });
    Ok(lines.collect())
}

fn told(outcome: &Outcome) -> String {
    let what = match outcome {
        Outcome::Created(_) => "a new issue",
        Outcome::Commented(_) => "added to an issue",
        Outcome::Reopened(_) => "opened an issue again",
        Outcome::Known(_) => "already known",
    };
    format!("{what}: {}", outcome.url())
}

/// The usual place of the reports, with a folder for each program.
fn home() -> Result<PathBuf> {
    let home = std::env::home_dir().context("there is no home folder")?;
    let data = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map_or(home, PathBuf::from)
    } else {
        std::env::var_os("XDG_STATE_HOME").map_or(home.join(".local/state"), PathBuf::from)
    };
    Ok(data.join("blackbox"))
}

fn inboxes(folder: Option<&PathBuf>) -> Result<Vec<Inbox>> {
    if let Some(folder) = folder {
        return Ok(vec![Inbox::at(folder)]);
    }
    let folders = std::fs::read_dir(home()?).into_iter().flatten().flatten();
    Ok(folders.filter(|entry| entry.path().is_dir()).map(|entry| Inbox::at(entry.path())).collect())
}

fn list(inboxes: &[Inbox]) {
    let mut reports: Vec<Report> = inboxes.iter().flat_map(Inbox::all).collect();
    reports.sort_by_key(|report| report.at);
    for report in reports {
        let state = match &report.delivery {
            Delivery::New => "new".into(),
            Delivery::Sent { issue, .. } => format!("#{issue}"),
            Delivery::Dismissed => "dismissed".into(),
        };
        let at = report.at.to_zoned_datetime(jiff::tz::TimeZone::system());
        println!(
            "{}  {}  {:9}  {:>3}x  {} {}  {}",
            report.id,
            at.strftime("%Y-%m-%d %H:%M"),
            state,
            report.count,
            report.program.name,
            report.program.version,
            report.title()
        );
    }
}

fn watch(pid: u32, every: f64) -> Result<()> {
    let mut sampler = Sampler::new(pid, Vec::new(), None);
    sampler.sample().with_context(|| format!("there is no process {pid}"))?;
    println!("{:>10} {:>10} {:>7} {:>9} {:>6} {:>8}", "memory", "with all", "cpu", "wakeups/s", "load", "on disk");
    loop {
        std::thread::sleep(Duration::from_secs_f64(every.clamp(0.2, 3600.0)));
        let Some(sample) = sampler.sample() else {
            println!("it has ended");
            return Ok(());
        };
        let own = sample.of(blackbox::vitals::PROGRAM);
        let all: f32 = sample.usage.values().map(|usage| usage.memory_mb).sum();
        let wakeups = sample.wakeups.map_or_else(|| "?".into(), |wakeups| format!("{wakeups:.0}"));
        println!(
            "{:>7.1} MB {:>7.1} MB {:>5.1} % {wakeups:>9} {:>6.2} {:>5} MB",
            own.memory_mb, all, own.cpu, sample.load, sample.swap_mb
        );
    }
}

fn sending(repo: Option<String>, when: Option<When>) -> Result<Sending> {
    if let Some(repo) = repo.as_ref().filter(|repo| !issue::is_repo(repo)) {
        bail!("{repo:?} is not a repository like owner/name");
    }
    Ok(Sending { repo, when: when.unwrap_or_default() })
}
