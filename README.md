<img src="web/static/favicon.svg" alt="" width="96">

# Chapiton

A self-hosted audiobook server and request manager, in one small binary.

*English | [Français](README.fr.md)*

*Chapitre* (French for chapter) plus python: its tongue marks the page. This project aims to do the work of
[Audiobookshelf](https://github.com/advplyr/audiobookshelf) (library, streaming, progress) and of
[ReadMeABook](https://github.com/kikootwo/ReadMeABook) (requests, search, downloads) with one program and one
database, while using as little memory as possible. It is written in Rust, not in Python.

> [!WARNING]
> This is the very beginning, and the page cannot sign in yet: only the API can be used. Do not expose it to the
> internet. [The board](https://github.com/orgs/chapiton/projects/1) shows what works and what comes next.

## Install

You need Docker with Compose, on arm64 or x86-64. The image is 6.5 MB to download.

1. Copy [`compose.yaml`](compose.yaml) into an empty folder, and write the folder of your books in it.
2. `docker compose up -d`
3. Open `http://ADDRESS-OF-THE-MACHINE:7733` with the code that `docker compose logs chapiton` shows. Each start makes a
   new one: the last one counts.

No version is published yet. Until then, this makes the image that the file asks for, in a copy of this project:

```bash
docker build -t ghcr.io/chapiton/chapiton:0.1.0 .
```

[More about Docker](docs/docker.md): the user who owns the books, an example with qBittorrent and Prowlarr, updates,
backups, a reverse proxy, and how much memory it takes.

## Build and run

You need [Rust](https://rustup.rs), Node 24 or later and [pnpm](https://pnpm.io). Build the page first: the server
embeds it.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p chapiton
```

Then open <http://127.0.0.1:7733>.

| Variable | Default | In the image | |
|---|---|---|---|
| `CHAPITON_LISTEN` | `127.0.0.1:7733` | `0.0.0.0:7733` | Address and port |
| `CHAPITON_DATA` | `data` | `/data` | Folder of the database. Keep it on a local disk, not on a network share |
| `CHAPITON_BOOKS` | | `/books` | Folder of the first library, which is made when the server first starts |
| `CHAPITON_HOSTS` | | | Names that people type in the browser, separated by commas. Others are refused, an address is not |
| `CHAPITON_LOG` | `info` | | Level of the log: `warn`, `debug`… |

When it first starts, the server writes a code in its log. The first administrator needs it to create their account. If
they lose their password: `chapiton reset-password NAME`. This also removes their passkeys and the invitations that
they made, and signs them out everywhere.

## Work on it

| Folder | |
|---|---|
| [`server/`](server) | The server, in Rust: axum and SQLite |
| [`web/`](web) | The page, in Svelte 5, built to static files |
| [`bench/`](bench) | Starts the real server on 10,000 books and fails if it uses too much memory |
| [`docs/`](docs) | [Docker](docs/docker.md), [roadmap](docs/roadmap.md), [design rules](docs/architecture.md), [problems to avoid](docs/lessons.md) and [known limits](docs/limits.md) |

```bash
cargo test                                    # server
cargo clippy --all-targets -- -D warnings
cd web && pnpm check                          # page
cargo build --release && cargo run --release -p chapiton-bench   # memory budget
```

To work on the page, run the server, then `pnpm dev` in `web/`: it forwards the API calls to the server.

**Do not copy code from Audiobookshelf (GPL-3.0) or ReadMeABook (AGPL-3.0)**, not even translated to another language.
Work from their documentation, their issues and what a running server answers.

## Licence

[MIT](LICENSE)
