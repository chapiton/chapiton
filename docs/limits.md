# Known limits

Cases that were found by trying to break the server, and that are still there. Most of them are rare.

## Not tried yet

- Prowlarr, qBittorrent and TorBox with real accounts from start to end. The first two were tried for real, but on an
  invented site and without the internet.
- The import from a real Audiobookshelf server. `look` comes first and writes nothing: use it, then import into a server
  that nobody uses yet, because an old position there may win over a newer one here.
- A real network share, SELinux, rootless Docker, Podman, the memory on x86-64, and the memory while many people listen.

## Library

- **Give a new book a new folder.** When all the files of a folder are replaced and no ASIN or ISBN tells the books
  apart, the same title or the same duration is enough: the server takes the new files for a better copy of the same
  book, which keeps its positions. Two files without tags both have the title of their folder. "C++" and "C#" are the
  same title, and here "Saga 1.5" and "Saga 15" too.
- An empty mount point below the root of a library marks its books as missing. Their positions are kept.
- A network share does not say what changes: new books are only seen by the next scan, every 6 hours or when an
  administrator starts it. In a library of more than about 2,000 folders, so are new files in the folder of a book that
  is already there.
- A translator or an illustrator is not an author: the page does not show them, and the search does not find them. Their
  names stay in the files.
- The scan may still read a strange name of a chapter or a person wrong. Correct the book by hand: every scan keeps it.
- FLAC inside Ogg is reported as broken. Chapters in the comments of Opus, Ogg and FLAC files are not read.
- One picture inside a file can take the whole server to about 40 MiB for a moment.

## Listening

- An old "finished" that a device sends again after "not finished" marks the book again. The position does not change.
- A device that was offline cannot know that its server started again from nothing, or took the backup of another one.
  What it kept may then count for another book, because the numbers of the books are not the same.

## Connections

- Only the body of a request has a limit of time. Nothing ends a connection that never sends all its headers, that does
  nothing between two requests, or that stops reading its answer, as a player that is paused does. A proxy in front of
  the server can end the first two.
- A stranger who tries hundreds of names at once prevents the sign-ins with a password, as long as it lasts. Passkeys
  and the devices that are signed in still work.
- Somebody who is signed in can keep the places of the others who are, with their own right password: no proof, no new
  password and no invitation with a password meanwhile. An administrator closes this account, which asks for no
  password. So can somebody who has an invitation, if they leave each time before it is used: the administrator removes
  it.
- Whoever is signed out hears what their player has already, and a minute more. A backup that is on its way to them is
  sent to its end.

## Requests

- Two servers with one qBittorrent or one TorBox account share the same downloads: when one removes, the other sees
  them gone.
- When Chapiton removes a download with its files from qBittorrent, it keeps the files that another torrent uses too. It
  cannot see one that reaches them by a symbolic link or another mount.
- For somebody who wants a book in French, a release in English is accepted if it comes from a site in French and its
  title does not tell the language. Only the duration and the tags of the files can stop it then.
- A tracker is its name in Prowlarr. Another site that gets the same name cannot be told from the first one, and has
  its rule, also the permission for TorBox: take this permission back first.
- When a private tracker does not give the hash of a torrent, the server does not know that a public site has the same
  one, and may send that one to TorBox.

## Backups

- A backup holds no pictures. The scan makes the covers again from the files, but one that a person chose is lost if it
  is not in the data folder any more.
- A copy that is sent to the server with one value of several hundred megabytes is held in memory. Only an
  administrator can send one.
- `chapiton restore` takes a database that the disk cannot read for a damaged one, and moves it aside, whole. It says
  where.
