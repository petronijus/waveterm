use std::ffi::CString;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;
use std::process::ChildStdin;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use crash_context::CrashContext;
use crash_context::ipc::{Client, Server};
use crash_handler::{CrashEventResult, CrashHandler};
use mach2::exception_types::{EXC_SOFT_SIGNAL, EXC_SOFTWARE};
use mach2::kern_return::{KERN_SUCCESS, kern_return_t};
use mach2::mach_init::mach_thread_self;
use mach2::mach_port::mach_port_deallocate;
use mach2::port::{MACH_PORT_NULL, mach_port_t};
use mach2::traps::mach_task_self;
use mach2::vm_prot::VM_PROT_READ;
use mach2::vm_statistics::VM_MEMORY_STACK;
use minidump_writer::minidump_writer::MinidumpWriter;
use minidump_writer::task_dumper::{TaskDumper, VMRegionInfo};

use super::{CRASH_PATIENCE, Heard, REPORT_PATIENCE, wait};
use crate::page::Page;

unsafe extern "C" {
    /// Unlike `task_suspend`, the kernel lets the program run again when the
    /// one that stopped it dies.
    fn task_suspend2(task: mach_port_t, token: *mut mach_port_t) -> kern_return_t;
    fn task_resume2(token: mach_port_t) -> kern_return_t;
    fn pid_for_task(task: mach_port_t, pid: *mut libc::c_int) -> kern_return_t;
}

/// The program's end.
pub struct Caller {
    page: &'static Page,
    client: &'static OnceLock<Client>,
    /// Ends with the program, and so tells of its end.
    _pipe: ChildStdin,
    _handler: CrashHandler,
}

impl Caller {
    pub fn new(page: &'static Page, pipe: ChildStdin, _guard: u32, name: &str) -> Result<Self> {
        static CLIENT: OnceLock<Client> = OnceLock::new();
        let name = CString::new(name)?;
        // The guard needs a moment to start, and nobody has to wait for that.
        std::thread::Builder::new().name("blackbox".into()).spawn(move || {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                if let Ok(client) = Client::create(&name) {
                    // With this the guard may look at the program at any time,
                    // also when it does not answer any more.
                    let _ = client.send_crash_context(&this_thread(), Some(REPORT_PATIENCE), Some(REPORT_PATIENCE));
                    let _ = CLIENT.set(client);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })?;
        let on_crash = move |context: &CrashContext| {
            // The program may crash while the guard still starts.
            let start = Instant::now();
            while CLIENT.get().is_none() && start.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(5));
            }
            if let Some(client) = CLIENT.get() {
                let number = page.crash_call().ask(0, 0);
                if client.send_crash_context(context, Some(REPORT_PATIENCE), Some(CRASH_PATIENCE)).is_ok() {
                    wait(page.crash_call(), number, CRASH_PATIENCE);
                }
            }
            if is_abort(context) {
                // `abort` ends the program itself after the handler. For a
                // signal from outside nobody does: the guard sends another one.
                // SAFETY: it only takes the handler away.
                unsafe { libc::signal(libc::SIGABRT, libc::SIG_DFL) };
            }
            // The system ends it, as if nobody had looked: with the right
            // status, and with its own report.
            CrashEventResult::Handled(false)
        };
        // SAFETY: on macOS a thread of the handler calls it, not the one that
        // crashed. It takes no lock that another thread may hold.
        let handler = CrashHandler::attach(unsafe { crash_handler::make_crash_event(on_crash) })?;
        Ok(Self { page, client: &CLIENT, _pipe: pipe, _handler: handler })
    }

    /// Asks for a report about this thread and waits until the guard has seen
    /// it.
    pub fn report(&self, kind: u32) -> bool {
        let Some(client) = self.client.get() else { return false };
        let number = self.page.report_call().ask(kind, 0);
        let context = this_thread();
        let sent = client.send_crash_context(&context, Some(REPORT_PATIENCE), Some(REPORT_PATIENCE));
        // SAFETY: `mach_thread_self` gave this right to the caller.
        unsafe { mach_port_deallocate(mach_task_self(), context.thread) };
        sent.is_ok() && wait(self.page.report_call(), number, REPORT_PATIENCE)
    }
}

fn is_abort(context: &CrashContext) -> bool {
    let signal = (EXC_SOFTWARE, u64::from(EXC_SOFT_SIGNAL), Some(libc::SIGABRT as u64));
    context.exception.is_some_and(|exception| (exception.kind, exception.code, exception.subcode) == signal)
}

fn this_thread() -> CrashContext {
    // SAFETY: both only ask for a name.
    let (task, thread) = unsafe { (mach_task_self(), mach_thread_self()) };
    CrashContext { task, thread, handler_thread: MACH_PORT_NULL, exception: None }
}

/// The program as its guard sees it, with the crash if there was one.
#[derive(Default)]
pub struct Target {
    task: mach_port_t,
    crash: Option<CrashContext>,
}

impl Target {
    /// The program may go on although it is told to end.
    pub fn may_survive(&self) -> bool {
        self.crash.as_ref().is_some_and(is_abort)
    }

    pub fn dump(self, _main_thread: u32, to: &Path) -> Result<()> {
        if self.task == MACH_PORT_NULL {
            bail!("the program has not given the right to look at it");
        }
        let mut file = File::create(to)?;
        let _stopped = Stopped::new(self.task);
        let crashed = self.crash.as_ref().map(|crash| crash.thread);
        let mut writer = match self.crash {
            Some(crash) => MinidumpWriter::with_crash_context(crash),
            None => MinidumpWriter::new(Some(self.task), Some(MACH_PORT_NULL)),
        };
        let dump = writer.dump(&mut file).context("the memory cannot be read")?;
        if let Some((start, stack)) = crashed.and_then(|thread| full_stack(self.task, thread))
            && let Some(entry) = thread_entry(&dump, crashed.unwrap_or_default())
        {
            let at = file.seek(SeekFrom::End(0))?;
            file.write_all(&stack)?;
            file.seek(SeekFrom::Start(entry as u64 + STACK_OF_THREAD))?;
            file.write_all(&start.to_le_bytes())?;
            file.write_all(&(stack.len() as u32).to_le_bytes())?;
            file.write_all(&(at as u32).to_le_bytes())?;
        }
        if let Some(entry) = nameless_program(&dump)
            && let Some(path) = path_of(self.task)
        {
            let at = file.seek(SeekFrom::End(0))?;
            let name: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
            file.write_all(&(name.len() as u32).to_le_bytes())?;
            file.write_all(&name)?;
            file.write_all(&[0; 2])?;
            file.seek(SeekFrom::Start(entry as u64 + NAME_OF_MODULE))?;
            file.write_all(&(at as u32).to_le_bytes())?;
        }
        Ok(())
    }
}

/// In `MINIDUMP_THREAD`: address, size and place in the file.
const STACK_OF_THREAD: u64 = 24;
/// In `MINIDUMP_MODULE`: the place of its name in the file.
const NAME_OF_MODULE: u64 = 20;

/// The writer gives up on a stack without any room left: its pointer is in the
/// page below, which nobody can read. This is what lies above that page.
fn full_stack(task: mach_port_t, thread: mach_port_t) -> Option<(u64, Vec<u8>)> {
    let task = TaskDumper::new(task);
    let below = task.get_vm_region(task.read_thread_state(thread).ok()?.sp()).ok()?;
    let is_readable = |region: &VMRegionInfo| region.info.protection & VM_PROT_READ != 0;
    if is_readable(&below) {
        return None;
    }
    let (start, mut end) = (below.range.end, below.range.end);
    // It can lie in more than one piece.
    while let Ok(region) = task.get_vm_region(end)
        && region.range.start == end
        && region.info.user_tag == VM_MEMORY_STACK
        && is_readable(&region)
    {
        end = region.range.end;
    }
    let stack = task.read_task_memory(start, (end - start) as usize).ok()?;
    Some((start, stack))
}

/// Where a dump has its `MINIDUMP_THREAD` for a thread.
fn thread_entry(dump: &[u8], thread: u32) -> Option<usize> {
    entries(dump, 3, 48)?.find(|at| number(dump, *at) == Some(thread))
}

/// Where a dump has its `MINIDUMP_MODULE` for the program, if that has no name.
/// The writer cannot read it when it is close to the end of a piece of memory.
fn nameless_program(dump: &[u8]) -> Option<usize> {
    let program = entries(dump, 4, 108)?.next()?;
    let name = number(dump, program + NAME_OF_MODULE as usize)?;
    (number(dump, name as usize)? == 0).then_some(program)
}

fn number(dump: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(dump.get(at..at + 4)?.try_into().ok()?))
}

/// Where the entries of a list are.
fn entries(dump: &[u8], list: u32, size: usize) -> Option<impl Iterator<Item = usize>> {
    let number = |at| number(dump, at);
    let (streams, directory) = (number(8)? as usize, number(12)? as usize);
    let stream = (0..streams).map(|at| directory + at * 12).find(|at| number(*at) == Some(list))?;
    let (length, start) = (number(stream + 4)? as usize, number(stream + 8)? as usize);
    let count = number(start)? as usize;
    // Some writers leave four bytes free after the count.
    let first = start + length.checked_sub(count * size)?;
    Some((0..count).map(move |at| first + at * size))
}

fn path_of(task: mach_port_t) -> Option<String> {
    let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let mut pid = 0;
    // SAFETY: both write into variables of the size that they are told.
    let length = unsafe {
        pid_for_task(task, &mut pid);
        libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32)
    };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    String::from_utf8(path).ok()
}

/// While it lives the program stands still, so that its stacks fit together.
struct Stopped(Option<mach_port_t>);

impl Stopped {
    fn new(task: mach_port_t) -> Self {
        let mut token = MACH_PORT_NULL;
        // SAFETY: it writes one name.
        let result = unsafe { task_suspend2(task, &mut token) };
        Self((result == KERN_SUCCESS).then_some(token))
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        if let Some(token) = self.0 {
            // SAFETY: the token is used once.
            unsafe { task_resume2(token) };
        }
    }
}

enum Event {
    Message(crash_context::ipc::ReceivedCrashContext),
    Gone,
}

/// The guard's end.
pub struct Ear {
    events: Receiver<Event>,
    task: mach_port_t,
}

impl Ear {
    pub fn new(name: &str, _page: &'static Page, _pid: u32) -> Result<Self> {
        let mut server = Server::create(&CString::new(name)?).context("the name of the line is taken")?;
        let (sender, events) = channel();
        let messages: Sender<Event> = sender.clone();
        std::thread::spawn(move || {
            // It sleeps in the kernel all the time.
            loop {
                match server.try_recv_crash_context(Some(Duration::from_secs(3600))) {
                    Ok(Some(message)) => {
                        if messages.send(Event::Message(message)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => (),
                    Err(error) => {
                        eprintln!("a call was not understood: {error}");
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });
        std::thread::spawn(move || {
            let mut byte = [0];
            while matches!(std::io::stdin().read(&mut byte), Ok(1..)) {}
            let _ = sender.send(Event::Gone);
        });
        Ok(Self { events, task: MACH_PORT_NULL })
    }

    pub fn next(&mut self, patience: Duration) -> Option<Heard> {
        let start = Instant::now();
        loop {
            match self.events.recv_timeout(patience.saturating_sub(start.elapsed())) {
                Ok(Event::Message(mut message)) => {
                    let context = message.crash_context;
                    let is_first = self.task == MACH_PORT_NULL;
                    self.task = context.task;
                    // What it waits for is the answer in the page.
                    let _ = message.acker.send_ack(1, Some(Duration::from_secs(1)));
                    if context.exception.is_some() {
                        return Some(Heard::Crash(Box::new(Target { task: context.task, crash: Some(context) })));
                    }
                    if !is_first {
                        return Some(Heard::Report(context.thread));
                    }
                }
                Ok(Event::Gone) | Err(RecvTimeoutError::Disconnected) => return Some(Heard::Gone),
                Err(RecvTimeoutError::Timeout) => return None,
            }
        }
    }

    /// The program as it is now, whether it answers or not.
    pub fn target(&self) -> Target {
        Target { task: self.task, crash: None }
    }
}
