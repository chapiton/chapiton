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
- **SQLite keeps little.** The system has the pages of the file in memory anyway, and gives that memory back when others
  need it. Each connection keeps 256 KiB, and a reader is opened only when the others work.
- `bench/` runs the release binary on 10,000 books: the first scan of the folders and the rest after it, a new start
  with the scan and the backup of the day and the rest after them, then 16 clients that read the list, search and open
  books. Each has its line, because a job counts in the budget too. CI refuses a change that goes over the budget. To
  raise the limit, say why in the commit.
- **The image is built with musl.** On 10,000 books the server takes 3 MiB less than with glibc, at rest and at most, and
  a page takes 1 ms more. Closing the readers that rest saves 1 MiB more, but a page then takes three times as long.
- The folders of single books are watched only if all of them fit in the limit: 2,000 folders cost 1.4 MiB.
- On a Mac the bench shows more than on Linux. The certificates and the watch of the folders load frameworks of the
  system, about 5 MiB, and its allocator keeps most of what a job gave back.

## Reliability

- **One writer.** Every write goes through one thread, in a transaction. There is no "database is locked".
- **A migration that was published is never changed: a new one is added.** Somebody has a database made with it, where
  it never runs again. A test holds the hash of each.
- **A panic fails one request, not the server.** Panics unwind, the write is rolled back, the reader returns to its pool.
- **Unknown domain names are refused**, so that another site cannot read the API through the browser of a user.
- **No HTTP answer hides an error.** An unknown API path is a 404 in JSON, never the web page.

## Accounts

- **An address is closed until someone opens it.** Routes go in `routes` or `admin_routes` of their module, and both need
  a session. A test reads the addresses in the code and tries each one without an account.
- An address that everyone reads and only an administrator changes is in both, each time with its own methods.
- The first administrator proves that they can read the log of the server, where the setup code is.
- The page gets a cookie that no script can read. The apps get a token, and no cookie: one app may hold two accounts,
  and the cookie of the second would take the place of the first. The database only has the hash.
- Hashing a password takes 7 MiB, so one at a time. 16 strangers may wait for their turn, and apart from them 16 people
  who showed a session or a code. So a stranger who keeps all the places only prevents the sign-ins with a password.
- An account has a password, passkeys, or both. Without a password its hash is an empty text: no password is right, and
  the answer takes as long as any other. The last way in cannot be removed.
- **The whole origin of a passkey is kept, with its port**, and a sign-in must come from exactly there. Another program
  on another port of the same machine has the same relying party, and could ask for our keys. So a key made at one
  address of the server does not work at another one.
- **A challenge is signed, not stored.** Nobody can fill the memory or push out the challenge of somebody else by asking
  for many. Only the used ones are remembered, until they end, and 32 of one account at most, because the places are
  shared. A challenge names the session it was given to, or none, and the browser says whether it made a key or used
  one: so what was given for one use works for no other.
- A challenge is used up as the last step of the write. What fails before that leaves it, and the page can send the same
  key again with another name.
- **What opens an account for good needs a proof less than ten minutes old on this device** (`recent_proof`): a new
  passkey, a first password, a password or an invitation for the account of somebody else, a new administrator, the
  account of one that is opened again. Whoever finds an open page cannot make a way in for themselves.
- **A client sends the end of its request when it wants.** So the rights are asked before the body is read, then once
  more when all of it is there (`require_user`): whoever was signed out or lost their rights meanwhile changes nothing.
  A new address has nothing to do for it, only a line to add in `tests/bodies.rs` if it reads a body.
- **A body has 30 seconds, and one more for each KiB that came** (`body::in_time`), whoever sends it. So a phone on a
  bad network and a backup of several GB have the time that they need. Two minutes without a byte end it too. The answer
  is 408: nothing was done, and the same request may be sent again.
- A file of audio is sent as slowly as it is played. So who listens is looked at again each minute, and the file stops
  for whoever was signed out. A backup that is already on its way is sent to its end.
- **What opens the server is allowed once more in the transaction** (`still_admin`), because a request may still wait
  for others after its body. So is what an administrator changes after another program was asked, which may take a
  minute: a rule for a tracker, the login of TorBox, an import.
- **Administrators are made in one place** (`create_user_for`), which asks for the rights and for the proof by itself.
  An address that is written later cannot forget them. Only the first one is made without a proof.
- **The file of a backup is worth as much as the server.** It holds the hashes of the passwords and the keys of the
  services, and one that comes back brings its accounts. So a download, a file that is sent and a restore need the
  same proof, and so does an import. It is asked before the body is read (`Proven`).
- A restore and a file that was sent may wait behind other copies, so they look again at who asked before they change
  anything.
- **One device has one session.** Whoever comes in where somebody is signed in ends that session, in the same
  transaction. The new cookie takes the place of the old one, and nobody could end that session from there any more.
- A key that could never sign in is refused when it is made. Later is too late: the person already relies on it. One
  kind is accepted: a key of Ed25519 that has the right form and is no good point of the curve. The library does not say
  so before a signature. Only a broken authenticator makes one, and it never signs in, or opens only its own account.
- Only objects with their names are read from a passkey. The library would also take a list of the values.
- **A new way in leaves nothing of the old ones** (`close`): neither the devices, the passkeys, the password, nor the
  invitations that the account made. This is so for an invitation to an account, a password from an administrator and
  `chapiton reset-password`. Nobody can tell whether the way in was lost or taken. Somebody who changes their own
  password keeps their passkeys, which they see in their list.
- **An invitation works once.** Only the hash of its code is kept. It ends for good with the rights or the password of
  the administrator who made it. One for an account ends when this account is closed, gets another password or becomes
  an administrator. A trigger of the database does it, so no code that changes an account can forget it.

## Positions

- **The newest wins, by the time when the person was there**, not by the time when the report arrives.
- **Only what was heard moves a position.** A player that has just loaded, or that closes, says 0. A jump counts once
  five seconds were heard there, in one report or in several: a player often starts at 0 for a moment.
- Positions are stored as they came, and limited to the duration when they are read. A scan that loses a file for a day
  moves nobody. A scan must update the row of a book, never replace it: the positions go with the row.
- `listening` has one row for each sitting. After a jump there is a new row, so the place before a wrong tap is still
  there. Code that writes a position without a report (an import) must also write a sitting, or that place can be lost.
- A device keeps its reports until the server answers 200, then forgets them. Sending them again changes nothing. It
  says `sent_at`, its own time, so that the server notices a wrong clock. It sends them in the order in which they were
  heard: a date before 2020 or in the future takes its place from what comes after it in the same request. If such dates
  need more than one request, the device corrects them itself: the server would keep the end of the first one.
- A tap on "finished" or "not finished" may be up to one minute older than the last position: the clock of another device
  is often a little late. A position may not.
- A book that was only marked, then marked back, keeps its row at 0, off the home page, with the date when the book was
  started. If an import brought the book, the row still has the date of that place, and the next import leaves it alone:
  what the person said since stays. A book that was only marked here takes what an import says.
- A player reports every 10 to 30 seconds, when it stops, and just before a jump.

## Numbers

- **The number of what was removed never comes back.** SQLite gives the last number again, and a phone that was offline,
  a page that stayed open or a scan that runs would change what came after. So accounts, sessions, libraries, their
  folders, books, files, bookmarks, lists, jobs, requests, downloads and kept files have `autoincrement`. People,
  series and sittings do not: nothing is changed by their number. A test asks for this choice for each new table.
- **After a restore the next numbers start above the date**, in milliseconds, times 16. The backup does not know what
  was given after it, and the database that knows may be lost. On average the server gives far less than 16 numbers in a
  millisecond, so they stay below the date. Inside one large transaction it may give more.
- A number can be above the date all the same, mostly because the clock was wrong once. Then the next ones start much
  further, each time at another distance, but never above 2^52: a web page reads numbers exactly up to 2^53, and a
  backup with higher ones is refused.
- Numbers cannot help with a backup of another server, or with a server that starts empty without a restore: there, a
  number that a phone kept may be another book.
- An insert with `on conflict` takes a number even if it adds nothing. This does no harm, but it writes: work that
  comes back looks first (`jobs::enqueue`).

## Files

- **The database is not trusted to say which file to send.** It may be a copy from another machine. `GET /files/{id}`
  follows the links, then sends only a file below its library folder, with an extension of `catalog::AUDIO`, and never
  one below the folder of the server. So a library folder inside `/data` cannot be played.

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

## Scan

- **Paths, sizes and dates first.** They make the fingerprint of a book, and a file is only opened if it changed. The
  one file whose tags describe the book is read again when anything in the book changes.
- **A book is its files, not its folder.** The same sizes and dates somewhere else are the same book, if they left the
  first place. A copy whose original left later, with the same durations, takes its place unless somebody opened it.
  Inodes are not stable on network shares: nothing uses them.
- A place where every file is new is read after all the others: its book may be in the next folder, in a series that was
  numbered again. If it is nowhere, the new files are a better copy of it, unless they are another book: another ASIN or
  ISBN, or another title with another duration. That one is new, and the old one is missing with its positions. **Titles
  are compared as a whole.** No rule tells a note, "(version longue)", from what makes another book, "(1 of 5)".
- **A scan never deletes a book.** Without its files it is missing, and it waits for them.
- **A folder of a library is recognised, not guessed.** `shelve` leaves a hidden file with a number in it,
  `.chapiton-library`, before the first book that it writes. This number goes in the database (`folder.{id}` in
  `setting`), always after the file, so that a crash never leaves a number without its file. From then on the folder is
  the right one if it has the number, even with nothing else in it. If not, its disk is away or is another one: no book
  is missing, and nothing is written (`scan/identity.rs`).
- The file goes with the folder to a new disk. A number that the database does not know is learned, for a backup from
  before it. If the folder should have books, one of them must be there, with its size: the number may be the one of
  another server, or be under a disk that left. A folder without a number, because Chapiton only reads it, has one sign:
  empty, its disk may be away.
- Only a file has a number, not a link or a pipe. One that says nothing stays until an administrator accepts the folder.
- The scan then says `folder_empty` or `folder_unknown`. After a copy without the hidden files, or when somebody emptied
  the folder, an administrator accepts it as it is with `POST /libraries/{id}/accept`. The database takes the number of
  the folder, or a new one is written. A mistake loses nothing: the books are missing until the right disk is back and
  is accepted.
- **A refusal of the disk says nothing about a file.** What is known stays, and the next scan reads it again. The
  readers of tags take an error for the end of the file, so they read through `Source`, which remembers it.
- **A folder is left alone while it changes.** Dates of less than a minute, of its files or of the folder itself, put it
  off to the next scan. Many programs give a copy the dates of the first file, but not the folder.
- A link is followed only if it leads to the same library folder. `GET /files/{id}` has the same rule.
- The scan never enters the data folder of the server, and a library cannot be in it.
- **A tag may say anything.** What one file may take has a limit before it is read: bytes, number of chapters, points of
  a picture. A few hundred kB can ask for gigabytes. `lofty` keeps every tag of a FLAC or of an Ogg file, so their
  number is read before (`scan/comments.rs`). Above 5,000 the book stays, with the name of its folder.
- **One picture takes 24 MiB at most, one picture at a time.** What the decoder will keep and draw is counted before it
  starts, and a test measures the worst files. One of 470 kB went over its points a hundred times, which took 25
  seconds. The 24 MiB are above the budget on purpose: everybody sees a missing cover every day, and nobody sees a peak
  of one second during a scan. Above the limit the page gets the picture as it is, or nothing if it is inside a sound
  file. The tags of an Ogg file are read in one piece, so the covers that are too large there still take about 40 MiB
  while the other tags are read.
- The watcher only makes the page right sooner. Network shares say nothing, so every library is scanned every six hours.
  It adds jobs and writes nothing else.
- **A start and a restore scan everything at once.** The disk went on without the database, and the backups have no
  cover. The address of a lost cover is a 404 until the scan has made it again. But a scan that was cut by a crash
  belongs to the runner: one more beside it would start afresh, and one file would crash the server for ever.
- A request to read a book again stays until all its files were read, even if it comes while a scan reads them. Until
  then the book keeps its order and what is known of it.
- A cover is named after its content. Its address never shows another picture, and a browser asks for it once.
- **The name of a chapter** comes from a correction, then `metadata.json`, the chapters inside the files, the tag of
  each file, and the name of the file. A tag that has nothing but the title of the book and a number says nothing. The
  name of a file loses its number and what all the files repeat. What only counts stays empty: the page writes "Chapter
  N" in the language of the person. "PH-01" and "Le Phare T1 01" only count, when the book is "Le Phare". "Day 1" is a
  name that somebody gave. All of it is in `scan/chapters.rs`.
- **An author wrote the book.** "Name - translator" is left out of the authors, unless nobody else is there
  (`names::writers`). In "Name - preface by Another", the role leaves and the name stays. The table of the people only
  knows authors and narrators, so the others are not kept yet.
- **`RULES` in `scan/store.rs` is the version of what the scan makes of names and tags.** It is in the fingerprint of
  each book, beside the hash of its files. Add one after a change of these rules: the scan at the next start reads every
  book again, opens one file of each, and keeps the positions, the corrections and the covers.

## Background jobs

- The queue is in the database and survives a restart. One heavy job (ffmpeg, hashing, copies) and two light ones at
  once, for the whole server. The oldest that is due comes first. Nothing looks at the queue without a reason.
- Every job has a time limit and a number of tries. A server that stops gives the try back. A server that crashes does
  not, so that a job that crashes it is given up in the end. A job may run twice: it must accept what it left behind.
- Give a clone of `Stop` to every thread that a job starts. A thread cannot be killed: a heavy one that never ends keeps
  the only heavy place, the log says so, and the light jobs go on.
- **Work that comes back has its line in `jobs::plan`**, and nothing else to do. The runner calls it each time that it
  looks at the queue, so the next run is there after a start, a restore or a cancel, and as soon as one starts. It looks
  every six hours at least, which also corrects a date written while the clock was ahead.
- Everything that the server waits for when it stops ends in less than 10 seconds, after which Docker kills it.

## Backups

- One copy each day in `backups/`, made with `vacuum into` while the server works, checked before an older one is
  deleted. It has no session and no invitation: one that was used since would work again. The pictures are not in it.
- The daily copy that was just made always stays. The ones with a later date go first: they were made while the clock
  was ahead.
- A server without an administrator may have lost its database. It makes no copy, and when it starts the daily ones that
  it finds lose the end `-daily` of their name: the server never deletes them.
- The database and its copies hold password hashes: only their owner can read them (0600).
- **A file of a backup is kept like a password**, also one that was downloaded. It holds the keys and the password of
  Prowlarr, qBittorrent and TorBox in clear text, so that a restore brings everything back, except the permissions to
  send private torrents to TorBox: an administrator gives them again.
- A file that comes from elsewhere is never used as it is: only its rows are written in new tables. This also brings it
  to the version of the server.
- A restore is one transaction of the writer. Before it, the requests that run are dropped, as if their clients had
  left, and the jobs go back to the queue. So **only a request or a job may write in the database**: a task that a
  module starts by itself could write what it learnt from the old content in the new one. Adding a job from there is
  fine.
- Once a restore has begun to replace the content, **nothing deletes the copy of what was there before**, whatever the
  error. SQLite can fail with the whole change already in its log, for example on a full disk, and apply it when the
  database is opened again. So the error names the copy, and does not say which content there is.
- `chapiton restore` moves a damaged database aside. An error after that says what has moved, and where.
- `Error::DiskFull` says that the disk is full in plain words everywhere, with the status 507.

## Other programs

`services/` has one file for each program that the server talks to, and one shared HTTP client. These types are all that
the rest of the server needs from it:

- `Release`: something that can be downloaded, found by `prowlarr::search`. Its `key` names it from one search to the
  next. Its `link` may name an account of a tracker: store it, never send it to a client. It also keeps whether the
  release is private: a magnet never tells it.
- `Torrent`: what `prowlarr::torrent` makes of a link, with its info hash. It is private if the release or the file says
  so. Instead of it there may be a `Pause`: its site is left alone for now.
- `Program`: qBittorrent or TorBox. `add` gives an id, then `states`, `files` and `remove` take it. No trait: there are
  two of them. `files` is an error while nobody knows them. `remove` says whether it is done, whether nothing of ours
  was there, or in which folder the files stay.
- `Download`: where one is. `State` is `waiting`, `running`, `done`, `stuck`, `failed` or `gone`.
- `Problem`: why a program did not do what was asked. `is_of_the_release` tells a bad release from a program that is
  away for a while: only the first one is worth another release.

What must stay true:

- **A secret never comes out**: not in an answer, a log, an error or a `Debug` output. Addresses are secrets too: many
  hold a key. A stored key goes to the address it was typed for, and nowhere else: the client follows no redirection by
  itself.
- **Only what Chapiton added is changed.** In qBittorrent it has the category `chapiton`, in TorBox the tag `chapiton`.
  Both are checked again on our side before each removal. A torrent that qBittorrent already has elsewhere is not added.
- **Each download of qBittorrent has a folder of its own**, `chapiton/{info hash}` in its usual folder. A torrent
  that is elsewhere is never removed, whatever its category says: it was there before, or somebody moved it. The files
  are only removed with the torrent if no other one has its files in this folder, or was made of it. The list of all
  the torrents comes in pages, so it is read twice: if the two are not the same, the files stay. A torrent without a
  folder of its own only says where it is, so its files are read too.
- **A private torrent does not go to TorBox**, whose servers would use the account of the person on the tracker. The
  caller of `add` has to say that an administrator allowed it, for the tracker of this very torrent.
- **A program may fail on one download and not on the others** (`Said`). TorBox is asked for ten of them at a time: one
  that it says nothing about takes as long as an answer may take, and does not hold the others back.
- **What waits in the queue of TorBox is only removed if it was not there before**: a person may have put it there.
- **What TorBox receives gets its tag, or is taken back**, whatever fails in between and even if nobody waits any more.
  What cannot be taken back at once is tried again by the next `add`, until the server stops.
- **An address that a stranger wrote only leads to the Internet**: a redirection, or a link in an answer. `public::ask`
  is the only way to follow one. It checks numbers itself, and names at the moment of the connection, for each hop. Only
  the address that an administrator typed may be private, and no link leads back to it.
- **A path from outside is checked** by `Program::files`, and again before a file is written.
- After a wrong password nothing tries it again by itself: qBittorrent would ban the server.
- **A site that says "too many" (429) or refuses the account (403) is left alone** (`limits.rs`): nothing is fetched
  or searched there before the end of its pause, whoever asks, because it is the account of the owner that is limited.
  The site says how long, up to a day, else it is 1 hour, 4, 12, then 24 hours for all the others. If it says less
  again and again, it is not believed: the pause is at least the one before in this list. A torrent that it gives ends
  all of it. A pause is a row of `tracker_pause`, so it outlives a restart, but a restore may forget the last one. A
  person cannot end it: another fetch is what the site does not want.
- **After a pause one book asks, and the others wait for its answer.** A release that was refused asks a few minutes
  after the others, because the site may always refuse that one only.
- Each indexer is asked apart, because Prowlarr answers once the slowest one has.
- A file of TorBox grows as `.chapiton-{id}` in its folder, and gets its name once it is whole. Another call goes on
  from there. What comes without its length may be an error: until its end it is in `.chapiton-{id}.doubtful`, which no
  other call reads.
- The tests never call the real programs: `app.outside.fix` says where theirs are.

## The choice of a release

`requests::choose::rank` only computes: no network, no database. What it answers is `Good`, `Doubtful` or `Wrong`, and
only `Good` is taken without a person.

- **Each word of a title needs a reason to be there.** The book explains some of them (title, series, author, reader),
  the dictionary of `choose/words.rs` explains how releases are made, and one word that is left makes a doubt. Beside
  the title, without a mark between them, it makes another title. So there is no list of what tells two books apart:
  nobody could finish it. A new word in the dictionary must be one that no title depends on, or always make a doubt, or
  be a `Genre`: "[Policier]" is one, "Le Vent policier" is another title. When the subtitle of the book is a genre,
  another genre is a doubt. "Roman" and "Fiction" say too little for that: they are only a `Label`.
- **Small words count like the others**: "Le Jour de la nuit" is not "Le Jour et la nuit", and one author may write "Une
  nuit" and "La Nuit". They are only left out between the name of a series and the rest of a title: "Zoé Marin à l'école"
  is also "Zoé Marin 1 - L'école".
- A number is a volume, a part, or a doubt. The catalogue writes it in the title, in the subtitle or in the series:
  `Book` finds it in all three. Two years ("1939-1949") tell which book it is, one year does not. A number that
  is not 1 must also be in the release when the title does not tell the volume by itself: it stands beside the title ("Le
  Phare, tome 2") or the title is the name of the series ("Le Phare : La Trilogie du Phare 2"). "Le Phare" alone is how
  people write the first volume. But "Le Jour de sel (Les Marées 2)" is enough without its number. What stands behind the
  series ("The Lantern 2: A Story of Salt") may be the subtitle of all the volumes: a release that names the series
  needs the number too.
- What the catalogue writes behind the name of a series may be a title or a subtitle. "A Thriller" is a subtitle. For the
  others, a release that only says "The Lantern" is a doubt when the book may be the first volume.
- "61 Hours", "1793" and "128 kbps" are words like the others in the title of the catalogue. In a release, the title of
  the book is looked for first, and what is left may say how the release was made.
- A book that is several volumes is always a doubt: nobody writes in the same way which volumes it holds.
- The language is what the title names, else the one of its technical words ("lu par"), else the one of the site. But
  Prowlarr says "en-US" for the sites that hold every language. There, what says nothing is in English, unless its title
  or the other releases of the site show that it may not be.
- A size is only judged against the duration of the catalogue, never by itself. So is a duration in a title: "Zoé Marin -
  61 Hours" may be another book, and is a doubt unless "Zoé Marin" is known to last about as long.

## From a download to the library

`requests/shelve.rs` puts a downloaded folder in the library.

- **The downloaded files belong to somebody who shares them.** They are read or linked, and never written, moved or
  deleted. A linked file has two names and one content, so nothing ever writes in an audio file of the library. The
  cover and `metadata.json` are always files of their own.
- **Whoever shares the folder may change it at any time.** A file is opened without following a link, and must be the
  one that was found: same disk, same number on it, same size, same date, and a real path below the download.
- **Everything is checked before anything is written.** An error of the disk, a file that is not complete or a stop is
  an error, and is tried again.
- **A file is broken only when it holds less than it announces.** One that was made through a pipe, in fragments, or
  cut out of a longer one without being encoded again announces nothing, or the length of another file. The scan
  measures what it holds (`scan/flac.rs`, `scan/streamed.rs`), and the duration decides, as for an MP3 file. FLAC files
  that were joined without being encoded again count from the start in each part: they keep the longest length known.
- **One sign alone never refuses.** There are three: the name of the release, which was accepted before, its tags and
  its duration. `check.rs` has one table for the last two. Tags that name another book are a doubt if the duration is
  right, and a refusal if not. Another volume of the series, without the title, is refused in both cases.
- **The name of an album is read as the one of a release**, with `choose::says`: there is one dictionary, and a word
  that nothing explains is a doubt here too. But a file has other tags, so the author and the language may be missing in
  an album. Another language is a doubt, whatever the duration is: a translation is often as long. The start of a title
  alone, "Tides" for "Tides: Low Water", is enough with the right duration, and so is "Tides (Abridged)". The exact
  title of the catalogue is never the one of another book. An album with nothing but a year is a doubt: "1984" is one.
  So is a duration that is not the one of the book: "Zoé Marin - 61 Hours".
- **A doubt is not the fault of the release.** The files are whole and may be the book, so a person decides, and nothing
  is deleted. What a person accepts goes in as it is, all the files in their order, unless one of them is broken. After
  a refusal, the next release may be better.
- A folder with several books gives the right one only if everything that is left out is another book. There the title
  must be whole, and nothing in the name may be a doubt.
- **One rename shows the book.** It is made ready in a hidden folder beside its place, whose name is always the same
  for the same book. The next run removes what a crash left there. If the crash came after the rename, the next run
  finds the same book with the same files in its place, and only reads it.
- What exists in the library is never written over: the book gets another name beside it, "Title (2)". No book goes
  inside the folder of another one.

## Requests

`requests/flow.rs` leads a wish to the library, with three jobs: a search, one look at all the downloads, and the way
into the library. `people.rs` and `admin.rs` are the addresses.

- **A state changes in one transaction with the job that goes on from there.** So a server that stops anywhere goes on.
  `flow::plan` adds the job that is missing all the same, and stops a request whose job crashed three times.
- **The row of a download is there before the program is asked.** After a stop in between, the same program is asked for
  the same release, and gives back the download that it has.
- **A book of the library is never fetched**: this is asked with the wish, before each search, and before a download
  goes into the library. Another edition is the same book if the title and an author are the same. If only a short form
  of the title is the same, or if there is no author, the durations must agree too.
- **A release that proved to be bad stays in `refused_release`**, even when the request is gone. A program that is away,
  a full disk or a folder that is not mounted say nothing about a release: the request waits, longer each time.
- **`rank` never sees a refused release with the others**: a good one that was refused would hide the next choice. It
  may take a second, so it only runs in the job, on a thread of its own.
- **One answer proves nothing.** A download that failed or is gone must be so for a while. An error counts against a
  release only if the program answers well otherwise.
- **What nobody wants leaves its program, except what qBittorrent has whole**: it goes on giving it to others, and
  `kept_files` tells the administrator where it is. Only an administrator has it removed, by naming the release that
  they saw. A page that stayed open cannot speak about the one that came after.
- **What its program does not remove is told after a day** (`flow::stays_there`): TorBox may say nothing about one
  download for ever. It gets a line in `kept_files` too, and is not asked about any more. So does what stays in a
  program that was taken out of the settings. While a program does not answer at all, nothing is said: what nobody
  wants is removed when it is back.
- **A restore removes nothing.** What was leaving in the backup may have been asked for again since, and only the
  content that was replaced knew it. So `prepare` marks it (`flow::keep_what_was_leaving`): it stays in its program,
  whole or not, and in `kept_files`. The rest goes on from the backup. At worst a book is fetched twice.
- **A restore takes back every permission to send private torrents to TorBox** (`settings::take_permissions_back`): it
  may have been withdrawn since, and the owner can lose their account for ever. What TorBox has is only followed.
- **A restore forgets no private torrent**: `copy::carry_over` writes what `torrent_site` learned since the backup in
  the content that comes back, also from a damaged database that can still be read. If nothing can be read, or not
  which torrent a site had, a warning says it: on the terminal for `chapiton restore`, else in the log.
- **A torrent file is fetched once for all the attempts** (`requests/torrents.rs`), because a tracker counts each fetch
  and the owner is the one who is punished. Nothing is fetched while none of the programs that may have it answers, nor
  if the release is private and only TorBox is left without the permission. TorBox does not say how many places are
  free, and takes a torrent that it knows already even if there are none: only an attempt tells it, with the file that
  was kept.
- **A limited site says nothing about a release.** It is not refused, and it stays in the list while its site is not
  searched. Another one may be taken meanwhile, with the usual dates of the searches: the end of a pause alone is no
  reason to search every site again. Of two sites with the same torrent, one that gave nothing since its last limit
  comes last, however many people share it there. The reason is `tracker`, its detail names the site, and after three days it is in
  `to_do` even if an administrator chose a longer time.
- **A kept file holds the passkey of the owner**: it is in `torrents/` of the data folder (0600), and not in the
  database, because a backup is a copy of the database. Its name is made of the release, its tracker and whether it is
  private, so that the rule of another tracker never serves for it. The look at the downloads removes those that no
  search needs any more. It is synced before it gets its name, and what is read again must have the info hash of the
  release: what its site said, or the one of the torrent that came.
- **The rule of a tracker is read just before TorBox is asked**, not before Prowlarr gave the torrent or while
  qBittorrent says no, which may take minutes: a permission that is withdrawn meanwhile is not used. Accepted: one that
  is withdrawn while Chapiton already talks to TorBox comes too late.
- **A private torrent belongs to each private site that has it**, for ever: the account of the owner is still there once
  the book is in the library. `torrent_site` knows by info hash every site that had a torrent, whichever request found
  it, and TorBox gets it only if an administrator allowed it for each private one (`sites.rs`, the one place that
  decides). Once private stays private. The hashes of a torrent that was read are written too, because another site may
  have a magnet of it under another key.
- **A site is its name**, and so is its rule: Prowlarr gives the numbers again when it is installed again, to other
  sites. After a new name the administrator is asked once more. A "no" also counts for the names that are gone and had
  the same number, but a "yes" counts for one name only. Of several old rules for one name, all must say yes. Accepted:
  another site that gets the same name in Prowlarr cannot be told from the first one.
- **The number is only a sign of doubt.** If nobody has the name of a public site now and a private one has its number,
  it may be the same site, and what it had is private from then on. What a public site had is never deleted, because
  Prowlarr may be empty for a day.
- **A site that is gone still holds its private torrents back**, and the administrator has a way out. The detail of the
  request has the names of the sites that say no, in `trackers`. No listener ever gets them. `GET /requests/trackers`
  lists each name that is gone and has a private torrent or a rule, with `gone`, and with `same_number`: the site that
  has its number now. `PUT /requests/trackers` with `{"name": ..., "rule": ...}` sets the rule of a name, gone or
  not, and `"rule": null` goes back to the usual one, even if Prowlarr does not answer. Only a name that Chapiton never
  saw gets its error then: it may be the new name of a site. The name is not in the address, because it may hold a
  slash.
- **Prowlarr is asked just before TorBox gets a torrent**: a site may be private since the search, and a magnet never
  tells it. The permissions and what other searches found meanwhile are read in the transaction that writes the
  download, after that answer. If Prowlarr does not answer, the request waits.
- **The release of a site that is gone holds no book back**: it is passed, and a new search follows at once. A site with
  another name is gone too. The same torrent under another number or name of the site is another release.
- **Accepted: one release may be in both programs** if the server dies between the answer of TorBox and the database,
  and the permission for TorBox goes at that moment: qBittorrent is asked next. The one in TorBox stays there
  until the owner of the account removes it.
- **A download is asked for again once its files are there**: TorBox may need hours. What was refused meanwhile does not
  go into the library, nor does a book that somebody else brought.
- **The folder of qBittorrent is found by its end**, because another container names it in another way (`folders.rs`).
  The own folder of a torrent needs both of its names. If somebody moved a torrent, only its own files are taken. A
  folder that others share, or two that match, need a person.
- **The files decide, then a person.** If it is not certain that they are the book, the request stops, and nothing is
  removed or refused. An administrator who looked at them can say that they are. Taking a release by hand does not say
  it: they only saw its name.
- **A book that is on its way cannot be taken back.** It counts for each person who asked until its end. Else someone
  could fill the disk with one book after the other.
- **An ask counts for an hour, even if it is taken back** (`recent_ask`), because trackers punish an account that
  searches all the time. A request that nobody wants any more stays for this hour too, and nobody sees it (`left_at`):
  whoever asks for the book again finds it where it was, with the date of the next search.
- **What an administrator says with a refusal is for those who had asked at that moment** (`reads_word`): it may name
  one of them. Somebody who asks later only reads that the book is refused.
- **No request waits for ever without an administrator who knows it.** `moved_at` is when it last went on: to another
  step, or with more of its download. What stands still for `stalled_hours` is in the list `to_do`, whatever the reason:
  a program that was taken away, a torrent that never has its turn, a book that nobody has, or one whose job waits for
  the only heavy place. It goes on by itself all the same. `retry` takes it to another program if its own is not set any
  more.
- `reason` is a word that the page turns into a sentence. `detail` is only for an administrator.

## Moving in from Audiobookshelf

- `import/` reads a running server, with GET only. There is no API compatible with its apps.
- Its address and its token are in memory until the import starts (`App::import`), and nowhere else. An import that a
  restart interrupts is failed and must be started again. This is safe: what is already here does not change.
- An answer can have every file of every book that a person started. It is parsed while it arrives (`source.rs`), and
  only the fields that are named there stay in memory. A field may be missing or have another type (`loose.rs`).
- Each kind of text has a maximum length, and the end of a longer one is passed over while it arrives (`loose::Short`).
  What has such a text, or no number, is left out and reported. A title is never cut to be compared.
- A look lasts 2 minutes at most, whatever the other server does. Two people never move into one account.
- **A book that may be one of two is no match**, in both directions. ASIN, ISBN, path, then title and author. The
  durations must agree to 1 % or one minute in every case, because a position is a place in a recording.
- A position goes through `listen::progress::apply` as five seconds heard on a device called "Audiobookshelf", at the
  date of the other server. So the newest wins, and an older place is still in the history.
- The result of the last import is in `setting`, not in the job, which may be deleted.

## Rules for what comes next

- **Audio files.** Write a new file next to the old one, check it (duration, chapters), then replace the old one by a
  rename. Do not start ffmpeg to change a tag.

## Why Rust and Svelte

The same small server was written in five languages, on the same database. Highest memory under load: Rust 22 MB, Bun 49,
Go 50, C# 126, Elixir 317. Only Rust and Go had been tuned for it, and Elixir ran before the query above was corrected.
Rust also has maintained libraries for the two parts that would be long to write, Socket.IO and audio tags.

The page is built to static files that the binary embeds, already compressed: nothing runs for it on the server.
