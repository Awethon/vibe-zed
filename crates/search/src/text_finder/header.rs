use std::sync::Arc;

use gpui::{Div, Entity, Focusable as _, PathPromptOptions, WeakEntity};
use picker::{ErasedEditor, Picker};
use ui::{
    Checkbox, ContextMenu, DropdownMenu, DropdownStyle, IconButton, IconPosition, PopoverMenu,
    ToggleState, Tooltip, prelude::*,
};

use super::delegate::{Delegate, toggle_search_option};
use super::scope::{ContextFilter, NamedScope, ScopeKind};
use crate::SearchOption;

const ROW_HEIGHT_REMS: f32 = 2.5;
const SEARCH_FIELD_MIN_HEIGHT_REMS: f32 = 2.25;
const FILE_MASK_WIDTH_REMS: f32 = 8.;

impl Delegate {
    pub(crate) fn render_find_header(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Div {
        let colors = cx.theme().colors();
        v_flex()
            .bg(colors.panel_background)
            .child(self.render_title_row(cx))
            .child(self.render_search_field(editor, window, cx))
            .child(self.render_scope_row(window, cx))
            .child(ui::Divider::horizontal())
    }

    fn render_title_row(&self, cx: &mut Context<Picker<Self>>) -> Div {
        let picker = cx.entity().downgrade();
        let summary = self.active_query.as_ref().map(|_| {
            let matches = self.matches.len();
            let files = self.unique_files.len();
            format!(
                "{matches} {} in {files} {}",
                if matches == 1 { "match" } else { "matches" },
                if files == 1 { "file" } else { "files" }
            )
        });
        let filter = self.scope.context_filter;
        h_flex()
            .h(rems(ROW_HEIGHT_REMS))
            .px_3()
            .gap_3()
            .child(Label::new("Find in Files").weight(gpui::FontWeight::BOLD))
            .children(summary.map(|summary| Label::new(summary).color(Color::Muted)))
            .child(div().flex_1())
            .child(
                Checkbox::new(
                    "text-finder-file-mask-enabled",
                    ToggleState::from(self.scope.file_mask_enabled),
                )
                .label("File mask:")
                .on_click(cx.listener(|picker, _: &ToggleState, window, cx| {
                    picker.delegate.scope.file_mask_enabled =
                        !picker.delegate.scope.file_mask_enabled;
                    picker.refresh(window, cx);
                })),
            )
            .children(self.file_mask_editor.clone().map(|mask_editor| {
                div()
                    .w(rems(FILE_MASK_WIDTH_REMS))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().editor_background)
                    .child(mask_editor)
            }))
            .child(
                PopoverMenu::new("text-finder-context-filter")
                    .trigger_with_tooltip(
                        IconButton::new("text-finder-context-filter-button", IconName::Filter)
                            .icon_size(IconSize::Small)
                            .toggle_state(filter != ContextFilter::Anywhere),
                        Tooltip::text("Filter Search Results"),
                    )
                    .menu(move |window, cx| {
                        let picker = picker.clone();
                        Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                            for option in ContextFilter::ORDER {
                                let picker = picker.clone();
                                menu = menu.toggleable_entry(
                                    option.label(),
                                    option == filter,
                                    IconPosition::Start,
                                    None,
                                    move |window, cx| {
                                        update_scope(&picker, window, cx, |delegate| {
                                            delegate.scope.context_filter = option
                                        });
                                    },
                                );
                            }
                            menu
                        }))
                    }),
            )
    }

    fn render_search_field(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Div {
        let colors = cx.theme().colors();
        let query_editor = self.query_editor.clone();
        let has_query = query_editor
            .as_ref()
            .is_some_and(|editor| !editor.read(cx).text(cx).is_empty());
        let option_button = |option: SearchOption, cx: &mut Context<Picker<Self>>| {
            let options = option.as_options();
            IconButton::new(("text-finder-option", option as usize), option.icon())
                .icon_size(IconSize::Small)
                .toggle_state(self.search_options.contains(options))
                .tooltip(Tooltip::text(option.label()))
                .on_click(cx.listener(move |picker, _, window, cx| {
                    toggle_search_option(picker, options, window, cx);
                }))
        };
        div().px_2().pb_1p5().child(
            h_flex()
                .min_h(rems(SEARCH_FIELD_MIN_HEIGHT_REMS))
                .px_2()
                .py_1()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(colors.text_accent)
                .bg(colors.editor_background)
                .child(
                    Icon::new(IconName::MagnifyingGlass)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(div().flex_1().min_w_0().child(editor.render(window, cx)))
                .when(has_query, |this| {
                    let query_editor = query_editor.clone();
                    this.child(
                        IconButton::new("text-finder-clear", IconName::Close)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .tooltip(Tooltip::text("Clear"))
                            .on_click(move |_, window, cx| {
                                if let Some(editor) = &query_editor {
                                    editor.update(cx, |editor, cx| editor.clear(window, cx));
                                }
                            }),
                    )
                })
                .child({
                    let query_editor = query_editor.clone();
                    IconButton::new("text-finder-new-line", IconName::Return)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text("New Line (Shift+Enter)"))
                        .on_click(move |_, window, cx| {
                            if let Some(editor) = &query_editor {
                                editor.update(cx, |editor, cx| editor.insert("\n", window, cx));
                                window.focus(&editor.focus_handle(cx), cx);
                            }
                        })
                })
                .child(option_button(SearchOption::CaseSensitive, cx))
                .child(option_button(SearchOption::Regex, cx)),
        )
    }

    fn render_scope_row(&self, window: &mut Window, cx: &mut Context<Picker<Self>>) -> Div {
        let picker = cx.entity().downgrade();
        let colors = cx.theme().colors();
        let selected_bg = colors.element_selected;
        let hover_bg = colors.ghost_element_hover;
        let tabs = ScopeKind::ORDER.map(|kind| {
            let active = kind == self.scope.kind;
            div()
                .id(SharedString::from(format!("text-finder-scope-{kind:?}")))
                .px_2()
                .py_0p5()
                .rounded_sm()
                .cursor_pointer()
                .when(active, |this| this.bg(selected_bg))
                .hover(|style| style.bg(hover_bg))
                .child(Label::new(kind.label()))
                .on_click(cx.listener(move |picker, _, window, cx| {
                    picker.delegate.scope.kind = kind;
                    picker.refresh(window, cx);
                }))
        });
        h_flex()
            .h(rems(ROW_HEIGHT_REMS))
            .px_3()
            .pb_1p5()
            .gap_1()
            .children(tabs)
            .child(div().w_4())
            .children(self.render_scope_selector(picker, window, cx))
    }

    fn render_scope_selector(
        &self,
        picker: WeakEntity<Picker<Self>>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        match self.scope.kind {
            ScopeKind::InProject => None,
            ScopeKind::Module => {
                let modules = self.scope_inputs.modules.clone();
                let label = self
                    .scope
                    .module
                    .clone()
                    .unwrap_or_else(|| "No modules found".to_string());
                Some(
                    scope_dropdown("text-finder-module", label, modules, picker, window, cx, {
                        |delegate, module| delegate.scope.module = Some(module)
                    })
                    .into_any_element(),
                )
            }
            ScopeKind::Directory => {
                let directories = self.scope_inputs.directories.clone();
                let label = self
                    .scope
                    .directory
                    .clone()
                    .unwrap_or_else(|| "Choose a directory".to_string());
                let project = self.project(cx).clone();
                let browse_picker = picker.clone();
                Some(
                    h_flex()
                        .gap_1()
                        .child(scope_dropdown(
                            "text-finder-directory",
                            label,
                            directories,
                            picker,
                            window,
                            cx,
                            |delegate, directory| delegate.scope.directory = Some(directory),
                        ))
                        .child(
                            IconButton::new("text-finder-browse-directory", IconName::Ellipsis)
                                .icon_size(IconSize::Small)
                                .tooltip(Tooltip::text("Choose a Directory"))
                                .on_click(move |_, window, cx| {
                                    browse_for_directory(
                                        browse_picker.clone(),
                                        project.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .into_any_element(),
                )
            }
            ScopeKind::Named => {
                let current = self.scope.named;
                Some(
                    DropdownMenu::new(
                        "text-finder-named-scope",
                        current.label(),
                        ContextMenu::build(window, cx, move |mut menu, _, _| {
                            for scope in NamedScope::ORDER {
                                let picker = picker.clone();
                                menu = menu.toggleable_entry(
                                    scope.label(),
                                    scope == current,
                                    IconPosition::Start,
                                    None,
                                    move |window, cx| {
                                        update_scope(&picker, window, cx, |delegate| {
                                            delegate.scope.named = scope
                                        });
                                    },
                                );
                            }
                            menu
                        }),
                    )
                    .style(DropdownStyle::Outlined)
                    .into_any_element(),
                )
            }
        }
    }
}

fn scope_dropdown(
    id: &'static str,
    label: String,
    choices: Vec<String>,
    picker: WeakEntity<Picker<Delegate>>,
    window: &mut Window,
    cx: &mut App,
    apply: impl Fn(&mut Delegate, String) + Copy + 'static,
) -> DropdownMenu {
    let selected = label.clone();
    DropdownMenu::new(
        id,
        label,
        ContextMenu::build(window, cx, move |mut menu, _, _| {
            for choice in choices {
                let picker = picker.clone();
                let toggled = choice == selected;
                let value = choice.clone();
                menu = menu.toggleable_entry(
                    choice,
                    toggled,
                    IconPosition::Start,
                    None,
                    move |window, cx| {
                        let value = value.clone();
                        update_scope(&picker, window, cx, move |delegate| apply(delegate, value));
                    },
                );
            }
            menu
        }),
    )
    .style(DropdownStyle::Outlined)
}

fn update_scope(
    picker: &WeakEntity<Picker<Delegate>>,
    window: &mut Window,
    cx: &mut App,
    change: impl FnOnce(&mut Delegate),
) {
    picker
        .update(cx, |picker, cx| {
            change(&mut picker.delegate);
            picker.refresh(window, cx);
        })
        .ok();
}

fn browse_for_directory(
    picker: WeakEntity<Picker<Delegate>>,
    project: Entity<project::Project>,
    window: &mut Window,
    cx: &mut App,
) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: None,
    });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(abs_path) = paths.into_iter().next() else {
                return;
            };
            cx.update(|window, cx| {
                let full_paths = project.read(cx).visible_worktrees(cx).count() > 1;
                let Some((worktree, relative)) = project.read(cx).find_worktree(&abs_path, cx)
                else {
                    return;
                };
                let directory = super::scope_path(
                    worktree.read(cx).root_name().as_unix_str(),
                    relative.as_unix_str(),
                    full_paths,
                );
                update_scope(&picker, window, cx, move |delegate| {
                    if !delegate.scope_inputs.directories.contains(&directory) {
                        delegate
                            .scope_inputs
                            .directories
                            .insert(0, directory.clone());
                    }
                    delegate.scope.directory = Some(directory);
                });
            })
            .ok();
        })
        .detach();
}
