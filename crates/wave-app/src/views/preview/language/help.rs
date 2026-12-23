//! The help as GPUI Kit's editor asks for it.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{
    CompletionProvider, DefinitionProvider, EditorState, HoverProvider, Rope, RopeExt as _, highlight_characters,
};
use gpui_kit::*;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, CompletionTriggerKind, Documentation,
    Hover, HoverContents, LocationLink, MarkupContent, MarkupKind, TextEdit, Uri,
};

use super::{Language, MAX_TEXT};

/// Who types on makes the last question needless before it is worked on.
const PAUSE: Duration = Duration::from_millis(40);
const MENU_WIDTH: Pixels = px(420.0);

pub struct Help(Arc<Language>);

/// Gives an editor all the help there is for the language.
pub fn connect(editor: &mut EditorState, language: &Arc<Language>) {
    let help = Rc::new(Help(Arc::clone(language)));
    let lsp = editor.lsp_mut();
    lsp.completion_provider = Some(help.clone());
    lsp.hover_provider = Some(help.clone());
    lsp.definition_provider = Some(help);
    lsp.completion_menu.max_width = MENU_WIDTH;
    lsp.set_completion_highlighter(Rc::new(highlight_characters));
}

pub fn to_lsp(text: &Rope, range: &Range<usize>) -> lsp_types::Range {
    lsp_types::Range { start: text.offset_to_position(range.start), end: text.offset_to_position(range.end) }
}

impl Help {
    /// Works on an answer where it holds nobody up.
    fn ask<T: Send + 'static>(
        &self,
        text: &Rope,
        waits: bool,
        cx: &App,
        answer: impl FnOnce(&Language, &str) -> Option<T> + Send + 'static,
    ) -> Task<Option<T>> {
        if text.len() > MAX_TEXT {
            return Task::ready(None);
        }
        let (language, text, clock) = (Arc::clone(&self.0), text.clone(), cx.background_executor().clone());
        cx.background_spawn(async move {
            if waits {
                clock.timer(PAUSE).await;
            }
            answer(&language, &text.to_string())
        })
    }
}

impl CompletionProvider for Help {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        context: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let is_typed = context.trigger_kind == CompletionTriggerKind::TRIGGER_CHARACTER;
        let found = self.ask(text, is_typed, cx, move |language, text| {
            let found = language.complete(text, offset)?;
            // Without a letter only a sign asks for something.
            let has_sign = text[..offset].ends_with(['.', ':', '@', '<', '/', '"', '\'', '$', '%', '#', '-', '&']);
            (!is_typed || has_sign || found.range.start < offset).then_some(found)
        });
        let text = text.clone();
        cx.background_spawn(async move {
            let Some(found) = found.await else { return Ok(CompletionResponse::Array(Vec::new())) };
            let range = to_lsp(&text, &found.range);
            let items = found.suggestions.into_iter().map(|suggestion| CompletionItem {
                kind: Some(suggestion.kind),
                detail: Some(suggestion.detail).filter(|detail| !detail.is_empty()),
                documentation: Some(suggestion.about).filter(|about| !about.is_empty()).map(|about| {
                    Documentation::MarkupContent(MarkupContent { kind: MarkupKind::Markdown, value: about })
                }),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: suggestion.insert })),
                label: suggestion.label,
                ..Default::default()
            });
            Ok(CompletionResponse::Array(items.collect()))
        })
    }

    fn is_completion_trigger(&self, _: usize, typed: &str, _: &mut App) -> bool {
        // Not while a whole text is pasted, and not after a new line.
        let mut chars = typed.chars();
        let (Some(first), rest) = (chars.next(), chars.as_str()) else { return false };
        let signs = match self.0.name {
            "json" => "\":@-_",
            "css" | "scss" | "less" => "-_:@$.#%!&",
            "html" => "<\"-_/:@$.",
            "javascript" | "typescript" | "tsx" => "._$",
            _ => "_",
        };
        // The second quote closes itself.
        let is_one =
            rest.is_empty() || (rest == typed.get(..first.len_utf8()).unwrap_or_default() && "\"'".contains(first));
        is_one && (first.is_alphanumeric() || signs.contains(first))
    }
}

impl HoverProvider for Help {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<Result<Option<Hover>>> {
        let about = self.ask(text, false, cx, move |language, text| language.about(text, offset));
        let text = text.clone();
        cx.background_spawn(async move {
            Ok(about.await.map(|about| Hover {
                contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: about.text }),
                range: Some(to_lsp(&text, &about.range)),
            }))
        })
    }
}

impl DefinitionProvider for Help {
    fn definitions(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<Result<Vec<LocationLink>>> {
        let found = self.ask(text, false, cx, move |language, text| language.definition(text, offset));
        let text = text.clone();
        cx.background_spawn(async move {
            // The kit stays in the text unless the address is one of the web.
            let link = |(from, to): (Range<usize>, Range<usize>)| LocationLink {
                origin_selection_range: Some(to_lsp(&text, &from)),
                target_uri: "file:///".parse::<Uri>().expect("an address"),
                target_range: to_lsp(&text, &to),
                target_selection_range: to_lsp(&text, &to),
            };
            Ok(found.await.map(link).into_iter().collect())
        })
    }
}
