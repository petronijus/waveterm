//! Wave's Go backend. [`Server`] runs `wavesrv`, [`Client`] speaks its RPC
//! (the commands and types in [`rpc`] come from Wave's Go code), and
//! [`open_terminal`] is a terminal whose program `wavesrv` runs.

mod client;
#[cfg(test)]
mod client_tests;
mod generated;
mod json;
mod server;
mod store;
mod terminal;

pub use client::{Caller, Client, ConnectError, FileContent, RpcError, Stream, Subscription};
pub use json::{Meta, ORef};
pub use server::{Server, ServerOptions, StartError};
pub use terminal::open_terminal;

pub mod rpc {
    pub use crate::generated::*;
}
