//! Copying out of the terminal, and what comes in from outside: text, images
//! and files. A program gets an image as the path of a file, which must be on
//! the computer where the program runs.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{CommandRemoteWriteTempFileData, CommandWriteTempFileData};

use super::{TerminalView, command, is_remote};
use crate::pane::PaneEvent;

const LARGEST_IMAGE: usize = 5 << 20;
const LARGEST_FILE: u64 = 50 << 20;
/// Lets the program take one image before the next.
const BETWEEN_IMAGES: Duration = Duration::from_millis(150);
/// A big file may have a slow way.
const UPLOAD: Duration = Duration::from_secs(120);

impl TerminalView {
    /// As the user means it: without the terminal's own line breaks and the
    /// spaces up to its edge.
    pub fn copy_text(&self) -> Option<String> {
        let (unwraps, trims) = (self.settings.unwraps_copy, self.settings.trims_copy);
        let text = self.terminal.selected_text().filter(|text| !text.is_empty())?;
        Some(wave_term::tidy_selection(&text, self.grid.screen.columns, unwraps, trims))
    }

    pub fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.copy_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The user finished a selection.
    pub fn on_selected(&self, cx: &mut Context<Self>) {
        let Some(text) = self.copy_text().filter(|text| !text.is_empty()) else { return };
        #[cfg(target_os = "linux")]
        cx.write_to_primary(ClipboardItem::new_string(text.clone()));
        if self.settings.copies_selection {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        self.type_in(self.terminal.paste_bytes(text), cx);
    }

    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        let images: Vec<Image> = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image.clone()),
                _ => None,
            })
            .collect();
        if !images.is_empty() {
            return self.paste_images(images, cx);
        }
        let files = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
            _ => None,
        });
        match (item.text(), files) {
            (Some(text), _) if !text.is_empty() => self.paste(&text, cx),
            (_, Some(files)) => self.send_files(files, cx).detach(),
            _ => {}
        }
    }

    fn paste_images(&self, images: Vec<Image>, cx: &mut Context<Self>) {
        let (client, connection) = (self.context.client.clone(), self.connection(cx));
        cx.spawn(async move |this, cx| {
            for (index, image) in images.into_iter().enumerate() {
                if index > 0 {
                    cx.background_executor().timer(BETWEEN_IMAGES).await;
                }
                let (client, connection) = (client.clone(), connection.clone());
                let path = blocking::unblock(move || {
                    if image.bytes.len() > LARGEST_IMAGE {
                        bail!("Image too large (>5MB)");
                    }
                    write_file(&client, &connection, image_name(image.format), &image.bytes)
                });
                match path.await {
                    Ok(path) => this.update(cx, |this, cx| this.paste(&format!("{path} "), cx))?,
                    Err(error) => tracing::warn!(%error, "image not pasted"),
                }
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    /// Files from the desktop, as the paths they have for the program.
    pub fn drop_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let sent = self.send_files(files, cx);
        cx.spawn_in(window, async move |_, cx| {
            let failures = sent.await;
            if failures.is_empty() {
                return;
            }
            let title = "Some files did not reach the other computer.";
            let _ = cx.prompt(PromptLevel::Warning, title, Some(&failures.join("\n")), &["OK"]).await;
        })
        .detach();
    }

    /// Returns what went wrong.
    fn send_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) -> Task<Vec<String>> {
        let connection = self.connection(cx);
        if !is_remote(&connection) {
            let paths: Vec<String> = files.iter().map(|file| command::quote(&file.to_string_lossy())).collect();
            self.paste(&format!("{} ", paths.join(" ")), cx);
            return Task::ready(Vec::new());
        }
        let client = self.context.client.clone();
        self.is_uploading = true;
        cx.spawn(async move |this, cx| {
            let (mut paths, mut failures) = (Vec::new(), Vec::new());
            for file in files {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let shown = SharedString::from(name.clone());
                if this.update(cx, |_, cx| cx.emit(PaneEvent::Uploading(Some(shown)))).is_err() {
                    return failures;
                }
                let (client, connection, to) = (client.clone(), connection.clone(), name.clone());
                match blocking::unblock(move || upload(&client, &connection, &file, to)).await {
                    Ok(path) => paths.push(command::quote(&path)),
                    Err(error) => failures.push(format!("{name}: {error:#}")),
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.is_uploading = false;
                cx.emit(PaneEvent::Uploading(None));
                if !paths.is_empty() {
                    this.paste(&format!("{} ", paths.join(" ")), cx);
                }
            });
            failures
        })
    }
}

fn upload(client: &Client, connection: &str, file: &Path, name: String) -> Result<String> {
    let info = std::fs::metadata(file).context("the file cannot be read")?;
    if !info.is_file() {
        bail!("only files can be sent");
    }
    if info.len() > LARGEST_FILE {
        bail!("File too large (>50MB)");
    }
    let data = std::fs::read(file).context("the file cannot be read")?;
    write_file(client, connection, name, &data)
}

/// Into a folder for temporary files, where the block's program runs.
fn write_file(client: &Client, connection: &str, file_name: String, data: &[u8]) -> Result<String> {
    let data64 = BASE64.encode(data);
    if !is_remote(connection) {
        return Ok(client.rpc().write_temp_file(&CommandWriteTempFileData { file_name, data64 })?);
    }
    let route = format!("conn:{connection}");
    let data = CommandRemoteWriteTempFileData { file_name, data64 };
    Ok(client.rpc().route(&route).timeout(UPLOAD).remote_write_temp_file(&data)?)
}

fn image_name(format: ImageFormat) -> String {
    let extension = match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    let random = &uuid::Uuid::new_v4().simple().to_string()[..6];
    format!("waveterm_paste_{now}_{random}.{extension}")
}
