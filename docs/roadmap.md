# Roadmap

**What is done, what is being written and what comes next is on [the
board](https://github.com/orgs/chapiton/projects/1).** This page holds what does not change from week to week: the
order, and the rules that win over a feature.

The server first, then its container image, then the page, then the phone apps (iOS before Android).

## Simple first

People who get lost easily must be able to use Chapiton alone. This rule wins over adding a feature.

- **Three things are always in reach: resume the current book, find a book, ask for a book.** Resuming takes one tap
  after opening the app.
- At most three tabs, each with its name: Home, Library, Requests. No main action behind a menu, a long press or a
  swipe.
- Going back always returns to where the user was. Nothing they tap by mistake loses their position or a book.
- Speed, sleep timer and the like stay in the player. Settings of the server are for the administrator, and other
  users do not see them.
- A message says what happened and what to do, in plain words.
- **Test:** someone who has never seen the app resumes a book, finds one and asks for one, without help.

## Server

It does the work of a library, of a player and of a request manager. What it must never get wrong:

- A position is never lost, and is the same on every device.
- A doubt never deletes: a disk that is away, a file that cannot be read or a folder that looks different removes
  nothing.
- A doubt is private: a torrent goes to TorBox only when the administrator allowed it for every private tracker that is
  known to have it.
- A tracker that says "too many" is left alone by all the books.
- A book that is already there is never fetched again.
- At rest it takes less than 8 MiB of memory, and less than 16 while 16 people go through the library, for 10,000 books.
  On Linux arm64 it is about 9 and 14: the first limit is not kept yet, and it is not raised.

It must be easy to install: one container, one folder of books, and everything else chosen in the page. Nothing is set
in a file that can be found by itself or tested with a button.

The apps of Audiobookshelf are not supported. People, their positions and their bookmarks can be imported from it.

[Problems to avoid](lessons.md) says what each step must not get wrong, and [known limits](limits.md) what is still
wrong in rare cases.

## Container image

One static program, on a read-only system. It works under any user, and is not root unless somebody asks for it. No
version is published before the page can sign in. Versions are exact: there is no `latest`, because an older server
refuses the database of a newer one.

## Page

[What the page has to say](page.md) lists what the server expects from it. The mock-up goes through the rules above
before any screen is written.

## Phone apps

Tauri with the same screens. Playback, downloads and CarPlay are native. One trial on a real iPhone decides.
