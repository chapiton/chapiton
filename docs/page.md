# What the page has to say

The server gives words such as `folder_unknown`, and the page makes sentences of them. These are the points that an
API alone does not show. The states and reasons of the requests are in the [design rules](architecture.md).

## First start

- When backups of an earlier server are there, say so before anybody creates an account, and offer to restore one.
  `GET /setup` does not tell it yet, only the log does.

## Libraries

- `GET /libraries/{id}/scan` can hold a problem with the path of a folder: `folder_empty`, `folder_unknown` or
  `folder_unreadable`. Say it in plain words, with a button "This is my library" that calls `POST
  /libraries/{id}/accept`, and before it: "If its disk is only unplugged, plug it back in instead." Without this
  button nobody finds the way out, so it is part of the first version.
- A request that could not be shelved for this reason says `disk_failed`: lead to that library.

## Player

- Always send `sent_at`, send what was heard offline in the order it was heard, and send `finished` only when the
  person says so.
- A device whose clock was wrong corrects the dates of its queue before it sends them.
- A jump counts after 5 seconds of listening. Somebody who picks a chapter and closes at once finds the old place
  again: `GET /me/history` allows "you were also at…".

## Requests

- `confirm` and `next` need the `key` of the release that the person saw. On a 409, read the request again.
- `to_do` holds what waits for the administrator. Show the books that nobody has apart: there is nothing to repair
  there.
- A book that waits for a tracker waits on purpose: say so, and which one, to the administrator only.
- `GET /requests/files` lists files that were kept in doubt. Forgetting a line does not remove a file: say it.
- `PUT /requests/settings` refuses unknown fields: leave out `folders` and `permissions_taken_back`, which only `GET`
  gives.
- After a restore, the permissions of the trackers for TorBox are taken back: `permissions_taken_back` says so, show
  it.

## Backups and import

- Before a download, say that the file holds the keys of Prowlarr, qBittorrent and TorBox, and must be kept like a
  password.
- After an import that was cut, the new accounts exist already: look again and offer them, instead of sending the same
  form.
- A bookmark that was deleted here comes back when the import runs again: say it before the second one.
