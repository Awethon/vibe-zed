use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc};

use collections::HashMap;
use db::kvp::KeyValueStore;
use git::repository::{Branch, UpstreamTracking};
use gpui::{
    Action, AnyElement, App, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle,
    Focusable, Global, Pixels, Point, Render, SharedString, Subscription, Task, WeakEntity, Window,
    anchored, canvas, deferred, point,
};
use picker::{Picker, PickerDelegate};
use project::git_store::Repository;
use ui::{
    ContextMenu, Divider, HighlightedLabel, IconButton, ListItem, ListItemSpacing, Tooltip,
    prelude::*,
};
use util::ResultExt as _;
use workspace::{Toast, Workspace, notifications::NotificationId};

use crate::{
    branch_compare::BranchCompare,
    branch_diff::BranchDiff,
    branch_operations::{
        RECENT_BRANCH_LIMIT, RemoteFolder, checkout_and_rebase_command, checkout_revision_command,
        fuzzy_positions, merge_command, non_empty_lines, rebase_command, recent_branches,
        reflog_command, remote_tree, set_upstream_command, tags_command, update_branch_command,
    },
    git_panel::GitPanel,
};

const POPUP_WIDTH_REMS: f32 = 34.;
const POPUP_MAX_HEIGHT_REMS: f32 = 30.;
const FAVORITES_NAMESPACE: &str = "branches_popup_favorites";
const DEFAULT_FAVORITES: [&str; 2] = ["main", "master"];
const CURRENT_BRANCH_COLOR: u32 = 0xe5c07b;
const INCOMING_COLOR: u32 = 0x548af7;
const OUTGOING_COLOR: u32 = 0x5fb865;
const MAX_SEARCH_TAGS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Section {
    Recent,
    Local,
    Remote,
    Tags,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::Recent => "Recent",
            Section::Local => "Local",
            Section::Remote => "Remote",
            Section::Tags => "Tags",
        }
    }
}

struct CollapsedSections {
    sections: HashSet<Section>,
    folders: HashSet<String>,
}

impl Default for CollapsedSections {
    fn default() -> Self {
        Self {
            sections: HashSet::from_iter([Section::Local, Section::Remote, Section::Tags]),
            folders: HashSet::default(),
        }
    }
}

impl Global for CollapsedSections {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupAction {
    UpdateProject,
    Commit,
    Push,
    NewBranch,
    CheckoutRevision,
}

impl PopupAction {
    const ALL: [PopupAction; 5] = [
        PopupAction::UpdateProject,
        PopupAction::Commit,
        PopupAction::Push,
        PopupAction::NewBranch,
        PopupAction::CheckoutRevision,
    ];

    fn label(self) -> &'static str {
        match self {
            PopupAction::UpdateProject => "Update Project…",
            PopupAction::Commit => "Commit…",
            PopupAction::Push => "Push…",
            PopupAction::NewBranch => "New Branch…",
            PopupAction::CheckoutRevision => "Checkout Tag or Revision…",
        }
    }

    fn icon(self) -> Option<IconName> {
        match self {
            PopupAction::UpdateProject => Some(IconName::ArrowDown),
            PopupAction::Commit => Some(IconName::GitCommit),
            PopupAction::Push => Some(IconName::ArrowUpRight),
            PopupAction::NewBranch => Some(IconName::Plus),
            PopupAction::CheckoutRevision => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InputKind {
    NewBranch { from: Option<String> },
    Rename { branch: String },
    CheckoutRevision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    Browse,
    Input(InputKind),
    PickUpstream { branch: String },
}

#[derive(Clone, Debug)]
enum Row {
    Action(PopupAction),
    Separator,
    Section(Section, bool),
    Folder {
        key: String,
        label: String,
        depth: usize,
        collapsed: bool,
    },
    Branch {
        index: usize,
        label: String,
        depth: usize,
        positions: Vec<usize>,
    },
    Tag {
        name: String,
        positions: Vec<usize>,
    },
    Confirm(Option<String>),
    Upstream {
        name: String,
        positions: Vec<usize>,
    },
}

impl Row {
    fn is_selectable(&self) -> bool {
        !matches!(self, Row::Separator | Row::Confirm(None))
    }
}

struct OpenSubmenu {
    menu: Entity<ContextMenu>,
    position: Point<Pixels>,
    _dismissed: Subscription,
}

pub(crate) struct BranchesDelegate {
    workspace: WeakEntity<Workspace>,
    repository: Option<Entity<Repository>>,
    branches: Vec<Branch>,
    recent: Vec<String>,
    tags: Vec<String>,
    favorites: HashSet<String>,
    mode: Mode,
    query: String,
    rows: Vec<Row>,
    selected: usize,
    submenu: Option<OpenSubmenu>,
    row_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
}

pub struct BranchesPopup {
    picker: Entity<Picker<BranchesDelegate>>,
    _subscription: Subscription,
    _load: Task<()>,
}

impl BranchesPopup {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        repository: Option<Entity<Repository>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let favorites = load_favorites(repository.as_ref(), cx);
        let delegate = BranchesDelegate {
            workspace,
            repository: repository.clone(),
            branches: Vec::new(),
            recent: Vec::new(),
            tags: Vec::new(),
            favorites,
            mode: Mode::Browse,
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            submenu: None,
            row_bounds: Rc::default(),
        };
        let picker = cx.new(|cx| {
            Picker::list(delegate, window, cx)
                .embedded()
                .initial_width(rems(POPUP_WIDTH_REMS))
                .max_height(rems(POPUP_MAX_HEIGHT_REMS))
        });
        let subscription =
            cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent));
        let load = match repository {
            Some(repository) => load_branch_data(repository, picker.downgrade(), window, cx),
            None => Task::ready(()),
        };
        Self {
            picker,
            _subscription: subscription,
            _load: load,
        }
    }
}

fn load_branch_data(
    repository: Entity<Repository>,
    picker: WeakEntity<Picker<BranchesDelegate>>,
    window: &mut Window,
    cx: &mut Context<BranchesPopup>,
) -> Task<()> {
    let (branches, tags, reflog) = repository.update(cx, |repository, _| {
        (
            repository.branches(),
            repository.run_git_command(tags_command()),
            repository.run_git_command(reflog_command()),
        )
    });
    cx.spawn_in(window, async move |_, cx| {
        let branches = branches
            .await
            .ok()
            .and_then(|result| result.log_err())
            .map(|scan| scan.branches)
            .unwrap_or_default();
        let tags = tags
            .await
            .ok()
            .and_then(|result| result.log_err())
            .map(|output| non_empty_lines(&output))
            .unwrap_or_default();
        let reflog = reflog
            .await
            .ok()
            .and_then(|result| result.log_err())
            .unwrap_or_default();
        let local = branches
            .iter()
            .filter(|branch| !branch.is_remote())
            .map(|branch| branch.name().to_string())
            .collect::<HashSet<_>>();
        let recent = recent_branches(&reflog, &local, RECENT_BRANCH_LIMIT);
        picker
            .update_in(cx, |picker, window, cx| {
                picker.delegate.branches = branches;
                picker.delegate.tags = tags;
                picker.delegate.recent = recent;
                picker.refresh(window, cx);
            })
            .ok();
    })
}

impl EventEmitter<DismissEvent> for BranchesPopup {}

impl Focusable for BranchesPopup {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for BranchesPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let submenu = self
            .picker
            .read(cx)
            .delegate
            .submenu
            .as_ref()
            .map(|submenu| (submenu.menu.clone(), submenu.position));
        let has_submenu = submenu.is_some();
        v_flex()
            .key_context("BranchesPopup")
            .w(rems(POPUP_WIDTH_REMS))
            .elevation_3(cx)
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(move |_, _, _, cx| {
                if !has_submenu {
                    cx.emit(DismissEvent);
                }
            }))
            .child(self.picker.clone())
            .children(submenu.map(|(menu, position)| {
                deferred(anchored().position(position).child(menu)).with_priority(1)
            }))
    }
}

impl BranchesDelegate {
    fn current_branch(&self) -> Option<&Branch> {
        self.branches.iter().find(|branch| branch.is_head)
    }

    fn current_branch_name(&self) -> Option<String> {
        self.current_branch()
            .map(|branch| branch.name().to_string())
    }

    fn local_branch_index(&self, name: &str) -> Option<usize> {
        self.branches
            .iter()
            .position(|branch| !branch.is_remote() && branch.name() == name)
    }

    fn rebuild_rows(&mut self, cx: &App) {
        let query = self.query.trim().to_string();
        self.rows = match self.mode.clone() {
            Mode::Browse => self.browse_rows(&query, cx),
            Mode::Input(kind) => vec![Row::Confirm(self.input_label(&kind, &query))],
            Mode::PickUpstream { .. } => self.upstream_rows(&query),
        };
        self.selected = self.rows.iter().position(Row::is_selectable).unwrap_or(0);
    }

    fn input_label(&self, kind: &InputKind, query: &str) -> Option<String> {
        if query.is_empty() {
            return None;
        }
        let current = self
            .current_branch_name()
            .unwrap_or_else(|| "HEAD".to_string());
        Some(match kind {
            InputKind::NewBranch { from } => format!(
                "Create and check out '{query}' from '{}'",
                from.clone().unwrap_or(current)
            ),
            InputKind::Rename { branch } => format!("Rename '{branch}' to '{query}'"),
            InputKind::CheckoutRevision => format!("Check out '{query}'"),
        })
    }

    fn upstream_rows(&self, query: &str) -> Vec<Row> {
        self.branches
            .iter()
            .filter(|branch| branch.is_remote())
            .filter_map(|branch| {
                let name = branch.name().to_string();
                let positions = fuzzy_positions(query, &name)?;
                Some(Row::Upstream { name, positions })
            })
            .collect()
    }

    fn browse_rows(&self, query: &str, cx: &App) -> Vec<Row> {
        let collapsed = cx.try_global::<CollapsedSections>();
        let is_collapsed = |section: Section| {
            query.is_empty()
                && collapsed.is_some_and(|collapsed| collapsed.sections.contains(&section))
        };
        let mut rows = Vec::new();
        let actions = PopupAction::ALL
            .into_iter()
            .filter(|action| fuzzy_positions(query, action.label()).is_some())
            .map(Row::Action)
            .collect::<Vec<_>>();
        if !actions.is_empty() {
            rows.extend(actions);
            rows.push(Row::Separator);
        }

        if query.is_empty() && !self.recent.is_empty() {
            let collapsed = is_collapsed(Section::Recent);
            rows.push(Row::Section(Section::Recent, collapsed));
            if !collapsed {
                for name in &self.recent {
                    if let Some(index) = self.local_branch_index(name) {
                        rows.push(Row::Branch {
                            index,
                            label: name.clone(),
                            depth: 1,
                            positions: Vec::new(),
                        });
                    }
                }
            }
        }

        let mut local = self
            .branches
            .iter()
            .enumerate()
            .filter(|(_, branch)| !branch.is_remote())
            .filter_map(|(index, branch)| {
                let positions = fuzzy_positions(query, branch.name())?;
                Some((index, branch, positions))
            })
            .collect::<Vec<_>>();
        local.sort_by_key(|(_, branch, _)| {
            (
                !branch.is_head,
                !self.favorites.contains(branch.name()),
                branch.name().to_lowercase(),
            )
        });
        if !local.is_empty() {
            let collapsed = is_collapsed(Section::Local);
            rows.push(Row::Section(Section::Local, collapsed));
            if !collapsed {
                rows.extend(
                    local
                        .into_iter()
                        .map(|(index, branch, positions)| Row::Branch {
                            index,
                            label: branch.name().to_string(),
                            depth: 1,
                            positions,
                        }),
                );
            }
        }

        let remote = self
            .branches
            .iter()
            .enumerate()
            .filter(|(_, branch)| branch.is_remote() && !branch.name().ends_with("/HEAD"))
            .filter_map(|(index, branch)| {
                let positions = fuzzy_positions(query, branch.name())?;
                Some((index, branch, positions))
            })
            .collect::<Vec<_>>();
        if !remote.is_empty() {
            let collapsed = is_collapsed(Section::Remote);
            rows.push(Row::Section(Section::Remote, collapsed));
            if !collapsed {
                if query.is_empty() {
                    let tree = remote_tree(
                        remote
                            .iter()
                            .map(|(index, branch, _)| (*index, branch.name())),
                    );
                    let collapsed_folders = cx
                        .try_global::<CollapsedSections>()
                        .map(|collapsed| collapsed.folders.clone())
                        .unwrap_or_default();
                    push_folder_rows(&tree, "", 1, &collapsed_folders, &mut rows);
                } else {
                    rows.extend(
                        remote
                            .into_iter()
                            .map(|(index, branch, positions)| Row::Branch {
                                index,
                                label: branch.name().to_string(),
                                depth: 1,
                                positions,
                            }),
                    );
                }
            }
        }

        let tags = self
            .tags
            .iter()
            .filter_map(|name| {
                let positions = fuzzy_positions(query, name)?;
                Some(Row::Tag {
                    name: name.clone(),
                    positions,
                })
            })
            .take(if query.is_empty() {
                usize::MAX
            } else {
                MAX_SEARCH_TAGS
            })
            .collect::<Vec<_>>();
        if !tags.is_empty() {
            let collapsed = is_collapsed(Section::Tags);
            rows.push(Row::Section(Section::Tags, collapsed));
            if !collapsed {
                rows.extend(tags);
            }
        }
        rows
    }

    fn toggle_section(&mut self, section: Section, cx: &mut App) {
        let collapsed = cx.default_global::<CollapsedSections>();
        if !collapsed.sections.remove(&section) {
            collapsed.sections.insert(section);
        }
    }

    fn toggle_folder(&mut self, key: &str, cx: &mut App) {
        let collapsed = cx.default_global::<CollapsedSections>();
        if !collapsed.folders.remove(key) {
            collapsed.folders.insert(key.to_string());
        }
    }

    fn enter_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.mode = mode;
        self.submenu = None;
        cx.defer_in(window, |picker, window, cx| {
            picker.set_query("", window, cx);
            picker.refresh(window, cx);
            window.focus(&picker.focus_handle(cx), cx);
        });
    }

    fn open_submenu(
        &mut self,
        index: usize,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some(branch) = self.branches.get(index).cloned() else {
            return;
        };
        let position = self
            .row_bounds
            .borrow()
            .get(&row)
            .map(|bounds| point(bounds.right(), bounds.top()))
            .unwrap_or_else(|| window.mouse_position());
        let picker = cx.entity().downgrade();
        let current = self.current_branch_name();
        let is_favorite = self.favorites.contains(branch.name());
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            branch_menu(menu, &branch, current.as_deref(), is_favorite, picker)
        });
        let dismissed =
            cx.subscribe_in(&menu, window, |picker, _, _: &DismissEvent, window, cx| {
                picker.delegate.submenu = None;
                window.focus(&picker.focus_handle(cx), cx);
                cx.notify();
            });
        window.focus(&menu.focus_handle(cx), cx);
        self.submenu = Some(OpenSubmenu {
            menu,
            position,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    fn run_action(
        &mut self,
        action: PopupAction,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        match action {
            PopupAction::UpdateProject => dispatch_and_dismiss(git::Pull.boxed_clone(), window, cx),
            PopupAction::Commit => dispatch_and_dismiss(
                zed_actions::git_panel::ToggleFocus.boxed_clone(),
                window,
                cx,
            ),
            PopupAction::Push => dispatch_and_dismiss(git::Push.boxed_clone(), window, cx),
            PopupAction::NewBranch => {
                self.enter_mode(Mode::Input(InputKind::NewBranch { from: None }), window, cx)
            }
            PopupAction::CheckoutRevision => {
                self.enter_mode(Mode::Input(InputKind::CheckoutRevision), window, cx)
            }
        }
    }

    fn confirm_input(&mut self, kind: InputKind, cx: &mut Context<Picker<Self>>) {
        let value = self.query.trim().to_string();
        if value.is_empty() {
            return;
        }
        let Some(repository) = self.repository.clone() else {
            return;
        };
        let workspace = self.workspace.clone();
        match kind {
            InputKind::NewBranch { from } => {
                let task = repository.update(cx, |repository, _| {
                    repository.create_branch(value.clone(), from)
                });
                report_errors(task, workspace, format!("Creating branch '{value}'"), cx);
            }
            InputKind::Rename { branch } => {
                let task = repository.update(cx, |repository, _| {
                    repository.rename_branch(branch.clone(), value.clone())
                });
                report_errors(task, workspace, format!("Renaming '{branch}'"), cx);
            }
            InputKind::CheckoutRevision => {
                run_git(repository, checkout_revision_command(&value), workspace, cx);
            }
        }
        cx.emit(DismissEvent);
    }

    fn toggle_favorite(&mut self, name: String, cx: &mut Context<Picker<Self>>) {
        if !self.favorites.remove(&name) {
            self.favorites.insert(name);
        }
        store_favorites(self.repository.as_ref(), &self.favorites, cx);
        self.rebuild_rows(cx);
        cx.notify();
    }
}

fn push_folder_rows(
    folder: &RemoteFolder,
    prefix: &str,
    depth: usize,
    collapsed_folders: &HashSet<String>,
    rows: &mut Vec<Row>,
) {
    for (name, child) in &folder.folders {
        let key = format!("{prefix}{name}/");
        let collapsed = collapsed_folders.contains(&key);
        rows.push(Row::Folder {
            key: key.clone(),
            label: name.clone(),
            depth,
            collapsed,
        });
        if !collapsed {
            push_folder_rows(child, &key, depth + 1, collapsed_folders, rows);
        }
    }
    for (label, index) in &folder.branches {
        rows.push(Row::Branch {
            index: *index,
            label: label.clone(),
            depth,
            positions: Vec::new(),
        });
    }
}

fn branch_menu(
    menu: ContextMenu,
    branch: &Branch,
    current: Option<&str>,
    is_favorite: bool,
    picker: WeakEntity<Picker<BranchesDelegate>>,
) -> ContextMenu {
    let name = branch.name().to_string();
    let is_current = branch.is_head;
    let is_remote = branch.is_remote();
    let upstream = branch
        .upstream
        .as_ref()
        .map(|upstream| upstream.ref_name.to_string());
    let with = |operation: fn(
        &mut BranchesDelegate,
        &Branch,
        &mut Window,
        &mut Context<Picker<BranchesDelegate>>,
    )| {
        let picker = picker.clone();
        let branch = branch.clone();
        move |window: &mut Window, cx: &mut App| {
            picker
                .update(cx, |picker, cx| {
                    operation(&mut picker.delegate, &branch, window, cx)
                })
                .ok();
        }
    };

    let mut menu = menu;
    if !is_current {
        menu = menu.entry("Checkout", None, with(BranchesDelegate::checkout));
    }
    menu = menu.entry(
        format!("New Branch from '{name}'…"),
        None,
        with(BranchesDelegate::new_branch_from),
    );
    if let Some(current) = current.filter(|_| !is_current) {
        if !is_remote {
            menu = menu
                .entry(
                    format!("Checkout and Rebase onto '{current}'"),
                    None,
                    with(BranchesDelegate::checkout_and_rebase),
                )
                .entry(
                    "Checkout and Update",
                    None,
                    with(BranchesDelegate::checkout_and_update),
                );
        }
        menu = menu
            .separator()
            .entry(
                format!("Compare with '{current}'"),
                None,
                with(BranchesDelegate::compare),
            )
            .entry(
                "Show Diff with Working Tree",
                None,
                with(BranchesDelegate::diff_with_working_tree),
            )
            .separator()
            .entry(
                format!("Rebase '{current}' onto '{name}'"),
                None,
                with(BranchesDelegate::rebase_current_onto),
            )
            .entry(
                format!("Merge '{name}' into '{current}'"),
                None,
                with(BranchesDelegate::merge_into_current),
            );
    } else {
        menu = menu.separator().entry(
            "Show Diff with Working Tree",
            None,
            with(BranchesDelegate::diff_with_working_tree),
        );
    }
    if !is_remote {
        menu = menu
            .separator()
            .entry("Update", None, with(BranchesDelegate::update))
            .entry("Push…", None, with(BranchesDelegate::push))
            .entry(
                match &upstream {
                    Some(upstream) => format!(
                        "Tracked Branch '{}'…",
                        upstream.strip_prefix("refs/remotes/").unwrap_or(upstream)
                    ),
                    None => "Set Tracked Branch…".to_string(),
                },
                None,
                with(BranchesDelegate::pick_upstream),
            );
    }
    menu = menu.separator().entry(
        if is_favorite {
            "Remove from Favorites"
        } else {
            "Add to Favorites"
        },
        None,
        with(BranchesDelegate::toggle_favorite_entry),
    );
    if !is_remote {
        menu = menu.entry("Rename…", None, with(BranchesDelegate::rename));
    }
    if !is_current {
        menu = menu.entry("Delete", None, with(BranchesDelegate::delete));
    }
    menu
}

impl BranchesDelegate {
    fn repository_and_workspace(&self) -> Option<(Entity<Repository>, WeakEntity<Workspace>)> {
        Some((self.repository.clone()?, self.workspace.clone()))
    }

    fn checkout(&mut self, branch: &Branch, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        let name = branch.name().to_string();
        let task = repository.update(cx, |repository, _| repository.change_branch(name.clone()));
        report_errors(task, workspace, format!("Checking out '{name}'"), cx);
        cx.emit(DismissEvent);
    }

    fn new_branch_from(
        &mut self,
        branch: &Branch,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        self.enter_mode(
            Mode::Input(InputKind::NewBranch {
                from: Some(branch.name().to_string()),
            }),
            window,
            cx,
        );
    }

    fn checkout_and_rebase(
        &mut self,
        branch: &Branch,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let (Some((repository, workspace)), Some(current)) =
            (self.repository_and_workspace(), self.current_branch_name())
        else {
            return;
        };
        run_git(
            repository,
            checkout_and_rebase_command(branch.name(), &current),
            workspace,
            cx,
        );
        cx.emit(DismissEvent);
    }

    fn checkout_and_update(
        &mut self,
        branch: &Branch,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        let name = branch.name().to_string();
        let task = repository.update(cx, |repository, _| repository.change_branch(name.clone()));
        cx.spawn(async move |_, cx| match task.await {
            Ok(Ok(())) => {
                workspace
                    .update_in(cx, |_, window, cx| {
                        window.dispatch_action(git::Pull.boxed_clone(), cx)
                    })
                    .ok();
            }
            Ok(Err(error)) => show_error(&workspace, format!("Checking out '{name}'"), error, cx),
            Err(_) => {}
        })
        .detach();
        cx.emit(DismissEvent);
    }

    fn compare(&mut self, branch: &Branch, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let (Some((repository, workspace)), Some(current)) =
            (self.repository_and_workspace(), self.current_branch_name())
        else {
            return;
        };
        let branch = branch.name().to_string();
        workspace
            .update(cx, |workspace, cx| {
                BranchCompare::open(workspace, repository, branch, current, window, cx)
            })
            .ok();
        cx.emit(DismissEvent);
    }

    fn diff_with_working_tree(
        &mut self,
        branch: &Branch,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        let base: SharedString = branch.name().to_string().into();
        workspace
            .update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                BranchDiff::deploy_branch_diff_with_base_ref(
                    workspace, project, repository, base, None, None, window, cx,
                );
            })
            .ok();
        cx.emit(DismissEvent);
    }

    fn rebase_current_onto(
        &mut self,
        branch: &Branch,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        run_git(repository, rebase_command(branch.name()), workspace, cx);
        cx.emit(DismissEvent);
    }

    fn merge_into_current(
        &mut self,
        branch: &Branch,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        run_git(repository, merge_command(branch.name()), workspace, cx);
        cx.emit(DismissEvent);
    }

    fn update(&mut self, branch: &Branch, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if branch.is_head {
            dispatch_and_dismiss(git::Pull.boxed_clone(), window, cx);
            return;
        }
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        let upstream = branch
            .upstream
            .as_ref()
            .filter(|upstream| matches!(upstream.tracking, UpstreamTracking::Tracked(_)));
        let (Some(remote), Some(remote_branch)) = (
            upstream.and_then(|upstream| upstream.remote_name()),
            upstream.and_then(|upstream| upstream.branch_name()),
        ) else {
            show_message(
                &workspace,
                format!("'{}' has no tracked branch to update from", branch.name()),
                cx,
            );
            cx.emit(DismissEvent);
            return;
        };
        run_git(
            repository,
            update_branch_command(remote, remote_branch, branch.name()),
            workspace,
            cx,
        );
        cx.emit(DismissEvent);
    }

    fn push(&mut self, branch: &Branch, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if branch.is_head {
            dispatch_and_dismiss(git::Push.boxed_clone(), window, cx);
            return;
        }
        let branch = branch.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                if let Some(panel) = workspace.panel::<GitPanel>(cx) {
                    panel.update(cx, |panel, cx| {
                        panel.push_branch(branch, false, false, window, cx)
                    });
                }
            })
            .ok();
        cx.emit(DismissEvent);
    }

    fn pick_upstream(
        &mut self,
        branch: &Branch,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        self.enter_mode(
            Mode::PickUpstream {
                branch: branch.name().to_string(),
            },
            window,
            cx,
        );
    }

    fn toggle_favorite_entry(
        &mut self,
        branch: &Branch,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        self.submenu = None;
        window.focus(&cx.focus_handle(), cx);
        self.toggle_favorite(branch.name().to_string(), cx);
    }

    fn rename(&mut self, branch: &Branch, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.enter_mode(
            Mode::Input(InputKind::Rename {
                branch: branch.name().to_string(),
            }),
            window,
            cx,
        );
    }

    fn delete(&mut self, branch: &Branch, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some((repository, workspace)) = self.repository_and_workspace() else {
            return;
        };
        let name = branch.name().to_string();
        let is_remote = branch.is_remote();
        let task = repository.update(cx, |repository, _| {
            repository.delete_branch(is_remote, name.clone(), false)
        });
        cx.spawn(async move |_, cx| {
            let Ok(Err(error)) = task.await else {
                return;
            };
            let answer = workspace
                .update_in(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        &format!("Branch '{name}' could not be deleted"),
                        Some(&format!("{error}\n\nDelete it anyway?")),
                        &["Force Delete", "Cancel"],
                        cx,
                    )
                })
                .ok();
            let Some(answer) = answer else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            let task = repository.update(cx, |repository, _| {
                repository.delete_branch(is_remote, name.clone(), true)
            });
            if let Ok(Err(error)) = task.await {
                show_error(&workspace, format!("Deleting '{name}'"), error, cx);
            }
        })
        .detach();
        cx.emit(DismissEvent);
    }
}

fn dispatch_and_dismiss(
    action: Box<dyn Action>,
    window: &mut Window,
    cx: &mut Context<Picker<BranchesDelegate>>,
) {
    window.dispatch_action(action, cx);
    cx.emit(DismissEvent);
}

fn run_git(
    repository: Entity<Repository>,
    args: Vec<String>,
    workspace: WeakEntity<Workspace>,
    cx: &mut App,
) {
    let description = format!("git {}", args.join(" "));
    let task = repository.update(cx, |repository, _| repository.run_git_command(args));
    cx.spawn(async move |cx| match task.await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => show_error(&workspace, description, error, cx),
        Err(_) => {}
    })
    .detach();
}

fn report_errors(
    task: futures::channel::oneshot::Receiver<anyhow::Result<()>>,
    workspace: WeakEntity<Workspace>,
    description: String,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        if let Ok(Err(error)) = task.await {
            show_error(&workspace, description, error, cx);
        }
    })
    .detach();
}

fn show_error(
    workspace: &WeakEntity<Workspace>,
    description: String,
    error: anyhow::Error,
    cx: &mut gpui::AsyncApp,
) {
    let message = format!("{description} failed: {error}");
    workspace
        .update(cx, |workspace, cx| {
            workspace.show_toast(
                Toast::new(NotificationId::unique::<BranchesPopup>(), message),
                cx,
            )
        })
        .ok();
}

fn show_message(workspace: &WeakEntity<Workspace>, message: String, cx: &mut App) {
    workspace
        .update(cx, |workspace, cx| {
            workspace.show_toast(
                Toast::new(NotificationId::unique::<BranchesPopup>(), message),
                cx,
            )
        })
        .ok();
}

fn favorites_key(repository: &Entity<Repository>, cx: &App) -> String {
    repository
        .read(cx)
        .snapshot()
        .work_directory_abs_path
        .to_string_lossy()
        .into_owned()
}

fn load_favorites(repository: Option<&Entity<Repository>>, cx: &App) -> HashSet<String> {
    let stored = repository.and_then(|repository| {
        KeyValueStore::global(cx)
            .scoped(FAVORITES_NAMESPACE)
            .read(&favorites_key(repository, cx))
            .log_err()
            .flatten()
    });
    match stored {
        Some(stored) => serde_json::from_str(&stored).log_err().unwrap_or_default(),
        None => DEFAULT_FAVORITES
            .iter()
            .map(|name| name.to_string())
            .collect(),
    }
}

fn store_favorites(repository: Option<&Entity<Repository>>, favorites: &HashSet<String>, cx: &App) {
    let Some(repository) = repository else {
        return;
    };
    let key = favorites_key(repository, cx);
    let Some(value) = serde_json::to_string(favorites).log_err() else {
        return;
    };
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(cx, async move || {
        kvp.scoped(FAVORITES_NAMESPACE).write(key, value).await
    });
}

fn hsla(color: u32) -> gpui::Hsla {
    gpui::Rgba::from(gpui::rgb(color)).into()
}

impl PickerDelegate for BranchesDelegate {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "branches popup"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        match &self.mode {
            Mode::Browse => "Search for branches and actions".into(),
            Mode::Input(InputKind::NewBranch { .. }) => "New branch name".into(),
            Mode::Input(InputKind::Rename { .. }) => "New name".into(),
            Mode::Input(InputKind::CheckoutRevision) => "Tag, branch or commit".into(),
            Mode::PickUpstream { .. } => "Search remote branches".into(),
        }
    }

    fn match_count(&self) -> usize {
        self.rows.len()
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected = ix;
    }

    fn can_select(&self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        self.rows.get(ix).is_some_and(Row::is_selectable)
    }

    fn update_matches(
        &mut self,
        query: String,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        self.query = query;
        self.rebuild_rows(cx);
        cx.notify();
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        match row {
            Row::Action(action) => self.run_action(action, window, cx),
            Row::Section(section, _) => {
                self.toggle_section(section, cx);
                let selected = self.selected;
                self.rebuild_rows(cx);
                self.selected = selected.min(self.rows.len().saturating_sub(1));
                cx.notify();
            }
            Row::Folder { key, .. } => {
                self.toggle_folder(&key, cx);
                let selected = self.selected;
                self.rebuild_rows(cx);
                self.selected = selected.min(self.rows.len().saturating_sub(1));
                cx.notify();
            }
            Row::Branch { index, .. } => {
                let selected = self.selected;
                self.open_submenu(index, selected, window, cx);
            }
            Row::Tag { name, .. } => {
                if let Some((repository, workspace)) = self.repository_and_workspace() {
                    run_git(repository, checkout_revision_command(&name), workspace, cx);
                }
                cx.emit(DismissEvent);
            }
            Row::Confirm(Some(_)) => {
                if let Mode::Input(kind) = self.mode.clone() {
                    self.confirm_input(kind, cx);
                }
            }
            Row::Upstream { name, .. } => {
                if let (Mode::PickUpstream { branch }, Some((repository, workspace))) =
                    (self.mode.clone(), self.repository_and_workspace())
                {
                    run_git(
                        repository,
                        set_upstream_command(&branch, &name),
                        workspace,
                        cx,
                    );
                }
                cx.emit(DismissEvent);
            }
            Row::Separator | Row::Confirm(None) => {}
        }
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_editor(
        &self,
        editor: &Arc<dyn picker::ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        let colors = cx.theme().colors();
        Some(
            v_flex().child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .h_8()
                            .px_2()
                            .gap_2()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.editor_background)
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(div().flex_1().child(editor.render(window, cx))),
                    )
                    .child(
                        IconButton::new("branches-popup-fetch", IconName::ArrowDownRight)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("Fetch"))
                            .on_click(cx.listener(|_, _, window, cx| {
                                dispatch_and_dismiss(git::Fetch.boxed_clone(), window, cx)
                            })),
                    ),
            ),
        )
    }

    fn render_footer(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        Some(div().into_any_element())
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let row = self.rows.get(ix)?;
        let item = match row {
            Row::Separator => {
                return Some(div().py_1().child(Divider::horizontal()).into_any_element());
            }
            Row::Action(action) => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .start_slot(match action.icon() {
                    Some(icon) => Icon::new(icon)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .into_any_element(),
                    None => div().size(IconSize::Small.rems()).into_any_element(),
                })
                .child(Label::new(action.label())),
            Row::Section(section, collapsed) => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .start_slot(
                    Icon::new(if *collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .size(IconSize::Small)
                    .color(Color::Muted),
                )
                .child(Label::new(section.label())),
            Row::Folder {
                label,
                depth,
                collapsed,
                ..
            } => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .indent_level(*depth)
                .indent_step_size(px(16.))
                .start_slot(
                    h_flex()
                        .gap_1()
                        .child(
                            Icon::new(if *collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .size(IconSize::Small)
                            .color(Color::Muted),
                        )
                        .child(
                            Icon::new(IconName::Folder)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        ),
                )
                .child(Label::new(label.clone())),
            Row::Branch {
                index,
                label,
                depth,
                positions,
            } => {
                let branch = self.branches.get(*index)?;
                self.render_branch_row(ix, selected, branch, label, *depth, positions, cx)
            }
            Row::Tag { name, positions } => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .indent_level(1)
                .indent_step_size(px(16.))
                .start_slot(
                    Icon::new(IconName::Hash)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(HighlightedLabel::new(name.clone(), positions.clone())),
            Row::Confirm(label) => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected && label.is_some())
                .disabled(label.is_none())
                .child(
                    Label::new(label.clone().unwrap_or_else(|| "Type a name".to_string())).color(
                        if label.is_some() {
                            Color::Default
                        } else {
                            Color::Muted
                        },
                    ),
                ),
            Row::Upstream { name, positions } => ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .start_slot(
                    Icon::new(IconName::GitBranch)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(HighlightedLabel::new(name.clone(), positions.clone())),
        };
        let row_bounds = self.row_bounds.clone();
        Some(
            div()
                .relative()
                .child(item)
                .child(
                    canvas(
                        move |bounds, _, _| {
                            row_bounds.borrow_mut().insert(ix, bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element(),
        )
    }
}

impl BranchesDelegate {
    fn render_branch_row(
        &self,
        ix: usize,
        selected: bool,
        branch: &Branch,
        label: &str,
        depth: usize,
        positions: &[usize],
        cx: &mut Context<Picker<Self>>,
    ) -> ListItem {
        let is_favorite = self.favorites.contains(branch.name());
        let icon = if branch.is_head {
            Icon::new(IconName::GitBranch).color(Color::Custom(hsla(CURRENT_BRANCH_COLOR)))
        } else if is_favorite {
            Icon::new(IconName::StarFilled).color(Color::Custom(hsla(CURRENT_BRANCH_COLOR)))
        } else {
            Icon::new(IconName::GitBranch).color(Color::Muted)
        };
        let (ahead, behind) = match branch.upstream.as_ref().map(|upstream| &upstream.tracking) {
            Some(UpstreamTracking::Tracked(status)) => (status.ahead, status.behind),
            _ => (0, 0),
        };
        let upstream = branch
            .upstream
            .as_ref()
            .map(|upstream| {
                upstream
                    .ref_name
                    .strip_prefix("refs/remotes/")
                    .unwrap_or(&upstream.ref_name)
                    .to_string()
            })
            .filter(|_| !branch.is_remote());
        let index = self
            .branches
            .iter()
            .position(|candidate| candidate == branch)
            .unwrap_or_default();
        ListItem::new(ix)
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(selected)
            .indent_level(depth)
            .indent_step_size(px(16.))
            .start_slot(icon.size(IconSize::Small))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(HighlightedLabel::new(label.to_string(), positions.to_vec()).truncate())
                    .when(behind > 0, |this| {
                        this.child(
                            Label::new(format!("↙{behind}"))
                                .size(LabelSize::Small)
                                .color(Color::Custom(hsla(INCOMING_COLOR))),
                        )
                    })
                    .when(ahead > 0, |this| {
                        this.child(
                            Label::new(format!("↗{ahead}"))
                                .size(LabelSize::Small)
                                .color(Color::Custom(hsla(OUTGOING_COLOR))),
                        )
                    })
                    .child(div().flex_1())
                    .children(upstream.map(|upstream| {
                        Label::new(upstream)
                            .size(LabelSize::Small)
                            .color(if selected {
                                Color::Default
                            } else {
                                Color::Muted
                            })
                            .truncate()
                    })),
            )
            .end_slot(
                div().pr_2().child(
                    IconButton::new(("branches-popup-submenu", ix), IconName::ChevronRight)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .on_click(cx.listener(move |picker, _, window, cx| {
                            picker.delegate.selected = ix;
                            picker.delegate.open_submenu(index, ix, window, cx);
                        })),
                ),
            )
    }
}
