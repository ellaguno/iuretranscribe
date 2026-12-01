//! Grabación de micrófono y/o audio del sistema a WAV mono 16 kHz.
//!
//! - Linux: subprocesos `pw-record` (PipeWire) o `parec` (PulseAudio); el audio
//!   del sistema se toma del *monitor* de la salida predeterminada.
//! - Windows: cpal; el audio del sistema vía loopback WASAPI del dispositivo de salida.
//! - macOS: cpal para el micrófono; el audio del sistema requiere un dispositivo virtual.

use crate::audio::TARGET_RATE;
use crate::subtitles::Segment;
use crate::transcribe::{Engine, EngineEvent, EventSink, Options as EngineOptions};
use crate::wav_sink::WavSink;
use anyhow::{anyhow, Result};
use iurefficient_connect::tr;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MIC: usize = 0;
const SYS: usize = 1;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceList {
    pub inputs: Vec<AudioDevice>,
    /// "native" | "virtual" | "unavailable"
    pub system_capture: &'static str,
    pub note: String,
    pub backend: &'static str,
}

/// Transcripción en (casi) tiempo real mientras se graba.
pub struct LiveOptions {
    pub engine: Arc<Engine>,
    pub options: EngineOptions,
    /// Segundos de audio por bloque (latencia aproximada).
    pub chunk_secs: f64,
    pub on_segment: Arc<dyn Fn(Segment) + Send + Sync>,
    /// Nombres de [micrófono, sistema]: si está, cada fuente se transcribe por separado
    /// y los segmentos llevan hablante («quién habló»).
    pub speakers: Option<[String; 2]>,
}

/// Bloque de audio para la transcripción en vivo: `source` 0 = micrófono, 1 = sistema, 2 = mezcla.
struct LiveChunk {
    source: usize,
    samples: Vec<f32>,
}

pub struct StartOptions {
    pub capture_mic: bool,
    pub mic_device: Option<String>,
    pub capture_system: bool,
    pub output_dir: PathBuf,
    pub live: Option<LiveOptions>,
    /// Nombre de la reunión: el audio se llama «<título> <fecha>.wav» en vez de «Grabación <fecha>».
    pub title: Option<String>,
}

/// Un título como parte segura de un nombre de archivo (sin `/ \ : * ? " < > |` ni controles,
/// espacios colapsados, sin puntos ni espacios en los extremos, hasta 80 caracteres). Vacío si
/// no queda nada.
pub fn file_title(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = collapsed.chars().take(80).collect();
    cut.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string()
}

/// Carpeta donde guardar la grabación: la pedida o, si no se puede crear (en Windows, p. ej.,
/// «Acceso controlado a carpetas» de Defender protege Música y Documentos y responde «no se
/// encuentra el archivo»), la de respaldo en los datos de la app. Con el respaldo, el aviso
/// para el usuario dice por qué y dónde quedó.
pub fn ensure_output_dir(wanted: &Path, fallback: Option<&Path>) -> Result<(PathBuf, Option<String>)> {
    let err = match std::fs::create_dir_all(wanted) {
        Ok(()) => return Ok((wanted.to_path_buf(), None)),
        Err(e) => e,
    };
    let Some(fb) = fallback.filter(|f| *f != wanted && !f.as_os_str().is_empty()) else {
        return Err(anyhow!(tr!("Could not create the recordings folder {}: {err}", "No se pudo crear la carpeta de grabaciones {}: {err}", wanted.display())));
    };
    match std::fs::create_dir_all(fb) {
        Ok(()) => {
            log::warn!("no se pudo crear {} ({err}); se graba en {}", wanted.display(), fb.display());
            let note = tr!(
                "Couldn't use the folder {} ({err}), so this recording is saved in {}. If Windows Security blocked it (Controlled folder access), allow IureTranscribe there or choose another recordings folder in Settings.",
                "No se pudo usar la carpeta {} ({err}); esta grabación se guarda en {}. Si lo bloqueó Seguridad de Windows (Acceso controlado a carpetas), permite IureTranscribe ahí o elige otra carpeta de grabaciones en Ajustes.",
                wanted.display(),
                fb.display()
            );
            Ok((fb.to_path_buf(), Some(note)))
        }
        Err(e2) => Err(anyhow!(tr!(
            "Could not create the recordings folder {} ({err}) nor {} ({e2}). Choose another recordings folder in Settings.",
            "No se pudo crear la carpeta de grabaciones {} ({err}) ni {} ({e2}). Elige otra carpeta de grabaciones en Ajustes.",
            wanted.display(),
            fb.display()
        ))),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingStatus {
    pub active: bool,
    pub elapsed_secs: f64,
    pub mic_level: f32,
    pub sys_level: f32,
    pub path: Option<String>,
    pub error: Option<String>,
    /// Segundos de audio pendientes de transcribir en vivo (retraso).
    pub live_pending_secs: f32,
    pub live: bool,
    /// En pausa: el audio que llega se descarta y el tiempo no corre.
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingResult {
    pub path: String,
    pub duration_secs: f64,
    /// Lo que salió mal sin perder la grabación (p. ej. disco lleno un momento).
    pub warning: Option<String>,
}

enum Msg {
    Data(usize, Vec<f32>),
    Error(usize, String),
}

struct Active {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    started: Instant,
    /// Tiempo acumulado en pausas ya terminadas, y desde cuándo dura la actual.
    paused_total: Duration,
    paused_since: Option<Instant>,
    path: PathBuf,
    sys_track: Option<PathBuf>,
    mixer: Option<JoinHandle<MixerResult>>,
    workers: Vec<JoinHandle<()>>,
    children: Arc<Mutex<Vec<std::process::Child>>>,
    live_worker: Option<JoinHandle<()>>,
    live: bool,
}

#[derive(Default)]
pub struct Recorder {
    active: Mutex<Option<Active>>,
    levels: [Arc<AtomicU32>; 2],
    last_error: Arc<Mutex<Option<String>>>,
    live_pending: Arc<AtomicU32>,
}

impl Recorder {
    pub fn start(&self, opts: StartOptions) -> Result<PathBuf> {
        let mut slot = self.active.lock().unwrap();
        if slot.is_some() {
            return Err(anyhow!(tr!("A recording is already in progress", "Ya hay una grabación en curso")));
        }
        if !opts.capture_mic && !opts.capture_system {
            return Err(anyhow!(tr!("Select at least one source: microphone or system audio", "Selecciona al menos una fuente: micrófono o audio del sistema")));
        }
        std::fs::create_dir_all(&opts.output_dir)
            .map_err(|e| anyhow!(tr!("Could not create the recordings folder {}: {e}", "No se pudo crear la carpeta de grabaciones {}: {e}", opts.output_dir.display())))?;
        let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
        let name = match opts.title.as_deref().map(file_title).filter(|t| !t.is_empty()) {
            Some(t) => format!("{t} {stamp}.wav"),
            None => tr!("Recording {stamp}.wav", "Grabación {stamp}.wav"),
        };
        let path = opts.output_dir.join(name);

        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let children = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel::<Msg>();
        *self.last_error.lock().unwrap() = None;
        for l in &self.levels {
            l.store(0, Ordering::Relaxed);
        }

        let mut workers = Vec::new();
        let mut sources = [false; 2];
        if opts.capture_mic {
            workers.push(spawn_source(MIC, opts.mic_device.clone(), tx.clone(), stop.clone(), children.clone())?);
            sources[MIC] = true;
        }
        if opts.capture_system {
            match spawn_source(SYS, None, tx.clone(), stop.clone(), children.clone()) {
                Ok(h) => {
                    workers.push(h);
                    sources[SYS] = true;
                }
                Err(e) => {
                    if !opts.capture_mic {
                        stop.store(true, Ordering::Relaxed);
                        return Err(e);
                    }
                    *self.last_error.lock().unwrap() = Some(tr!("Recording the microphone only: {e}", "Sólo se graba el micrófono: {e}"));
                }
            }
        }
        drop(tx);

        // Transcripción en vivo: el mezclador reenvía el audio mezclado a un hilo aparte.
        self.live_pending.store(0, Ordering::Relaxed);
        let split = opts.live.as_ref().map(|l| l.speakers.is_some()).unwrap_or(false) && sources[MIC] && sources[SYS];
        let (live_tx, live_worker) = match opts.live {
            Some(mut live) => {
                if !split {
                    live.speakers = None;
                }
                let (ltx, lrx) = mpsc::channel::<LiveChunk>();
                let pending = self.live_pending.clone();
                let err_slot = self.last_error.clone();
                (Some(ltx), Some(std::thread::spawn(move || live_worker(lrx, live, pending, err_slot))))
            }
            None => (None, None),
        };
        let is_live = live_worker.is_some();

        // Con las dos fuentes se guarda además el canal del sistema, para separar después
        // las voces de la bocina (identificación de hablantes).
        let sys_track = if sources[MIC] && sources[SYS] { crate::diarize::system_track(&path) } else { None };
        let mixer = {
            let path = path.clone();
            let sys_track = sys_track.clone();
            let stop = stop.clone();
            let paused = paused.clone();
            let levels = [self.levels[0].clone(), self.levels[1].clone()];
            let err_slot = self.last_error.clone();
            std::thread::spawn(move || mixer(rx, &path, sys_track.as_deref(), sources, stop, paused, levels, err_slot, live_tx, split))
        };
        *slot = Some(Active {
            stop,
            paused,
            started: Instant::now(),
            paused_total: Duration::ZERO,
            paused_since: None,
            path: path.clone(),
            sys_track,
            mixer: Some(mixer),
            workers,
            children,
            live_worker,
            live: is_live,
        });
        Ok(path)
    }

    /// Pausa o reanuda la grabación en curso. Las fuentes siguen abiertas (reanudar es
    /// inmediato); el mezclador descarta lo que llega mientras dure la pausa.
    pub fn set_paused(&self, pause: bool) -> Result<()> {
        let mut slot = self.active.lock().unwrap();
        let a = slot.as_mut().ok_or_else(|| anyhow!(tr!("No recording is in progress", "No hay ninguna grabación en curso")))?;
        match (pause, a.paused_since) {
            (true, None) => a.paused_since = Some(Instant::now()),
            (false, Some(since)) => {
                a.paused_total += since.elapsed();
                a.paused_since = None;
            }
            _ => return Ok(()),
        }
        a.paused.store(pause, Ordering::Relaxed);
        Ok(())
    }

    pub fn stop(&self) -> Result<RecordingResult> {
        let mut active = self
            .active
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!(tr!("No recording is in progress", "No hay ninguna grabación en curso")))?;
        active.stop.store(true, Ordering::Relaxed);
        for child in active.children.lock().unwrap().iter_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for w in active.workers.drain(..) {
            let _ = w.join();
        }
        let (samples, warning) = active
            .mixer
            .take()
            .map(|m| m.join().unwrap_or_else(|_| Err(anyhow!(tr!("the mixer failed", "el mezclador falló")))))
            .unwrap_or(Ok((0, None)))?;
        // El mezclador ya cerró el canal en vivo; espera a que transcriba lo pendiente.
        if let Some(w) = active.live_worker.take() {
            let _ = w.join();
        }
        self.live_pending.store(0, Ordering::Relaxed);
        for l in &self.levels {
            l.store(0, Ordering::Relaxed);
        }
        if samples < TARGET_RATE as u64 / 2 {
            let _ = std::fs::remove_file(&active.path);
            if let Some(t) = &active.sys_track {
                let _ = std::fs::remove_file(t);
            }
            let detail = self.last_error.lock().unwrap().clone().unwrap_or_default();
            return Err(anyhow!(tr!("The recording captured no audio. {detail}", "La grabación no captó audio. {detail}")));
        }
        Ok(RecordingResult { path: active.path.to_string_lossy().into_owned(), duration_secs: samples as f64 / TARGET_RATE as f64, warning })
    }

    pub fn status(&self) -> RecordingStatus {
        let active = self.active.lock().unwrap();
        let level = |i: usize| f32::from_bits(self.levels[i].load(Ordering::Relaxed));
        match active.as_ref() {
            Some(a) => RecordingStatus {
                active: true,
                elapsed_secs: a
                    .started
                    .elapsed()
                    .saturating_sub(a.paused_total + a.paused_since.map_or(Duration::ZERO, |t| t.elapsed()))
                    .as_secs_f64(),
                mic_level: level(MIC),
                sys_level: level(SYS),
                path: Some(a.path.to_string_lossy().into_owned()),
                error: self.last_error.lock().unwrap().clone(),
                live_pending_secs: self.live_pending.load(Ordering::Relaxed) as f32 / 10.0,
                live: a.live,
                paused: a.paused_since.is_some(),
            },
            None => RecordingStatus {
                active: false,
                elapsed_secs: 0.0,
                mic_level: 0.0,
                sys_level: 0.0,
                path: None,
                error: None,
                live_pending_secs: 0.0,
                live: false,
                paused: false,
            },
        }
    }
}

/// Muestras escritas y fallas de escritura sin resolver.
type MixerResult = Result<(u64, Option<String>)>;

/// Mezcla las fuentes (ya en mono 16 kHz) y escribe el WAV; con `sys_track`, también
/// el canal del sistema solo, muestra a muestra con la mezcla. Devuelve las muestras
/// escritas y, si las hubo, las fallas de escritura que no se pudieron resolver.
#[allow(clippy::too_many_arguments)]
fn mixer(
    rx: Receiver<Msg>,
    path: &Path,
    sys_track: Option<&Path>,
    sources: [bool; 2],
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    levels: [Arc<AtomicU32>; 2],
    err_slot: Arc<Mutex<Option<String>>>,
    live_tx: Option<mpsc::Sender<LiveChunk>>,
    split: bool,
) -> MixerResult {
    let mut writer = WavSink::create(path).map_err(|e| anyhow!(tr!("Could not create {}: {e}", "No se pudo crear {}: {e}", path.display())))?;
    // Si no se puede crear el canal del sistema se graba igual: sólo se pierde separar voces.
    let mut sys_writer = sys_track.and_then(|p| {
        WavSink::create(p).map_err(|e| log::warn!("no se pudo crear el canal del sistema {}: {e}", p.display())).ok()
    });
    // Aviso de escritura fallida que se muestra mientras dure el problema.
    let mut write_err: Option<String> = None;
    let mut queues: [VecDeque<f32>; 2] = [VecDeque::new(), VecDeque::new()];
    let mut alive = sources;
    let to_i16 = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
    let stall_limit = TARGET_RATE as usize * 2; // 2 s sin datos de la otra fuente → no esperar más
    // Audio para la transcripción en vivo: mezcla (índice 2) o por fuente (0 y 1).
    let mut live_bufs: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // Igual que `put!`, pero conociendo cada fuente (para «quién habló»).
    macro_rules! put_pair {
        ($a:expr, $b:expr) => {{
            let a: f32 = $a;
            let b: f32 = $b;
            writer.push(to_i16(a + b));
            if let Some(w) = sys_writer.as_mut() {
                w.push(to_i16(b));
            }
            if live_tx.is_some() {
                if split {
                    live_bufs[MIC].push(a);
                    live_bufs[SYS].push(b);
                } else {
                    live_bufs[2].push(a + b);
                }
            }
        }};
    }
    macro_rules! put_one {
        ($i:expr, $s:expr) => {{
            let v: f32 = $s;
            writer.push(to_i16(v));
            if let Some(w) = sys_writer.as_mut() {
                w.push(if $i == SYS { to_i16(v) } else { 0 });
            }
            if live_tx.is_some() {
                if split {
                    live_bufs[$i].push(v);
                } else {
                    live_bufs[2].push(v);
                }
            }
        }};
    }

    loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(Msg::Data(i, _)) if paused.load(Ordering::Relaxed) => {
                levels[i].store(0, Ordering::Relaxed);
                // Lo que quede en cola (una fracción de segundo esperando a la otra fuente)
                // se tira para que las dos reanuden alineadas.
                for q in queues.iter_mut() {
                    q.clear();
                }
            }
            Ok(Msg::Data(i, data)) => {
                let rms = (data.iter().map(|s| s * s).sum::<f32>() / data.len().max(1) as f32).sqrt();
                levels[i].store((rms * 6.0).min(1.0).to_bits(), Ordering::Relaxed);
                queues[i].extend(data);
            }
            Ok(Msg::Error(i, e)) => {
                alive[i] = false;
                levels[i].store(0, Ordering::Relaxed);
                let msg = if i == MIC {
                    tr!("Microphone capture failed: {e}", "Falló la captura de micrófono: {e}")
                } else {
                    tr!("System audio capture failed: {e}", "Falló la captura de audio del sistema: {e}")
                };
                *err_slot.lock().unwrap() = Some(msg);
            }
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if alive[MIC] && alive[SYS] {
            let n = queues[MIC].len().min(queues[SYS].len());
            for _ in 0..n {
                put_pair!(queues[MIC].pop_front().unwrap_or(0.0), queues[SYS].pop_front().unwrap_or(0.0));
            }
            // Si una fuente se estanca (p. ej. loopback sin reproducción), no retener la otra.
            for i in [MIC, SYS] {
                let other = 1 - i;
                if queues[other].is_empty() && queues[i].len() > stall_limit {
                    while let Some(s) = queues[i].pop_front() {
                        put_one!(i, s);
                    }
                }
            }
        } else {
            for i in [MIC, SYS] {
                while let Some(s) = queues[i].pop_front() {
                    put_one!(i, s);
                }
            }
        }
        if let Some(tx) = live_tx.as_ref() {
            for (i, b) in live_bufs.iter_mut().enumerate() {
                if !b.is_empty() {
                    let _ = tx.send(LiveChunk { source: i, samples: std::mem::take(b) });
                }
            }
        }
        let res = writer.flush();
        let res = res.and(sys_writer.as_mut().map_or(Ok(()), WavSink::flush));
        match res {
            Err(e) if write_err.is_none() => {
                log::error!("no se pudo escribir la grabación {}: {e}", path.display());
                let msg = tr!(
                    "Could not write the recording ({e}). Is the disk full? The audio is kept in memory (up to 1 hour) and will be saved as soon as there is space.",
                    "No se pudo escribir la grabación ({e}). ¿Se llenó el disco? El audio se conserva en memoria (hasta 1 hora) y se guardará en cuanto haya espacio."
                );
                *err_slot.lock().unwrap() = Some(msg.clone());
                write_err = Some(msg);
            }
            Ok(()) => {
                if let Some(msg) = write_err.take() {
                    log::info!("se recuperó la escritura de la grabación {}", path.display());
                    let mut slot = err_slot.lock().unwrap();
                    if slot.as_deref() == Some(msg.as_str()) {
                        *slot = None;
                    }
                }
            }
            Err(_) => {}
        }
    }
    // Vacía lo que quede, mezclando con silencio.
    let n = queues[MIC].len().max(queues[SYS].len());
    for _ in 0..n {
        put_pair!(queues[MIC].pop_front().unwrap_or(0.0), queues[SYS].pop_front().unwrap_or(0.0));
    }
    if let Some(tx) = live_tx.as_ref() {
        for (i, b) in live_bufs.iter_mut().enumerate() {
            if !b.is_empty() {
                let _ = tx.send(LiveChunk { source: i, samples: std::mem::take(b) });
            }
        }
    }
    drop(live_tx); // cierra el canal: el hilo en vivo transcribe lo pendiente y termina
    let mut problems = Vec::new();
    if let Some(w) = sys_writer {
        // El canal del sistema sólo sirve para separar voces: si falla, no se rescata aparte.
        if let (_, Err(e)) = w.finish(None) {
            log::warn!("no se pudo cerrar el canal del sistema: {e}");
        }
    }
    let dropped = writer.dropped_secs();
    let (samples, finished) = writer.finish(Some(path));
    if let Err(e) = finished {
        log::error!("no se pudo cerrar la grabación {}: {e}", path.display());
        problems.push(e);
    }
    if dropped > 0.0 {
        problems.push(tr!(
            "{:.0} s of audio were lost because the disk stayed full for more than an hour.",
            "Se perdieron {:.0} s de audio porque el disco siguió lleno más de una hora.",
            dropped
        ));
    }
    Ok((samples, (!problems.is_empty()).then(|| problems.join(" "))))
}

// ---------------------------------------------------------------------------
// Transcripción en vivo
// ---------------------------------------------------------------------------

/// Busca, dentro de los últimos `window` muestras de `buf[..limit]`, el punto de menor
/// energía (ventana de 100 ms) para cortar el bloque sin partir una palabra.
fn find_cut(buf: &[f32], limit: usize, window: usize) -> usize {
    let win = TARGET_RATE as usize / 10;
    let start = limit.saturating_sub(window).max(win);
    let mut best = limit;
    let mut best_e = f32::MAX;
    let mut i = start;
    while i + win <= limit {
        let e: f32 = buf[i..i + win].iter().map(|s| s * s).sum();
        if e < best_e {
            best_e = e;
            best = i + win / 2;
        }
        i += win / 2;
    }
    best
}

fn rms(buf: &[f32]) -> f32 {
    (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
}

/// Estado de transcripción en vivo de una fuente (o de la mezcla).
struct LiveStream {
    buf: Vec<f32>,
    offset: u64,
    prompt: String,
    speaker: Option<String>,
}

/// Recibe el audio (mezclado o por fuente), lo corta en bloques y los transcribe conforme llegan.
fn live_worker(rx: Receiver<LiveChunk>, live: LiveOptions, pending: Arc<AtomicU32>, err_slot: Arc<Mutex<Option<String>>>) {
    let rate = TARGET_RATE as usize;
    let chunk = (live.chunk_secs.max(3.0) * rate as f64) as usize;
    let names = live.speakers.clone();
    let mut streams: Vec<LiveStream> = (0..3)
        .map(|i| LiveStream {
            buf: Vec::new(),
            offset: 0,
            prompt: String::new(),
            speaker: names.as_ref().and_then(|n| n.get(i).cloned()).filter(|n| !n.trim().is_empty()),
        })
        .collect();
    let mut opts = live.options.clone();
    // Con la GPU haciendo el trabajo pesado, más hilos sólo añaden calor y compiten con
    // la videollamada; en vivo se limitan (cada bloque, y hasta dos fuentes, cada pocos s).
    let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
    opts.threads = match opts.threads {
        0 => LIVE_MAX_THREADS.min(cores),
        n => n.min(LIVE_MAX_THREADS),
    };
    log::info!(
        "en vivo: bloques de {:.0} s, {} hilos, {}",
        live.chunk_secs,
        opts.threads,
        if names.is_some() { "micrófono y sistema por separado" } else { "mezcla" }
    );
    let user_prompt = opts.initial_prompt.take().filter(|p| !p.trim().is_empty());
    let sink: EventSink = Arc::new(|_: EngineEvent| {});
    let cancel = Arc::new(AtomicBool::new(false));

    // Devuelve los segundos que tardó en transcribir el bloque (None si era silencio).
    let mut process = |st: &mut LiveStream, piece: Vec<f32>| -> Option<f64> {
        let offset_ms = (st.offset * 1000 / rate as u64) as i64;
        st.offset += piece.len() as u64;
        if rms(&piece) < 0.002 {
            return None; // silencio: evita alucinaciones
        }
        let t0 = Instant::now();
        // Prompt = el del usuario (vocabulario, nombres) + el final del bloque anterior.
        opts.initial_prompt = match (user_prompt.as_deref(), st.prompt.is_empty()) {
            (Some(u), false) => Some(format!("{u} {}", st.prompt)),
            (Some(u), true) => Some(u.to_string()),
            (None, false) => Some(st.prompt.clone()),
            (None, true) => None,
        };
        match live.engine.transcribe_pcm(sink.clone(), &opts, &piece, cancel.clone(), true) {
            Ok(out) => {
                let mut text = String::new();
                for seg in out.segments {
                    text.push(' ');
                    text.push_str(&seg.text);
                    (live.on_segment)(Segment { start_ms: seg.start_ms + offset_ms, end_ms: seg.end_ms + offset_ms, text: seg.text, speaker: st.speaker.clone() });
                }
                // El texto anterior sólo da continuidad; si trae un bucle, se lo pasaría
                // al siguiente bloque ("sí, sí, sí…" en cadena), así que se descarta.
                let text = text.trim();
                st.prompt = if text.is_empty() || text.contains('…') {
                    String::new()
                } else {
                    text.chars().rev().take(160).collect::<Vec<_>>().into_iter().rev().collect()
                };
            }
            Err(e) => {
                log::warn!("transcripción en vivo: {e:#}");
                *err_slot.lock().unwrap() = Some(tr!("Live transcription: {e}", "Transcripción en vivo: {e}"));
            }
        }
        Some(t0.elapsed().as_secs_f64())
    };
    let pending_of = |streams: &[LiveStream]| (streams.iter().map(|s| s.buf.len()).max().unwrap_or(0) * 10 / rate) as u32;

    let mut stats = LiveStats::new();
    let mut total = LiveStats::new();

    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => streams[c.source.min(2)].buf.extend(c.samples),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        pending.store(pending_of(&streams), Ordering::Relaxed);
        for st in streams.iter_mut() {
            while st.buf.len() >= chunk {
                let cut = find_cut(&st.buf, chunk, rate * 2);
                let piece: Vec<f32> = st.buf.drain(..cut).collect();
                let secs = piece.len() as f64 / rate as f64;
                let busy = process(st, piece);
                stats.add(secs, busy);
                total.add(secs, busy);
            }
        }
        let pend = pending_of(&streams);
        pending.store(pend, Ordering::Relaxed);
        if stats.since.elapsed() >= LIVE_LOG_EVERY {
            stats.log("último minuto", pend as f64 / 10.0);
            stats = LiveStats::new();
        }
    }
    for st in streams.iter_mut() {
        if st.buf.len() >= rate {
            let piece = std::mem::take(&mut st.buf);
            let secs = piece.len() as f64 / rate as f64;
            let busy = process(st, piece);
            total.add(secs, busy);
        }
    }
    total.log("grabación completa", 0.0);
    pending.store(0, Ordering::Relaxed);
}

const LIVE_MAX_THREADS: u32 = 4;
const LIVE_LOG_EVERY: Duration = Duration::from_secs(60);

/// Cuánto le cuesta a la transcripción en vivo seguir el ritmo, para el registro:
/// si una grabación larga pone lento el equipo, esto dice si fue la app.
struct LiveStats {
    since: Instant,
    chunks: u32,
    silent: u32,
    audio_secs: f64,
    busy_secs: f64,
    /// Peor bloque: segundos de proceso por segundo de audio.
    worst_ratio: f64,
}

impl LiveStats {
    fn new() -> Self {
        Self { since: Instant::now(), chunks: 0, silent: 0, audio_secs: 0.0, busy_secs: 0.0, worst_ratio: 0.0 }
    }

    fn add(&mut self, audio_secs: f64, busy: Option<f64>) {
        self.chunks += 1;
        self.audio_secs += audio_secs;
        match busy {
            Some(b) => {
                self.busy_secs += b;
                self.worst_ratio = self.worst_ratio.max(b / audio_secs.max(0.1));
            }
            None => self.silent += 1,
        }
    }

    fn log(&self, what: &str, pending_secs: f64) {
        if self.chunks == 0 {
            return;
        }
        let rss = process_rss_mb().map(|m| format!(", memoria {m} MB")).unwrap_or_default();
        let msg = format!(
            "en vivo ({what}): {} bloques ({} en silencio), {:.0} s de audio en {:.1} s de proceso, peor bloque {:.2}× tiempo real, pendiente {:.0} s{rss}",
            self.chunks, self.silent, self.audio_secs, self.busy_secs, self.worst_ratio, pending_secs
        );
        // Atrasada: lo pendiente crece o algún bloque tardó más que su propio audio.
        if pending_secs > 30.0 || self.worst_ratio > 1.0 {
            log::warn!("{msg} — la transcripción en vivo va atrasada");
        } else {
            log::info!("{msg}");
        }
    }
}

/// Memoria residente del proceso en MB (sólo Linux; en otros sistemas no se registra).
fn process_rss_mb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let kb: u64 = status.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()?;
        return Some(kb / 1024);
    }
    #[allow(unreachable_code)]
    None
}

// ---------------------------------------------------------------------------
// Linux: PipeWire / PulseAudio por subproceso
// ---------------------------------------------------------------------------
#[cfg(target_os = "linux")]
fn command_exists(name: &str) -> bool {
    crate::audio::hidden_command(name)
        .arg("--help")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

#[cfg(target_os = "linux")]
pub fn list_devices() -> DeviceList {
    let available = command_exists("pw-record") || command_exists("parec");
    DeviceList {
        inputs: vec![AudioDevice { id: "default".into(), name: tr!("System default microphone", "Micrófono predeterminado del sistema"), is_default: true }],
        system_capture: if available { "native" } else { "unavailable" },
        note: if available {
            tr!(
                "The microphone and output are chosen in the system sound settings. System audio is taken from the monitor of the default output.",
                "El micrófono y la salida se eligen en la configuración de sonido del sistema. El audio del sistema se toma del monitor de la salida predeterminada."
            )
        } else {
            tr!("PipeWire (pw-record) or PulseAudio (parec) is required to record.", "Se requiere PipeWire (pw-record) o PulseAudio (parec) para grabar.")
        },
        backend: "PipeWire/PulseAudio",
    }
}

#[cfg(target_os = "linux")]
fn spawn_source(
    idx: usize,
    _device: Option<String>,
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<std::process::Child>>>,
) -> Result<JoinHandle<()>> {
    use std::io::Read;
    use std::process::Stdio;
    let mut cmd = if command_exists("pw-record") {
        let mut c = crate::audio::hidden_command("pw-record");
        c.args(["--format=f32", "--rate=16000", "--channels=1", "--latency=50ms"]);
        if idx == SYS {
            c.args(["-P", "{ stream.capture.sink=true }"]);
        }
        c.arg("-");
        c
    } else if command_exists("parec") {
        let mut c = crate::audio::hidden_command("parec");
        c.args(["--raw", "--format=float32le", "--rate=16000", "--channels=1"]);
        c.arg(if idx == SYS { "--device=@DEFAULT_MONITOR@" } else { "--device=@DEFAULT_SOURCE@" });
        c
    } else {
        return Err(anyhow!(tr!("PipeWire (pw-record) or PulseAudio (parec) is required to record", "Se requiere PipeWire (pw-record) o PulseAudio (parec) para grabar")));
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!(tr!("Could not start capturing: {e}", "No se pudo iniciar la captura: {e}")))?;
    let mut stdout = child.stdout.take().ok_or_else(|| anyhow!(tr!("no stdout", "sin stdout")))?;
    let mut stderr = child.stderr.take();
    children.lock().unwrap().push(child);

    Ok(std::thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let usable = pending.len() / 4 * 4;
                    let samples: Vec<f32> = pending[..usable].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                    pending.drain(..usable);
                    if !samples.is_empty() && tx.send(Msg::Data(idx, samples)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if !stop.load(Ordering::Relaxed) {
            let mut msg = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = e.read_to_string(&mut msg);
            }
            let msg = msg.trim();
            let _ = tx.send(Msg::Error(idx, if msg.is_empty() { tr!("the capture process ended", "el proceso de captura terminó") } else { msg.to_string() }));
        }
    }))
}

// ---------------------------------------------------------------------------
// Windows / macOS: cpal
// ---------------------------------------------------------------------------
#[cfg(not(target_os = "linux"))]
pub fn list_devices() -> DeviceList {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok()).map(|id| id.to_string());
    let mut inputs = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for d in devices {
            let Ok(id) = d.id() else { continue };
            let id = id.to_string();
            let name = d.description().map(|desc| desc.name().to_string()).unwrap_or_else(|_| id.clone());
            inputs.push(AudioDevice { is_default: default_id.as_deref() == Some(id.as_str()), id, name });
        }
    }
    inputs.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    #[cfg(target_os = "windows")]
    let (system_capture, note) = ("native", tr!("System audio is captured from the default output (WASAPI loopback).", "El audio del sistema se captura de la salida predeterminada (loopback WASAPI)."));
    #[cfg(not(target_os = "windows"))]
    let (system_capture, note) = (
        "virtual",
        tr!(
            "macOS does not allow capturing the output directly. Install a virtual device (e.g. BlackHole), create a multi-output device in Audio MIDI Setup and choose BlackHole as the microphone to record the speakers.",
            "macOS no permite capturar la salida directamente. Instala un dispositivo virtual (p. ej. BlackHole), crea un dispositivo de salida múltiple en Configuración de audio MIDI y elige BlackHole como micrófono para grabar la bocina."
        ),
    );
    DeviceList { inputs, system_capture, note, backend: "cpal" }
}

#[cfg(not(target_os = "linux"))]
fn spawn_source(
    idx: usize,
    device_id: Option<String>,
    tx: Sender<Msg>,
    stop: Arc<AtomicBool>,
    _children: Arc<Mutex<Vec<std::process::Child>>>,
) -> Result<JoinHandle<()>> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = if idx == SYS {
        #[cfg(target_os = "windows")]
        {
            host.default_output_device().ok_or_else(|| anyhow!(tr!("There is no output device to capture", "No hay dispositivo de salida para capturar")))?
        }
        #[cfg(not(target_os = "windows"))]
        {
            return Err(anyhow!(tr!("On macOS system audio requires a virtual device such as BlackHole (choose it as the microphone)", "En macOS el audio del sistema requiere un dispositivo virtual como BlackHole (elígelo como micrófono)")));
        }
    } else {
        let chosen = device_id.filter(|id| id != "default").and_then(|id| {
            host.input_devices().ok()?.find(|d| d.id().map(|x| x.to_string() == id).unwrap_or(false))
        });
        chosen.or_else(|| host.default_input_device()).ok_or_else(|| anyhow!(tr!("No microphone available", "No hay micrófono disponible")))?
    };
    // Loopback WASAPI: el dispositivo de salida no tiene «configuración de entrada»
    // (cpal responde «Device does not support input»); se captura con su formato de
    // mezcla, y cpal activa el loopback al abrir un flujo de entrada sobre él.
    let supported = if idx == SYS {
        device.default_output_config().map_err(|e| anyhow!(tr!("The output does not support capture (loopback): {e}", "La salida no admite captura (loopback): {e}")))?
    } else {
        device.default_input_config().map_err(|e| anyhow!(tr!("The microphone does not support capture: {e}", "El micrófono no admite captura: {e}")))?
    };
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let channels = config.channels.max(1) as usize;
    let rate = config.sample_rate;
    let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();

    let handle = std::thread::spawn(move || {
        let mut rs = crate::audio::StreamResampler::new(rate, TARGET_RATE);
        let err_tx = tx.clone();
        let err_cb = move |e: cpal::Error| {
            let _ = err_tx.send(Msg::Error(idx, e.to_string()));
        };
        macro_rules! build {
            ($t:ty, $conv:expr) => {
                device.build_input_stream::<$t, _, _>(
                    config.clone(),
                    move |data: &[$t], _| {
                        let mono: Vec<f32> = data
                            .chunks_exact(channels)
                            .map(|f| f.iter().map(|&s| $conv(s)).sum::<f32>() / channels as f32)
                            .collect();
                        let mut out = Vec::with_capacity(mono.len());
                        rs.process(&mono, &mut out);
                        if !out.is_empty() {
                            let _ = tx.send(Msg::Data(idx, out));
                        }
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| anyhow!(tr!("Could not open the device: {e}", "No se pudo abrir el dispositivo: {e}")))
            };
        }
        let stream = match sample_format {
            cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
            cpal::SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32768.0),
            cpal::SampleFormat::U16 => build!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0),
            cpal::SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2_147_483_648.0),
            other => Err(anyhow!(tr!("Unsupported sample format: {other:?}", "Formato de muestra no soportado: {other:?}"))),
        };
        match stream.and_then(|s| s.play().map(|_| s).map_err(|e| anyhow!(tr!("Could not start capturing: {e}", "No se pudo iniciar la captura: {e}")))) {
            Ok(stream) => {
                let _ = ready_tx.send(Ok(()));
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                drop(stream);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
    });
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(handle),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(anyhow!(tr!("The audio device did not respond", "El dispositivo de audio no respondió"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El audio se llama como la reunión, sin caracteres que rompan un nombre de archivo.
    #[test]
    fn file_title_is_a_safe_name() {
        assert_eq!(file_title("  Junta / Altamira: 2026?  "), "Junta Altamira 2026");
        assert_eq!(file_title("..."), "");
        assert_eq!(file_title(&"x".repeat(300)).chars().count(), 80);
        assert_eq!(file_title("a\u{0}b\nc"), "a b c");
    }

    /// Regresión (IureDesk en Windows): si la carpeta de grabaciones no se puede crear, se graba
    /// en la de respaldo con un aviso, en vez de fallar.
    #[test]
    fn unusable_recordings_folder_falls_back() {
        let tmp = std::env::temp_dir().join(format!("iuretranscribe-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Un archivo donde debería ir una carpeta: create_dir_all falla en todos los sistemas.
        let blocker = tmp.join("Music");
        std::fs::write(&blocker, b"x").unwrap();
        let wanted = blocker.join("IureTranscribe");
        let fallback = tmp.join("data").join("recordings");

        let (dir, note) = ensure_output_dir(&wanted, Some(&fallback)).unwrap();
        assert_eq!(dir, fallback);
        assert!(dir.is_dir());
        assert!(note.unwrap().contains(&fallback.display().to_string()));

        let ok = tmp.join("ok");
        assert_eq!(ensure_output_dir(&ok, Some(&fallback)).unwrap(), (ok.clone(), None));
        assert!(ensure_output_dir(&wanted, None).is_err());
        assert!(ensure_output_dir(&wanted, Some(&blocker.join("x"))).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
    /// Alimenta el hilo en vivo con un archivo de voz y comprueba que emite segmentos
    /// ordenados. Requiere IURE_TEST_MODEL e IURE_TEST_AUDIO.
    #[test]
    fn live_worker_emits_segments() {
        let (Ok(model), Ok(audio)) = (std::env::var("IURE_TEST_MODEL"), std::env::var("IURE_TEST_AUDIO")) else { return };
        let samples = crate::audio::decode_to_pcm16k(Path::new(&audio)).expect("decode");
        let got: Arc<Mutex<Vec<Segment>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_got = got.clone();
        let live = LiveOptions {
            engine: Arc::new(Engine::default()),
            options: EngineOptions {
                job_id: "live".into(),
                input: PathBuf::new(),
                model_path: PathBuf::from(model),
                language: "es".into(),
                translate: false,
                use_gpu: false,
                threads: 0,
                beam_size: 1,
                initial_prompt: None,
            },
            chunk_secs: 6.0,
            on_segment: Arc::new(move |s| sink_got.lock().unwrap().push(s)),
            speakers: None,
        };
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicU32::new(0));
        let errs = Arc::new(Mutex::new(None));
        let errs2 = errs.clone();
        let h = std::thread::spawn(move || live_worker(rx, live, pending, errs));
        for chunk in samples.chunks(TARGET_RATE as usize / 4) {
            tx.send(LiveChunk { source: 2, samples: chunk.to_vec() }).unwrap();
        }
        drop(tx);
        h.join().unwrap();
        eprintln!("error en vivo: {:?}", errs2.lock().unwrap());
        let segs = got.lock().unwrap();
        let text: String = segs.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
        eprintln!("segmentos en vivo: {} → {text}", segs.len());
        assert!(segs.len() >= 2, "pocos segmentos: {}", segs.len());
        assert!(segs.windows(2).all(|w| w[1].start_ms >= w[0].start_ms), "segmentos desordenados");
        assert!(segs.last().unwrap().start_ms > 5_000, "los offsets no avanzan");
        assert!(text.to_lowercase().contains("horas"), "texto inesperado: {text}");
    }

    /// Graba 2 s del micrófono y del sistema. Se omite salvo que IURE_TEST_RECORD=1.
    #[test]
    fn record_two_seconds() {
        if std::env::var("IURE_TEST_RECORD").as_deref() != Ok("1") {
            return;
        }
        let dir = std::env::temp_dir().join("iure-rec-test");
        let rec = Recorder::default();
        let path = rec
            .start(StartOptions {
                capture_mic: std::env::var("IURE_TEST_RECORD_MIC").as_deref() != Ok("0"),
                mic_device: None,
                capture_system: std::env::var("IURE_TEST_RECORD_SYS").as_deref() != Ok("0"),
                output_dir: dir,
                live: None,
                title: None,
            })
            .expect("start");
        let secs: f64 = std::env::var("IURE_TEST_RECORD_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(2.0);
        std::thread::sleep(Duration::from_secs_f64(secs + 0.2));
        let st = rec.status();
        assert!(st.active && st.elapsed_secs > secs);
        let res = rec.stop().expect("stop");
        eprintln!("grabado {} ({:.2}s)", res.path, res.duration_secs);
        assert!(res.duration_secs > secs - 0.5 && res.duration_secs < secs + 2.0, "duración {}", res.duration_secs);
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, TARGET_RATE);
        if std::env::var("IURE_TEST_KEEP").is_err() {
            let _ = std::fs::remove_file(path);
        }
    }
}
