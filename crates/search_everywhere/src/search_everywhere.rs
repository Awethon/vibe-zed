use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{self, AtomicBool},
    },
};

use command_palette::humanize_action_name;
use command_palette_hooks::CommandPaletteFilter;
use editor::{Bias, Editor, SelectionEffects, scroll::Autoscroll};
use file_icons::FileIcons;
use fuzzy::StringMatchCandidate;
use gpui::{
    Action, AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    Pixels, SharedString, Subscription, Task, WeakEntity, Window,
};
use picker::{ErasedEditor, Picker, PickerDelegate};
use project::{
    Candidates, PathMatchCandidateSet, Project, ProjectPath, Symbol, WorktreeId,
    lsp_store::SymbolLocation,
};
use schemars::JsonSchema;
use serde::Deserialize;
use ui::{
    Checkbox, Divider, HighlightedLabel, Icon, IconName, IconSize, ListItem, ListItemSpacing,
    ToggleState, Tooltip, prelude::*,
};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

const MAX_RECENT_FILES: usize = 30;
const MAX_FILE_MATCHES: usize = 100;
const MAX_SYMBOL_MATCHES: usize = 200;
const MAX_ACTION_MATCHES: usize = 100;
const ALL_TAB_LIMITS: [usize; 4] = [8, 8, 8, 4];
const DEPENDENCY_SOURCES_PREFIX: &str = ".metals/readonly/dependencies/";
const METALS_DIRECTORY_PREFIX: &str = ".metals/";
const POPUP_WIDTH: Pixels = px(760.);
const POPUP_MAX_HEIGHT: Pixels = px(620.);
const POPUP_VIEWPORT_HEIGHT_FRACTION: f32 = 0.6;
const POPUP_WITH_PREVIEW_MAX_HEIGHT: Pixels = px(940.);
const POPUP_WITH_PREVIEW_VIEWPORT_HEIGHT_FRACTION: f32 = 0.85;
const RESULTS_HEIGHT_WITH_PREVIEW: Pixels = px(360.);
const MODAL_LAYER_TOP_OFFSET_REMS: f32 = 5.;
const TABS_ROW_HEIGHT_REMS: f32 = 2.5;
const SEARCH_FIELD_HEIGHT_REMS: f32 = 2.25;
const SEARCH_BAR_AND_TABS_HEIGHT_REMS: f32 = TABS_ROW_HEIGHT_REMS + SEARCH_FIELD_HEIGHT_REMS + 1.;
const FOOTER_HEIGHT_REMS: f32 = 2.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    #[default]
    All,
    Classes,
    Files,
    Symbols,
    Actions,
}

impl Tab {
    const ORDER: [Tab; 5] = [
        Tab::All,
        Tab::Classes,
        Tab::Files,
        Tab::Symbols,
        Tab::Actions,
    ];

    fn next(self) -> Self {
        let index = Self::ORDER.iter().position(|tab| *tab == self).unwrap_or(0);
        Self::ORDER[(index + 1) % Self::ORDER.len()]
    }

    fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Classes => "Classes",
            Tab::Files => "Files",
            Tab::Symbols => "Symbols",
            Tab::Actions => "Actions",
        }
    }
}

/// Opens one popup that searches classes, files, symbols and actions, like IntelliJ's Search Everywhere.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = search_everywhere)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    #[serde(default)]
    pub tab: Tab,
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, action: &Toggle, window, cx| {
            toggle(workspace, action.tab, window, cx)
        });
    })
    .detach();
}

fn toggle(workspace: &mut Workspace, tab: Tab, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(search_everywhere) = workspace.active_modal::<SearchEverywhere>(cx) {
        let picker = search_everywhere.read(cx).picker.clone();
        picker.update(cx, |picker, cx| {
            if picker.delegate.tab == tab {
                cx.emit(DismissEvent);
            } else {
                picker.delegate.tab = tab;
                picker.refresh(window, cx);
            }
        });
        return;
    }

    let filter = CommandPaletteFilter::try_global(cx);
    let actions = window
        .available_actions(cx)
        .into_iter()
        .filter(|action| !filter.is_some_and(|filter| filter.is_hidden(&**action)))
        .map(|action| {
            (
                SharedString::from(humanize_action_name(action.name())),
                action,
            )
        })
        .collect();
    let recent_files = workspace
        .recent_navigation_history(Some(MAX_RECENT_FILES), cx)
        .into_iter()
        .map(|(project_path, _)| project_path)
        .collect();
    let delegate = SearchEverywhereDelegate {
        workspace: cx.entity().downgrade(),
        project: workspace.project().clone(),
        previous_focus: window.focused(cx),
        tab,
        include_libraries: false,
        actions,
        recent_files,
        entries: Vec::new(),
        selected: 0,
        search_id: 0,
        cancel_flag: Arc::new(AtomicBool::new(false)),
        preview_visible: false,
    };
    workspace.toggle_modal(window, cx, move |window, cx| {
        SearchEverywhere::new(delegate, window, cx)
    });
}

struct SearchEverywhere {
    picker: Entity<Picker<SearchEverywhereDelegate>>,
    _picker_dismissed: Subscription,
}

impl SearchEverywhere {
    fn new(
        delegate: SearchEverywhereDelegate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base_rem = window.rem_size();
        let footer_height = base_rem * FOOTER_HEIGHT_REMS;
        let list_height = popup_height(window, false)
            - base_rem * SEARCH_BAR_AND_TABS_HEIGHT_REMS
            - footer_height;
        let height_with_preview = popup_height(window, true) - footer_height;
        let preview_height = height_with_preview - RESULTS_HEIGHT_WITH_PREVIEW;
        let preview_viewport_fraction = preview_height / window.viewport_size().height;
        let preview = picker_preview::editor_preview(delegate.project.clone(), window, cx);
        let picker = cx.new(|cx| {
            Picker::uniform_list_with_preview(delegate, preview, window, cx)
                .embedded()
                .initial_width(rems(POPUP_WIDTH / base_rem))
                .max_height(rems(list_height / base_rem))
                .preview_shape(
                    rems(height_with_preview / base_rem),
                    preview_viewport_fraction,
                )
        });
        let picker_dismissed =
            cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent));
        Self {
            picker,
            _picker_dismissed: picker_dismissed,
        }
    }
}

fn popup_height(window: &Window, with_preview: bool) -> Pixels {
    let viewport_height = window.viewport_size().height;
    if with_preview {
        (viewport_height * POPUP_WITH_PREVIEW_VIEWPORT_HEIGHT_FRACTION)
            .min(POPUP_WITH_PREVIEW_MAX_HEIGHT)
    } else {
        (viewport_height * POPUP_VIEWPORT_HEIGHT_FRACTION).min(POPUP_MAX_HEIGHT)
    }
}

impl ModalView for SearchEverywhere {}

impl EventEmitter<DismissEvent> for SearchEverywhere {}

impl Focusable for SearchEverywhere {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for SearchEverywhere {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview_visible = self.picker.read(cx).is_preview_visible();
        if self.picker.read(cx).delegate.preview_visible != preview_visible {
            self.picker.update(cx, |picker, _| {
                picker.delegate.preview_visible = preview_visible
            });
        }
        let height = popup_height(window, preview_visible);
        let top_margin = ((window.viewport_size().height - height) / 2.
            - window.rem_size() * MODAL_LAYER_TOP_OFFSET_REMS)
            .max(px(0.));
        let colors = cx.theme().colors();
        let path = self.picker.read(cx).delegate.selected_path(cx);
        v_flex()
            .mt(top_margin)
            .w(POPUP_WIDTH)
            .h(height)
            .elevation_3(cx)
            .bg(colors.editor_background)
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.picker.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(rems(FOOTER_HEIGHT_REMS))
                    .px_2()
                    .gap_2()
                    .bg(colors.panel_background)
                    .border_t_1()
                    .border_color(colors.border)
                    .child(div().flex_1().min_w_0().children(path.map(|path| {
                        Label::new(path)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate()
                    })))
                    .child(
                        Button::new("search-everywhere-open-in-split", "Open in right split")
                            .label_size(LabelSize::Small)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(menu::SecondaryConfirm.boxed_clone(), cx)
                            }),
                    ),
            )
    }
}

#[derive(Clone)]
enum Entry {
    File {
        path: ProjectPath,
        name: SharedString,
        directory: SharedString,
        positions: Vec<usize>,
    },
    Symbol {
        symbol: Symbol,
        text: SharedString,
        container: SharedString,
        location: SharedString,
        positions: Vec<usize>,
    },
    Action {
        index: usize,
        positions: Vec<usize>,
    },
}

pub struct SearchEverywhereDelegate {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    previous_focus: Option<FocusHandle>,
    tab: Tab,
    include_libraries: bool,
    actions: Vec<(SharedString, Box<dyn Action>)>,
    recent_files: Vec<ProjectPath>,
    entries: Vec<Entry>,
    selected: usize,
    search_id: usize,
    cancel_flag: Arc<AtomicBool>,
    preview_visible: bool,
}

fn all_tab_entries<T>(sections: [Vec<T>; 4]) -> Vec<T> {
    sections
        .into_iter()
        .zip(ALL_TAB_LIMITS)
        .flat_map(|(section, limit)| section.into_iter().take(limit))
        .collect()
}

fn is_class_kind(kind: language::SymbolKind) -> bool {
    use language::SymbolKind::*;
    matches!(kind, Class | Interface | Enum | Struct | Object | Module)
}

fn kind_badge(kind: language::SymbolKind) -> Option<(&'static str, u32)> {
    use language::SymbolKind::*;
    match kind {
        Class | Struct => Some(("C", 0x548af7)),
        Interface => Some(("T", 0x5fb865)),
        Object | Module => Some(("O", 0xe5a93a)),
        Enum | EnumMember => Some(("E", 0xb189f5)),
        Method | Function | Constructor => Some(("m", 0xf75464)),
        Field | Property | Variable | Constant => Some(("f", 0xb189f5)),
        TypeParameter => Some(("t", 0x5fb865)),
        _ => None,
    }
}

fn render_kind_badge(letter: &'static str, color: u32) -> AnyElement {
    div()
        .flex_none()
        .size(rems(0.875))
        .rounded_full()
        .bg(gpui::rgb(color))
        .flex()
        .items_center()
        .justify_center()
        .text_color(gpui::rgb(0x1e1f22))
        .text_size(rems(0.5625))
        .font_weight(gpui::FontWeight::BOLD)
        .child(letter)
        .into_any_element()
}

fn dependency_name(path: &str) -> Option<&str> {
    path.strip_prefix(DEPENDENCY_SOURCES_PREFIX)?
        .split('/')
        .next()
        .filter(|name| !name.is_empty())
}

fn split_file_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((directory, name)) => (directory, name),
        None => ("", path),
    }
}

fn name_positions(full_path: &str, positions: &[usize]) -> Vec<usize> {
    let name_start = full_path.rfind('/').map_or(0, |slash| slash + 1);
    positions
        .iter()
        .filter(|position| **position >= name_start)
        .map(|position| position - name_start)
        .collect()
}

impl SearchEverywhereDelegate {
    fn is_library_symbol(&self, symbol: &Symbol, cx: &App) -> bool {
        match &symbol.path {
            SymbolLocation::InProject(project_path) => {
                project_path
                    .path
                    .as_unix_str()
                    .starts_with(METALS_DIRECTORY_PREFIX)
                    || self
                        .project
                        .read(cx)
                        .entry_for_path(project_path, cx)
                        .is_none_or(|entry| entry.is_ignored)
            }
            SymbolLocation::OutsideProject { .. } => true,
        }
    }

    fn symbol_location(symbol: &Symbol) -> SharedString {
        match &symbol.path {
            SymbolLocation::InProject(project_path) => {
                let path = project_path.path.as_unix_str();
                match dependency_name(path) {
                    Some(dependency) => dependency.to_string().into(),
                    None => {
                        let (_, name) = split_file_path(path);
                        format!("{name}:{}", symbol.range.start.0.row + 1).into()
                    }
                }
            }
            SymbolLocation::OutsideProject { abs_path, .. } => abs_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
        }
    }

    fn recent_file_entries(&self, cx: &App) -> Vec<Entry> {
        let project = self.project.read(cx);
        self.recent_files
            .iter()
            .filter(|path| project.entry_for_path(path, cx).is_some())
            .map(|path| {
                let (directory, name) = split_file_path(path.path.as_unix_str());
                Entry::File {
                    path: path.clone(),
                    name: name.to_string().into(),
                    directory: directory.to_string().into(),
                    positions: Vec::new(),
                }
            })
            .collect()
    }

    fn action_entries(&self, query: &str, cx: &mut Context<Picker<Self>>) -> Vec<Entry> {
        if query.is_empty() {
            return (0..self.actions.len())
                .map(|index| Entry::Action {
                    index,
                    positions: Vec::new(),
                })
                .collect();
        }
        let candidates = self
            .actions
            .iter()
            .enumerate()
            .map(|(index, (name, _))| StringMatchCandidate::new(index, name))
            .collect::<Vec<_>>();
        cx.foreground_executor()
            .block_on(fuzzy::match_strings(
                &candidates,
                query,
                false,
                true,
                MAX_ACTION_MATCHES,
                &Default::default(),
                cx.background_executor().clone(),
            ))
            .into_iter()
            .map(|string_match| Entry::Action {
                index: string_match.candidate_id,
                positions: string_match.positions,
            })
            .collect()
    }

    fn file_search(&self, query: &str, cx: &mut Context<Picker<Self>>) -> Task<Vec<Entry>> {
        let worktrees = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .collect::<Vec<_>>();
        let include_root_name = worktrees.len() > 1;
        let candidate_sets = worktrees
            .iter()
            .map(|worktree| PathMatchCandidateSet {
                snapshot: worktree.read(cx).snapshot(),
                include_ignored: false,
                include_root_name,
                candidates: Candidates::Files,
            })
            .collect::<Vec<_>>();
        let query = query.to_string();
        let cancel_flag = self.cancel_flag.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, _| {
            fuzzy_nucleo::match_path_sets(
                candidate_sets.as_slice(),
                &query,
                &None,
                fuzzy_nucleo::PathMatchOptions {
                    max_results: fuzzy_nucleo::MaxResults::limit::<MAX_FILE_MATCHES>(),
                    cancel_flag: Some(&cancel_flag),
                    ..Default::default()
                },
                executor,
            )
            .await
            .into_iter()
            .map(|path_match| {
                let full_path = path_match.path_prefix.join(&path_match.path);
                let full_path = full_path.as_unix_str();
                let (directory, name) = split_file_path(full_path);
                Entry::File {
                    path: ProjectPath {
                        worktree_id: WorktreeId::from_usize(path_match.worktree_id),
                        path: path_match.path.clone(),
                    },
                    name: name.to_string().into(),
                    directory: directory.to_string().into(),
                    positions: name_positions(full_path, &path_match.positions),
                }
            })
            .collect()
        })
    }

    fn symbol_entries(
        &self,
        query: &str,
        symbols: Vec<Symbol>,
        cx: &mut Context<Picker<Self>>,
    ) -> (Vec<Entry>, Vec<Entry>) {
        let candidates = symbols
            .iter()
            .enumerate()
            .filter(|(_, symbol)| self.include_libraries || !self.is_library_symbol(symbol, cx))
            .map(|(index, symbol)| StringMatchCandidate::new(index, symbol.label.filter_text()))
            .collect::<Vec<_>>();
        let matches = cx.foreground_executor().block_on(fuzzy::match_strings(
            &candidates,
            query,
            false,
            true,
            MAX_SYMBOL_MATCHES,
            &Default::default(),
            cx.background_executor().clone(),
        ));
        let mut classes = Vec::new();
        let mut members = Vec::new();
        for string_match in matches {
            let symbol = symbols[string_match.candidate_id].clone();
            let entry = Entry::Symbol {
                text: symbol.label.filter_text().to_string().into(),
                container: symbol
                    .container_name
                    .as_deref()
                    .unwrap_or_default()
                    .trim_end_matches('.')
                    .to_string()
                    .into(),
                location: Self::symbol_location(&symbol),
                positions: string_match.positions,
                symbol,
            };
            if let Entry::Symbol { symbol, .. } = &entry
                && is_class_kind(symbol.kind)
            {
                classes.push(entry);
            } else {
                members.push(entry);
            }
        }
        (classes, members)
    }

    fn selected_path(&self, cx: &App) -> Option<SharedString> {
        let project = self.project.read(cx);
        let path_style = project.path_style(cx);
        match self.entries.get(self.selected)? {
            Entry::File { path, .. } => {
                let worktree = project.worktree_for_id(path.worktree_id, cx)?;
                Some(
                    worktree
                        .read(cx)
                        .absolutize(&path.path)
                        .to_string_lossy()
                        .into_owned()
                        .into(),
                )
            }
            Entry::Symbol { symbol, .. } => match &symbol.path {
                SymbolLocation::InProject(project_path) => {
                    Some(project_path.path.display(path_style).into_owned().into())
                }
                SymbolLocation::OutsideProject { abs_path, .. } => {
                    Some(abs_path.to_string_lossy().into_owned().into())
                }
            },
            Entry::Action { .. } => None,
        }
    }

    fn open_symbol(&self, symbol: Symbol, secondary: bool, window: &mut Window, cx: &mut App) {
        let buffer = self.project.update(cx, |project, cx| {
            project.open_buffer_for_symbol(&symbol, cx)
        });
        let workspace = self.workspace.clone();
        window
            .spawn(cx, async move |cx| {
                let buffer = buffer.await?;
                workspace.update_in(cx, |workspace, window, cx| {
                    let position = buffer
                        .read(cx)
                        .clip_point_utf16(symbol.range.start, Bias::Left);
                    let pane = if secondary {
                        workspace.adjacent_pane(window, cx)
                    } else {
                        workspace.active_pane().clone()
                    };
                    let editor = workspace.open_project_item::<Editor>(
                        secondary.then_some(pane),
                        buffer,
                        true,
                        true,
                        true,
                        true,
                        window,
                        cx,
                    );
                    editor.update(cx, |editor, cx| {
                        let snapshot = editor.buffer().read(cx).snapshot(cx);
                        let Some(buffer_snapshot) = snapshot.as_singleton() else {
                            return;
                        };
                        let anchor = buffer_snapshot.anchor_before(position);
                        let Some(anchor) = snapshot.anchor_in_buffer(anchor) else {
                            return;
                        };
                        editor.change_selections(
                            SelectionEffects::scroll(Autoscroll::center()).unfold(),
                            window,
                            cx,
                            |selections| selections.select_ranges([anchor..anchor]),
                        );
                    });
                })?;
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }
}

impl PickerDelegate for SearchEverywhereDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "search everywhere"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Search everywhere".into()
    }

    fn match_count(&self) -> usize {
        self.entries.len()
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn set_selected_index(
        &mut self,
        index: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected = index;
    }

    fn confirm_completion(
        &mut self,
        query: String,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<String> {
        self.tab = self.tab.next();
        Some(query)
    }

    fn update_matches(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        self.search_id += 1;
        let search_id = self.search_id;
        self.cancel_flag.store(true, atomic::Ordering::Release);
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let query = query.trim().to_string();
        let tab = self.tab;

        if query.is_empty() {
            self.entries = match tab {
                Tab::All | Tab::Files => self.recent_file_entries(cx),
                Tab::Actions => self.action_entries("", cx),
                Tab::Classes | Tab::Symbols => Vec::new(),
            };
            self.selected = 0;
            return Task::ready(());
        }

        let actions = if matches!(tab, Tab::All | Tab::Actions) {
            self.action_entries(&query, cx)
        } else {
            Vec::new()
        };
        let files = matches!(tab, Tab::All | Tab::Files).then(|| self.file_search(&query, cx));
        let symbols = matches!(tab, Tab::All | Tab::Classes | Tab::Symbols).then(|| {
            self.project
                .update(cx, |project, cx| project.symbols(&query, cx))
        });

        cx.spawn_in(window, async move |picker, cx| {
            let files = match files {
                Some(files) => files.await,
                None => Vec::new(),
            };
            let symbols = match symbols {
                Some(symbols) => symbols.await.log_err().unwrap_or_default(),
                None => Vec::new(),
            };
            picker
                .update(cx, |picker, cx| {
                    let delegate = &mut picker.delegate;
                    if delegate.search_id != search_id {
                        return;
                    }
                    let (classes, members) = delegate.symbol_entries(&query, symbols, cx);
                    delegate.entries = match tab {
                        Tab::All => all_tab_entries([classes, files, members, actions]),
                        Tab::Classes => classes,
                        Tab::Files => files,
                        Tab::Symbols => members,
                        Tab::Actions => actions,
                    };
                    delegate.selected = 0;
                    cx.notify();
                })
                .ok();
        })
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return;
        };
        match entry {
            Entry::File { path, .. } => {
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        let open = if secondary {
                            workspace.split_path(path, window, cx)
                        } else {
                            workspace.open_path(path, None, true, window, cx)
                        };
                        open.detach_and_log_err(cx);
                    });
                }
                cx.emit(DismissEvent);
            }
            Entry::Symbol { symbol, .. } => {
                self.open_symbol(symbol, secondary, window, cx);
                cx.emit(DismissEvent);
            }
            Entry::Action { index, .. } => {
                let Some((_, action)) = self.actions.get(index) else {
                    return;
                };
                let action = action.boxed_clone();
                if let Some(previous_focus) = &self.previous_focus {
                    window.focus(previous_focus, cx);
                }
                cx.emit(DismissEvent);
                window.dispatch_action(action, cx);
            }
        }
    }

    fn dismissed(&mut self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {}

    fn render_footer(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        Some(div().into_any_element())
    }

    fn preview_layout_changed(&mut self, _layout_is_horizontal: bool) {}

    fn try_get_preview_data_for_match(&self, cx: &App) -> Option<picker::PreviewUpdate> {
        match self.entries.get(self.selected)? {
            Entry::File { path, .. } => {
                let worktree = self
                    .project
                    .read(cx)
                    .worktree_for_id(path.worktree_id, cx)?;
                Some(picker::PreviewUpdate::from_path(
                    worktree.read(cx).absolutize(&path.path),
                ))
            }
            Entry::Symbol { symbol, .. } => {
                Some(picker::PreviewUpdate::from_symbol(symbol.clone()))
            }
            Entry::Action { .. } => None,
        }
    }

    fn render_editor(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        let colors = cx.theme().colors();
        let accent = colors.text_accent;
        let hover = colors.ghost_element_hover;
        let tabs = Tab::ORDER.map(|tab| {
            let active = tab == self.tab;
            div()
                .id(SharedString::from(format!("search-everywhere-tab-{tab:?}")))
                .h_full()
                .px_3()
                .flex()
                .items_center()
                .relative()
                .cursor_pointer()
                .hover(|style| style.bg(hover))
                .child(Label::new(tab.label()))
                .when(active, |this| {
                    this.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_1()
                            .right_1()
                            .h(px(3.))
                            .rounded_full()
                            .bg(accent),
                    )
                })
                .on_click(cx.listener(move |picker, _, window, cx| {
                    picker.delegate.tab = tab;
                    picker.refresh(window, cx);
                }))
        });
        let preview_visible = self.preview_visible;
        Some(
            v_flex()
                .bg(colors.panel_background)
                .child(
                    h_flex()
                        .h(rems(TABS_ROW_HEIGHT_REMS))
                        .pl_3()
                        .pr_2()
                        .gap_1()
                        .children(tabs)
                        .child(div().flex_1())
                        .child(
                            Checkbox::new(
                                "search-everywhere-include-libraries",
                                ToggleState::from(self.include_libraries),
                            )
                            .label("Include non-project items")
                            .on_click(cx.listener(
                                |picker, _: &ToggleState, window, cx| {
                                    picker.delegate.include_libraries =
                                        !picker.delegate.include_libraries;
                                    picker.refresh(window, cx);
                                },
                            )),
                        )
                        .child(
                            IconButton::new("search-everywhere-preview", IconName::DiffUnified)
                                .icon_size(IconSize::Small)
                                .toggle_state(preview_visible)
                                .tooltip(Tooltip::text("Preview"))
                                .on_click(move |_, window, cx| {
                                    if preview_visible {
                                        window.dispatch_action(
                                            picker::SetPreviewHidden.boxed_clone(),
                                            cx,
                                        )
                                    } else {
                                        window.dispatch_action(
                                            picker::SetPreviewBelow.boxed_clone(),
                                            cx,
                                        )
                                    }
                                }),
                        ),
                )
                .child(
                    div().px_2().py_1p5().child(
                        h_flex()
                            .h(rems(SEARCH_FIELD_HEIGHT_REMS))
                            .px_2()
                            .gap_2()
                            .rounded_md()
                            .border_1()
                            .border_color(accent)
                            .bg(colors.editor_background)
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(div().flex_1().child(editor.render(window, cx))),
                    ),
                )
                .child(Divider::horizontal()),
        )
    }

    fn render_match(
        &self,
        index: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let (icon, name, positions, secondary, trailing) = match self.entries.get(index)? {
            Entry::File {
                name,
                directory,
                positions,
                ..
            } => (
                FileIcons::get_icon(Path::new(name.as_ref()), cx)
                    .map(Icon::from_path)
                    .unwrap_or_else(|| Icon::new(IconName::File))
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
                name.clone(),
                positions.clone(),
                directory.clone(),
                SharedString::default(),
            ),
            Entry::Symbol {
                symbol,
                text,
                container,
                location,
                positions,
            } => (
                match kind_badge(symbol.kind) {
                    Some((letter, color)) => render_kind_badge(letter, color),
                    None => Icon::new(IconName::Code)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .into_any_element(),
                },
                text.clone(),
                positions.clone(),
                container.clone(),
                location.clone(),
            ),
            Entry::Action { index, positions } => (
                Icon::new(IconName::Command)
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
                self.actions.get(*index)?.0.clone(),
                positions.clone(),
                SharedString::default(),
                SharedString::default(),
            ),
        };
        Some(
            ListItem::new(index)
                .inset(true)
                .spacing(ListItemSpacing::Dense)
                .toggle_state(selected)
                .start_slot(icon)
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .child(HighlightedLabel::new(name, positions))
                        .child(
                            Label::new(secondary)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                )
                .end_slot(
                    Label::new(trailing)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_trait_and_companion_object_get_different_badges() {
        let class = kind_badge(language::SymbolKind::Class);
        let object = kind_badge(language::SymbolKind::Object);
        let trait_badge = kind_badge(language::SymbolKind::Interface);
        assert_eq!(class.map(|badge| badge.0), Some("C"));
        assert_eq!(object.map(|badge| badge.0), Some("O"));
        assert_eq!(trait_badge.map(|badge| badge.0), Some("T"));
    }

    #[test]
    fn tab_cycles_through_all_tabs() {
        let mut tab = Tab::All;
        let mut visited = Vec::new();
        for _ in 0..Tab::ORDER.len() {
            visited.push(tab);
            tab = tab.next();
        }
        assert_eq!(visited, Tab::ORDER);
        assert_eq!(tab, Tab::All);
    }

    #[test]
    fn all_tab_takes_the_top_of_each_section_in_order() {
        let entries = all_tab_entries([
            (0..20).map(|i| format!("class{i}")).collect(),
            vec!["file0".to_string()],
            Vec::new(),
            (0..10).map(|i| format!("action{i}")).collect(),
        ]);
        assert_eq!(entries.len(), ALL_TAB_LIMITS[0] + 1 + ALL_TAB_LIMITS[3]);
        assert_eq!(entries[0], "class0");
        assert_eq!(entries[ALL_TAB_LIMITS[0]], "file0");
        assert_eq!(
            entries.last().unwrap(),
            &format!("action{}", ALL_TAB_LIMITS[3] - 1)
        );
    }

    #[test]
    fn dependency_sources_are_named_by_their_jar() {
        assert_eq!(
            dependency_name(
                ".metals/readonly/dependencies/fs2-io_2.13-3.14.0-sources.jar/fs2/io/net/Socket.scala"
            ),
            Some("fs2-io_2.13-3.14.0-sources.jar")
        );
        assert_eq!(dependency_name("domain/src/main/scala/A.scala"), None);
    }

    #[test]
    fn match_positions_are_kept_only_inside_the_file_name() {
        assert_eq!(
            name_positions("domain/src/Video.scala", &[0, 11, 12]),
            vec![0, 1]
        );
        assert_eq!(name_positions("Video.scala", &[0, 2]), vec![0, 2]);
    }

    #[test]
    fn only_types_count_as_classes() {
        assert!(is_class_kind(language::SymbolKind::Class));
        assert!(is_class_kind(language::SymbolKind::Object));
        assert!(is_class_kind(language::SymbolKind::Interface));
        assert!(!is_class_kind(language::SymbolKind::Method));
        assert!(!is_class_kind(language::SymbolKind::Field));
    }
}
