//! Badges: a small icon at a tab for what happened in it, from terminals,
//! agents and `wsh badge`. `wavesrv` has them; this is a copy that follows.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::Duration;

use gpui_kit::*;
use serde_json::json;
use wave_backend::Client;
use wave_backend::rpc::{Badge, BadgeEvent, Tab, WaveEvent, event};

use crate::icons::icon;
use crate::state::{Listener, call, listen, listen_reconnect};
use crate::theme::{self, Colors};

/// By the object they are at, such as `block:<uuid>`.
#[derive(Default)]
struct Known(HashMap<String, Badge>);

impl Known {
    /// Whether something is another way now.
    fn apply(&mut self, change: BadgeEvent) -> bool {
        if change.clear_all {
            let had_some = !self.0.is_empty();
            self.0.clear();
            return had_some;
        }
        let existing = self.0.get(&change.oref);
        if !change.clear_by_id.is_empty() {
            return existing.is_some_and(|badge| badge.badge_id == change.clear_by_id)
                && self.0.remove(&change.oref).is_some();
        }
        if change.clear {
            return self.0.remove(&change.oref).is_some();
        }
        let Some(badge) = change.badge.filter(|_| !change.oref.is_empty()) else { return false };
        // The same badge may change (a spinner becomes a check); another one
        // must be higher.
        let wins = existing.is_none_or(|old| old.badge_id == badge.badge_id || compare(&badge, old).is_gt());
        if wins {
            self.0.insert(change.oref, badge);
        }
        wins
    }

    /// Those of a tab's blocks and its own, the most important first.
    fn of_tab(&self, tab: &Tab) -> Vec<Badge> {
        let blocks = tab.block_ids.iter().map(|block| format!("block:{block}"));
        let names = blocks.chain([format!("tab:{}", tab.oid)]);
        let mut badges: Vec<Badge> = names.filter_map(|name| self.0.get(&name).cloned()).collect();
        badges.sort_by(|a, b| b.priority.total_cmp(&a.priority).then_with(|| a.badge_id.cmp(&b.badge_id)));
        badges
    }
}

fn compare(a: &Badge, b: &Badge) -> Ordering {
    a.priority.total_cmp(&b.priority).then_with(|| a.badge_id.cmp(&b.badge_id))
}

pub struct Badges {
    known: Known,
    client: Client,
    _changes: Listener,
    _reconnect: Listener,
}

struct Shared(Entity<Badges>);

impl Global for Shared {}

/// Once `wavesrv` runs, before the windows.
pub fn start(client: &Client, cx: &mut App) {
    let badges = cx.new(|cx: &mut Context<Badges>| {
        let changes =
            listen(cx, client, event::BADGE, None, |this: &mut Badges, event, cx| {
                match serde_json::from_value(event.data.clone()) {
                    Ok(change) => {
                        if this.known.apply(change) {
                            cx.notify();
                        }
                    }
                    Err(error) => tracing::warn!(%error, "unreadable badge"),
                }
            });
        let reconnect = listen_reconnect(cx, client, |this: &mut Badges, cx| {
            this.known = Known::default();
            this.load(cx);
        });
        let mut this =
            Badges { known: Known::default(), client: client.clone(), _changes: changes, _reconnect: reconnect };
        this.load(cx);
        this
    });
    cx.set_global(Shared(badges));
}

impl Badges {
    /// To observe; none until `wavesrv` runs.
    pub fn entity(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<Shared>().map(|shared| shared.0.clone())
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let all = call(&self.client, |client| client.rpc().get_all_badges());
        cx.spawn(async move |this, cx| {
            let all = all.await?;
            this.update(cx, |this, cx| {
                for badge in all {
                    this.known.apply(badge);
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    pub fn of_tab(&self, tab: &Tab) -> Vec<Badge> {
        self.known.of_tab(tab)
    }

    pub fn of_block(&self, block: &str) -> Option<&Badge> {
        self.known.0.get(&format!("block:{block}"))
    }

    /// Whether looking at the object is enough to clear its badge. One that
    /// belongs to a running program stays until that ends.
    pub fn clears_on_focus(&self, oref: &str) -> bool {
        self.known.0.get(oref).is_some_and(|badge| !badge.pid_linked)
    }

    /// For everybody, through `wavesrv`.
    pub fn clear(&self, oref: &str) {
        let event = WaveEvent {
            event: event::BADGE.into(),
            scopes: vec![oref.into()],
            data: json!({ "oref": oref, "clear": true }),
            ..Default::default()
        };
        let client = self.client.clone();
        blocking::unblock(move || {
            if let Err(error) = client.rpc().event_publish(&event) {
                tracing::warn!(%error, "a badge is not cleared");
            }
        })
        .detach();
    }
}

/// The colour of a badge; `wavesrv` names some by the CSS variable of Wave's theme.
pub fn color(badge: &Badge, cx: &App) -> Hsla {
    let colors = Colors::get(cx);
    match badge.color.as_str() {
        "var(--accent-color)" => colors.accent,
        "var(--success-color)" => colors.success,
        "var(--warning-color)" => colors.warning,
        "var(--error-color)" => colors.error,
        color => theme::parse(color).unwrap_or_else(|| rgb(0xfbbf24).into()),
    }
}

/// How long a turning icon stays in each of its positions. An agent works for
/// hours: a smooth turn would draw the window for every frame of the screen.
const TURN: Duration = Duration::from_millis(125);
const TURNS: u8 = 8;

/// The icon of a badge, which turns when its name says so (`spinner+spin`).
#[derive(IntoElement)]
pub struct Picture {
    badge: Badge,
    size: Length,
}

pub fn picture(badge: &Badge, size: impl Into<Length>) -> Picture {
    Picture { badge: badge.clone(), size: size.into() }
}

struct Turning {
    position: u8,
    _task: Task<()>,
}

impl RenderOnce for Picture {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let badge = &self.badge;
        let name = if badge.icon.is_empty() { "circle-small" } else { &badge.icon };
        let mut angle = (badge.rotation as f32).to_radians();
        if name.contains("+spin") && !cx.reduce_motion() {
            // Lives as long as it is drawn.
            let turning = window.use_keyed_state(ElementId::Name(badge.badge_id.clone().into()), cx, |_, cx| {
                let task = cx.spawn(async move |this, cx| {
                    let turn = |this: &mut Turning, cx: &mut Context<Turning>| {
                        this.position = (this.position + 1) % TURNS;
                        cx.notify();
                    };
                    while this.update(cx, turn).is_ok() {
                        cx.background_executor().timer(TURN).await;
                    }
                });
                Turning { position: 0, _task: task }
            });
            angle += f32::from(turning.read(cx).position) * TAU / f32::from(TURNS);
        }
        let color = color(badge, cx);
        icon(name).size(self.size).flex_none().text_color(color).transform(Transformation::rotate(radians(angle)))
    }
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::{Badge, BadgeEvent, Tab};

    use super::Known;

    fn set(oref: &str, id: &str, priority: f64, icon: &str) -> BadgeEvent {
        let badge = Badge { badge_id: id.into(), priority, icon: icon.into(), ..Default::default() };
        BadgeEvent { oref: oref.into(), badge: Some(badge), ..Default::default() }
    }

    fn icon(known: &Known, oref: &str) -> Option<String> {
        known.0.get(oref).map(|badge| badge.icon.clone())
    }

    #[test]
    fn a_higher_badge_replaces_and_the_same_one_changes() {
        let mut known = Known::default();
        assert!(known.apply(set("block:1", "b", 2.0, "spinner")));
        assert!(!known.apply(set("block:1", "z", 1.0, "low")));
        assert!(!known.apply(set("block:1", "a", 2.0, "older")));
        assert!(known.apply(set("block:1", "c", 2.0, "newer")));
        assert!(known.apply(set("block:1", "c", 0.0, "check")));
        assert_eq!(icon(&known, "block:1").as_deref(), Some("check"));
    }

    #[test]
    fn badges_are_cleared_by_name_by_object_and_all_at_once() {
        let mut known = Known::default();
        known.apply(set("block:1", "a", 1.0, "x"));
        known.apply(set("block:2", "b", 1.0, "y"));
        known.apply(set("block:3", "c", 1.0, "z"));
        let by_id = |id: &str| BadgeEvent { oref: "block:1".into(), clear_by_id: id.into(), ..Default::default() };
        assert!(!known.apply(by_id("other")));
        assert!(known.apply(by_id("a")));
        assert!(known.apply(BadgeEvent { oref: "block:2".into(), clear: true, ..Default::default() }));
        assert_eq!(known.0.len(), 1);
        assert!(known.apply(BadgeEvent { clear_all: true, ..Default::default() }));
        assert!(known.0.is_empty());
    }

    #[test]
    fn a_tab_shows_its_own_and_its_blocks_badges_by_priority() {
        let mut known = Known::default();
        known.apply(set("block:1", "b", 1.0, "second"));
        known.apply(set("block:2", "a", 1.0, "first"));
        known.apply(set("tab:t", "c", 5.0, "top"));
        known.apply(set("block:other", "d", 9.0, "elsewhere"));
        let tab = Tab { oid: "t".into(), block_ids: vec!["1".into(), "2".into()], ..Default::default() };
        let icons: Vec<String> = known.of_tab(&tab).into_iter().map(|badge| badge.icon).collect();
        assert_eq!(icons, ["top", "first", "second"]);
    }
}
