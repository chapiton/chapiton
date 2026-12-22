# Veillée

Un serveur de livres audio et un gestionnaire de demandes, dans un seul petit programme.

*[English](README.md) | Français*

Une *veillée*, c'est une soirée passée ensemble à écouter des histoires racontées à voix haute. Ce projet veut faire le
travail d'[Audiobookshelf](https://github.com/advplyr/audiobookshelf) (bibliothèque, écoute, progression) et de
[ReadMeABook](https://github.com/kikootwo/ReadMeABook) (demandes, recherche, téléchargements) avec un seul programme et
une seule base de données, en utilisant le moins de mémoire possible.

> [!WARNING]
> Le projet démarre tout juste. Le serveur affiche les bibliothèques et les livres, mais rien ne permet encore d'en
> ajouter. Il n'y a **pas de comptes utilisateurs** : ne l'exposez pas sur Internet.

## Compiler et lancer

Il faut [Rust](https://rustup.rs), Node 24 ou plus récent et [pnpm](https://pnpm.io). Compilez d'abord la page : le
serveur l'intègre.

```bash
cd web && pnpm install && pnpm build && cd ..
cargo run --release -p veillee
```

Ouvrez ensuite <http://127.0.0.1:7733>. Ou avec Docker :

```bash
docker build -t veillee .
docker run -p 127.0.0.1:7733:7733 -v veillee:/data veillee
```

| Variable | Par défaut | |
|---|---|---|
| `VEILLEE_LISTEN` | `127.0.0.1:7733` | Adresse et port. L'image écoute sur toutes les adresses de son conteneur |
| `VEILLEE_DATA` | `data` | Dossier de la base. Gardez-le sur un disque local, pas sur un partage réseau |
| `VEILLEE_HOSTS` | | Noms de domaine du serveur, séparés par des virgules. À remplir derrière un proxy : les autres noms sont refusés |
| `VEILLEE_LOG` | `info` | Niveau du journal : `warn`, `debug`… |

L'organisation du dépôt et les commandes de développement sont dans le [README anglais](README.md#work-on-it).

## Licence

[MIT](LICENSE)
