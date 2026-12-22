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
> internet.

## Build and run

You need [Rust](https://rustup.rs), Node 24 or later and [pnpm](https://pnpm.io). Build the page first: the server
embeds it.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p chapiton
```

Then open <http://127.0.0.1:7733>. With Docker instead:

```bash
docker build -t chapiton .
docker run -p 127.0.0.1:7733:7733 -v chapiton:/data chapiton
```

| Variable | Default | |
|---|---|---|
| `CHAPITON_LISTEN` | `127.0.0.1:7733` | Address and port. The image listens on every address of its container |
| `CHAPITON_DATA` | `data` | Folder of the database. Keep it on a local disk, not on a network share |
| `CHAPITON_HOSTS` | | Domain names of the server, separated by commas. Needed behind a reverse proxy: other names are refused |
| `CHAPITON_BOOKS` | | Folder of the first library, created when the server first starts |
| `CHAPITON_LOG` | `info` | Level of the log: `warn`, `debug`… |

When it first starts, the server writes a code in its log. The first administrator needs it to create their account. If
they lose their password: `chapiton reset-password NAME`.

## Work on it

| Folder | |
|---|---|
| [`server/`](server) | The server, in Rust: axum and SQLite |
| [`web/`](web) | The page, in Svelte 5, built to static files |
| [`bench/`](bench) | Starts the real server on 10,000 books and fails if it uses too much memory |
| [`docs/`](docs) | [Roadmap](docs/roadmap.md), [design rules](docs/architecture.md) and [problems to avoid](docs/lessons.md) |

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
