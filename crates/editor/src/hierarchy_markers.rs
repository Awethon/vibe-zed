use std::{collections::BTreeMap, ops::Range, sync::Arc, time::Duration};

use collections::HashMap;
use futures::future::join_all;
use gpui::{
    AnyElement, App, AsyncApp, ClickEvent, Context, Entity, Hsla, Rgba, Stateful, Task, WeakEntity,
    Window, rgb,
};
use language::{Buffer, BufferId, BufferSnapshot, Language, SymbolKind};
use project::{CodeAction, DocumentSymbol, Location, LspAction, Project};
use settings::Settings as _;
use text::{
    Bias, OffsetRangeExt as _, Point, PointUtf16, ToOffset as _, ToPoint as _, ToPointUtf16 as _,
};
use ui::{ContextMenu, Tooltip, prelude::*};
use util::ResultExt as _;

use crate::{
    DisplayRow, Editor, EditorSnapshot, display_map::ToDisplayPoint as _,
    mouse_context_menu::MouseContextMenu,
};

pub(crate) const GUTTER_WIDTH: Pixels = px(43.);
const COLUMN_WIDTH: Pixels = px(16.);
const COLUMN_GAP: Pixels = px(1.);
const LEADING_GAP: Pixels = px(9.);
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(300);
const MAX_IMPLEMENTATION_QUERIES: usize = 150;
const SUPER_METHOD_LENS_COMMAND: &str = "goto";
const TRAIT_COLOR: u32 = 0x5fb865;
const CLASS_COLOR: u32 = 0x548af7;
const UP_ARROW_COLOR: u32 = 0xf75464;
const DOWN_ARROW_COLOR: u32 = 0xced0d6;
const OBJECT_COLOR: u32 = 0xe5a93a;
const MEMBER_COLOR: u32 = 0xf75464;
const BADGE_TEXT_COLOR: u32 = 0x1e1f22;
const TEST_ROW_COLOR: u32 = 0x3d5a40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelatedKind {
    Trait,
    Class,
}

#[derive(Clone)]
pub(crate) struct HierarchyMarker {
    position: text::Anchor,
    parent: Option<Parent>,
    implementations: Option<Implementations>,
}

#[derive(Clone)]
struct Parent {
    action: CodeAction,
    name: SharedString,
    kind: RelatedKind,
}

#[derive(Clone)]
struct Implementations {
    count: usize,
    kind: RelatedKind,
}

#[derive(Default)]
pub(crate) struct HierarchyMarkers {
    by_buffer: HashMap<BufferId, Vec<HierarchyMarker>>,
    tasks: HashMap<BufferId, Task<()>>,
}

pub(crate) fn is_super_method_lens(action: &CodeAction) -> bool {
    matches!(
        &action.lsp_action,
        LspAction::CodeLens(lens)
            if lens.command.as_ref().is_some_and(|command| command.command == SUPER_METHOD_LENS_COMMAND)
    )
}

pub(crate) fn shows_hierarchy_markers(buffer: &Buffer) -> bool {
    language_shows_hierarchy_markers(buffer.language())
}

pub(crate) fn language_shows_hierarchy_markers(language: Option<&Arc<Language>>) -> bool {
    language.is_some_and(|language| language.config().hierarchy_gutter_markers)
}

impl Editor {
    pub(crate) fn refresh_hierarchy_markers(
        &mut self,
        for_buffer: Option<BufferId>,
        cx: &mut Context<Self>,
    ) {
        if !self.lsp_data_enabled() {
            return;
        }
        let Some(project) = self.project.as_ref().map(|project| project.downgrade()) else {
            return;
        };
        for buffer in self.lsp_data_buffers(for_buffer, cx) {
            if !shows_hierarchy_markers(buffer.read(cx)) {
                continue;
            }
            let buffer_id = buffer.read(cx).remote_id();
            let project = project.clone();
            let task = cx.spawn(async move |editor, cx| {
                cx.background_executor().timer(REFRESH_DEBOUNCE).await;
                let Some(markers) = collect_markers(project, buffer, cx).await else {
                    return;
                };
                editor
                    .update(cx, |editor, cx| {
                        editor
                            .hierarchy_markers
                            .by_buffer
                            .insert(buffer_id, markers);
                        cx.notify();
                    })
                    .ok();
            });
            self.hierarchy_markers.tasks.insert(buffer_id, task);
        }
    }

    pub(crate) fn hierarchy_indicators(
        &self,
        range: Range<DisplayRow>,
        snapshot: &EditorSnapshot,
    ) -> Vec<(DisplayRow, HierarchyMarker)> {
        let multi_buffer = snapshot.buffer_snapshot();
        self.hierarchy_markers
            .by_buffer
            .values()
            .flatten()
            .filter_map(|marker| {
                let anchor = multi_buffer.anchor_in_excerpt(marker.position)?;
                let row = anchor.to_display_point(&snapshot.display_snapshot).row();
                range.contains(&row).then(|| (row, marker.clone()))
            })
            .collect()
    }

    pub(crate) fn render_hierarchy_indicator(
        &self,
        row: DisplayRow,
        marker: HierarchyMarker,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let up = marker.parent.clone().map(|parent| {
            let tooltip = match parent.kind {
                RelatedKind::Trait => format!("Implements {}", parent.name),
                RelatedKind::Class => format!("Overrides {}", parent.name),
            };
            hierarchy_badge(("hierarchy-up", row.0 as usize), parent.kind, true)
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(move |editor, _, _, cx| {
                    editor.go_to_parent(parent.action.clone(), cx)
                }))
                .into_any_element()
        });
        let position = marker.position;
        let down = marker.implementations.clone().map(|implementations| {
            let tooltip = match (implementations.kind, implementations.count) {
                (RelatedKind::Trait, 1) => "Has 1 implementation".to_string(),
                (RelatedKind::Trait, count) => format!("Has {count} implementations"),
                (RelatedKind::Class, 1) => "Is overridden in 1 subclass".to_string(),
                (RelatedKind::Class, count) => format!("Is overridden in {count} subclasses"),
            };
            hierarchy_badge(
                ("hierarchy-down", row.0 as usize),
                implementations.kind,
                false,
            )
            .tooltip(Tooltip::text(tooltip))
            .on_click(cx.listener(move |editor, event: &ClickEvent, window, cx| {
                editor.show_implementations(position, row, event.position(), window, cx)
            }))
            .into_any_element()
        });
        let slot = |badge: Option<AnyElement>| {
            div()
                .flex_none()
                .w(COLUMN_WIDTH)
                .flex()
                .justify_center()
                .children(badge)
        };
        h_flex()
            .w_full()
            .pl(LEADING_GAP)
            .gap(COLUMN_GAP)
            .child(slot(up))
            .child(slot(down))
            .into_any_element()
    }

    fn go_to_parent(&mut self, action: CodeAction, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let Some(buffer) = self.buffer().read(cx).buffer(action.range.start.buffer_id) else {
            return;
        };
        project
            .update(cx, |project, cx| {
                project.apply_code_action(buffer, action, true, cx)
            })
            .detach_and_log_err(cx);
    }

    fn show_implementations(
        &mut self,
        position: text::Anchor,
        row: DisplayRow,
        clicked_point: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let Some(buffer) = self.buffer().read(cx).buffer(position.buffer_id) else {
            return;
        };
        let snapshot = buffer.read(cx).snapshot();
        let point = position.to_point_utf16(&snapshot);
        let symbol_name = symbol_name_at(&snapshot, position);
        let implementations = project.update(cx, |project, cx| {
            project.implementations(&buffer, point, cx)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let links = implementations.await?.unwrap_or_default();
            let parsing = links
                .iter()
                .map(|link| {
                    link.target
                        .buffer
                        .read_with(cx, |buffer, _| buffer.parsing_idle())
                })
                .collect::<Vec<_>>();
            join_all(parsing).await;
            editor.update_in(cx, |editor, window, cx| {
                let targets = links
                    .into_iter()
                    .map(|link| link.target)
                    .filter(|target| {
                        target.buffer != buffer
                            || target
                                .range
                                .start
                                .to_point(&target.buffer.read(cx).snapshot())
                                .row
                                != point.row
                    })
                    .collect::<Vec<_>>();
                match targets.as_slice() {
                    [] => {}
                    [target] => editor
                        .open_location(target.clone(), false, window, cx)
                        .detach_and_log_err(cx),
                    _ => editor.show_implementations_menu(
                        targets,
                        symbol_name,
                        row,
                        clicked_point,
                        window,
                        cx,
                    ),
                }
            })?;
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn show_implementations_menu(
        &mut self,
        targets: Vec<Location>,
        symbol_name: String,
        row: DisplayRow,
        clicked_point: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = targets
            .into_iter()
            .map(|location| implementation_row(location, cx))
            .collect::<Vec<_>>();
        let title = format!(
            "Choose Implementation of {symbol_name} ({} found)",
            rows.len()
        );
        let editor = cx.entity().downgrade();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            menu = menu.custom_row(move |_, _| {
                h_flex()
                    .w_full()
                    .justify_center()
                    .py_1()
                    .child(Label::new(title.clone()).weight(gpui::FontWeight::BOLD))
                    .into_any_element()
            });
            for row in rows {
                let editor = editor.clone();
                let location = row.location.clone();
                menu = menu.custom_entry(
                    move |_, cx| render_implementation_row(&row, cx),
                    move |window, cx| {
                        let location = location.clone();
                        editor
                            .update(cx, |editor, cx| {
                                editor
                                    .open_location(location, false, window, cx)
                                    .detach_and_log_err(cx)
                            })
                            .ok();
                    },
                );
            }
            menu
        });
        let source = self
            .display_snapshot(cx)
            .display_point_to_anchor(row.as_display_point(), Bias::Left);
        self.mouse_context_menu =
            MouseContextMenu::pinned_to_editor(self, source, clicked_point, menu, window, cx);
        cx.notify();
    }
}

struct ImplementationRow {
    location: Location,
    owners: String,
    package: String,
    module: String,
    kind: OwnerKind,
    is_test: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnerKind {
    Class,
    Object,
    Trait,
    Member,
}

impl OwnerKind {
    fn of(item: &language::OutlineItem<text::Anchor>) -> Self {
        let text = item.text.as_ref();
        if text.starts_with("object ") {
            OwnerKind::Object
        } else if text.starts_with("trait ") {
            OwnerKind::Trait
        } else if text.starts_with("def ") || text.starts_with("val ") {
            OwnerKind::Member
        } else {
            OwnerKind::Class
        }
    }

    fn badge(self) -> (&'static str, u32) {
        match self {
            OwnerKind::Class => ("C", CLASS_COLOR),
            OwnerKind::Object => ("O", OBJECT_COLOR),
            OwnerKind::Trait => ("T", TRAIT_COLOR),
            OwnerKind::Member => ("m", MEMBER_COLOR),
        }
    }
}

fn implementation_row(location: Location, cx: &App) -> ImplementationRow {
    let snapshot = location.buffer.read(cx).snapshot();
    let start = location.range.start.to_offset(&snapshot);
    let mut items = snapshot.symbols_containing(start, None);
    let target = items.last().filter(|item| {
        let selection = item.selection_range.to_offset(&snapshot);
        selection.start <= start && start <= selection.end
    });
    let target_is_member = target.is_some_and(|item| OwnerKind::of(item) == OwnerKind::Member);
    if target_is_member {
        items.pop();
    }
    items.retain(|item| !item.text.starts_with("package "));
    let relative_path = snapshot
        .file()
        .map(|file| file.path().as_unix_str().to_string())
        .unwrap_or_default();
    let owners = items
        .iter()
        .rev()
        .map(outline_item_display_name)
        .collect::<Vec<_>>()
        .join(" in ");
    let file_name = relative_path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let (module, source_set) = module_and_source_set(&relative_path);
    ImplementationRow {
        owners: if owners.is_empty() { file_name } else { owners },
        package: package_of(&relative_path),
        is_test: source_set.as_deref() == Some("test"),
        module: match source_set {
            Some(source_set) if module.is_empty() => source_set,
            Some(source_set) => format!("{module} · {source_set}"),
            None => module,
        },
        kind: items.last().map(OwnerKind::of).unwrap_or(OwnerKind::Class),
        location,
    }
}

fn render_implementation_row(row: &ImplementationRow, cx: &App) -> AnyElement {
    let buffer_font = theme_settings::ThemeSettings::get_global(cx)
        .buffer_font
        .family
        .clone();
    let (letter, color) = row.kind.badge();
    h_flex()
        .w_full()
        .gap_2()
        .px_1()
        .rounded_sm()
        .when(row.is_test, |this| {
            this.bg(hsla_alpha(TEST_ROW_COLOR, 0.35))
        })
        .child(render_letter_badge(letter, color))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .font_family(buffer_font)
                .child(Label::new(row.owners.clone()).truncate())
                .when(!row.package.is_empty(), |this| {
                    this.child(
                        Label::new(format!("({})", row.package))
                            .color(Color::Muted)
                            .truncate(),
                    )
                }),
        )
        .child(
            div()
                .pl_6()
                .child(Label::new(row.module.clone()).color(Color::Muted)),
        )
        .into_any_element()
}

fn render_letter_badge(letter: &'static str, color: u32) -> AnyElement {
    div()
        .flex_none()
        .size(rems(0.875))
        .rounded_full()
        .bg(hsla(color))
        .flex()
        .items_center()
        .justify_center()
        .text_color(hsla(BADGE_TEXT_COLOR))
        .text_size(rems(0.5625))
        .font_weight(gpui::FontWeight::BOLD)
        .child(letter)
        .into_any_element()
}

fn outline_item_display_name(item: &language::OutlineItem<text::Anchor>) -> String {
    let text = item.text.as_ref();
    if text.starts_with("new ") {
        return "<anonymous>".to_string();
    }
    let name = item
        .name_ranges
        .first()
        .and_then(|range| text.get(range.clone()))
        .unwrap_or(text)
        .to_string();
    match OwnerKind::of(item) {
        OwnerKind::Member if text.starts_with("def ") => format!("{name}()"),
        _ => name,
    }
}

fn package_of(relative_path: &str) -> String {
    let directory = relative_path
        .rsplit_once('/')
        .map(|(directory, _)| directory)
        .unwrap_or_default();
    ["/scala/", "/java/"]
        .iter()
        .find_map(|marker| {
            directory
                .split_once(marker)
                .map(|(_, package)| package.replace('/', "."))
        })
        .unwrap_or_default()
}

fn module_and_source_set(relative_path: &str) -> (String, Option<String>) {
    match relative_path.split_once("/src/") {
        Some((module, rest)) => (
            module.to_string(),
            rest.split('/').next().map(str::to_string),
        ),
        None => match relative_path.strip_prefix("src/") {
            Some(rest) => (String::new(), rest.split('/').next().map(str::to_string)),
            None => (
                relative_path
                    .rsplit_once('/')
                    .map(|(directory, _)| directory.to_string())
                    .unwrap_or_default(),
                None,
            ),
        },
    }
}

fn symbol_name_at(snapshot: &BufferSnapshot, position: text::Anchor) -> String {
    let offset = position.to_offset(snapshot);
    let names = snapshot
        .symbols_containing(offset, None)
        .iter()
        .map(outline_item_display_name)
        .map(|name| {
            name.trim_end_matches("()")
                .trim_end_matches('$')
                .to_string()
        })
        .collect::<Vec<_>>();
    match names.as_slice() {
        [] => String::new(),
        [name] => name.clone(),
        [.., owner, name] => format!("{owner}.{name}"),
    }
}

fn hierarchy_badge(id: impl Into<ElementId>, kind: RelatedKind, up: bool) -> Stateful<Div> {
    let color = hsla(match kind {
        RelatedKind::Trait => TRAIT_COLOR,
        RelatedKind::Class => CLASS_COLOR,
    });
    let circle = div()
        .absolute()
        .left_0()
        .top(px(2.))
        .size(px(11.))
        .rounded_full()
        .border_1()
        .border_color(color)
        .flex()
        .items_center()
        .justify_center()
        .map(|circle| match kind {
            RelatedKind::Trait => circle.child(
                div()
                    .text_size(px(7.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(color)
                    .child("I"),
            ),
            RelatedKind::Class => circle.child(div().size(px(3.)).rounded_full().bg(color)),
        });
    let arrow = div()
        .absolute()
        .left(px(10.))
        .bottom_0()
        .text_size(px(9.))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(hsla(if up { UP_ARROW_COLOR } else { DOWN_ARROW_COLOR }))
        .child(if up { "↑" } else { "↓" });
    div()
        .id(id)
        .relative()
        .w(px(16.))
        .h(px(15.))
        .cursor_pointer()
        .child(circle)
        .child(arrow)
}

fn hsla(color: u32) -> Hsla {
    Rgba::from(rgb(color)).into()
}

fn hsla_alpha(color: u32, alpha: f32) -> Hsla {
    let mut color = hsla(color);
    color.a = alpha;
    color
}

async fn collect_markers(
    project: WeakEntity<Project>,
    buffer: Entity<Buffer>,
    cx: &mut AsyncApp,
) -> Option<Vec<HierarchyMarker>> {
    let (lenses, symbols) = project
        .update(cx, |project, cx| {
            let lenses = project
                .lsp_store()
                .update(cx, |lsp_store, cx| lsp_store.code_lens_actions(&buffer, cx));
            (lenses, project.document_symbols(&buffer, cx))
        })
        .ok()?;
    let lenses = lenses.await.ok().flatten().unwrap_or_default();
    let symbols = symbols.await.unwrap_or_default();
    let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());

    let parents = lenses
        .into_values()
        .filter(is_super_method_lens)
        .filter_map(|action| {
            let LspAction::CodeLens(lens) = &action.lsp_action else {
                return None;
            };
            let symbol = lens
                .command
                .as_ref()?
                .arguments
                .as_ref()?
                .first()?
                .as_str()?
                .to_string();
            Some((action, symbol))
        })
        .collect::<Vec<_>>();
    let owners = parents
        .iter()
        .filter_map(|(_, symbol)| symbol_owner(symbol))
        .collect::<Vec<_>>();
    let owner_kinds = owner_kinds(&project, owners, cx).await;

    let mut by_row: BTreeMap<u32, HierarchyMarker> = BTreeMap::new();
    for (action, symbol) in parents {
        let kind = symbol_owner(&symbol)
            .and_then(|owner| owner_kinds.get(&owner).copied())
            .unwrap_or(RelatedKind::Class);
        let row = action.range.start.to_point(&snapshot).row;
        let position = action.range.start;
        by_row
            .entry(row)
            .or_insert_with(|| empty_marker(position))
            .parent = Some(Parent {
            action,
            name: super_method_display_name(&symbol).into(),
            kind,
        });
    }

    let mut candidates = Vec::new();
    implementation_candidates(&symbols, &snapshot, None, &mut candidates);
    let queries = candidates
        .into_iter()
        .take(MAX_IMPLEMENTATION_QUERIES)
        .filter_map(|(point, kind)| {
            let task = project
                .update(cx, |project, cx| {
                    project.implementations(&buffer, point, cx)
                })
                .ok()?;
            Some(async move { (point, kind, task.await) })
        })
        .collect::<Vec<_>>();
    for (point, kind, result) in join_all(queries).await {
        let links = match result {
            Ok(Some(links)) => links,
            Ok(None) => continue,
            Err(error) => {
                log::debug!("Failed to fetch implementations for hierarchy markers: {error:#}");
                continue;
            }
        };
        let count = buffer.read_with(cx, |_, cx| {
            links
                .iter()
                .filter(|link| {
                    link.target.buffer != buffer
                        || link
                            .target
                            .range
                            .start
                            .to_point(&link.target.buffer.read(cx).snapshot())
                            .row
                            != point.row
                })
                .count()
        });
        if count > 0 {
            let position = snapshot.anchor_before(point);
            by_row
                .entry(point.row)
                .or_insert_with(|| empty_marker(position))
                .implementations = Some(Implementations { count, kind });
        }
    }
    Some(by_row.into_values().collect())
}

async fn owner_kinds(
    project: &WeakEntity<Project>,
    mut owners: Vec<String>,
    cx: &mut AsyncApp,
) -> HashMap<String, RelatedKind> {
    owners.sort();
    owners.dedup();
    let queries = owners
        .into_iter()
        .filter_map(|owner| {
            let task = project
                .update(cx, |project, cx| project.symbols(&owner, cx))
                .ok()?;
            Some(async move { (owner, task.await) })
        })
        .collect::<Vec<_>>();
    join_all(queries)
        .await
        .into_iter()
        .filter_map(|(owner, symbols)| {
            let symbols = symbols.log_err()?;
            let is_trait = symbols
                .iter()
                .any(|symbol| symbol.name == owner && symbol.kind == SymbolKind::Interface);
            let kind = if is_trait {
                RelatedKind::Trait
            } else {
                RelatedKind::Class
            };
            Some((owner, kind))
        })
        .collect()
}

fn empty_marker(position: text::Anchor) -> HierarchyMarker {
    HierarchyMarker {
        position,
        parent: None,
        implementations: None,
    }
}

fn implementation_candidates(
    symbols: &[DocumentSymbol],
    snapshot: &BufferSnapshot,
    container: Option<SymbolKind>,
    candidates: &mut Vec<(PointUtf16, RelatedKind)>,
) {
    for symbol in symbols {
        if let Some(kind) = related_kind(symbol.kind, container) {
            candidates.push((name_position(symbol, snapshot), kind));
        }
        let child_container = match symbol.kind {
            SymbolKind::Interface | SymbolKind::Class | SymbolKind::Module | SymbolKind::Object => {
                Some(symbol.kind)
            }
            _ => container,
        };
        implementation_candidates(&symbol.children, snapshot, child_container, candidates);
    }
}

fn related_kind(kind: SymbolKind, container: Option<SymbolKind>) -> Option<RelatedKind> {
    match kind {
        SymbolKind::Interface => Some(RelatedKind::Trait),
        SymbolKind::Class => Some(RelatedKind::Class),
        SymbolKind::Method | SymbolKind::Function | SymbolKind::Field | SymbolKind::Property => {
            match container {
                Some(SymbolKind::Interface) => Some(RelatedKind::Trait),
                Some(SymbolKind::Class) => Some(RelatedKind::Class),
                _ => None,
            }
        }
        _ => None,
    }
}

fn name_position(symbol: &DocumentSymbol, snapshot: &BufferSnapshot) -> PointUtf16 {
    let start = snapshot.clip_point_utf16(symbol.selection_range.start, Bias::Left);
    let start_point = snapshot.point_utf16_to_point(start);
    let line_end = Point::new(start_point.row, snapshot.line_len(start_point.row));
    let rest_of_line = snapshot
        .text_for_range(start_point..line_end)
        .collect::<String>();
    match rest_of_line.find(symbol.name.as_str()) {
        Some(offset) => snapshot.point_to_point_utf16(Point::new(
            start_point.row,
            start_point.column + offset as u32,
        )),
        None => start,
    }
}

fn symbol_owner(symbol: &str) -> Option<String> {
    let symbol = symbol.rsplit('/').next()?;
    let owner = symbol.split(['#', '.']).next()?;
    (!owner.is_empty()).then(|| owner.to_string())
}

fn super_method_display_name(symbol: &str) -> String {
    let symbol = symbol.trim_end_matches('.');
    let symbol = symbol.rsplit('/').next().unwrap_or(symbol);
    symbol
        .replace("().", "")
        .replace("()", "")
        .replace('#', ".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn super_method_names_drop_package_and_signature_markers() {
        assert_eq!(
            super_method_display_name("hier/Shape#area()."),
            "Shape.area"
        );
        assert_eq!(
            super_method_display_name("com/example/Repo#find(+1)."),
            "Repo.find(+1)"
        );
        assert_eq!(super_method_display_name("Base#name."), "Base.name");
    }

    #[test]
    fn module_and_source_set_come_from_the_src_folder() {
        assert_eq!(
            module_and_source_set("domain/src/test/scala/a/Spec.scala"),
            ("domain".to_string(), Some("test".to_string()))
        );
        assert_eq!(
            module_and_source_set("src/main/scala/a/A.scala"),
            (String::new(), Some("main".to_string()))
        );
        assert_eq!(
            module_and_source_set("project/Build.scala"),
            ("project".to_string(), None)
        );
    }

    #[test]
    fn package_comes_from_the_folders_under_scala_or_java() {
        assert_eq!(
            package_of("domain/src/main/scala/com/chili/portrait/A.scala"),
            "com.chili.portrait"
        );
        assert_eq!(package_of("build.sbt"), "");
    }

    #[test]
    fn owner_is_the_type_before_the_member() {
        assert_eq!(
            symbol_owner("hier/Shape#area()."),
            Some("Shape".to_string())
        );
        assert_eq!(symbol_owner("a/b/Repo#find(+1)."), Some("Repo".to_string()));
    }

    #[test]
    fn members_take_the_kind_of_their_trait_or_class() {
        assert_eq!(
            related_kind(SymbolKind::Method, Some(SymbolKind::Interface)),
            Some(RelatedKind::Trait)
        );
        assert_eq!(
            related_kind(SymbolKind::Method, Some(SymbolKind::Class)),
            Some(RelatedKind::Class)
        );
        assert_eq!(
            related_kind(SymbolKind::Method, Some(SymbolKind::Object)),
            None
        );
        assert_eq!(
            related_kind(SymbolKind::Interface, None),
            Some(RelatedKind::Trait)
        );
        assert_eq!(
            related_kind(SymbolKind::Variable, Some(SymbolKind::Class)),
            None
        );
    }
}
