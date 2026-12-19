//! Readers for the fetch URLs of the git remotes around a root.

use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;

/// The fetch URLs of the repository around `root`, read from its own config without following
/// `include` or `includeIf`. Empty when there is no repository or gix cannot read it; Fontaine
/// never spawns `git`. A remote without a fetch URL is skipped.
pub fn git_remotes(root: &Path) -> Vec<String> {
    let mut urls: Vec<String> = named_remotes(root)
        .into_iter()
        .filter_map(|(_, url)| url)
        .collect();
    urls.sort();
    urls.dedup();
    urls
}

/// The fetch URL of the repository's `origin` remote, read as `git_remotes` reads.
pub fn git_origin(root: &Path) -> Option<String> {
    named_remotes(root)
        .into_iter()
        .find_map(|(name, url)| if name == "origin" { url } else { None })
}

fn open_repo(root: &Path) -> Option<gix::Repository> {
    crate::core::git::discover_isolated(root).ok()
}

/// Each remote with its fetch URL, None for one whose URL is missing or unreadable.
fn named_remotes(root: &Path) -> Vec<(String, Option<String>)> {
    open_repo(root)
        .map(|repo| named_remotes_of(&repo))
        .unwrap_or_default()
}

fn named_remotes_of(repo: &gix::Repository) -> Vec<(String, Option<String>)> {
    repo.remote_names()
        .iter()
        .map(|name| {
            let url = repo
                .try_find_remote(name.as_bstr())
                .and_then(Result::ok)
                .and_then(|remote| {
                    let url = remote.url(gix::remote::Direction::Fetch)?;
                    Some(without_credentials(&url.to_bstring().to_string()))
                });
            (name.to_string(), url)
        })
        .collect()
}

/// The remotes of `root` only when they are known completely: a repository whose config gix
/// reads, with no `include` section (remotes set there are not followed) and a fetch URL on
/// every remote. The outer None means a repository that could not be read completely; the inner
/// None means no repository at `root`.
fn complete_named_remotes(root: &Path) -> Option<Option<Vec<(String, String)>>> {
    let Some(repo) = open_repo(root) else {
        return Some(None);
    };
    let config = repo.config_snapshot();
    let file = config.plumbing();
    if file.sections_by_name("include").is_some() || file.sections_by_name("includeIf").is_some() {
        return None;
    }
    named_remotes_of(&repo)
        .into_iter()
        .map(|(name, url)| Some((name, url?)))
        .collect::<Option<Vec<_>>>()
        .map(Some)
}

/// The remotes of every root, sorted and deduplicated: what a session records at start.
pub fn git_remotes_of(roots: &[PathBuf]) -> Vec<String> {
    let mut remotes: Vec<String> = roots.iter().flat_map(|root| git_remotes(root)).collect();
    remotes.sort();
    remotes.dedup();
    remotes
}

/// The remotes of every root as `<git name> <fetch url>`, sorted and deduplicated: what a session
/// shows the guardian, which judges a call by the git name it uses. A root with no repository
/// contributes nothing. None when a repository's remotes cannot be read completely (an
/// unreadable config, an `include` section, a remote without a fetch URL), or when no root has a
/// repository, so the guardian is not told a gap in what Fontaine knows is "no remotes".
pub fn git_remote_names_of(roots: &[PathBuf]) -> Option<Vec<String>> {
    let mut remotes = Vec::new();
    let mut any_repo = false;
    for root in roots {
        let Some(named) = complete_named_remotes(root)? else {
            continue;
        };
        any_repo = true;
        for (name, url) in named {
            remotes.push(format!("{name} {url}"));
        }
    }
    if !any_repo {
        return None;
    }
    remotes.sort();
    remotes.dedup();
    Some(remotes)
}

/// `https://user:token@host/x` without its `user:token@`; an scp-style `git@host:x` keeps its
/// user, which names no secret.
fn without_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (authority, path) = rest
        .split_once('/')
        .map_or((rest, None), |(a, p)| (a, Some(p)));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    match path {
        Some(path) => format!("{scheme}://{host}/{path}"),
        None => format!("{scheme}://{host}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_stripped_from_remote_urls() {
        assert_eq!(
            without_credentials("https://me:ghp_secret@github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            without_credentials("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
        assert_eq!(without_credentials("ssh://git@host"), "ssh://host");
    }

    #[test]
    fn a_root_outside_any_repository_records_no_remote_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_remote_names_of(&[dir.path().to_path_buf()]), None);
    }

    #[test]
    fn a_remote_without_a_fetch_url_loses_only_the_complete_name_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::create_dir(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n\
             [remote \"push-only\"]\n\tpushurl = https://github.com/acme/other.git\n",
        )
        .unwrap();
        let root = dir.path();
        assert_eq!(
            git_remotes(root),
            vec!["https://github.com/acme/widget.git".to_string()]
        );
        assert_eq!(
            git_origin(root).as_deref(),
            Some("https://github.com/acme/widget.git")
        );
        assert_eq!(git_remote_names_of(&[root.to_path_buf()]), None);
    }

    #[test]
    fn an_include_section_leaves_the_remote_names_unrecorded() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [include]\n\tpath = extra.config\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n",
        )
        .unwrap();
        assert_eq!(git_remote_names_of(&[dir.path().to_path_buf()]), None);
        assert_eq!(git_remotes(dir.path()).len(), 1);
    }

    #[test]
    fn a_non_repository_root_does_not_drop_a_repository_roots_names() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git/objects")).unwrap();
        std::fs::create_dir(repo.path().join(".git/refs")).unwrap();
        std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            repo.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n",
        )
        .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        assert_eq!(
            git_remote_names_of(&[repo.path().to_path_buf(), scratch.path().to_path_buf()]),
            Some(vec![
                "origin https://github.com/acme/widget.git".to_string()
            ])
        );
    }
}
