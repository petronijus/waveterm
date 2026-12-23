//! What others ask of the application itself, at the address `electron`:
//! `wavesrv`, and `wsh` through it.

use std::net::UdpSocket;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use serde::Deserialize as _;
use serde_json::Value;
use wave_backend::rpc::{CommandWebSelectorData, WaveNotificationOptions};
use wave_backend::{Request, Subscription as Serving};

use crate::state::AppState;
use crate::updater::Updater;
use crate::{notify, windows};

const COMMANDS: [&str; 6] =
    ["notify", "focuswindow", "getupdatechannel", "networkonline", "electronsystembell", "webselector"];

struct Served(#[expect(dead_code, reason = "ends when dropped")] Vec<Serving>);

impl Global for Served {}

pub fn start(cx: &mut App) {
    let Some(client) = AppState::client(cx).filter(|_| !cx.has_global::<Served>()) else { return };
    let (sender, mut asked) = unbounded::<(&'static str, Request)>();
    let serving = COMMANDS.map(|command| {
        let sender = sender.clone();
        client.serve(command, move |request| {
            let _ = sender.unbounded_send((command, request));
        })
    });
    cx.set_global(Served(serving.into()));
    cx.spawn(async move |cx| {
        while let Some((command, request)) = asked.next().await {
            cx.update(|cx| answer(command, request, cx));
        }
    })
    .detach();
}

fn answer(command: &str, request: Request, cx: &mut App) {
    match command {
        "notify" => match WaveNotificationOptions::deserialize(&request.data) {
            Ok(it) => {
                notify::show(it.title, it.body, it.silent, it.window_id, it.tab_id, cx);
                request.answer(Ok(Value::Null));
            }
            Err(error) => request.answer(Err(error.to_string())),
        },
        "focuswindow" => {
            windows::focus(request.data.as_str().unwrap_or_default(), cx);
            request.answer(Ok(Value::Null));
        }
        "getupdatechannel" => {
            let channel = Updater::entity(cx).read(cx).named_channel().to_string();
            request.answer(Ok(channel.into()));
        }
        "networkonline" => request.answer(Ok(is_online().into())),
        "electronsystembell" => {
            if let Some((handle, _)) = windows::current(cx) {
                let _ = handle.update(cx, |_, window, _| window.play_system_bell());
            }
            request.answer(Ok(Value::Null));
        }
        "webselector" => match CommandWebSelectorData::deserialize(&request.data) {
            Ok(it) => ask_block(&it.block_id, "webselector", request, cx),
            Err(error) => request.answer(Err(error.to_string())),
        },
        other => request.answer(Err(format!("unknown command {other}"))),
    }
}

/// Lets the view of a block answer, in whichever window it is open.
fn ask_block(block: &str, command: &str, request: Request, cx: &mut App) {
    let mut request = Some(request);
    for (handle, view) in windows::all(cx) {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                request = request.take().and_then(|request| view.ask_block(block, command, request, window, cx));
            });
        });
    }
    if let Some(request) = request {
        request.answer(Err(format!("no open block {block} answers {command}")));
    }
}

/// Whether the system knows a way out. Connecting a UDP socket only looks up
/// the route; nothing is sent. The addresses are the ones reserved for
/// documentation.
fn is_online() -> bool {
    let has_route = |own: &str, other: &str| UdpSocket::bind(own).is_ok_and(|socket| socket.connect(other).is_ok());
    has_route("0.0.0.0:0", "192.0.2.1:9") || has_route("[::]:0", "[2001:db8::1]:9")
}
