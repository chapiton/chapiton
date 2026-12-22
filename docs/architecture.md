# Design rules

One process, one SQLite file, one container. The goal is a server that stays in the tens of megabytes with a large
library, and that a small home machine does not notice.

## Memory

- **Never load a whole library, or a whole object with everything attached to it.** Every list has pages of 200 rows at
  most, and lists do not read descriptions, files or chapters.
- **Continue after the last row** (`where (sort_title, id) > (?, ?)`) instead of skipping rows with `offset`, which reads
  everything it skips.
- **Every list has an index, and a test checks the query plan.** While choosing the language, one query corrected this way
  went from 57 ms to 0.6 ms on 10,000 books. No change of language gave as much.
- `bench/` runs the release binary on 10,000 books with 16 clients. CI refuses a change that goes over the budget. To
  raise the limit, say why in the commit.

## Reliability

- **One writer.** Every write goes through one thread, in a transaction. There is no "database is locked".
- **A panic fails one request, not the server.** Panics unwind, the write is rolled back, the reader returns to its pool.
- **Unknown domain names are refused**, so that another site cannot read the API through the browser of a user.
- **No HTTP answer hides an error.** An unknown API path is a 404 in JSON, never the web page.

## Accounts

- **An address is closed until someone opens it.** Routes go in `routes` or `admin_routes` of their module, and both need
  a session. A test reads the addresses in the code and tries each one without an account.
- An address that everyone reads and only an administrator changes is in both, each time with its own methods.
- The first administrator proves that they can read the log of the server, where the setup code is.
- The page gets a cookie that no script can read. The apps get a token. The database only has its hash.
- Hashing a password takes 7 MiB, so one at a time.

## Positions

- **The newest wins, by the time when the person was there**, not by the time when the report arrives.
- **Only what was heard moves a position.** A player that has just loaded, or that closes, says 0. A tap on a chapter
  counts once something was heard there.
- Positions are stored as they came, and limited to the duration when they are read. A scan that loses a file for a day
  moves nobody. A scan must update the row of a book, never replace it: the positions go with the row.
- `listening` has one row for each sitting. After a jump there is a new row, so the place before a wrong tap is still
  there. Code that writes a position without a report (an import) must also write a sitting, or that place can be lost.
- A device keeps its reports until the server answers 200, then forgets them. Sending them again changes nothing. It
  says `sent_at`, its own time, so that the server notices a wrong clock.
- A player reports every 10 to 30 seconds, when it stops, and just before a jump.

## One place for each thing

- `metadata.rs` is the only code that writes what a book is. The lists, series, people and search follow from it. What a
  person corrected wins over what a scan finds.
- `text.rs` gives the three forms of a text: `fold` to search, `sort_key` to sort, `key` to compare.
- `jobs.rs` runs all the work that goes on without a client. No module starts a loop of its own.
- `catalog.rs` has the shape of a book in a list (`Item`) and of a page (`Page`), and `browse/` what finds a book.
- Dates are in milliseconds since 1970, positions and durations in milliseconds.

## Search

- What a person types becomes words between quotes before it reaches FTS5. Nothing they type is a command or an error.
- Four short queries, from the best place to find a word to the others: title, author, series, anywhere. The number of a
  volume is not in the index: the other words are looked up, and the number is compared in `item_series`.
- Only when no book has every word: the closest word of the index that starts with the same letter, then the books that
  have some of the words. The answer then says `exact: false`.

## Lists that people make

- The positions of the books have room between them. Adding or moving a book writes one of them. The whole list is
  numbered again only after about twenty moves to the same place.

## Other programs

`services/` has one file for each program that the server talks to, and one shared HTTP client. These types are all that
the rest of the server needs from it:

- `Release`: something that can be downloaded, found by `prowlarr::search`. Its `key` names it from one search to the
  next. Its `link` may name an account of a tracker: store it, never send it to a client. It also keeps whether the
  release is private: a magnet never tells it.
- `Torrent`: what `prowlarr::torrent` makes of a link, with its info hash. It is private if the release or the file says
  so.
- `Program`: qBittorrent or TorBox. `add` gives an id, then `states`, `files` and `remove` take it. No trait: there are
  two of them. `files` is an error while nobody knows them. `remove` gives `false` if nothing of ours was there.
- `Download`: where one is. `State` is `waiting`, `running`, `done`, `stuck`, `failed` or `gone`.
- `Problem`: why a program did not do what was asked. `is_of_the_release` tells a bad release from a program that is
  away for a while: only the first one is worth another release.

What must stay true:

- **A secret never comes out**: not in an answer, a log, an error or a `Debug` output. Addresses are secrets too: many
  hold a key. A stored key goes to the address it was typed for, and nowhere else: the client follows no redirection by
  itself.
- **Only what Chapiton added is changed.** In qBittorrent it has the category `chapiton`, in TorBox the tag `chapiton`.
  Both are checked again on our side before each removal. A torrent that qBittorrent already has elsewhere is not added.
- **Each download of qBittorrent has a folder of its own**, `chapiton/{info hash}` in its usual folder. The files are
  only removed with the torrent if it is still there, and if no other torrent has its files in it. Else they stay.
- **A private torrent does not go to TorBox**, whose servers would use the account of the person on the tracker. The
  caller of `add` has to say that an administrator allowed it, for the tracker of this very torrent.
- **What TorBox receives gets its tag, or is taken back**, whatever fails in between and even if nobody waits any more.
  What cannot be taken back at once is tried again by the next `add`, until the server stops.
- **An address that a stranger wrote only leads to the Internet**: a redirection, or a link in an answer. `public::ask`
  is the only way to follow one. It checks numbers itself, and names at the moment of the connection, for each hop. Only
  the address that an administrator typed may be private, and no link leads back to it.
- **A path from outside is checked** by `Program::files`, and again before a file is written.
- After a wrong password nothing tries it again by itself: qBittorrent would ban the server.
- Each indexer is asked apart, because Prowlarr answers once the slowest one has.
- A file of TorBox grows as `.chapiton-{id}` in its folder, and gets its name once it is whole. Another call goes on
  from there.
- The tests never call the real programs: `app.outside.fix` says where theirs are.

## Rules for what comes next

- **Scan.** Compare path, size and date first. Open a file only if one of them changed. Inodes may help to recognise a
  renamed file, but they are not stable on network shares and never decide alone.
- **Background jobs.** The queue is in the database and survives a restart. Every job has a time limit and a number of
  tries. One limit for the whole server covers the heavy ones (ffmpeg, hashing, copies).
- **Audio files.** Write a new file next to the old one, check it (duration, chapters), then replace the old one by a
  rename. Do not start ffmpeg to change a tag.
- **Requests and library share the database.** Whether a book is already there is one query, made before any search.
- **Moving in from Audiobookshelf.** One module reads the answers of a running server and writes people and positions
  here. There is no API compatible with its apps.

## Why Rust and Svelte

The same small server was written in five languages, on the same database. Highest memory under load: Rust 22 MB, Bun 49,
Go 50, C# 126, Elixir 317. Only Rust and Go had been tuned for it, and Elixir ran before the query above was corrected.
Rust also has maintained libraries for the two parts that would be long to write, Socket.IO and audio tags.

The page is built to static files that the binary embeds, already compressed: nothing runs for it on the server.
