use std::collections::BTreeSet;

use util::{paths::PathMatcher, rel_path::RelPath};

const BUILD_OUTPUT_GLOBS: [&str; 10] = [
    "**/target",
    "**/target/**",
    "**/.bloop",
    "**/.bloop/**",
    "**/.bsp",
    "**/.bsp/**",
    "**/node_modules",
    "**/node_modules/**",
    "**/.git",
    "**/.git/**",
];
const LIBRARY_GLOBS: [&str; 2] = ["**/.metals/readonly", "**/.metals/readonly/**"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    #[default]
    InProject,
    Module,
    Directory,
    Named,
}

impl ScopeKind {
    pub(crate) const ORDER: [ScopeKind; 4] = [
        ScopeKind::InProject,
        ScopeKind::Module,
        ScopeKind::Directory,
        ScopeKind::Named,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            ScopeKind::InProject => "In Project",
            ScopeKind::Module => "Module",
            ScopeKind::Directory => "Directory",
            ScopeKind::Named => "Scope",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NamedScope {
    #[default]
    ProjectFiles,
    ProjectAndLibraries,
    ProjectFilesExcludingGitIgnored,
    ProjectProductionFiles,
    ProjectTestFiles,
    RecentlyViewedFiles,
    RecentlyChangedFiles,
    CurrentFile,
}

impl NamedScope {
    pub(crate) const ORDER: [NamedScope; 8] = [
        NamedScope::ProjectFiles,
        NamedScope::ProjectAndLibraries,
        NamedScope::ProjectFilesExcludingGitIgnored,
        NamedScope::ProjectProductionFiles,
        NamedScope::ProjectTestFiles,
        NamedScope::RecentlyViewedFiles,
        NamedScope::RecentlyChangedFiles,
        NamedScope::CurrentFile,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            NamedScope::ProjectFiles => "Project Files",
            NamedScope::ProjectAndLibraries => "Project and Libraries",
            NamedScope::ProjectFilesExcludingGitIgnored => "Project Files Excluding Git-ignored",
            NamedScope::ProjectProductionFiles => "Project Production Files",
            NamedScope::ProjectTestFiles => "Project Test Files",
            NamedScope::RecentlyViewedFiles => "Recently Viewed Files",
            NamedScope::RecentlyChangedFiles => "Recently Changed Files",
            NamedScope::CurrentFile => "Current File",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContextFilter {
    #[default]
    Anywhere,
    InComments,
    InStringLiterals,
    ExceptComments,
    ExceptStringLiterals,
    ExceptCommentsAndStringLiterals,
}

impl ContextFilter {
    pub(crate) const ORDER: [ContextFilter; 6] = [
        ContextFilter::Anywhere,
        ContextFilter::InComments,
        ContextFilter::InStringLiterals,
        ContextFilter::ExceptComments,
        ContextFilter::ExceptStringLiterals,
        ContextFilter::ExceptCommentsAndStringLiterals,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            ContextFilter::Anywhere => "Anywhere",
            ContextFilter::InComments => "In Comments",
            ContextFilter::InStringLiterals => "In String Literals",
            ContextFilter::ExceptComments => "Except Comments",
            ContextFilter::ExceptStringLiterals => "Except String Literals",
            ContextFilter::ExceptCommentsAndStringLiterals => "Except Comments and String Literals",
        }
    }

    pub(crate) fn allows(self, override_name: Option<&str>) -> bool {
        let in_comment = override_name == Some("comment");
        let in_string = override_name == Some("string");
        match self {
            ContextFilter::Anywhere => true,
            ContextFilter::InComments => in_comment,
            ContextFilter::InStringLiterals => in_string,
            ContextFilter::ExceptComments => !in_comment,
            ContextFilter::ExceptStringLiterals => !in_string,
            ContextFilter::ExceptCommentsAndStringLiterals => !in_comment && !in_string,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeState {
    pub(crate) kind: ScopeKind,
    pub(crate) module: Option<String>,
    pub(crate) directory: Option<String>,
    pub(crate) named: NamedScope,
    pub(crate) file_mask_enabled: bool,
    pub(crate) file_mask: String,
    pub(crate) context_filter: ContextFilter,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeInputs {
    pub(crate) modules: Vec<String>,
    pub(crate) directories: Vec<String>,
    pub(crate) current_file: Option<String>,
    pub(crate) recent_files: Vec<String>,
    pub(crate) changed_files: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScopeGlobs {
    pub(crate) include: Vec<String>,
    pub(crate) exclude: Vec<String>,
    pub(crate) include_ignored: bool,
}

enum Area<'a> {
    Everywhere,
    Under(Vec<&'a str>),
    Files(&'a [String]),
}

pub(crate) fn scope_globs(state: &ScopeState, inputs: &ScopeInputs) -> Option<ScopeGlobs> {
    let mut exclude: Vec<String> = BUILD_OUTPUT_GLOBS.iter().map(|g| g.to_string()).collect();
    let mut include_ignored = true;
    let current_file;
    let area = match state.kind {
        ScopeKind::InProject => {
            exclude.extend(LIBRARY_GLOBS.iter().map(|g| g.to_string()));
            Area::Everywhere
        }
        ScopeKind::Module => Area::Under(vec![state.module.as_deref()?]),
        ScopeKind::Directory => Area::Under(vec![state.directory.as_deref()?]),
        ScopeKind::Named => match state.named {
            NamedScope::ProjectFiles => {
                exclude.extend(LIBRARY_GLOBS.iter().map(|g| g.to_string()));
                Area::Everywhere
            }
            NamedScope::ProjectAndLibraries => Area::Everywhere,
            NamedScope::ProjectFilesExcludingGitIgnored => {
                include_ignored = false;
                Area::Everywhere
            }
            NamedScope::ProjectProductionFiles => {
                include_ignored = false;
                Area::Under(vec!["**/src/main"])
            }
            NamedScope::ProjectTestFiles => {
                include_ignored = false;
                Area::Under(vec!["**/src/test"])
            }
            NamedScope::RecentlyViewedFiles => Area::Files(&inputs.recent_files),
            NamedScope::RecentlyChangedFiles => Area::Files(&inputs.changed_files),
            NamedScope::CurrentFile => {
                current_file = [inputs.current_file.clone()?];
                Area::Files(&current_file)
            }
        },
    };

    let (mask_include, mask_exclude) = if state.file_mask_enabled {
        parse_file_mask(&state.file_mask)
    } else {
        (Vec::new(), Vec::new())
    };
    exclude.extend(mask_exclude.iter().map(|pattern| under("**", pattern)));

    let include = match area {
        Area::Everywhere => mask_include
            .iter()
            .map(|pattern| under("**", pattern))
            .collect(),
        Area::Under(roots) => roots
            .iter()
            .flat_map(|root| {
                if mask_include.is_empty() {
                    vec![format!("{root}/**")]
                } else {
                    mask_include
                        .iter()
                        .map(|pattern| under(&format!("{root}/**"), pattern))
                        .collect()
                }
            })
            .collect(),
        Area::Files(files) => {
            let mask = PathMatcher::new(
                mask_include.iter().map(|pattern| under("**", pattern)),
                util::paths::PathStyle::local(),
            )
            .ok()?;
            let files: Vec<String> = files
                .iter()
                .filter(|file| {
                    mask_include.is_empty()
                        || RelPath::from_unix_str(file.as_str())
                            .is_ok_and(|path| mask.is_match(path))
                })
                .cloned()
                .collect();
            if files.is_empty() {
                return None;
            }
            files
        }
    };

    Some(ScopeGlobs {
        include,
        exclude,
        include_ignored,
    })
}

fn under(root: &str, pattern: &str) -> String {
    if pattern.contains('/') {
        pattern.trim_start_matches('/').to_string()
    } else {
        format!("{root}/{pattern}")
    }
}

pub(crate) fn parse_file_mask(mask: &str) -> (Vec<String>, Vec<String>) {
    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for pattern in mask.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match pattern.strip_prefix('!') {
            Some(excluded) if !excluded.is_empty() => exclude.push(excluded.to_string()),
            Some(_) => {}
            None => include.push(pattern.to_string()),
        }
    }
    (include, exclude)
}

pub(crate) fn module_roots<'a>(directories: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut roots = BTreeSet::new();
    for directory in directories {
        for marker in ["src/main", "src/test"] {
            if directory == marker {
                roots.insert(String::new());
            } else if let Some(root) = directory.strip_suffix(&format!("/{marker}")) {
                roots.insert(root.to_string());
            }
        }
    }
    roots.into_iter().filter(|root| !root.is_empty()).collect()
}

pub(crate) fn ancestor_directories(file: &str) -> Vec<String> {
    let mut directories = Vec::new();
    let mut current = file;
    while let Some((parent, _)) = current.rsplit_once('/') {
        directories.push(parent.to_string());
        current = parent;
    }
    directories
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(kind: ScopeKind) -> ScopeState {
        ScopeState {
            kind,
            ..ScopeState::default()
        }
    }

    #[test]
    fn file_mask_is_combined_with_the_directory_scope() {
        let mut scope = state(ScopeKind::Directory);
        scope.directory = Some("domain/src".to_string());
        scope.file_mask_enabled = true;
        scope.file_mask = "*.scala, !*Spec.scala".to_string();
        let globs = scope_globs(&scope, &ScopeInputs::default()).unwrap();
        assert_eq!(globs.include, vec!["domain/src/**/*.scala"]);
        assert!(globs.exclude.contains(&"**/*Spec.scala".to_string()));
    }

    #[test]
    fn disabled_file_mask_is_ignored() {
        let mut scope = state(ScopeKind::InProject);
        scope.file_mask = "*.java".to_string();
        let globs = scope_globs(&scope, &ScopeInputs::default()).unwrap();
        assert!(globs.include.is_empty());
    }

    #[test]
    fn in_project_skips_build_output_and_library_sources() {
        let globs = scope_globs(&state(ScopeKind::InProject), &ScopeInputs::default()).unwrap();
        assert!(globs.include_ignored);
        assert!(globs.exclude.contains(&"**/target".to_string()));
        assert!(globs.exclude.contains(&"**/.metals/readonly".to_string()));

        let mut libraries = state(ScopeKind::Named);
        libraries.named = NamedScope::ProjectAndLibraries;
        let globs = scope_globs(&libraries, &ScopeInputs::default()).unwrap();
        assert!(!globs.exclude.contains(&"**/.metals/readonly".to_string()));
    }

    #[test]
    fn file_list_scopes_filter_by_mask_and_search_nothing_when_empty() {
        let mut scope = state(ScopeKind::Named);
        scope.named = NamedScope::RecentlyViewedFiles;
        scope.file_mask_enabled = true;
        scope.file_mask = "*.scala".to_string();
        let inputs = ScopeInputs {
            recent_files: vec!["a/B.scala".to_string(), "c/build.sbt".to_string()],
            ..ScopeInputs::default()
        };
        let globs = scope_globs(&scope, &inputs).unwrap();
        assert_eq!(globs.include, vec!["a/B.scala"]);

        scope.named = NamedScope::RecentlyChangedFiles;
        assert_eq!(scope_globs(&scope, &inputs), None);
        scope.named = NamedScope::CurrentFile;
        assert_eq!(scope_globs(&scope, &inputs), None);
    }

    #[test]
    fn module_and_directory_scopes_need_a_selection() {
        assert_eq!(
            scope_globs(&state(ScopeKind::Module), &ScopeInputs::default()),
            None
        );
        let mut scope = state(ScopeKind::Module);
        scope.module = Some("domain".to_string());
        let globs = scope_globs(&scope, &ScopeInputs::default()).unwrap();
        assert_eq!(globs.include, vec!["domain/**"]);
    }

    #[test]
    fn modules_are_folders_holding_src_main_or_src_test() {
        let roots = module_roots([
            "domain/src/main",
            "domain/src/test",
            "http/src/main",
            "src/main",
            "docs",
        ]);
        assert_eq!(roots, vec!["domain", "http"]);
    }

    #[test]
    fn context_filter_uses_comment_and_string_scopes() {
        assert!(ContextFilter::InComments.allows(Some("comment")));
        assert!(!ContextFilter::InComments.allows(None));
        assert!(!ContextFilter::ExceptCommentsAndStringLiterals.allows(Some("string")));
        assert!(ContextFilter::ExceptStringLiterals.allows(Some("comment")));
    }

    #[test]
    fn ancestors_go_from_the_closest_directory_up() {
        assert_eq!(
            ancestor_directories("domain/src/A.scala"),
            vec!["domain/src", "domain"]
        );
    }
}
