//! What the two programs that download have in common.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{Problem, Service, Torrent, qbittorrent, torbox};
use crate::{Error, Result, app::App};

/// Of a torrent. More is not a book.
const MAX_FILES: usize = 5000;
const MAX_PATH: usize = 2000;
/// Of one name, in bytes: what file systems accept.
const MAX_PART: usize = 255;

/// A program that downloads. Its name is the one that the database keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Program {
    Qbittorrent,
    Torbox,
}

/// Whether a private torrent may go to TorBox. Its servers would use the account
/// of the person on the tracker, which may close it for that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateToTorbox {
    Refused,
    /// An administrator said so, for the tracker of this very torrent.
    AllowedByAdministrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Its turn has not come.
    Waiting,
    Running,
    /// Everything is there.
    Done,
    /// Nobody gives it, or somebody stopped it. It may go on by itself.
    Stuck,
    /// It will not go on.
    Failed,
    /// The program does not have it, or no longer in the part of Chapiton.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Download {
    pub id: String,
    pub state: State,
    /// From 0 to 1000, like that of a job.
    pub progress: i64,
    /// 0 as long as nobody knows.
    pub size: i64,
    /// Before it is done, when the program can tell.
    pub remaining_ms: Option<i64>,
    /// Holds its files, as qBittorrent names it: it may run on another machine.
    /// Empty for TorBox.
    pub folder: String,
}

/// What a program says of one download. It may fail on one, and not on the others.
pub type Said = std::result::Result<Download, Problem>;

/// What became of a download that Chapiton does not want any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removed {
    /// It is gone already, or Chapiton never added it.
    Nothing,
    Done,
    /// Its files were to go too, and something else may need them. Nothing looks
    /// at them again: an administrator must know this folder, which is named as
    /// in `Download`.
    FilesKept(String),
}

impl Download {
    pub(super) fn gone(id: &str) -> Self {
        let (id, folder) = (id.to_owned(), String::new());
        Self { id, state: State::Gone, progress: 0, size: 0, remaining_ms: None, folder }
    }

    /// From 0 to 1, as both programs say it. A book that is not whole is never
    /// at the end.
    pub(super) fn per_thousand(progress: f64) -> i64 {
        (progress.clamp(0.0, 1.0) * 1000.0) as i64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct File {
    /// Its number in the download.
    pub id: i64,
    /// Below the folder of the download, with "/". It has been checked: it
    /// never leaves this folder.
    pub path: String,
    pub size: i64,
}

impl Program {
    pub const fn service(self) -> Service {
        match self {
            Self::Qbittorrent => Service::Qbittorrent,
            Self::Torbox => Service::Torbox,
        }
    }

    /// The id that `add` will give, if the program does not choose it.
    pub fn known_id(self, torrent: &Torrent) -> Option<String> {
        match self {
            Self::Qbittorrent => Some(qbittorrent::id_of(torrent)),
            Self::Torbox => None,
        }
    }

    /// Starts a download, and gives the id by which to ask for it. The same
    /// torrent gives the same id again, and is downloaded once.
    ///
    /// `private` only matters to TorBox: qBittorrent is a program of the person.
    pub async fn add(
        self,
        app: &App,
        torrent: &Torrent,
        private: PrivateToTorbox,
    ) -> Result<String> {
        match self {
            Self::Qbittorrent => qbittorrent::add(app, torrent).await,
            Self::Torbox => torbox::add(app, torrent, private).await,
        }
    }

    /// Whether it works now. Any number will do: that it does not have this one
    /// is an answer. A program without a free place tells it only to a torrent.
    pub async fn answers(self, app: &App) -> Result<()> {
        match self.states(app, &["1".to_owned()]).await?.pop() {
            Some(Err(problem)) => Err(Error::Outside(self.service(), problem)),
            _ => Ok(()),
        }
    }

    /// Gives one answer for each id, in the same order.
    pub async fn states(self, app: &App, ids: &[String]) -> Result<Vec<Said>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        match self {
            Self::Qbittorrent => qbittorrent::states(app, ids).await,
            Self::Torbox => torbox::states(app, ids).await,
        }
    }

    /// The files of a download. While nobody knows them, `Problem::Busy`: TorBox
    /// gives them once it is done.
    pub async fn files(self, app: &App, id: &str) -> Result<Vec<File>> {
        let files = match self {
            Self::Qbittorrent => qbittorrent::files(app, id).await?,
            Self::Torbox => torbox::files(app, id).await?,
        };
        if files.is_empty() {
            return Err(Error::Outside(self.service(), Problem::Busy));
        }
        if files.len() > MAX_FILES || !all_apart(&files) {
            tracing::warn!(service = %self.service(), "a release has files that cannot be used");
            return Err(Error::Outside(self.service(), Problem::BadRelease));
        }
        Ok(files)
    }

    /// Forgets a download. What was never added by Chapiton is left alone.
    ///
    /// qBittorrent keeps the files, even `with_files`, unless it is certain that
    /// they serve nothing else. TorBox always removes them: they are on its side.
    pub async fn remove(self, app: &App, id: &str, with_files: bool) -> Result<Removed> {
        match self {
            Self::Qbittorrent => qbittorrent::remove(app, id, with_files).await,
            Self::Torbox => torbox::remove(app, id).await,
        }
    }
}

/// Whether a path given by a stranger stays below the folder it is joined to,
/// on any system, a network share included.
pub(super) fn is_safe(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part.len() <= MAX_PART
                && !part.contains(|c: char| c == '\\' || c.is_control())
        })
}

/// Every path is safe, and none is written over another one, or inside it.
pub(super) fn all_apart(files: &[File]) -> bool {
    let mut seen = HashSet::new();
    let distinct = files
        .iter()
        .all(|file| file.size >= 0 && is_safe(&file.path) && seen.insert(file.path.to_lowercase()));
    distinct
        && files.iter().all(|file| {
            let path = file.path.to_lowercase();
            path.match_indices('/').all(|(at, _)| !seen.contains(&path[..at]))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_never_leaves_its_folder() {
        for good in ["a.mp3", "Tome 1/01 - Début.m4b", "a/b/c", "...", "..a/b..", ".hidden", "C:"]
        {
            assert!(is_safe(good), "{good}");
        }
        let (long, deep) = ("a".repeat(256), "a/".repeat(1000) + "aa");
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "//server/share",
            ".",
            "..",
            "../a",
            "a/../../b",
            "a/..",
            "./a",
            "a//b",
            "a/",
            "..\\a",
            "a\\..\\..\\b",
            "C:\\a",
            "a\0b",
            "a\nb",
            "a/\u{85}",
            &long,
            &deep,
        ] {
            assert!(!is_safe(bad), "{bad:?}");
        }
    }

    #[test]
    fn files_do_not_write_over_each_other() {
        let files = |paths: &[&str]| -> Vec<_> {
            let file = |path: &&str| File { id: 0, path: (*path).to_owned(), size: 1 };
            paths.iter().map(file).collect()
        };
        assert!(all_apart(&files(&["a/1", "a/2", "b", "a.b/1"])));
        assert!(!all_apart(&files(&["a/1", "A/1"])));
        assert!(!all_apart(&files(&["a/b/1", "a"])));
        assert!(!all_apart(&files(&["a", "../a"])));
        assert!(!all_apart(&[File { id: 0, path: "a".to_owned(), size: -1 }]));
    }
}
