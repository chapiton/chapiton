//! What the program says when the disk refuses something. In a container it is the first thing that
//! goes wrong.
#![allow(clippy::unwrap_used)]

use std::{
    fs::{self, Permissions},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

use tempfile::TempDir;

fn program(data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_chapiton"));
    command.env("CHAPITON_DATA", data).env("CHAPITON_LISTEN", "127.0.0.1:0");
    command
}

fn allow(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

/// "user:group", as the messages write it.
fn owner(path: &Path) -> String {
    let found = fs::metadata(path).unwrap();
    format!("{}:{}", found.uid(), found.gid())
}

#[test]
fn a_data_folder_that_refuses_is_named_with_what_to_change() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    fs::create_dir(&data).unwrap();
    let database = data.join("chapiton.db");
    fs::write(&database, "").unwrap();
    // The folder, a folder that has to be made in it, and a file that another user left there.
    let inside = data.join("new");
    for (refused, start, named) in
        [(&data, &data, &data), (&data, &inside, &inside), (&database, &data, &database)]
    {
        allow(refused, 0o500);
        let output = program(start).output().unwrap();
        allow(refused, 0o700);
        let said = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(said.contains(&format!("cannot write in {}", named.display())), "{said}");
        if cfg!(target_os = "linux") {
            let user = owner(dir.path());
            assert!(said.contains(&format!("{} belongs to {user}", refused.display())), "{said}");
            assert!(said.contains(&format!("chown -R {user}")), "{said}");
        }
    }
}

#[test]
fn books_that_cannot_be_read_are_named_and_stop_nothing() {
    let dir = TempDir::new().unwrap();
    let (data, books) = (dir.path().join("data"), dir.path().join("books"));
    fs::create_dir(&books).unwrap();
    allow(&books, 0o000);
    let absent = dir.path().join("absent");
    for (books, data) in [(&books, data.join("1")), (&absent, data.join("2"))] {
        let mut server =
            program(&data).env("CHAPITON_BOOKS", books).stdout(Stdio::piped()).spawn().unwrap();
        let (mut output, mut said) = (server.stdout.take().unwrap(), String::new());
        while !said.contains(&format!("cannot read {}", books.display())) {
            let mut part = [0; 1024];
            let size = output.read(&mut part).unwrap();
            assert_ne!(size, 0, "it stopped: {said}");
            said.push_str(&String::from_utf8_lossy(&part[..size]));
        }
        assert!(said.contains("listening"), "{said}");
        assert!(server.try_wait().unwrap().is_none(), "{said}");
        server.kill().unwrap();
        server.wait().unwrap();
    }
    allow(&books, 0o700);
}
