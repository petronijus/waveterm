//! One app for each data directory. Who starts it a second time gets another
//! window of the one that runs, as with Wave.
//!
//! A lock says which one is the first: the system frees it with the process,
//! also after a crash. Beside it is a Unix domain socket, which Windows has
//! too, for the second one to ask. All it can ask for is a window.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read as _, Write as _};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use futures::executor::block_on;
use gpui_kit::*;
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use crate::windows;

const LOCK: &str = "app.lock";
const SOCKET: &str = "app.sock";
const ASK: &[u8] = b"window\n";
const DONE: &[u8] = b"ok\n";
/// The first one may be about to end, with an update to put in place.
pub const PATIENCE: Duration = Duration::from_secs(10);
const RETRY_DELAY: Duration = Duration::from_millis(100);
/// Whoever connects has the question ready.
const QUESTION_LIMIT: Duration = Duration::from_secs(2);

pub enum Claim {
    /// This is the first one.
    First(Instance),
    /// Another one runs, and opens a window.
    Handed,
    /// Another one runs, and does not answer.
    Silent,
}

pub struct Instance {
    /// Kept until the process ends. None where files cannot be locked.
    lock: Option<File>,
    listener: Option<UnixListener>,
    socket: PathBuf,
    /// Why others cannot ask; for the log, which only the first one may write.
    problem: Option<io::Error>,
}

/// Waits for the other one, so before there is an interface.
pub fn claim(directory: &Path, patience: Duration) -> Claim {
    let limit = Instant::now() + patience;
    let socket = directory.join(SOCKET);
    let without =
        |problem| Claim::First(Instance { lock: None, listener: None, socket: socket.clone(), problem: Some(problem) });
    let opened = fs::create_dir_all(directory)
        .and_then(|()| File::options().create(true).truncate(false).write(true).open(directory.join(LOCK)));
    let lock = match opened {
        Ok(lock) => lock,
        Err(error) => return without(error),
    };
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return without(error),
        }
        let left = limit.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Claim::Silent;
        }
        if ask(&socket, left).is_ok() {
            return Claim::Handed;
        }
        // It has not begun to listen, or it ends and lets go of the lock.
        thread::sleep(RETRY_DELAY.min(left));
    }
    let (listener, problem) = match listen(&socket) {
        Ok(listener) => (Some(listener), None),
        Err(error) => (None, Some(error)),
    };
    Claim::First(Instance { lock: Some(lock), listener, socket, problem })
}

fn ask(socket: &Path, patience: Duration) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(patience))?;
    stream.set_write_timeout(Some(patience))?;
    allow_to_come_forward();
    stream.write_all(ASK)?;
    let mut answer = [0; DONE.len()];
    stream.read_exact(&mut answer)?;
    if answer == DONE { Ok(()) } else { Err(io::ErrorKind::InvalidData.into()) }
}

/// Windows lets only the program that the user just started come to the front,
/// and that one may pass it on.
fn allow_to_come_forward() {
    #[cfg(windows)]
    {
        use ::windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        // SAFETY: it takes a number.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
}

/// Only for who has the lock: what is there already is of one that crashed.
fn listen(socket: &Path) -> io::Result<UnixListener> {
    match fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    // On Windows the directory's own list of users counts, which has only this
    // one.
    #[cfg(unix)]
    fs::set_permissions(socket, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(listener)
}

/// Dropped without an answer when the app ends.
type Reply = oneshot::Sender<()>;

impl Instance {
    /// Answers the others for as long as the app runs.
    pub fn serve(self, cx: &mut App) {
        if let Some(problem) = &self.problem {
            tracing::warn!(error = %problem, "a second start of the app will not find this one");
        }
        let (sender, mut asked) = mpsc::unbounded::<Reply>();
        if let Some(listener) = self.listener {
            let body = move || accept(&listener, &sender);
            if let Err(error) = thread::Builder::new().name("instance".into()).spawn(body) {
                tracing::warn!(%error, "a second start of the app will not find this one");
            }
        }
        cx.spawn(async move |cx| {
            while let Some(reply) = asked.next().await {
                if cx.update(windows::on_second_start) {
                    let _ = reply.send(());
                }
            }
        })
        .detach();
        let (lock, socket) = (self.lock, self.socket);
        cx.on_app_quit(move |_| {
            // Whoever comes from now on waits for the lock.
            if lock.is_some()
                && let Err(error) = fs::remove_file(&socket)
            {
                tracing::debug!(%error, "the socket stays");
            }
            std::future::ready(())
        })
        .detach();
    }
}

fn accept(listener: &UnixListener, asked: &mpsc::UnboundedSender<Reply>) {
    loop {
        let answered = listener.accept().and_then(|(stream, _)| answer(stream, asked));
        if let Err(error) = answered {
            tracing::warn!(%error, "somebody asked for a window in vain");
            // One that cannot be accepted would come back at once.
            thread::sleep(RETRY_DELAY);
        }
    }
}

fn answer(mut stream: UnixStream, asked: &mpsc::UnboundedSender<Reply>) -> io::Result<()> {
    stream.set_read_timeout(Some(QUESTION_LIMIT))?;
    stream.set_write_timeout(Some(QUESTION_LIMIT))?;
    let mut question = [0; ASK.len()];
    stream.read_exact(&mut question)?;
    if question != ASK {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (reply, done) = oneshot::channel();
    let _ = asked.unbounded_send(reply);
    match block_on(done) {
        Ok(()) => stream.write_all(DONE),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::thread;
    use std::time::Duration;

    use futures::StreamExt as _;
    use futures::channel::mpsc;
    use futures::executor::block_on;

    use super::{Claim, Instance, LOCK, Reply, SOCKET, accept, claim};

    const SOON: Duration = Duration::from_millis(300);

    fn first(directory: &Path) -> Instance {
        match claim(directory, SOON) {
            Claim::First(instance) => instance,
            Claim::Handed => panic!("nobody else is there to open a window"),
            Claim::Silent => panic!("the lock is not free"),
        }
    }

    /// Short, as the path of a socket has to be.
    fn directory() -> tempfile::TempDir {
        let base = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        tempfile::Builder::new().prefix("wn-").tempdir_in(base).unwrap()
    }

    #[test]
    fn the_second_one_asks_the_first() {
        let directory = directory();
        let mut instance = first(directory.path());
        assert!(instance.problem.is_none(), "{:?}", instance.problem);
        let (sender, mut asked) = mpsc::unbounded::<Reply>();
        let listener = instance.listener.take().unwrap();
        thread::spawn(move || accept(&listener, &sender));
        let answers = thread::spawn(move || {
            let mut asked_for = 0;
            while let Some(reply) = block_on(asked.next()) {
                asked_for += 1;
                reply.send(()).unwrap();
                if asked_for == 2 {
                    break;
                }
            }
            asked_for
        });
        for _ in 0..2 {
            assert!(matches!(claim(directory.path(), Duration::from_secs(5)), Claim::Handed));
        }
        assert_eq!(answers.join().unwrap(), 2);
    }

    #[test]
    fn one_that_does_not_answer_is_noticed() {
        let directory = directory();
        let _silent = first(directory.path());
        assert!(matches!(claim(directory.path(), SOON), Claim::Silent));
    }

    #[test]
    fn what_a_crash_left_is_no_obstacle() {
        let directory = directory();
        drop(first(directory.path()));
        assert!(directory.path().join(SOCKET).exists() && directory.path().join(LOCK).exists());
        assert!(first(directory.path()).listener.is_some());
    }

    #[test]
    fn it_waits_for_one_that_ends() {
        let directory = directory();
        let old = first(directory.path());
        let ending = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(old);
        });
        assert!(matches!(claim(directory.path(), Duration::from_secs(5)), Claim::First(_)));
        ending.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_may_ask() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = directory();
        let _instance = first(directory.path());
        let mode = fs::metadata(directory.path().join(SOCKET)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn it_runs_alone_where_nothing_can_be_locked() {
        let directory = directory();
        let file = directory.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(first(&file).problem.is_some());
    }
}
