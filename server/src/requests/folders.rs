//! Finds the files of qBittorrent, which often runs in another container and
//! names the same folder in another way: "/downloads/x" there may be
//! "/media/torrents/x" here.
//!
//! Nobody has to describe this. The end of the path is looked for below every
//! folder that Chapiton can guess, and only a place that has every expected file,
//! with its size, is the right one.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use crate::services::File;

/// Of one folder that is looked into.
const MAX_CHILDREN: usize = 1000;
const MAX_DEPTH: usize = 32;
/// Where Linux says what is mounted, with the volumes of a container.
const MOUNTS: &str = "/proc/self/mountinfo";
/// The folders of the system itself.
const SYSTEM: [&str; 4] = ["/proc", "/sys", "/dev", "/etc"];

/// The file or the folder that holds these files and nothing else. `folder` is
/// the name that qBittorrent gives, and `known` the folders of the libraries.
/// `None` if they are nowhere, or if the disk does not answer: most of the places
/// are guesses, so an error says nothing about these files.
pub fn find(folder: &str, files: &[File], known: &[PathBuf]) -> Option<PathBuf> {
    let parts: Vec<_> = folder.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return None;
    }
    let roots = roots(known);
    // The longest end first: it is the least likely to be somewhere by chance.
    for start in parts.len().saturating_sub(MAX_DEPTH)..=parts.len() {
        let end: PathBuf = parts[start..].iter().collect();
        for root in &roots {
            let place = root.join(&end);
            if has(&place, files) {
                return content(place, &parts, files);
            }
        }
    }
    None
}

/// The root of the system, the folders of the libraries and those around them,
/// and what is mounted.
fn roots(known: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/")];
    for folder in known {
        for parent in folder.ancestors() {
            roots.push(parent.to_owned());
            let Ok(children) = fs::read_dir(parent) else { continue };
            let children = children.take(MAX_CHILDREN).flatten();
            let folders =
                children.filter(|child| child.file_type().is_ok_and(|kind| !kind.is_file()));
            roots.extend(folders.map(|child| child.path()));
        }
    }
    roots.extend(mounts(&fs::read_to_string(MOUNTS).unwrap_or_default()));
    let mut seen = HashSet::new();
    roots.retain(|root| {
        !SYSTEM.iter().any(|system| root.starts_with(system)) && seen.insert(root.clone())
    });
    roots
}

fn mounts(text: &str) -> Vec<PathBuf> {
    let place = |line: &str| Some(PathBuf::from(plain(line.split(' ').nth(4)?)));
    text.lines().filter_map(place).collect()
}

/// A space in the name of a folder is written "\040" there.
fn plain(text: &str) -> String {
    [("\\040", " "), ("\\011", "\t"), ("\\012", "\n"), ("\\134", "\\")]
        .iter()
        .fold(text.to_owned(), |text, (code, letter)| text.replace(code, letter))
}

/// Every file, with its size.
fn has(place: &Path, files: &[File]) -> bool {
    let Ok(real) = fs::canonicalize(place) else { return false };
    let is_there = |file: &File| {
        let path = real.join(&file.path);
        // Not one that is reached through a link: it could be any file.
        fs::symlink_metadata(&path)
            .is_ok_and(|found| found.is_file() && found.len() == file.size as u64)
            && fs::canonicalize(&path).is_ok_and(|path| path.starts_with(&real))
    };
    !files.is_empty() && files.iter().all(is_there)
}

/// Without what other torrents have in the same place, if somebody moved this
/// one to a folder that is not its own.
fn content(place: PathBuf, parts: &[&str], files: &[File]) -> Option<PathBuf> {
    // `Program::add` names it so.
    let is_own = matches!(parts, [.., "chapiton", hash] if hash.len() == 40);
    if is_own {
        return Some(place);
    }
    let first = |file: &File| file.path.split('/').next().unwrap_or_default().to_owned();
    let top = first(files.first()?);
    files.iter().all(|file| first(file) == top).then(|| place.join(top))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn write(path: &Path, size: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![0; size]).unwrap();
    }

    fn file(path: &str, size: i64) -> File {
        File { id: 0, path: path.to_owned(), size }
    }

    #[test]
    fn a_folder_with_another_name_is_found_by_its_end() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let (books, torrents) = (root.join("media/books"), root.join("media/torrents"));
        fs::create_dir_all(&books).unwrap();
        let own = torrents.join("chapiton").join(HASH);
        write(&own.join("Salt/1.mp3"), 10);
        write(&own.join("Salt/2.mp3"), 20);
        let files = [file("Salt/1.mp3", 10), file("Salt/2.mp3", 20)];
        let known = [books.clone()];
        for name in [
            format!("/downloads/chapiton/{HASH}"),
            format!("/downloads/chapiton/{HASH}/"),
            format!("C:\\torrents\\chapiton\\{HASH}"),
            own.to_str().unwrap().to_owned(),
        ] {
            assert_eq!(find(&name, &files, &known), Some(own.clone()), "{name}");
        }
        // It is there, and it is not what was downloaded.
        let name = format!("/downloads/chapiton/{HASH}");
        for wrong in [file("Salt/2.mp3", 21), file("Salt/3.mp3", 20)] {
            let files = [files[0].clone(), wrong];
            assert_eq!(find(&name, &files, &known), None);
        }
        assert_eq!(find(&name, &[], &known), None);
        assert_eq!(find(&format!("/x/../chapiton/{HASH}"), &files, &known), None);

        // A link in a torrent may lead to any file of the machine.
        write(&root.join("secret"), 30);
        symlink(root.join("secret"), own.join("Salt/3.mp3")).unwrap();
        symlink(&root, own.join("Out")).unwrap();
        for link in ["Salt/3.mp3", "Out/secret"] {
            assert_eq!(find(&name, &[file(link, 30)], &known), None, "{link}");
        }
    }

    #[test]
    fn what_was_moved_comes_without_its_neighbours() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let known = [root.join("books")];
        fs::create_dir_all(&known[0]).unwrap();
        let place = root.join("torrents/finished");
        write(&place.join("Salt/1.mp3"), 10);
        write(&place.join("Salt.m4b"), 20);
        write(&place.join("Other.m4b"), 30);
        let find = |files: &[File]| find("/downloads/finished", files, &known);
        assert_eq!(find(&[file("Salt/1.mp3", 10)]), Some(place.join("Salt")));
        assert_eq!(find(&[file("Salt.m4b", 20)]), Some(place.join("Salt.m4b")));
        // Nothing tells them from the rest of the folder.
        assert_eq!(find(&[file("Salt.m4b", 20), file("Other.m4b", 30)]), None);
    }

    #[test]
    fn the_volumes_of_a_container_are_read() {
        let text = "36 35 98:0 /mnt1 /media/my\\040torrents rw,noatime master:1 - ext3 /dev/x rw\n\
                    37 35 0:5 / /proc rw - proc proc rw\nnothing\n";
        assert_eq!(mounts(text), [PathBuf::from("/media/my torrents"), PathBuf::from("/proc")]);
    }
}
