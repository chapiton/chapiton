<img src="web/static/favicon.svg" alt="" width="96">

# Chapiton

Un serveur de livres audio auto-hébergé et un gestionnaire de demandes, dans un seul petit programme.

*[English](README.md) | Français*

*Chapitre* + *python* : sa langue marque la page. Ce projet veut faire le travail
d'[Audiobookshelf](https://github.com/advplyr/audiobookshelf) (bibliothèque, écoute, progression) et de
[ReadMeABook](https://github.com/kikootwo/ReadMeABook) (demandes, recherche, téléchargements) avec un seul programme et
une seule base de données, en utilisant le moins de mémoire possible. Il est écrit en Rust, pas en Python.

> [!WARNING]
> Le projet démarre tout juste, et la page ne permet pas encore de se connecter : seule l'API est utilisable. Ne
> l'exposez pas sur Internet.

## Compiler et lancer

Il faut [Rust](https://rustup.rs), Node 24 ou plus récent et [pnpm](https://pnpm.io). Compilez d'abord la page : le
serveur l'intègre.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p chapiton
```

Ouvrez ensuite <http://127.0.0.1:7733>. Ou avec Docker :

```bash
docker build -t chapiton .
docker run -p 127.0.0.1:7733:7733 -v chapiton:/data chapiton
```

| Variable | Par défaut | |
|---|---|---|
| `CHAPITON_LISTEN` | `127.0.0.1:7733` | Adresse et port. L'image écoute sur toutes les adresses de son conteneur |
| `CHAPITON_DATA` | `data` | Dossier de la base. Gardez-le sur un disque local, pas sur un partage réseau |
| `CHAPITON_HOSTS` | | Noms de domaine du serveur, séparés par des virgules. À remplir derrière un proxy : les autres noms sont refusés |
| `CHAPITON_BOOKS` | | Dossier de la première bibliothèque, créée au premier démarrage |
| `CHAPITON_LOG` | `info` | Niveau du journal : `warn`, `debug`… |

Au premier démarrage, le serveur écrit un code dans son journal. Le premier administrateur en a besoin pour créer son
compte. S'il perd son mot de passe : `chapiton reset-password NOM`.

L'organisation du dépôt et les commandes de développement sont dans le [README anglais](README.md#work-on-it).

## Licence

[MIT](LICENSE)
