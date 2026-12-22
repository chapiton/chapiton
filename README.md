# Veillée

An audiobook server and request manager in one small binary.

*English | [Français](README.fr.md)*

A *veillée* is an evening spent together listening to stories told aloud. This project aims to do the work of
[Audiobookshelf](https://github.com/advplyr/audiobookshelf) (library, streaming, progress) and of
[ReadMeABook](https://github.com/kikootwo/ReadMeABook) (requests, search, downloads) with one program and one
database, while using as little memory as possible.

> [!WARNING]
> This is the very beginning. The server lists libraries and books, and nothing can add any yet. There are **no user
> accounts**: do not expose it to the internet.

## Build and run

You need [Rust](https://rustup.rs), Node 24 or later and [pnpm](https://pnpm.io). Build the page first: the server
embeds it.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p veillee
```

Then open <http://127.0.0.1:7733>. With Docker instead:

```bash
docker build -t veillee .
docker run -p 127.0.0.1:7733:7733 -v veillee:/data veillee
```

| Variable | Default | |
|---|---|---|
| `VEILLEE_LISTEN` | `127.0.0.1:7733` | Address and port. The image listens on every address of its container |
| `VEILLEE_DATA` | `data` | Folder of the database. Keep it on a local disk, not on a network share |
| `VEILLEE_HOSTS` | | Domain names of the server, separated by commas. Needed behind a reverse proxy: other names are refused |
| `VEILLEE_LOG` | `info` | Level of the log: `warn`, `debug`… |

## Work on it

| Folder | |
|---|---|
| [`server/`](server) | The server, in Rust: axum and SQLite |
| [`web/`](web) | The page, in Svelte 5, built to static files |
| [`bench/`](bench) | Starts the real server on 10,000 books and fails if it uses too much memory |
| [`docs/`](docs) | [Design rules](docs/architecture.md) and the [problems to avoid](docs/lessons.md) |

```bash
cargo test                                    # server
cargo clippy --all-targets -- -D warnings
cd web && pnpm check                          # page
cargo build --release && cargo run --release -p veillee-bench   # memory budget
```

To work on the page, run the server, then `pnpm dev` in `web/`: it forwards the API calls to the server.

**Do not copy code from Audiobookshelf (GPL-3.0) or ReadMeABook (AGPL-3.0)**, not even translated to another language.
Work from their documentation, their issues and what a running server answers.

## Licence

[MIT](LICENSE)
