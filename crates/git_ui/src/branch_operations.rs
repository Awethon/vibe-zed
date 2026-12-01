use std::collections::{BTreeMap, HashSet};

pub(crate) const RECENT_BRANCH_LIMIT: usize = 5;

pub(crate) fn tags_command() -> Vec<String> {
    to_strings(&[
        "for-each-ref",
        "--sort=-creatordate",
        "--format=%(refname:short)",
        "refs/tags",
    ])
}

pub(crate) fn reflog_command() -> Vec<String> {
    to_strings(&["reflog", "show", "--format=%gs", "-n", "1000", "HEAD"])
}

pub(crate) fn log_command(excluded: &str, included: &str) -> Vec<String> {
    vec![
        "log".to_string(),
        "--format=%H%x1f%s%x1f%an%x1f%ct".to_string(),
        "-n".to_string(),
        "500".to_string(),
        format!("{excluded}..{included}"),
    ]
}

pub(crate) fn checkout_revision_command(revision: &str) -> Vec<String> {
    vec!["checkout".to_string(), revision.to_string()]
}

pub(crate) fn rebase_command(onto: &str) -> Vec<String> {
    vec!["rebase".to_string(), onto.to_string()]
}

pub(crate) fn checkout_and_rebase_command(branch: &str, onto: &str) -> Vec<String> {
    vec!["rebase".to_string(), onto.to_string(), branch.to_string()]
}

pub(crate) fn merge_command(branch: &str) -> Vec<String> {
    vec!["merge".to_string(), branch.to_string()]
}

pub(crate) fn update_branch_command(
    remote: &str,
    remote_branch: &str,
    branch: &str,
) -> Vec<String> {
    vec![
        "fetch".to_string(),
        remote.to_string(),
        format!("{remote_branch}:{branch}"),
    ]
}

pub(crate) fn set_upstream_command(branch: &str, upstream: &str) -> Vec<String> {
    vec![
        "branch".to_string(),
        format!("--set-upstream-to={upstream}"),
        branch.to_string(),
    ]
}

pub(crate) fn non_empty_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn recent_branches(
    reflog: &str,
    local_branches: &HashSet<String>,
    limit: usize,
) -> Vec<String> {
    let mut recent = Vec::new();
    for subject in reflog.lines() {
        let Some(moves) = subject.strip_prefix("checkout: moving from ") else {
            continue;
        };
        let Some((from, to)) = moves.split_once(" to ") else {
            continue;
        };
        for name in [to.trim(), from.trim()] {
            if local_branches.contains(name) && !recent.iter().any(|seen| seen == name) {
                recent.push(name.to_string());
            }
        }
        if recent.len() >= limit {
            break;
        }
    }
    recent.truncate(limit);
    recent
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogEntry {
    pub(crate) sha: String,
    pub(crate) subject: String,
    pub(crate) author: String,
    pub(crate) timestamp: i64,
}

pub(crate) fn parse_log(output: &str) -> Vec<LogEntry> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\u{1f}');
            Some(LogEntry {
                sha: fields.next()?.to_string(),
                subject: fields.next()?.to_string(),
                author: fields.next()?.to_string(),
                timestamp: fields.next()?.trim().parse().ok()?,
            })
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RemoteFolder {
    pub(crate) folders: BTreeMap<String, RemoteFolder>,
    pub(crate) branches: Vec<(String, usize)>,
}

pub(crate) fn remote_tree<'a>(names: impl IntoIterator<Item = (usize, &'a str)>) -> RemoteFolder {
    let mut root = RemoteFolder::default();
    for (index, name) in names {
        let parts = name.split('/').collect::<Vec<_>>();
        let Some((leaf, folders)) = parts.split_last() else {
            continue;
        };
        let mut folder = &mut root;
        for part in folders {
            folder = folder.folders.entry(part.to_string()).or_default();
        }
        folder.branches.push((leaf.to_string(), index));
    }
    root
}

pub(crate) fn fuzzy_positions(query: &str, candidate: &str) -> Option<Vec<usize>> {
    if query.is_empty() {
        return Some(Vec::new());
    }
    let lowercase = candidate.to_lowercase();
    if let Some(start) = lowercase.find(&query.to_lowercase()) {
        return Some((start..start + query.len()).collect());
    }
    let mut positions = Vec::new();
    let mut characters = lowercase.char_indices();
    for wanted in query.to_lowercase().chars() {
        let (index, _) = characters.find(|(_, character)| *character == wanted)?;
        positions.push(index);
    }
    Some(positions)
}

fn to_strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_branches_follow_checkout_history_and_skip_deleted_ones() {
        let reflog = "checkout: moving from feature to main\ncommit: work\ncheckout: moving from gone to feature\ncheckout: moving from main to gone\n";
        let local = HashSet::from_iter(["main".to_string(), "feature".to_string()]);
        assert_eq!(recent_branches(reflog, &local, 5), vec!["main", "feature"]);
        assert_eq!(recent_branches(reflog, &local, 1), vec!["main"]);
    }

    #[test]
    fn log_lines_split_on_unit_separator() {
        let output = "abc\u{1f}Fix it\u{1f}Ann\u{1f}1700000000\nbad line\n";
        assert_eq!(
            parse_log(output),
            vec![LogEntry {
                sha: "abc".to_string(),
                subject: "Fix it".to_string(),
                author: "Ann".to_string(),
                timestamp: 1_700_000_000,
            }]
        );
    }

    #[test]
    fn remote_branches_are_grouped_by_remote_and_prefix() {
        let tree = remote_tree([(0, "origin/main"), (1, "origin/chore/a"), (2, "fork/x")]);
        let origin = &tree.folders["origin"];
        assert_eq!(origin.branches, vec![("main".to_string(), 0)]);
        assert_eq!(origin.folders["chore"].branches, vec![("a".to_string(), 1)]);
        assert_eq!(tree.folders["fork"].branches, vec![("x".to_string(), 2)]);
    }

    #[test]
    fn fuzzy_positions_prefer_contiguous_matches() {
        assert_eq!(
            fuzzy_positions("main", "origin/main"),
            Some(vec![7, 8, 9, 10])
        );
        assert_eq!(fuzzy_positions("wcf", "web-cc-fix"), Some(vec![0, 4, 7]));
        assert_eq!(fuzzy_positions("zz", "main"), None);
    }

    #[test]
    fn checkout_and_rebase_puts_the_branch_last() {
        assert_eq!(
            checkout_and_rebase_command("feature", "main"),
            vec!["rebase", "main", "feature"]
        );
        assert_eq!(
            update_branch_command("origin", "feature", "feature"),
            vec!["fetch", "origin", "feature:feature"]
        );
    }
}
