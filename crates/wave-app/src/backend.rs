//! `wavesrv` for a window: one thread starts it and then does everything that
//! changes its store, one thing after another, so that a layout is never
//! stored before the blocks it names.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::channel::oneshot;
use wave_backend::rpc::{Block, CommandSetMetaData, LayoutState, Tab};
use wave_backend::{Client, Meta, ORef, Server, ServerOptions};

use crate::layout::{Layout, PaneId};

const APP: &str = "waveterm-next";

/// The name of a block that may not exist yet.
#[derive(Clone, Default)]
pub struct BlockName(Arc<OnceLock<Result<String, String>>>);

impl BlockName {
    pub fn known(name: &str) -> Self {
        Self(Arc::new(Ok(name.to_string()).into()))
    }

    /// Waits until the block is made; not for the interface's thread.
    pub fn wait(&self) -> Result<String, String> {
        self.0.wait().clone()
    }

    fn get(&self) -> Option<String> {
        self.0.get()?.clone().ok()
    }
}

/// What a window shows.
pub struct Contents {
    pub client: Client,
    pub tab: Tab,
    pub layout: LayoutState,
    pub blocks: Vec<Block>,
}

enum Job {
    Create(BlockName, Meta),
    Delete(BlockName),
    SetMeta(BlockName, Meta),
    SetLayout(Arrangement),
}

pub struct Arrangement {
    pub layout: Layout,
    pub active: PaneId,
    pub blocks: Vec<(PaneId, BlockName)>,
}

/// Dropping it finishes what is left to store and ends `wavesrv`, which takes
/// about half a second.
pub struct Backend {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    /// The contents come when `wavesrv` runs.
    pub fn start() -> (Self, oneshot::Receiver<Result<Contents>>) {
        let (jobs, queue) = channel();
        let (sender, contents) = oneshot::channel();
        let body = move || {
            // Kept to the end of the thread, because dropping it ends it.
            let _server = match open() {
                Ok((server, opened)) => {
                    let (client, tab, layout) = (opened.client.clone(), opened.tab.oid.clone(), opened.layout.clone());
                    let _ = sender.send(Ok(opened));
                    Store { client, tab, layout }.work(&queue);
                    server
                }
                Err(error) => {
                    let _ = sender.send(Err(error));
                    return;
                }
            };
        };
        let thread = thread::Builder::new().name("backend".into()).spawn(body).expect("a thread for the backend");
        (Self { jobs: Some(jobs), thread: Some(thread) }, contents)
    }

    pub fn create(&self, meta: Meta) -> BlockName {
        let name = BlockName::default();
        self.send(Job::Create(name.clone(), meta));
        name
    }

    pub fn delete(&self, block: BlockName) {
        self.send(Job::Delete(block));
    }

    pub fn set_meta(&self, block: BlockName, meta: Meta) {
        self.send(Job::SetMeta(block, meta));
    }

    pub fn set_layout(&self, arrangement: Arrangement) {
        self.send(Job::SetLayout(arrangement));
    }

    fn send(&self, job: Job) {
        // Nobody receives when wavesrv did not start, which the window says.
        if let Some(Err(error)) = self.jobs.as_ref().map(|jobs| jobs.send(job))
            && let Job::Create(name, _) = error.0
        {
            let _ = name.0.set(Err("wavesrv does not run".into()));
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Store {
    client: Client,
    tab: String,
    layout: LayoutState,
}

impl Store {
    /// Until the window is gone. Of several layouts in a row only the last is
    /// stored.
    fn work(mut self, queue: &Receiver<Job>) {
        let mut newest = None;
        loop {
            let job = match queue.try_recv() {
                Ok(job) => job,
                Err(state) => {
                    if let Some(arrangement) = newest.take() {
                        self.set_layout(&arrangement);
                    }
                    if state == TryRecvError::Disconnected {
                        return;
                    }
                    let Ok(job) = queue.recv() else { return };
                    job
                }
            };
            match job {
                Job::SetLayout(arrangement) => newest = Some(arrangement),
                Job::Create(name, meta) => {
                    let made = self.client.create_block(&self.tab, &meta);
                    let _ = name.0.set(made.map_err(|error| error.to_string()));
                }
                Job::Delete(name) => {
                    if let Some(block) = name.get() {
                        report("delete a block", self.client.delete_block(&block));
                    }
                }
                Job::SetMeta(name, meta) => {
                    if let Some(block) = name.get() {
                        let data = CommandSetMetaData { oref: ORef::new("block", &block), meta };
                        report("describe a block", self.client.rpc().set_meta(&data));
                    }
                }
            }
        }
    }

    fn set_layout(&mut self, arrangement: &Arrangement) {
        let block = |pane| arrangement.blocks.iter().find(|(id, _)| *id == pane).and_then(|(_, name)| name.get());
        self.layout.root_node = arrangement.layout.to_wave(block);
        self.layout.focused_node_id = block(arrangement.active).unwrap_or_default();
        self.layout.magnified_node_id.clear();
        // Wave's interface computes it from the tree.
        self.layout.leaf_order = None;
        // What `wavesrv` asked for before is in the tree by now.
        self.layout.pending_backend_actions = None;
        report("store the layout", self.client.set_layout(&self.layout));
    }
}

fn report(what: &str, result: Result<(), wave_backend::RpcError>) {
    if let Err(error) = result {
        tracing::warn!(%error, "could not {what}");
    }
}

fn open() -> Result<(Server, Contents)> {
    let server =
        Server::start(&ServerOptions { program: program()?, data: data_directory()?, config: config_directory()? })?;
    let client = server.connect(&format!("tab:{APP}"))?;
    let tab = client.current_tab()?;
    let layout = client.layout(&tab)?;
    let mut blocks = Vec::new();
    for block in &tab.block_ids {
        match client.block(block) {
            Ok(block) => blocks.push(block),
            Err(error) => tracing::warn!(%error, "a block of the tab is left out"),
        }
    }
    Ok((server, Contents { client, tab, layout, blocks }))
}

/// `WAVESRV`, or the one that comes with the app.
fn program() -> Result<PathBuf> {
    if let Some(program) = std::env::var_os("WAVESRV") {
        return Ok(program.into());
    }
    let architecture = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let name = format!("wavesrv.{architecture}{}", std::env::consts::EXE_SUFFIX);
    let own = std::env::current_exe().context("where is this app?")?;
    let program = own.parent().unwrap_or(Path::new(".")).join("bin").join(name);
    if !program.is_file() {
        bail!("wavesrv is not at {}, and WAVESRV does not say where it is", program.display());
    }
    Ok(program)
}

/// Not Wave's own directory: two programs cannot share one, and Wave may run.
fn data_directory() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = home()?.join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let base = directory("LOCALAPPDATA").map_or_else(|| Ok(home()?.join("AppData/Local")), Ok::<_, anyhow::Error>)?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = directory("XDG_DATA_HOME").map_or_else(|| Ok(home()?.join(".local/share")), Ok::<_, anyhow::Error>)?;
    Ok(base.join(APP))
}

fn config_directory() -> Result<PathBuf> {
    let base = directory("XDG_CONFIG_HOME").map_or_else(|| Ok(home()?.join(".config")), Ok::<_, anyhow::Error>)?;
    Ok(base.join(APP))
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| anyhow!("this user has no home directory"))
}

/// Of a variable that means something only when it is an absolute path.
fn directory(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute())
}
