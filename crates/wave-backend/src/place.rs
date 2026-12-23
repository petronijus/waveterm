//! Where `wavesrv` is. Its ports are others after every start, so whoever talks
//! to it asks here, and waits here while there is none. All clients of one
//! server share it, and find each other in it.

use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::client::Shared;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Addresses {
    pub websocket: SocketAddr,
    pub web: SocketAddr,
}

struct State {
    /// Of the last server when none runs.
    addresses: Addresses,
    is_up: bool,
    starts: u64,
}

pub(crate) struct Place {
    state: Mutex<State>,
    changed: Condvar,
    clients: Mutex<Vec<Weak<Shared>>>,
}

impl Default for Place {
    fn default() -> Self {
        let unknown = SocketAddr::from(([127, 0, 0, 1], 0));
        let addresses = Addresses { websocket: unknown, web: unknown };
        Self {
            state: Mutex::new(State { addresses, is_up: false, starts: 0 }),
            changed: Condvar::new(),
            clients: Mutex::default(),
        }
    }
}

impl Place {
    pub(crate) fn add(&self, client: &Arc<Shared>) {
        let mut clients = self.clients.lock();
        clients.retain(|client| client.strong_count() > 0);
        clients.push(Arc::downgrade(client));
    }

    pub(crate) fn clients(&self) -> Vec<Arc<Shared>> {
        self.clients.lock().iter().filter_map(Weak::upgrade).collect()
    }

    pub(crate) fn addresses(&self) -> Addresses {
        self.state.lock().addresses
    }

    pub(crate) fn starts(&self) -> u64 {
        self.state.lock().starts
    }

    pub(crate) fn set_up(&self, addresses: Addresses) {
        let mut state = self.state.lock();
        *state = State { addresses, is_up: true, starts: state.starts + 1 };
        self.changed.notify_all();
    }

    pub(crate) fn set_down(&self) {
        self.state.lock().is_up = false;
    }

    /// Lets everybody who waits look again whether to go on waiting.
    pub(crate) fn wake(&self) {
        let _state = self.state.lock();
        self.changed.notify_all();
    }

    /// Waits for `delay`, and then for as long as no server runs. A server that
    /// starts meanwhile, or `is_enough`, ends both.
    pub(crate) fn wait_for_server(&self, delay: Duration, is_enough: impl Fn() -> bool) {
        let limit = Instant::now() + delay;
        let mut state = self.state.lock();
        let starts = state.starts;
        while state.starts == starts && !is_enough() {
            if !state.is_up {
                self.changed.wait(&mut state);
            } else if self.changed.wait_until(&mut state, limit).timed_out() {
                return;
            }
        }
    }
}
