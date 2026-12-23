//! Finds the files of qBittorrent, which often runs in another container and
//! names the same folder in another way: "/downloads/x" there may be
//! "/media/torrents/x" here.
//!
//! Nobody has to describe this. The end of the path is looked for below every
//! folder that Chapiton can guess, and only a place that has every expected file,
//! with its size, is the right one.
//!
//! A name and a size prove little, and everything in the folder that is found
//! may come into the library. So a folder that others share is never the answer,
//! and neither is one of two that match: a person decides then.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use crate::services::File;

/// Of one folder that is looked into.
const MAX_CHILDREN: usize = 1000;
const MAX_DEPTH: usize = 32;
/// Where Linux says what is mounted, with the volumes of a container.
const MOUNTS: &str = "/proc/self/mountinfo";
/// The folders of the system itself.
const SYSTEM: [&str; 9] =
    ["/proc", "/sys", "/dev", "/etc", "/boot", "/bin", "/sbin", "/lib", "/usr"];

/// The file or the folder that holds these files and nothing else, by its real
/// path. `folder` and `remote` are the names that qBittorrent gives to the folder
/// and to the torrent, and `known` the folders of the libraries.
///
/// `None` if they are nowhere, or if the disk does not answer: most of the places
/// are guesses, so an error says nothing about these files.
pub fn find(folder: &str, remote: &str, files: &[File], known: &[PathBuf]) -> Option<PathBuf> {
    let parts: Vec<_> = folder.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    if files.is_empty() || parts.iter().any(|part| matches!(*part, "." | "..")) {
        return None;
    }
    // `Program::add` names it so. Without both of these names, a folder is not
    // the one of this torrent.
    let is_own = matches!(parts[..], [.., "chapiton", hash]
        if remote.split('-').any(|one| one.eq_ignore_ascii_case(hash)));
    let last = parts.len().checked_sub(if is_own { 2 } else { 1 })?;
    let roots = roots(known);
    // The longest end first: it is the least likely to be somewhere by chance.
    for start in parts.len().saturating_sub(MAX_DEPTH)..=last {
        let end: PathBuf = parts[start..].iter().collect();
        // The same folder may have several names here.
        let places: HashMap<_, _> =
            roots.iter().filter_map(|root| place(&root.join(&end), files)).collect();
        if !places.is_empty() {
            let place = Some(places).filter(|places| places.len() == 1)?.into_values().next()?;
            return if is_own { Some(place) } else { content(&place, files, known) };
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
            let folders = children.filter(|child| {
                !is_hidden(child) && child.file_type().is_ok_and(|kind| !kind.is_file())
            });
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

/// What the system calls this folder, and its real path, if it has every file
/// with its size.
fn place(folder: &Path, files: &[File]) -> Option<((u64, u64), PathBuf)> {
    let real = fs::canonicalize(folder).ok()?;
    let is_shared = real.parent().is_none() || SYSTEM.iter().any(|system| real.starts_with(system));
    let has = |file: &File| {
        let path = real.join(&file.path);
        // Not one that is reached through a link: it could be any file.
        fs::symlink_metadata(&path)
            .is_ok_and(|found| found.is_file() && found.len() == file.size as u64)
            && fs::canonicalize(&path).is_ok_and(|path| path.starts_with(&real))
    };
    if is_shared || !files.iter().all(has) {
        return None;
    }
    Some((number(&real)?, real))
}

/// The same for all the names of a folder, which may be mounted twice.
fn number(path: &Path) -> Option<(u64, u64)> {
    fs::metadata(path).ok().map(|found| (found.dev(), found.ino()))
}

fn is_hidden(entry: &fs::DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

/// The files of the torrent alone: somebody moved it to a folder that is not its
/// own, where others may have theirs.
fn content(place: &Path, files: &[File], known: &[PathBuf]) -> Option<PathBuf> {
    // What is in a library already is a book, not a download.
    let libraries: Vec<_> = known.iter().filter_map(|folder| number(folder)).collect();
    if place.ancestors().filter_map(number).any(|number| libraries.contains(&number)) {
        return None;
    }
    let first = |file: &File| file.path.split('/').next().unwrap_or_default().to_owned();
    let top = first(files.first()?);
    if files.iter().any(|file| first(file) != top) {
        return None;
    }
    let named: HashSet<_> = files.iter().map(|file| place.join(&file.path)).collect();
    let top = place.join(top);
    has_only(&top, &named).then_some(top)
}

/// Whether there is nothing else in it. What is hidden is never read.
fn has_only(path: &Path, named: &HashSet<PathBuf>) -> bool {
    if named.contains(path) {
        return true;
    }
    if !named.iter().any(|file| file.starts_with(path)) {
        return false;
    }
    let Ok(mut children) = fs::read_dir(path) else { return false };
    children
        .all(|child| child.is_ok_and(|child| is_hidden(&child) || has_only(&child.path(), named)))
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
            assert_eq!(find(&name, HASH, &files, &known), Some(own.clone()), "{name}");
        }
        // It is there, and it is not what was downloaded.
        let name = format!("/downloads/chapiton/{HASH}");
        for wrong in [file("Salt/2.mp3", 21), file("Salt/3.mp3", 20)] {
            let files = [files[0].clone(), wrong];
            assert_eq!(find(&name, HASH, &files, &known), None);
        }
        assert_eq!(find(&name, HASH, &[], &known), None);
        assert_eq!(find(&format!("/x/../chapiton/{HASH}"), HASH, &files, &known), None);

        // A link in a torrent may lead to any file of the machine.
        write(&root.join("secret"), 30);
        symlink(root.join("secret"), own.join("Salt/3.mp3")).unwrap();
        symlink(&root, own.join("Out")).unwrap();
        for link in ["Salt/3.mp3", "Out/secret"] {
            assert_eq!(find(&name, HASH, &[file(link, 30)], &known), None, "{link}");
        }
    }

    #[test]
    fn a_shared_folder_is_never_the_download() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let known = [root.join("media/books")];
        fs::create_dir_all(&known[0]).unwrap();
        // The own folder is not there, and others have a file that is the same.
        let files = [file("Salt.m4b", 20)];
        for place in ["media", "media/downloads", "media/books", "media/downloads/chapiton"] {
            write(&root.join(place).join("Salt.m4b"), 20);
            write(&root.join(place).join("Private.txt"), 30);
            write(&root.join(place).join(HASH).join("Salt.m4b"), 20);
        }
        fs::remove_dir_all(root.join("media/downloads/chapiton").join(HASH)).unwrap();
        let name = format!("/downloads/chapiton/{HASH}");
        assert_eq!(find(&name, HASH, &files, &known), None);
        // Neither for a torrent that was in no folder at all.
        for name in ["/", "", "/nowhere", "C:\\"] {
            assert_eq!(find(name, HASH, &files, &known), None, "{name}");
        }
    }

    #[test]
    fn the_own_folder_needs_both_of_its_names() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let known = [root.join("books")];
        fs::create_dir_all(&known[0]).unwrap();
        let files = [file("Salt.m4b", 20)];
        let name = format!("/downloads/chapiton/{HASH}");
        // The only one that matches, and it is of another program.
        write(&root.join(HASH).join("Salt.m4b"), 20);
        assert_eq!(find(&name, HASH, &files, &known), None);
        let own = root.join("chapiton").join(HASH);
        write(&own.join("Salt.m4b"), 20);
        assert_eq!(find(&name, HASH, &files, &known), Some(own));
        // The own folder of another torrent is a folder like any other.
        let other = "f".repeat(40);
        let only = root.join("chapiton").join(HASH).join("Salt.m4b");
        assert_eq!(find(&name, &other, &files, &known), Some(only));
        // So is one of somebody else with this number: what is beside is theirs.
        let place = root.join("films").join(HASH);
        write(&place.join("Salt.m4b"), 20);
        write(&place.join("Private.txt"), 30);
        let name = format!("/downloads/films/{HASH}");
        assert_eq!(find(&name, HASH, &files, &known), Some(place.join("Salt.m4b")));
    }

    #[test]
    fn a_folder_of_the_system_is_never_the_download() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let known = [root.join("books")];
        fs::create_dir_all(&known[0]).unwrap();
        let size = fs::metadata("/usr/bin/env").unwrap().len() as i64;
        for (target, path) in [("/usr/bin", "env"), ("/", "usr/bin/env")] {
            let link = root.join("finished");
            symlink(target, &link).unwrap();
            let files = [file(path, size)];
            for name in ["/downloads/finished", target] {
                assert_eq!(find(name, HASH, &files, &known), None, "{name} {target}");
            }
            fs::remove_file(link).unwrap();
        }
    }

    #[test]
    fn two_folders_that_are_the_same_need_a_person() {
        let home = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(home.path()).unwrap();
        let known = [root.join("books")];
        fs::create_dir_all(&known[0]).unwrap();
        let (files, own) = ([file("Salt.m4b", 20)], format!("chapiton/{HASH}"));
        write(&root.join("one").join(&own).join("Salt.m4b"), 20);
        let name = format!("/downloads/{own}");
        let first = root.join("one").join(&own);
        assert_eq!(find(&name, HASH, &files, &known), Some(first.clone()));
        // The same folder under two names is one folder.
        symlink(root.join("one"), root.join("link")).unwrap();
        assert_eq!(find(&name, HASH, &files, &known), Some(first));
        write(&root.join("two").join(&own).join("Salt.m4b"), 20);
        assert_eq!(find(&name, HASH, &files, &known), None);
        // More of the name says which one.
        let name = format!("/torrents/two/{own}");
        assert_eq!(find(&name, HASH, &files, &known), Some(root.join("two").join(&own)));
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
        let find = |files: &[File]| find("/downloads/finished", HASH, files, &known);
        assert_eq!(find(&[file("Salt/1.mp3", 10)]), Some(place.join("Salt")));
        assert_eq!(find(&[file("Salt.m4b", 20)]), Some(place.join("Salt.m4b")));
        // Nothing tells them from the rest of the folder.
        assert_eq!(find(&[file("Salt.m4b", 20), file("Other.m4b", 30)]), None);
        // Neither here, once somebody put something else beside them.
        write(&place.join("Salt/.hidden"), 1);
        assert_eq!(find(&[file("Salt/1.mp3", 10)]), Some(place.join("Salt")));
        write(&place.join("Salt/CD 2/1.mp3"), 10);
        assert_eq!(find(&[file("Salt/1.mp3", 10)]), None);
        // The folder of the library is not a place for downloads.
        write(&known[0].join("Pier/1.mp3"), 10);
        let books = root.join("books");
        let pier = [file("Pier/1.mp3", 10)];
        assert_eq!(super::find("/downloads/books", HASH, &pier, &known), None);
        assert_eq!(super::find(books.to_str().unwrap(), HASH, &pier, &known), None);
    }

    #[test]
    fn the_volumes_of_a_container_are_read() {
        let text = "36 35 98:0 /mnt1 /media/my\\040torrents rw,noatime master:1 - ext3 /dev/x rw\n\
                    37 35 0:5 / /proc rw - proc proc rw\nnothing\n";
        assert_eq!(mounts(text), [PathBuf::from("/media/my torrents"), PathBuf::from("/proc")]);
    }
}
