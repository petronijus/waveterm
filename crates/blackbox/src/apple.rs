//! Names of the functions in Apple's libraries. macOS has no files of them,
//! only one cache with all of them in some eighty parts. `wholesym` can read it
//! too, but looks for parts with names of older systems (the next version of it
//! takes them from the cache, as this does).

use std::borrow::Cow;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use memmap2::Mmap;
use object::read::macho::DyldCache;
use object::{Endianness, Object as _, ObjectSymbol as _};
use wholesym::debugid::DebugId;
use wholesym::samply_symbols::{SymbolMapTrait, demangle_any};
use wholesym::{LookupAddress, SymbolInfo, SyncAddressInfo};

const KINDS: &[&str] = if cfg!(target_arch = "aarch64") { &["arm64e"] } else { &["x86_64h", "x86_64"] };
const FOLDERS: [&str; 2] = ["/System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld", "/System/Library/dyld"];

/// The parts of the cache, the first one has the list of libraries.
pub(crate) struct Cache(Vec<Mmap>);

impl Cache {
    pub fn open() -> Result<Self> {
        let paths = |folder| KINDS.iter().map(move |kind| Path::new(folder).join(format!("dyld_shared_cache_{kind}")));
        let path = FOLDERS.into_iter().flat_map(paths).find(|path| path.exists());
        let path = path.context("no cache of Apple's libraries")?;
        let first = map(&path)?;
        let mut parts = Vec::new();
        for suffix in DyldCache::<Endianness>::subcache_suffixes(&*first)? {
            let mut path = path.clone().into_os_string();
            path.push(suffix);
            parts.push(map(&PathBuf::from(path))?);
        }
        parts.insert(0, first);
        Ok(Self(parts))
    }

    /// What is in one library, when it is still the one that the program had.
    pub fn library(&self, path: &str, id: DebugId) -> Result<Arc<Library>> {
        let parts: Vec<&[u8]> = self.0.iter().map(|part| &**part).collect();
        let cache = DyldCache::<Endianness>::parse(parts[0], &parts[1..])?;
        let image = cache.images().find(|image| image.path() == Ok(path));
        let image = image.with_context(|| format!("{path} is not in the cache"))?;
        let (base, library) = (image.info().address.get(Endianness::Little), image.parse_object()?);
        anyhow::ensure!(library.mach_uuid()? == Some(id.uuid().into_bytes()), "{path} is another version now");
        let symbols = library.symbols().chain(library.dynamic_symbols()).filter(|symbol| symbol.is_definition());
        let mut names: Vec<(u32, Box<str>)> = symbols
            .filter_map(|symbol| {
                Some((symbol.address().checked_sub(base)?.try_into().ok()?, symbol.name().ok()?.into()))
            })
            .collect();
        names.sort_unstable();
        names.dedup_by_key(|(start, _)| *start);
        Ok(Arc::new(Library { id, names }))
    }
}

fn map(path: &Path) -> Result<Mmap> {
    let file = File::open(path).with_context(|| path.display().to_string())?;
    // SAFETY: the cache is on a volume that is sealed until the next start of
    // the system.
    Ok(unsafe { Mmap::map(&file)? })
}

pub(crate) struct Library {
    id: DebugId,
    names: Vec<(u32, Box<str>)>,
}

impl SymbolMapTrait for Library {
    fn debug_id(&self) -> DebugId {
        self.id
    }

    fn symbol_count(&self) -> usize {
        self.names.len()
    }

    fn iter_symbols(&self) -> Box<dyn Iterator<Item = (u32, Cow<'_, str>)> + '_> {
        Box::new(self.names.iter().map(|(start, name)| (*start, Cow::Borrowed(&**name))))
    }

    fn lookup_sync(&self, address: LookupAddress) -> Option<SyncAddressInfo> {
        let LookupAddress::Relative(address) = address else { return None };
        let after = self.names.partition_point(|(start, _)| *start <= address);
        let (start, name) = self.names.get(after.checked_sub(1)?)?;
        let size = self.names.get(after).map(|(end, _)| end - start);
        let symbol = SymbolInfo { address: *start, size, name: demangle_any(name) };
        Some(SyncAddressInfo { symbol, frames: None })
    }
}
