use editor::{Editor, actions::GoToSuperMethod};
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, div,
};
use language::{Buffer, BufferSnapshot};
use lsp::{LanguageServerId, Uri};
use project::{
    LspStore,
    lsp_store::{
        LspStoreEvent,
        metals_ext::{
            METALS_NAME, MetalsDidFocusTextDocument, MetalsStatusItem, MetalsStatusLevel,
            MetalsStatusType,
        },
    },
};
use serde_json::Value;
use ui::{
    Button, ButtonCommon, Clickable, Color, CommonAnimationExt as _, Icon, IconName, IconSize,
    LabelSize, Tooltip, h_flex,
};
use util::ResultExt as _;
use workspace::{HideStatusItem, StatusItemView, Workspace, item::ItemHandle};

use crate::lsp_log_view::OpenLanguageServerLogs;

const SYNC_FILE_CLIENT_COMMAND: &str = "metals.sync-file";
const SYNC_FILE_SERVER_COMMAND: &str = "file-sync";
const TOGGLE_LOGS_CLIENT_COMMAND: &str = "metals.toggle-logs";
const CLIENT_COMMAND_PREFIX: &str = "metals.";
const GOTO_SUPER_METHOD_SERVER_COMMAND: &str = "goto-super-method";

struct FocusedDocument {
    server_id: LanguageServerId,
    uri: Uri,
}

pub struct MetalsStatusIndicator {
    lsp_store: Entity<LspStore>,
    focused: Option<FocusedDocument>,
    _observe_active_editor: Option<Subscription>,
    _lsp_store_events: Subscription,
}

impl MetalsStatusIndicator {
    pub fn new(workspace: &Workspace, cx: &mut Context<Self>) -> Self {
        let lsp_store = workspace.project().read(cx).lsp_store();
        let lsp_store_events = cx.subscribe(&lsp_store, |this, _, event, cx| match event {
            LspStoreEvent::MetalsStatusChanged(_) => cx.notify(),
            LspStoreEvent::LanguageServerAdded(_, name, _) if *name == METALS_NAME => {
                this.focused = None;
                cx.notify();
            }
            LspStoreEvent::LanguageServerRemoved(server_id)
                if this
                    .focused
                    .as_ref()
                    .is_some_and(|focused| focused.server_id == *server_id) =>
            {
                this.focused = None;
                cx.notify();
            }
            _ => {}
        });
        Self {
            lsp_store,
            focused: None,
            _observe_active_editor: None,
            _lsp_store_events: lsp_store_events,
        }
    }

    fn update_focused_document(
        &mut self,
        editor: Entity<Editor>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.metals_document(&editor, cx);
        let changed = match (&focused, &self.focused) {
            (Some(new), Some(old)) => new.server_id != old.server_id || new.uri != old.uri,
            (None, None) => false,
            _ => true,
        };
        if !changed {
            return;
        }
        if let Some(focused) = &focused
            && let Some(server) = self
                .lsp_store
                .read(cx)
                .language_server_for_id(focused.server_id)
        {
            server
                .notify::<MetalsDidFocusTextDocument>(focused.uri.to_string())
                .log_err();
        }
        self.focused = focused;
        cx.notify();
    }

    fn metals_document(&self, editor: &Entity<Editor>, cx: &App) -> Option<FocusedDocument> {
        let buffer = editor.read(cx).active_buffer(cx)?;
        metals_document_for_buffer(&self.lsp_store, &buffer, cx)
    }

    fn run_command(&self, command: &str, window: &mut Window, cx: &mut App) {
        let Some(focused) = &self.focused else {
            return;
        };
        let (name, arguments) = parse_command(command);
        if name == TOGGLE_LOGS_CLIENT_COMMAND {
            window.dispatch_action(Box::new(OpenLanguageServerLogs), cx);
            return;
        }
        let (server_command, arguments) = if name == SYNC_FILE_CLIENT_COMMAND {
            (
                SYNC_FILE_SERVER_COMMAND.to_owned(),
                vec![Value::String(focused.uri.to_string())],
            )
        } else {
            (
                name.strip_prefix(CLIENT_COMMAND_PREFIX)
                    .unwrap_or(name)
                    .to_owned(),
                arguments,
            )
        };
        let Some(server) = self
            .lsp_store
            .read(cx)
            .language_server_for_id(focused.server_id)
        else {
            return;
        };
        cx.background_spawn(async move {
            server
                .request::<lsp::request::ExecuteCommand>(
                    lsp::ExecuteCommandParams {
                        command: server_command,
                        arguments,
                        ..Default::default()
                    },
                    lsp::DEFAULT_LSP_REQUEST_TIMEOUT,
                )
                .await
                .into_response()
                .log_err();
        })
        .detach();
    }

    fn status_button(
        &self,
        id: &'static str,
        item: &MetalsStatusItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let color = match item.level {
            MetalsStatusLevel::Info => Color::Muted,
            MetalsStatusLevel::Warning => Color::Warning,
            MetalsStatusLevel::Error => Color::Error,
        };
        let tooltip = item.tooltip.clone();
        let command = item.command.clone();
        let mut button = Button::new(id, item.text.clone())
            .label_size(LabelSize::Small)
            .color(color);
        if let Some((icon, spinning)) = item.icon.as_deref().and_then(icon_for_codicon) {
            let icon = Icon::new(icon).size(IconSize::XSmall).color(color);
            button = button.start_icon(if spinning {
                icon.with_rotate_animation(2)
            } else {
                icon
            });
        }
        if let Some(tooltip) = tooltip {
            button = button.tooltip(Tooltip::text(tooltip));
        }
        button.on_click(cx.listener(move |this, _, window, cx| {
            if let Some(command) = &command {
                this.run_command(command, window, cx);
            }
        }))
    }
}

fn metals_document_for_buffer(
    lsp_store: &Entity<LspStore>,
    buffer: &Entity<Buffer>,
    cx: &App,
) -> Option<FocusedDocument> {
    let file = buffer.read(cx).file()?.clone();
    let worktree_id = file.worktree_id(cx);
    let abs_path = file.as_local()?.abs_path(cx);
    let server_id = lsp_store
        .read(cx)
        .language_server_statuses
        .iter()
        .find(|(_, status)| status.name == METALS_NAME && status.worktree == Some(worktree_id))
        .map(|(server_id, _)| *server_id)?;
    let uri = Uri::from_file_path(&abs_path).ok()?;
    Some(FocusedDocument { server_id, uri })
}

fn enclosing_definition_name(snapshot: &BufferSnapshot, offset: usize) -> Option<usize> {
    let mut node = snapshot.syntax_ancestor(offset..offset)?;
    loop {
        let name_field = match node.kind() {
            "function_definition" | "function_declaration" => Some("name"),
            "val_definition" | "val_declaration" | "var_definition" | "var_declaration" => {
                Some("pattern")
            }
            _ => None,
        };
        if let Some(name) = name_field.and_then(|field| node.child_by_field_name(field)) {
            return Some(name.start_byte());
        }
        node = node.parent()?;
    }
}

fn go_to_super_method(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(editor) = workspace.active_item_as::<Editor>(cx) else {
        return;
    };
    let editor = editor.read(cx);
    let multibuffer = editor.buffer().read(cx);
    let snapshot = multibuffer.snapshot(cx);
    let Some((anchor, _)) =
        snapshot.anchor_to_buffer_anchor(editor.selections.newest_anchor().head())
    else {
        return;
    };
    let Some(buffer) = multibuffer.buffer(anchor.buffer_id) else {
        return;
    };
    let buffer_snapshot = buffer.read(cx).snapshot();
    let cursor = buffer_snapshot.summary_for_anchor::<usize>(&anchor);
    let target = enclosing_definition_name(&buffer_snapshot, cursor).unwrap_or(cursor);
    let position = buffer_snapshot.offset_to_point_utf16(target);
    let lsp_store = workspace.project().read(cx).lsp_store();
    let Some(document) = metals_document_for_buffer(&lsp_store, &buffer, cx) else {
        return;
    };
    let Some(server) = lsp_store
        .read(cx)
        .language_server_for_id(document.server_id)
    else {
        return;
    };
    let arguments = vec![serde_json::json!({
        "textDocument": { "uri": document.uri.to_string() },
        "position": { "line": position.row, "character": position.column },
    })];
    cx.background_spawn(async move {
        server
            .request::<lsp::request::ExecuteCommand>(
                lsp::ExecuteCommandParams {
                    command: GOTO_SUPER_METHOD_SERVER_COMMAND.to_owned(),
                    arguments,
                    ..Default::default()
                },
                lsp::DEFAULT_LSP_REQUEST_TIMEOUT,
            )
            .await
            .into_response()
            .log_err();
    })
    .detach();
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &GoToSuperMethod, _, cx| {
            go_to_super_method(workspace, cx)
        });
    })
    .detach();
}

fn parse_command(command: &str) -> (&str, Vec<Value>) {
    match command.split_once('?') {
        Some((name, arguments)) => {
            let arguments = match serde_json::from_str::<Value>(arguments) {
                Ok(Value::Array(arguments)) => arguments,
                Ok(argument) => vec![argument],
                Err(_) => Vec::new(),
            };
            (name, arguments)
        }
        None => (command, Vec::new()),
    }
}

fn icon_for_codicon(codicon: &str) -> Option<(IconName, bool)> {
    let (name, spinning) = match codicon.split_once('~') {
        Some((name, modifier)) => (name, modifier == "spin"),
        None => (codicon, false),
    };
    let icon = match name {
        "check" | "pass" => IconName::Check,
        "sync" | "loading" | "refresh" => IconName::ArrowCircle,
        "alert" | "warning" => IconName::Warning,
        "error" | "circle-slash" => IconName::XCircle,
        _ => return None,
    };
    Some((icon, spinning))
}

impl Render for MetalsStatusIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(focused) = &self.focused else {
            return div().hidden().into_any_element();
        };
        let Some(status) = self
            .lsp_store
            .read(cx)
            .metals_statuses
            .get(&focused.server_id)
        else {
            return div().hidden().into_any_element();
        };
        let sync = status.sync_by_document.get(focused.uri.as_str()).cloned();
        let items = [
            (
                "metals-status-metals",
                status.items.get(&MetalsStatusType::Metals).cloned(),
            ),
            (
                "metals-status-bsp",
                status.items.get(&MetalsStatusType::Bsp).cloned(),
            ),
            (
                "metals-status-module",
                status.items.get(&MetalsStatusType::Module).cloned(),
            ),
            ("metals-status-sync", sync),
        ];
        let mut row = h_flex().gap_1();
        for (id, item) in items {
            if let Some(item) = item {
                row = row.child(self.status_button(id, &item, cx));
            }
        }
        row.into_any_element()
    }
}

impl StatusItemView for MetalsStatusIndicator {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = active_pane_item.and_then(|item| item.downcast::<Editor>()) {
            self._observe_active_editor =
                Some(cx.observe_in(&editor, window, Self::update_focused_document));
            self.update_focused_document(editor, window, cx);
        } else {
            self._observe_active_editor = None;
            self.focused = None;
            cx.notify();
        }
    }

    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        None
    }
}

pub fn workspace_status_item(
    workspace: &Workspace,
    cx: &mut Context<Workspace>,
) -> Entity<MetalsStatusIndicator> {
    cx.new(|cx| MetalsStatusIndicator::new(workspace, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::sync::Arc;

    const SCALA: &str = "trait Generator {\n  def transition(seconds: Int): Int\n}\n\nobject Impl extends Generator {\n  val limit: Int = 3\n\n  override def transition(\n    seconds: Int,\n  ): Int =\n    seconds * limit\n}\n";

    fn offset_of(needle: &str) -> usize {
        SCALA.find(needle).unwrap()
    }

    #[gpui::test]
    fn super_method_target_is_the_enclosing_definition_name(cx: &mut TestAppContext) {
        let language = Arc::new(language::Language::new(
            grammars::load_config("scala"),
            Some(tree_sitter_scala::LANGUAGE.into()),
        ));
        let buffer = cx.new(|cx| Buffer::local(SCALA, cx).with_language(language, cx));
        cx.run_until_parked();
        let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
        let transition_name = offset_of("transition(\n");

        for cursor in [
            offset_of("override"),
            offset_of("def transition(\n"),
            transition_name + 3,
            offset_of("seconds: Int,"),
            offset_of("seconds * limit"),
        ] {
            assert_eq!(
                enclosing_definition_name(&snapshot, cursor),
                Some(transition_name),
                "cursor at {cursor}"
            );
        }
        assert_eq!(
            enclosing_definition_name(&snapshot, offset_of("limit: Int")),
            Some(offset_of("limit: Int"))
        );
        assert_eq!(
            enclosing_definition_name(&snapshot, offset_of("object Impl")),
            None
        );
    }

    #[test]
    fn commands_with_arguments_are_parsed() {
        assert_eq!(parse_command("doctor-run"), ("doctor-run", Vec::new()));
        assert_eq!(
            parse_command("metals.sync-file?[\"compile\"]"),
            ("metals.sync-file", vec![Value::String("compile".into())])
        );
        assert_eq!(
            parse_command("metals.goto?\"x\""),
            ("metals.goto", vec![Value::String("x".into())])
        );
    }

    #[test]
    fn codicons_map_to_icons() {
        assert_eq!(
            icon_for_codicon("sync~spin"),
            Some((IconName::ArrowCircle, true))
        );
        assert_eq!(icon_for_codicon("check"), Some((IconName::Check, false)));
        assert_eq!(icon_for_codicon("unknown-icon"), None);
    }
}
