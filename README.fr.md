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
> l'exposez pas sur Internet. [Le tableau du projet](https://github.com/orgs/chapiton/projects/1), en anglais, montre ce
> qui marche et ce qui vient ensuite.

## Installer

Il faut Docker avec Compose, sur arm64 ou x86-64. L'image pèse 6,5 Mo à télécharger.

1. Copiez [`compose.yaml`](compose.yaml) dans un dossier vide, et écrivez-y le dossier de vos livres.
2. `docker compose up -d`
3. Ouvrez `http://ADRESSE-DE-LA-MACHINE:7733` avec le code que montre `docker compose logs chapiton`. Chaque démarrage
   en fait un nouveau : c'est le dernier qui compte.

Aucune version n'est encore publiée. D'ici là, cette commande fabrique l'image que le fichier demande, dans une copie du
projet :

```bash
docker build -t ghcr.io/chapiton/chapiton:0.1.0 .
```

[Plus de détails sur Docker](docs/docker.md) (en anglais) : l'utilisateur à qui sont les livres, un exemple avec
qBittorrent et Prowlarr, les mises à jour, les sauvegardes, un proxy, et la mémoire utilisée.

## Compiler et lancer

Il faut [Rust](https://rustup.rs), Node 24 ou plus récent et [pnpm](https://pnpm.io). Compilez d'abord la page : le
serveur l'intègre.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p chapiton
```

Ouvrez ensuite <http://127.0.0.1:7733>.

| Variable | Par défaut | Dans l'image | |
|---|---|---|---|
| `CHAPITON_LISTEN` | `127.0.0.1:7733` | `0.0.0.0:7733` | Adresse et port |
| `CHAPITON_DATA` | `data` | `/data` | Dossier de la base. Gardez-le sur un disque local, pas sur un partage réseau |
| `CHAPITON_BOOKS` | | `/books` | Dossier de la première bibliothèque, créée au premier démarrage |
| `CHAPITON_HOSTS` | | | Noms que l'on tape dans le navigateur, séparés par des virgules. Les autres sont refusés, pas une adresse |
| `CHAPITON_LOG` | `info` | | Niveau du journal : `warn`, `debug`… |

Au premier démarrage, le serveur écrit un code dans son journal. Le premier administrateur en a besoin pour créer son
compte. S'il perd son mot de passe : `chapiton reset-password NOM`.

L'organisation du dépôt et les commandes de développement sont dans le [README anglais](README.md#work-on-it).

## Licence

[MIT](LICENSE)
