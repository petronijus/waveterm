//! Files that pages download. The system asks at once where a file goes, and
//! the person takes longer to say it: it is loaded beside, and moved to its
//! place when both are done.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use futures::channel::oneshot;
use gpui_kit::*;
use tempfile::TempDir;
use wry::WebViewBuilder;

/// One that is being loaded. Its directory goes with it.
struct Download {
    /// Its address, or whatever tells it from the others.
    name: String,
    done: oneshot::Sender<bool>,
}

#[derive(Default)]
struct Running(Rc<RefCell<Vec<Download>>>);

impl Global for Running {}

/// Takes downloads from the web views, all of which share it.
#[derive(Clone)]
pub struct Downloads {
    running: Rc<RefCell<Vec<Download>>>,
    cx: AsyncApp,
}

impl Downloads {
    pub fn of(cx: &mut App) -> Self {
        Self { running: Rc::clone(&cx.default_global::<Running>().0), cx: cx.to_async() }
    }

    pub fn attach<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        let (starting, ending) = (self.clone(), self.clone());
        builder
            .with_download_started_handler(move |url, path| starting.start(url, path))
            .with_download_completed_handler(move |url, _, is_whole| ending.end(&url, is_whole))
    }

    /// `path` is what the system suggests, and then where the file goes for
    /// now. `name` is for [`Self::end`]. False when there is no place.
    pub fn start(&self, name: String, path: &mut PathBuf) -> bool {
        self.try_start(name, path).inspect_err(|error| tracing::warn!(%error, "no place for a download")).is_ok()
    }

    pub fn end(&self, name: &str, is_whole: bool) {
        let mut running = self.running.borrow_mut();
        if let Some(at) = running.iter().position(|download| download.name == name) {
            let _ = running.remove(at).done.send(is_whole);
        }
    }

    fn try_start(&self, name: String, path: &mut PathBuf) -> std::io::Result<()> {
        let file = path.file_name().unwrap_or("download".as_ref()).to_string_lossy().into_owned();
        let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let directory = tempfile::Builder::new().prefix("waveterm-next-").tempdir()?;
        let loaded = directory.path().join(&file);
        path.clone_from(&loaded);
        let (done, whole) = oneshot::channel();
        self.running.borrow_mut().push(Download { name, done });
        self.cx
            .spawn(async move |cx| {
                let place = cx.update(|cx| cx.prompt_for_new_path(&folder, Some(&file)));
                let Ok(Ok(Some(place))) = place.await else { return };
                let is_whole = whole.await.unwrap_or(false);
                let keeping = async move { keep(&directory, &loaded, &place, is_whole) };
                if let Err(error) = cx.background_executor().spawn(keeping).await {
                    cx.update(|cx| say(&file, &error.to_string(), cx));
                }
            })
            .detach();
        Ok(())
    }
}

fn keep(_directory: &TempDir, loaded: &Path, place: &Path, is_whole: bool) -> std::io::Result<()> {
    if !is_whole {
        return Err(std::io::Error::other("The connection ended before the file was complete."));
    }
    // Another disk than the one for temporary files cannot take it by name.
    fs::rename(loaded, place).or_else(|_| fs::copy(loaded, place).map(drop))
}

/// What a picture is called when its address does not say what it is.
#[cfg(any(target_os = "macos", test))]
pub fn picture_name(suggested: &str, kind: &str) -> String {
    let name = Path::new(suggested).file_name().unwrap_or("image".as_ref()).to_string_lossy().into_owned();
    let extension = match kind.split(';').next().unwrap_or_default().trim() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/heic" => "heic",
        "image/svg+xml" => "svg",
        _ => return name,
    };
    if Path::new(&name).extension().is_some() { name } else { format!("{name}.{extension}") }
}

fn say(name: &str, reason: &str, cx: &mut App) {
    let message = format!("“{name}” was not downloaded");
    let window = cx.active_window().or_else(|| cx.windows().first().copied());
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, cx| {
            drop(window.prompt(PromptLevel::Warning, &message, Some(reason), &["OK"], cx));
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{keep, picture_name};

    #[test]
    fn a_picture_says_what_it_is() {
        assert_eq!(picture_name("cat.jpeg", "image/jpeg"), "cat.jpeg");
        assert_eq!(picture_name("cat", "image/jpeg"), "cat.jpg");
        assert_eq!(picture_name("../logo", "image/svg+xml; charset=utf-8"), "logo.svg");
        assert_eq!(picture_name("", "text/html"), "image");
    }

    #[test]
    fn only_whole_files_reach_their_place() {
        let (directory, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (loaded, place) = (directory.path().join("a.txt"), home.path().join("b.txt"));
        fs::write(&loaded, "whole").unwrap();
        assert!(keep(&directory, &loaded, &place, false).is_err());
        assert!(!place.exists());
        fs::write(&place, "the one before").unwrap();
        keep(&directory, &loaded, &place, true).unwrap();
        assert_eq!(fs::read_to_string(&place).unwrap(), "whole");
    }
}
