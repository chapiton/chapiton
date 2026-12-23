//! Says why the disk refuses something, and what to change. In a container it is the first thing
//! that goes wrong, and "permission denied" alone does not even name the folder.

use std::{
    fmt::{self, Display},
    fs, io,
    os::unix::fs::MetadataExt,
    path::Path,
};

/// `data` is the folder of the server, if that is where it wants to write. If not, it wants to read
/// the folder of a library.
pub fn refused(path: &Path, data: Option<&Path>, error: &io::Error) -> String {
    let wish = if data.is_some() { "write in" } else { "read" };
    let advice = match error.kind() {
        io::ErrorKind::NotFound => {
            ". Mount the folder there: see \"volumes\" in the compose file".to_owned()
        }
        io::ErrorKind::PermissionDenied => rights(path, data),
        io::ErrorKind::ReadOnlyFilesystem => {
            ". Mount a folder there that is not read-only".to_owned()
        }
        _ => String::new(),
    };
    format!("cannot {wish} {}: {error}{advice}", path.display())
}

/// Who owns it, who asks, and which of the two can change. The folder of a library may be a whole
/// disk: no command here goes through it, because it would take the files of others from them.
fn rights(path: &Path, data: Option<&Path>) -> String {
    // The file itself may not exist: its folder is then what refuses.
    let owned = path.ancestors().find_map(|place| Some((place, Owner::of(place)?)));
    // Linux gives this folder to the user of the process. Others have no such folder.
    let (Some((place, owner)), Some(user)) = (owned, Owner::of(Path::new("/proc/self"))) else {
        return String::new();
    };
    let named = place.display();
    if owner.user == user.user {
        let rights = if data.is_some() { "u+rwX" } else { "u+rX" };
        return format!(
            ". {named} belongs to {owner}, who runs the server, and its rights refuse it. Change \
             them on the machine (chmod {rights})"
        );
    }
    let mut advice = format!(". {named} belongs to {owner} and the server runs as {user}. ");
    advice += &match data {
        // All of it: with the database alone the server would start, and its backups fail.
        Some(data) if place.starts_with(data) => format!(
            "If only this server uses {}, give it to this user on the machine (chown -R {user})",
            data.display()
        ),
        Some(data) => format!(
            "Make {} on the machine and give it to this user (chown {user})",
            data.display()
        ),
        None => "Let this user read it on the machine".to_owned(),
    };
    // Nobody should run the server as root because of a message.
    if owner.user != 0 {
        advice += &format!(", or start the server with \"user: {owner}\" in the compose file");
    }
    advice
}

/// Asks the disk, and leaves nothing on it. A doubt is a yes: `shelve` says the rest.
#[cfg(target_os = "linux")]
pub fn can_write(folder: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;

    // A file without a name. Some disks have none, but they look at the rights first.
    let file = fs::File::options().write(true).custom_flags(libc::O_TMPFILE).open(folder);
    let refusal = file.err().map(|error| error.kind());
    !matches!(refusal, Some(io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem))
}

/// The other systems only say it when a book comes.
#[cfg(not(target_os = "linux"))]
pub fn can_write(_: &Path) -> bool {
    true
}

struct Owner {
    user: u32,
    group: u32,
}

impl Owner {
    fn of(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|found| Self { user: found.uid(), group: found.gid() })
    }
}

/// As Docker and `chown` write it.
impl Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", self.user, self.group)
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_the_folder_of_the_server_changes_hands() {
        let user = Owner::of(Path::new("/proc/self")).unwrap();
        // All of these belong to root, who never runs the server.
        if user.user == 0 {
            return;
        }
        let said = |path: &str, data: Option<&str>| {
            let refusal = io::ErrorKind::PermissionDenied.into();
            refused(Path::new(path), data.map(Path::new), &refusal)
        };
        let ours = said("/etc/chapiton.lock", Some("/etc"));
        assert!(ours.contains(&format!("/etc belongs to 0:0 and the server runs as {user}")));
        assert!(ours.contains("If only this server uses /etc"), "{ours}");
        assert!(ours.ends_with(&format!("(chown -R {user})")), "{ours}");
        // The folder above may be a whole disk, and so may the one of the books.
        let new = said("/etc/new/data", Some("/etc/new/data"));
        assert!(new.contains("/etc belongs to 0:0") && new.contains("Make /etc/new/data"), "{new}");
        assert!(new.ends_with(&format!("(chown {user})")), "{new}");
        for books in ["/etc", "/etc/new/books"] {
            let said = said(books, None);
            assert!(said.starts_with(&format!("cannot read {books}")), "{said}");
            assert!(said.contains("/etc belongs to 0:0") && !said.contains("chown"), "{said}");
        }
    }
}
