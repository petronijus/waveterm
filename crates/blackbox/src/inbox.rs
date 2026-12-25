//! The reports on this computer: a folder for each, with the report and the
//! dump that it was read from. A dump holds memory of the program and is never
//! sent anywhere.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::report::{Delivery, Report};

const KEPT: usize = 60;
const DUMPS_KEPT: usize = 10;
const KEPT_FOR: SignedDuration = SignedDuration::from_hours(24 * 90);
const REPORT: &str = "report.json";
const DUMP: &str = "memory.dmp";

#[derive(Debug, Clone)]
pub struct Inbox {
    root: PathBuf,
}

/// While it is held nobody else changes the reports.
pub struct Held {
    _file: File,
}

impl Inbox {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn reports(&self) -> PathBuf {
        self.root.join("reports")
    }

    /// For symbols that were split from a program: `.dSYM`, `.debug` and `.pdb`.
    /// Reports get files and lines from the ones that fit.
    pub fn symbols(&self) -> PathBuf {
        self.root.join("symbols")
    }

    pub fn folder(&self, id: &str) -> PathBuf {
        self.reports().join(id)
    }

    pub fn dump(&self, id: &str) -> Option<PathBuf> {
        Some(self.folder(id).join(DUMP)).filter(|dump| dump.exists())
    }

    pub fn hold(&self) -> io::Result<Held> {
        fs::create_dir_all(&self.root)?;
        let file = File::create(self.root.join("lock"))?;
        file.lock()?;
        Ok(Held { _file: file })
    }

    /// Stores a report, or counts it to one that has the same cause in the same
    /// version. The dump is moved. Tells what is stored now.
    pub fn add(&self, mut report: Report, dump: Option<&Path>) -> Result<Report> {
        let _held = self.hold()?;
        let program = |report: &Report| {
            let program = &report.program;
            (program.name.clone(), program.version.clone(), program.part.clone())
        };
        let is_same = |old: &Report| old.fingerprint == report.fingerprint && program(old) == program(&report);
        if let Some(old) = self.all().into_iter().find(is_same) {
            report.count += old.count;
            report.id = old.id;
            report.delivery = old.delivery;
        }
        let folder = self.folder(&report.id);
        fs::create_dir_all(&folder)?;
        if let Some(dump) = dump {
            fs::rename(dump, folder.join(DUMP)).with_context(|| format!("cannot keep {}", dump.display()))?;
        }
        write_json(&folder.join(REPORT), &report)?;
        self.tidy()?;
        Ok(report)
    }

    /// Replaces a report that is there.
    pub fn save(&self, report: &Report) -> Result<()> {
        let _held = self.hold()?;
        write_json(&self.folder(&report.id).join(REPORT), report)
    }

    /// Changes how a report was delivered. It is read again first, as it may
    /// have happened again in the meantime.
    pub fn set_delivery(&self, id: &str, delivery: Delivery) -> Result<()> {
        let _held = self.hold()?;
        let path = self.folder(id).join(REPORT);
        let mut report: Report = read_json(&path)?;
        report.delivery = delivery;
        write_json(&path, &report)
    }

    /// The newest first. What cannot be read is left out.
    pub fn all(&self) -> Vec<Report> {
        let folders = fs::read_dir(self.reports()).into_iter().flatten().flatten();
        let mut reports: Vec<Report> =
            folders.filter_map(|folder| read_json(&folder.path().join(REPORT)).ok()).collect();
        reports.sort_by_key(|report| std::cmp::Reverse(report.at));
        reports
    }

    /// The one whose id or fingerprint starts so.
    pub fn find(&self, start: &str) -> Result<Report> {
        let is_it = |report: &Report| report.id.starts_with(start) || report.fingerprint.starts_with(start);
        let mut found = self.all().into_iter().filter(is_it);
        match (found.next(), found.next()) {
            (Some(report), None) => Ok(report),
            (None, _) => bail!("no report {start}"),
            _ => bail!("more reports start with {start}"),
        }
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let _held = self.hold()?;
        fs::remove_dir_all(self.folder(id)).with_context(|| format!("cannot remove report {id}"))
    }

    fn tidy(&self) -> io::Result<()> {
        let now = Timestamp::now();
        for (number, report) in self.all().iter().enumerate() {
            if number >= KEPT || now.duration_since(report.at) > KEPT_FOR {
                fs::remove_dir_all(self.folder(&report.id))?;
            } else if number >= DUMPS_KEPT
                && let Some(dump) = self.dump(&report.id)
            {
                fs::remove_file(dump)?;
            }
        }
        Ok(())
    }

    pub(crate) fn read<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        read_json(&self.root.join(name)).unwrap_or_default()
    }

    pub(crate) fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        write_json(&self.root.join(name), value)
    }
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_slice(&text).with_context(|| format!("cannot understand {}", path.display()))
}

/// A reader finds the old one or the new one, never half of it.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let next = path.with_extension(format!("{}.new", std::process::id()));
    let write = || -> io::Result<()> {
        let mut file = File::create(&next)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        fs::rename(&next, path)
    };
    write().with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::report::{Cause, Frame, Kind, Program, SCHEMA, System, Thread};

    pub fn report(fingerprint: &str) -> Report {
        Report {
            schema: SCHEMA,
            id: crate::new_id(),
            kind: Kind::Crash,
            fingerprint: fingerprint.into(),
            at: Timestamp::now(),
            program: Program { name: "Tool".into(), version: "1.2".into(), ..Default::default() },
            system: System { name: "macOS".into(), ..Default::default() },
            uptime_seconds: 8000,
            cause: Cause { reason: "SIGSEGV".into(), ..Default::default() },
            threads: vec![Thread {
                name: "main".into(),
                blamed: true,
                frames: vec![Frame { function: "tool::load".into(), own: true, ..Default::default() }],
            }],
            vitals: Vec::new(),
            trail: Vec::new(),
            state: Default::default(),
            count: 1,
            delivery: Delivery::New,
        }
    }

    #[test]
    fn the_same_cause_is_counted() {
        let folder = tempfile::tempdir().unwrap();
        let inbox = Inbox::at(folder.path());
        assert!(inbox.all().is_empty());
        let dump = folder.path().join("dump");
        fs::write(&dump, "x").unwrap();
        let first = inbox.add(report("aa"), Some(&dump)).unwrap();
        assert!(inbox.dump(&first.id).is_some() && !dump.exists());
        let sent = Delivery::Sent { issue: 7, url: "u".into(), at: Timestamp::now(), count: 1 };
        inbox.set_delivery(&first.id, sent.clone()).unwrap();
        let again = inbox.add(report("aa"), None).unwrap();
        assert_eq!((again.count, &again.id, &again.delivery), (2, &first.id, &sent));
        assert!(!again.is_news());
        let mut later = again.clone();
        later.at += SignedDuration::from_hours(30);
        assert!(later.is_news());

        let mut newer = report("aa");
        newer.program.version = "1.3".into();
        assert_eq!(inbox.add(newer, None).unwrap().count, 1);
        inbox.add(report("bb"), None).unwrap();
        assert_eq!(inbox.all().len(), 3);
        assert_eq!(inbox.find("bb").unwrap().fingerprint, "bb");
        assert!(inbox.find("aa").is_err());
        inbox.remove(&first.id).unwrap();
        assert_eq!(inbox.all().len(), 2);
    }

    #[test]
    fn old_reports_go() {
        let folder = tempfile::tempdir().unwrap();
        let inbox = Inbox::at(folder.path());
        for number in 0..KEPT + 5 {
            let mut report = report(&format!("{number}"));
            report.at -= SignedDuration::from_mins(number as i64);
            inbox.add(report, None).unwrap();
        }
        assert_eq!(inbox.all().len(), KEPT);
        let mut old = report("old");
        old.at -= SignedDuration::from_hours(24 * 91);
        inbox.add(old, None).unwrap();
        assert!(inbox.find("old").is_err());
    }
}
