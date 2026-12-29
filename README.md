# tmms

[![CI](https://github.com/tnemeth/tmms/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/tnemeth/tmms/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/tnemeth/tmms?label=release)](https://github.com/tnemeth/tmms/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

*[Version française](README.fr.md)*

**tmms** is a terminal music player in the style of xmms, written in Rust.

It draws its interface with ncurses and leaves the playback to
[mpv](https://mpv.io). It runs on Linux and on Android, in Termux.

![The playlist, with the spectrum analyzer](doc/screenshots/playlist.png)

<p>
  <a href="doc/screenshots/collection.png"><img src="doc/screenshots/collection.png" width="32%" alt="The collection"></a>
  <a href="doc/screenshots/stations.png"><img src="doc/screenshots/stations.png" width="32%" alt="The radio stations"></a>
  <a href="doc/screenshots/amber.png"><img src="doc/screenshots/amber.png" width="32%" alt="The amber color theme"></a>
</p>


## Features

- Playlists from a directory, an `.m3u` file or a single audio file.
- A collection to browse, try tracks from and build the playlist with.
- Internet radio stations, with stream titles and reconnection.
- Search, filters by genre and year, sorting, shuffling.
- Spectrum analyzer.
- Style and color themes.
- Session restored at the next launch.
- Changes on disk merged into the playlist while it plays.


## Requirements

- Linux (Debian, Ubuntu…) or Termux.
- [mpv](https://mpv.io), for the playback.
- Rust 1.91 or later with cargo, a C compiler and the wide-character ncurses
  development files, to build.
- `ffmpeg`, optional: spectrum of the Opus and WMA files.

On Debian and Ubuntu:

```sh
sudo apt install mpv build-essential libncurses-dev
```


## Installation


### Debian testing

Download the `.deb` file from the
[releases page](https://github.com/tnemeth/tmms/releases), then run in its folder:

```sh
sudo apt install ./tmms_*.deb
```

The package is for Debian testing or unstable, on a 64-bit PC (`amd64`). It installs
mpv, and an example of configuration in `/usr/share/doc/tmms/examples/`.


### From the sources

```sh
git clone https://github.com/tnemeth/tmms.git
cd tmms
make install
```

The binary goes to `/usr/local/bin` (`~/bin` on Termux), with its manual page.
A default configuration is installed if there is none.

`./deploy.sh` does the same, and also installs the system packages needed. If
Rust is missing, it offers to install it with rustup.

If Rust is missing or older than 1.91, `make` compiles with Docker instead.

`make uninstall` removes the binary and the manual page.


## Usage

```sh
tmms ~/Music         # a directory
tmms playlist.m3u    # a playlist
tmms                 # resume the last session
```

The main keys:

| Key         | Action                                    |
|-------------|-------------------------------------------|
| `h`         | Show all the keys                         |
| `Enter`     | Play the track at the cursor              |
| `p`         | Play / pause                              |
| `n` `b`     | Next / previous track                     |
| `+` `-`     | Volume                                    |
| `/` `g` `y` | Search, filter by genre, filter by year   |
| `s` `r`     | Sort, shuffle                             |
| `c`         | Open the collection                       |
| `R`         | Open the radio stations                   |
| `v`         | Show the spectrum analyzer                |
| `q`         | Quit, saving the session                  |

`man tmms` describes every key and option.


## Configuration

The configuration is read from `~/.config/tmms/config.toml`. The file
[files/config.toml](files/config.toml) documents every setting.

```sh
tmms --check-config                  # check the configuration
tmms --upgrade-config                # bring an older file up to date
tmms --make-theme mine "#ff8800"     # create a color theme
```

The radio stations are read from `~/.config/radio/stations.rc`:

```ini
[Radio 0]
station = FIP
stream = https://icecast.radiofrance.fr/fip-hifi.aac
```


## Development

```sh
cargo test
```

Docker is the only tool needed to test and to create the Debian package:

| Command                 | Effect                                             |
|-------------------------|----------------------------------------------------|
| `scripts/image.sh`      | Build the Docker image, on Debian testing          |
| `scripts/test.sh`       | Run the tests                                      |
| `scripts/build.sh`      | Compile for this machine, in `target/release/`     |
| `scripts/package.sh`    | Create the package in `dist/`, `--full` with tests |
| `scripts/check.sh`      | Install, start and remove it in a fresh container  |
| `scripts/full-check.sh` | Do all of this, before a release                   |

`scripts/screenshots.py` makes the images of this page again, with invented tracks.
It needs tmux, mpv, ffmpeg and Python with numpy and Pillow.

The code is described in [doc/architecture.md](doc/architecture.md).


## License

Copyright © 2026 Thomas Nemeth

tmms is free software: you can redistribute it and/or modify it under the terms
of the GNU General Public License as published by the Free Software Foundation,
either version 3 of the License, or (at your option) any later version.

It is distributed WITHOUT ANY WARRANTY. See [LICENSE](LICENSE) for details.
