# Chapiton with Docker

> [!WARNING]
> The page is not ready yet: what it does here can only be done with the API for now.

The [README](../README.md#install) says how to start it with one file and one folder of books. This page has the rest.

- [Which user, and which folders](#which-user-and-which-folders)
- [With qBittorrent and Prowlarr](#with-qbittorrent-and-prowlarr)
- [Update, back up, restore](#update-back-up-restore)
- [From outside your home](#from-outside-your-home)
- [How much memory it takes](#how-much-memory-it-takes)

## Which user, and which folders

`user:` is the one who owns the books on your machine: the command `id` gives the two numbers. The server is this user
from its start to its end, and it is root only if you write root there. So it cannot correct the rights of a folder by
itself. If a folder refuses, the log names it, its owner, and what to change: `docker compose logs chapiton`. Never use
`chown -R` on a whole disk or on a folder that other programs use: it takes their files from them.

If you change `user:` after the first start, `/data` still belongs to the one before. Give it to the new one, here 1001:

```bash
docker run --rm --volumes-from $(docker compose ps -aq chapiton) alpine:3.24 chown -R 1001:1001 /data
docker compose up -d
```

| In the container | |
|---|---|
| `/data` | The database, its backups, the covers. A Docker volume is right for it. So is a folder of a local disk that nothing else uses, not a network share: SQLite needs locks that shares often do not have |
| `/books` | Your books. A network share is fine. Chapiton never changes a book, so it can be read-only |

On a network share the system does not say when a book arrives. It then comes with the next scan, which is every few
hours, or at once with a scan from the page.

If the books are on a disk or a share that comes after Docker when the computer starts, Chapiton finds an empty folder,
or does not start. No book and no position is lost: `docker compose restart` once the disk is there.

## With qBittorrent and Prowlarr

People can then ask for books. Here the books and the downloads are two folders of **one** folder of your machine,
`/srv/media`, with `audiobooks` and `torrents` in it.

```yaml
name: chapiton
services:
  chapiton:
    image: ghcr.io/chapiton/chapiton:0.1.0
    user: "1000:1000"
    ports: ["7733:7733"]
    environment:
      CHAPITON_BOOKS: /media/audiobooks
    volumes:
      - data:/data
      # One folder for both: a book that qBittorrent still shares then takes its room once. With two, it is copied.
      - type: bind
        source: /srv/media
        target: /media
        bind: { create_host_path: false }
    restart: unless-stopped
    mem_limit: 128m
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]

  qbittorrent:
    image: linuxserver/qbittorrent:5.3.1
    environment: { PUID: 1000, PGID: 1000, TZ: Europe/Paris }
    # Its page, for this machine only.
    ports: ["127.0.0.1:8080:8080"]
    volumes:
      - qbittorrent:/config
      - /srv/media/torrents:/downloads
    restart: unless-stopped

  prowlarr:
    image: linuxserver/prowlarr:3.2.1
    environment: { PUID: 1000, PGID: 1000, TZ: Europe/Paris }
    ports: ["127.0.0.1:9696:9696"]
    volumes:
      - prowlarr:/config
    restart: unless-stopped

volumes:
  data:
  qbittorrent:
  prowlarr:
```

1. Create the two folders and give them to the user of the three programs. If one is there already and holds the files
   of other programs, use another name, here and in the file:

   ```bash
   sudo mkdir -p /srv/media/audiobooks /srv/media/torrents
   sudo chown 1000:1000 /srv/media/audiobooks /srv/media/torrents
   ```

2. `docker compose up -d`. The first password of qBittorrent is in `docker compose logs qbittorrent`: choose yours in
   its page, at `http://127.0.0.1:8080`. Prowlarr asks for one in its own page, at `http://127.0.0.1:9696`, where you
   also add your sites and find its API key.
3. In Chapiton, the address of qBittorrent is `http://qbittorrent:8080` and the one of Prowlarr `http://prowlarr:9696`.
   Each has a button that tests it.

Nothing else has to be said about folders: Chapiton finds what qBittorrent downloaded, even if the two containers name
the same folder in another way. What comes from TorBox is first written in `/data`, so the volume needs room for it.

If Chapiton already ran with the file of the README, its library stays at `/books`, because `CHAPITON_BOOKS` only counts
at the first start. Change the folder of this library to `/media/audiobooks` (`PATCH /api/v1/libraries/1`): its books
and the positions stay.

## Update, back up, restore

- **Update**: write the new version in the compose file, then `docker compose up -d`. The database follows by itself.
  Each version has its number, and there is no `latest`: an older server refuses the database of a newer one, so nobody
  should change version without knowing it.
- **Back up**: a copy of the database is made each day in `/data/backups`, the first one a day after the first start,
  and the last 7 are kept. `docker compose cp chapiton:/data/backups .` brings them all here, even if Chapiton does not
  start. Keep one on another disk, and keep it like a password: it holds those of your other programs.

  The page cannot make one yet. To have one now, for example before an update, with the name and the password of an
  administrator:

  ```bash
  curl -c cookies.txt -H 'Content-Type: application/json' -d '{"name": "NAME", "password": "PASSWORD"}' \
    http://127.0.0.1:7733/api/v1/session
  curl -b cookies.txt -X POST http://127.0.0.1:7733/api/v1/backups
  rm cookies.txt
  ```

  It goes into the same folder, and the server never deletes it by itself.
- **Restore**: the page cannot do it yet either. With the name of one of these copies:

  ```bash
  docker compose stop chapiton
  docker compose run --rm chapiton restore backups/chapiton-20260131-030000-daily.db
  docker compose up -d
  ```

  Everybody signs in again, with the names and the passwords of the backup. The command says where it put what was there
  before. On a new server, bring the copy there after the `stop`, with
  `docker compose cp --archive COPY.db chapiton:/data/COPY.db`, then `restore COPY.db`. `--archive` gives the file to
  the user of the server.
- **Remove**: `docker compose down` keeps everything. **`docker compose down -v` deletes the accounts, the positions and
  the backups**, without a question. It never touches the books.

- **A lost password**: `docker compose exec chapiton /chapiton reset-password NAME`. This gives a new password. It also
  removes the passkeys of this account and the invitations that it made, and signs it out everywhere.

## From outside your home

The port is plain HTTP: do not open it on your router. Put a reverse proxy in front, such as Caddy, for the certificate,
and write the name that you type in the browser in `CHAPITON_HOSTS`. Other names are refused, so that another site
cannot use your browser to read your library. An address such as `192.168.1.10` always works.

`"7733:7733"` is open to your whole network. Docker opens it in the firewall by itself, so a rule of `ufw` does not
close it. On a rented server, or with an IPv6 address that everybody can reach, this is the whole Internet.
`"127.0.0.1:7733:7733"` is only for this machine, and is what a proxy on the same machine needs.

## How much memory it takes

With 10,000 books, the server itself holds 2 MiB at rest, and 5 after 16 people read the library at the same time. Its
program and its database add 7, which Linux keeps in memory because nobody else needs the room.

`docker stats` also counts what Linux keeps of the disk: it says 4 MiB if the same files were read before, and up to
50 after a first scan or a start of the computer. This is not a leak. Linux takes it back when somebody needs it: with a
limit of 64 MiB, the same scan runs and nothing is refused.

A large cover may take 24 MiB for a moment, so do not set `mem_limit` below 64 MB.

These figures were measured on arm64. The image for x86-64 works too, but its memory is not measured yet.
[The bench](../bench) measures the server alone, without what Linux keeps.
