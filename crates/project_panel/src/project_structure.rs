use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use collections::{HashMap, HashSet};
use futures::StreamExt as _;
use gpui::{AnyElement, App, Context, Hsla, Rgba, SharedString, Task, Window, rgb};
use project::{Entry, WorktreeId};
use ui::prelude::*;
use util::{ResultExt as _, paths::PathStyle, rel_path::RelPath};

use crate::ProjectPanel;

const BLOOP_DIRECTORY: &str = ".bloop";
const CLASS_COLOR: u32 = 0x548af7;
const TRAIT_COLOR: u32 = 0x5fb865;
const OBJECT_COLOR: u32 = 0xe5a93a;
const ENUM_COLOR: u32 = 0xb189f5;
const RESOURCES_COLOR: u32 = 0xc9a26d;
const BADGE_TEXT_COLOR: u32 = 0x1e1f22;

type EntryKey = (WorktreeId, Arc<RelPath>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceRootKind {
    Main,
    Test,
    Resources,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileKind {
    Class,
    Trait,
    Object,
    Enum,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EntryDecoration {
    File(FileKind),
    Module(SharedString),
    SourceRoot(SourceRootKind),
}

#[derive(Default)]
pub(crate) struct ProjectStructure {
    modules: HashMap<EntryKey, SharedString>,
    source_roots: HashMap<EntryKey, SourceRootKind>,
    file_kinds: HashMap<EntryKey, Option<FileKind>>,
    pending_files: HashSet<EntryKey>,
    load_task: Option<Task<()>>,
}

impl ProjectStructure {
    pub(crate) fn fold_barriers(&self) -> HashSet<EntryKey> {
        self.modules
            .keys()
            .chain(self.source_roots.keys())
            .cloned()
            .collect()
    }

    pub(crate) fn forget_files(&mut self, worktree_id: WorktreeId, paths: &[Arc<RelPath>]) {
        for path in paths {
            self.file_kinds.remove(&(worktree_id, path.clone()));
        }
    }
}

struct BloopProject {
    name: String,
    directory: PathBuf,
    sources: Vec<PathBuf>,
    resources: Vec<PathBuf>,
}

impl ProjectPanel {
    pub(crate) fn reload_project_structure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fs = self.fs.clone();
        let worktrees = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .filter_map(|worktree| {
                let worktree = worktree.read(cx);
                worktree
                    .is_local()
                    .then(|| (worktree.id(), worktree.abs_path()))
            })
            .collect::<Vec<_>>();
        self.project_structure.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut modules = HashMap::default();
            let mut source_roots = HashMap::default();
            for (worktree_id, root) in worktrees {
                let Ok(mut entries) = fs.read_dir(&root.join(BLOOP_DIRECTORY)).await else {
                    continue;
                };
                while let Some(entry) = entries.next().await {
                    let Some(path) = entry.log_err() else {
                        continue;
                    };
                    if path.extension().is_none_or(|extension| extension != "json") {
                        continue;
                    }
                    let Some(text) = fs.load(&path).await.log_err() else {
                        continue;
                    };
                    let Some(project) = parse_bloop_project(&text) else {
                        continue;
                    };
                    let is_test = is_test_project(&project.name);
                    if let Some(directory) = relative_to(&root, &project.directory)
                        && !is_test
                    {
                        modules.insert(
                            (worktree_id, directory),
                            SharedString::from(project.name.clone()),
                        );
                    }
                    let source_kind = if is_test {
                        SourceRootKind::Test
                    } else {
                        SourceRootKind::Main
                    };
                    for source in &project.sources {
                        if let Some(source) = relative_to(&root, source) {
                            source_roots.insert((worktree_id, source), source_kind);
                        }
                    }
                    for resource in &project.resources {
                        if let Some(resource) = relative_to(&root, resource) {
                            source_roots.insert((worktree_id, resource), SourceRootKind::Resources);
                        }
                    }
                }
            }
            this.update_in(cx, |this, window, cx| {
                this.project_structure.modules = modules;
                this.project_structure.source_roots = source_roots;
                this.update_visible_entries(None, false, false, window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn entry_decoration(
        &self,
        worktree_id: WorktreeId,
        entry: &Entry,
    ) -> Option<EntryDecoration> {
        let key = (worktree_id, entry.path.clone());
        if entry.kind.is_dir() {
            if let Some(name) = self.project_structure.modules.get(&key) {
                return Some(EntryDecoration::Module(name.clone()));
            }
            return self
                .project_structure
                .source_roots
                .get(&key)
                .copied()
                .map(EntryDecoration::SourceRoot);
        }
        self.project_structure
            .file_kinds
            .get(&key)
            .copied()
            .flatten()
            .map(EntryDecoration::File)
    }

    pub(crate) fn load_missing_file_kinds(&mut self, cx: &mut Context<Self>) {
        let missing = self
            .state
            .visible_entries
            .iter()
            .flat_map(|worktree_entries| {
                let worktree_id = worktree_entries.worktree_id;
                worktree_entries
                    .entries
                    .iter()
                    .filter(|entry| entry.kind.is_file() && has_source_extension(&entry.path))
                    .map(move |entry| (worktree_id, entry.path.clone()))
            })
            .filter(|key| {
                !self.project_structure.file_kinds.contains_key(key)
                    && !self.project_structure.pending_files.contains(key)
            })
            .collect::<Vec<_>>();
        for key in missing {
            self.project_structure.pending_files.insert(key.clone());
            self.load_file_kind(key, cx);
        }
    }

    fn load_file_kind(&mut self, key: EntryKey, cx: &mut Context<Self>) {
        let Some(worktree) = self.project.read(cx).worktree_for_id(key.0, cx) else {
            return;
        };
        let abs_path = worktree.read(cx).absolutize(&key.1);
        let fs = self.fs.clone();
        cx.spawn(async move |this, cx| {
            let kind = match fs.load(&abs_path).await {
                Ok(text) => {
                    let stem = abs_path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or_default()
                        .to_string();
                    file_kind(&text, &stem)
                }
                Err(_) => None,
            };
            this.update(cx, |this, cx| {
                this.project_structure.pending_files.remove(&key);
                this.project_structure.file_kinds.insert(key, kind);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

pub(crate) fn render_file_badge(kind: FileKind) -> AnyElement {
    let (letter, color) = match kind {
        FileKind::Class => ("C", CLASS_COLOR),
        FileKind::Trait => ("T", TRAIT_COLOR),
        FileKind::Object => ("O", OBJECT_COLOR),
        FileKind::Enum => ("E", ENUM_COLOR),
    };
    h_flex()
        .flex_none()
        .size(IconSize::default().rems())
        .justify_center()
        .child(
            div()
                .size(rems(0.8125))
                .rounded_full()
                .bg(hsla(color))
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(BADGE_TEXT_COLOR))
                .text_size(rems(0.5))
                .font_weight(gpui::FontWeight::BOLD)
                .child(letter),
        )
        .into_any_element()
}

pub(crate) fn folder_color(decoration: &EntryDecoration, cx: &App) -> Option<Color> {
    let color = match decoration {
        EntryDecoration::Module(_) => cx.theme().colors().text_accent,
        EntryDecoration::SourceRoot(SourceRootKind::Main) => hsla(CLASS_COLOR),
        EntryDecoration::SourceRoot(SourceRootKind::Test) => hsla(TRAIT_COLOR),
        EntryDecoration::SourceRoot(SourceRootKind::Resources) => hsla(RESOURCES_COLOR),
        EntryDecoration::File(_) => return None,
    };
    Some(Color::Custom(color))
}

fn hsla(color: u32) -> Hsla {
    Rgba::from(rgb(color)).into()
}

pub(crate) fn display_name(file_name: &str) -> String {
    [".scala", ".java"]
        .iter()
        .find_map(|extension| file_name.strip_suffix(extension))
        .filter(|stem| !stem.is_empty())
        .unwrap_or(file_name)
        .to_string()
}

fn has_source_extension(path: &RelPath) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "scala" || extension == "java")
}

fn relative_to(root: &Path, path: &Path) -> Option<Arc<RelPath>> {
    let relative = path.strip_prefix(root).ok()?;
    RelPath::new(relative, PathStyle::local())
        .ok()
        .map(|path| path.into_arc())
}

fn is_test_project(name: &str) -> bool {
    name.ends_with("-test") || name.ends_with("-it")
}

fn parse_bloop_project(text: &str) -> Option<BloopProject> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let project = json.get("project")?;
    let paths = |field: &str| -> Vec<PathBuf> {
        project
            .get(field)
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str())
            .map(PathBuf::from)
            .collect()
    };
    let resources = paths("resources");
    let bloop_name = project.get("name")?.as_str()?.to_string();
    let name = if is_test_project(&bloop_name) {
        bloop_name
    } else {
        sbt_name(&resources).unwrap_or(bloop_name)
    };
    Some(BloopProject {
        name,
        directory: PathBuf::from(project.get("directory")?.as_str()?),
        sources: paths("sources"),
        resources,
    })
}

fn sbt_name(resources: &[PathBuf]) -> Option<String> {
    resources.iter().find_map(|resource| {
        let components = resource
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let managed = components
            .iter()
            .position(|component| component == "resource_managed")?;
        components.get(managed.checked_sub(1)?).cloned()
    })
}

pub(crate) fn file_kind(text: &str, stem: &str) -> Option<FileKind> {
    let mut found = None;
    for line in text.lines() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((kind, name)) = top_level_definition(line) else {
            continue;
        };
        if name != stem {
            continue;
        }
        found = match (found, kind) {
            (Some(FileKind::Class), FileKind::Object) => Some(FileKind::Class),
            (Some(FileKind::Trait), FileKind::Object) => Some(FileKind::Trait),
            (Some(FileKind::Enum), FileKind::Object) => Some(FileKind::Enum),
            (_, kind) => Some(kind),
        };
    }
    found
}

fn top_level_definition(line: &str) -> Option<(FileKind, &str)> {
    const MODIFIERS: [&str; 13] = [
        "final",
        "sealed",
        "abstract",
        "case",
        "private",
        "protected",
        "public",
        "implicit",
        "open",
        "static",
        "transparent",
        "inline",
        "strictfp",
    ];
    let mut words = line.split_whitespace().peekable();
    while let Some(word) = words.peek() {
        let bare = word.split('[').next().unwrap_or(word);
        if MODIFIERS.contains(&bare) || word.starts_with('@') {
            words.next();
        } else {
            break;
        }
    }
    let kind = match words.next()? {
        "class" | "record" => FileKind::Class,
        "trait" | "interface" => FileKind::Trait,
        "object" => FileKind::Object,
        "enum" => FileKind::Enum,
        _ => return None,
    };
    let name = words.next()?;
    let end = name
        .find(|character: char| !(character.is_alphanumeric() || character == '_'))
        .unwrap_or(name.len());
    Some((kind, &name[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_kind_comes_from_the_definition_named_like_the_file() {
        let text = "package a\n\nfinal case class VideoGenerator(x: Int)\n\nobject VideoGenerator {\n  class Inner\n}\n";
        assert_eq!(file_kind(text, "VideoGenerator"), Some(FileKind::Class));
        assert_eq!(
            file_kind("trait Repo[F[_]] {\n}\nobject Repo\n", "Repo"),
            Some(FileKind::Trait)
        );
        assert_eq!(
            file_kind("object Main extends IOApp {\n}\n", "Main"),
            Some(FileKind::Object)
        );
        assert_eq!(
            file_kind("public final class Foo {\n}\n", "Foo"),
            Some(FileKind::Class)
        );
        assert_eq!(file_kind("class Other\nclass Another\n", "Foo"), None);
    }

    #[test]
    fn scala_and_java_files_are_shown_without_extension() {
        assert_eq!(display_name("VideoGenerator.scala"), "VideoGenerator");
        assert_eq!(display_name("Foo.java"), "Foo");
        assert_eq!(display_name("build.sbt"), "build.sbt");
        assert_eq!(display_name(".scala"), ".scala");
    }

    #[test]
    fn sbt_name_is_read_from_the_resource_managed_path() {
        let resources = vec![
            PathBuf::from("/p/domain/src/main/resources"),
            PathBuf::from("/p/target/out/jvm/scala-2.13.18/service-domain/resource_managed/main"),
        ];
        assert_eq!(sbt_name(&resources), Some("service-domain".to_string()));
        assert_eq!(sbt_name(&resources[..1]), None);
    }
}
