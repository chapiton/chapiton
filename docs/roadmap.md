# Roadmap

The server first, then its container image, then the page, then the phone apps (iOS before Android).

## Simple first

People who get lost easily must be able to use Chapiton alone. This rule wins over adding a feature.

- **Three things are always in reach: resume the current book, find a book, ask for a book.** Resuming takes one tap
  after opening the app.
- At most three tabs, each with its name: Home, Library, Requests. No main action behind a menu, a long press or a swipe.
- Going back always returns to where the user was. Nothing they tap by mistake loses their position or a book.
- Speed, sleep timer and the like stay in the player. Settings of the server are for the administrator, and other users
  do not see them.
- A message says what happened and what to do, in plain words.
- **Test:** someone who has never seen the app resumes a book, finds one and asks for one, without help.

## 1. Server

1. **Accounts**, before anything can be exposed: administrator and listener. *Done.*
2. **Folder scan**: tags, chapters, covers, series, several files per book. Volume 2 comes before volume 10.
3. **Listening**: streaming that can start anywhere, a position that is never lost and is the same on every device.
4. **Search**, series, authors, and lists such as in progress and finished.
5. **Requests**: look for a book, download it, check it, put it in the library. A book already there is never fetched
   again. Found with the Audible catalogue and Prowlarr, downloaded with qBittorrent or TorBox.
6. **Moving in and staying safe**: import people and positions from Audiobookshelf, back up and restore the database.
   The apps of Audiobookshelf are not supported.
7. Later: **photos of authors and narrators**. The database has a place for them (`person.photo`).

It must be easy to install: one container, one folder of books, and everything else chosen in the page. Nothing is set
in a file that can be found by itself or tested with a button.

[Problems to avoid](lessons.md) says what each step must not get wrong. The memory budget applies to all of them.

## 2. Container image

- Done: one static program of 10 to 12 MB for arm64 and x86-64, started on both. Any user, never root, on a read-only
  system. A [compose file](../compose.yaml) of its own, and [an example with qBittorrent and Prowlarr](docker.md).
- To do: publish the first version (`.github/workflows/publish.yml`, started by hand), measure the memory on x86-64, and
  bring the rest under its limit of 8 MiB: it is about 9 on Linux.

## 3. Page

- Done: name, logo and its animation, colours and font, navigation for phone, tablet and desktop, home with the last
  books added, library sorted by title or by date.
- To do: covers, book page, player, search, requests, settings. The mock-up goes through the rules above before any of
  them is written.

## 4. Phone apps

Tauri with the same screens. Playback, downloads and CarPlay are native. One trial on a real iPhone decides.
