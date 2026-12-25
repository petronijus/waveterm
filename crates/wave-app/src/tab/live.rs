//! What `wavesrv` changes in the layout of a tab, for `wsh` and other programs:
//! a list in the layout's object, of which each is done once and in order.

use std::collections::HashMap;

use gpui_kit::*;
use serde_json::Value;
use wave_backend::rpc::{Block, LayoutActionData, Tab};

use super::{TabView, gap};
use crate::backend::BlockName;
use crate::layout::{Axis, Layout, PaneId};
use crate::state::AppState;

/// Delete the tab's blocks that have no pane.
pub const CLEAN_UP: &str = "cleanuporphaned";

impl TabView {
    /// All that are new at once, so that no pane is seen, or starts a program,
    /// where it only is for a moment.
    pub(super) fn follow(&mut self, actions: Vec<LayoutActionData>, window: &mut Window, cx: &mut Context<Self>) {
        let mut fresh = actions;
        fresh.retain(|action| {
            if action.action_id.is_empty() {
                tracing::warn!(action = action.action_type, "a change of the layout without a name");
            }
            !action.action_id.is_empty() && self.done.insert(action.action_id.clone())
        });
        self.act(fresh, window, cx);
    }

    /// After what is to be done already.
    pub(super) fn act(&mut self, actions: Vec<LayoutActionData>, window: &mut Window, cx: &mut Context<Self>) {
        if actions.is_empty() {
            return;
        }
        self.actions.push_back(actions);
        if self.acting.is_some() {
            return;
        }
        self.acting = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(Some(actions)) = this.update(cx, |this, _| this.actions.pop_front()) {
                let Ok(read) = this.update(cx, |this, _| this.read(&actions)) else { return };
                let read = read.await;
                let done = this.update_in(cx, |this, window, cx| this.apply_all(&actions, &read, window, cx));
                if done.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.store_layout(cx);
                if let Some(task) = this.acting.take() {
                    // It is the one that runs this.
                    task.detach();
                }
            });
        }));
    }

    /// The blocks that actions bring, and the names of the tab's if it is to be
    /// cleaned up.
    fn read(&self, actions: &[LayoutActionData]) -> impl Future<Output = Read> + use<> {
        let mut names = Vec::new();
        for action in actions {
            match action.action_type.as_str() {
                "delete" | "clear" => {}
                "settree" => named_blocks(&action.root_node, &mut names),
                _ => names.extend((!action.block_id.is_empty()).then(|| action.block_id.clone())),
            }
        }
        let tab = actions.iter().any(|action| action.action_type == CLEAN_UP).then(|| self.tab.to_string());
        let client = self.client.clone();
        blocking::unblock(move || {
            let read = |name: &String| match client.block(name) {
                Ok(block) => Some((name.clone(), block)),
                Err(error) => {
                    tracing::warn!(%error, name, "a block for the layout could not be read");
                    None
                }
            };
            let blocks = names.iter().filter_map(read).collect();
            let in_tab = tab.map_or(Ok(Vec::new()), |tab| client.object::<Tab>("tab", &tab).map(|tab| tab.block_ids));
            let in_tab = in_tab.unwrap_or_else(|error| {
                tracing::warn!(%error, "the blocks of the tab could not be read");
                Vec::new()
            });
            Read { blocks, in_tab }
        })
    }

    fn apply_all(&mut self, actions: &[LayoutActionData], read: &Read, window: &mut Window, cx: &mut Context<Self>) {
        self.start_glide(cx);
        let mut focuses = false;
        for action in actions {
            focuses |= self.apply(action, read, window, cx);
        }
        if focuses {
            self.is_aside = false;
        }
        self.settle(focuses, window, cx);
    }

    /// Returns whether the pane that is active now should get the keyboard.
    fn apply(&mut self, action: &LayoutActionData, read: &Read, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let kind = action.action_type.as_str();
        let target = self.slot_of(&action.target_block_id).map(|slot| slot.id);
        match kind {
            "delete" => {
                let Some(id) = self.slot_of(&action.block_id).map(|slot| slot.id) else {
                    tracing::debug!(block = action.block_id, "a block without a pane is gone");
                    return false;
                };
                let was_active = self.active() == Some(id);
                // `wavesrv` deleted the block itself already.
                drop(self.take(id));
                return was_active && !self.is_aside;
            }
            "clear" => {
                for id in self.layout.panes() {
                    drop(self.take(id));
                }
                return false;
            }
            "settree" => {
                self.set_tree(action.root_node.clone(), &read.blocks, window, cx);
                self.name_nodes(&action.focused_node_id, &action.magnified_node_id);
                return !action.focused_node_id.is_empty();
            }
            CLEAN_UP => {
                self.delete_orphans(&read.in_tab, cx);
                return false;
            }
            _ => {}
        }
        let Some(block) = read.blocks.get(&action.block_id) else {
            tracing::warn!(kind, block = action.block_id, "a change of the layout without its block");
            return false;
        };
        if self.slot_of(&action.block_id).is_some() {
            tracing::debug!(kind, block = action.block_id, "the block has a pane already");
            return false;
        }
        let id = self.new_id();
        let mut focuses = action.focused || action.magnified || action.ephemeral;
        if kind == "insert" && action.ephemeral {
            self.show_ephemeral(id, cx);
        } else if arrange(&mut self.layout, action, target, id) {
            if let ("replace", Some(target)) = (kind, target) {
                focuses = self.active() == Some(target);
                self.inherit(target, id);
                drop(self.take(target));
            }
        } else {
            tracing::warn!(kind, target = action.target_block_id, "a change of the layout that cannot be");
            return false;
        }
        if action.magnified && self.ephemeral != Some(id) {
            self.magnified = Some(id);
        }
        self.mount(id, BlockName::known(&block.oid), block.meta.clone(), window, cx);
        if focuses {
            self.set_active(id);
        }
        focuses
    }

    /// Shows the tree as it was stored, each of its blocks once. Panes of
    /// blocks that are in it already stay.
    pub(super) fn set_tree(
        &mut self,
        tree: Value,
        blocks: &HashMap<String, Block>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut known: Vec<(PaneId, String)> =
            self.slots.iter().filter_map(|slot| Some((slot.id, slot.block.get()?))).collect();
        let present = known.len();
        for name in blocks.keys() {
            if self.slot_of(name).is_none() {
                known.push((self.new_id(), name.clone()));
            }
        }
        let mut left = known.clone();
        let (layout, nodes) = Layout::from_wave(tree, gap(cx), |name| {
            let at = left.iter().position(|(_, block)| block == name)?;
            Some(left.remove(at).0)
        });
        self.layout = layout;
        self.nodes = nodes;
        for (id, name) in &known[present..] {
            if let Some(block) = blocks.get(name).filter(|_| self.layout.contains(*id)) {
                self.mount(*id, BlockName::known(&block.oid), block.meta.clone(), window, cx);
            }
        }
        let shown = self.slots.iter().map(|slot| slot.id);
        let gone = shown.filter(|id| !self.layout.contains(*id) && self.ephemeral != Some(*id));
        for id in gone.collect::<Vec<_>>() {
            drop(self.take(id));
        }
    }

    /// The active and the magnified pane by the names their nodes have in the
    /// tree that was set last.
    pub(super) fn name_nodes(&mut self, focused: &str, magnified: &str) {
        let pane = |name: &str| self.nodes.iter().find(|(node, _)| node == name).map(|(_, pane)| *pane);
        let (focused, magnified) = (pane(focused), pane(magnified));
        self.magnified = magnified;
        if let Some(id) = focused {
            self.set_active(id);
        }
    }

    fn delete_orphans(&self, blocks: &[String], cx: &App) {
        // A block that is being made has no name here yet, but may be in the store.
        let is_making = self.slots.iter().any(|slot| slot.block.get().is_none());
        if is_making || self.layout.panes().is_empty() {
            return;
        }
        let orphans = blocks.iter().filter(|block| self.slot_of(block).is_none());
        for block in orphans.map(|block| BlockName::known(block)) {
            AppState::backend(cx, |backend| backend.delete(block));
        }
    }
}

/// Gives a new pane its place among the others. False when that cannot be.
fn arrange(layout: &mut Layout, action: &LayoutActionData, target: Option<PaneId>, new: PaneId) -> bool {
    let size = action.node_size.map(|size| size as f32);
    match (action.action_type.as_str(), target) {
        ("insert", _) => layout.insert(new),
        ("insertatindex", _) => layout.insert_after(action.index_arr.as_deref().unwrap_or_default(), size, new),
        ("replace", Some(target)) => return layout.replace(target, new),
        ("splithorizontal", Some(target)) => {
            return layout.split(target, Axis::Row, action.position == "before", size, new);
        }
        ("splitvertical", Some(target)) => {
            return layout.split(target, Axis::Column, action.position == "before", size, new);
        }
        _ => return false,
    }
    true
}

/// What actions need of the store.
struct Read {
    blocks: HashMap<String, Block>,
    /// The names of all blocks of the tab.
    in_tab: Vec<String>,
}

/// The names of all blocks in a tree of Wave's.
fn named_blocks(node: &Value, names: &mut Vec<String>) {
    names.extend(node["data"]["blockId"].as_str().map(String::from));
    for child in node["children"].as_array().into_iter().flatten() {
        named_blocks(child, names);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wave_backend::rpc::LayoutActionData;

    use super::arrange;
    use crate::layout::{Layout, PaneId, Rect};

    /// What `wavesrv` queues for a tab after the welcome, for a user who has a
    /// terminal there already.
    #[test]
    fn the_starter_layout_is_a_terminal_beside_a_column_of_three() {
        let actions = json!([
            { "actiontype": "clear", "actionid": "0", "blockid": "" },
            { "actiontype": "insertatindex", "actionid": "1", "blockid": "term", "indexarr": [0], "focused": true },
            { "actiontype": "insertatindex", "actionid": "2", "blockid": "sysinfo", "indexarr": [1] },
            { "actiontype": "insertatindex", "actionid": "3", "blockid": "web", "indexarr": [1, 1] },
            { "actiontype": "insertatindex", "actionid": "4", "blockid": "preview", "indexarr": [1, 2] },
        ]);
        let actions: Vec<LayoutActionData> = serde_json::from_value(actions).unwrap();
        let mut layout = Layout::new(0.0);
        layout.insert(PaneId(100));
        for (id, action) in (0..).zip(&actions) {
            if action.action_type == "clear" {
                for pane in layout.panes() {
                    layout.remove(pane);
                }
            } else {
                assert!(arrange(&mut layout, action, None, PaneId(id)), "{action:?}");
            }
        }
        let (panes, _) = layout.arrange(Rect { x: 0.0, y: 0.0, width: 1200.0, height: 900.0 });
        let places: Vec<_> = panes.iter().map(|(id, at)| (id.0, at.x, at.y, at.width, at.height)).collect();
        assert_eq!(
            places,
            [
                (1, 0.0, 0.0, 600.0, 900.0),
                (2, 600.0, 0.0, 600.0, 300.0),
                (3, 600.0, 300.0, 600.0, 300.0),
                (4, 600.0, 600.0, 600.0, 300.0),
            ]
        );
    }
}
