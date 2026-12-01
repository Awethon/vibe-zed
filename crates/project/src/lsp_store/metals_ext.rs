use collections::HashMap;
use gpui::{SharedString, WeakEntity};
use lsp::{LanguageServer, LanguageServerName};
use serde::{Deserialize, Serialize};

use crate::{LanguageServerShowDocumentRequest, LspStore, LspStoreEvent};

const GOTO_LOCATION_CLIENT_COMMAND: &str = "metals-goto-location";
const MODEL_REFRESH_CLIENT_COMMAND: &str = "metals-model-refresh";

pub const METALS_NAME: LanguageServerName = LanguageServerName::new_static("metals");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetalsStatusType {
    Metals,
    Bsp,
    Module,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetalsStatusLevel {
    #[default]
    Info,
    Warning,
    Error,
}

impl MetalsStatusLevel {
    fn parse(level: Option<&str>) -> Self {
        match level {
            Some("warn" | "warning") => Self::Warning,
            Some("error") => Self::Error,
            _ => Self::Info,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetalsStatusItem {
    pub text: SharedString,
    pub icon: Option<SharedString>,
    pub level: MetalsStatusLevel,
    pub tooltip: Option<SharedString>,
    pub command: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MetalsStatus {
    pub items: HashMap<MetalsStatusType, MetalsStatusItem>,
    pub sync_by_document: HashMap<String, MetalsStatusItem>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct MetalsStatusParams {
    text: Option<String>,
    level: Option<String>,
    hide: Option<bool>,
    tooltip: Option<String>,
    command: Option<String>,
    command_tooltip: Option<String>,
    status_type: Option<MetalsStatusType>,
}

#[derive(Debug, Deserialize, Serialize)]
struct MetalsSyncStatusParams {
    document: String,
    status: String,
    kind: Option<String>,
    text: Option<String>,
    tooltip: Option<String>,
    command: Option<String>,
}

enum MetalsStatusNotification {}

impl lsp::notification::Notification for MetalsStatusNotification {
    type Params = MetalsStatusParams;
    const METHOD: &'static str = "metals/status";
}

enum MetalsSyncStatusNotification {}

impl lsp::notification::Notification for MetalsSyncStatusNotification {
    type Params = MetalsSyncStatusParams;
    const METHOD: &'static str = "metals/syncStatus";
}

enum MetalsExecuteClientCommand {}

impl lsp::notification::Notification for MetalsExecuteClientCommand {
    type Params = lsp::ExecuteCommandParams;
    const METHOD: &'static str = "metals/executeClientCommand";
}

fn goto_location(arguments: &[serde_json::Value]) -> Option<lsp::Location> {
    serde_json::from_value(arguments.first()?.clone()).ok()
}

pub enum MetalsDidFocusTextDocument {}

impl lsp::notification::Notification for MetalsDidFocusTextDocument {
    type Params = String;
    const METHOD: &'static str = "metals/didFocusTextDocument";
}

const MAX_MEMBER_ACCESS_GAP: usize = 64;

const PRIMITIVE_TYPES: [&str; 9] = [
    "Int", "Long", "Short", "Byte", "Char", "Float", "Double", "Boolean", "Unit",
];

#[derive(Clone, Debug, Default)]
pub struct MetalsTokenRefiner {
    class_like_types: Vec<u32>,
    method_type: Option<u32>,
    variable_type: Option<u32>,
    property_type: Option<u32>,
    static_modifier: u32,
}

impl MetalsTokenRefiner {
    pub fn from_legend(legend: &lsp::SemanticTokensLegend) -> Self {
        let type_index = |name: &str| {
            legend
                .token_types
                .iter()
                .position(|token_type| token_type.as_str() == name)
                .map(|index| index as u32)
        };
        let static_modifier = legend
            .token_modifiers
            .iter()
            .position(|modifier| modifier.as_str() == "static")
            .map_or(0, |index| 1 << index);
        Self {
            class_like_types: ["class", "interface", "enum", "type"]
                .into_iter()
                .filter_map(type_index)
                .collect(),
            method_type: type_index("method"),
            variable_type: type_index("variable"),
            property_type: type_index("property"),
            static_modifier,
        }
    }

    pub fn max_gap(&self) -> usize {
        MAX_MEMBER_ACCESS_GAP
    }

    pub fn leaves_to_syntax_highlighting(&self, token_type: u32, text: &str) -> bool {
        self.class_like_types.contains(&token_type) && PRIMITIVE_TYPES.contains(&text)
    }

    pub fn refine(
        &self,
        previous_type: Option<u32>,
        gap: &str,
        token_type: &mut u32,
        token_modifiers: &mut u32,
    ) {
        let is_method = Some(*token_type) == self.method_type;
        let is_variable = Some(*token_type) == self.variable_type;
        if !is_method && !is_variable {
            return;
        }
        let gap = gap
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<String>();
        if !gap.ends_with('.') {
            return;
        }
        let qualified_by_type = gap == "."
            && previous_type.is_some_and(|previous| self.class_like_types.contains(&previous));
        if qualified_by_type {
            *token_modifiers |= self.static_modifier;
        } else if is_variable && let Some(property_type) = self.property_type {
            *token_type = property_type;
        }
    }
}

fn split_codicons(text: &str) -> (String, Option<String>) {
    let mut plain = String::with_capacity(text.len());
    let mut first_icon = None;
    let mut rest = text;
    while let Some(start) = rest.find("$(") {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find(')') {
            Some(end) => {
                first_icon.get_or_insert_with(|| after[..end].to_owned());
                rest = &after[end + 1..];
            }
            None => {
                plain.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    plain.push_str(rest);
    (plain.trim().to_owned(), first_icon)
}

fn status_item(
    text: &str,
    level: MetalsStatusLevel,
    tooltip: Option<String>,
    command: Option<String>,
) -> Option<MetalsStatusItem> {
    let (text, icon) = split_codicons(text);
    if text.is_empty() && icon.is_none() {
        return None;
    }
    Some(MetalsStatusItem {
        text: text.into(),
        icon: icon.map(SharedString::from),
        level,
        tooltip: tooltip
            .map(|tooltip| tooltip.trim().to_owned())
            .filter(|tooltip| !tooltip.is_empty())
            .map(SharedString::from),
        command: command.filter(|command| !command.is_empty()),
    })
}

impl MetalsStatus {
    fn apply_status(&mut self, params: MetalsStatusParams) {
        let status_type = params.status_type.unwrap_or(MetalsStatusType::Metals);
        let item = if params.hide == Some(true) {
            None
        } else {
            status_item(
                params.text.as_deref().unwrap_or_default(),
                MetalsStatusLevel::parse(params.level.as_deref()),
                params.tooltip.or(params.command_tooltip),
                params.command,
            )
        };
        match item {
            Some(item) => {
                self.items.insert(status_type, item);
            }
            None => {
                self.items.remove(&status_type);
            }
        }
    }

    fn apply_sync_status(&mut self, params: MetalsSyncStatusParams) {
        let item = if params.status == "hidden" {
            None
        } else {
            status_item(
                params.text.as_deref().unwrap_or(params.status.as_str()),
                MetalsStatusLevel::parse(params.kind.as_deref()),
                params.tooltip,
                params.command,
            )
        };
        match item {
            Some(item) => {
                self.sync_by_document.insert(params.document, item);
            }
            None => {
                self.sync_by_document.remove(&params.document);
            }
        }
    }
}

pub fn register_notifications(lsp_store: WeakEntity<LspStore>, language_server: &LanguageServer) {
    if language_server.name() != METALS_NAME {
        return;
    }
    let server_id = language_server.server_id();

    language_server
        .on_notification::<MetalsStatusNotification, _>({
            let lsp_store = lsp_store.clone();
            move |params, cx| {
                lsp_store
                    .update(cx, |lsp_store, cx| {
                        lsp_store
                            .metals_statuses
                            .entry(server_id)
                            .or_default()
                            .apply_status(params);
                        cx.emit(LspStoreEvent::MetalsStatusChanged(server_id));
                    })
                    .ok();
            }
        })
        .detach();

    language_server
        .on_notification::<MetalsExecuteClientCommand, _>({
            let lsp_store = lsp_store.clone();
            move |params, cx| {
                lsp_store
                    .update(cx, |lsp_store, cx| match params.command.as_str() {
                        GOTO_LOCATION_CLIENT_COMMAND => {
                            let Some(location) = goto_location(&params.arguments) else {
                                log::warn!(
                                    "Metals sent {GOTO_LOCATION_CLIENT_COMMAND} without a location"
                                );
                                return;
                            };
                            let (response_channel, _) = async_channel::bounded(1);
                            cx.emit(LspStoreEvent::LanguageServerShowDocument(
                                LanguageServerShowDocumentRequest {
                                    uri: location.uri,
                                    external: false,
                                    take_focus: true,
                                    selection: Some(lsp::Range {
                                        start: location.range.start,
                                        end: location.range.start,
                                    }),
                                    response_channel,
                                },
                            ));
                        }
                        MODEL_REFRESH_CLIENT_COMMAND => {
                            lsp_store.refresh_code_lens(Some(server_id), cx);
                            lsp_store.refresh_semantic_tokens(server_id, cx);
                        }
                        other => log::debug!("Metals client command {other} is not handled"),
                    })
                    .ok();
            }
        })
        .detach();

    language_server
        .on_notification::<MetalsSyncStatusNotification, _>(move |params, cx| {
            lsp_store
                .update(cx, |lsp_store, cx| {
                    lsp_store
                        .metals_statuses
                        .entry(server_id)
                        .or_default()
                        .apply_sync_status(params);
                    cx.emit(LspStoreEvent::MetalsStatusChanged(server_id));
                })
                .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metals_legend() -> lsp::SemanticTokensLegend {
        lsp::SemanticTokensLegend {
            token_types: ["class", "method", "variable", "property", "parameter"]
                .into_iter()
                .map(|name| lsp::SemanticTokenType::new(name))
                .collect(),
            token_modifiers: ["readonly", "static"]
                .into_iter()
                .map(|name| lsp::SemanticTokenModifier::new(name))
                .collect(),
        }
    }

    #[test]
    fn members_of_types_become_static_and_field_accesses_become_properties() {
        let refiner = MetalsTokenRefiner::from_legend(&metals_legend());
        let (class, method, variable, property, parameter) = (0, 1, 2, 3, 4);
        let (readonly, static_) = (1, 2);
        let refined = |previous: Option<u32>, gap: &str, token_type: u32| {
            let (mut token_type, mut modifiers) = (token_type, readonly);
            refiner.refine(previous, gap, &mut token_type, &mut modifiers);
            (token_type, modifiers)
        };

        assert_eq!(
            refined(Some(class), ".", variable),
            (variable, readonly | static_)
        );
        assert_eq!(
            refined(Some(class), ".", method),
            (method, readonly | static_)
        );
        assert_eq!(
            refined(Some(class), "\n      .", method),
            (method, readonly | static_)
        );
        assert_eq!(refined(Some(variable), ".", variable), (property, readonly));
        assert_eq!(refined(Some(class), ").", variable), (property, readonly));
        assert_eq!(refined(Some(variable), ".", method), (method, readonly));
        assert_eq!(refined(Some(class), " = ", variable), (variable, readonly));
        assert_eq!(refined(None, "", variable), (variable, readonly));
        assert_eq!(refined(Some(class), ".", parameter), (parameter, readonly));
    }

    #[test]
    fn primitive_types_are_left_to_syntax_highlighting() {
        let refiner = MetalsTokenRefiner::from_legend(&metals_legend());
        let (class, variable) = (0, 2);
        assert!(refiner.leaves_to_syntax_highlighting(class, "Int"));
        assert!(refiner.leaves_to_syntax_highlighting(class, "Boolean"));
        assert!(!refiner.leaves_to_syntax_highlighting(class, "String"));
        assert!(!refiner.leaves_to_syntax_highlighting(variable, "Int"));
    }

    #[test]
    fn goto_location_reads_the_location_argument() {
        let location = goto_location(&[serde_json::json!({
            "uri": "file:///p/Base.scala",
            "range": {
                "start": { "line": 3, "character": 6 },
                "end": { "line": 3, "character": 10 }
            }
        })])
        .unwrap();
        assert_eq!(location.uri.as_str(), "file:///p/Base.scala");
        assert_eq!(location.range.start, lsp::Position::new(3, 6));
        assert!(goto_location(&[]).is_none());
    }

    #[test]
    fn codicons_are_split_from_the_text() {
        assert_eq!(
            split_codicons("$(sync~spin) Syncing"),
            ("Syncing".to_owned(), Some("sync~spin".to_owned()))
        );
        assert_eq!(
            split_codicons("hello_0e5ba4fdf8 "),
            ("hello_0e5ba4fdf8".to_owned(), None)
        );
        assert_eq!(
            split_codicons("broken $(icon"),
            ("broken $(icon".to_owned(), None)
        );
    }

    #[test]
    fn statuses_are_kept_per_type_and_removed_when_hidden() {
        let mut status = MetalsStatus::default();
        status.apply_status(
            serde_json::from_value(serde_json::json!({
                "text": "hello_0e5ba4fdf8 ",
                "level": "info",
                "show": true,
                "tooltip": "No errors for the build target.",
                "command": "doctor-run",
                "statusType": "module"
            }))
            .unwrap(),
        );
        status.apply_status(
            serde_json::from_value(serde_json::json!({ "text": "importing...", "level": "warn" }))
                .unwrap(),
        );
        let module = &status.items[&MetalsStatusType::Module];
        assert_eq!(module.text.as_ref(), "hello_0e5ba4fdf8");
        assert_eq!(module.command.as_deref(), Some("doctor-run"));
        assert_eq!(
            status.items[&MetalsStatusType::Metals].level,
            MetalsStatusLevel::Warning
        );

        status.apply_status(
            serde_json::from_value(serde_json::json!({ "text": "", "hide": true })).unwrap(),
        );
        assert!(!status.items.contains_key(&MetalsStatusType::Metals));
        assert!(status.items.contains_key(&MetalsStatusType::Module));
    }

    #[test]
    fn sync_status_is_kept_per_document() {
        let mut status = MetalsStatus::default();
        let synced = serde_json::json!({
            "document": "file:///p/A.scala",
            "status": "synced",
            "kind": "info",
            "text": "$(check) Synced",
            "tooltip": "Document is synced with build server. Click to sync again.\n",
            "command": "metals.sync-file"
        });
        status.apply_sync_status(serde_json::from_value(synced).unwrap());
        let item = &status.sync_by_document["file:///p/A.scala"];
        assert_eq!(item.text.as_ref(), "Synced");
        assert_eq!(item.icon.as_deref(), Some("check"));
        assert_eq!(
            item.tooltip.as_deref(),
            Some("Document is synced with build server. Click to sync again.")
        );

        status.apply_sync_status(
            serde_json::from_value(
                serde_json::json!({ "document": "file:///p/A.scala", "status": "hidden" }),
            )
            .unwrap(),
        );
        assert!(status.sync_by_document.is_empty());
    }
}
