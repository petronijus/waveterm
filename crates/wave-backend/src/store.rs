//! The window's content in Wave's store: a tab, its blocks and their layout.
//!
//! These go through the services that Wave's own interface calls, not the RPC:
//! there `wavesrv` also queues a layout change for the interface to make, and
//! this one made it already.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::client::{Client, RpcError};
use crate::generated::{Block, LayoutState, Tab, WaveEvent, event};
use crate::json::Meta;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    error: String,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    updates: Vec<Value>,
}

impl Client {
    /// The active tab of the first window. `wavesrv` makes one when it starts
    /// with none.
    pub fn current_tab(&self) -> Result<Tab, RpcError> {
        let workspaces = self.rpc().workspace_list_all()?;
        let shown = workspaces.iter().find(|workspace| !workspace.window_id.is_empty());
        let tab = shown.and_then(|info| info.workspace_data.as_ref()).map(|workspace| &workspace.active_tab_id);
        let tab = tab.ok_or_else(|| RpcError::Remote("no window has a workspace".into()))?;
        self.rpc().get_tab(tab)?.ok_or_else(|| RpcError::Remote(format!("tab {tab} is not in the store")))
    }

    pub fn block(&self, block: &str) -> Result<Block, RpcError> {
        self.object("block", block)
    }

    /// Returns the new block's name. Its program starts with its terminal.
    pub fn create_block(&self, tab: &str, meta: &Meta) -> Result<String, RpcError> {
        self.service("object", "CreateBlock", tab, json!([{ "meta": meta }, null]))
    }

    /// Ends the block's program. The last block of a tab takes the tab with
    /// it, and the last tab its window.
    pub fn delete_block(&self, block: &str) -> Result<(), RpcError> {
        self.service::<Value>("object", "DeleteBlock", "", json!([block])).map(drop)
    }

    pub fn layout(&self, tab: &Tab) -> Result<LayoutState, RpcError> {
        self.object("layout", &tab.layout_state)
    }

    pub fn set_layout(&self, layout: &LayoutState) -> Result<(), RpcError> {
        let mut object = serde_json::to_value(layout).map_err(|error| RpcError::Decode(error.to_string()))?;
        object["otype"] = "layout".into();
        self.service::<Value>("object", "UpdateObject", "", json!([object, false])).map(drop)
    }

    /// Takes a theme out of the user's `uithemes.json`; one that comes with
    /// Wave is as it was made then.
    pub fn remove_ui_theme(&self, name: &str) -> Result<(), RpcError> {
        self.rpc().call("setuitheme", &json!({ "themename": name, "metamaptype": null }))
    }

    /// Takes a tab flag out of the user's `flags.json`.
    pub fn remove_flag(&self, id: &str) -> Result<(), RpcError> {
        self.rpc().call("setflag", &json!({ "flagid": id, "metamaptype": null }))
    }

    /// Takes a folder out of the user's `projects.json`.
    pub fn remove_project(&self, name: &str) -> Result<(), RpcError> {
        self.rpc().call("setprojectsconfig", &json!({ "name": name, "metamaptype": null }))
    }

    pub fn object<T: DeserializeOwned>(&self, otype: &str, oid: &str) -> Result<T, RpcError> {
        let object: Option<T> = self.service("object", "GetObject", "", json!([format!("{otype}:{oid}")]))?;
        object.ok_or_else(|| RpcError::Remote(format!("{otype} {oid} is not in the store")))
    }

    /// A method of one of the services Wave's interface calls (`pkg/service`),
    /// without its context arguments. What it changed in the store also reaches
    /// this client's subscribers to `waveobj:update`, on this thread.
    pub fn service<T: DeserializeOwned>(
        &self,
        service: &str,
        method: &str,
        tab: &str,
        arguments: Value,
    ) -> Result<T, RpcError> {
        let context = json!({ "windowid": "", "activetabid": tab });
        let call = json!({ "service": service, "method": method, "uicontext": context, "args": arguments });
        let answer: Answer = self.post("/wave/service", &call)?;
        if !answer.error.is_empty() {
            return Err(RpcError::Remote(answer.error));
        }
        for update in answer.updates {
            let part = |key: &str| update[key].as_str().unwrap_or_default().to_string();
            self.publish_here(&WaveEvent {
                event: event::WAVEOBJ_UPDATE.into(),
                scopes: vec![format!("{}:{}", part("otype"), part("oid"))],
                data: update,
                ..Default::default()
            });
        }
        serde_json::from_value(answer.data).map_err(|error| RpcError::Decode(error.to_string()))
    }
}
