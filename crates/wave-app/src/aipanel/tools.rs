//! What the model does with its tools: cards that say what a tool is about, ask
//! for the user's approval, and show or take back what it wrote.

use std::collections::HashSet;
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::{Part, ToolProgress, ToolUse};

use super::chat::Chat;
use super::{AiEvent, restore};
use crate::icons::icon;
use crate::theme::Colors;

const NEEDS_APPROVAL: &str = "needs-approval";
/// How long `wavesrv` keeps the copies it makes before a tool writes a file.
const BACKUP_LIFETIME: i64 = 5 * 24 * 60 * 60 * 1000;

/// What one card shows, by the index of the part.
#[derive(Debug, PartialEq)]
pub enum Card {
    Tool(usize),
    /// Files that are read together, with one answer for all of them.
    Reads(Vec<usize>),
    /// A tool of which the call is not complete yet.
    Progress(usize),
}

/// The cards for neighbouring parts about tools. `approval` is what counts for
/// a tool at the moment.
pub fn cards(parts: &[Part], among: Range<usize>, approval: impl Fn(&ToolUse) -> String) -> Vec<Card> {
    let tools: Vec<(usize, &ToolUse)> = among
        .clone()
        .filter_map(|at| match &parts[at] {
            Part::ToolUse(tool) => Some((at, tool)),
            _ => None,
        })
        .collect();
    let mut cards = Vec::new();
    // The reads that wait for an answer are one card, the others another.
    let mut has_card = [false; 2];
    for (at, tool) in &tools {
        if !is_read(tool) {
            cards.push(Card::Tool(*at));
            continue;
        }
        let waits = approval(tool) == NEEDS_APPROVAL;
        if !std::mem::replace(&mut has_card[usize::from(waits)], true) {
            let same = |tool: &ToolUse| is_read(tool) && (approval(tool) == NEEDS_APPROVAL) == waits;
            cards.push(Card::Reads(tools.iter().filter(|(_, tool)| same(tool)).map(|(at, _)| *at).collect()));
        }
    }
    let called: HashSet<&str> = tools.iter().map(|(_, tool)| tool.call_id.as_str()).collect();
    cards.extend(among.filter_map(|at| match &parts[at] {
        Part::ToolProgress(progress) if !called.contains(progress.call_id.as_str()) => Some(Card::Progress(at)),
        _ => None,
    }));
    cards
}

fn is_read(tool: &ToolUse) -> bool {
    matches!(tool.name.as_str(), "read_text_file" | "read_dir")
}

/// The places in a line that count lines added or removed, such as `+12`, and
/// whether they are added.
fn counts(line: &str) -> Vec<(Range<usize>, bool)> {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let mut found = Vec::new();
    let mut before = None;
    let mut rest = line.char_indices().peekable();
    while let Some((start, character)) = rest.next() {
        let is_sign = matches!(character, '+' | '-') && !before.is_some_and(is_word);
        before = Some(character);
        if !is_sign {
            continue;
        }
        let mut end = start + 1;
        while let Some((at, digit)) = rest.next_if(|(_, character)| character.is_ascii_digit()) {
            end = at + 1;
            before = Some(digit);
        }
        let ends = !rest.peek().is_some_and(|(_, character)| is_word(*character));
        if end > start + 1 && ends {
            found.push((start..end, character == '+'));
        }
    }
    found
}

/// Whether a file can be put back to what it was before the tool wrote it.
fn can_revert(tool: &ToolUse, now: i64) -> bool {
    writes(tool) && !tool.backup.is_empty() && tool.ran_at > 0 && now - tool.ran_at < BACKUP_LIFETIME
}

fn writes(tool: &ToolUse) -> bool {
    matches!(tool.name.as_str(), "write_text_file" | "edit_text_file") && !tool.file.is_empty()
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

fn lines(lines: impl Iterator<Item = String>, cx: &App) -> Div {
    let colors = Colors::get(cx);
    div().text_sm().text_color(colors.secondary_text).children(lines.map(|line| {
        let line = line.strip_prefix("* ").map(|rest| format!("• {rest}")).unwrap_or(line);
        let color = |added| HighlightStyle::color(if added { colors.success } else { colors.error });
        let counts = counts(&line).into_iter().map(|(range, added)| (range, color(added)));
        div().child(StyledText::new(line).with_highlights(counts.collect::<Vec<_>>()))
    }))
}

fn status(tool: &ToolUse, cx: &App) -> (&'static str, Hsla) {
    let colors = Colors::get(cx);
    match tool.status.as_str() {
        "completed" => ("✓", colors.success),
        "error" => ("✗", colors.error),
        _ => ("•", colors.secondary_text),
    }
}

fn card(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let colors = Colors::get(cx);
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(px(4.0))
        .bg(colors.hover.opacity(0.04))
        .border_1()
        .border_color(colors.border)
        .text_size(px(14.0))
}

impl Chat {
    /// Of a tool, with what the user has just answered; without a stream
    /// nobody waits for the answer any more.
    fn approval(&self, tool: &ToolUse, streaming: bool) -> String {
        let approval = self.approvals.get(&tool.call_id).map_or(tool.approval.as_str(), |answer| answer);
        if approval == NEEDS_APPROVAL && !streaming { "timeout".into() } else { approval.into() }
    }

    pub fn waits_for_approval(parts: &[Part]) -> bool {
        parts.iter().any(|part| matches!(part, Part::ToolUse(tool) if tool.approval == NEEDS_APPROVAL))
    }

    pub fn render_tools(
        &self,
        parts: &[Part],
        among: Range<usize>,
        streaming: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let cards = cards(parts, among, |tool| self.approval(tool, streaming));
        let tool = |at: usize| match &parts[at] {
            Part::ToolUse(tool) => Some(tool),
            _ => None,
        };
        let card = |card| match card {
            Card::Tool(at) => Some(self.render_tool(tool(at)?, streaming, cx).into_any_element()),
            Card::Reads(all) => {
                let all: Vec<_> = all.into_iter().filter_map(tool).collect();
                Some(self.render_reads(&all, streaming, cx).into_any_element())
            }
            Card::Progress(at) => match &parts[at] {
                Part::ToolProgress(progress) => Some(render_progress(progress, cx).into_any_element()),
                _ => None,
            },
        };
        cards.into_iter().filter_map(card).collect()
    }

    fn render_reads(&self, tools: &[&ToolUse], streaming: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let approval = tools.first().map(|tool| self.approval(tool, streaming)).unwrap_or_default();
        let ids: Vec<String> = tools.iter().map(|tool| tool.call_id.clone()).collect();
        let entries = tools.iter().map(|tool| {
            let (mark, color) = status(tool, cx);
            div()
                .flex()
                .items_start()
                .gap_1p5()
                .pl_2()
                .text_sm()
                .child(div().flex_none().font_bold().text_color(color).child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(colors.secondary_text)
                        .child(tool.description.clone())
                        .children(problem(tool, &approval, cx)),
                )
        });
        card(SharedString::from(format!("reads-{}", ids.first().map_or("", String::as_str))), cx)
            .child(div().font_semibold().child("Reading Files"))
            .children(entries)
            .when(approval == NEEDS_APPROVAL, |card| card.child(self.render_approval(ids, cx)))
    }

    fn render_tool(&self, tool: &ToolUse, streaming: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let approval = self.approval(tool, streaming);
        let (mark, color) = status(tool, cx);
        let id = |what: &str| SharedString::from(format!("{what}-{}", tool.call_id));
        let small = |id: SharedString, label: &'static str, name: &str, tooltip: &'static str| {
            let content = div().flex().items_center().gap_1().child(label).child(icon(name).size_3());
            Button::new(id).outline().xsmall().accessibility_label(label).tooltip(tooltip).child(content)
        };
        let revert = can_revert(tool, now()).then(|| {
            let (backup, file, ran_at) = (tool.backup.clone(), tool.file.clone(), tool.ran_at);
            let client = self.client.clone();
            small(id("revert"), "Revert File", "clock-rotate-left", "Restore backup file").on_click(
                move |_, window, cx| {
                    restore::open(client.clone(), backup.clone(), file.clone(), ran_at, window, cx);
                },
            )
        });
        let diff = writes(tool).then(|| {
            let (file, call_id) = (tool.file.clone(), tool.call_id.clone());
            small(id("diff"), "Show Diff", "arrow-up-right-from-square", "Open in diff viewer")
                .on_click(cx.listener(move |this, _, _, cx| this.open_diff(&file, &call_id, cx)))
        });
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(color)
            .child(div().font_bold().child(mark))
            .child(div().flex_1().min_w_0().truncate().font_semibold().child(tool.name.clone()))
            .children(revert)
            .children(diff);
        let block = SharedString::from(tool.block_id.clone());
        card(id("tool"), cx)
            .child(head)
            .when(!tool.description.is_empty(), |card| {
                card.child(lines(tool.description.split('\n').map(Into::into), cx).pl_6())
            })
            .children(problem(tool, &approval, cx).map(|problem| problem.pl_6().text_sm()))
            .when(approval == NEEDS_APPROVAL, |card| {
                card.child(self.render_approval(vec![tool.call_id.clone()], cx).pl_6())
            })
            .when(!block.is_empty(), |card| {
                card.on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    cx.emit(AiEvent::Highlight(hovered.then(|| block.clone())));
                }))
            })
    }

    fn render_approval(&self, ids: Vec<String>, cx: &Context<Self>) -> Div {
        let count = ids.len();
        let (approve, deny) = match count {
            1 => ("Approve".into(), "Deny"),
            _ => (format!("Approve All ({count})"), "Deny All"),
        };
        let button = |label: SharedString, approved: bool| {
            let answered = ids.clone();
            let name = if approved { "approve" } else { "deny" };
            Button::new(SharedString::from(format!("{name}-{}", ids[0])))
                .outline()
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_tools(&answered, approved, cx)))
        };
        div().pt_1().flex().gap_2().child(button(approve.into(), true)).child(button(deny.into(), false))
    }
}

fn problem(tool: &ToolUse, approval: &str, cx: &App) -> Option<Div> {
    let text = match tool.error.as_str() {
        "" if approval == "timeout" => "Not approved".to_string(),
        "" => return None,
        error => error.to_string(),
    };
    Some(div().text_color(Colors::get(cx).error).child(text))
}

fn render_progress(progress: &ToolProgress, cx: &App) -> impl IntoElement + use<> {
    let head = div()
        .flex()
        .items_center()
        .gap_2()
        .child(Spinner::new().small().color(cx.theme().muted_foreground))
        .child(div().font_semibold().child(progress.name.clone()));
    card(SharedString::from(format!("progress-{}", progress.call_id)), cx)
        .child(head)
        .when(!progress.lines.is_empty(), |card| card.child(lines(progress.lines.iter().cloned(), cx).pl_6()))
}

#[cfg(test)]
mod tests {
    use wave_backend::{Part, ToolProgress, ToolUse};

    use super::{BACKUP_LIFETIME, Card, NEEDS_APPROVAL, can_revert, cards, counts};

    fn tool(id: &str, name: &str, approval: &str) -> Part {
        let (call_id, name, approval) = (id.into(), name.into(), approval.into());
        Part::ToolUse(ToolUse { call_id, name, approval, ..ToolUse::default() })
    }

    fn progress(id: &str) -> Part {
        Part::ToolProgress(ToolProgress { call_id: id.into(), ..ToolProgress::default() })
    }

    #[test]
    fn reads_share_a_card_with_those_in_the_same_state() {
        let parts = [
            progress("a"),
            tool("a", "read_text_file", NEEDS_APPROVAL),
            tool("b", "write_text_file", NEEDS_APPROVAL),
            tool("c", "read_dir", "auto-approved"),
            tool("d", "read_text_file", NEEDS_APPROVAL),
            tool("e", "read_dir", "user-approved"),
            progress("f"),
        ];
        let cards = cards(&parts, 0..parts.len(), |tool| tool.approval.clone());
        let expected = [Card::Reads(vec![1, 4]), Card::Tool(2), Card::Reads(vec![3, 5]), Card::Progress(6)];
        assert_eq!(cards, expected);
    }

    #[test]
    fn line_counts_are_found_but_not_inside_words() {
        let found = |line: &str| -> Vec<(String, bool)> {
            counts(line).into_iter().map(|(range, added)| (line[range].to_string(), added)).collect()
        };
        assert_eq!(found("edited \"a.rs\" (+12 -3)"), [("+12".into(), true), ("-3".into(), false)]);
        assert_eq!(found("+1"), [("+1".into(), true)]);
        assert!(found("notes-2026.txt x+1 +a -3rd 4-5 é-1").is_empty());
    }

    #[test]
    fn a_backup_can_be_used_until_wavesrv_deletes_it() {
        let written = ToolUse {
            name: "edit_text_file".into(),
            file: "a".into(),
            backup: "a.bak".into(),
            ran_at: 1000,
            ..ToolUse::default()
        };
        assert!(can_revert(&written, 1000 + BACKUP_LIFETIME - 1));
        assert!(!can_revert(&written, 1000 + BACKUP_LIFETIME));
        assert!(!can_revert(&ToolUse { backup: String::new(), ..written.clone() }, 1001));
        assert!(!can_revert(&ToolUse { name: "delete_text_file".into(), ..written }, 1001));
    }
}
