//! `wavesrv` for the app: one thread starts it and then does everything that
//! changes its store, one thing after another, so that a layout is never
//! stored before the blocks it names.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use futures::channel::oneshot;
use wave_backend::rpc::{Block, CommandSetMetaData, FullConfigType, LayoutState, LeafOrderEntry, Tab};
use wave_backend::{Client, Connector, Meta, ORef, RpcError, Server, ServerEvent, ServerOptions};

use crate::layout::{Layout, PaneId};
use crate::package;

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

    /// None while it is being made, and when that failed.
    pub fn get(&self) -> Option<String> {
        self.0.get()?.clone().ok()
    }
}

/// `wavesrv` runs.
pub struct Started {
    pub client: Client,
    pub connector: Connector,
    pub config: FullConfigType,
    /// What happens to `wavesrv` from now on.
    pub events: UnboundedReceiver<ServerEvent>,
}

/// What a tab shows.
pub struct TabContents {
    pub tab: Tab,
    pub layout: LayoutState,
    pub blocks: Vec<Block>,
}

/// Asks the store, so not for the interface's thread.
pub fn read_tab(client: &Client, tab: &str) -> Result<TabContents, RpcError> {
    let tab: Tab = client.object("tab", tab)?;
    let layout = client.layout(&tab)?;
    let mut blocks = Vec::new();
    for block in &tab.block_ids {
        match client.block(block) {
            Ok(block) => blocks.push(block),
            Err(error) => tracing::warn!(%error, "a block of the tab is left out"),
        }
    }
    Ok(TabContents { tab, layout, blocks })
}

type Act = Box<dyn FnOnce(&Client) + Send>;

enum Job {
    Create { tab: String, name: BlockName, meta: Meta },
    Do(Act),
    SetLayout(Box<Arrangement>),
}

/// The panes of a tab. `state` is what the store had, for its name, version
/// and what this app does not change.
pub struct Arrangement {
    pub state: LayoutState,
    pub layout: Layout,
    pub active: PaneId,
    pub magnified: Option<PaneId>,
    pub blocks: Vec<(PaneId, BlockName)>,
}

/// Dropping it finishes what is left to store and ends `wavesrv`, which takes
/// about half a second.
pub struct Backend {
    jobs: Option<Sender<Job>>,
    /// Known once `wavesrv` runs.
    client: Arc<OnceLock<Client>>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    pub fn start() -> (Self, oneshot::Receiver<Result<Started>>) {
        let (jobs, queue) = channel();
        let (sender, started) = oneshot::channel();
        let client = Arc::new(OnceLock::new());
        let known = Arc::clone(&client);
        let body = move || {
            // The server ends when this thread does.
            let (_server, started) = match open() {
                Ok(open) => open,
                Err(error) => return drop(sender.send(Err(error))),
            };
            let client = started.client.clone();
            let _ = known.set(client.clone());
            if sender.send(Ok(started)).is_ok() {
                work(&client, &queue);
            }
        };
        let thread = thread::Builder::new().name("backend".into()).spawn(body).expect("a thread for the backend");
        (Self { jobs: Some(jobs), client, thread: Some(thread) }, started)
    }

    pub fn create(&self, tab: &str, meta: Meta) -> BlockName {
        let name = BlockName::default();
        self.send(Job::Create { tab: tab.into(), name: name.clone(), meta });
        name
    }

    pub fn delete(&self, block: BlockName) {
        self.run("delete a block", move |client| match block.get() {
            Some(block) => client.delete_block(&block),
            None => Ok(()),
        });
    }

    pub fn set_meta(&self, block: BlockName, meta: Meta) {
        self.run("describe a block", move |client| match block.get() {
            Some(block) => client.rpc().set_meta(&CommandSetMetaData { oref: ORef::new("block", &block), meta }),
            None => Ok(()),
        });
    }

    /// Of several for one tab in a row only the last is stored.
    pub fn set_layout(&self, arrangement: Arrangement) {
        self.send(Job::SetLayout(Box::new(arrangement)));
    }

    /// Anything else that changes the store and must stay in order. `what` is
    /// for the log when it fails.
    pub fn run(&self, what: &'static str, act: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static) {
        self.send(Job::Do(Box::new(move |client| report(what, act(client)))));
    }

    fn send(&self, job: Job) {
        // Nobody receives when wavesrv did not start, which the window says.
        if let Some(Err(error)) = self.jobs.as_ref().map(|jobs| jobs.send(job))
            && let Job::Create { name, .. } = error.0
        {
            let _ = name.0.set(Err("wavesrv does not run".into()));
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        drop(self.jobs.take());
        // A wavesrv that ended may not come back, and quitting cannot wait
        // for it.
        if let Some(client) = self.client.get() {
            client.leave();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Until the app quits.
fn work(client: &Client, queue: &Receiver<Job>) {
    let mut newest: Vec<Arrangement> = Vec::new();
    loop {
        let job = match queue.try_recv() {
            Ok(job) => job,
            Err(state) => {
                for arrangement in newest.drain(..) {
                    client.wait_until_connected();
                    set_layout(client, arrangement);
                }
                if state == TryRecvError::Disconnected {
                    return;
                }
                let Ok(job) = queue.recv() else { return };
                job
            }
        };
        // What the user does while wavesrv is started again is not lost.
        client.wait_until_connected();
        match job {
            Job::SetLayout(arrangement) => {
                newest.retain(|older| older.state.oid != arrangement.state.oid);
                newest.push(*arrangement);
            }
            Job::Create { tab, name, meta } => {
                let made = client.create_block(&tab, &meta);
                let _ = name.0.set(made.map_err(|error| error.to_string()));
            }
            Job::Do(act) => act(client),
        }
    }
}

fn set_layout(client: &Client, arrangement: Arrangement) {
    let Arrangement { mut state, layout, active, magnified, blocks } = arrangement;
    let block = |pane| blocks.iter().find(|(id, _)| *id == pane).and_then(|(_, name)| name.get());
    state.root_node = layout.to_wave(block);
    state.focused_node_id = block(active).unwrap_or_default();
    state.magnified_node_id = magnified.and_then(block).unwrap_or_default();
    // `wsh` finds a block by its number in it.
    let leaves = layout.panes().into_iter().filter_map(block);
    state.leaf_order = Some(leaves.map(|name| LeafOrderEntry { node_id: name.clone(), block_id: name }).collect());
    // What `wavesrv` asked for before is in the tree by now.
    state.pending_backend_actions = None;
    report("store the layout", client.set_layout(&state));
}

fn report(what: &str, result: Result<(), RpcError>) {
    if let Err(error) = result {
        tracing::warn!(%error, "could not {what}");
    }
}

fn open() -> Result<(Server, Started)> {
    let options = ServerOptions { program: program()?, data: data_directory()?, config: config_directory()? };
    let (sender, events) = unbounded();
    let server = Server::start_watched(&options, move |event| {
        let _ = sender.unbounded_send(event);
    })?;
    let client = server.connect("electron")?;
    let config = client.rpc().get_full_config()?;
    let connector = server.connector();
    Ok((server, Started { client, connector, config, events }))
}

/// `WAVESRV`, or the one that comes with the app.
fn program() -> Result<PathBuf> {
    if let Some(program) = std::env::var_os("WAVESRV") {
        return Ok(program.into());
    }
    let architecture = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let name = format!("wavesrv.{architecture}{}", std::env::consts::EXE_SUFFIX);
    let program = package::resources().context("where is this app?")?.join("bin").join(name);
    if !program.is_file() {
        bail!("wavesrv is not at {}, and WAVESRV does not say where it is", program.display());
    }
    Ok(program)
}

/// Wave's own since its first version. The app before this one wrote the same
/// store there, so whoever updates finds the windows and tabs as they were; two
/// programs at once are kept apart by the lock of `wavesrv`.
pub fn data_directory() -> Result<PathBuf> {
    if let Some(home) = old_home() {
        return Ok(home);
    }
    if let Some(chosen) = directory("WAVETERM_DATA_HOME") {
        return Ok(chosen);
    }
    #[cfg(target_os = "macos")]
    let base = home()?.join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let base = directory("LOCALAPPDATA").map_or_else(|| Ok(home()?.join("AppData/Local")), Ok::<_, anyhow::Error>)?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = directory("XDG_DATA_HOME").map_or_else(|| Ok(home()?.join(".local/share")), Ok::<_, anyhow::Error>)?;
    let data = base.join(package::directory());
    Ok(if cfg!(windows) { data.join("Data") } else { data })
}

pub fn config_directory() -> Result<PathBuf> {
    if let Some(home) = old_home() {
        return Ok(home.join("config"));
    }
    if let Some(chosen) = directory("WAVETERM_CONFIG_HOME") {
        return Ok(chosen);
    }
    let base = directory("XDG_CONFIG_HOME").map_or_else(|| Ok(home()?.join(".config")), Ok::<_, anyhow::Error>)?;
    Ok(base.join(package::directory()))
}

/// Where Wave 0.8 kept data and configuration together, for those who have it
/// still. `~/.waveterm` alone says nothing: `wsh` makes one on every computer it
/// comes to.
fn old_home() -> Option<PathBuf> {
    let home = directory("WAVETERM_HOME").or_else(|| Some(home().ok()?.join(format!(".{}", package::directory()))))?;
    home.join("wave.lock").exists().then_some(home)
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| anyhow!("this user has no home directory"))
}

/// Of a variable that means something only when it is an absolute path.
fn directory(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute())
}
