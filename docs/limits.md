# Known limits

Rare cases that were found by trying to break the server, and that are still there.

## Not tried yet

- Prowlarr, qBittorrent and TorBox with real accounts from start to end. The first two were tried for real, but on an
  invented site and without the internet.
- The import from a real Audiobookshelf server. `look` comes first and writes nothing: use it.
- A real network share, SELinux, rootless Docker, Podman, and the memory on x86-64.

## Library

- Fragmented MP4 and FLAC inside Ogg are reported as broken. Chapters in the comments of Opus and Ogg are not read.
- "C++" and "C#" are the same title, "Saga 1.5" and "Saga 15" too.
- Two files without tags, one after the other in the same folder, are taken as the same book.
- An empty mount point below the root of a library marks its books as missing. Their positions are kept.
- In a library of more than 2,000 folders of a single book, new files in the folder of a book that is already there
  are only seen by the scan every 6 hours.
- One picture inside a file can take the whole server to about 40 MiB for a moment.

## Listening

- An old "finished" that a device sends again after "not finished" marks the book again. The position does not change.

## Requests

- Two servers with one qBittorrent or one TorBox account share the same downloads: when one removes, the other sees
  them gone.
- A magnet with two hashes that changes its hash while Chapiton removes another download with its files can lose its
  own files. It was seen only when it was forced.
- An English book with a neutral title on a French site is accepted. The duration of the files is then the only check.
- When a private tracker does not give the hash of a torrent, nobody can know that a public site has the same one.

## Backups

- A copy that is sent to the server with one value of several hundred megabytes is held in memory. Only an
  administrator can send one.
- `chapiton restore` takes any input or output error as damage, and moves the database aside, whole.
