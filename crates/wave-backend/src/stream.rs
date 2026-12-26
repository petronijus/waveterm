//! The TCP connection to `wavesrv` that one thread reads from and another one
//! may close.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// One socket with several owners, and not `TcpStream::try_clone`: on Windows
/// the copy of a socket from `connect_timeout` may take itself for one that is
/// not connected. It reads and writes, but refuses to be shut down.
#[derive(Clone)]
pub(crate) struct SharedStream(Arc<TcpStream>);

impl SharedStream {
    /// A read fails when nothing comes for as long as `silence_limit`.
    pub(crate) fn connect(address: &SocketAddr, silence_limit: Duration) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(address, CONNECT_TIMEOUT)?;
        stream.set_read_timeout(Some(silence_limit))?;
        Ok(SharedStream(Arc::new(stream)))
    }

    pub(crate) fn set_nodelay(&self) -> io::Result<()> {
        self.0.set_nodelay(true)
    }

    /// Ends the connection for all owners. The other side hears of it at once;
    /// on Windows a read that waits here ends only after that side has closed too.
    pub(crate) fn hang_up(&self) {
        if let Err(error) = self.0.shutdown(Shutdown::Both) {
            tracing::debug!(%error, "the connection was closed before");
        }
    }
}

impl Read for SharedStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buffer)
    }
}

impl Write for SharedStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (&*self.0).write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn the_other_side_hears_every_time_that_somebody_hung_up() {
        let attempt = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let stream = SharedStream::connect(&listener.local_addr().unwrap(), WAIT).unwrap();
            let (mut other, _) = listener.accept().unwrap();
            other.set_read_timeout(Some(WAIT)).unwrap();
            let mut reads = stream.clone();
            let reader = thread::spawn(move || while reads.read(&mut [0; 16]).is_ok_and(|count| count > 0) {});
            other.write_all(b"word").unwrap();
            stream.hang_up();
            // Windows calls it a reset when the word was not read yet.
            let end = other.read(&mut [0; 16]).map_err(|error| error.kind());
            assert!(matches!(end, Ok(0) | Err(io::ErrorKind::ConnectionReset)), "{end:?}");
            drop(other);
            reader.join().unwrap();
        };
        // With a copy of the socket about every third time failed on Windows.
        for _ in 0..4 {
            thread::scope(|scope| {
                for _ in 0..10 {
                    scope.spawn(attempt);
                }
            });
        }
    }
}
