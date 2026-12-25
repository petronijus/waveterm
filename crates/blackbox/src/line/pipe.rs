use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::ChildStdin;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use anyhow::{Context as _, Result};
use crash_handler::{CrashContext, CrashEventResult, CrashHandler};

use super::{CRASH_PATIENCE, Heard, REPORT_PATIENCE, wait};
use crate::page::Page;

const REPORT: u8 = b'r';
const CRASH: u8 = b'c';

/// The program's end.
pub struct Caller {
    page: &'static Page,
    /// Ends with the program, and so tells of its end.
    pipe: &'static File,
    _handler: CrashHandler,
}

impl Caller {
    pub fn new(page: &'static Page, pipe: ChildStdin, guard: u32, _name: &str) -> Result<Self> {
        let pipe: &'static File = Box::leak(Box::new(file(pipe)));
        #[cfg(target_os = "linux")]
        // SAFETY: it takes numbers. The guard is no parent of the program, so
        // it has to be named to look at it.
        unsafe {
            libc::prctl(libc::PR_SET_PTRACER, libc::c_ulong::from(guard), 0, 0, 0)
        };
        let on_crash = move |context: &CrashContext| {
            let number = page.crash_call().ask(0, thread_of(context));
            if page.set_context(&packed(context)) && (&*pipe).write(&[CRASH]).is_ok() {
                wait(page.crash_call(), number, CRASH_PATIENCE);
            }
            // The system ends it, as if nobody had looked: with the right
            // status, and with its own report.
            CrashEventResult::Handled(false)
        };
        // SAFETY: it only copies to memory that is there, writes to a pipe and
        // sleeps, which a signal handler may do.
        let handler = CrashHandler::attach(unsafe { crash_handler::make_crash_event(on_crash) })?;
        #[cfg(target_os = "linux")]
        handler.set_ptracer(Some(guard));
        #[cfg(not(target_os = "linux"))]
        let _ = guard;
        Ok(Self { page, pipe, _handler: handler })
    }

    /// Asks for a report about this thread and waits until the guard has seen
    /// it.
    pub fn report(&self, kind: u32) -> bool {
        let number = self.page.report_call().ask(kind, crate::this_thread());
        let mut pipe = self.pipe;
        pipe.write(&[REPORT]).is_ok() && wait(self.page.report_call(), number, REPORT_PATIENCE)
    }
}

#[cfg(unix)]
fn file(pipe: ChildStdin) -> File {
    std::os::fd::OwnedFd::from(pipe).into()
}

#[cfg(windows)]
fn file(pipe: ChildStdin) -> File {
    std::os::windows::io::OwnedHandle::from(pipe).into()
}

/// The program as its guard sees it, with the crash if there was one.
pub struct Target {
    pid: u32,
    crash: Option<CrashContext>,
}

#[cfg(target_os = "linux")]
mod system {
    use minidump_writer::CrashContextExt;
    use minidump_writer::minidump_writer::MinidumpWriterConfig;

    use super::*;

    pub fn thread_of(context: &CrashContext) -> u32 {
        context.tid.cast_unsigned()
    }

    pub fn packed(context: &CrashContext) -> impl std::ops::Deref<Target = [u8]> {
        context.as_bytes()
    }

    pub fn unpacked(bytes: &[u8]) -> Option<CrashContext> {
        CrashContext::from_bytes(bytes)
    }

    impl Target {
        /// There the handler ends the program in every case.
        pub fn may_survive(&self) -> bool {
            false
        }

        pub fn dump(self, main_thread: u32, to: &Path) -> Result<()> {
            let mut file = File::create(to)?;
            let blamed = self.crash.as_ref().map_or(main_thread.cast_signed(), |crash| crash.tid);
            let mut writer = MinidumpWriterConfig::new(self.pid.cast_signed(), blamed);
            if let Some(crash) = self.crash {
                writer.set_crash_context(CrashContextExt { inner: crash });
            }
            writer.write(&mut file).map(drop).context("the memory cannot be read")
        }
    }
}

#[cfg(windows)]
mod system {
    use minidump_writer::minidump_writer::MinidumpWriter;

    use super::*;

    pub fn thread_of(context: &CrashContext) -> u32 {
        context.thread_id
    }

    /// The registers stay in the program, which waits. Only their address goes.
    pub fn packed(context: &CrashContext) -> [u8; 20] {
        let mut bytes = [0; 20];
        bytes[..8].copy_from_slice(&(context.exception_pointers as u64).to_le_bytes());
        bytes[8..12].copy_from_slice(&context.exception_code.to_le_bytes());
        bytes[12..16].copy_from_slice(&context.process_id.to_le_bytes());
        bytes[16..].copy_from_slice(&context.thread_id.to_le_bytes());
        bytes
    }

    pub fn unpacked(bytes: &[u8]) -> Option<CrashContext> {
        let bytes: &[u8; 20] = bytes.try_into().ok()?;
        Some(CrashContext {
            exception_pointers: u64::from_le_bytes(bytes[..8].try_into().ok()?) as *const _,
            exception_code: i32::from_le_bytes(bytes[8..12].try_into().ok()?),
            process_id: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            thread_id: u32::from_le_bytes(bytes[16..].try_into().ok()?),
        })
    }

    impl Target {
        /// There the handler ends the program in every case.
        pub fn may_survive(&self) -> bool {
            false
        }

        pub fn dump(self, main_thread: u32, to: &Path) -> Result<()> {
            let mut file = File::create(to)?;
            let context = self.crash.unwrap_or(CrashContext {
                exception_pointers: std::ptr::null(),
                exception_code: 0,
                process_id: self.pid,
                thread_id: main_thread,
            });
            MinidumpWriter::dump_crash_context(&context, None, &mut file).context("the memory cannot be read")
        }
    }
}

use system::{packed, thread_of, unpacked};

/// The guard's end.
pub struct Ear {
    events: Receiver<u8>,
    page: &'static Page,
    pid: u32,
}

impl Ear {
    pub fn new(_name: &str, page: &'static Page, pid: u32) -> Result<Self> {
        let (sender, events) = channel();
        std::thread::spawn(move || {
            let mut byte = [0];
            while matches!(std::io::stdin().read(&mut byte), Ok(1..)) && sender.send(byte[0]).is_ok() {}
        });
        Ok(Self { events, page, pid })
    }

    pub fn next(&mut self, patience: Duration) -> Option<Heard> {
        match self.events.recv_timeout(patience) {
            Ok(CRASH) => {
                let crash = self.page.context().and_then(|bytes| unpacked(&bytes));
                Some(Heard::Crash(Box::new(Target { pid: self.pid, crash })))
            }
            Ok(_) => Some(Heard::Report(self.page.report_call().pending()?.2)),
            Err(RecvTimeoutError::Disconnected) => Some(Heard::Gone),
            Err(RecvTimeoutError::Timeout) => None,
        }
    }

    /// The program as it is now, whether it answers or not.
    pub fn target(&self) -> Target {
        Target { pid: self.pid, crash: None }
    }
}
