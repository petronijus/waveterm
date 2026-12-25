//! What others ask of the terminal, at the address `feblock:<uuid>`: Wave AI
//! and `wsh` read its text, and programs show an interface of their own in it.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use serde::Deserialize as _;
use serde_json::{Value, json};
use wave_backend::rpc::{
    BlockDef, CommandCreateBlockData, CommandCreateSubBlockData, CommandTermGetScrollbackLinesData,
    CommandTermGetScrollbackLinesRtnData, VDomCreateContext,
};
use wave_backend::{BlockTerminal, Client, ORef, Request, Subscription as Serving};

use super::{TerminalView, block};

const READ: &str = "termgetscrollbacklines";
const SHOW: &str = "vdomcreatecontext";

/// The program that asked gets the block's name before the block is shown.
const BEFORE_SHOWN: Duration = Duration::from_millis(50);
/// And the one before it goes when the new one is there.
const BEFORE_DELETED: Duration = Duration::from_millis(500);

pub struct Requests {
    _serving: [Serving; 2],
    _task: Task<()>,
}

impl Requests {
    pub fn serve(client: &Client, block: &str, window: &mut Window, cx: &mut Context<TerminalView>) -> Self {
        let (sender, mut asked) = unbounded();
        let route = format!("feblock:{block}");
        let serving = [READ, SHOW].map(|command| {
            let sender = sender.clone();
            client.serve_at(&route, command, move |request| {
                let _ = sender.unbounded_send((command, request));
            })
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some((command, request)) = asked.next().await {
                let answered = this.update_in(cx, |this, _, cx| match command {
                    READ => this.answer_lines(request),
                    _ => this.show_app(request, cx),
                });
                if answered.is_err() {
                    return;
                }
            }
        });
        Self { _serving: serving, _task: task }
    }
}

impl TerminalView {
    fn answer_lines(&self, request: Request) {
        let terminal = Arc::clone(&self.terminal);
        let is_integrated = self.shell.activity.is_some();
        blocking::unblock(move || {
            let lines = read_lines(&terminal, &request.data, is_integrated);
            request.answer(lines.map_err(|error| error.to_string()));
        })
        .detach();
    }

    fn show_app(&self, request: Request, cx: &mut Context<Self>) {
        if request.source.is_empty() {
            return request.answer(Err("source cannot be blank".into()));
        }
        let wanted: VDomCreateContext = match serde_json::from_value(request.data.clone()) {
            Ok(wanted) => wanted,
            Err(error) => return request.answer(Err(error.to_string())),
        };
        let target = wanted.target.unwrap_or_default();
        let toolbar = target.toolbar.filter(|toolbar| toolbar.toolbar);
        let (client, tab_id) = (self.context.client.clone(), self.context.tab.to_string());
        let parent = self.context.block.get().unwrap_or_default();
        let (is_new_block, is_magnified) = (target.new_block, target.magnified);
        let made = blocking::unblock(move || {
            let meta = block("vdom", json!({ "vdom:route": request.source }));
            let made = make_block(
                &client,
                BlockDef { meta, ..Default::default() },
                tab_id,
                parent,
                is_new_block,
                is_magnified,
            );
            request.answer(made.as_ref().map(|oref| Value::from(oref.to_string())).map_err(ToString::to_string));
            made
        });
        cx.spawn(async move |this, cx| {
            let made = made.await?;
            if is_new_block {
                return anyhow::Ok(());
            }
            cx.background_executor().timer(BEFORE_SHOWN).await;
            let old = this.update(cx, |this, cx| {
                let is_toolbar = toolbar.is_some();
                if let Some(toolbar) = toolbar {
                    this.toolbar_height = Some(toolbar.height).filter(|height| !height.is_empty());
                }
                this.use_sub_block(&made.oid, is_toolbar, cx)
            })?;
            if let Some(old) = old {
                cx.background_executor().timer(BEFORE_DELETED).await;
                this.update(cx, |this, cx| this.delete_sub_block(old, cx))?;
            }
            Ok(())
        })
        .detach_and_log_err(cx);
    }
}

fn make_block(
    client: &Client,
    block_def: BlockDef,
    tab_id: String,
    parent_block_id: String,
    is_new_block: bool,
    magnified: bool,
) -> Result<ORef> {
    let block_def = Some(block_def);
    if is_new_block {
        let data = CommandCreateBlockData { tab_id, block_def, magnified, focused: true, ..Default::default() };
        return Ok(client.rpc().create_block(&data)?);
    }
    Ok(client.rpc().create_sub_block(&CommandCreateSubBlockData { parent_block_id, block_def })?)
}

/// Lines are counted from the newest one up.
fn read_lines(terminal: &BlockTerminal, asked: &Value, is_integrated: bool) -> Result<Value> {
    let asked = Option::<CommandTermGetScrollbackLinesData>::deserialize(asked)?.unwrap_or_default();
    let lines = if asked.last_command {
        anyhow::ensure!(is_integrated, "Cannot get last command data without shell integration");
        terminal.last_command()
    } else {
        let row = |number: i64| usize::try_from(number).unwrap_or_default();
        terminal.lines(row(asked.line_start), Some(row(asked.line_end)).filter(|end| *end > 0))
    };
    let count = |rows: usize| i64::try_from(rows).unwrap_or(i64::MAX);
    Ok(serde_json::to_value(CommandTermGetScrollbackLinesRtnData {
        total_lines: count(lines.total),
        line_start: count(lines.start),
        lines: lines.lines,
        last_updated: lines.updated as i64,
    })?)
}
