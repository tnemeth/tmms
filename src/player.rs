//! Control of mpv, the audio engine, through its JSON IPC socket.
//!
//! [`Player`] starts mpv, connects to its socket and sends it commands. A
//! reader thread turns what mpv writes back into [`PlayerEvent`]s, which the
//! main loop of [`crate::app::App`] drains at each turn.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;


/// File name of the mpv IPC socket, in the directory [`socket_path`] picks.
const SOCKET_NAME: &str = "tmms-mpv.sock";


/// What mpv reports, or what happened to the link with it, as read by
/// [`reader_thread`] and sent to [`crate::app::App`].
#[derive(Debug)]
pub enum PlayerEvent {
    /// Position in the playing file, in seconds from its start.
    TimePos(f64),
    /// Length of the playing file, in seconds. For a live stream, mpv gives
    /// the length of its cache instead.
    Duration(f64),
    /// Whether mpv is paused.
    PauseState(bool),
    /// Volume, in percent: 0 to mpv's `volume-max` (130 by default).
    Volume(f64),
    /// Title a stream sends of what it plays ("Artist - Title"), if any.
    StreamTitle(Option<String>),
    /// The playing file ended. `reason` says why, as mpv says it: "eof",
    /// "stop", "quit", "error", "redirect" or "unknown".
    EndFile { reason: String },
    /// Answer to a request whose id has no known use: `_request_id` is its
    /// id, `_data` its value (`null` if none). Ignored.
    PropertyResponse { _request_id: u64, _data: Value },
    /// The IPC socket is connected: commands now reach mpv.
    Connected,
    /// The IPC socket was closed or failed: commands no longer reach mpv.
    Disconnected,
    /// mpv could not be started or reached; the message says why.
    Error(String),
}


/// The mpv process and the IPC link to it.
pub struct Player {
    /// The mpv process, None before [`spawn`](Self::spawn), when it failed,
    /// or after [`quit`](Self::quit).
    pub process: Option<Child>,
    /// Write half of the IPC socket, None while not connected.
    pub stream: Option<UnixStream>,
    /// Sending end of the event channel, cloned for [`reader_thread`].
    pub sender: std::sync::mpsc::Sender<PlayerEvent>,
    /// Receiving end of the event channel, drained by the main loop.
    pub receiver: std::sync::mpsc::Receiver<PlayerEvent>,
    /// Path of the IPC socket, from [`socket_path`].
    socket: PathBuf,
    /// Next id [`next_request_id`](Self::next_request_id) hands out,
    /// starting at 1.
    #[allow(dead_code)]
    next_request_id: AtomicU64,
}


/// Tell whether tmms runs on Android, under Termux.
///
/// Why: mpv needs another audio output and a larger buffer there.
///
/// When: by [`Player::spawn`], as it builds the arguments of mpv.
///
/// How: Termux sets `TERMUX_VERSION`; failing that, its data directory
/// `/data/data/com.termux` exists.
///
/// # Returns
///
/// `true` on Termux, `false` elsewhere.
fn is_termux() -> bool {
    std::env::var("TERMUX_VERSION").is_ok()
        || std::path::Path::new("/data/data/com.termux").exists()
}


/// Choose the seconds of sound mpv decodes ahead of the audio output.
///
/// Why: on Termux the sound breaks up with mpv's 0.2 s as soon as the phone
/// gets busy; elsewhere mpv's own buffer keeps the volume keys quick.
///
/// When: by [`Player::spawn`], to build the `--audio-buffer` argument.
///
/// How: `configured` wins; else 1 s on Termux; else nothing, leaving mpv's
/// own.
///
/// # Arguments
///
/// * `configured` - The `audio_buffer` setting, in seconds (0.05 to 10 s,
///   see [`crate::config::Config::audio_buffer`]), None if unset.
/// * `termux` - Whether tmms runs on Termux (see [`is_termux`]).
///
/// # Returns
///
/// The buffer in seconds, or None to keep mpv's own (0.2 s).
fn audio_buffer(configured: Option<f64>, termux: bool) -> Option<f64> {
    configured.or(termux.then_some(1.0))
}


/// Read the directory an environment variable names.
///
/// Why: the socket directory comes from the environment, and a variable
/// set to nothing or to a missing directory must not be used.
///
/// When: by [`socket_path`], for each candidate variable.
///
/// How: reads `var`, then keeps it only if it is not empty and names an
/// existing directory.
///
/// # Arguments
///
/// * `var` - Name of the environment variable, `TMPDIR` for instance.
///
/// # Returns
///
/// The directory, or None when `var` is unset, empty, not Unicode, or does
/// not name an existing directory.
fn env_dir(var: &str) -> Option<PathBuf> {
    let value = std::env::var(var).ok()?;

    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    if path.is_dir() {
        Some(path)
    } else {
        None
    }
}


/// Resolve the path of the mpv IPC socket at runtime.
///
/// Why: `/tmp` does not exist on Android/Termux (and the root filesystem is
/// read-only there), so the directory must come from the environment.
///
/// When: once, by [`Player::new`].
///
/// How: takes `XDG_RUNTIME_DIR` first, then `TMPDIR` (which Termux always
/// sets), and `/tmp` only as a last resort for plain Linux, then appends
/// [`SOCKET_NAME`].
///
/// # Returns
///
/// The socket path; it may not exist yet.
pub fn socket_path() -> PathBuf {
    let dir = env_dir("XDG_RUNTIME_DIR")
        .or_else(|| env_dir("TMPDIR"))
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    dir.join(SOCKET_NAME)
}


impl Player {
    /// Create a player, with no mpv yet.
    ///
    /// Why: the event channel and the socket path must exist before mpv is
    /// started, so that its failures can be reported.
    ///
    /// When: once, as [`crate::app::App`] is created.
    ///
    /// How: opens the event channel and resolves the socket path with
    /// [`socket_path`]. mpv is started later by [`spawn`](Self::spawn).
    ///
    /// # Returns
    ///
    /// The player, not started and not connected.
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();

        Player {
            process: None,
            stream: None,
            sender: tx,
            receiver: rx,
            socket: socket_path(),
            next_request_id: AtomicU64::new(1),
        }
    }


    /// Report a failure to the UI through the event channel.
    ///
    /// Why: the player runs under the full-screen UI, where printing would
    /// garble the screen; the main loop shows the error instead.
    ///
    /// When: whenever starting or reaching mpv fails, in
    /// [`spawn`](Self::spawn), [`wait_ready`](Self::wait_ready) and
    /// [`connect`](Self::connect).
    ///
    /// How: sends a [`PlayerEvent::Error`], ignoring a closed channel.
    ///
    /// # Arguments
    ///
    /// * `message` - What failed, for the user.
    fn fail(&self, message: String) {
        let _ = self.sender.send(PlayerEvent::Error(message));
    }


    /// Start mpv.
    ///
    /// Why: mpv plays the sound. This only forks and execs: mpv needs time
    /// to create its IPC socket, and [`wait_ready`](Self::wait_ready) is what
    /// waits for it. Keeping the two apart lets the caller do useful work
    /// (scanning the playlist) while mpv boots.
    ///
    /// When: once, as [`crate::app::App`] is created, before the playlist is
    /// loaded.
    ///
    /// How: removes a stale socket, then runs mpv idle, without video and
    /// quiet, listening on the socket. On Termux it uses the OpenSL ES audio
    /// output. The audio buffer comes from [`audio_buffer`]. A failure is
    /// reported as a [`PlayerEvent::Error`].
    ///
    /// # Arguments
    ///
    /// * `buffer` - The `audio_buffer` setting, in seconds, None if unset.
    pub fn spawn(&mut self, buffer: Option<f64>) {
        // A socket file left behind by a previous run would satisfy the wait
        // loop in wait_ready() while no mpv is listening on it, so drop it
        // first.
        if self.socket.exists() {
            let _ = std::fs::remove_file(&self.socket);
        }

        let ipc_arg = format!("--input-ipc-server={}", self.socket.display());
        let mut args = vec![
            "--no-video",
            "--idle",
            "--really-quiet",
            ipc_arg.as_str(),
        ];
        // Android/Termux has no PulseAudio. The AudioTrack backend is not an
        // option either: it goes through JNI and needs a Java VM in the
        // process, which a terminal mpv does not have. OpenSL ES is the
        // backend that works there.
        let termux = is_termux();
        if termux {
            args.push("--ao=opensles");
        }
        let buffer_arg = audio_buffer(buffer, termux).map(|s| format!("--audio-buffer={s}"));
        if let Some(arg) = &buffer_arg {
            args.push(arg);
        }
        match Command::new("mpv")
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => self.process = Some(child),
            Err(e) => self.fail(format!("cannot start mpv: {e} (is mpv installed?)")),
        }
    }


    /// Wait for the socket spawned mpv is supposed to create, then connect to
    /// it.
    ///
    /// Why: commands sent before the connection are dropped, and mpv takes
    /// some time to create its socket.
    ///
    /// When: once, as [`crate::app::App`] is created, after the playlist is
    /// loaded and before the volume is set.
    ///
    /// How: does nothing if mpv never started. Otherwise polls for the
    /// socket every 10 ms, for 2 s at most, giving up early if mpv dies,
    /// then calls [`connect`](Self::connect). A failure is reported as a
    /// [`PlayerEvent::Error`].
    pub fn wait_ready(&mut self) {
        if self.process.is_none() {
            return;
        }

        // Wait for mpv to create the socket, bailing out early if it dies.
        // Check before sleeping and poll in short steps: mpv is usually ready
        // within a few tens of milliseconds, and a blind 100 ms sleep would
        // dominate the whole startup. Same 2 s budget as before.
        for _ in 0..200 {
            if self.socket.exists() {
                break;
            }
            if let Some(status) = self.process.as_mut().and_then(|c| c.try_wait().ok()).flatten() {
                self.fail(format!("mpv exited immediately ({status})"));
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if !self.socket.exists() {
            self.fail(format!(
                "mpv created no IPC socket at {}",
                self.socket.display()
            ));
            return;
        }
        self.connect();
    }


    /// Connect to the IPC socket of mpv.
    ///
    /// Why: the socket file may exist before mpv accepts connections on it.
    ///
    /// When: by [`wait_ready`](Self::wait_ready), once the socket exists.
    ///
    /// How: tries 10 times, 100 ms apart. On success, keeps a write half in
    /// [`stream`](Self::stream), sends [`PlayerEvent::Connected`] and hands
    /// the read half to a [`reader_thread`]. On failure, reports the last
    /// error as a [`PlayerEvent::Error`].
    fn connect(&mut self) {
        let mut last_error = None;

        for _ in 0..10 {
            match UnixStream::connect(&self.socket) {
                Ok(stream) => {
                    let write_half = match stream.try_clone() {
                        Ok(half) => half,
                        Err(e) => {
                            self.fail(format!("cannot duplicate mpv socket: {e}"));
                            return;
                        }
                    };

                    self.stream = Some(write_half);
                    let tx = self.sender.clone();
                    let _ = tx.send(PlayerEvent::Connected);
                    thread::spawn(move || {
                        reader_thread(stream, tx);
                    });
                    return;
                }
                Err(e) => {
                    last_error = Some(e);
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
        self.fail(format!(
            "cannot connect to mpv socket {}: {}",
            self.socket.display(),
            last_error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".to_string())
        ));
    }


    /// Tell whether the IPC channel to mpv is usable.
    ///
    /// Why: without it every command is silently dropped and no sound is
    /// ever produced.
    ///
    /// When: not called today.
    ///
    /// How: the channel is usable while [`stream`](Self::stream) is set.
    ///
    /// # Returns
    ///
    /// `true` when connected to mpv, `false` otherwise.
    #[allow(dead_code)]
    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }


    /// Hand out a new request id.
    ///
    /// Why: mpv echoes the id of a request in its answer, which tells the
    /// answers apart.
    ///
    /// When: by [`send_command_with_id`](Self::send_command_with_id), which
    /// is not called today.
    ///
    /// How: increments a counter atomically.
    ///
    /// # Returns
    ///
    /// The id, counting from 1. The fixed ids 100 to 104 of the polls are
    /// not skipped.
    #[allow(dead_code)]
    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::SeqCst)
    }


    /// Write one command to mpv.
    ///
    /// Why: every control of mpv goes through its JSON IPC protocol.
    ///
    /// When: by every command method of [`Player`].
    ///
    /// How: serializes `cmd` as one line of JSON and writes it to the
    /// socket. It does not wait for the answer, which [`reader_thread`]
    /// reads.
    ///
    /// # Arguments
    ///
    /// * `cmd` - The JSON command object, `{"command": [...]}` with an
    ///   optional `request_id`.
    ///
    /// # Errors
    ///
    /// `NotConnected` when not connected to mpv, or the error of the write.
    pub fn send_command(&self, cmd: &Value) -> std::io::Result<()> {
        let mut stream = self.stream.as_ref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "mpv not connected"))?;
        let mut json = cmd.to_string();

        json.push('\n');
        stream.write_all(json.as_bytes())
    }


    /// Send a command with a fresh request id.
    ///
    /// Why: the id lets the answer be matched with the request.
    ///
    /// When: by the `request_*` methods that return an id, none of which is
    /// called today.
    ///
    /// How: takes an id from [`next_request_id`](Self::next_request_id) and
    /// sends `args` with it through [`send_command`](Self::send_command).
    ///
    /// # Arguments
    ///
    /// * `args` - The command and its arguments, `["get_property", "pause"]`
    ///   for instance.
    ///
    /// # Returns
    ///
    /// The request id the answer will carry.
    ///
    /// # Errors
    ///
    /// The error of [`send_command`](Self::send_command).
    #[allow(dead_code)]
    pub fn send_command_with_id(&self, args: &[Value]) -> std::io::Result<u64> {
        let id = self.next_request_id();
        let mut obj = serde_json::json!({
            "command": args,
            "request_id": id,
        });

        // Make sure request_id is included
        if let Value::Object(ref mut map) = obj {
            map.insert("request_id".to_string(), Value::Number(id.into()));
        }
        self.send_command(&obj)?;
        Ok(id)
    }


    /// Play `path` in place of what plays.
    ///
    /// Why: starting a track or a station is loading it in mpv.
    ///
    /// When: as a track of the playlist or a radio station is played.
    ///
    /// How: sends `loadfile` with `replace`; errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `path` - Path of the file, or URL of the stream.
    pub fn load_file(&self, path: &str) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["loadfile", path, "replace"]
        }));
    }


    /// Load `path` paused at `start` seconds.
    ///
    /// Why: a resumed session must show its track where it was left,
    /// without playing it.
    ///
    /// When: as the session is resumed, at startup.
    ///
    /// How: sends `loadfile` with named arguments, which work with mpv
    /// before and after 0.38, which inserted an `index` argument before
    /// `options`. As per-file options, `pause` only applies to this file.
    /// Errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `path` - Path of the file, or URL of the stream.
    /// * `start` - Position to start at, in seconds from the start.
    pub fn load_file_paused_at(&self, path: &str, start: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": {
                "name": "loadfile",
                "url": path,
                "flags": "replace",
                "options": format!("start={start},pause=yes"),
            }
        }));
    }


    /// Stop playback, unloading the current file.
    ///
    /// Why: stopping must leave mpv idle, not merely paused.
    ///
    /// When: as [`crate::app::App`] stops playing.
    ///
    /// How: sends `stop`; errors are ignored.
    pub fn stop(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["stop"]
        }));
    }


    /// Pause, or resume, playback.
    ///
    /// Why: the pause key toggles.
    ///
    /// When: as the user presses the pause key.
    ///
    /// How: sends `cycle pause`; errors are ignored. The new state comes
    /// back with the next poll.
    pub fn toggle_pause(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["cycle", "pause"]
        }));
    }


    /// Pause, or resume, playback.
    ///
    /// Why: mpv's pause outlives the file, so it must be lifted before a
    /// new track or station is loaded, or that one would load paused.
    ///
    /// When: just before a track or a station is played.
    ///
    /// How: sets the `pause` property; errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `pause` - `true` to pause, `false` to play.
    pub fn set_pause(&self, pause: bool) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["set_property", "pause", pause]
        }));
    }


    /// Move the playing position by `seconds`.
    ///
    /// Why: the seek keys jump forward or back in the track.
    ///
    /// When: as the user presses a seek key, 5 s each way.
    ///
    /// How: sends a relative `seek`; errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `seconds` - Offset in seconds: positive forward, negative back.
    pub fn seek(&self, seconds: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["seek", seconds, "relative"]
        }));
    }


    /// Ask for the playing position, with a fresh request id.
    ///
    /// Why: to match the answer with this request.
    ///
    /// When: not called today; [`poll_time_pos`](Self::poll_time_pos) is
    /// used instead.
    ///
    /// How: sends `get_property time-pos` through
    /// [`send_command_with_id`](Self::send_command_with_id).
    ///
    /// # Returns
    ///
    /// The request id the answer will carry.
    ///
    /// # Errors
    ///
    /// The error of [`send_command`](Self::send_command).
    #[allow(dead_code)]
    pub fn request_time_pos(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("time-pos".to_string()),
        ])
    }


    /// Ask for the length of the playing file, with a fresh request id.
    ///
    /// Why: to match the answer with this request.
    ///
    /// When: not called today; [`poll_time_pos`](Self::poll_time_pos) is
    /// used instead.
    ///
    /// How: sends `get_property duration` through
    /// [`send_command_with_id`](Self::send_command_with_id).
    ///
    /// # Returns
    ///
    /// The request id the answer will carry.
    ///
    /// # Errors
    ///
    /// The error of [`send_command`](Self::send_command).
    #[allow(dead_code)]
    pub fn request_duration(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("duration".to_string()),
        ])
    }


    /// Ask whether mpv is paused, with a fresh request id.
    ///
    /// Why: to match the answer with this request.
    ///
    /// When: not called today; [`poll_time_pos`](Self::poll_time_pos) is
    /// used instead.
    ///
    /// How: sends `get_property pause` through
    /// [`send_command_with_id`](Self::send_command_with_id).
    ///
    /// # Returns
    ///
    /// The request id the answer will carry.
    ///
    /// # Errors
    ///
    /// The error of [`send_command`](Self::send_command).
    #[allow(dead_code)]
    pub fn request_pause_state(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("pause".to_string()),
        ])
    }


    /// Set the volume, in percent.
    ///
    /// Why: the volume of the last session is restored.
    ///
    /// When: at startup, once connected, if a volume was saved.
    ///
    /// How: sets the `volume` property; errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `volume` - Volume in percent, 0 to mpv's `volume-max` (130 by
    ///   default).
    pub fn set_volume(&self, volume: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["set_property", "volume", volume]
        }));
    }


    /// Change the volume by `delta` percent, then ask for the new value.
    ///
    /// Why: the volume keys step the volume, and the status shows where it
    /// landed.
    ///
    /// When: as the user presses a volume key.
    ///
    /// How: sends `add volume` (mpv clamps it to 0..volume-max), then
    /// [`request_volume`](Self::request_volume). Errors are ignored.
    ///
    /// # Arguments
    ///
    /// * `delta` - Change in percentage points: positive louder, negative
    ///   quieter.
    pub fn add_volume(&self, delta: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["add", "volume", delta]
        }));
        self.request_volume();
    }


    /// Ask for the volume.
    ///
    /// Why: the status shows the volume, which only mpv knows for sure.
    ///
    /// When: at startup once connected, and by
    /// [`add_volume`](Self::add_volume).
    ///
    /// How: sends `get_property volume` with request id 103, which
    /// [`reader_thread`] turns into a [`PlayerEvent::Volume`]. Errors are
    /// ignored.
    pub fn request_volume(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "volume"],
            "request_id": 103u64
        }));
    }


    /// Ask for the title the playing stream sends (its ICY title).
    ///
    /// Why: a radio station tells what it plays only through this title,
    /// which changes along the way.
    ///
    /// When: by the main loop, every 2 s while a station plays.
    ///
    /// How: sends `get_property metadata/by-key/icy-title` with request id
    /// 104, which [`reader_thread`] turns into a
    /// [`PlayerEvent::StreamTitle`]. Errors are ignored.
    pub fn request_stream_title(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "metadata/by-key/icy-title"],
            "request_id": 104u64
        }));
    }


    /// Ask for the position, the length and the pause state.
    ///
    /// Why: the status and the progress bar follow playback, and no mpv
    /// property is observed: they are polled.
    ///
    /// When: by the main loop, at most 5 times a second.
    ///
    /// How: sends three `get_property` commands, fire and forget, with the
    /// request ids 100 (`time-pos`), 101 (`duration`) and 102 (`pause`),
    /// which [`reader_thread`] turns into [`PlayerEvent::TimePos`],
    /// [`PlayerEvent::Duration`] and [`PlayerEvent::PauseState`].
    pub fn poll_time_pos(&self) {
        // Simple fire-and-forget time poll
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "time-pos"],
            "request_id": 100u64
        }));
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "duration"],
            "request_id": 101u64
        }));
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "pause"],
            "request_id": 102u64
        }));
    }


    /// Stop mpv and wait for it.
    ///
    /// Why: mpv must not outlive tmms, nor leave its socket behind.
    ///
    /// When: as the user quits, on SIGINT or SIGTERM, and on drop. Does
    /// nothing the second time.
    ///
    /// How: asks mpv to `quit`, or kills it when not connected, waits for
    /// it, then drops the connection and removes the socket file.
    pub fn quit(&mut self) {
        let Some(mut child) = self.process.take() else { return };

        if self.send_command(&serde_json::json!({"command": ["quit"]})).is_err() {
            // Not connected: mpv cannot be asked to quit, stop it
            let _ = child.kill();
        }
        let _ = child.wait();
        self.stream = None;
        let _ = std::fs::remove_file(&self.socket);
    }
}


impl Drop for Player {
    /// Stop mpv as the player goes.
    ///
    /// Why: mpv would otherwise outlive tmms, after a panic for instance.
    ///
    /// When: as the [`Player`] is dropped, with [`crate::app::App`].
    ///
    /// How: calls [`quit`](Player::quit), which does nothing if mpv is
    /// already stopped.
    fn drop(&mut self) {
        self.quit();
    }
}


/// Read what mpv writes on its socket and turn it into [`PlayerEvent`]s.
///
/// Why: reading blocks, so it cannot happen in the main loop, which must
/// keep drawing and reading keys.
///
/// When: on its own thread, started by [`Player::connect`] once connected;
/// it runs until the socket closes.
///
/// How: reads one JSON message per line. An `end-file` event becomes a
/// [`PlayerEvent::EndFile`]. A `property-change` event of `time-pos`,
/// `duration` or `pause` becomes the matching event (no property is
/// observed today, so none comes). An answer is told by its request id:
/// 100 to 104 are the polls of position, length, pause, volume and stream
/// title; any other becomes a [`PlayerEvent::PropertyResponse`]. A read
/// error or the end of the stream sends [`PlayerEvent::Disconnected`].
///
/// # Arguments
///
/// * `stream` - Read half of the IPC socket.
/// * `tx` - Sending end of the event channel of the [`Player`].
fn reader_thread(stream: UnixStream, tx: std::sync::mpsc::Sender<PlayerEvent>) {
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => {
                let _ = tx.send(PlayerEvent::Disconnected);
                return;
            }
        };

        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&line) {
            if let Some(event) = val.get("event").and_then(|e| e.as_str()) {
                match event {
                    "end-file" => {
                        let reason = val.get("reason")
                            .and_then(|r| r.as_str())
                            .unwrap_or("unknown")
                            .to_string();

                        let _ = tx.send(PlayerEvent::EndFile { reason });
                    }
                    "property-change" => {
                        if let Some(name) = val.get("name").and_then(|n| n.as_str()) {
                            match name {
                                "time-pos" => {
                                    if let Some(v) = val.get("data").and_then(|d| d.as_f64()) {
                                        let _ = tx.send(PlayerEvent::TimePos(v));
                                    }
                                }
                                "duration" => {
                                    if let Some(v) = val.get("data").and_then(|d| d.as_f64()) {
                                        let _ = tx.send(PlayerEvent::Duration(v));
                                    }
                                }
                                "pause" => {
                                    if let Some(v) = val.get("data").and_then(|d| d.as_bool()) {
                                        let _ = tx.send(PlayerEvent::PauseState(v));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            } else if let Some(req_id) = val.get("request_id").and_then(|r| r.as_u64()) {
                let data = val.get("data").cloned().unwrap_or(Value::Null);

                // Handle the specific request_ids used for polling
                match req_id {
                    100 => {
                        if let Some(v) = data.as_f64() {
                            let _ = tx.send(PlayerEvent::TimePos(v));
                        }
                    }
                    101 => {
                        if let Some(v) = data.as_f64() {
                            let _ = tx.send(PlayerEvent::Duration(v));
                        }
                    }
                    102 => {
                        if let Some(v) = data.as_bool() {
                            let _ = tx.send(PlayerEvent::PauseState(v));
                        }
                    }
                    103 => {
                        if let Some(v) = data.as_f64() {
                            let _ = tx.send(PlayerEvent::Volume(v));
                        }
                    }
                    // Unavailable (no stream) or empty (none sent): no title
                    104 => {
                        let title = data.as_str().filter(|t| !t.is_empty()).map(String::from);

                        let _ = tx.send(PlayerEvent::StreamTitle(title));
                    }
                    _ => {
                        let _ = tx.send(PlayerEvent::PropertyResponse { _request_id: req_id, _data: data });
                    }
                }
            }
        }
    }
    let _ = tx.send(PlayerEvent::Disconnected);
}


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn audio_buffer_defaults_to_one_second_on_termux() {
        assert_eq!(audio_buffer(None, true), Some(1.0));
        assert_eq!(audio_buffer(None, false), None, "mpv's own");
        assert_eq!(audio_buffer(Some(0.5), true), Some(0.5));
        assert_eq!(audio_buffer(Some(2.0), false), Some(2.0));
    }
}
