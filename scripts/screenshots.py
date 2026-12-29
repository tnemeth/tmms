#!/usr/bin/env python3
"""Make the images of the READMEs again, in doc/screenshots/.

tmms runs in tmux, with a home folder of its own and no sound output. The
tracks and the stations it shows are invented: the sound is synthesized. What
the terminal displays is then drawn as PNG files.

Needs tmux, mpv, ffmpeg, the DejaVu fonts, and the Python modules numpy and
PIL. Usage: scripts/screenshots.py [BINARY], by default target/release/tmms.
"""

import os
import re
import subprocess
import sys
import tempfile
import time
import wave
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
IMAGES = ROOT / "doc" / "screenshots"

COLUMNS, ROWS = 90, 26

# Artist, album, year, genre, then the titles with their durations in seconds
ALBUMS = [
    ("Amber Tide", "Low Lanterns", 1974, "Rock",
     [("Harbour Lights", 252), ("Paper Boats", 198), ("The Long Quay", 341)]),
    ("Clara Venn", "Night Trains", 1998, "Jazz",
     [("Platform Nine", 287), ("Blue Signal", 324), ("Last Carriage", 263)]),
    ("Copper Fields", "Barley", 2006, "Folk",
     [("Miller's Walk", 176), ("Rain on Tin", 215), ("Hollow Road", 234)]),
    ("Les Heures Claires", "Déjà l'été", 2012, "Chanson",
     [("Rue des Tilleuls", 205), ("Le Vent du soir", 238), ("Cerf-volant", 187)]),
    ("Nova Kestrel", "Orbital Garden", 1983, "Electronic",
     [("Launch Window", 312), ("Slow Rotation", 407), ("Greenhouse", 276)]),
    ("The Velvet Moles", "Underground Weather", 1979, "Rock",
     [("Tunnel Vision", 193), ("Static Bloom", 229), ("Velvet Rain", 301)]),
    ("Ystrad", "Slate & Sea", 2019, "Folk",
     [("Grey Morning", 258), ("Tide Table", 222), ("Lighthouse", 349)]),
]

# Positions in the playlist of the tracks above, counted from 0
PLAYLIST = [12, 3, 17, 9, 0, 13, 20, 4, 15, 7, 10, 2, 18, 5, 14, 1]
PLAYED = 5

STATIONS = ["Harbour FM", "Jazz After Dark", "Radio Tilleul", "Orbit Electronic",
            "Folk & Fields", "Classic Quay", "Night Owl Radio", "Slate Coast Radio"]

# The 16 first colors; the others are the same in all the terminals
PALETTE = ["#1b1d23", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#c8ccd4",
           "#5c6370", "#f0838b", "#b1d992", "#f2d08f", "#80c2ff", "#d99aec", "#74d0db", "#ffffff"]
FOREGROUND, BACKGROUND = PALETTE[7], PALETTE[0]

# Twice the size of a usual terminal, for the dense screens
FONT_SIZE, CELL_WIDTH, CELL_HEIGHT, MARGIN = 33, 20, 39, 28
FONT_DIR = "/usr/share/fonts/truetype/dejavu/"


def synthesize(path):
    """Write to `path` eight seconds of music, made to be played in a loop."""
    rate, beat = 44100, 0.5
    total = int(rate * 8)
    sound = np.zeros(total)
    rng = np.random.default_rng(1)

    def add(start, note, gain):
        begin = int(start * rate)
        note = note[:total - begin]
        sound[begin:begin + len(note)] += gain * note

    def tone(frequency, length, decay, harmonics):
        t = np.arange(int(length * rate)) / rate
        waves = sum(np.sin(2 * np.pi * frequency * k * t) / k ** 1.1 for k in range(1, harmonics))
        return waves * np.exp(-decay * t) * np.minimum(1, t * 200)

    for bar, root in enumerate([110.0, 87.31, 130.81, 98.0]):
        chord = [root * 2, root * 2.52, root * 3, root * 4]
        for frequency in chord:
            add(bar * 2, tone(frequency, 2, 0.6, 14), 0.12)
        for step in range(8):
            add(bar * 2 + step * beat / 2, tone(chord[step % 4] * 2, 0.4, 7, 10), 0.18)
        for step in range(4):
            start = bar * 2 + step * beat
            add(start, tone(root / 2, 0.45, 4, 6), 0.45)
            t = np.arange(int(0.25 * rate)) / rate
            add(start, np.sin(2 * np.pi * (45 * t + 6 * (1 - np.exp(-30 * t)))) * np.exp(-14 * t), 0.8)
            noise = rng.standard_normal(int(0.2 * rate))
            t = np.arange(len(noise)) / rate
            add(start + beat / 2, noise * np.exp(-40 * t), 0.18)
            if step % 2:
                add(start, noise * np.exp(-18 * t), 0.3)

    samples = (sound / np.abs(sound).max() * 0.85 * 32767).astype("<i2")
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(rate)
        out.writeframes(samples.tobytes())


def make_home(home):
    """Fill `home` with the music, the playlist and the configuration; return the playlist."""
    loop = home / "loop.wav"
    synthesize(loop)

    jobs = []
    for artist, album, year, genre, titles in ALBUMS:
        folder = home / "Music" / artist / album
        folder.mkdir(parents=True)
        for number, (title, seconds) in enumerate(titles, 1):
            path = folder / f"{number:02} - {title}.mp3"
            tags = {"artist": artist, "album": album, "date": year, "genre": genre,
                    "title": title, "track": number}
            jobs.append((path, ["ffmpeg", "-v", "error", "-stream_loop", "-1", "-i", loop, "-t", str(seconds),
                                "-b:a", "96k", *[a for k, v in tags.items() for a in ("-metadata", f"{k}={v}")],
                                path]))
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda job: subprocess.run(job[1], check=True, stdin=subprocess.DEVNULL), jobs))

    playlist = home / "Evening.m3u"
    playlist.write_text("".join(f"{jobs[i][0]}\n" for i in PLAYLIST), encoding="utf-8")

    config = home / ".config"
    for name in ("tmms", "mpv", "radio"):
        (config / name).mkdir(parents=True)
    (config / "tmms" / "config.toml").write_text(
        f'collection = "{home}/Music"\nspectrum = true\nspectrum_height = 5\nspectrum_bar_width = 2\n'
        "show_year = true\nshow_genre = true\n", encoding="utf-8")
    (config / "mpv" / "mpv.conf").write_text("ao=null\n", encoding="utf-8")
    (config / "radio" / "stations.rc").write_text("".join(
        f"[Radio {i}]\nstation = {name}\nstream = https://radio.example.org/{i}\n\n"
        for i, name in enumerate(STATIONS)), encoding="utf-8")
    return playlist


class Terminal:
    """tmms in a tmux server of its own."""

    def __init__(self, home, binary, arguments):
        self.socket = home / "tmux.sock"
        config = home / "tmux.conf"
        config.write_text('set -g default-terminal "tmux-256color"\nset -g status off\nset -s escape-time 0\n')
        env = {k: v for k, v in os.environ.items() if not k.startswith(("TMUX", "XDG_", "MPV_", "LC_"))}
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"), XDG_RUNTIME_DIR=str(home),
                   LANG="C.UTF-8", SHELL="/bin/sh")
        subprocess.run(["tmux", "-S", self.socket, "-f", config, "new-session", "-d", "-x", str(COLUMNS),
                        "-y", str(ROWS), "--", binary, *arguments], check=True, env=env)

    def tmux(self, *arguments):
        """Run a tmux command and return its output."""
        return subprocess.run(["tmux", "-S", self.socket, *arguments], check=True, capture_output=True,
                              text=True, encoding="utf-8").stdout

    def press(self, *keys):
        """Send keys one by one, as they would be typed."""
        for key in keys:
            self.tmux("send-keys", key)
            time.sleep(0.08)

    def wait_for(self, text):
        """Wait until the screen shows `text`; stop with an error after ten seconds."""
        for _ in range(100):
            screen = self.tmux("capture-pane", "-p")
            if text in screen:
                return
            time.sleep(0.1)
        sys.exit(f"FAILED: {text!r} never appeared on the screen:\n{screen}")

    def shoot(self, name):
        """Draw the screen in the file `name`.png."""
        path = IMAGES / f"{name}.png"
        draw(self.tmux("capture-pane", "-p", "-e"), path)
        print(f"OK: {path.relative_to(ROOT)}")

    def close(self):
        """Quit tmms, then stop tmux if needed."""
        subprocess.run(["tmux", "-S", self.socket, "send-keys", "q"], capture_output=True)
        time.sleep(1)
        subprocess.run(["tmux", "-S", self.socket, "kill-server"], capture_output=True)


def color(number):
    """Return the color `number`, from 0 to 255, as #RRGGBB."""
    if number < 16:
        return PALETTE[number]
    if number >= 232:
        return "#" + f"{8 + 10 * (number - 232):02x}" * 3
    levels = [0, 95, 135, 175, 215, 255]
    number -= 16
    return "#" + "".join(f"{levels[n]:02x}" for n in (number // 36, number // 6 % 6, number % 6))


def cells(screen):
    """Yield row, column, character and style of each cell of what tmux captured."""
    style = {}
    for row, line in enumerate(screen.split("\n")[:ROWS]):
        column = 0
        for codes, character in re.findall(r"\x1b\[([\d;:]*)m|([^\x00-\x1f])", line):
            if character:
                yield row, column, character, dict(style)
                column += 1
                continue
            values = [int(v or 0) for v in re.split("[;:]", codes)]
            while values:
                v = values.pop(0)
                if v == 0:
                    style = {}
                elif v in (1, 2, 4, 7):
                    style[{1: "bold", 2: "dim", 4: "underline", 7: "reverse"}[v]] = True
                elif v == 22:
                    style.pop("bold", None)
                    style.pop("dim", None)
                elif v in (24, 27):
                    style.pop({24: "underline", 27: "reverse"}[v], None)
                elif v in (38, 48):
                    where = "fg" if v == 38 else "bg"
                    if values.pop(0) == 5:
                        style[where] = color(values.pop(0))
                    else:
                        style[where] = "#" + "".join(f"{values.pop(0):02x}" for _ in range(3))
                elif v in (39, 49):
                    style.pop("fg" if v == 39 else "bg", None)
                elif 30 <= v <= 37 or 90 <= v <= 97:
                    style["fg"] = color(v - 30 if v < 90 else v - 82)
                elif 40 <= v <= 47 or 100 <= v <= 107:
                    style["bg"] = color(v - 40 if v < 100 else v - 92)


def draw(screen, path):
    """Draw in the PNG file `path` the screen that tmux captured."""
    fonts = {bold: ImageFont.truetype(FONT_DIR + name, FONT_SIZE)
             for bold, name in ((False, "DejaVuSansMono.ttf"), (True, "DejaVuSansMono-Bold.ttf"))}
    # Some symbols are missing from the monospaced font
    symbols = ImageFont.truetype(FONT_DIR + "DejaVuSans.ttf", FONT_SIZE - 6)
    missing = fonts[False].getmask("\U0010fffd").getbbox(), bytes(fonts[False].getmask("\U0010fffd"))

    size = COLUMNS * CELL_WIDTH + 2 * MARGIN, ROWS * CELL_HEIGHT + 2 * MARGIN
    image = Image.new("RGB", size, BACKGROUND)
    pen = ImageDraw.Draw(image)
    baseline = fonts[False].getmetrics()[0]

    for row, column, character, style in cells(screen):
        x, y = MARGIN + column * CELL_WIDTH, MARGIN + row * CELL_HEIGHT
        fg, bg = style.get("fg", FOREGROUND), style.get("bg", BACKGROUND)
        if style.get("reverse"):
            fg, bg = bg, fg
        if style.get("dim"):
            fg = "#" + "".join(f"{(int(fg[i:i + 2], 16) * 6 + int(bg[i:i + 2], 16) * 4) // 10:02x}"
                               for i in (1, 3, 5))
        right, bottom = x + CELL_WIDTH - 1, y + CELL_HEIGHT - 1
        if bg != BACKGROUND:
            pen.rectangle((x, y, right, bottom), fill=bg)
        if style.get("underline"):
            pen.line((x, bottom - 4, right, bottom - 4), fill=fg, width=2)
        if character == " ":
            continue

        # The bars fill the cells exactly, as terminals do
        if "▁" <= character <= "█":
            height = round(CELL_HEIGHT * (ord(character) - ord("▁") + 1) / 8)
            pen.rectangle((x, y + CELL_HEIGHT - height, right, bottom), fill=fg)
        elif character == "▔":
            pen.rectangle((x, y, right, y + CELL_HEIGHT // 8 - 1), fill=fg)
        else:
            font = fonts[bool(style.get("bold"))]
            mask = font.getmask(character)
            if (mask.getbbox(), bytes(mask)) == missing:
                pen.text((x + CELL_WIDTH / 2, y + baseline), character, font=symbols, fill=fg, anchor="ms")
            else:
                pen.text((x, y + baseline), character, font=font, fill=fg, anchor="ls")

    path.parent.mkdir(parents=True, exist_ok=True)
    image.quantize(64, dither=Image.Dither.NONE).save(path, optimize=True)


def play(terminal):
    """Play a track of the playlist from its middle, until the spectrum moves."""
    terminal.wait_for("Launch Window")
    terminal.press("Home", *["Down"] * PLAYED, "Enter")
    terminal.wait_for("▶")
    time.sleep(1)
    terminal.press(*["Right"] * 24)
    # The keys only show for a few seconds, and the peaks need some time
    time.sleep(6)
    terminal.wait_for("█")


def main():
    """Make all the images."""
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "target" / "release" / "tmms").resolve()
    if not binary.is_file():
        sys.exit(f"Missing program: {binary}. Run cargo build --release first.")

    # A short path: that of a socket is limited to about a hundred characters
    with tempfile.TemporaryDirectory(prefix="tmms-", dir="/tmp") as folder:
        home = Path(folder)
        print("Making the music...")
        playlist = make_home(home)

        print("Taking the screenshots...")
        terminal = Terminal(home, binary, [playlist])
        try:
            play(terminal)
            terminal.shoot("playlist")
            terminal.press("c")
            time.sleep(2)
            terminal.press(*["Down"] * 4)
            terminal.shoot("collection")
            terminal.press("Escape")
            time.sleep(0.5)
            terminal.press("R")
            terminal.wait_for(STATIONS[0])
            terminal.press(*["Down"] * 2)
            terminal.shoot("stations")
            terminal.press("Escape")
        finally:
            terminal.close()

        terminal = Terminal(home, binary, ["--colors", "amber", playlist])
        try:
            play(terminal)
            terminal.shoot("amber")
        finally:
            terminal.close()


if __name__ == "__main__":
    main()
