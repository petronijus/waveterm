//! A [`Picker`] for a file or folder of a computer, with the suggestions of
//! `wavesrv` there.

use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{FetchSuggestionsData, FetchSuggestionsResponse, SuggestionType};

use super::picker::{Choice, Picker, PickerEvent};
use crate::state::{AppState, call};
use crate::theme;

const FOLDER: &str = "directory";

pub enum PathPickerEvent {
    /// `browsing` when it is a folder of the list: the picker stays, for the
    /// folders in it.
    Picked {
        path: String,
        browsing: bool,
    },
    Closed,
}

/// Where the suggestions come from.
#[derive(Clone)]
pub struct Place {
    /// The address of the computer; none for `wavesrv` itself.
    pub route: Option<String>,
    pub connection: String,
    pub folder: String,
}

pub struct PathPicker {
    client: Client,
    place: Place,
    /// Stays open when a folder is picked, and shows what is in it.
    browses: bool,
    picker: Entity<Picker>,
    /// For the server, which keeps the listing of a folder while it is open.
    id: String,
    request: i64,
    suggestions: Vec<SuggestionType>,
    _picker: Subscription,
}

impl EventEmitter<PathPickerEvent> for PathPicker {}

impl Focusable for PathPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl PathPicker {
    pub fn new(
        client: Client,
        place: Place,
        browses: bool,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| Picker::new(placeholder, window, cx));
        let on_picker = cx.subscribe_in(&picker, window, |this, picker, event, window, cx| match event {
            PickerEvent::Text(text) => this.ask(text.to_string(), cx),
            PickerEvent::Picked(at) => this.pick(*at, window, cx),
            PickerEvent::Complete(at) => {
                if let Some(chosen) = this.suggestions.get(*at) {
                    let slash = if chosen.file_mimetype == FOLDER { "/" } else { "" };
                    let text = format!("{}{slash}", chosen.file_name);
                    picker.update(cx, |picker, cx| picker.set_text(text, window, cx));
                }
            }
            PickerEvent::Closed => cx.emit(PathPickerEvent::Closed),
        });
        cx.on_release(|this, _| {
            // Its answer says nothing, and there is nobody left to hear it.
            let caller = this.client.rpc().no_answer();
            let route = this.place.route.as_deref();
            let _ = route.map_or(caller, |route| caller.route(route)).dispose_suggestions(&this.id);
        })
        .detach();
        let id = format!("path-{}", cx.entity_id());
        let mut this =
            Self { client, place, browses, picker, id, request: 0, suggestions: Vec::new(), _picker: on_picker };
        this.ask(String::new(), cx);
        this
    }

    fn pick(&mut self, at: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = at.and_then(|at| self.suggestions.get(at));
        let path = chosen.map_or_else(|| self.picker.read(cx).text(cx).to_string(), |chosen| chosen.file_path.clone());
        if path.trim().is_empty() {
            return cx.emit(PathPickerEvent::Closed);
        }
        let browsing = self.browses && chosen.is_some_and(|chosen| chosen.file_mimetype == FOLDER);
        cx.emit(PathPickerEvent::Picked { path: path.clone(), browsing });
        if browsing {
            self.place.folder = path;
            self.picker.update(cx, |picker, cx| picker.set_text("", window, cx));
        }
    }

    fn ask(&mut self, query: String, cx: &mut Context<Self>) {
        self.request += 1;
        let (request, place) = (self.request, self.place.clone());
        let is_blank = query.is_empty();
        let data = FetchSuggestionsData {
            suggestion_type: "file".into(),
            query,
            widget_id: self.id.clone(),
            req_num: request,
            file_cwd: place.folder,
            file_connection: place.connection,
            ..Default::default()
        };
        let answer = call(&self.client, move |client| {
            let caller = client.rpc();
            place.route.as_deref().map_or(caller, |route| caller.route(route)).fetch_suggestions(&data)
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                let nothing = match (&answer, is_blank) {
                    (Err(_), _) => "The folder could not be read",
                    (_, true) => "The folder is empty",
                    (_, false) => "No suggestions",
                };
                let answer = answer.unwrap_or_else(|error| {
                    tracing::warn!(%error, "no suggestions for a path");
                    None
                });
                let FetchSuggestionsResponse { suggestions, .. } = answer.unwrap_or_default();
                let choices = suggestions.iter().map(|suggestion| choice(suggestion, cx)).collect();
                this.suggestions = suggestions;
                this.picker.update(cx, |picker, cx| picker.set_choices(choices, nothing, cx));
            });
        })
        .detach();
    }
}

fn choice(suggestion: &SuggestionType, cx: &App) -> Choice {
    let config = AppState::config(cx);
    // `text/x-rust`, else `text/x-rus`, and so on until one has an icon.
    let kind = &suggestion.file_mimetype;
    let kinds = (1..=kind.len()).rev().filter_map(|end| kind.get(..end));
    let known = kinds.filter_map(|kind| config.mime_types.get(kind)).find(|kind| !kind.icon.is_empty());
    Choice {
        icon: known.map_or("file".into(), |kind| kind.icon.clone().into()),
        icon_color: known.and_then(|kind| theme::parse(&kind.color)),
        label: suggestion.display.clone().into(),
        matches: suggestion.match_pos.iter().filter_map(|at| usize::try_from(*at).ok()).collect(),
        current: false,
    }
}

impl Render for PathPicker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.picker.clone()
    }
}

/// Puts a path picker where Wave has it: hanging from the middle of the
/// pane's header.
pub fn hung(picker: &Entity<PathPicker>) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .px_2()
        .pb_2()
        .child(div().w(px(384.0)).max_w_full().max_h_full().flex().flex_col().child(picker.clone()))
}
