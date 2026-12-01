//! Frequency analysis of a track: decode it (symphonia), then cut it into
//! short frames whose spectrum (rustfft) is grouped into logarithmic bands,
//! each given a level from 0 to 255. Done once per track, ahead of playback;
//! the display then reads the frame at the playback position.
//!
//! [`Analysis`] runs it in a thread of its own and shares the [`Spectrum`]
//! as it grows. [`bars_from_bands`] and [`SpectrumBars`] then turn the frame
//! at the playback position into the bars that [`crate::tui`] draws.

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::fs::File;
use std::io::Read;
use std::process::{Command, Stdio};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;


/// Samples per FFT window: 2048 (~46 ms at 44.1 kHz).
const WINDOW: usize = 2048;
/// Frames per second of analysis: 30.
const FRAME_RATE: f64 = 30.0;
/// Number of frequency bands of a frame: 64.
pub const BANDS: usize = 64;
/// Low end of the frequency range covered by the bands: 40 Hz.
const LOW_HZ: f64 = 40.0;
/// High end of the frequency range covered by the bands: 16 000 Hz, or the
/// Nyquist frequency (half the sample rate) when lower.
const HIGH_HZ: f64 = 16_000.0;
/// Level 0, the bottom of the analyzer: -48 dB relative to a full-scale
/// sine.
///
/// Levels from [`FLOOR_DB`] to [`CEILING_DB`] span the whole height.
/// Measured on a varied sample of 12 tracks with band energies and the tilt
/// of [`TILT_DB_PER_OCTAVE`], the loudest band of a frame reaches the upper
/// half (red by default) in 65 % of frames, and 12 % of all bands do.
const FLOOR_DB: f32 = -48.0;
/// Level 255, the top of the analyzer: -12 dB relative to a full-scale
/// sine. See [`FLOOR_DB`].
const CEILING_DB: f32 = -12.0;
/// Tilt of the bands: each is lifted by 1.5 dB per octave above
/// [`TILT_PIVOT_HZ`] (and lowered below).
///
/// Band energies already show pink noise flat; music has still less energy
/// in the highs: on the sample of [`FLOOR_DB`], lows, mids and highs average
/// 76, 54 and 27 (of 255) untilted, 55, 52 and 39 with this tilt.
const TILT_DB_PER_OCTAVE: f64 = 1.5;
/// Frequency where the tilt is 0 dB: 1000 Hz.
const TILT_PIVOT_HZ: f64 = 1000.0;


/// The analysis of a track: [`BANDS`] levels (0 to 255) per frame.
#[derive(Debug, Clone)]
pub struct Spectrum {
    /// Sample rate of the analyzed samples, in Hz.
    sample_rate: u32,
    /// Samples between the starts of two frames: the sample rate divided by
    /// [`FRAME_RATE`], at least 1.
    hop: usize,
    /// Levels (0 to 255) of the frames so far, [`BANDS`] per frame, frame
    /// after frame, lowest band first.
    levels: Vec<u8>,
}


impl Spectrum {
    /// Create an empty analysis of samples at `sample_rate`.
    ///
    /// Why: the hop between frames depends on the sample rate, known only
    /// once the file is opened.
    ///
    /// When: by [`analyze_with_symphonia`] and [`analyze_with_ffmpeg`], once
    /// the sample rate is known, before the [`Analyzer`] is made from it.
    ///
    /// How: the hop is the sample rate divided by [`FRAME_RATE`], rounded,
    /// and at least 1 sample. There is no frame yet.
    ///
    /// # Arguments
    ///
    /// * `sample_rate` - Sample rate of the samples to analyze, in Hz.
    ///
    /// # Returns
    ///
    /// A spectrum without frames.
    pub fn new(sample_rate: u32) -> Self {
        let hop = ((f64::from(sample_rate) / FRAME_RATE).round() as usize).max(1);

        Spectrum { sample_rate, hop, levels: Vec::new() }
    }


    /// Count the frames analyzed so far.
    ///
    /// Why: tells whether a decoding produced anything at all.
    ///
    /// When: by [`analyze_with_ffmpeg`], to tell an ffmpeg that failed from
    /// one cut short, and by the tests.
    ///
    /// How: the number of levels divided by [`BANDS`].
    ///
    /// # Returns
    ///
    /// The number of frames, one every 1 / [`FRAME_RATE`] s (about 33 ms).
    pub fn frames(&self) -> usize {
        self.levels.len() / BANDS
    }


    /// Read the band levels at `time` seconds into the track.
    ///
    /// Why: the analyzer shows the spectrum of what is heard.
    ///
    /// When: at each frame of the analyzer, by
    /// [`crate::app::App::update_spectrum`], at the playback position.
    ///
    /// How: takes the frame whose window is centered nearest to `time`: the
    /// time in samples, less half a [`WINDOW`], divided by the hop.
    ///
    /// # Arguments
    ///
    /// * `time` - Position in the track, in seconds from its start.
    ///
    /// # Returns
    ///
    /// The [`BANDS`] levels (0 to 255, lowest band first) of that frame.
    /// `None` when `time` is negative or not finite, or when that frame is
    /// not analyzed yet.
    pub fn at(&self, time: f64) -> Option<&[u8]> {
        if !time.is_finite() || time < 0.0 {
            return None;
        }
        let center = time * f64::from(self.sample_rate) - (WINDOW / 2) as f64;
        let frame = (center.max(0.0) / self.hop as f64).round() as usize;
        self.levels.get(frame * BANDS..(frame + 1) * BANDS)
    }


    /// Append a frame.
    ///
    /// Why: frames are only ever added, in time order.
    ///
    /// When: by [`Analyzer::push`], for each window completed.
    ///
    /// How: appends its levels to those of the previous frames.
    ///
    /// # Arguments
    ///
    /// * `levels` - The [`BANDS`] levels of the frame, 0 to 255, lowest band
    ///   first.
    fn push_frame(&mut self, levels: &[u8; BANDS]) {
        self.levels.extend_from_slice(levels);
    }


    /// Add the frames of `other`, the same analysis further on, that this
    /// one does not have yet.
    ///
    /// Why: the display reads a copy shared with the analysis thread; it
    /// must follow the analysis without copying it all after each chunk.
    ///
    /// When: in the thread of [`Analysis::start`], after each decoded chunk.
    ///
    /// How: appends the levels of `other` beyond the length of this one;
    /// nothing when `other` has no more.
    ///
    /// # Arguments
    ///
    /// * `other` - The same analysis, as far as it has gone.
    fn catch_up(&mut self, other: &Spectrum) {
        if let Some(new) = other.levels.get(self.levels.len()..) {
            self.levels.extend_from_slice(new);
        }
    }
}


/// Spread the levels of `bands` over `count` bars.
///
/// Why: the analyzer has as many bars as the screen width allows, not one
/// per band.
///
/// When: at each frame of the analyzer, by
/// [`crate::app::App::update_spectrum`], on the frame at the playback
/// position.
///
/// How: each bar takes the loudest of its bands (several bars share a band
/// when there are more bars than bands), as a fraction of the full height.
///
/// # Arguments
///
/// * `bands` - Band levels, 0 to 255, lowest band first.
/// * `count` - Number of bars, 0 or more.
///
/// # Returns
///
/// `count` heights, from 0.0 to 1.0 of the full height, lowest frequencies
/// first.
pub fn bars_from_bands(bands: &[u8], count: usize) -> Vec<f32> {
    let n = bands.len();

    (0..count)
        .map(|i| {
            let start = i * n / count;
            let end = ((i + 1) * n / count).max(start + 1).min(n);

            bands.get(start..end).and_then(|b| b.iter().max()).map_or(0.0, |&l| f32::from(l) / 255.0)
        })
        .collect()
}


/// Fall speed of the bars and peaks: 1.0 full height per second.
const FALL: f32 = 1.0;
/// How long a peak stays before falling: 0.5 s.
const PEAK_HOLD: f32 = 0.5;


/// What the analyzer shows: bars that rise at once and fall slowly, and the
/// peaks they reached, held a moment above them. Heights are fractions of
/// the full height.
#[derive(Debug, Default)]
pub struct SpectrumBars {
    /// Height of each bar, from 0.0 to 1.0 of the full height.
    pub heights: Vec<f32>,
    /// Height of each bar's peak, from 0.0 to 1.0 of the full height; never
    /// below its bar.
    pub peaks: Vec<f32>,
    /// Time left before each peak falls, in seconds, up to [`PEAK_HOLD`].
    holds: Vec<f32>,
}


impl SpectrumBars {
    /// Move the bars towards `targets` over `elapsed` seconds.
    ///
    /// Why: bars that jump to the levels of each frame flicker. Falling
    /// slowly, under peaks held a moment, they are readable.
    ///
    /// When: at each frame of the analyzer, by
    /// [`crate::app::App::update_spectrum`], with the bars of the frame at
    /// the playback position, or all 0.0 when there is none.
    ///
    /// How: a bar rises at once to its target, or falls towards it by
    /// [`FALL`] per second. A peak follows its bar up, stays [`PEAK_HOLD`],
    /// then falls at the same speed, down to its bar. A change in the
    /// number of bars starts them all over from 0.
    ///
    /// # Arguments
    ///
    /// * `targets` - Height each bar heads for, from 0.0 to 1.0 of the full
    ///   height.
    /// * `elapsed` - Time since the previous update, in seconds.
    ///
    /// # Returns
    ///
    /// Whether they still move (falling bars or peaks): `true` while a bar
    /// is above its target or a peak above its bar.
    pub fn update(&mut self, targets: &[f32], elapsed: f32) -> bool {
        if self.heights.len() != targets.len() {
            *self = SpectrumBars {
                heights: vec![0.0; targets.len()],
                peaks: vec![0.0; targets.len()],
                holds: vec![0.0; targets.len()],
            };
        }
        let fall = FALL * elapsed;
        let mut moving = false;
        for (i, &target) in targets.iter().enumerate() {
            let height = &mut self.heights[i];

            *height = if target >= *height { target } else { (*height - fall).max(target) };
            let (peak, hold) = (&mut self.peaks[i], &mut self.holds[i]);
            if *height >= *peak {
                *peak = *height;
                *hold = PEAK_HOLD;
            } else if *hold > 0.0 {
                *hold -= elapsed;
            } else {
                *peak = (*peak - fall).max(*height);
            }
            moving |= *height > target || *peak > *height;
        }
        moving
    }
}


/// Where a background analysis is.
#[derive(Debug, Clone, PartialEq)]
pub enum AnalysisState {
    /// The thread still decodes and analyzes the file.
    Running,
    /// The analysis ended without error: the whole file is analyzed, unless
    /// it was cancelled.
    Done,
    /// The file could not be analyzed; the message says why.
    Failed(String),
}


/// What the analysis thread shares: the frames so far, and its state.
struct Shared {
    /// The frames analyzed so far; `None` until the first decoded chunk.
    spectrum: Option<Spectrum>,
    /// Where the analysis is.
    state: AnalysisState,
}


/// The analysis of a file in a thread of its own. Its frames can be read
/// while it goes on; dropping it stops the thread.
pub struct Analysis {
    /// The file analyzed.
    pub path: PathBuf,
    /// The frames and state, written by the thread, read by the display.
    shared: Arc<Mutex<Shared>>,
    /// Set when the analysis is dropped, to stop the thread.
    cancel: Arc<AtomicBool>,
}


/// Run the calling thread, and the processes it starts (ffmpeg), at the
/// lowest priority.
///
/// Why: the analysis must not take the CPU from mpv, whose sound would break
/// up on a slow device.
///
/// When: first thing in the thread of [`Analysis::start`].
///
/// How: sets the nice value of the calling thread to 19, the lowest
/// priority; the processes it starts inherit it. On Linux and Android the
/// nice value is per thread, so the rest of tmms keeps its own. A failure
/// is ignored.
fn lower_priority() {
    // SAFETY: plain system calls on the calling thread
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;

        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
    }
}


impl Analysis {
    /// Start analyzing the file at `path` in a thread of its own.
    ///
    /// Why: decoding a whole track takes seconds. The display must not wait
    /// for it, and can show the frames as they come.
    ///
    /// When: by [`crate::app::App::analyze`] for the track that starts
    /// playing, and by [`crate::app::App::analyze_ahead`] for the one that
    /// will follow it.
    ///
    /// How: spawns a thread at the lowest priority ([`lower_priority`])
    /// that runs [`analyze_file`]. After each decoded chunk, the thread
    /// brings the shared copy up to date ([`Spectrum::catch_up`]). At the
    /// end, it records the outcome as the [`AnalysisState`].
    ///
    /// # Arguments
    ///
    /// * `path` - Audio file to analyze.
    ///
    /// # Returns
    ///
    /// The analysis, [`Running`](AnalysisState::Running). Dropping it stops
    /// the thread.
    pub fn start(path: PathBuf) -> Self {
        let shared = Arc::new(Mutex::new(Shared { spectrum: None, state: AnalysisState::Running }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (thread_shared, thread_cancel, thread_path) =
            (Arc::clone(&shared), Arc::clone(&cancel), path.clone());

        std::thread::spawn(move || {
            lower_priority();
            let result = analyze_file(&thread_path, &thread_cancel, |spectrum| {
                let mut shared = thread_shared.lock().unwrap_or_else(|e| e.into_inner());

                match &mut shared.spectrum {
                    Some(copy) => copy.catch_up(spectrum),
                    None => shared.spectrum = Some(spectrum.clone()),
                }
            });
            let mut shared = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.state = match result {
                Ok(_) => AnalysisState::Done,
                Err(e) => AnalysisState::Failed(e),
            };
        });
        Analysis { path, shared, cancel }
    }


    /// Tell where the analysis is.
    ///
    /// Why: the next track is analyzed only once the current one is done,
    /// and a failure is reported to the user.
    ///
    /// When: by [`crate::app::App::analyze_ahead`], and by
    /// [`crate::app::App::update_spectrum`] to report a failure.
    ///
    /// How: copies the shared state under the lock.
    ///
    /// # Returns
    ///
    /// A copy of the current state.
    pub fn state(&self) -> AnalysisState {
        self.lock().state.clone()
    }


    /// Call `f` with the frames analyzed so far, if any.
    ///
    /// Why: the frames are shared with the thread, behind a lock. A closure
    /// holds the lock only while they are read, without copying them.
    ///
    /// When: at each frame of the analyzer, by
    /// [`crate::app::App::update_spectrum`].
    ///
    /// How: calls `f` with the lock held.
    ///
    /// # Arguments
    ///
    /// * `f` - Reads the frames; gets `None` before the first decoded chunk.
    ///
    /// # Returns
    ///
    /// What `f` returns.
    pub fn with_spectrum<R>(&self, f: impl FnOnce(Option<&Spectrum>) -> R) -> R {
        f(self.lock().spectrum.as_ref())
    }


    /// Lock the state shared with the thread.
    ///
    /// Why: a thread that panicked while holding the lock must not stop
    /// the display.
    ///
    /// When: by [`state`](Self::state) and
    /// [`with_spectrum`](Self::with_spectrum).
    ///
    /// How: takes the lock, recovering it when it is poisoned.
    ///
    /// # Returns
    ///
    /// The guard of the shared state; the lock is released when it drops.
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }
}


impl Drop for Analysis {
    /// Stop the analysis thread.
    ///
    /// Why: an analysis no longer needed, another track playing, must not
    /// keep using the CPU.
    ///
    /// When: as the [`Analysis`] is dropped, replaced by that of another
    /// track or by none.
    ///
    /// How: sets the cancel flag. The thread sees it before its next chunk
    /// and ends, killing ffmpeg if it was decoding with it.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}


/// Turns mono samples into frames of band levels, as they come.
pub struct Analyzer {
    /// Forward FFT of [`WINDOW`] samples.
    fft: Arc<dyn Fft<f32>>,
    /// Hann window: the weight of each of the [`WINDOW`] samples, 0.0 to 1.0.
    hann: Vec<f32>,
    /// FFT bin range [start, end) of each band.
    bands: Vec<(usize, usize)>,
    /// Tilt of each band, in dB (see [`band_tilts`]).
    tilts: Vec<f32>,
    /// Samples not yet consumed by a full window (mono, -1.0 to 1.0).
    pending: Vec<f32>,
    /// Samples between the starts of two frames, as in the [`Spectrum`].
    hop: usize,
    /// FFT buffer: the windowed samples, then their [`WINDOW`] bins.
    buffer: Vec<Complex<f32>>,
}


impl Analyzer {
    /// Create an analyzer for the frames of `spectrum`.
    ///
    /// Why: the FFT plan, the window and the bins of the bands depend only
    /// on the sample rate; they are computed once per track.
    ///
    /// When: by [`analyze_with_symphonia`] and [`analyze_with_ffmpeg`],
    /// right after [`Spectrum::new`].
    ///
    /// How: plans a forward FFT of [`WINDOW`] samples, computes the Hann
    /// window, then the bins ([`band_bins`]) and tilts ([`band_tilts`]) of
    /// the bands at the sample rate of `spectrum`, whose hop it takes.
    ///
    /// # Arguments
    ///
    /// * `spectrum` - The spectrum the frames will go to; only its sample
    ///   rate and hop are read.
    ///
    /// # Returns
    ///
    /// An analyzer without pending samples.
    pub fn new(spectrum: &Spectrum) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(WINDOW);
        let hann = (0..WINDOW)
            .map(|i| {
                let x = std::f32::consts::PI * 2.0 * i as f32 / WINDOW as f32;

                0.5 - 0.5 * x.cos()
            })
            .collect();

        Analyzer {
            fft,
            hann,
            bands: band_bins(spectrum.sample_rate),
            tilts: band_tilts(spectrum.sample_rate),
            pending: Vec::new(),
            hop: spectrum.hop,
            buffer: vec![Complex::default(); WINDOW],
        }
    }


    /// Analyze `samples` (mono, -1.0 to 1.0) following those given before,
    /// adding each frame completed to `spectrum`.
    ///
    /// Why: decoders hand samples in chunks of any size, while frames
    /// overlap and need a whole window each.
    ///
    /// When: after each decoded chunk, by [`analyze_with_symphonia`] and
    /// [`analyze_with_ffmpeg`].
    ///
    /// How: appends the samples to the pending ones. For each full window,
    /// starting every hop samples, applies the Hann window, runs the FFT and
    /// adds the [`levels`](Self::levels) as a frame. The samples the next
    /// windows need stay pending.
    ///
    /// # Arguments
    ///
    /// * `samples` - The next mono samples, -1.0 to 1.0.
    /// * `spectrum` - Gets the frames completed; the one given to
    ///   [`new`](Self::new).
    pub fn push(&mut self, samples: &[f32], spectrum: &mut Spectrum) {
        self.pending.extend_from_slice(samples);
        let mut start = 0;
        while start + WINDOW <= self.pending.len() {
            let window = &self.pending[start..start + WINDOW];

            for ((slot, &sample), &weight) in self.buffer.iter_mut().zip(window).zip(&self.hann) {
                *slot = Complex::new(sample * weight, 0.0);
            }
            self.fft.process(&mut self.buffer);
            spectrum.push_frame(&self.levels());
            start += self.hop;
        }
        self.pending.drain(..start.min(self.pending.len()));
    }


    /// Compute the band levels of the FFT now in `buffer`.
    ///
    /// Why: a frame keeps one level per band, not the bins of the FFT.
    ///
    /// When: by [`push`](Self::push), after each FFT.
    ///
    /// How: the energy of each band (the sum of its bins' power), in dB
    /// relative to a full-scale sine, tilted, mapped from [`FLOOR_DB`] ..
    /// [`CEILING_DB`] to 0..255.
    ///
    /// # Returns
    ///
    /// The [`BANDS`] levels, 0 to 255, lowest band first.
    fn levels(&self) -> [u8; BANDS] {
        // A full-scale sine peaks at WINDOW / 4 with a Hann window, its power
        // spread over 1.5 bins (the window's equivalent noise bandwidth)
        let full_scale = (WINDOW as f32 / 4.0).powi(2) * 1.5;
        let mut levels = [0; BANDS];

        for ((level, &(start, end)), tilt) in levels.iter_mut().zip(&self.bands).zip(&self.tilts) {
            let energy: f32 = self.buffer[start..end].iter().map(|c| c.norm_sqr()).sum();
            let db = 10.0 * (energy / full_scale).max(1e-12).log10() + tilt;

            *level = ((db - FLOOR_DB) / (CEILING_DB - FLOOR_DB) * 255.0).clamp(0.0, 255.0) as u8;
        }
        levels
    }
}


/// Compute the frequency of the edge `i` between the logarithmic bands.
///
/// Why: the bands are spread evenly over octaves, as hearing is, so the
/// lows get as many bands as the highs.
///
/// When: by [`band_bins`] and [`band_tilts`], and by the tests.
///
/// How: [`LOW_HZ`] times the ratio of the top to [`LOW_HZ`], raised to
/// `i` / [`BANDS`]. The top is [`HIGH_HZ`], or the Nyquist frequency when
/// lower.
///
/// # Arguments
///
/// * `i` - Edge, 0 (the bottom of the lowest band) to [`BANDS`] (the top of
///   the highest).
/// * `sample_rate` - Sample rate of the samples, in Hz.
///
/// # Returns
///
/// The frequency of the edge, in Hz.
fn band_edge_hz(i: usize, sample_rate: u32) -> f64 {
    let high = HIGH_HZ.min(f64::from(sample_rate) / 2.0);

    LOW_HZ * (high / LOW_HZ).powf(i as f64 / BANDS as f64)
}


/// Compute the tilt of each band, in dB: [`TILT_DB_PER_OCTAVE`] per octave
/// from [`TILT_PIVOT_HZ`] to the band's center.
///
/// Why: music has less energy in the highs; untilted, they would hardly
/// show.
///
/// When: by [`Analyzer::new`], and by the tests.
///
/// How: the center of a band is the geometric mean of its edges
/// ([`band_edge_hz`]); its tilt grows with its octaves from the pivot.
///
/// # Arguments
///
/// * `sample_rate` - Sample rate of the samples, in Hz.
///
/// # Returns
///
/// The [`BANDS`] tilts, in dB, lowest band first: negative below
/// [`TILT_PIVOT_HZ`], positive above.
fn band_tilts(sample_rate: u32) -> Vec<f32> {
    (0..BANDS)
        .map(|i| {
            let center = (band_edge_hz(i, sample_rate) * band_edge_hz(i + 1, sample_rate)).sqrt();

            (TILT_DB_PER_OCTAVE * (center / TILT_PIVOT_HZ).log2()) as f32
        })
        .collect()
}


/// Compute the FFT bin range [start, end) of each of the [`BANDS`]
/// logarithmic bands from [`LOW_HZ`] to [`HIGH_HZ`] (or the Nyquist
/// frequency).
///
/// Why: a band's energy is the sum of the power of its bins.
///
/// When: by [`Analyzer::new`], and by the tests.
///
/// How: each edge ([`band_edge_hz`]) is rounded to a bin, from 1 to
/// [`WINDOW`] / 2. Every band gets at least one bin, so that low bands,
/// narrower than a bin, still show something.
///
/// # Arguments
///
/// * `sample_rate` - Sample rate of the samples, in Hz; a bin is
///   `sample_rate` / [`WINDOW`] Hz wide.
///
/// # Returns
///
/// The [`BANDS`] bin ranges, lowest band first, each holding bins from 1 to
/// [`WINDOW`] / 2 - 1.
fn band_bins(sample_rate: u32) -> Vec<(usize, usize)> {
    let bin_hz = f64::from(sample_rate) / WINDOW as f64;
    let last_bin = WINDOW / 2;
    let edge = |i: usize| {
        ((band_edge_hz(i, sample_rate) / bin_hz).round() as usize).clamp(1, last_bin)
    };

    (0..BANDS)
        .map(|i| {
            let start = edge(i).min(last_bin - 1);

            (start, edge(i + 1).max(start + 1))
        })
        .collect()
}


/// Decode the audio file at `path` and analyze it, calling `progress` with
/// the spectrum so far after each decoded chunk, until done or `cancel` is
/// set.
///
/// Why: the analyzer needs the spectrum of the whole track, frame by frame.
///
/// When: in the thread of [`Analysis::start`], and by the tests.
///
/// How: through [`analyze_with_fallback`]. Files that symphonia cannot open
/// (Opus, WMA…) are decoded by the `ffmpeg` command instead, when it is
/// installed.
///
/// # Arguments
///
/// * `path` - Audio file to analyze.
/// * `cancel` - Stops the analysis before the next chunk once set.
/// * `progress` - Called with the spectrum so far after each decoded chunk.
///
/// # Returns
///
/// The whole spectrum; only the frames done so far when cancelled.
///
/// # Errors
///
/// Why the file could not be decoded. When neither symphonia nor ffmpeg
/// can open it, both reasons, separated by "; ".
pub fn analyze_file(
    path: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&Spectrum),
) -> Result<Spectrum, String> {
    analyze_with_fallback(path, cancel, &mut progress, "ffmpeg")
}


/// Analyze `path` with symphonia, or with the `ffmpeg` command when
/// symphonia cannot open it.
///
/// Why: the name of the ffmpeg command is a parameter, so that the tests can
/// give one that does not exist.
///
/// When: by [`analyze_file`] with "ffmpeg", and by the tests.
///
/// How: runs [`analyze_with_symphonia`]. On
/// [`Unsupported`](Failure::Unsupported), runs [`analyze_with_ffmpeg`]; on
/// [`Failed`](Failure::Failed), gives up.
///
/// # Arguments
///
/// * `path` - Audio file to analyze.
/// * `cancel` - Stops the analysis before the next chunk once set.
/// * `progress` - Called with the spectrum so far after each decoded chunk.
/// * `ffmpeg` - Name or path of the ffmpeg command.
///
/// # Returns
///
/// The whole spectrum; only the frames done so far when cancelled.
///
/// # Errors
///
/// The reason symphonia failed on the way. When symphonia cannot open the
/// file and ffmpeg fails too, both reasons, separated by "; ".
fn analyze_with_fallback(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Spectrum),
    ffmpeg: &str,
) -> Result<Spectrum, String> {
    match analyze_with_symphonia(path, cancel, progress) {
        Ok(spectrum) => Ok(spectrum),
        Err(Failure::Unsupported(e)) => analyze_with_ffmpeg(ffmpeg, path, cancel, progress)
            .map_err(|f| format!("{e}; {f}")),
        Err(Failure::Failed(e)) => Err(e),
    }
}


/// Why symphonia did not analyze a file: it cannot open it at all (another
/// decoder may), or it failed on the way.
enum Failure {
    /// Symphonia cannot open the file at all: unknown format or codec, no
    /// audio track, unknown sample rate. The message says why.
    Unsupported(String),
    /// Symphonia failed on the way: the file cannot be opened or read, or
    /// decoding fails. The message says why.
    Failed(String),
}


/// Decode `path` with symphonia and analyze it.
///
/// Why: symphonia decodes the common formats within tmms, without any
/// other program.
///
/// When: by [`analyze_with_fallback`], first.
///
/// How: probes the format, with the file extension as a hint, and takes
/// its first audio track. Each packet is decoded, its channels averaged to
/// mono and pushed to the [`Analyzer`], then `progress` is called. A
/// damaged packet is skipped; the end of the stream ends the analysis, as
/// does `cancel`.
///
/// # Arguments
///
/// * `path` - Audio file to analyze.
/// * `cancel` - Stops the analysis before the next packet once set.
/// * `progress` - Called with the spectrum so far after each packet.
///
/// # Returns
///
/// The whole spectrum; only the frames done so far when cancelled.
///
/// # Errors
///
/// [`Failure::Unsupported`] when symphonia cannot open the file at all,
/// [`Failure::Failed`] when it fails on the way.
fn analyze_with_symphonia(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Spectrum),
) -> Result<Spectrum, Failure> {
    let unsupported = |e: String| Failure::Unsupported(e);
    let file = File::open(path).map_err(|e| Failure::Failed(e.to_string()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();

    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| unsupported(e.to_string()))?;
    let mut format = probed.format;
    let track = format.tracks().iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| unsupported("no audio track".into()))?;
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate
        .ok_or_else(|| unsupported("unknown sample rate".into()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| unsupported(e.to_string()))?;

    let mut spectrum = Spectrum::new(sample_rate);
    let mut analyzer = Analyzer::new(&spectrum);
    let mut samples: Option<SampleBuffer<f32>> = None;
    let mut mono = Vec::new();
    while !cancel.load(Ordering::Relaxed) {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // The end of the stream
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(Failure::Failed(e.to_string())),
        };

        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet is skipped, as players do
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(Failure::Failed(e.to_string())),
        };
        let buffer = samples.get_or_insert_with(|| {
            SampleBuffer::new(decoded.capacity() as u64, *decoded.spec())
        });
        if buffer.capacity() < decoded.capacity() * decoded.spec().channels.count() {
            *buffer = SampleBuffer::new(decoded.capacity() as u64, *decoded.spec());
        }
        let channels = decoded.spec().channels.count().max(1);
        buffer.copy_interleaved_ref(decoded);
        mono.clear();
        mono.extend(buffer.samples().chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32));
        analyzer.push(&mono, &mut spectrum);
        progress(&spectrum);
    }
    Ok(spectrum)
}


/// Decode `path` with the `program` command (ffmpeg) to mono 32-bit float
/// samples at `FFMPEG_RATE` on its output, and analyze them as they come.
///
/// Why: ffmpeg reads the formats symphonia does not (Opus, WMA…).
///
/// When: by [`analyze_with_fallback`], when symphonia cannot open the file.
///
/// How: reads the output of ffmpeg by blocks of 16 KiB, keeps the bytes of
/// a sample split between two reads, and pushes the samples to the
/// [`Analyzer`], then calls `progress`. Once `cancel` is set, ffmpeg is
/// killed.
///
/// # Arguments
///
/// * `program` - Name or path of the ffmpeg command.
/// * `path` - Audio file to analyze.
/// * `cancel` - Stops the analysis before the next read once set.
/// * `progress` - Called with the spectrum so far after each read.
///
/// # Returns
///
/// The whole spectrum; only the frames done so far when cancelled.
///
/// # Errors
///
/// "`program` not found" when the command is not installed. Otherwise the
/// error of starting it or reading its output, or "could not decode the
/// file" when it fails without a single frame.
fn analyze_with_ffmpeg(
    program: &str,
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Spectrum),
) -> Result<Spectrum, String> {
    /// Sample rate ffmpeg converts the file to: 44 100 Hz.
    const FFMPEG_RATE: u32 = 44_100;
    let mut child = Command::new(program)
        .args(["-nostdin", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "1", "-ar", &FFMPEG_RATE.to_string(), "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{program} not found"),
            _ => format!("{program}: {e}"),
        })?;
    let mut output = child.stdout.take().ok_or("no output from ffmpeg")?;
    let mut spectrum = Spectrum::new(FFMPEG_RATE);
    let mut analyzer = Analyzer::new(&spectrum);
    let mut bytes = vec![0u8; 16 * 1024];
    // Bytes of a sample split between two reads
    let mut pending: Vec<u8> = Vec::new();
    let mut samples = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            break;
        }
        let read = match output.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = child.kill();
                return Err(format!("{program}: {e}"));
            }
        };
        pending.extend_from_slice(&bytes[..read]);
        let whole = pending.len() / 4 * 4;
        samples.clear();
        samples.extend(pending[..whole].chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        pending.drain(..whole);
        analyzer.push(&samples, &mut spectrum);
        progress(&spectrum);
    }
    let status = child.wait().map_err(|e| format!("{program}: {e}"))?;
    if !status.success() && !cancel.load(Ordering::Relaxed) && spectrum.frames() == 0 {
        return Err(format!("{program} could not decode the file"));
    }
    Ok(spectrum)
}


#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn analysis_thread_runs_at_the_lowest_priority() {
        let nice = |tid: libc::id_t| unsafe { libc::getpriority(libc::PRIO_PROCESS, tid) };
        let main_tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        let before = nice(main_tid);
        let lowered = std::thread::spawn(move || {
            lower_priority();
            nice(unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t)
        }).join().unwrap();

        assert_eq!(lowered, 19);
        assert_eq!(nice(main_tid), before, "the other threads keep theirs");
    }


    /// `seconds` of a sine at `hz` and `amplitude`, sampled at `rate`
    fn sine(hz: f32, amplitude: f32, seconds: f32, rate: u32) -> Vec<f32> {
        (0..(seconds * rate as f32) as usize)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin())
            .collect()
    }


    /// Index of the band whose bins contain `hz`
    fn band_of(hz: f64, rate: u32) -> usize {
        let bin = (hz / (f64::from(rate) / WINDOW as f64)).round() as usize;

        band_bins(rate).iter().position(|&(s, e)| (s..e).contains(&bin)).unwrap()
    }


    /// The loudest band is one whose bins hold `hz` (low bands narrower than
    /// a bin share it)
    fn assert_loudest_holds(levels: &[u8], hz: f64, rate: u32, what: &str) {
        let bin = (hz / (f64::from(rate) / WINDOW as f64)).round() as usize;
        let loudest = (0..BANDS).max_by_key(|&b| levels[b]).unwrap();
        let (start, end) = band_bins(rate)[loudest];

        assert!((start..end).contains(&bin), "{what}: loudest band {loudest} {levels:?}");
    }


    /// The spectrum of `samples` at `rate` Hz, pushed in chunks of 1000
    fn analyze(samples: &[f32], rate: u32) -> Spectrum {
        let mut spectrum = Spectrum::new(rate);
        let mut analyzer = Analyzer::new(&spectrum);

        // In uneven chunks, as decoders hand them
        for chunk in samples.chunks(1000) {
            analyzer.push(chunk, &mut spectrum);
        }
        spectrum
    }


    #[test]
    fn bands_are_ordered_and_not_empty() {
        for rate in [22_050, 44_100, 48_000] {
            let bands = band_bins(rate);

            assert_eq!(bands.len(), BANDS);
            for (i, &(start, end)) in bands.iter().enumerate() {
                assert!(start < end, "band {i} empty at {rate} Hz");
                assert!(end <= WINDOW / 2 + 1);
                if i > 0 {
                    assert!(start >= bands[i - 1].0, "band {i} goes back at {rate} Hz");
                }
            }
        }
    }


    #[test]
    fn about_thirty_frames_per_second() {
        let spectrum = analyze(&sine(1000.0, 0.5, 2.0, 44_100), 44_100);
        // The first frame needs a whole window
        let expected = (2.0 * 44_100.0 - WINDOW as f64) / spectrum.hop as f64 + 1.0;

        assert_eq!(spectrum.frames(), expected as usize);
        assert!((58..=60).contains(&spectrum.frames()));
    }


    #[test]
    fn a_sine_lights_its_own_band() {
        let rate = 44_100;

        for hz in [100.0, 1000.0, 8000.0] {
            let spectrum = analyze(&sine(hz as f32, 0.8, 1.0, rate), rate);
            let levels = spectrum.at(0.5).unwrap();

            assert_loudest_holds(levels, hz, rate, &format!("{hz} Hz"));
            // Far from the tone, close to nothing
            let far = if hz < 1000.0 { BANDS - 1 } else { 0 };
            assert!(levels[far] < 40, "{hz} Hz: band {far} at {}", levels[far]);
        }
    }


    #[test]
    fn louder_means_higher_and_silence_is_zero() {
        let rate = 44_100;
        let band = band_of(1000.0, rate);
        let quiet = analyze(&sine(1000.0, 0.05, 1.0, rate), rate).at(0.5).unwrap()[band];
        let loud = analyze(&sine(1000.0, 0.9, 1.0, rate), rate).at(0.5).unwrap()[band];

        assert!(loud > quiet + 50, "loud {loud}, quiet {quiet}");
        assert!(loud > 240, "full scale gives {loud}");
        let silence = analyze(&vec![0.0; rate as usize], rate);
        assert!(silence.at(0.5).unwrap().iter().all(|&l| l == 0));
    }


    #[test]
    fn frames_follow_the_time() {
        let rate = 44_100;
        // 1 s of silence, then 1 s of 1 kHz
        let mut samples = vec![0.0; rate as usize];

        samples.extend(sine(1000.0, 0.8, 1.0, rate));
        let spectrum = analyze(&samples, rate);
        let band = band_of(1000.0, rate);
        assert_eq!(spectrum.at(0.5).unwrap()[band], 0);
        assert!(spectrum.at(1.5).unwrap()[band] > 200);
        assert!(spectrum.at(5.0).is_none(), "beyond the end");
        assert!(spectrum.at(-1.0).is_none());
    }


    /// Decode real files of every supported format, made by ffmpeg when it
    /// is installed (skipped otherwise). The files are only read, never
    /// played.
    #[test]
    fn decodes_the_supported_formats() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("tmms-spectrum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (ext, codec) in [("mp3", "libmp3lame"), ("flac", "flac"), ("ogg", "libvorbis"),
                             ("wav", "pcm_s16le"), ("m4a", "aac")] {
            let path = dir.join(format!("tone.{ext}"));
            let made = std::process::Command::new("ffmpeg")
                .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                       "-i", "sine=frequency=1000:duration=2:sample_rate=44100",
                       "-ac", "2", "-c:a", codec])
                .arg(&path)
                .status()
                .is_ok_and(|s| s.success());

            if !made {
                eprintln!("{ext}: ffmpeg has no {codec} encoder, skipped");
                continue;
            }
            let spectrum = analyze_file(&path, &AtomicBool::new(false), |_| {})
                .unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(spectrum.frames() > 40, "{ext}: {} frames", spectrum.frames());
            let levels = spectrum.at(1.0).unwrap();
            assert_loudest_holds(levels, 1000.0, 44_100, ext);
            // A cancelled analysis stops before the first packet
            let cancelled = analyze_file(&path, &AtomicBool::new(true), |_| {}).unwrap();
            assert_eq!(cancelled.frames(), 0, "{ext}: not cancelled");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }


    /// A tone file made by ffmpeg in a directory of its own, if ffmpeg is
    /// installed. The files are only read, never played.
    fn tone_file(name: &str, seconds: u32) -> Option<PathBuf> {
        let dir = std::env::temp_dir().join(format!("tmms-spectrum-{}-{name}", std::process::id()));

        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{name}.flac"));
        let source = format!("sine=frequency=1000:duration={seconds}:sample_rate=44100");
        std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &source])
            .arg(&path)
            .status()
            .ok()
            .filter(|s| s.success())
            .map(|_| path)
    }


    #[test]
    fn background_analysis_completes() {
        let Some(path) = tone_file("background", 3) else {
            eprintln!("ffmpeg not found: skipped");
            return;
        };
        let analysis = Analysis::start(path.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);

        while analysis.state() == AnalysisState::Running {
            assert!(std::time::Instant::now() < deadline, "analysis never ended");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(analysis.state(), AnalysisState::Done);
        let frames = analysis.with_spectrum(|s| s.map(Spectrum::frames)).unwrap();
        let alone = analyze_file(&path, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(frames, alone.frames(), "the shared copy misses frames");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }


    #[test]
    fn background_analysis_failure_is_reported() {
        let analysis = Analysis::start(PathBuf::from("/nonexistent.flac"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);

        while analysis.state() == AnalysisState::Running {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(analysis.state(), AnalysisState::Failed(_)));
        assert!(analysis.with_spectrum(|s| s.is_none()));
    }


    /// Formats symphonia does not read, decoded through ffmpeg
    #[test]
    fn ffmpeg_decodes_the_other_formats() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("tmms-spectrum-{}-ffmpeg", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (ext, codec) in [("opus", "libopus"), ("wma", "wmav2")] {
            let path = dir.join(format!("tone.{ext}"));
            let made = std::process::Command::new("ffmpeg")
                .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                       "-i", "sine=frequency=1000:duration=2:sample_rate=48000",
                       "-ac", "2", "-c:a", codec])
                .arg(&path)
                .status()
                .is_ok_and(|s| s.success());

            if !made {
                eprintln!("{ext}: ffmpeg has no {codec} encoder, skipped");
                continue;
            }
            assert!(matches!(analyze_with_symphonia(&path, &AtomicBool::new(false), &mut |_| {}),
                             Err(Failure::Unsupported(_))), "{ext}: symphonia reads it");
            let spectrum = analyze_file(&path, &AtomicBool::new(false), |_| {})
                .unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(spectrum.frames() > 40, "{ext}: {} frames", spectrum.frames());
            let levels = spectrum.at(1.0).unwrap();
            assert_loudest_holds(levels, 1000.0, 44_100, ext);
            // Without ffmpeg, both reasons are reported
            let missing = analyze_with_fallback(&path, &AtomicBool::new(false), &mut |_| {},
                                                "tmms-no-such-program");
            let error = missing.unwrap_err();
            assert!(error.contains("tmms-no-such-program not found"), "{ext}: {error}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn bars_take_the_loudest_of_their_bands() {
        let bands: Vec<u8> = (0..BANDS as u8).map(|b| b * 4).collect();
        let bars = bars_from_bands(&bands, 16);

        assert_eq!(bars.len(), 16);
        // Bar i covers bands 4i..4i+4: the loudest is the last
        assert_eq!(bars[0], f32::from(bands[3]) / 255.0);
        assert_eq!(bars[15], f32::from(bands[63]) / 255.0);
        // More bars than bands: each band shows on several bars
        let wide = bars_from_bands(&bands, 200);
        assert_eq!(wide.len(), 200);
        assert_eq!(wide[199], f32::from(bands[63]) / 255.0);
        assert!(bars_from_bands(&bands, 0).is_empty());
    }


    #[test]
    fn bars_rise_at_once_and_fall_slowly_under_their_peaks() {
        let mut bars = SpectrumBars::default();

        assert!(!bars.update(&[0.8], 0.04), "nothing to fall yet");
        assert_eq!(bars.heights[0], 0.8);
        assert_eq!(bars.peaks[0], 0.8);
        // The sound stops: the bar falls by FALL per second
        assert!(bars.update(&[0.0], 0.1));
        assert!((bars.heights[0] - 0.7).abs() < 1e-6);
        // The peak holds for PEAK_HOLD, then falls too
        assert_eq!(bars.peaks[0], 0.8);
        for _ in 0..4 {
            bars.update(&[0.0], 0.1);
        }
        assert_eq!(bars.peaks[0], 0.8, "still held");
        bars.update(&[0.0], 0.1);
        bars.update(&[0.0], 0.1);
        assert!(bars.peaks[0] < 0.8);
        // Eventually all still
        for _ in 0..20 {
            bars.update(&[0.0], 0.1);
        }
        assert!(!bars.update(&[0.0], 0.1));
        assert_eq!((bars.heights[0], bars.peaks[0]), (0.0, 0.0));
    }


    /// Pink noise, whose energy falls with frequency like music's, has the
    /// same energy in every logarithmic band: lows and highs differ only by
    /// the tilt.
    #[test]
    fn pink_noise_is_flat_but_for_the_tilt() {
        let path = std::env::temp_dir().join(format!("tmms-spectrum-{}-pink.wav", std::process::id()));
        let made = std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                   "-i", "anoisesrc=color=pink:duration=4:sample_rate=44100:amplitude=0.5"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());

        if !made {
            eprintln!("ffmpeg not found: skipped");
            return;
        }
        let spectrum = analyze_file(&path, &AtomicBool::new(false), |_| {}).unwrap();
        let _ = std::fs::remove_file(&path);
        // Average level of the bands within [low, high) Hz over all frames,
        // without their tilt (in levels: 255 for CEILING_DB - FLOOR_DB)
        let tilts = band_tilts(44_100);
        let per_db = 255.0 / f64::from(CEILING_DB - FLOOR_DB);
        let untilted = |low: f64, high: f64| {
            let bands: Vec<usize> = (0..BANDS)
                .filter(|&b| band_edge_hz(b, 44_100) >= low && band_edge_hz(b + 1, 44_100) <= high)
                .collect();
            let sum: f64 = (0..spectrum.frames())
                .flat_map(|f| bands.iter().map(move |&b| (f, b)))
                .map(|(f, b)| f64::from(spectrum.levels[f * BANDS + b]) - f64::from(tilts[b]) * per_db)
                .sum();

            sum / (spectrum.frames() * bands.len()) as f64
        };
        let (lows, highs) = (untilted(100.0, 200.0), untilted(5000.0, 10_000.0));
        assert!((lows - highs).abs() < 25.0, "not flat: lows {lows:.0}, highs {highs:.0}");
    }


    #[test]
    fn a_missing_file_is_an_error() {
        let missing = analyze_file(Path::new("/nonexistent.mp3"), &AtomicBool::new(false), |_| {});

        assert!(missing.is_err());
    }
}
