use std::sync::Arc;

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Subscription,
    Task, WeakEntity, Window,
};
use picker::{Picker, PickerDelegate};
use project::git_store::Repository;
use ui::{HighlightedLabel, ListItem, ListItemSpacing, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

use crate::{
    branch_operations::{LogEntry, fuzzy_positions, log_command, parse_log},
    commit_view::{CommitView, CommitViewOptions},
};

const COMPARE_WIDTH_REMS: f32 = 48.;

#[derive(Clone)]
enum CompareRow {
    Header(String),
    Commit {
        entry: LogEntry,
        positions: Vec<usize>,
    },
    Empty(String),
}

pub struct BranchCompare {
    picker: Entity<Picker<CompareDelegate>>,
    _subscription: Subscription,
    _load: Task<()>,
}

pub(crate) struct CompareDelegate {
    workspace: WeakEntity<Workspace>,
    repository: Entity<Repository>,
    branch: String,
    current: String,
    only_in_branch: Vec<LogEntry>,
    only_in_current: Vec<LogEntry>,
    rows: Vec<CompareRow>,
    selected: usize,
}

impl BranchCompare {
    pub(crate) fn open(
        workspace: &mut Workspace,
        repository: Entity<Repository>,
        branch: String,
        current: String,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let weak_workspace = workspace.weak_handle();
        workspace.toggle_modal(window, cx, move |window, cx| {
            Self::new(weak_workspace, repository, branch, current, window, cx)
        });
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        repository: Entity<Repository>,
        branch: String,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (only_in_branch, only_in_current) = repository.update(cx, |repository, _| {
            (
                repository.run_git_command(log_command(&current, &branch)),
                repository.run_git_command(log_command(&branch, &current)),
            )
        });
        let delegate = CompareDelegate {
            workspace,
            repository,
            branch,
            current,
            only_in_branch: Vec::new(),
            only_in_current: Vec::new(),
            rows: Vec::new(),
            selected: 0,
        };
        let picker = cx.new(|cx| {
            Picker::uniform_list(delegate, window, cx).initial_width(rems(COMPARE_WIDTH_REMS))
        });
        let subscription =
            cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent));
        let weak_picker = picker.downgrade();
        let load = cx.spawn_in(window, async move |_, cx| {
            let only_in_branch = only_in_branch
                .await
                .ok()
                .and_then(|result| result.log_err())
                .map(|output| parse_log(&output))
                .unwrap_or_default();
            let only_in_current = only_in_current
                .await
                .ok()
                .and_then(|result| result.log_err())
                .map(|output| parse_log(&output))
                .unwrap_or_default();
            weak_picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.only_in_branch = only_in_branch;
                    picker.delegate.only_in_current = only_in_current;
                    picker.refresh(window, cx);
                })
                .ok();
        });
        Self {
            picker,
            _subscription: subscription,
            _load: load,
        }
    }
}

impl ModalView for BranchCompare {}

impl EventEmitter<DismissEvent> for BranchCompare {}

impl Focusable for BranchCompare {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for BranchCompare {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(self.picker.clone())
    }
}

impl CompareDelegate {
    fn section(
        &self,
        title: String,
        entries: &[LogEntry],
        query: &str,
        rows: &mut Vec<CompareRow>,
    ) {
        rows.push(CompareRow::Header(title));
        let matching = entries
            .iter()
            .filter_map(|entry| {
                let positions = fuzzy_positions(query, &entry.subject)?;
                Some(CompareRow::Commit {
                    entry: entry.clone(),
                    positions,
                })
            })
            .collect::<Vec<_>>();
        if matching.is_empty() {
            rows.push(CompareRow::Empty("No commits".to_string()));
        } else {
            rows.extend(matching);
        }
    }
}

impl PickerDelegate for CompareDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "branch compare"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        format!("Compare '{}' with '{}'", self.branch, self.current).into()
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
        matches!(self.rows.get(ix), Some(CompareRow::Commit { .. }))
    }

    fn update_matches(
        &mut self,
        query: String,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let mut rows = Vec::new();
        self.section(
            format!(
                "Commits in '{}' that '{}' doesn't have",
                self.branch, self.current
            ),
            &self.only_in_branch,
            &query,
            &mut rows,
        );
        self.section(
            format!(
                "Commits in '{}' that '{}' doesn't have",
                self.current, self.branch
            ),
            &self.only_in_current,
            &query,
            &mut rows,
        );
        self.rows = rows;
        self.selected = self
            .rows
            .iter()
            .position(|row| matches!(row, CompareRow::Commit { .. }))
            .unwrap_or(0);
        cx.notify();
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(CompareRow::Commit { entry, .. }) = self.rows.get(self.selected) else {
            return;
        };
        CommitView::open(
            entry.sha.clone(),
            self.repository.downgrade(),
            self.workspace.clone(),
            CommitViewOptions::default(),
            window,
            cx,
        );
        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let item = ListItem::new(ix)
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(selected);
        Some(match self.rows.get(ix)? {
            CompareRow::Header(title) => item.child(
                Label::new(title.clone())
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            ),
            CompareRow::Empty(text) => item.child(Label::new(text.clone()).color(Color::Muted)),
            CompareRow::Commit { entry, positions } => item.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Label::new(entry.sha.chars().take(8).collect::<String>())
                            .color(Color::Muted)
                            .buffer_font(cx),
                    )
                    .child(div().flex_1().min_w_0().child(
                        HighlightedLabel::new(entry.subject.clone(), positions.clone()).truncate(),
                    ))
                    .child(
                        Label::new(entry.author.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            ),
        })
    }
}
