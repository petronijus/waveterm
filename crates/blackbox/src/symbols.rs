//! Names for the places in a program. They come from the program itself, from
//! symbols that were split from it when it was packaged, and for Apple's
//! libraries from the cache that all of them are in.
//!
//! Nothing is loaded before a stack leads there: a program has hundreds of
//! libraries, and a stack goes through ten.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use minidump::{MinidumpModuleList, MinidumpSystemInfo, Module};
use minidump_unwind::debuginfo::DebugInfoSymbolProvider;
use minidump_unwind::{FileError, FileKind, FillSymbolError, FrameSymbolizer, FrameWalker, SymbolProvider};
use tokio::sync::Mutex;
#[cfg(target_os = "macos")]
use wholesym::debugid::DebugId;
use wholesym::{LookupAddress, SymbolManager, SymbolManagerConfig, SymbolMap};

pub(crate) struct Symbols {
    unwinder: DebugInfoSymbolProvider,
    maps: Mutex<Maps>,
}

struct Maps {
    manager: SymbolManager,
    /// The folder with split symbols, until somebody looks into it.
    folder: Option<PathBuf>,
    split: Vec<SymbolMap>,
    #[cfg(target_os = "macos")]
    cache: Option<crate::apple::Cache>,
    /// By the address of the module.
    loaded: HashMap<u64, Option<SymbolMap>>,
}

impl Symbols {
    pub async fn new(system: &MinidumpSystemInfo, modules: &MinidumpModuleList, folder: &Path) -> Self {
        let maps = Maps {
            manager: SymbolManager::with_config(SymbolManagerConfig::default()),
            folder: Some(folder.to_owned()),
            split: Vec::new(),
            #[cfg(target_os = "macos")]
            cache: None,
            loaded: HashMap::new(),
        };
        Self {
            unwinder: DebugInfoSymbolProvider::builder().symbols(false).build(system, modules).await,
            maps: Mutex::new(maps),
        }
    }
}

impl Maps {
    async fn load(&mut self, module: &(dyn Module + Sync)) -> Option<SymbolMap> {
        let path = module.code_file().into_owned();
        let id = module.debug_identifier();
        #[cfg(target_os = "macos")]
        if ["/usr/lib/", "/System/"].iter().any(|start| path.starts_with(start)) {
            return self.of_apple(&path, id?).await.map_err(|error| eprintln!("{error:#}")).ok();
        }
        if let Some(folder) = self.folder.take() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match load(&self.manager, &entry.path()).await {
                    Ok(map) => self.split.push(map),
                    Err(error) => eprintln!("{error:#}"),
                }
            }
        }
        if let Some(at) = self.split.iter().position(|map| Some(map.debug_id()) == id) {
            return Some(self.split.swap_remove(at));
        }
        let map = load(&self.manager, Path::new(&path)).await.map_err(|error| eprintln!("{error:#}")).ok()?;
        // An update may have replaced the file while the program ran. Names
        // from another version would be wrong ones.
        (id.is_none() || id == Some(map.debug_id())).then_some(map)
    }

    #[cfg(target_os = "macos")]
    async fn of_apple(&mut self, path: &str, id: DebugId) -> Result<SymbolMap> {
        let cache = match &mut self.cache {
            Some(cache) => cache,
            none => none.insert(crate::apple::Cache::open()?),
        };
        let info = wholesym::LibraryInfo { debug_id: Some(id), ..Default::default() };
        self.manager.add_known_library_symbols(info, cache.library(path, id)?);
        Ok(self.manager.load_symbol_map(file_name(path), id).await?)
    }
}

#[async_trait]
impl SymbolProvider for Symbols {
    async fn fill_symbol(
        &self,
        module: &(dyn Module + Sync),
        frame: &mut (dyn FrameSymbolizer + Send),
    ) -> Result<(), FillSymbolError> {
        let base = module.base_address();
        let mut maps = self.maps.lock().await;
        if !maps.loaded.contains_key(&base) {
            let map = maps.load(module).await;
            maps.loaded.insert(base, map);
        }
        let map = maps.loaded.get(&base).and_then(Option::as_ref).ok_or(FillSymbolError {})?;
        let Ok(offset) = u32::try_from(frame.get_instruction() - base) else { return Ok(()) };
        let Some(found) = map.lookup(LookupAddress::Relative(offset)).await else { return Ok(()) };
        let start = base + u64::from(found.symbol.address);
        // So it calls a function whose name is not known.
        let is_named = found.symbol.name != format!("fun_{:x}", found.symbol.address);
        frame.set_function(if is_named { &found.symbol.name } else { "" }, start, 0);
        // The last one is the function itself, the others were built into it.
        let mut frames = found.frames.unwrap_or_default().into_iter().rev();
        if let Some(file) = frames.next().and_then(|outer| Some((outer.file_path?, outer.line_number))) {
            frame.set_source_file(file.0.raw_path(), file.1.unwrap_or(0), start);
        }
        for inner in frames {
            let file = inner.file_path.as_ref().map(|path| path.raw_path());
            frame.add_inline_frame(inner.function.as_deref().unwrap_or_default(), file, inner.line_number);
        }
        Ok(())
    }

    async fn walk_frame(&self, module: &(dyn Module + Sync), walker: &mut (dyn FrameWalker + Send)) -> Option<()> {
        self.unwinder.walk_frame(module, walker).await
    }

    async fn get_file_path(&self, module: &(dyn Module + Sync), kind: FileKind) -> Result<PathBuf, FileError> {
        self.unwinder.get_file_path(module, kind).await
    }
}

/// The symbols in a program or library, a `.debug` or `.pdb` file, or a `.dSYM`
/// folder.
pub(crate) async fn load(manager: &SymbolManager, path: &Path) -> Result<SymbolMap> {
    let map = manager.load_symbol_map_for_binary_at_path(&file(path)?, None).await;
    map.with_context(|| format!("no symbols in {}", path.display()))
}

pub(crate) fn file(path: &Path) -> Result<PathBuf> {
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    let inner = path.join("Contents/Resources/DWARF");
    let Some(only) = std::fs::read_dir(&inner).ok().and_then(|mut files| files.next()).and_then(Result::ok) else {
        bail!("{} is a folder without {}", path.display(), inner.display());
    };
    Ok(only.path())
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
