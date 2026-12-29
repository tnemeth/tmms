# tmms

[![CI](https://github.com/tnemeth/tmms/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/tnemeth/tmms/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/tnemeth/tmms?label=release)](https://github.com/tnemeth/tmms/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

*[English version](README.md)*

**tmms** est un lecteur de musique pour terminal, dans l'esprit de xmms. Il est
écrit en Rust.

Il dessine son interface avec ncurses et confie la lecture à
[mpv](https://mpv.io). Il fonctionne sous Linux et sous Android, dans Termux.

![La liste de lecture, avec l'analyseur de spectre](doc/screenshots/playlist.png)

<p>
  <a href="doc/screenshots/collection.png"><img src="doc/screenshots/collection.png" width="32%" alt="La collection"></a>
  <a href="doc/screenshots/stations.png"><img src="doc/screenshots/stations.png" width="32%" alt="Les stations de radio"></a>
  <a href="doc/screenshots/amber.png"><img src="doc/screenshots/amber.png" width="32%" alt="Le thème de couleurs amber"></a>
</p>

L'interface, l'aide et la page de manuel sont en anglais.


## Fonctionnalités

- Listes de lecture tirées d'un dossier, d'un fichier `.m3u` ou d'un seul fichier.
- Collection à parcourir, pour essayer des morceaux et composer la liste.
- Radios Internet, avec titres diffusés et reconnexion.
- Recherche, filtres par genre et par année, tri, lecture aléatoire.
- Analyseur de spectre.
- Thèmes de style et de couleurs.
- Session reprise au lancement suivant.
- Changements sur le disque intégrés à la liste pendant la lecture.


## Prérequis

- Linux (Debian, Ubuntu…) ou Termux.
- [mpv](https://mpv.io), pour la lecture.
- Pour compiler : Rust 1.91 ou plus récent avec cargo, un compilateur C et les fichiers
  de développement de ncurses (caractères larges).
- `ffmpeg`, facultatif : spectre des fichiers Opus et WMA.

Sous Debian et Ubuntu :

```sh
sudo apt install mpv build-essential libncurses-dev
```


## Installation


### Debian testing

Télécharger le fichier `.deb` depuis la
[page des versions](https://github.com/tnemeth/tmms/releases), puis lancer dans son
dossier :

```sh
sudo apt install ./tmms_*.deb
```

Le paquet est destiné à Debian testing ou unstable, sur un PC 64 bits (`amd64`). Il
installe mpv, et un exemple de configuration dans `/usr/share/doc/tmms/examples/`.


### Depuis les sources

```sh
git clone https://github.com/tnemeth/tmms.git
cd tmms
make install
```

Le binaire va dans `/usr/local/bin` (`~/bin` sous Termux), avec sa page de manuel.
Une configuration par défaut est installée s'il n'y en a pas.

`./deploy.sh` fait de même et installe aussi les paquets système nécessaires. Si Rust
est absent, il propose de l'installer avec rustup.

Si Rust est absent ou antérieur à 1.91, `make` compile avec Docker à la place.

`make uninstall` retire le binaire et la page de manuel.


## Utilisation

```sh
tmms ~/Musique       # un dossier
tmms liste.m3u       # une liste de lecture
tmms                 # reprendre la dernière session
```

Les touches principales :

| Touche      | Action                                          |
|-------------|-------------------------------------------------|
| `h`         | Afficher toutes les touches                     |
| `Entrée`    | Lire le morceau sous le curseur                 |
| `p`         | Lecture / pause                                 |
| `n` `b`     | Morceau suivant / précédent                     |
| `+` `-`     | Volume                                          |
| `/` `g` `y` | Rechercher, filtrer par genre ou par année      |
| `s` `r`     | Trier, mélanger                                 |
| `c`         | Ouvrir la collection                            |
| `R`         | Ouvrir les stations de radio                    |
| `v`         | Afficher l'analyseur de spectre                 |
| `q`         | Quitter en enregistrant la session              |

`man tmms` décrit toutes les touches et options.


## Configuration

La configuration est lue dans `~/.config/tmms/config.toml`. Le fichier
[files/config.toml](files/config.toml) documente chaque réglage.

```sh
tmms --check-config                  # vérifier la configuration
tmms --upgrade-config                # mettre à jour un ancien fichier
tmms --make-theme perso "#ff8800"    # créer un thème de couleurs
```

Les stations de radio sont lues dans `~/.config/radio/stations.rc` :

```ini
[Radio 0]
station = FIP
stream = https://icecast.radiofrance.fr/fip-hifi.aac
```


## Développement

```sh
cargo test
```

Docker suffit pour tester et pour créer le paquet Debian :

| Commande                | Effet                                                    |
|-------------------------|----------------------------------------------------------|
| `scripts/image.sh`      | Construire l'image Docker, sur Debian testing            |
| `scripts/test.sh`       | Lancer les tests                                         |
| `scripts/build.sh`      | Compiler pour cette machine, dans `target/release/`      |
| `scripts/package.sh`    | Créer le paquet dans `dist/`, avec les tests si `--full` |
| `scripts/check.sh`      | L'installer, le lancer et le retirer, conteneur neuf     |
| `scripts/full-check.sh` | Tout faire à la suite, avant une version                 |

`scripts/screenshots.py` refait les images de cette page, avec des morceaux inventés.
Il lui faut tmux, mpv, ffmpeg et Python avec numpy et Pillow.

Le code est décrit dans [doc/architecture.md](doc/architecture.md), en anglais.


## Licence

Copyright © 2026 Thomas Nemeth

tmms est un logiciel libre. Vous pouvez le redistribuer et le modifier selon les
termes de la licence publique générale GNU (GPL), version 3 ou toute version
ultérieure.

Il est distribué SANS AUCUNE GARANTIE. Voir [LICENSE](LICENSE) pour les détails.
