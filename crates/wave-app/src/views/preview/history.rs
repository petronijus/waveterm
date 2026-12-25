//! Back and forward, in the block's metadata as Wave keeps them.

use serde_json::Value;
use wave_backend::Meta;

const MAX: usize = 20;

fn list(meta: &Meta, key: &str) -> Vec<Value> {
    meta.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn changes(file: Value, history: Option<Vec<Value>>, forward: Vec<Value>) -> Meta {
    let mut changes = Meta::from_iter([("file".to_string(), file), ("history:forward".to_string(), forward.into())]);
    if let Some(history) = history {
        changes.insert("history".into(), history.into());
    }
    changes
}

/// To another path.
pub fn go(meta: &Meta, current: &str, new: &str) -> Meta {
    let mut history = list(meta, "history");
    history.push(current.into());
    history.drain(..history.len().saturating_sub(MAX));
    changes(new.into(), Some(history), Vec::new())
}

/// Where it was before, and without a history to the directory above.
pub fn back(meta: &Meta, current: &str) -> Option<Meta> {
    let mut history = list(meta, "history");
    let mut forward = list(meta, "history:forward");
    let last = history.pop();
    let is_parent = last.is_none();
    let file = last.or_else(|| Some(parent(current)?.into()))?;
    forward.insert(0, current.into());
    forward.truncate(MAX);
    Some(changes(file, (!is_parent).then_some(history), forward))
}

pub fn forward(meta: &Meta, current: &str) -> Option<Meta> {
    let mut forward = list(meta, "history:forward");
    if forward.is_empty() {
        return None;
    }
    let file = forward.remove(0);
    let mut history = list(meta, "history");
    history.push(current.into());
    history.drain(..history.len().saturating_sub(MAX));
    Some(changes(file, Some(history), forward))
}

fn parent(path: &str) -> Option<String> {
    let (parent, _) = path.trim_end_matches('/').rsplit_once('/')?;
    Some(if parent.is_empty() { "/".into() } else { parent.to_string() })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wave_backend::Meta;

    use super::{back, forward, go};

    fn apply(meta: &mut Meta, changes: Meta) {
        meta.extend(changes);
    }

    #[test]
    fn back_and_forward_undo_each_other() {
        let mut meta = Meta::from_iter([("file".to_string(), json!("~"))]);
        let changes = go(&meta, "~", "~/a");
        apply(&mut meta, changes);
        let changes = go(&meta, "~/a", "~/a/b.txt");
        apply(&mut meta, changes);
        assert_eq!(meta["history"], json!(["~", "~/a"]));
        let changes = back(&meta, "~/a/b.txt").unwrap();
        apply(&mut meta, changes);
        assert_eq!((&meta["file"], &meta["history:forward"]), (&json!("~/a"), &json!(["~/a/b.txt"])));
        let changes = forward(&meta, "~/a").unwrap();
        apply(&mut meta, changes);
        assert_eq!((&meta["file"], &meta["history"]), (&json!("~/a/b.txt"), &json!(["~", "~/a"])));
        assert_eq!(forward(&meta, "~/a/b.txt"), None);
    }

    #[test]
    fn without_a_history_back_goes_up() {
        let up = |path: &str| Some(back(&Meta::new(), path)?["file"].as_str()?.to_string());
        assert_eq!(up("/etc/hosts").as_deref(), Some("/etc"));
        assert_eq!(up("/etc").as_deref(), Some("/"));
        assert_eq!(up("~/a").as_deref(), Some("~"));
        assert_eq!(up("/"), None);
        assert_eq!(up("~"), None);
    }

    #[test]
    fn the_history_forgets_what_is_old() {
        let mut meta = Meta::new();
        for step in 0..30 {
            let changes = go(&meta, &step.to_string(), "x");
            apply(&mut meta, changes);
        }
        let history = meta["history"].as_array().unwrap();
        assert_eq!((history.len(), &history[0]), (20, &json!("10")));
    }
}
