//! Files that go along with a message: which ones the AI takes, how large they
//! may be, and how pictures get small enough.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::{Image, ImageFormat, SharedString};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder as _, ImageReader};
use wave_backend::{ChatPart, SentFile};

const KB: u64 = 1024;
const TEXT_LIMIT: u64 = 200 * KB;
const PDF_LIMIT: u64 = 5 * KB * KB;
const IMAGE_LIMIT: u64 = 10 * KB * KB;
/// Models see no more in a larger picture.
const LONGEST_EDGE: u32 = 4096;
const PREVIEW_EDGE: u32 = 128;
const QUALITY: f32 = 80.0;
const SUPPORTED: &str = "Supported: images, PDFs, and text/code files.";

const TYPES: &[&str] = &[
    "image/jpeg",
    "image/jpg",
    "image/png",
    "image/gif",
    "image/webp",
    "image/svg+xml",
    "application/pdf",
    "text/plain",
    "text/markdown",
    "text/html",
    "text/css",
    "text/javascript",
    "text/typescript",
    "application/javascript",
    "application/typescript",
    "application/json",
    "application/xml",
];

/// Text by its ending, whatever type the file claims to have.
const EXTENSIONS: &str = "txt log md js mjs cjs jsx ts mts cts tsx go py java c cpp h hpp html htm css scss sass json \
    jsonc json5 jsonl ndjson xml yaml yml sh bat sql php rb rs swift kt cs vb r scala clj ex exs ini toml conf cfg env \
    zsh fish ps1 psm1 bazel bzl csv tsv properties ipynb rmd gradle groovy cmake";

const NAMES: &str = "makefile dockerfile containerfile go.mod go.sum go.work go.work.sum package.json \
    package-lock.json yarn.lock pnpm-lock.yaml composer.json composer.lock gemfile gemfile.lock podfile podfile.lock \
    cargo.toml cargo.lock pipfile pipfile.lock requirements.txt setup.py pyproject.toml poetry.lock build.gradle \
    settings.gradle pom.xml build.xml readme readme.md license license.md changelog changelog.md contributing \
    contributing.md authors codeowners procfile jenkinsfile vagrantfile rakefile gruntfile.js gulpfile.js \
    webpack.config.js rollup.config.js vite.config.js jest.config.js vitest.config.js .dockerignore .gitignore \
    .gitattributes .gitmodules .editorconfig .eslintrc .prettierrc .pylintrc .bashrc .bash_profile .bash_login \
    .bash_logout .profile .zshrc .zprofile .zshenv .zlogin .zlogout .kshrc .cshrc .tcshrc .xonshrc .shrc .aliases \
    .functions .exports .direnvrc .vimrc .gvimrc";

/// A file on a computer Wave is connected to, dragged onto the panel.
#[derive(Debug, Clone)]
pub struct RemoteFile {
    /// As `wavesrv` names files, `wsh://<connection>/<path>`.
    pub uri: String,
    pub name: String,
    pub is_directory: bool,
}

/// A file waiting to be sent.
#[derive(Clone)]
pub struct Attachment {
    pub name: SharedString,
    pub mime: String,
    data: Arc<[u8]>,
    /// A small picture of it, as a WebP file.
    preview: Option<Arc<Image>>,
}

impl Attachment {
    /// Makes a picture small enough and draws its preview. Takes a while for a
    /// large one, so not for the interface's thread.
    pub fn new(name: String, mime: String, data: Vec<u8>) -> Self {
        let plain =
            |name: String, mime, data: Vec<u8>, preview| Self { name: name.into(), mime, data: data.into(), preview };
        let picture = is_picture(&mime).then(|| decode(&data)).flatten();
        let Some(picture) = picture else { return plain(name, mime, data, None) };
        let preview = Some(Arc::new(Image::from_bytes(ImageFormat::Webp, preview(&picture))));
        let smaller = encode(&fit(picture));
        if smaller.is_empty() || smaller.len() >= data.len() {
            return plain(name, mime, data, preview);
        }
        let name = match name.rfind('.') {
            Some(dot) if dot + 1 < name.len() => format!("{}.webp", &name[..dot]),
            _ => name,
        };
        plain(name, "image/webp".into(), smaller, preview)
    }

    pub fn size(&self) -> u64 {
        self.data.len() as u64
    }

    pub fn preview(&self) -> Option<Arc<Image>> {
        self.preview.clone()
    }

    fn preview_url(&self) -> Option<String> {
        self.preview.as_ref().map(|image| data_url("image/webp", &image.bytes))
    }

    /// For the model. The content as text is megabytes, so not for the
    /// interface's thread.
    pub fn part(&self) -> ChatPart {
        let mime = sent_type(&self.mime).to_string();
        let url = data_url(&mime, &self.data);
        ChatPart::File { name: self.name.to_string(), mime, url, size: self.size(), preview: self.preview_url() }
    }

    /// For the conversation on the screen.
    pub fn sent(&self) -> SentFile {
        SentFile {
            name: self.name.to_string(),
            size: self.size(),
            mime: sent_type(&self.mime).to_string(),
            preview: self.preview_url().unwrap_or_default(),
        }
    }
}

/// Reads files for a message, up to the first that is too large. Waits for the
/// disk, so not for the interface's thread. Also says what was left out.
pub fn read(paths: &[PathBuf]) -> (Vec<Attachment>, Option<String>) {
    let mut files = Vec::new();
    let mut rejected = Vec::new();
    for path in paths {
        let (name, mime) = (file_name(path), mime_of(path));
        if path.is_dir() || !is_accepted(&name, mime) {
            rejected.push(name);
            continue;
        }
        let read = std::fs::metadata(path).map(|metadata| too_large(&name, metadata.len(), mime));
        let content = match read {
            Ok(Some(problem)) => return (files, Some(problem)),
            Ok(None) => std::fs::read(path),
            Err(error) => Err(error),
        };
        match content {
            Ok(content) => files.push(Attachment::new(name, mime.to_string(), content)),
            Err(error) => return (files, Some(format!("Failed to read file: {name} ({error})"))),
        }
    }
    let count = rejected.len();
    let problem = (count > 0).then(|| {
        let plural = if count > 1 { "s" } else { "" };
        format!("{count} file{plural} rejected (unsupported type): {}. {SUPPORTED}", rejected.join(", "))
    });
    (files, problem)
}

/// Why a file on another computer cannot be sent.
pub fn refusal(name: &str, size: u64, mime: &str) -> Option<String> {
    too_large(name, size, mime)
        .or_else(|| (!is_accepted(name, mime)).then(|| format!("File type not supported: {name}. {SUPPORTED}")))
}

/// The picture in a `data:` URL, as messages in the store have their previews.
pub fn picture(url: &str) -> Option<Arc<Image>> {
    let (mime, content) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let content = BASE64_STANDARD.decode(content).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::from_mime_type(mime)?, content)))
}

pub fn icon(name: &str, mime: &str) -> &'static str {
    if mime == "directory" {
        return "folder";
    }
    if mime.starts_with("image/") {
        return "image";
    }
    if mime == "application/pdf" {
        return "file-pdf";
    }
    match extension(name).as_str() {
        "js" | "jsx" | "ts" | "tsx" | "go" | "py" | "java" | "c" | "cpp" | "h" | "hpp" | "html" | "css" | "scss"
        | "sass" | "json" | "xml" | "yaml" | "yml" => "file-code",
        "md" | "txt" => "file-text",
        _ => "file",
    }
}

/// With one decimal at most: `1.5 KB`.
/// The end of a path; `wsh ai` names files with all of it.
pub fn short_name(name: &str) -> &str {
    name.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(name)
}

pub fn format_size(bytes: u64) -> String {
    let (mut size, mut unit) = (bytes as f64, "B");
    for larger in ["KB", "MB", "GB"] {
        if size < 1024.0 {
            break;
        }
        (size, unit) = (size / 1024.0, larger);
    }
    let size = format!("{size:.1}");
    format!("{} {unit}", size.strip_suffix(".0").unwrap_or(&size))
}

fn data_url(mime: &str, data: &[u8]) -> String {
    format!("data:{mime};base64,{}", BASE64_STANDARD.encode(data))
}

/// The models know pictures, PDF and text.
fn sent_type(mime: &str) -> &str {
    if mime.starts_with("image/") || mime == "application/pdf" { mime } else { "text/plain" }
}

fn is_picture(mime: &str) -> bool {
    mime.starts_with("image/") && mime != "image/svg+xml"
}

fn is_accepted(name: &str, mime: &str) -> bool {
    let listed = |list: &str, word: &str| list.split_whitespace().any(|entry| entry == word);
    TYPES.contains(&mime) || listed(EXTENSIONS, &extension(name)) || listed(NAMES, &name.to_lowercase())
}

fn too_large(name: &str, size: u64, mime: &str) -> Option<String> {
    let (limit, kind) = match mime {
        mime if mime.starts_with("image/") => (IMAGE_LIMIT, "Image"),
        "application/pdf" => (PDF_LIMIT, "PDF"),
        _ => (TEXT_LIMIT, "Text file"),
    };
    let (is, may) = (format_size(size), format_size(limit));
    (size > limit).then(|| format!("{kind} \"{name}\" is too large ({is}). Maximum size is {may}."))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Of `Makefile` the whole name, as for a browser.
fn extension(name: &str) -> String {
    name.rsplit('.').next().unwrap_or_default().to_lowercase()
}

/// Only for the types that are not text; those are known by their ending.
fn mime_of(path: &Path) -> &'static str {
    match extension(&file_name(path)).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => "",
    }
}

fn decode(data: &[u8]) -> Option<DynamicImage> {
    let mut decoder = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?.into_decoder().ok()?;
    // Cameras store pictures as the sensor sees them.
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    Some(picture)
}

fn fit(picture: DynamicImage) -> DynamicImage {
    if picture.width().max(picture.height()) <= LONGEST_EDGE {
        return picture;
    }
    picture.resize(LONGEST_EDGE, LONGEST_EDGE, FilterType::CatmullRom)
}

fn preview(picture: &DynamicImage) -> Vec<u8> {
    let scale = f64::from(PREVIEW_EDGE) / f64::from(picture.width().max(picture.height()).max(1));
    let scaled = |edge: u32| ((f64::from(edge) * scale).round() as u32).max(1);
    encode(&picture.thumbnail_exact(scaled(picture.width()), scaled(picture.height())))
}

/// As a WebP file; empty when that fails.
fn encode(picture: &DynamicImage) -> Vec<u8> {
    let pixels = picture.to_rgba8();
    let encoder = webp::Encoder::from_rgba(&pixels, pixels.width(), pixels.height());
    encoder.encode_simple(false, QUALITY).map(|file| file.to_vec()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use image::{ImageFormat, Rgba, RgbaImage};
    use wave_backend::ChatPart;

    use super::*;

    /// Noise, which does not get smaller by itself.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut seed = 1_u32;
        let picture = RgbaImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_be_bytes();
            Rgba([r, g, b, 255])
        });
        let mut file = Cursor::new(Vec::new());
        picture.write_to(&mut file, ImageFormat::Png).unwrap();
        file.into_inner()
    }

    fn size_of(file: &[u8]) -> (u32, u32) {
        let picture = image::load_from_memory(file).unwrap();
        (picture.width(), picture.height())
    }

    #[test]
    fn files_are_taken_by_type_ending_or_name() {
        for name in ["a.rs", "A.TXT", "Makefile", ".gitignore", "photo.JPG", "paper.pdf", "logo.svg", "Cargo.lock"] {
            assert!(is_accepted(name, mime_of(Path::new(name))), "{name}");
        }
        for name in ["movie.mp4", "archive.zip", "program", "photo.tiff"] {
            assert!(!is_accepted(name, mime_of(Path::new(name))), "{name}");
        }
    }

    #[test]
    fn a_path_is_shown_by_its_end() {
        assert_eq!(short_name("notes.txt"), "notes.txt");
        assert_eq!(short_name("/home/a/notes.txt"), "notes.txt");
        assert_eq!(short_name("C:\\a\\notes.txt"), "notes.txt");
        assert_eq!(short_name("/home/a/"), "a");
        assert_eq!(short_name("/"), "/");
    }

    #[test]
    fn sizes_read_as_wave_writes_them() {
        let sizes = [(0, "0 B"), (1023, "1023 B"), (1024, "1 KB"), (1536, "1.5 KB"), (5 * KB * KB, "5 MB")];
        for (bytes, text) in sizes {
            assert_eq!(format_size(bytes), text);
        }
        let problem = too_large("a.txt", TEXT_LIMIT + 512, "").unwrap();
        assert_eq!(problem, "Text file \"a.txt\" is too large (200.5 KB). Maximum size is 200 KB.");
        assert_eq!(too_large("a.pdf", PDF_LIMIT, "application/pdf"), None);
        assert!(too_large("a.png", IMAGE_LIMIT + 1, "image/png").unwrap().starts_with("Image"));
    }

    #[test]
    fn large_pictures_shrink_and_have_a_preview() {
        let file = Attachment::new("wide.shot.png".into(), "image/png".into(), png(4200, 40));
        assert_eq!((file.name.as_ref(), file.mime.as_str()), ("wide.shot.webp", "image/webp"));
        assert_eq!(size_of(&file.data), (4096, 39));
        assert_eq!(size_of(&file.preview().unwrap().bytes), (128, 1));

        let sent = file.sent();
        assert_eq!(picture(&sent.preview).unwrap().bytes, file.preview().unwrap().bytes);
        let ChatPart::File { url, mime, size, .. } = file.part() else { panic!("a file") };
        assert!(url.starts_with("data:image/webp;base64,"));
        assert_eq!((mime.as_str(), size), ("image/webp", file.size()));
    }

    #[test]
    fn a_picture_that_cannot_shrink_stays_as_it_is() {
        // One pixel: the PNG is smaller than anything WebP could make of it.
        let tiny = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0\x3a\x7e\x9b\x55"[..],
            &b"\0\0\0\nIDATx\x9cc\0\0\0\x02\0\x01\x48\xaf\xa4\x71\0\0\0\0IEND\xaeB`\x82"[..],
        ]
        .concat();
        let file = Attachment::new("dot.png".into(), "image/png".into(), tiny.clone());
        assert!(file.data.len() <= tiny.len());
        let broken = Attachment::new("broken.png".into(), "image/png".into(), b"no picture".to_vec());
        assert_eq!((broken.name.as_ref(), broken.preview().is_none()), ("broken.png", true));
    }

    #[test]
    fn everything_but_pictures_and_pdf_is_sent_as_text() {
        let file = Attachment::new("main.rs".into(), String::new(), b"fn main() {}".to_vec());
        let ChatPart::File { url, mime, .. } = file.part() else { panic!("a file") };
        assert_eq!((mime.as_str(), url.as_str()), ("text/plain", "data:text/plain;base64,Zm4gbWFpbigpIHt9"));
    }

    #[test]
    fn a_drop_says_what_it_left_out() {
        let directory = std::env::temp_dir().join(format!("wave-files-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(directory.join("folder")).unwrap();
        let path = |name: &str| directory.join(name);
        fs::write(path("a.txt"), "a").unwrap();
        fs::write(path("b.zip"), "b").unwrap();
        fs::write(path("c.txt"), vec![b'c'; TEXT_LIMIT as usize + 1]).unwrap();

        let (files, problem) = read(&[path("a.txt"), path("b.zip"), path("folder")]);
        assert_eq!(files.len(), 1);
        let expected = format!("2 files rejected (unsupported type): b.zip, folder. {SUPPORTED}");
        assert_eq!(problem, Some(expected));

        let (files, problem) = read(&[path("a.txt"), path("c.txt"), path("a.txt")]);
        assert_eq!(files.len(), 1);
        assert!(problem.unwrap().contains("\"c.txt\" is too large"));

        let (_, problem) = read(&[path("gone.txt")]);
        assert!(problem.unwrap().starts_with("Failed to read file: gone.txt"));
        fs::remove_dir_all(directory).unwrap();
    }
}
