//! Wave's Go backend. [`Server`] runs `wavesrv`, [`Client`] speaks its RPC
//! (the commands and types in [`rpc`] come from Wave's Go code), and
//! [`open_terminal`] is a terminal whose program `wavesrv` runs.

mod chat;
#[cfg(test)]
mod chat_tests;
mod client;
#[cfg(test)]
mod client_tests;
mod generated;
mod json;
mod node;
mod place;
mod server;
mod store;
mod stream;
mod terminal;

pub use chat::{
    ChatEvent, ChatMessage, ChatPart, ChatRequest, ChatStream, Chunk, Message, Part, Reply, SentFile, ToolProgress,
    ToolUse,
};
pub use client::{Caller, Client, ConnectError, FileContent, FileStream, Request, RpcError, Stream, Subscription};
pub use json::{Meta, ORef};
pub use server::{Connector, LastWords, Server, ServerEvent, ServerOptions, StartError};
pub use terminal::{BlockTerminal, TerminalEvent, TerminalLook, TerminalNotify, open_terminal};

pub mod rpc {
    pub use crate::generated::*;
}
