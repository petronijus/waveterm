//! The window's content in Wave's store: a tab, its blocks and their layout.
//!
//! These go through the services that Wave's own interface calls, not the RPC:
//! there `wavesrv` also queues a layout change for the interface to make, and
//! this one made it already.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::client::{Client, RpcError};
use crate::generated::{Block, LayoutState, Tab};
use crate::json::Meta;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    error: String,
    #[serde(default)]
    data: Value,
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
        self.service("CreateBlock", tab, json!([{ "meta": meta }, null]))
    }

    /// Ends the block's program. The last block of a tab takes the tab with
    /// it, and the last tab its window.
    pub fn delete_block(&self, block: &str) -> Result<(), RpcError> {
        self.service::<Value>("DeleteBlock", "", json!([block])).map(drop)
    }

    pub fn layout(&self, tab: &Tab) -> Result<LayoutState, RpcError> {
        self.object("layout", &tab.layout_state)
    }

    pub fn set_layout(&self, layout: &LayoutState) -> Result<(), RpcError> {
        let mut object = serde_json::to_value(layout).map_err(|error| RpcError::Decode(error.to_string()))?;
        object["otype"] = "layout".into();
        self.service::<Value>("UpdateObject", "", json!([object, false])).map(drop)
    }

    fn object<T: DeserializeOwned>(&self, otype: &str, oid: &str) -> Result<T, RpcError> {
        let object: Option<T> = self.service("GetObject", "", json!([format!("{otype}:{oid}")]))?;
        object.ok_or_else(|| RpcError::Remote(format!("{otype} {oid} is not in the store")))
    }

    fn service<T: DeserializeOwned>(&self, method: &str, tab: &str, arguments: Value) -> Result<T, RpcError> {
        let context = json!({ "windowid": "", "activetabid": tab });
        let call = json!({ "service": "object", "method": method, "uicontext": context, "args": arguments });
        let answer: Answer = self.post("/wave/service", &call)?;
        if !answer.error.is_empty() {
            return Err(RpcError::Remote(answer.error));
        }
        serde_json::from_value(answer.data).map_err(|error| RpcError::Decode(error.to_string()))
    }
}
