use editor::Editor;
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Window, div,
};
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
            && let Some(server) = self.lsp_store.read(cx).language_server_for_id(focused.server_id)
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
        let file = buffer.read(cx).file()?.clone();
        let worktree_id = file.worktree_id(cx);
        let abs_path = file.as_local()?.abs_path(cx);
        let lsp_store = self.lsp_store.read(cx);
        let server_id = lsp_store
            .language_server_statuses
            .iter()
            .find(|(_, status)| status.name == METALS_NAME && status.worktree == Some(worktree_id))
            .map(|(server_id, _)| *server_id)?;
        let uri = Uri::from_file_path(&abs_path).ok()?;
        Some(FocusedDocument { server_id, uri })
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
        let Some(server) = self.lsp_store.read(cx).language_server_for_id(focused.server_id) else {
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
        let Some(status) = self.lsp_store.read(cx).metals_statuses.get(&focused.server_id) else {
            return div().hidden().into_any_element();
        };
        let sync = status.sync_by_document.get(focused.uri.as_str()).cloned();
        let items = [
            ("metals-status-metals", status.items.get(&MetalsStatusType::Metals).cloned()),
            ("metals-status-bsp", status.items.get(&MetalsStatusType::Bsp).cloned()),
            ("metals-status-module", status.items.get(&MetalsStatusType::Module).cloned()),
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
        assert_eq!(icon_for_codicon("sync~spin"), Some((IconName::ArrowCircle, true)));
        assert_eq!(icon_for_codicon("check"), Some((IconName::Check, false)));
        assert_eq!(icon_for_codicon("unknown-icon"), None);
    }
}
