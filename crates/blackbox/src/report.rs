//! What is known about one incident. This is the file `report.json`; whoever
//! reads it finds the same names whatever program wrote it.

use serde::{Deserialize, Serialize};

use crate::vitals::Sample;

pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The system stopped the program, or it gave up itself.
    Crash,
    /// A panic that the program survived.
    Panic,
    /// It did not answer for a while.
    Hang,
    /// It took a processor for itself for a long time.
    Busy,
    /// It took more memory than it should.
    Memory,
    /// It was gone from one moment to the next: killed, or out of memory.
    Killed,
    /// Something that the program itself found worth a report.
    Error,
    /// Its user saw something and wants to tell it.
    Asked,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Crash => "crash",
            Self::Panic => "panic",
            Self::Hang => "hang",
            Self::Busy => "busy",
            Self::Memory => "memory",
            Self::Killed => "killed",
            Self::Error => "error",
            Self::Asked => "report",
        }
    }

    /// What is certainly a fault of the program. The others can be the will of
    /// its user or the state of the computer, and are sent only by hand.
    pub fn is_fault(self) -> bool {
        matches!(self, Self::Crash | Self::Panic | Self::Hang | Self::Error)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Program {
    pub name: String,
    pub version: String,
    /// The part of it that failed, when that is a program of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// When it was built, for telling whether a fix was already in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub built: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct System {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub processors: usize,
    pub memory_mb: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    /// Empty when nobody knows.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub function: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The file it was loaded from, and where in it: what a symbol file needs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Belongs to the program, not to a library.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub name: String,
    /// The one the report is about.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blamed: bool,
    /// The innermost first.
    pub frames: Vec<Frame>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cause {
    /// In the words of the system or the language: `EXC_BAD_ACCESS`, `TypeError`.
    pub reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// Where in the source, when the program said it itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// How long a hang took.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// More that is worth knowing, in a sentence each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remarks: Vec<String>,
}

/// One thing that happened before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crumb {
    pub at: jiff::Timestamp,
    pub text: String,
    /// It can hold private things, as a line of a log does, and stays on this
    /// computer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Where a report is on its way.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "state")]
pub enum Delivery {
    #[default]
    New,
    Sent {
        issue: u64,
        url: String,
        at: jiff::Timestamp,
        /// How often it had happened by then.
        count: u64,
    },
    /// Its user does not want it sent.
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub schema: u32,
    pub id: String,
    pub kind: Kind,
    /// Reports with the same one have the same cause.
    pub fingerprint: String,
    pub at: jiff::Timestamp,
    pub program: Program,
    pub system: System,
    /// How long the program ran.
    pub uptime_seconds: u64,
    pub cause: Cause,
    #[serde(default)]
    pub threads: Vec<Thread>,
    /// The last minutes, oldest first.
    #[serde(default)]
    pub vitals: Vec<Sample>,
    /// What happened before, oldest first.
    #[serde(default)]
    pub trail: Vec<Crumb>,
    /// What the program told about its state. Names and numbers, nothing
    /// private: it is sent.
    #[serde(default)]
    pub state: serde_json::Map<String, serde_json::Value>,
    /// How often it happened, with this report.
    #[serde(default = "one")]
    pub count: u64,
    #[serde(default)]
    pub delivery: Delivery,
}

fn one() -> u64 {
    1
}

impl Report {
    /// Its delivery has something to say: nobody knows of it yet, or it went on
    /// for a day since somebody was told.
    pub fn is_news(&self) -> bool {
        match &self.delivery {
            Delivery::New => true,
            Delivery::Sent { at, count, .. } => {
                self.count > *count && self.at.duration_since(*at) >= jiff::SignedDuration::from_hours(24)
            }
            Delivery::Dismissed => false,
        }
    }

    pub fn blamed(&self) -> Option<&Thread> {
        self.threads.iter().find(|thread| thread.blamed)
    }

    /// The function to look at first.
    pub fn culprit(&self) -> Option<&Frame> {
        crate::stack::culprit(&self.blamed()?.frames)
    }

    pub fn title(&self) -> String {
        let part = self.program.part.as_ref().map(|part| format!("{part}: ")).unwrap_or_default();
        // Of a hang it is what the program did all the time.
        let told = self.cause.place.clone();
        let place = told.filter(|_| self.kind == Kind::Hang);
        let place = place.or_else(|| self.culprit().map(|frame| crate::stack::short(&frame.function)));
        let place = place
            .or_else(|| self.cause.place.clone())
            .filter(|_| self.kind != Kind::Asked)
            .map(|place| format!(" in {place}"))
            .unwrap_or_default();
        let what = match self.kind {
            Kind::Hang => format!("no answer for {:.0} s", self.cause.seconds.unwrap_or_default()),
            Kind::Busy => "a processor busy for a long time".into(),
            _ if self.cause.message.is_empty() => self.cause.reason.clone(),
            _ => self.cause.message.lines().next().unwrap_or_default().to_owned(),
        };
        let kind = if self.kind == Kind::Asked { String::new() } else { format!("{}: ", self.kind.name()) };
        let mut title = format!("{kind}{part}{what}{place}");
        if title.chars().count() > 140 {
            title = title.chars().take(139).chain(['…']).collect();
        }
        title
    }
}
