//! Which view a file gets, by what `wavesrv` says about it.

use wave_backend::rpc::FileInfo;

use super::language::register_style_sheets;
use crate::files::clean_mime_type;
use crate::views::config::json::Dialect;

const MAX_SIZE: i64 = 10 * 1024 * 1024;
const MAX_TABLE_SIZE: i64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    Markdown,
    Table,
    Text,
    Image,
    /// Shown by a web view, which has what plays and pages them.
    Pdf,
    Video,
    Audio,
}

impl Kind {
    /// What the header's button changes to an editor and back.
    pub fn has_preview(info: &FileInfo) -> bool {
        let mime_type = clean_mime_type(&info.mime_type);
        !info.not_found && (is_markdown(mime_type) || mime_type == "text/csv")
    }

    /// Or why the file cannot be shown.
    pub fn of(info: &FileInfo, edit: bool) -> Result<Self, String> {
        // Saving makes the file.
        if info.not_found {
            return Ok(Self::Text);
        }
        let mime_type = clean_mime_type(&info.mime_type);
        match mime_type {
            "" => return Err(format!("Unable to determine mimetype for: {}", info.path)),
            "directory" => return Ok(Self::Directory),
            "application/pdf" => return Ok(Self::Pdf),
            _ if mime_type.starts_with("video/") => return Ok(Self::Video),
            _ if mime_type.starts_with("audio/") => return Ok(Self::Audio),
            _ if mime_type.starts_with("image/") => return Ok(Self::Image),
            _ if info.size > MAX_SIZE => return Err("File Too Large to Preview (10 MB Max)".into()),
            "text/csv" if info.size > MAX_TABLE_SIZE => {
                return Err("CSV File Too Large to Preview (1 MB Max)".into());
            }
            _ => {}
        }
        match mime_type {
            "text/csv" if !edit => Ok(Self::Table),
            _ if is_markdown(mime_type) && !edit => Ok(Self::Markdown),
            _ if is_text(mime_type) || info.size == 0 => Ok(Self::Text),
            _ => Err(format!("Preview ({mime_type})")),
        }
    }
}

/// The header's icon.
pub fn icon(mime_type: &str) -> &'static str {
    let mime_type = clean_mime_type(mime_type);
    match mime_type {
        "directory" => "folder-open",
        "application/pdf" => "file-pdf",
        "text/csv" => "file-csv",
        _ if mime_type.starts_with("image/") => "image",
        _ if mime_type.starts_with("video/") => "film",
        _ if mime_type.starts_with("audio/") => "headphones",
        _ if is_markdown(mime_type) => "file-lines",
        _ if mime_type.starts_with("text/") || mime_type == "application/sql" || is_data(mime_type) => "file-code",
        _ => "file",
    }
}

fn is_markdown(mime_type: &str) -> bool {
    matches!(mime_type, "text/markdown" | "text/mdx")
}

fn is_data(mime_type: &str) -> bool {
    mime_type.starts_with("application/") && ["json", "yaml", "toml"].iter().any(|name| mime_type.contains(name))
}

fn is_text(mime_type: &str) -> bool {
    const TEXT: [&str; 18] = [
        "application/sql",
        "application/x-php",
        "application/x-pem-file",
        "application/x-httpd-php",
        "application/liquid",
        "application/graphql",
        "application/javascript",
        "application/typescript",
        "application/x-javascript",
        "application/x-typescript",
        "application/dart",
        "application/vnd.dart",
        "application/x-ruby",
        "application/wasm",
        "application/x-latex",
        "application/x-sh",
        "application/x-python",
        "application/x-awk",
    ];
    mime_type.starts_with("text/") || TEXT.contains(&mime_type) || is_data(mime_type) || mime_type.contains("xml")
}

/// The language of the editor's colours, as GPUI Kit names it: by the names
/// shells give their files, else by the extension or the mimetype.
pub fn language(path: &str, mime_type: &str) -> &'static str {
    register_style_sheets();
    let name = crate::files::base_name(path).to_ascii_lowercase();
    match name.as_str() {
        ".bashrc" | ".bash_profile" | ".bash_login" | ".bash_logout" | ".profile" | ".zshrc" | ".zprofile"
        | ".zshenv" | ".zlogin" | ".zlogout" | ".kshrc" | ".cshrc" | ".tcshrc" | ".shrc" | ".aliases"
        | ".functions" | ".exports" | ".direnvrc" | ".envrc" | ".vimrc" | ".gvimrc" => {
            return "bash";
        }
        ".xonshrc" => return "python",
        "makefile" | "gnumakefile" | "justfile" => return "make",
        "cmakelists.txt" => return "cmake",
        "gemfile" | "rakefile" | "podfile" => return "ruby",
        "cargo.lock" | "poetry.lock" | "uv.lock" => return "toml",
        "composer.lock" | "flake.lock" | ".babelrc" | ".bowerrc" | ".eslintrc" | ".jscsrc" | ".jshintrc" | ".swcrc" => {
            return "json";
        }
        _ => {}
    }
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match extension {
        "sh" | "bash" | "zsh" | "ksh" | "fish" => "bash",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" => "cpp",
        "cs" => "csharp",
        "cmake" => "cmake",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "diff" | "patch" => "diff",
        "astro" => "astro",
        "ejs" => "ejs",
        "erb" => "erb",
        "ex" | "exs" => "elixir",
        "go" => "go",
        "graphql" | "gql" => "graphql",
        "html" | "htm" | "xhtml" | "xml" | "svg" | "plist" | "vue" => "html",
        "java" => "java",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "json" | "jsonc" | "json5" | "map" | "code-workspace" | "code-snippets" | "geojson" | "har" | "ipynb"
        | "webmanifest" => "json",
        "kt" | "kts" => "kotlin",
        "lua" => "lua",
        "mk" => "make",
        "md" | "mdx" | "markdown" => "markdown",
        "php" => "php",
        "proto" => "proto",
        "py" | "pyi" | "xsh" => "python",
        "rb" => "ruby",
        "rs" => "rust",
        "scala" | "sc" => "scala",
        "sql" => "sql",
        "svelte" => "svelte",
        "swift" => "swift",
        "toml" => "toml",
        "tsx" => "tsx",
        "ts" | "mts" | "cts" => "typescript",
        "yaml" | "yml" => "yaml",
        "zig" => "zig",
        _ => by_mime_type(clean_mime_type(mime_type)),
    }
}

/// Which JSON the programs read that a file is for.
pub fn json_dialect(path: &str) -> Dialect {
    const WITH_COMMENTS: [&str; 10] = [
        ".babelrc",
        ".eslintrc",
        ".eslintrc.json",
        ".jshintrc",
        ".swcrc",
        "api-extractor.json",
        "deno.json",
        "devcontainer.json",
        "tslint.json",
        "turbo.json",
    ];
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let of_editor = directory.ends_with("/.vscode") || directory.ends_with("/.zed") || directory == ".vscode";
    let of_typescript = name.ends_with(".json") && (name.starts_with("tsconfig") || name.starts_with("jsconfig"));
    match name.rsplit_once('.').map_or("", |(_, extension)| extension) {
        "json5" => Dialect::Json5,
        "jsonc" | "code-workspace" | "code-snippets" => Dialect::Comments,
        _ if of_editor || of_typescript || WITH_COMMENTS.contains(&name) => Dialect::Comments,
        _ => Dialect::Strict,
    }
}

fn by_mime_type(mime_type: &str) -> &'static str {
    const NAMES: &[(&str, &str)] = &[
        ("json", "json"),
        ("yaml", "yaml"),
        ("toml", "toml"),
        ("javascript", "javascript"),
        ("typescript", "typescript"),
        ("golang", "go"),
        ("python", "python"),
        ("rust", "rust"),
        ("ruby", "ruby"),
        ("php", "php"),
        ("sql", "sql"),
        ("x-sh", "bash"),
        ("shell", "bash"),
        ("scss", "scss"),
        ("less", "less"),
        ("css", "css"),
        ("html", "html"),
        ("xml", "html"),
        ("markdown", "markdown"),
    ];
    NAMES.iter().find(|(part, _)| mime_type.contains(part)).map_or("text", |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::FileInfo;

    use super::{Kind, icon, json_dialect, language};
    use crate::views::config::json::Dialect;

    fn info(mime_type: &str, size: i64) -> FileInfo {
        FileInfo { path: "/x".into(), mime_type: mime_type.into(), size, ..Default::default() }
    }

    #[test]
    fn files_get_the_view_for_their_type() {
        for (mime_type, edit, kind) in [
            ("directory", false, Kind::Directory),
            ("text/markdown; charset=utf-8", false, Kind::Markdown),
            ("text/markdown", true, Kind::Text),
            ("text/csv", false, Kind::Table),
            ("text/csv", true, Kind::Text),
            ("application/ld+json", false, Kind::Text),
            ("application/x-sh", false, Kind::Text),
            ("image/svg+xml", false, Kind::Image),
            ("application/pdf", false, Kind::Pdf),
            ("video/mp4", false, Kind::Video),
        ] {
            assert_eq!(Kind::of(&info(mime_type, 5), edit), Ok(kind), "{mime_type}");
        }
    }

    #[test]
    fn what_cannot_be_shown_says_why() {
        let of = |mime_type: &str, size: i64| Kind::of(&info(mime_type, size), false);
        assert_eq!(of("application/zip", 5), Err("Preview (application/zip)".into()));
        assert_eq!(of("application/zip", 0), Ok(Kind::Text));
        assert_eq!(of("text/plain", 11 << 20), Err("File Too Large to Preview (10 MB Max)".into()));
        assert_eq!(of("text/csv", 2 << 20), Err("CSV File Too Large to Preview (1 MB Max)".into()));
        assert_eq!(of("video/mp4", 1 << 40), Ok(Kind::Video));
        assert!(of("", 5).is_err());
        let missing = FileInfo { not_found: true, ..info("text/markdown", 0) };
        assert_eq!(Kind::of(&missing, false), Ok(Kind::Text));
        assert!(!Kind::has_preview(&missing));
    }

    #[test]
    fn json_is_read_as_its_program_does() {
        for (path, dialect) in [
            ("/a/package.json", Dialect::Strict),
            ("/a/main.js.map", Dialect::Strict),
            ("/a/b.jsonc", Dialect::Comments),
            ("/a/tsconfig.build.json", Dialect::Comments),
            ("C:\\a\\.vscode\\settings.json", Dialect::Comments),
            ("~/.eslintrc", Dialect::Comments),
            ("/a/b.json5", Dialect::Json5),
        ] {
            assert_eq!(json_dialect(path), dialect, "{path}");
        }
    }

    #[test]
    fn icons_and_languages() {
        assert_eq!(icon("text/x-python"), "file-code");
        assert_eq!(icon("application/octet-stream"), "file");
        for (path, mime_type, name) in [
            ("~/.zshrc", "text/plain", "bash"),
            ("/a/Makefile", "", "make"),
            ("/a/b.TSX", "", "tsx"),
            ("/a/b.scss", "text/css", "scss"),
            ("/a/noext", "application/json", "json"),
            ("/a/notes.txt", "text/plain", "text"),
        ] {
            assert_eq!(language(path, mime_type), name, "{path}");
        }
    }
}
