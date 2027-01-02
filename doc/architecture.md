# TMMS — Architecture Documentation

## Overview

**TMMS** (Terminal Music Media System) is a TUI music player written in Rust.  
It uses **ncurses** for the terminal UI and delegates all audio playback to an
external **mpv** process, communicating with it through a Unix socket using the
mpv JSON IPC protocol.

The socket path and the mpv audio backend are resolved at runtime so the same
binary works on desktop Linux and on Android/Termux — see
[Platform Notes](#platform-notes).

---

## File Map

```
tmms/
├── Cargo.toml          External dependencies
├── build.rs            Records the git branch, commit and state for --version
├── Makefile            Build (in Docker when the Rust of the machine is too old) / install / uninstall / clean (builds, then keeps only the release binary) / mrproper (removes everything generated) targets
├── debian/             Debian packaging files
├── docker/             Image that builds the Debian package
├── scripts/            Build, test and check the Debian package in containers; build.sh compiles for this machine; screenshots.py makes the README images
├── files/              Laid out like ~/.config/tmms/, ready to copy there
│   ├── config.toml     Template of the configuration file, embedded in the binary for --upgrade-config
│   ├── tmms.1          Manual page, installed by `make install` and deploy.sh
│   ├── styles/         Built-in style themes, embedded in the binary
│   │   └── ascii.toml  Plain ASCII only
│   └── colors/         Built-in color themes, embedded in the binary
│       └── amber.toml …  Monochrome: amber, green, cyan, blue, violet, white
└── src/
    ├── main.rs         Entry point, signal handlers, panic hook
    ├── keys.rs         Key binding list, shared by --help and the help overlay
    ├── app.rs          Central application state and main event loop
    ├── tui.rs          ncurses rendering (layout, colors, drawing)
    ├── curses.rs       Safe functions over the ncurses C library
    ├── player.rs       mpv process lifecycle and IPC communication
    ├── playlist.rs     Track model, directory scan, m3u load/save, sort/shuffle
    ├── config.rs       TOML configuration loading and color mapping
    ├── upgrade.rs      --upgrade-config: bring config.toml up to date, keeping its values
    ├── spectrum.rs     Frequency analysis of a track (decoding, FFT, band levels)
    ├── state.rs        Persist and restore session state (JSON)
    └── watch.rs        Watch the playlist source and the collection for changes
```

---

## Module Responsibilities

| Module | Responsibility |
|---|---|
| `main` | Parse the command line (`-h`/`--help`, `--check-config`, `--make-theme`, `--upgrade-config`, `--style`, `--colors`, optional path), install panic hook and signal handlers, init ncurses, pick the forced themes (the `white` colors on a terminal without colors), load the config, run the app, cleanup |
| `app` | Own all runtime state (`App`), run the event loop, dispatch keystrokes, drive player and TUI. The list shown is a `ListState` (`shown`: a `Shown`); the playlist is the only permanent view, the radio stations and the collection are windows shown in its place, the playlist waiting in `parked`, the collection in `collection` while not shown (see *Radio* and *Collection*). What plays (`radio`, or the playing track of the playlist) does not depend on the list shown |
| `tui` | Stateless rendering: takes a `View` of the app state and paints the ncurses screen each frame. Each piece of the screen (status, time, volume, position, title, progress bar, list info, track rows, status line) is a widget function returning text or `Span`s (text + attributes) for a given width; `draw` lays them out |
| `curses` | The part of the ncurses C library that tmms uses: private C declarations (linked with `libncursesw`), and safe functions of the same names over them. Only `tui`, `app`, `main` and `config` call it |
| `player` | Resolve the socket path, spawn mpv, maintain the Unix socket connection, send IPC commands, relay events and failures via channel |
| `playlist` | `Track` struct, load m3u / scan directory / load single file, parallel tag reading (title, artist, album, genre, year, track number), save m3u, sort (`sort_by` a `SortKey`, untagged values last), shuffle; radio stations read from a radios.rc file (`load_radios`), stream URLs told from files (`is_stream`) |
| `upgrade` | `tmms --upgrade-config`. `upgrade` is pure: the old text of `config.toml` and the template (`files/config.toml`, embedded as `TEMPLATE`) in, the new text, the themes to write and the alerts out. Each setting line of the template (`key = …` or `# key = …`, the first one of each key, the trailing comment kept) takes the old value; `library` becomes `collection`; a non-empty `[colors]` / `[glyphs]` table moves to a theme (`colors/perso.toml`, `styles/perso.toml`, or the next free `perso-N`) which `color_theme` / `style_theme` selects when unset; `border_style`, `progress_char` and `progress_playhead`, no longer in the template, stay when set (under `KEPT_HEADER`); any other key is commented out under `REMOVED_HEADER`, with an alert, and what that block held already is kept, so a second run changes nothing. Values are copied, not checked. `upgrade_files` reads the file, writes nothing when the result is the same, else writes the themes, a copy `config.toml.bak` (or `.bak.N`), then the new file |
| `config` | `Config` + `ColorsConfig` (one `Style` per color role: colors, background, attributes) + `GlyphsConfig` structs; two kinds of themes (`ThemeKind`), both applied before `config.toml` unless forced (`ForcedThemes`: command line, or `white` without colors, applied after it): a style theme (`style_theme`: border style, progress bar, glyphs) and a color theme (`color_theme`: colors only, one or a list cycled per launch, the position kept in `state.json`), each loaded by `load_theme` from the user's `styles/<name>.toml` or `colors/<name>.toml`, else a built-in one; TOML parsing key by key (`Config::apply`: an invalid or unknown setting is reported and skipped, the others still apply), color name / `colorN` / `#RRGGBB` (nearest of the 256-color palette) → ncurses color, falling back on the nearest basic color when the terminal has fewer (`COLORS`) |
| `keys` | `KEYS` table of `(key, description)` pairs, printed by `--help` and drawn by the help overlay |
| `spectrum` | Frequency analysis of a track for the spectrum analyzer: decodes it with `symphonia` (MP3, FLAC, Ogg Vorbis, WAV, AAC, ALAC) or, for files symphonia cannot open (Opus, WMA…), with the `ffmpeg` command when installed (mono float samples on its output, the process killed when the analysis is dropped), mixes it to mono and cuts it into frames of 2048 samples, ~30 per second; each frame's FFT (`rustfft`, Hann window) is grouped into `BANDS` (64) logarithmic bands from 40 Hz to 16 kHz, each a level 0–255: the band's energy (sum of its bins' power, so that pink noise shows flat), tilted by +1.5 dB per octave above 1 kHz (and lowered below) to make up for the music's weaker highs, mapped from −48 to −12 dB relative to a full-scale sine (both fitted on a sample of music). `Spectrum::at` gives the frame for a playback time. `Analysis` runs it in a thread of its own, sharing the frames as they come |
| `state` | `State` struct, JSON serialize/deserialize to `~/.config/tmms/state.json`; `RepeatMode` |
| `watch` | `SourceWatcher`: `notify` watch of the playlist source (a directory recursively, a file through its parent directory), reporting a change once it has been quiet for 0.5 s |

---

## Struct / Class Diagram

```mermaid
classDiagram
    class App {
        +ListState list
        +Shown shown
        +ListState parked
        +ListState collection
        +Vec~Track~ stations
        +Option~Track~ radio
        +Option~PathBuf~ last_track
        +Option~PathBuf~ last_station
        +Option~Reconnect~ reconnect
        +Option~String~ stream_title
        +f64 time_pos
        +f64 duration
        +bool paused
        +bool show_remaining
        +bool show_genre
        +bool show_year
        +Option~f64~ volume
        +RepeatMode repeat
        +Config config
        +usize genre_pick
        +bool command_mode
        +String command_prompt
        +String command_buffer
        +CommandAction command_action
        +SearchHistory search_history
        +Option~StatusMessage~ status
        +bool help_open
        +usize help_scroll
        +Option~Analysis~ analysis, next_analysis
        +bool show_spectrum
        +bool auto_jump
        +SpectrumBars spectrum_bars
        +Player player
        +Tui tui
        +new(Config, Option~PathBuf~) App
        +run()
        +draw()
        +load_playlist_from(PathBuf)
        -play_track(usize)
        -resume_paused(f64)
        -playlist() ListState
        -playlist_mut() ListState
        -collection() ListState
        -toggle_window(Shown)
        -show(Shown)
        -read_stations() Option~ListState~
        -station_index() Option~usize~
        -shown_playing_index() Option~usize~
        -playing_track() Option~Track~
        -play_station(Track)
        -pick_station()
        -step_station(isize)
        -enter()
        -load_collection()
        -add_new_from_collection(known)
        -playlist_follows_collection() bool
        -resume_session(State)
        -clear_playlist()
        -add_to_playlist(tracks)
        -stream_ended()
        -reconnect_when_due()
        -check_reconnected()
        -stop()
        -toggle_pause()
        -advance_track()
        -is_playable(usize) bool
        -next_track_index() Option~usize~
        -prev_track_index() Option~usize~
        -move_cursor_up()
        -move_cursor_down()
        -move_cursor_page_up()
        -move_cursor_page_down()
        -clamp_scroll()
        -jump_to_playing()
        -center_cursor()
        -end_search()
        -cursor_follows_playing() bool
        -sync_with_source()
        -sync_collection()
        -analyze(Path)
        -analyze_ahead()
        -update_spectrum()
        -playback_time() f64
        -filtered_indices() Vec~usize~
        -reset_to_first_visible()
        -enter_command_mode(str, CommandAction)
        -exit_command_mode()
        -process_command()
        -save_state()
        -handle_player_event(PlayerEvent, bool)
        -handle_help_input(i32)
        -handle_command_input(i32)
        -handle_search_input(i32) bool
    }

    class ListState {
        +Vec~Track~ tracks
        +Option~usize~ current_index
        +usize cursor, scroll_offset
        +HashSet~usize~ selected
        +SortOrder sort_order
        +bool search_mode
        +String search_query
        +String genre_filter
        +bool genre_exact
        +Option~YearFilter~ year_filter
        +Option~PathBuf~ playlist_path
        +Option~SourceState~ source
        -clear()
        -follow_order(order)
        -merge_changes(SourceChanges) bool
        -append_new(tracks) usize
        -sort_again()
    }

    class SourceChanges {
        +HashMap files
        +HashSet~PathBuf~ removed
        +HashMap~PathBuf, Track~ modified
        +Vec~Track~ added
        -is_empty() bool
        -summary(added) String
    }

    class Shown {
        <<enumeration>>
        Playlist
        Collection
        Radio
    }

    class Reconnect {
        +usize attempts
        +Option~Instant~ due
    }

    class StatusMessage {
        +String text
        +bool error
        +Instant shown_at
    }

    class SortOrder {
        <<enumeration>>
        None
        By(SortKey)
        Shuffled
        +label() Option~str~
    }

    class SortKey {
        <<enumeration>>
        Artist
        Title
        Album
        Genre
        Year
    }

    class CommandAction {
        <<enumeration>>
        None
        LoadPlaylist
        SavePlaylist
        SaveSelection
        InsertFile
        Search
        GenreFilter
        YearFilter
    }

    class Player {
        +Option~Child~ process
        +Option~Arc~Mutex~UnixStream~~~ stream
        +Sender~PlayerEvent~ sender
        +Receiver~PlayerEvent~ receiver
        -PathBuf socket
        -AtomicU64 next_request_id
        +new() Player
        +spawn()
        +wait_ready()
        +is_connected() bool
        +send_command(Value) Option~u64~
        +load_file(str)
        +load_file_paused_at(str, f64)
        +stop()
        +toggle_pause()
        +seek(f64)
        +add_volume(f64)
        +request_volume()
        +request_stream_title()
        +poll_time_pos()
        +quit()
        -fail(String)
    }

    class PlayerEvent {
        <<enumeration>>
        TimePos(f64)
        Duration(f64)
        PauseState(bool)
        Volume(f64)
        StreamTitle(Option~String~)
        EndFile(reason: String)
        PropertyResponse(_request_id, _data)
        Connected
        Disconnected
        Error(String)
    }

    class Tui {
        +i32 rows
        +i32 cols
        +Glyphs glyphs
        +Roles roles
        +bool playhead
        +new(Config) Tui
        +resize()
        +draw(View)
        -boxed_row(y, spans, right)
        -header_row(y, left, right)
        -draw_bottom_border(View, inner)
        -title_cell(View, width) Vec~Span~
        -bar_cell(View, width) Vec~Span~
        -state_text(View) String
        -repeat_text(View) String
        -time_text(View) String
        -volume_text(View) Option~String~
        -position_text(View) String
        -title_text(View) String
        -list_info_text(View, with_duration) String
        -progress_bar(View, width) Vec~Span~
        +draw_help(scroll)
        -draw_picker(title, items, selected)
        -spectrum_row(heights, peaks, level, rows, width)
        +spectrum_rows(shown) usize
        +playlist_rows(spectrum_shown) usize
        +spectrum_bar_count() usize
        +help_max_scroll() usize
        +help_visible_lines() usize
        -draw_hline(y, left, fill, right, ...)
    }

    class Glyphs {
        +BorderChars border
        +String play, pause, stop
        +String repeat_track, repeat_list
        +String volume, separator
        +String playing, selected
        +String scroll_thumb, arrows, progress
        +from_config(Config) Glyphs
    }

    class View {
        +tracks, current_index, playing, cursor, scroll_offset
        +time_pos, duration, paused, show_remaining, show_genre, show_year
        +volume, repeat, selected, filtered
        +genre_filter, year_filter, sort_label
        +command_line, command_is_error
        +command_mode, command_prompt, command_buffer
        +picker, picker_selected
        +spectrum, radio, list_name, stream_title
    }

    class Playing {
        +Track track
        +usize position
        +usize total
    }

    class Track {
        +PathBuf path
        +String title
        +String artist
        +String album
        +String genre
        +Option~u32~ year
        +Option~u32~ track_number
        +f64 duration_secs
        +display_name() String
        +duration_str() String
    }

    class TrackMeta {
        +String title
        +String artist
        +String genre
        +f64 duration_secs
    }

    class Config {
        +ColorsConfig colors
        +GlyphsConfig glyphs
        +String border_style
        +String progress_char
        +bool progress_playhead
        +u64 message_timeout
        +Option~PathBuf~ collection
        +PathBuf radios
        +Vec~String~ color_theme
        +Option~usize~ colors_index
        +bool watch_playlist
        +bool auto_jump
        +bool spectrum
        +usize spectrum_height, spectrum_bar_width
        +u32 spectrum_fps
        +i64 spectrum_offset
    }

    class ColorsConfig {
        +Style border, status, now_playing
        +Style times, filenames, selected
        +Style error, progress, progress_bg
        +Style cursor, status_line
        +Style spectrum_low, spectrum_mid, spectrum_high, spectrum_peak
    }

    class GlyphsConfig {
        +String play, pause, stop
        +String repeat_track, repeat_list
        +String volume, separator
        +String playing, selected, scroll_thumb, arrows
        +String spectrum, spectrum_peak
    }

    class Style {
        +Option~String~ fg
        +Option~String~ bg
        +bool bold, dim, reverse, underline
    }

    class State {
        +Option~String~ playlist_path
        +Option~usize~ current_index
        +Option~f64~ time_position
        +Vec~usize~ selected_indices
        +RepeatMode repeat
        +Option~usize~ colors_index
        +Option~f64~ volume
        +Option~String~ radio_station
        +Option~String~ current_track
        +Option~String~ last_track
        +Option~Vec~String~~ selected_tracks
        +Option~SortKey~ sort
        +bool shuffled
        +Option~Vec~String~~ tracks
        +Option~Vec~String~~ collection_files
    }

    class RepeatMode {
        <<enumeration>>
        Off
        Track
        List
        +next() RepeatMode
    }

    App *-- Player : owns
    App *-- Tui : owns
    App --> View : builds for each frame
    Tui *-- Glyphs : owns
    Tui --> View : draws
    App *-- Config : owns
    App *-- ListState : list, parked, collection
    ListState o-- Track : Vec
    ListState --> SourceChanges : merges
    App --> Shown : uses
    View --> Playing : header
    App *-- Reconnect : while a stream is dropped
    TrackMeta --> Track : tags feed build_track
    App --> CommandAction : uses
    App --> SortOrder : uses
    SortOrder --> SortKey : wraps
    App --> StatusMessage : shows
    Player --> PlayerEvent : sends via channel
    App --> PlayerEvent : receives via channel
    Config *-- ColorsConfig : owns
    Config *-- GlyphsConfig : owns
    ColorsConfig *-- Style : one per color role
    Tui *-- Roles : owns
    State --> App : loaded into on startup
    App --> State : saved on quit
    App --> RepeatMode : uses
```

---

## Module Dependency Graph

```mermaid
graph TD
    main --> app
    main --> config
    main --> keys
    main --> tui

    app --> config
    app --> player
    app --> playlist
    app --> state
    app --> tui
    app --> watch
    watch -.->|"inotify"| src_files[("playlist source\n(directory or .m3u)")]

    tui --> config
    tui --> keys
    tui --> state
    player -.->|"JSON IPC\n(Unix socket)"| mpv[(mpv process)]
    player -.->|"resolved at runtime"| sock[("$XDG_RUNTIME_DIR or $TMPDIR\n/tmms-mpv.sock")]

    config -.->|"TOML read"| cfg_file[("~/.config/tmms/config.toml")]
    playlist -.->|"read only"| radios_file[("~/.config/radio/stations.rc")]
    state -.->|"JSON read/write"| state_file[("~/.config/tmms/state.json")]
```

---

## Control Flow

### Startup

```mermaid
flowchart TD
    A([main]) --> A2{parse_args}
    A2 -- "-h / --help" --> A3[print_help: usage +\nkeys::KEYS to stdout\nexit 0]
    A2 -- "--check-config" --> A5[load_config, print the\nconfig, themes and problems\nexit 0 / 1]
    A2 -- unknown flag --> A4[message on stderr\nexit 2]
    A2 -- ok --> B[Install panic hook\ncalls endwin on crash]
    B --> C[Install SIGINT/SIGTERM handler\nsets INTERRUPTED flag]
    C --> E[init_ncurses\nkeypad, timeout]
    E --> D[load_config\nTOML or defaults,\nwhite without colors]
    D --> E2[init_color_pairs]
    E2 --> F[App::new]
    F --> M[Player::spawn\nresolve socket path\nremove stale socket\nlaunch mpv --idle --no-video\n--input-ipc-server=…\nreturns immediately]
    M --> G{CLI arg\ngiven?}
    G -- yes --> H[load_playlist_from path]
    G -- no --> I[state::load_state\nrestore last session]
    I --> J{saved path\nexists?}
    J -- yes --> K[load_playlist_from\nin_saved_order: saved order,\nrestore cursor & selection]
    J -- no --> L[collection of config.toml\nif set, else empty playlist]
    H --> CL[load_collection\nsorted by artist, watched;\nfiles unknown to state.json\njoin the playlist]
    K --> CL
    L --> CL
    CL --> W[Player::wait_ready]
    W --> N{Socket appeared?\npolled every 10 ms, 2 s max,\naborts early if mpv exited}
    N -- no --> ERR[tx: Error\nshown as 'mpv: …'\nin the status line]
    N -- yes --> Q[UnixStream::connect\n10 retries, 100 ms apart]
    Q -- fail --> ERR
    Q -- ok --> O[tx: Connected\nspawn reader thread]
    ERR --> P[app.run]
    O --> P
```

### Main Event Loop

```mermaid
flowchart TD
    Start([run loop iteration]) --> SIG{INTERRUPTED\nflag set?}
    SIG -- yes --> Quit[save_state\nplayer.quit\nbreak]
    SIG -- no --> PollMpv[Drain mpv channel\nhandle_player_event for each]
    PollMpv --> EndFile{end-file\nreceived?}
    EndFile -- "yes, a track" --> Advance[advance_track\nplay next or stop]
    EndFile -- "yes, a station" --> Ended[stream_ended\nschedule an attempt\nor stop]
    EndFile -- no --> Expire[expire_status\ndrop a non-error message\nolder than message_timeout]
    Advance --> Expire
    Ended --> Expire
    Expire --> Sync[sync_with_source,\nsync_collection\nonce their watchers settle]
    Sync --> Retry[reconnect_when_due\nplay the dropped stream\nagain once due]
    Retry --> Poll[poll_time_pos\nfire-and-forget IPC\nstation: stream title every 2 s]
    Poll --> Draw[tui.draw\nerase + repaint\n+ help overlay if open\nrefresh]
    Draw --> Key[get_wch\ntimeout 500 ms]
    Key --> Err{ERR\ntimeout?}
    Err -- yes --> Start
    Err -- no --> Mode{Mode?}
    Mode -- help --> HelpInput[handle_help_input\nscroll / close]
    Mode -- command --> CmdInput[handle_command_input\nbuffer chars / Enter / ESC]
    Mode -- search --> SearchInput[handle_search_input\nEnter / ESC / q]
    Mode -- normal --> NormalKey[match key\nsee keymap below]
    HelpInput --> Start
    CmdInput --> Start
    SearchInput -- key taken --> Start
    SearchInput -- any other key --> NormalKey
    NormalKey --> Start
```

### mpv Reader Thread

```mermaid
flowchart TD
    RT([reader_thread]) --> Line[BufRead line from\nUnixStream clone]
    Line --> Parse[serde_json parse]
    Parse --> IsEvent{has\n'event' key?}
    IsEvent -- end-file --> SendEOF[tx: EndFile reason]
    IsEvent -- property-change --> Prop{property\nname?}
    Prop -- time-pos --> SendTP[tx: TimePos f64]
    Prop -- duration --> SendDur[tx: Duration f64]
    Prop -- pause --> SendPause[tx: PauseState bool]
    IsEvent -- no --> ReqID{has\nrequest_id?}
    ReqID -- 100 --> SendTP
    ReqID -- 101 --> SendDur
    ReqID -- 102 --> SendPause
    ReqID -- 103 --> SendVol[tx: Volume f64]
    ReqID -- 104 --> SendTitle[tx: StreamTitle\nNone if empty or unavailable]
    ReqID -- other --> SendResp[tx: PropertyResponse]
    SendEOF --> Line
    SendTP --> Line
    SendDur --> Line
    SendPause --> Line
    SendResp --> Line
    Line -- EOF/error --> Disconnect[tx: Disconnected\nthread exits]
```

---

## Screen Layout

```
╭───────────┬──────────────────────────────────────────────╮  row 0
│ ▶   01:23 │ Artist - Title (04:56)                       │  row 1
│ ⟳1   7/89 │ ▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬▬ ♪  70% │  row 2
├───────────┴──────────────────────────────────────────────┤  row 3
│      ▂▂ ▄▄▅      ▔                                       │  rows 4 … (v)
│ ▃▃▅▆▇█████▇▅▄▃▂  ▆▃▂                                     │
├──────────────────────────────────────────────────────────┤
│>  Artist     Title                                 04:56 │  then the list
│  +Artist     Title                                 03:12 ┃
╰┤ Repeat track ├───────────────┤ artist · rock · 5:12:33 ├╯  last row
```

- **Header, left panel** (`Tui::draw`, `spread`): playback state and elapsed
  (or, with `m`, remaining) time; repeat mode and position of what plays in
  its list (`7/89`: the playlist, or the stations for a station). Its width
  fits the widest row, with at least `HEADER_GAP` cells between the two
  pieces.
- **Header, right panel** (`title_cell`, `bar_cell`): title of what plays
  and its duration; progress bar and volume. The duration and the volume are
  left out when they do not fit.
- **Spectrum analyzer** (`spectrum_row`), shown with `v`: `spectrum_height`
  rows of bars (see *Spectrum Analyzer*) and a separator. With only 4 list
  rows left (9 screen rows), it covers them; on a smaller screen it is
  hidden (`Tui::spectrum_rows`, `Tui::playlist_rows`).
- **List**: the list shown, the playlist or a window over it; one row per
  visible track (`track_row`), the scrollbar thumb on the right border.
- **Bottom border** (`draw_bottom_border`): the status line on the left (see
  *Status line messages*), the sort order and genre filter on the right,
  after the name of the list (`list_name`): `collection` or `radio` for a
  window; for the playlist, the file name of its source when it does not
  follow the collection, nothing otherwise. The total duration of the
  visible tracks comes last (`total_duration`, `fmt_total`).

The header takes what plays from `View::playing` (`tui::Playing`: the track
or station, its position, the length of its list), whatever the list shown.
`View::current_index` is only the playing marker in the list shown: none in
the collection, from which nothing plays.

While a station plays (`View::radio`), the right panel shows its name and,
when it sends one, the title of what it plays (`FIP · Artist - Title`),
without duration; the progress bar stays empty and the left panel shows the
time listened to.

Every symbol comes from the glyphs of the style theme, every color from the
color roles of the color theme.

---

## Spectrum Analyzer

The playing track is analyzed in the background (`spectrum::Analysis`, see
the `spectrum` module), and the one that will follow once it is done
(`App::analyze_ahead`), so that its spectrum is ready when it starts. While
the analyzer is on screen, each loop turn (`App::update_spectrum`):

1. takes the frame of the analysis at the playback position
   (`App::playback_time`, extrapolated between two answers of mpv, shifted by
   `spectrum_offset`), its 64 bands spread over as many bars as the width
   allows (`spectrum::bars_from_bands`, `spectrum_bar_width` 1 or 2);
2. moves the shown bars towards it (`spectrum::SpectrumBars`): a bar rises
   at once and falls by one full height per second; its peak stays 0.5 s
   above it, then falls too;
3. draws each bar cell with the `spectrum` glyphs (sub-levels of a cell,
   `▁…█` by default), colored by the height of the cell's middle in the
   analyzer (`spectrum_low` below a quarter, `spectrum_mid` below half,
   `spectrum_high` above), and the peaks with `spectrum_peak`.

The key wait drops from 500 ms to a frame (`spectrum_fps`, 25 by default)
while the analyzer is on screen and something moves (playing, or bars
falling), and the position is asked to mpv at most 5 times a second. A track
that cannot be analyzed (unknown format and no `ffmpeg`) leaves the analyzer
empty, reported once as `No spectrum: …`.

---

## Keymap Reference

| Key | Mode | Action |
|---|---|---|
| `q` | normal | Save state, quit mpv, exit |
| `q` / `ESC` | search | End the search (`end_search`): the whole list is back, the cursor on the same track, centered |
| `Enter` | search | In the playlist, play the cursor track and end the search; elsewhere, as in normal mode, the search going on |
| any other key | search | As in normal mode, on the results |
| `h` / `?` | normal | Show the key help overlay; playback goes on |
| `↑` `↓` `PgUp` `PgDn` | help | Scroll the key list |
| `h` / `?` / `q` / `ESC` | help | Close the key help |
| `Enter` | normal | By list shown (`enter`): in the playlist, play/pause if the cursor is on the playing track, else play the cursor track; in the collection, play the cursor track outside the playlist, or play/pause it if it plays (`pick_preview`); in the stations, play the cursor station, or play/pause it if it plays, then close the window (`pick_station(true)`) |
| `p` | normal | In the stations, as `Enter` but the window stays open (`pick_station`); in the collection, as `Enter` (`pick_preview`); elsewhere play/pause toggle, or, if nothing plays, play the cursor track of the playlist |
| `n` | normal | Next track of the playlist; while a station plays, next station, round the list (`step_station`) |
| `b` | normal | Previous track of the playlist; while a station plays, previous station, round the list |
| `↑` / `↓` | normal | Move cursor up / down |
| `PgUp` / `PgDn` | normal | Move cursor one page up / down |
| `←` / `→` | normal | Rewind / fast-forward 5 s |
| `j` | normal | Move the cursor to the playing track, centered in the list; a message if nothing plays or the track is filtered out |
| `J` | normal | Toggle auto-jump: while the cursor is on the playing track, it follows it to the next track and through sorting and shuffling (`auto_jump` key, off by default) |
| `m` | normal | Toggle elapsed / remaining time in the top border (shares the help line of `G` and `Y`) |
| `v` | normal | Show / hide the spectrum analyzer |
| `G` | normal | Show / hide the genre column of the playlist (up to a quarter of the room, no wider than the longest genre) |
| `Y` | normal | Show / hide the year column of the playlist (4 cells, left out when it would take more than a quarter of the room) |
| `+` / `-` | normal | Volume up / down by 2 %, shown after the progress bar and kept across sessions |
| `l` | normal | Cycle repeat mode: off → track (`⟳1`) → playlist (`⟳`) |
| `/` | normal | Prompt: search (filter the list in place), in place of the search on |
| `↑` / `↓` | search prompt | Recall the earlier / later searches made since tmms started, then the text typed (`SearchHistory`, 100 at most, not saved) |
| `g` | normal | Filter by genre: a list of the playlist's genres (with track counts) opens above the input; typing narrows it, `↑` `↓` `PgUp` `PgDn` move, `Enter` picks the highlighted genre (or "(all genres)" to lift the filter), or applies the typed text when nothing matches. Combines with `/` |
| `y` | normal | Prompt: filter by year — a year (`1975`), a range (`1970-1979`, either way round) or a decade (`197x`, `1970s`, `70s`; `00s`–`20s` are in the 2000s); empty lifts the filter, anything else is an error. Combines with `/` and `g` |
| `ESC` | command | Cancel the prompt |
| `ESC` | normal | Close the window, back to the playlist (`show(Shown::Playlist)`); a search is cancelled first |
| `L` | normal | Prompt: load playlist or directory |
| `S` | normal | Prompt: save playlist as .m3u, starting with the path of the m3u file it was loaded from (`default_save_name`); another existing file asks `Overwrite name? (y/n)` first (`needs_overwrite_confirmation`, `App::overwrite`): `y` saves, any other key cancels |
| `W` | normal | Prompt: save the selected tracks as .m3u, in playlist order, asking before it replaces an existing file; a message if none is selected |
| `i` | normal | Prompt: insert file / dir / playlist at cursor |
| `r` | normal | Shuffle playlist (Fisher-Yates) |
| `s` | normal | Open the sort menu in the status line |
| `a` `t` `A` `g` `y` | sort menu | Sort by artist (then album, track number, title), title, album (then track number, title), genre or year (then as by artist); any other key closes the menu |
| `o` | sort menu | Back to the loaded order, undoing any sort or shuffle: the source is listed again (`playlist::source_entries`) and `playlist::restore_order` follows it; tracks it does not list (inserted with `i`) go last, in their current order |
| `Space` | normal | Toggle the cursor track's selection, then move the cursor down |
| `C` | normal | In the playlist, empty it, cut from its source (`clear_playlist`); in the collection, clear the selection. A capital, not to be pressed by mistake |
| `Del` | playlist | Remove the selected tracks, or else the cursor track (`remove_from_playlist`, `ListState::remove`): the playing track and the selection follow the others, the cursor keeps its place, the playing track removed stops. The files stay on disk, and the source still adds its new files; ignored in the collection and the stations |
| `a` | collection | Add the selected tracks, or else the cursor track, at the end of the playlist (`tracks_to_add`, `add_to_playlist`); the collection stays open; ignored elsewhere |
| `A` | collection | Add all the tracks the search and the filters leave visible (`filtered_indices`), whatever is selected; ignored elsewhere |
| `R` | normal | Open the window of the radio stations, or close it (`toggle_window`); from the collection, straight to the stations (see *Radio*) |
| `c` | normal | Open the window of the collection, or close it; from the stations, straight to the collection (see *Collection*) |
| `r` `s` `i` `S` `W` `L` `C` `y` `Space` | stations | Not for the stations, only there to pick one (`not_for_stations`): `Playlist only` |
| `r` `i` `L` | collection | Not for the collection, which stays sorted and whole (`not_for_the_collection`): `Playlist only` |

---

## Command Line

```
tmms [OPTIONS] [PATH]
```

| Argument | Effect |
|---|---|
| `PATH` | Directory to scan, `.m3u` playlist or single audio file. Without it, the playlist of the last session is restored, or else, if there is none (or it no longer exists), the `collection` set in `config.toml` is loaded (`library` before 3.0, still read and reported) |
| `-h`, `--help` | Print usage and the keymap on stdout, exit 0 |
| `-v`, `--version` | Print `tmms 1.0 (branch, commit, clean\|dirty)`: the version on two digits (`Cargo.toml` keeps a three-part one), then the git branch, short commit and state of the tracked files when built, recorded by `build.rs` (left out without git, unless given in `TMMS_GIT_BRANCH`, `TMMS_GIT_COMMIT` and `TMMS_GIT_STATE`, as `scripts/package.sh` does), exit 0 |
| `--make-theme NAME #RRGGBB` | Write `colors/NAME.toml` in the config directory, a monochrome color theme laid out like the built-in ones, in shades of the given color: half mixed with white, the color, 80 % and 45 % of it (`config::make_theme`). Never overwrites a file; warns when two shades fall on the same of the 256 colors. Exit 0 if written, 1 otherwise |
| `--style NAME`, `--colors NAME` | Apply that theme after `config.toml`, in place of its `style_theme` / `color_theme` (`config::ForcedThemes`); a forced color theme keeps the cycle position of `state.json`. Without `--colors`, a terminal without colors (`has_colors()`) gets the built-in `white` theme this way. Also taken into account by `--check-config` |
| `--upgrade-config` | Bring `config.toml` up to date with the template of this version, keeping its values (`upgrade::upgrade_files`; see the module `upgrade`). Prints the backup, the themes written and each alert, then checks the result as `--check-config` does. A file already up to date is left alone. Exit 0 if no problem, 1 otherwise |
| `--check-config` | Load `config.toml` and its themes as tmms would, print the config path, the style and color themes in use (for a cycle, the one of the next launch, without moving it) and where they come from, then each problem found; exit 0 if none, 1 otherwise. Neither ncurses nor mpv is started |

Parsing happens in `main` **before** ncurses is initialized, so help text
reaches a normal terminal. An unknown flag or a second positional argument is
an error: message on stderr, exit code 2.

---

## Filtering

Three independent filters narrow the playlist, and they compose:

| Filter | Set by | Matches on |
|---|---|---|
| Search | `/` then a query, `ESC` or `q` clears | `display_name()`, case-insensitive substring |
| Genre | `g`, then a genre picked in the list ("(all genres)" clears), or typed text matching none | `Track::genre`, case-insensitive: the whole genre when picked (`genre_exact`), a substring when typed |
| Year | `y`, then a year, range or decade (`parse_year_filter`); empty clears | `Track::year` within `YearFilter::from..=to`; tracks without a year are hidden |

`App::filtered_indices()` is the **single place** any filter is applied; it
returns the indices of the visible tracks, in playlist order. Everything else
derives from it — `visible_track_count()`, `cursor_filtered_pos()`, cursor
movement, and `Tui::draw`, which receives the computed slice instead of
re-filtering on its own. Cursor positions stay playlist indices, never
positions in the filtered view; `reset_to_first_visible()` moves the cursor
back onto a visible track after a filter change, and `clamp_scroll()` does when
the cursor's track gets hidden or removed.

The right end of the bottom border shows the sort order (`artist`, `title`,
`album`, `genre`, `year` or `shuffled`; nothing for the loaded order, after
`s o` or after an insertion), then the active genre and years, if any, and
the total duration of the visible tracks: `┤ artist · rock · 1970s · 5:12:33 ├`.
Tracks of unknown duration count for nothing; when none is known, as for the
stations, no total is shown. When the visible list is longer than the
screen, a `┃` thumb on the right border shows where the view is.

---

## Playlist Source Watching

When `watch_playlist` is on (the default), `load_playlist_from` remembers what
the playlist was loaded from (`SourceState`: its path, and the modification
time of every file it listed) and starts a `SourceWatcher` on it. Once the
changes settle, `App::sync_with_source` lists the source again and compares
(`source_changes`, which reads the tags of the modified and new files only,
giving a `SourceChanges`), then merges them (`ListState::merge_changes` and
`append_new`), whether the playlist is shown or set aside:

- tracks of files the source no longer lists are dropped, the playing track,
  the selection and the cursor following the others (a removed playing
  track is forgotten and stopped, whatever the list shown);
- tracks of files whose modification time changed get their tags read again;
- new files are added at the end, sorted among themselves
  (`playlist::append_sorted`) by the playlist's sort key, or by artist when
  it is shuffled or in the loaded order (`SortOrder::for_new_tracks`); the
  tracks already there do not move, and a file listed already is not added
  again.

Tracks inserted with `i` from elsewhere are not part of the source and stay.
The merge is reported as `Playlist updated: +added −removed ~modified`. For an
m3u source, only the playlist file itself is watched, not the tracks it lists.

A playlist loaded from the collection itself gets no watcher of its own: the
collection's merges its changes (see *Collection*).

---

## Radio

The playlist is the only permanent view. The radio stations and the
collection are windows shown in its place (`App::shown`, a `Shown`), and
what plays goes on: opening or closing a window never stops playback.
Everything that describes a list lives in a `ListState` (tracks, playing one,
cursor, scroll, selection, order, filters, source), so the rest of `App`
keeps working on `self.list` whatever it holds.

`R` and `c` (`App::toggle_window`) open a window, or close it when it is
open; from one window, the other replaces it. `Esc` closes it too. `App::show`
moves the lists around: the playlist waits in `parked` while a window is
shown, the collection in `collection` while not shown.

Playback is kept apart from the list shown. `play_track`,
`next_track_index`, `prev_track_index`, `is_playable`, `advance_track`,
`resume_paused` and `analyze_ahead` work on the playlist, shown or set aside
(`App::playlist`, `playlist_mut`). A station plays in its place:

- **Opening the stations**: they are read again from the `radios` file
  each time (`read_stations`, `playlist::load_radios`; each station is a
  `Track` whose `path` is the stream URL), and kept in `App::stations`. The
  cursor lands on the playing station, or else on the one played last
  (`last_station`). A missing or empty file is an error, and nothing
  changes.
- **Picking one**: `Enter` or `p` (`pick_station`),
  plays the cursor station, or pauses or plays it if it is playing.
  `Enter` then closes the window; `p` leaves it open, to try the next
  station. `play_station` stops the playlist's track (its
  `current_index` set to None) and keeps the station in `App::radio`.
- **Back to a track**: playing a track of the playlist (`play_track`) drops
  the station.

`n` and `b` go round the stations while one plays (`step_station`, the pure
`next_station`), whatever the repeat mode. In the playlist, they wrap
around only in list repeat mode (`wraps_around`).

A stream differs from a file in a few places, each checked on
`self.radio.is_some()`:

- the end of the file calls `stream_ended` rather than `advance_track`;
- the duration mpv gives for a stream is its cache length: it is ignored;
- a stream is never analyzed (`playlist::is_stream` in `analyze` and
  `analyze_ahead`): the analyzer stays flat;
- its title is asked every 2 s (`metadata/by-key/icy-title`, request 104).

In the stations window, the keys of `not_for_stations` (order, selection,
loading, saving, inserting, year filter) show `Playlist only`.

**Reconnection.** An `end-file` of reason `eof` or `error` on a station
(`stop` is a replaced or stopped file) calls `stream_ended`, which plays it
again after 2, 5 then 10 s (`RECONNECT_DELAYS`, `Reconnect::due`), checked
by `reconnect_when_due` at each loop turn. A stream playing for 5 s again
(`RECONNECTED_AFTER`) gets its attempts back; after the last one, playback
stops with `Stream lost: …`. `stop()` and `play_track` drop the attempts; `p`
while waiting gives up.

---

## Collection

The collection is where the music is stored: the `collection` setting of
`config.toml` (`library` before 3.0). When `config.toml` sets none,
`config::load_config` takes the music directory of the desktop
(`default_collection`): the first directory found among `XDG_MUSIC_DIR` of
`user-dirs.dirs`, `~/Musique` when the language is French, and `~/Music`.
`--check-config` marks it `(default)`. A collection set but missing is an
error, with no fallback. `App::load_collection` reads it at
startup into its own `ListState`, sorted by artist, and starts a
`SourceWatcher` on it, whatever `watch_playlist` says. When the playlist was
loaded from the collection itself, its tracks are taken rather than read
again.

**The window.** `c` (`App::toggle_window`) shows the collection in place of
the playlist, and `c` again or `Esc` closes it; from the stations, it goes
straight to the collection. `show` moves the lists as for the radio (see
*Radio*): the playlist waits in `parked`, and what plays goes on. The
collection waits in `App::collection` while not shown, keeping its cursor,
sort and filters from one visit to the next. A track can be tried there
(see *Trying a track*). `s` sorts it, `s o` lists it in the order of its
directories; `r`, `i` and `L` are refused (`not_for_the_collection`), it
stays sorted and holds what is stored. The bottom border shows `collection`,
before the sort order. Without a collection, `c` shows
`Error: no collection set`.

**Trying a track.** `Enter` and `p` play the cursor track of the collection,
outside the playlist (`App::pick_preview`, `App::play_preview`), or pause or
play it if it plays. The track is kept in `App::preview`, like a station in
`App::radio`: the playlist's playing track stops (`current_index` set to
None), and playing a track of the playlist or a station drops the preview.
`playing_track` returns it, and the collection marks its row, found by path
(`index_of`). When it ends, nothing follows (`preview_ended`), whatever the
repeat mode. It is not saved with the session. `n` and `b` still move
through the playlist.

**Building the playlist from it.** `a` adds the selected tracks
of the collection, or else the cursor track (`tracks_to_add`). `A` adds all
the tracks the search and the filters leave visible (`filtered_indices`),
whatever is selected. All go through `App::add_to_playlist`: at the end of
the playlist set aside, as new files are (`ListState::append_new`), sorted
among themselves, unless listed already. The selection of the collection is
cleared then, and the collection stays open. `a` and `A` do nothing outside
the collection. In the
playlist, `C` empties it (`App::clear_playlist`, `ListState::clear`): the
playing track stops, the filters stay, and the link with its source goes,
so that `s o` and the new files of that source leave it empty. `Del`
removes the selected tracks, or else the cursor track
(`App::remove_from_playlist`, `ListState::remove`), the files staying on
disk; the playing track removed stops. The source keeps its known files,
so a removed track does not come back as a new file.

**Following the collection.** A playlist follows the collection only when
its source is the collection: the pure `follows_collection`, wrapped by
`App::playlist_follows_collection`. Only such a playlist takes the new
files of the collection. A playlist loaded from a file or another directory
keeps to its own source, and the bottom border names it after that source.
A playlist without source (emptied with `C`, then filled with `a`) only
holds the tracks picked.

**Its changes.** `App::sync_collection` merges the changes of the
collection, once they settle, whatever the list shown:

- into the collection: files gone are dropped, modified ones read again, new
  ones added, then the whole is sorted again (`ListState::sort_again`);
- into the playlist, shown or set aside: files gone are dropped and modified
  ones read again, whatever its source; new files go at its end only when it
  follows the collection, sorted among themselves, unless listed already
  (see *Playlist Source Watching*).

The merge is reported as `Collection updated: +added −removed ~modified`.

**Between sessions.** `state.json` keeps the paths of the collection's files
(`collection_files`). At the next launch, the files of the collection it
does not list were stored meanwhile: they join the playlist, at its end,
when it follows the collection (`add_new_from_collection`), reported as
`N new tracks from the collection`.
Nothing is new the first time, nothing being known yet.

---

## Persistence

Two files are written to `$XDG_CONFIG_HOME/tmms/` (defaults to `~/.config/tmms/`),
and themes are read from there, laid out like `files/` in the sources:

| File | Format | Content |
|---|---|---|
| `config.toml` | TOML | Style and color themes, collection, radios, spectrum, message timeout; read, written only by `--upgrade-config` (the old file kept as `config.toml.bak`). `[colors]` and `[glyphs]` still apply there but are reported |
| `styles/<name>.toml` | TOML | Style theme: border style, progress bar, `[glyphs]`; read, never written |
| `colors/<name>.toml` | TOML | Color theme: `[colors]` only; read, written only by `--make-theme` |
| `state.json` | JSON | Last playlist path, its tracks in the order shown, its sort key or whether it was shuffled, playing and selected tracks, track played last, playback position, repeat mode, position in the color theme cycle, volume (set again in mpv at startup), station played last, files of the collection |

State is saved on every clean exit (`q`, SIGINT, SIGTERM) and on panic via the
panic hook.

On a start without `PATH`, the last track is loaded in mpv **paused** at the
saved position, once the IPC channel is up (`Player::load_file_paused_at`):
the status shows `Ⅱ` and `p` resumes playback where the last session stopped.

The playlist comes back in the order it showed, sorted, shuffled, with the
tracks inserted with `i` (`in_saved_order`). Its source is still read, for
its watching and for `s o`, and its tracks are taken from there by path;
tracks inserted from elsewhere are read again if their file is still there;
files new in the source go last, sorted among themselves. State files
written before 3.0 have no order: the playlist is sorted again by the saved
key.

A playlist with no source, emptied with `C` and maybe filled with `a`, is
resumed from its saved tracks alone (`resumes_without_source`), rather than
replaced by the collection, which only stands in when there is no session.

The playlist fields describe the playlist even when the session ended with
a window open or a station playing (`App::playlist`). The playback position
is saved only when the playlist has a playing track; a station is not
resumed, only remembered as the one played last. Without a playing track,
after a station or a track tried in the collection, the cursor comes back on
the playlist's track played last (`last_track`). The list shown is not
saved: tmms always starts on the playlist. A `mode` left by an older state
file still loads, ignored.

The radio stations come from `~/.config/radio/stations.rc` (the `radios`
setting), a file other players can share: tmms reads it, never writes it. A
`[DEFAULT]` section is no station. When the file is missing while the
`~/.config/radios.rc` of tmms 2.0 is still there, opening the stations and
`--check-config` say so and advise to move it (`config::radios_migration_hint`).

---

## Platform Notes

### mpv IPC socket location

The socket path is **not** hardcoded: `player::socket_path()` picks the first
environment variable that names an existing directory, then appends
`tmms-mpv.sock`:

| Order | Directory | Typical value |
|---|---|---|
| 1 | `$XDG_RUNTIME_DIR` | `/run/user/1000` (desktop Linux) |
| 2 | `$TMPDIR` | `/data/data/com.termux/files/usr/tmp` (Termux) |
| 3 | `/tmp` | fallback only |

Android has no `/tmp` and a read-only root filesystem, so a hardcoded `/tmp`
path makes mpv fail to create the socket. Every IPC command is then dropped by
`send_command()` (which returns early while `stream` is `None`), mpv stays in
`--idle` and no sound is ever produced.

`spawn()` deletes a leftover socket file before launching mpv, otherwise the
"wait for socket" loop is satisfied by a path nobody listens on.

### Audio backend

| Platform | mpv `--ao` | Reason |
|---|---|---|
| Desktop Linux | *(mpv autodetect)* | PulseAudio / PipeWire / ALSA are available |
| Termux (`is_termux()`) | `opensles` | Android has no PulseAudio; the `audiotrack` backend goes through JNI and needs a Java VM in the process, which a terminal mpv does not have |

`is_termux()` detects the platform through `$TERMUX_VERSION` or the presence of
`/data/data/com.termux`.

On Termux, mpv also gets `--audio-buffer=1` unless `audio_buffer` says
otherwise (`player::audio_buffer`), and the spectrum analysis runs at nice 19:
both keep the sound from breaking up when the phone is busy. Neither helps when
Android puts the phone to sleep, the screen off; `termux-wake-lock` prevents
it, and the user runs it.

### Tag reading

Tags are read with `lofty` for every track of a playlist before the first
frame is drawn, so this is on the critical path of startup. Three things keep
it off the user's way:

- `playlist::load_tracks()` spreads the files over
  `available_parallelism()` threads (capped at 8) with `std::thread::scope`,
  preserving playlist order by handing each worker a contiguous chunk.
- `Player::spawn()` only forks mpv; `Player::wait_ready()` is called *after*
  the playlist has been scanned, so mpv boots while tags are being read.
- `wait_ready()` tests the socket before sleeping and then polls every 10 ms
  instead of sleeping 100 ms blindly (mpv is typically ready in ~45 ms).

Measured time to the first drawn frame (x86_64, warm cache, mean of 5):

| Playlist | Before | Now |
|---|---|---|
| 20 000 files | 300 ms | 106 ms |
| 9 files | 130 ms | 76 ms |

### Failure reporting

mpv is started with `--really-quiet` and both stdio streams redirected to
`/dev/null`, so nothing it prints ever reaches the user. `player` therefore
reports its own failures as `PlayerEvent::Error(String)` on the existing
channel, and `app::handle_player_event` shows them in the status line prefixed
with `mpv:`, as errors. The reported cases are:

- mpv could not be started at all (binary missing);
- mpv exited immediately after being started;
- no IPC socket was created (the message contains the resolved path);
- the socket exists but cannot be connected to.

`Player::is_connected()` exposes the same information for callers that need to
check before issuing a command.

### Status line messages

The status line is the left end of the bottom border: the message, or else the
search reminder `/ query`; nothing at all otherwise. While typing (search,
genre, paths), the input takes the whole border, cursor after the text. A
message too long for the room left by the list info first takes the place of
the total duration, then is cut with `…`.

`App::info` and `App::error` set the status line message (`StatusMessage`).
Confirmations and warnings (`Loaded …`, `Path not found: …`) leave on their own
after `message_timeout` seconds (`config.toml`, 4 by default, 0 to keep them);
errors (`Error: …`, `mpv: …`, `mpv disconnected`) are drawn in the `error`
color and stay until the next key press (a terminal resize does not count); a
confirmation does not replace a pending error. Problems found in `config.toml`
or the theme are shown as such an error at startup:
`Error: config.toml: colors.border: unknown color 'pink'; …`. A message shows
over the search reminder, which comes back once the message is gone.

---

## Threading Model

```
main thread
│
├── ncurses event loop (get_wch / timeout)
│   ├── sends IPC commands to mpv via UnixStream (Mutex-guarded)
│   ├── reads PlayerEvent channel (try_recv, non-blocking)
│   └── polls SourceWatcher::changed of the playlist source and of the
│       collection, merges their changes
│
├── reader thread  (one per mpv connection)
│   └── blocking line-by-line read on UnixStream clone
│       └── sends PlayerEvent via mpsc::channel to main thread
│
└── notify thread  (one per watched source: playlist, collection)
    └── sends a unit message per filesystem change via mpsc::channel
```

The only shared state between the two threads is:
- `Arc<Mutex<UnixStream>>` — write half of the socket (main → mpv)
- `mpsc::channel<PlayerEvent>` — events from reader → main
- `static AtomicBool INTERRUPTED` — signal flag (main.rs)
- `mpsc::channel<()>` — filesystem changes from the notify thread → main
