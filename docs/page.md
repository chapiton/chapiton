# What the page has to say

The server gives words such as `folder_unknown`, and the page makes sentences of them. These are the points that an
API alone does not show. The addresses start with `/api/v1`, and the [design rules](architecture.md) say why.

## First start

- Somebody who lost their server must not start again from nothing. `GET /setup` does not say that backups of an earlier
  server are there, only the log does. So ask everybody: "Did you have a server before?"
- Nobody can restore from the page before there is an account. Either stop the server and use `chapiton restore`, or
  create the first account, then restore: the accounts of the backup take its place.

## People and libraries

- `DELETE /users/{id}` asks nothing, and removes the positions, the history, the bookmarks and the lists of this person.
  Offer `PATCH /users/{id}` with `{"disabled": true}` first: it keeps them.
- A passkey only works at the address where it was made, and never at an address in numbers. Before one is made, say so,
  and show the `origin` of each one in the list.
- Removing a passkey does not sign out the devices that came in with it. After a removal, offer the list of the devices.
- The code of an invitation is shown once: the server only keeps its hash.
- Before an invitation for an account is used, and before an administrator gives a password to somebody else, say: "The
  old keys and the old password will not work any more."
- A 403 with the `reason` `proof` is no refusal: ask for the password or the passkey, call `POST /me/proof`, then send
  the same request again. A proof is good for 10 minutes, on this device only. These need one: a new passkey, a first
  password, a password or an invitation for the account of somebody else, a new administrator, the account of an
  administrator that is opened again, an import, and a backup that is downloaded, sent or restored.
- Ask before, where a refusal comes too late: `GET /me/proof` gives `until`, in milliseconds, or null. Do it before the
  device makes a passkey, which would stay there for nothing. Do it before the download of a backup, whose refusal the
  page cannot read, and before a large file is sent.
- Whoever signs in or uses an invitation on a device where somebody is signed in ends that session. Say who is signed in
  before an invitation is used: the administrator who made it may have opened it on their own device.
- A 409 may have a `reason`. `known`: this passkey exists already. `too_many`: 20 passkeys, or 200 invitations, are
  there already, so some must go first.
- Somebody without a password who lost their only passkey cannot prove anything, not even on a device that is still
  signed in. Propose a password or a second passkey to whoever has only one, first of all to the only administrator.
- Removing a library, or a book whose files are gone, answers 409 when somebody would lose such things. Say it, then
  send it again with `?lose_positions=true`. To move a library, change its folders instead: the scan finds its books
  again, with their positions.
- `GET /libraries/{id}/scan` lists problems, each with a `path` and a `reason`. For `folder_empty` and `folder_unknown`,
  say in plain words: "If its disk is only unplugged, plug it back in instead." Then comes a button "This is my
  library", which calls `POST /libraries/{id}/accept` with `{"folder": path}`. Without this button nobody finds the way
  out, so it is part of the first version. After a mistake the books are missing, with their positions, until the right
  disk is back and accepted.
- This button is of no use for `folder_unreadable`: the folder is not there, or the server may not read it. The log says
  what to change.

## Player

- Always send `sent_at`, send what was heard offline in the order it was heard, and send `finished` only when the
  person says so.
- Report also when the player stops and just before a jump, and keep each report until the server answers 200.
- The server corrects the dates of a wrong clock within one request, which holds 200 reports at most. A device with a
  longer queue corrects them before it sends them.
- A jump counts after 5 seconds of listening. Somebody who picks a chapter and closes at once finds the old place
  again: `GET /me/history?item=ID` allows "you were also at…".

## Requests

`state` says where a request is, and `reason` what it waits for. An empty `reason` means that all goes well.

| `state` | `reason` |
|---|---|
| `asked` | None: an administrator has to accept it |
| `searching` | `nothing`: nobody has it yet. `doubtful`: an administrator may choose. `tracker`, `service` |
| `downloading` | `queued`: it waits for its turn in the program. `slow`, `service` |
| `shelving` | `queued`: one book at a time. `folder_not_found`, `disk_full`, `disk_failed`, `service` |
| `stopped` | `no_folder`, `to_check`, `gone`, `download_failed`, `failed`, or one of the disk as above |
| `done`, `refused` | None. `word` is what the administrator wrote with a refusal |

- A request that is `stopped` needs the administrator. `no_folder`: choose where the books go. `to_check`: is it the
  right book? Then `confirm`, else `next`. `gone` and `download_failed`: qBittorrent lost it, or cannot go on. After a
  repair, `retry` goes on at once.
- `GET /requests/all` is for the administrator, and has a `detail` too: the program and its problem for `service`, or
  the folder, or the error. With the problem `private_torrent`, TorBox may not have the torrent, and `trackers` names
  the trackers that do not allow it: each of them has to. Only an administrator gets these names.
- `disk_failed` also comes when the folder of the library is not the one that is known: `detail` says so, lead to that
  library. The server tries again for about a day, then the request is `stopped`.
- `GET /requests/all?to_do=true` holds what waits for the administrator, and what has not moved for long. Show the books
  that nobody has (`nothing`) apart: there is nothing to repair there.
- A book that waits for a tracker waits on purpose: say so, and which one, from `detail`, to the administrator only.
- `confirm` and `next` need the `release_key` that the person saw, as `key`. On a 409, read the request again.
- When somebody asks for a book or takes it back, a 409 may have a `reason`: `too_many`, `too_often` or `on_its_way`.
- `GET /requests/files` lists files that were kept: nobody wants them any more (`unused`), something else may need them
  (`shared`), or the program did not remove them (`not_removed`). Forgetting a line does not remove a file: say it.
- `PUT /requests/settings` replaces the four settings: one that is left out goes back to its usual value. It refuses
  unknown fields, so leave out `folders` and `permissions_taken_back`, which only `GET` gives.
- After a restore, the permissions of the trackers for TorBox are taken back: `permissions_taken_back` says so. Show it
  before somebody saves these settings, because that clears it.

### Trackers

- `GET /requests/trackers` lists them, each with its rule. `PUT /requests/trackers` replaces the rule of one, with
  `{"name": NAME, "rule": {"programs": ["torbox", "qbittorrent"], "private_to_torbox": false}}`. Without
  `private_to_torbox` the permission is taken back. Without `rule` the usual one comes back, and this works even when
  Prowlarr does not answer. The list does need Prowlarr.
- The name says which tracker it is. The `id` is only shown, and may change.
- Those that are `gone` come last: Prowlarr has no such name any more, but they had a private torrent or have a rule.
  `same_number` is the tracker that has the number of a gone one now. It may be its new name, or another site.
- When a tracker that is gone holds a book back, say: "NAME is not in Prowlarr any more, but this torrent is still
  private there. May TorBox have the private torrents of NAME? It can cost you your account there." Add `same_number` as
  its possible new name. A yes is a `PUT` for the name that is gone, with its `programs` as in the list and
  `"private_to_torbox": true`, then `retry` for the book.
- A tracker with a new name asks for the permission once more, so say why: "NAME is new here. If you only renamed it,
  allow it again." A yes counts for one name only. A no for the new name also counts for the one before, if the
  number is the same.

## Backups and import

- Before a download, say that the file holds the keys of Prowlarr, qBittorrent and TorBox, and must be kept like a
  password.
- Before a restore, say that the accounts, the passwords, the passkeys and the positions go back to the day of the
  backup, that the invitations are gone, and that everybody signs in again. `saved_as` names the backup of what was
  there just before: show it.
- Import once the first scan has ended. Positions in books that are not here are left out, and `look` counts them in
  `not_here`. When these books are here, import again.
- `look` may take 2 minutes, and a proxy may cut it before.
- After an import that was cut, the new accounts exist already: look again and offer them, instead of sending the same
  form.
- A bookmark that was deleted here comes back when the import runs again: say it before the second one.
