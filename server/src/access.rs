//! Says why the disk refuses something, and what to change. In a container it is the first thing
//! that goes wrong, and "permission denied" alone does not even name the folder.

use std::{
    fmt::{self, Display},
    fs, io,
    os::unix::fs::MetadataExt,
    path::Path,
};

/// `wish` is what the server wanted: "read" or "write in".
pub fn refused(wish: &str, path: &Path, error: &io::Error) -> String {
    let advice = match error.kind() {
        io::ErrorKind::NotFound => {
            ". Mount the folder there: see \"volumes\" in the compose file".to_owned()
        }
        io::ErrorKind::PermissionDenied => rights(path),
        io::ErrorKind::ReadOnlyFilesystem => {
            ". Mount a folder there that is not read-only".to_owned()
        }
        _ => String::new(),
    };
    format!("cannot {wish} {}: {error}{advice}", path.display())
}

/// Who owns it, who asks, and which of the two can change.
fn rights(path: &Path) -> String {
    // The file itself may not exist: its folder is then what refuses.
    let owned = path.ancestors().find_map(|place| Some((place.display(), Owner::of(place)?)));
    // Linux gives this folder to the user of the process. Others have no such folder.
    let (Some((place, owner)), Some(user)) = (owned, Owner::of(Path::new("/proc/self"))) else {
        return String::new();
    };
    if owner.user == user.user {
        return format!(
            ". {place} belongs to {owner}, who runs the server, and its rights refuse it. Change \
             them on the machine (chmod -R u+rwX)"
        );
    }
    let mut advice = format!(
        ". {place} belongs to {owner} and the server runs as {user}. Give it to this user on the \
         machine (chown -R {user})"
    );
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
    fn a_folder_of_another_user_is_given_or_the_server_changes() {
        let user = Owner::of(Path::new("/proc/self")).unwrap();
        let refusal = io::ErrorKind::PermissionDenied.into();
        // Of root, who never runs the server.
        let said = refused("write in", Path::new("/new/folder"), &refusal);
        if user.user != 0 {
            assert!(said.contains(&format!("/ belongs to 0:0 and the server runs as {user}")));
            assert!(said.ends_with(&format!("(chown -R {user})")), "{said}");
        }
    }
}
