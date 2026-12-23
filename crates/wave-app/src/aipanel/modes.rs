//! Wave AI's modes: the models that `waveai.json` configures.

use std::collections::BTreeMap;

use gpui_kit::*;
use wave_backend::rpc::{AIModeConfigType, AIModeConfigUpdate, event};
use wave_backend::{Client, Subscription as Listening};

use crate::state::{Listener, call, listen};

pub type Configs = BTreeMap<String, AIModeConfigType>;

/// As `wavesrv` completes them, one for all windows' chats.
pub struct Modes {
    client: Client,
    /// None until they are read.
    configs: Option<Configs>,
    _events: Listener,
    _reconnect: Listening,
    _task: Option<Task<()>>,
}

impl Modes {
    pub fn new(client: &Client, cx: &mut Context<Self>) -> Self {
        let events =
            listen(cx, client, event::WAVEAI_MODECONFIG, None, |this, event, cx| {
                match serde_json::from_value::<AIModeConfigUpdate>(event.data.clone()) {
                    Ok(update) => this.set(update.configs, cx),
                    Err(error) => tracing::warn!(%error, "unreadable AI modes"),
                }
            });
        // A change during a lost connection is not told again.
        let (sender, mut back) = futures::channel::mpsc::unbounded();
        let reconnect = client.on_reconnect(move || _ = sender.unbounded_send(()));
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while back.next().await.is_some() {
                if this.update(cx, Self::read).is_err() {
                    return;
                }
            }
        })
        .detach();
        let mut this =
            Self { client: client.clone(), configs: None, _events: events, _reconnect: reconnect, _task: None };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let read = call(&self.client, |client| client.rpc().get_wave_ai_mode_config());
        self._task = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| match read {
                Ok(update) => this.set(update.configs, cx),
                Err(error) => tracing::warn!(%error, "could not read the AI modes"),
            });
        }));
    }

    fn set(&mut self, configs: Configs, cx: &mut Context<Self>) {
        self.configs = Some(configs);
        cx.notify();
    }

    pub fn configs(&self) -> Option<&Configs> {
        self.configs.as_ref()
    }
}

/// In the order for the list.
fn sorted(configs: &Configs) -> Vec<&str> {
    let mut modes: Vec<_> = configs.iter().collect();
    modes.sort_by(|(_, a), (_, b)| {
        let name = |config: &AIModeConfigType| config.display_name.to_lowercase();
        a.display_order.total_cmp(&b.display_order).then_with(|| name(a).cmp(&name(b)))
    });
    modes.into_iter().map(|(mode, _)| mode.as_str()).collect()
}

/// The mode of a chat that chose none; `wanted` is the one in the settings.
pub fn default(configs: &Configs, wanted: &str) -> String {
    if configs.contains_key(wanted) {
        return wanted.into();
    }
    sorted(configs).first().copied().unwrap_or_default().into()
}

pub fn display_name(config: &AIModeConfigType) -> String {
    let or = |text: &str, otherwise: &str| if text.is_empty() { otherwise.to_string() } else { text.to_string() };
    if !config.display_name.is_empty() {
        return config.display_name.clone();
    }
    if config.ai_provider == "azure-legacy" {
        return format!("{} (azure)", or(&config.ai_azureresourcename, "unknown"));
    }
    format!("{} ({})", or(&config.ai_model, "unknown"), or(&config.ai_provider, "custom"))
}

pub fn icon(config: &AIModeConfigType) -> &str {
    if config.display_icon.is_empty() { "sparkles" } else { &config.display_icon }
}

#[derive(Debug, PartialEq)]
pub struct Section<'a> {
    pub title: &'static str,
    /// Whether the chat can go on with these modes.
    pub usable: bool,
    pub modes: Vec<&'a str>,
}

/// The list of modes. A chat that has begun can only change to a mode with
/// which its own shares a tag: the others do not understand its messages.
pub fn sections<'a>(configs: &'a Configs, current: &str, has_begun: bool) -> Vec<Section<'a>> {
    let all = sorted(configs);
    if !has_begun {
        return if all.is_empty() { Vec::new() } else { vec![Section { title: "Modes", usable: true, modes: all }] };
    }
    let incompatible = |modes| Section { title: "Incompatible Modes", usable: false, modes };
    let Some((current, config)) = configs.get_key_value(current) else { return vec![incompatible(all)] };
    let shares = |mode: &str| configs[mode].ai_switchcompat.iter().any(|tag| config.ai_switchcompat.contains(tag));
    let others = all.into_iter().filter(|mode| mode != current);
    let (compatible, others): (Vec<_>, Vec<_>) = others.partition(|mode| shares(mode));
    let title = if compatible.is_empty() { "Current" } else { "Compatible Modes" };
    let modes = std::iter::once(current.as_str()).chain(compatible).collect();
    let mut sections = vec![Section { title, usable: true, modes }];
    if !others.is_empty() {
        sections.push(incompatible(others));
    }
    sections
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Configs, Section, default, display_name, sections, sorted};

    fn configs() -> Configs {
        serde_json::from_value(json!({
            "a": { "display:name": "Zed", "display:order": 2, "ai:switchcompat": ["x"] },
            "b": { "display:name": "beta", "display:order": 1, "ai:switchcompat": ["x", "y"] },
            "c": { "display:name": "Alpha", "display:order": 1 },
            "d": { "display:order": 3, "ai:model": "m", "ai:switchcompat": ["y"] },
        }))
        .unwrap()
    }

    #[test]
    fn the_default_is_the_configured_or_the_first_mode() {
        let configs = configs();
        assert_eq!(sorted(&configs), ["c", "b", "a", "d"]);
        assert_eq!(default(&configs, "a"), "a");
        assert_eq!(default(&configs, "gone"), "c");
        assert_eq!(default(&Configs::new(), "a"), "");
    }

    #[test]
    fn a_mode_without_a_name_is_called_after_its_model() {
        let name = |config| display_name(&serde_json::from_value(config).unwrap());
        assert_eq!(name(json!({ "display:name": "Mine", "ai:model": "m" })), "Mine");
        assert_eq!(name(json!({ "ai:model": "m", "ai:provider": "openai" })), "m (openai)");
        assert_eq!(name(json!({})), "unknown (custom)");
        assert_eq!(name(json!({ "ai:provider": "azure-legacy", "ai:azureresourcename": "r" })), "r (azure)");
    }

    #[test]
    fn a_begun_chat_offers_the_modes_that_understand_it() {
        let configs = configs();
        let section = |title, usable, modes: &[&'static str]| Section { title, usable, modes: modes.to_vec() };
        assert_eq!(sections(&configs, "a", false), [section("Modes", true, &["c", "b", "a", "d"])]);
        let expected =
            [section("Compatible Modes", true, &["a", "b"]), section("Incompatible Modes", false, &["c", "d"])];
        assert_eq!(sections(&configs, "a", true), expected);
        let expected = [section("Current", true, &["c"]), section("Incompatible Modes", false, &["b", "a", "d"])];
        assert_eq!(sections(&configs, "c", true), expected);
        assert_eq!(sections(&configs, "gone", true), [section("Incompatible Modes", false, &["c", "b", "a", "d"])]);
    }
}
