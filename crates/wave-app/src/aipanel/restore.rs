//! Puts a file back to what it was before a tool wrote it, after asking.

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use wave_backend::Client;
use wave_backend::rpc::CommandFileRestoreBackupData;

use crate::state::call;
use crate::theme::Colors;

enum Step {
    Asking,
    Restoring,
    Done,
    Failed(SharedString),
}

struct Restore {
    client: Client,
    backup: String,
    file: String,
    /// When the tool ran, as the user's clock shows it.
    time: String,
    step: Step,
}

pub fn open(client: Client, backup: String, file: String, ran_at: i64, window: &mut Window, cx: &mut App) {
    let ran_at = Timestamp::from_millisecond(ran_at).unwrap_or_default();
    let time = ran_at.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S").to_string();
    let restore = cx.new(|_| Restore { client, backup, file, time, step: Step::Asking });
    window.open_dialog(cx, move |dialog, _, _| dialog.w(px(500.0)).child(restore.clone()));
}

impl Restore {
    fn start(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Restoring;
        let data = CommandFileRestoreBackupData {
            backup_file_path: self.backup.clone(),
            restore_to_file_name: self.file.clone(),
        };
        let restored = call(&self.client, move |client| client.rpc().file_restore_backup(&data));
        cx.spawn(async move |this, cx| {
            let restored = restored.await;
            this.update(cx, |this, cx| {
                this.step = match restored {
                    Ok(()) => Step::Done,
                    Err(error) => Step::Failed(error.to_string().into()),
                };
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }
}

impl Render for Restore {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let around_file = |before: &str, after: &str| {
            let name = before.len()..before.len() + self.file.len();
            let strong =
                HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..HighlightStyle::color(colors.text) };
            StyledText::new(format!("{before}{}{after}", self.file)).with_highlights([(name, strong)])
        };
        let (title, color) = match &self.step {
            Step::Asking | Step::Restoring => ("Restore File Backup", colors.text),
            Step::Done => ("Backup Successfully Restored", colors.success),
            Step::Failed(_) => ("Failed to Restore Backup", colors.error),
        };
        let text = div().flex().flex_col().gap_2().text_sm().text_color(colors.secondary_text);
        let text = match &self.step {
            Step::Asking | Step::Restoring => text
                .child(around_file(
                    "This will restore ",
                    &format!(" to its state before this edit was made ({}).", self.time),
                ))
                .child("Any changes made by this edit and subsequent edits will be lost."),
            Step::Done => text.child(around_file("The file ", " has been restored to its previous state.")),
            Step::Failed(error) => text
                .child("An error occurred while restoring the backup:")
                .child(div().text_color(colors.error).child(error.clone())),
        };
        let close = |label: &'static str| {
            Button::new("restore-close").outline().label(label).on_click(|_, window, cx| window.close_dialog(cx))
        };
        let buttons = div().flex().justify_end().gap_2();
        let buttons = match &self.step {
            Step::Asking => buttons.child(close("Cancel")).child(
                Button::new("restore-confirm")
                    .primary()
                    .label("Confirm Restore")
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            ),
            Step::Restoring => buttons
                .child(close("Cancel").disabled(true))
                .child(Button::new("restore-confirm").primary().label("Restoring...").disabled(true)),
            Step::Done | Step::Failed(_) => buttons.child(close("Close")),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().text_color(color).text_lg().font_semibold().child(title))
            .child(text)
            .child(buttons)
    }
}
