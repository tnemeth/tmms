use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;


const SOCKET_NAME: &str = "tmms-mpv.sock";


#[derive(Debug)]
pub enum PlayerEvent {
    TimePos(f64),
    Duration(f64),
    PauseState(bool),
    Volume(f64),
    /// Title a stream sends of what it plays ("Artist - Title"), if any
    StreamTitle(Option<String>),
    EndFile { reason: String },
    PropertyResponse { _request_id: u64, _data: Value },
    Connected,
    Disconnected,
    Error(String),
}


pub struct Player {
    pub process: Option<Child>,
    pub stream: Option<UnixStream>,
    pub sender: std::sync::mpsc::Sender<PlayerEvent>,
    pub receiver: std::sync::mpsc::Receiver<PlayerEvent>,
    socket: PathBuf,
    #[allow(dead_code)]
    next_request_id: AtomicU64,
}


fn is_termux() -> bool {
    std::env::var("TERMUX_VERSION").is_ok()
        || std::path::Path::new("/data/data/com.termux").exists()
}


/// Seconds of sound mpv decodes ahead of the audio output: `configured`
/// (the `audio_buffer` setting), or else 1 s on Termux, where the sound
/// breaks up with mpv's 0.2 s as soon as the phone gets busy; elsewhere
/// mpv's own, which keeps the volume keys quick.
fn audio_buffer(configured: Option<f64>, termux: bool) -> Option<f64> {
    configured.or(termux.then_some(1.0))
}


/// Return the value of `var` if it names an existing directory.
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


/// Path of the mpv IPC socket, resolved at runtime.
///
/// `/tmp` does not exist on Android/Termux (and the root filesystem is
/// read-only there), so the directory must come from the environment:
/// `XDG_RUNTIME_DIR` first, then `TMPDIR` (which Termux always sets), and
/// `/tmp` only as a last resort for plain Linux.
pub fn socket_path() -> PathBuf {
    let dir = env_dir("XDG_RUNTIME_DIR")
        .or_else(|| env_dir("TMPDIR"))
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    dir.join(SOCKET_NAME)
}


impl Player {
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
    fn fail(&self, message: String) {
        let _ = self.sender.send(PlayerEvent::Error(message));
    }


    /// Start mpv. This only forks and execs: mpv needs time to create its IPC
    /// socket, and `wait_ready()` is what waits for it. Keeping the two apart
    /// lets the caller do useful work (scanning the playlist) while mpv boots.
    /// `buffer`: the `audio_buffer` setting.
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
    /// it. Does nothing if mpv never started.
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


    /// Whether the IPC channel to mpv is usable. Without it every command is
    /// silently dropped and no sound is ever produced.
    #[allow(dead_code)]
    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }


    #[allow(dead_code)]
    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::SeqCst)
    }


    /// Write one command to mpv; fails when not connected.
    pub fn send_command(&self, cmd: &Value) -> std::io::Result<()> {
        let mut stream = self.stream.as_ref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "mpv not connected"))?;
        let mut json = cmd.to_string();

        json.push('\n');
        stream.write_all(json.as_bytes())
    }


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


    pub fn load_file(&self, path: &str) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["loadfile", path, "replace"]
        }));
    }


    /// Load `path` paused at `start` seconds. Named arguments work with mpv
    /// before and after 0.38, which inserted an `index` argument before
    /// `options`. As per-file options, `pause` only applies to this file.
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
    pub fn stop(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["stop"]
        }));
    }


    pub fn toggle_pause(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["cycle", "pause"]
        }));
    }


    pub fn set_pause(&self, pause: bool) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["set_property", "pause", pause]
        }));
    }


    pub fn seek(&self, seconds: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["seek", seconds, "relative"]
        }));
    }


    #[allow(dead_code)]
    pub fn request_time_pos(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("time-pos".to_string()),
        ])
    }


    #[allow(dead_code)]
    pub fn request_duration(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("duration".to_string()),
        ])
    }


    #[allow(dead_code)]
    pub fn request_pause_state(&self) -> std::io::Result<u64> {
        self.send_command_with_id(&[
            Value::String("get_property".to_string()),
            Value::String("pause".to_string()),
        ])
    }


    /// Set the volume, in percent.
    pub fn set_volume(&self, volume: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["set_property", "volume", volume]
        }));
    }


    /// Change the volume by `delta` percent (mpv clamps it to 0..volume-max),
    /// then ask for the new value.
    pub fn add_volume(&self, delta: f64) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["add", "volume", delta]
        }));
        self.request_volume();
    }


    pub fn request_volume(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "volume"],
            "request_id": 103u64
        }));
    }


    /// Ask for the title the playing stream sends (its ICY title)
    pub fn request_stream_title(&self) {
        let _ = self.send_command(&serde_json::json!({
            "command": ["get_property", "metadata/by-key/icy-title"],
            "request_id": 104u64
        }));
    }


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


    /// Stop mpv and wait for it. Does nothing the second time.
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
    /// mpv would otherwise outlive tmms, after a panic for instance
    fn drop(&mut self) {
        self.quit();
    }
}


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
