mod audio;
mod diarize;
mod gpu;
mod inbox;
mod llm;
mod mcp;
mod models;
mod recorder;
mod settings;
pub mod store;
mod subtitles;
mod transcribe;
mod vocab;
mod wav_sink;

use iurefficient_connect::{agents, api, lang, rest::{Login, Session, SessionExport}, secrets, tr, webdav::{self, WebDav}, Account};
use models::{Downloads, ModelInfo};
use recorder::Recorder;
use serde::{Deserialize, Serialize};
use settings::Settings;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use subtitles::Segment;
use tauri::{AppHandle, Emitter, Manager, State};
use transcribe::EngineEvent;
use transcribe::Engine;

pub struct AppState {
    settings_path: PathBuf,
    jobs_path: PathBuf,
    models_dir: PathBuf,
    /// Carpeta de modelos incluidos en el instalador (recursos), si existe.
    bundled_models_dir: Option<PathBuf>,
    recordings_default: PathBuf,
    /// Dónde grabar si la carpeta de grabaciones no se puede crear.
    recordings_fallback: PathBuf,
    recorder: Arc<Recorder>,
    settings: Arc<Mutex<Settings>>,
    downloads: Arc<Downloads>,
    engine: Arc<Engine>,
    jobs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Sesiones REST de Iurefficient por cuenta (`host|correo`), restauradas del llavero
    /// al primer uso: la de Ajustes y las de las instancias de trabajos anteriores.
    iure_sessions: tokio::sync::Mutex<HashMap<String, Arc<Session>>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemInfo {
    backend: &'static str,
    cpu_threads: usize,
    platform: &'static str,
    models_dir: String,
    settings_path: String,
    ffmpeg_available: bool,
    recordings_dir: String,
    version: &'static str,
    /// Identificador de plataforma y variante para el actualizador (p. ej. `linux-x86_64-cuda`).
    update_target: String,
    /// Instalada desde Microsoft Store: la actualiza la Store (sin actualizador ni avisos).
    from_store: bool,
    log_path: Option<String>,
    supported_extensions: &'static [&'static str],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileProbe {
    path: String,
    name: String,
    size_bytes: u64,
    duration_secs: Option<f64>,
    supported: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscribeRequest {
    job_id: String,
    path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutputFile {
    format: String,
    path: String,
}

/// También es la forma del resultado en el buzón de trabajos (`inbox`): se lee de un
/// archivo hostil, por eso todo tiene valor por omisión.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TranscriptResult {
    job_id: String,
    segments: Vec<Segment>,
    text: String,
    audio_secs: f64,
    elapsed_secs: f64,
    outputs: Vec<OutputFile>,
    output_dir: String,
    base_name: String,
    detected_language: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentRequest {
    /// "summary" | "minutes"
    kind: String,
    text: String,
    output_dir: String,
    base_name: String,
    /// Datos aportados por el usuario (participantes, fecha, lugar…).
    #[serde(default)]
    context: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentResult {
    kind: String,
    content: String,
    path: String,
}

fn ffmpeg_available() -> bool {
    audio::hidden_command("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[tauri::command]
fn system_info(state: State<'_, AppState>) -> SystemInfo {
    SystemInfo {
        backend: transcribe::backend_name(),
        cpu_threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        platform: std::env::consts::OS,
        models_dir: state.models_dir.to_string_lossy().into_owned(),
        settings_path: state.settings_path.to_string_lossy().into_owned(),
        ffmpeg_available: ffmpeg_available(),
        recordings_dir: recordings_dir(&state).to_string_lossy().into_owned(),
        version: env!("CARGO_PKG_VERSION"),
        update_target: update_target(),
        from_store: store::from_store(),
        log_path: LOG_PATH.get().and_then(|p| p.as_ref()).map(|p| p.to_string_lossy().into_owned()),
        supported_extensions: audio::SUPPORTED_EXTENSIONS,
    }
}

/// `os-arch[-variante]`: las variantes con GPU se actualizan sólo con su propio instalador.
fn update_target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let variant = match transcribe::backend_name() {
        "CUDA" => "-cuda",
        "Vulkan" => "-vulkan",
        _ => "",
    };
    format!("{os}-{}{variant}", std::env::consts::ARCH)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateNotice {
    version: String,
    url: String,
}

/// Aviso de versión nueva en GitHub (sin instalar): funciona para cualquier instalador.
#[tauri::command]
async fn check_update_notice() -> Result<Option<UpdateNotice>, String> {
    // La Store no permite avisar de versiones fuera de ella: la actualiza la propia Store.
    if store::from_store() {
        return Ok(None);
    }
    let r = iurefficient_connect::releases::consultar("ellaguno/iuretranscribe", env!("CARGO_PKG_VERSION"), &iure_user_agent())
        .await
        .map_err(|e| format!("{e:#}"))?;
    Ok(r.map(|r| UpdateNotice { version: r.version, url: r.url }))
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Settings {
    let mut s = state.settings.lock().unwrap().clone();
    if s.iure_app_password.is_empty() {
        if let Ok(acc) = Account::new(&s.iure_domain, &s.iure_email) {
            if let Ok(Some(p)) = secrets::leer(&acc, secrets::Kind::WebDav) {
                s.iure_app_password = p;
            }
        }
    }
    s
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, settings: Settings) -> Result<(), String> {
    let mut to_disk = settings.clone();
    // La contraseña WebDAV va al llavero del sistema (compartido con IureDav); en el
    // archivo sólo queda si el llavero no está disponible.
    if let Ok(acc) = Account::new(&settings.iure_domain, &settings.iure_email) {
        if settings.iure_app_password.trim().is_empty() {
            // Campo vaciado por el usuario: se elimina también del llavero.
            let _ = secrets::borrar(&acc, secrets::Kind::WebDav);
        } else if secrets::guardar(&acc, secrets::Kind::WebDav, settings.iure_app_password.trim()).is_ok() {
            to_disk.iure_app_password.clear();
        }
    }
    to_disk.save(&state.settings_path).map_err(|e| e.to_string())?;
    lang::set(lang::resolve(&settings.ui_language));
    *state.settings.lock().unwrap() = settings;
    Ok(())
}

/// Idioma efectivo de la interfaz ("en" / "es"), ya resuelto el automático.
#[tauri::command]
fn ui_language() -> &'static str {
    lang::current().code()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DefaultPrompts {
    summary: &'static str,
    minutes: &'static str,
}

/// Instrucciones predeterminadas de resumen y minuta en el idioma actual.
#[tauri::command]
fn default_prompts() -> DefaultPrompts {
    DefaultPrompts { summary: settings::default_summary_prompt(), minutes: settings::default_minutes_prompt() }
}

#[tauri::command]
fn list_models(state: State<'_, AppState>) -> Vec<ModelInfo> {
    models::list(&state.models_dir, state.bundled_models_dir.as_deref(), &state.downloads)
}

#[tauri::command]
async fn download_model(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<(), String> {
    models::download(app, state.models_dir.clone(), id, state.downloads.clone()).await
}

#[tauri::command]
fn cancel_download(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.cancel(&id)
}

#[tauri::command]
fn delete_model(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.unload();
    models::delete(&state.models_dir, &id)?;
    if let Some(b) = state.bundled_models_dir.as_deref() {
        if b.join(models::file_name(&id)).is_file() {
            return Err(tr!(
                "That model is included in the installer; the downloaded copy was deleted but it will remain available.",
                "Ese modelo viene incluido en el instalador; se eliminó la copia descargada pero seguirá disponible."
            ));
        }
    }
    Ok(())
}

#[tauri::command]
fn unload_model(state: State<'_, AppState>) {
    state.engine.unload();
}

#[tauri::command]
async fn probe_files(paths: Vec<String>) -> Vec<FileProbe> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|p| {
                let path = PathBuf::from(&p);
                let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
                let supported = audio::SUPPORTED_EXTENSIONS.contains(&ext.as_str());
                FileProbe {
                    name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone()),
                    size_bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                    duration_secs: if supported { audio::probe_duration(&path) } else { None },
                    supported,
                    path: p,
                }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

fn resolve_output_dir(settings: &Settings, input: &Path) -> PathBuf {
    if settings.output_mode == "custom" {
        if let Some(d) = settings.output_dir.as_deref().filter(|d| !d.trim().is_empty()) {
            return PathBuf::from(d);
        }
    }
    input.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

#[tauri::command]
async fn transcribe_file(app: AppHandle, state: State<'_, AppState>, request: TranscribeRequest) -> Result<TranscriptResult, String> {
    let settings = state.settings.lock().unwrap().clone();
    let input = PathBuf::from(&request.path);
    if !input.is_file() {
        return Err(tr!("The file {} does not exist", "No existe el archivo {}", input.display()));
    }
    if !models::is_known(&settings.model_id) {
        return Err(tr!("Unknown model: {}", "Modelo desconocido: {}", settings.model_id));
    }
    let Some(model_path) = models::resolve(&state.models_dir, state.bundled_models_dir.as_deref(), &settings.model_id) else {
        return Err(tr!("The model “{}” is not downloaded. Download it in the Models section.", "El modelo «{}» no está descargado. Descárgalo en la sección Modelos.", settings.model_id));
    };
    let use_gpu = {
        let (app, mp, want, sp) = (app.clone(), model_path.clone(), settings.use_gpu, state.settings_path.clone());
        let settings_mutex = state.settings.clone();
        tauri::async_runtime::spawn_blocking(move || gpu::effective_use_gpu(&app, &settings_mutex, &sp, &mp, want))
            .await
            .map_err(|e| e.to_string())??
    };
    let cancel = Arc::new(AtomicBool::new(false));
    state.jobs.lock().unwrap().insert(request.job_id.clone(), cancel.clone());

    let engine = state.engine.clone();
    let app2 = app.clone();
    let job_id = request.job_id.clone();
    let opts = transcribe::Options {
        job_id: job_id.clone(),
        input: input.clone(),
        model_path,
        language: settings.language.clone(),
        translate: settings.translate,
        use_gpu,
        threads: settings.threads,
        beam_size: settings.beam_size.max(1),
        initial_prompt: vocab::initial_prompt(&settings),
    };
    let corrector = vocab::Corrector::from_settings(&settings);
    let started = std::time::Instant::now();
    let sink_corrector = corrector.clone();
    let sink: transcribe::EventSink = Arc::new(move |ev: EngineEvent| {
        let _ = match ev {
            EngineEvent::Progress(p) => app2.emit("job-progress", p),
            EngineEvent::Segment(mut s) => {
                s.segment.text = sink_corrector.apply(&s.segment.text);
                app2.emit("job-segment", s)
            }
        };
    });
    let result = tauri::async_runtime::spawn_blocking(move || engine.run(sink, opts, cancel))
        .await
        .map_err(|e| tr!("Internal failure: {e}", "Fallo interno: {e}"))?;
    state.jobs.lock().unwrap().remove(&job_id);
    let mut out = result.map_err(|e| format!("{e:#}"))?;
    corrector.apply_segments(&mut out.segments);
    let elapsed_secs = started.elapsed().as_secs_f64();

    let (outputs, output_dir, base_name) = write_outputs(&settings, &input, &out.segments)?;

    Ok(TranscriptResult {
        job_id,
        text: subtitles::to_plain(&out.segments),
        segments: out.segments,
        audio_secs: out.audio_secs,
        elapsed_secs,
        outputs,
        output_dir: output_dir.to_string_lossy().into_owned(),
        base_name,
        detected_language: out.detected_language,
    })
}

/// Escribe los formatos de salida configurados junto al archivo (o en la carpeta fija).
fn write_outputs(settings: &Settings, input: &Path, segments: &[Segment]) -> Result<(Vec<OutputFile>, PathBuf, String), String> {
    let output_dir = resolve_output_dir(settings, input);
    std::fs::create_dir_all(&output_dir).map_err(|e| tr!("Could not create the output folder: {e}", "No se pudo crear la carpeta de salida: {e}"))?;
    let base_name = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| lang::pick("transcript", "transcripcion").into());
    let mut outputs = Vec::new();
    let mut formats = settings.formats.clone();
    if formats.is_empty() {
        formats.push("srt".into());
    }
    for fmt in formats {
        let (ext, content) = match fmt.as_str() {
            "srt" => ("srt", subtitles::to_srt(segments)),
            "vtt" => ("vtt", subtitles::to_vtt(segments)),
            "txt" => ("txt", subtitles::to_txt(segments)),
            "json" => ("json", subtitles::to_json(segments)),
            _ => continue,
        };
        let path = output_dir.join(format!("{base_name}.{ext}"));
        std::fs::write(&path, content).map_err(|e| tr!("Could not write {}: {e}", "No se pudo escribir {}: {e}", path.display()))?;
        outputs.push(OutputFile { format: fmt, path: path.to_string_lossy().into_owned() });
    }
    Ok((outputs, output_dir, base_name))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveTranscriptRequest {
    job_id: String,
    path: String,
    segments: Vec<Segment>,
    audio_secs: f64,
    elapsed_secs: f64,
}

/// Convierte la transcripción en vivo de una grabación en el resultado final
/// (escribe SRT/TXT/… sin volver a transcribir).
#[tauri::command]
fn save_live_transcript(state: State<'_, AppState>, mut request: LiveTranscriptRequest) -> Result<TranscriptResult, String> {
    let settings = state.settings.lock().unwrap().clone();
    // Ya vienen corregidos del evento en vivo; se repite por si cambiaron las correcciones.
    vocab::Corrector::from_settings(&settings).apply_segments(&mut request.segments);
    let input = PathBuf::from(&request.path);
    if request.segments.is_empty() {
        return Err(tr!("The live transcription is empty.", "La transcripción en vivo está vacía."));
    }
    let (outputs, output_dir, base_name) = write_outputs(&settings, &input, &request.segments)?;
    Ok(TranscriptResult {
        job_id: request.job_id,
        text: subtitles::to_plain(&request.segments),
        segments: request.segments,
        audio_secs: request.audio_secs,
        elapsed_secs: request.elapsed_secs,
        outputs,
        output_dir: output_dir.to_string_lossy().into_owned(),
        base_name,
        detected_language: None,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiarizeResult {
    segments: Vec<Segment>,
    text: String,
    outputs: Vec<OutputFile>,
    speakers: usize,
    /// Se usó el canal del sistema de la grabación (tú quedas aparte de la bocina).
    split: bool,
    elapsed_secs: f64,
}

/// ¿Están descargados los modelos de identificación de hablantes?
#[tauri::command]
fn diarization_ready(state: State<'_, AppState>) -> bool {
    models::diar_paths(&state.models_dir).is_some()
}

/// Identifica quién habla, etiqueta los segmentos y reescribe los archivos de salida.
/// Con `names` ([tú, interlocutor]) y una grabación que guardó el canal del sistema,
/// tú quedas aparte y sólo se separan las voces de la bocina; si no, «Hablante 1»…
/// `num_speakers` = cuántas voces hay (en la bocina, si hay canal del sistema). Sólo se
/// usa para no separar cuando es una: fijarlo en el agrupamiento funde voces distintas
/// (un tramo corto se queda con un grupo y el resto cae en el otro), y el umbral solo
/// acertó más en las pruebas.
#[tauri::command]
async fn diarize_job(
    state: State<'_, AppState>,
    path: String,
    segments: Vec<Segment>,
    num_speakers: Option<u32>,
    names: Option<[String; 2]>,
) -> Result<DiarizeResult, String> {
    let (seg_model, emb_model) = models::diar_paths(&state.models_dir)
        .ok_or_else(|| tr!("First download the speaker models in the Models section", "Descarga primero los modelos de hablantes en la sección Modelos"))?;
    let settings = state.settings.lock().unwrap().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let t0 = std::time::Instant::now();
        let input = PathBuf::from(&path);
        let mix = audio::decode_to_pcm16k(&input).map_err(|e| format!("{e:#}"))?;
        let mut segments = segments;
        let track = diarize::system_track(&input).filter(|p| p.is_file());
        let (speakers, split) = match (track, names.filter(|n| n.iter().all(|x| !x.trim().is_empty()))) {
            (Some(track), Some(names)) => {
                let (mic, sys) = diarize::load_tracks(&mix, &track).map_err(|e| format!("{e:#}"))?;
                let audible = sys.iter().any(|x| x.abs() > 0.01);
                // Una sola persona al otro lado: no hay nada que separar en la bocina.
                let turns = if audible && num_speakers != Some(1) {
                    diarize::diarize(&seg_model, &emb_model, &sys, None).map_err(|e| format!("{e:#}"))?
                } else {
                    Vec::new()
                };
                (diarize::assign_split(&mut segments, &turns, &names, &mic, &sys), true)
            }
            _ => {
                let turns = diarize::diarize(&seg_model, &emb_model, &mix, None).map_err(|e| format!("{e:#}"))?;
                (diarize::assign(&mut segments, &turns), false)
            }
        };
        let (outputs, _, _) = write_outputs(&settings, &input, &segments)?;
        log::info!(
            "hablantes: {speakers}{} en {:.0} s de audio ({:.1} s)",
            if split { " en la bocina" } else { "" },
            mix.len() as f64 / audio::TARGET_RATE as f64,
            t0.elapsed().as_secs_f64()
        );
        Ok(DiarizeResult { text: subtitles::to_plain(&segments), segments, outputs, speakers, split, elapsed_secs: t0.elapsed().as_secs_f64() })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reescribe los archivos de salida con los segmentos editados (p. ej. al renombrar
/// o fusionar hablantes).
#[tauri::command]
fn rewrite_outputs(state: State<'_, AppState>, path: String, segments: Vec<Segment>) -> Result<Vec<OutputFile>, String> {
    let settings = state.settings.lock().unwrap().clone();
    write_outputs(&settings, Path::new(&path), &segments).map(|(outputs, _, _)| outputs)
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: String) -> bool {
    match state.jobs.lock().unwrap().get(&job_id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

#[tauri::command]
async fn generate_document(state: State<'_, AppState>, request: DocumentRequest) -> Result<DocumentResult, String> {
    let settings = state.settings.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_document(&settings, &request.kind, &request.text, Path::new(&request.output_dir), &request.base_name, request.context.as_deref()).await
}

/// Resumen o minuta con las instrucciones y el modelo de OpenRouter de los ajustes; se
/// escribe como `<base><sufijo>.md` en `output_dir`. La usan la ventana y el servidor MCP.
async fn write_document(settings: &Settings, kind: &str, text: &str, output_dir: &Path, base_name: &str, context: Option<&str>) -> Result<DocumentResult, String> {
    let (system, instruction, suffix) = match kind {
        "summary" => (
            settings.effective_summary_prompt(),
            lang::pick("Summarize the following transcription:", "Resume la siguiente transcripción:"),
            doc_suffix("summary"),
        ),
        "minutes" => (
            settings.effective_minutes_prompt(),
            lang::pick("Write the minutes of the following transcription:", "Redacta la minuta de la siguiente transcripción:"),
            doc_suffix("minutes"),
        ),
        other => return Err(tr!("Unknown document type: {other}", "Tipo de documento desconocido: {other}")),
    };
    if text.trim().is_empty() {
        return Err(tr!("The transcription is empty.", "La transcripción está vacía."));
    }
    let user = match context.map(str::trim).filter(|c| !c.is_empty()) {
        Some(ctx) => tr!(
            "{instruction}\n\nDetails provided by the user about the meeting (use them and give them priority over what can be inferred from the audio):\n{ctx}\n\nTranscription:\n\n{}",
            "{instruction}\n\nDatos proporcionados por el usuario sobre la reunión (úsalos y dales prioridad sobre lo que se infiera del audio):\n{ctx}\n\nTranscripción:\n\n{}",
            text
        ),
        None => format!("{instruction}\n\n{text}"),
    };
    let content = llm::chat(&settings.openrouter_api_key, &settings.openrouter_model, &system, &user).await?;
    let path = output_dir.join(format!("{base_name}{suffix}"));
    std::fs::write(&path, format!("{content}\n")).map_err(|e| tr!("Could not write {}: {e}", "No se pudo escribir {}: {e}", path.display()))?;
    Ok(DocumentResult { kind: kind.to_string(), content, path: path.to_string_lossy().into_owned() })
}

/// Lista de trabajos serializada por el frontend (se restaura al reiniciar).
#[tauri::command]
fn load_jobs(state: State<'_, AppState>) -> String {
    std::fs::read_to_string(&state.jobs_path).unwrap_or_else(|_| "[]".into())
}

#[tauri::command]
fn save_jobs(state: State<'_, AppState>, json: String) -> Result<(), String> {
    let tmp = state.jobs_path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &state.jobs_path).map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentsOnDisk {
    summary: Option<DocumentResult>,
    minutes: Option<DocumentResult>,
}

/// Sufijo del archivo de resumen o minuta en el idioma actual de la interfaz.
fn doc_suffix(kind: &str) -> &'static str {
    match kind {
        "summary" => lang::pick("_summary.md", "_resumen.md"),
        _ => lang::pick("_minutes.md", "_minuta.md"),
    }
}

/// Recupera resumen y minuta ya generados junto a la transcripción, si existen
/// (primero con el sufijo del idioma actual y después con el del otro idioma).
#[tauri::command]
fn load_documents(output_dir: String, base_name: String) -> DocumentsOnDisk {
    documents_on_disk(Path::new(&output_dir), &base_name)
}

fn documents_on_disk(output_dir: &Path, base_name: &str) -> DocumentsOnDisk {
    let read = |kind: &str| {
        let suffixes: [&str; 2] = if kind == "summary" { ["_summary.md", "_resumen.md"] } else { ["_minutes.md", "_minuta.md"] };
        let current = doc_suffix(kind);
        let ordered = std::iter::once(current).chain(suffixes.into_iter().filter(|s| *s != current));
        ordered.into_iter().find_map(|suffix| {
            let path = output_dir.join(format!("{base_name}{suffix}"));
            inbox::read_bounded(&path, MAX_TRANSCRIPT_BYTES)
                .and_then(|b| String::from_utf8(b).ok())
                .filter(|c| !c.trim().is_empty())
                .map(|content| DocumentResult { kind: kind.into(), content, path: path.to_string_lossy().into_owned() })
        })
    };
    DocumentsOnDisk { summary: read("summary"), minutes: read("minutes") }
}

/// Transcripción más grande que esto no se lee del disco.
const MAX_TRANSCRIPT_BYTES: u64 = 32 * 1024 * 1024;
/// Extensiones de transcripción, de la más fiel (con hablantes) a la más pobre (sin horas).
const TRANSCRIPT_EXTENSIONS: [&str; 4] = ["json", "srt", "vtt", "txt"];

/// Transcripción `<base>.json|srt|vtt|txt` ya escrita en `dir`, sin volver a transcribir.
fn transcript_in(dir: &Path, base_name: &str) -> Option<TranscriptResult> {
    let mut outputs = Vec::new();
    let mut segments: Option<Vec<Segment>> = None;
    for ext in TRANSCRIPT_EXTENSIONS {
        let path = dir.join(format!("{base_name}.{ext}"));
        if !path.is_file() {
            continue;
        }
        if segments.is_none() {
            let text = inbox::read_bounded(&path, MAX_TRANSCRIPT_BYTES).and_then(|b| String::from_utf8(b).ok());
            segments = text
                .and_then(|t| match ext {
                    "json" => subtitles::from_json(&t),
                    "txt" => Some(subtitles::from_txt(&t)),
                    _ => Some(subtitles::from_timed(&t)),
                })
                .filter(|s| !s.is_empty());
        }
        outputs.push(OutputFile { format: ext.into(), path: path.to_string_lossy().into_owned() });
    }
    let segments = segments?;
    let audio_secs = segments.iter().map(|s| s.end_ms).max().unwrap_or(0).max(0) as f64 / 1000.0;
    Some(TranscriptResult {
        job_id: String::new(),
        text: subtitles::to_plain(&segments),
        segments,
        audio_secs,
        elapsed_secs: 0.0,
        outputs,
        output_dir: dir.to_string_lossy().into_owned(),
        base_name: base_name.to_string(),
        detected_language: None,
    })
}

/// Transcripción ya escrita de un audio: en la carpeta de salida de los ajustes o junto al audio.
fn saved_transcript(settings: &Settings, input: &Path) -> Option<TranscriptResult> {
    let base = input.file_stem()?.to_string_lossy().into_owned();
    let mut dirs = vec![resolve_output_dir(settings, input)];
    if let Some(p) = input.parent().map(Path::to_path_buf).filter(|p| !dirs.contains(p)) {
        dirs.push(p);
    }
    dirs.iter().find_map(|d| transcript_in(d, &base))
}

/// Un trabajo terminado reconstruido desde el disco (para `iuretranscribe://open?path=…`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiskJob {
    path: String,
    name: String,
    size_bytes: u64,
    duration_secs: Option<f64>,
    result: TranscriptResult,
    summary: Option<DocumentResult>,
    minutes: Option<DocumentResult>,
}

/// El audio y su transcripción ya escrita, con resumen y minuta si existen. `None` si
/// todavía no hay transcripción (entonces la ventana lo agrega a la cola).
#[tauri::command]
async fn job_from_disk(state: State<'_, AppState>, path: String) -> Result<Option<DiskJob>, String> {
    let settings = state.settings.lock().unwrap_or_else(|e| e.into_inner()).clone();
    tauri::async_runtime::spawn_blocking(move || {
        let input = PathBuf::from(&path);
        if !input.is_absolute() || !input.is_file() {
            return None;
        }
        let result = saved_transcript(&settings, &input)?;
        let docs = documents_on_disk(Path::new(&result.output_dir), &result.base_name);
        Some(DiskJob {
            name: input.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone()),
            size_bytes: std::fs::metadata(&input).map(|m| m.len()).unwrap_or(0),
            duration_secs: audio::probe_duration(&input).or(Some(result.audio_secs)),
            summary: docs.summary,
            minutes: docs.minutes,
            result,
            path,
        })
    })
    .await
    .map_err(|e| e.to_string())
}

/// Carpeta del buzón de trabajos (junto a `jobs.json`).
fn inbox_dir(jobs_path: &Path) -> PathBuf {
    jobs_path.parent().map(Path::to_path_buf).unwrap_or_default().join(inbox::DIR_NAME)
}

/// Registros pendientes del buzón (grabaciones y transcripciones hechas por MCP).
#[tauri::command]
async fn inbox_take(state: State<'_, AppState>) -> Result<Vec<inbox::Entry>, String> {
    let dir = inbox_dir(&state.jobs_path);
    tauri::async_runtime::spawn_blocking(move || inbox::take(&dir)).await.map_err(|e| e.to_string())
}

/// Borra los registros ya aplicados; la ventana lo llama después de guardar `jobs.json`.
#[tauri::command]
fn inbox_ack(state: State<'_, AppState>, files: Vec<String>) -> usize {
    inbox::ack(&inbox_dir(&state.jobs_path), &files)
}

/// Carpeta de respaldo de las grabaciones, en los datos de la app (siempre se puede escribir).
fn recordings_fallback(data_dir: &Path) -> PathBuf {
    if data_dir.as_os_str().is_empty() {
        return PathBuf::new();
    }
    data_dir.join("recordings")
}

fn recordings_dir(state: &AppState) -> PathBuf {
    let settings = state.settings.lock().unwrap();
    match settings.recordings_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => state.recordings_default.clone(),
    }
}

#[tauri::command]
fn list_audio_devices() -> recorder::DeviceList {
    recorder::list_devices()
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct StartRecordingInfo {
    path: String,
    live: bool,
    live_note: Option<String>,
}

#[tauri::command]
async fn start_recording(app: AppHandle, state: State<'_, AppState>, speakers: Option<[String; 2]>) -> Result<StartRecordingInfo, String> {
    let settings = state.settings.lock().unwrap().clone();
    let mut live_note = None;
    let live = if settings.live_transcription {
        if let Some(model_path) = models::resolve(&state.models_dir, state.bundled_models_dir.as_deref(), &settings.model_id) {
            let app = app.clone();
            Some(recorder::LiveOptions {
                engine: state.engine.clone(),
                options: transcribe::Options {
                    job_id: "live".into(),
                    input: PathBuf::new(),
                    model_path,
                    language: settings.language.clone(),
                    translate: settings.translate,
                    use_gpu: settings.use_gpu,
                    threads: settings.threads,
                    beam_size: 1,
                    initial_prompt: vocab::initial_prompt(&settings),
                },
                chunk_secs: settings.live_chunk_secs.clamp(3.0, 30.0),
                on_segment: {
                    let corrector = vocab::Corrector::from_settings(&settings);
                    Arc::new(move |mut seg| {
                        seg.text = corrector.apply(&seg.text);
                        let _ = app.emit("live-segment", seg);
                    })
                },
                speakers: if settings.speaker_split { speakers } else { None },
            })
        } else {
            live_note = Some(tr!(
                "Live transcription disabled: the selected model is not downloaded.",
                "Transcripción en vivo desactivada: el modelo seleccionado no está descargado."
            ));
            None
        }
    } else {
        None
    };
    let is_live = live.is_some();
    // Variantes CUDA/Vulkan: comprobar la GPU en un proceso hijo antes de cargar el
    // modelo en éste (si el driver falla, ggml abortaría la app sin aviso).
    let live = match live {
        Some(mut l) => {
            let (app, mp, want, sp) = (app.clone(), l.options.model_path.clone(), l.options.use_gpu, state.settings_path.clone());
            let settings_mutex = state.settings.clone();
            l.options.use_gpu = tauri::async_runtime::spawn_blocking(move || gpu::effective_use_gpu(&app, &settings_mutex, &sp, &mp, want))
                .await
                .map_err(|e| e.to_string())??;
            Some(l)
        }
        None => None,
    };
    let (output_dir, dir_note) =
        recorder::ensure_output_dir(&recordings_dir(&state), Some(&state.recordings_fallback)).map_err(|e| format!("{e:#}"))?;
    let live_note = match (live_note, dir_note) {
        (Some(a), Some(b)) => Some(format!("{b} {a}")),
        (a, b) => b.or(a),
    };
    let opts = recorder::StartOptions {
        capture_mic: settings.record_mic,
        mic_device: settings.mic_device.clone(),
        capture_system: settings.record_system,
        output_dir,
        live,
        title: None,
    };
    let rec = state.recorder.clone();
    tauri::async_runtime::spawn_blocking(move || rec.start(opts))
        .await
        .map_err(|e| e.to_string())?
        .map(|p| StartRecordingInfo { path: p.to_string_lossy().into_owned(), live: is_live, live_note })
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn stop_recording(state: State<'_, AppState>) -> Result<recorder::RecordingResult, String> {
    let rec = state.recorder.clone();
    tauri::async_runtime::spawn_blocking(move || rec.stop())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn pause_recording(state: State<'_, AppState>, paused: bool) -> Result<(), String> {
    state.recorder.set_paused(paused).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn recording_status(state: State<'_, AppState>) -> recorder::RecordingStatus {
    state.recorder.status()
}

// ---------------------------------------------------------------------------
// Iurefficient (fase 0: WebDAV con contraseña de aplicación)
// ---------------------------------------------------------------------------
fn iure_user_agent() -> String {
    iurefficient_connect::user_agent("IureTranscribe", env!("CARGO_PKG_VERSION"))
}

/// Cuenta configurada y contraseña WebDAV: primero el llavero del sistema
/// (compartido con IureDav), después el ajuste local por compatibilidad.
fn iure_webdav(state: &AppState) -> Result<WebDav, String> {
    let s = state.settings.lock().unwrap().clone();
    let acc = Account::new(&s.iure_domain, &s.iure_email).map_err(|e| e.to_string())?;
    let password = match secrets::leer(&acc, secrets::Kind::WebDav) {
        Ok(Some(p)) => p,
        _ => s.iure_app_password.clone(),
    };
    WebDav::new(acc, &password, &iure_user_agent()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn iure_test_connection(state: State<'_, AppState>) -> Result<iurefficient_connect::webdav::ConnectionInfo, String> {
    let dav = iure_webdav(&state)?;
    dav.test_connection().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn iure_list(state: State<'_, AppState>, folder: String) -> Result<iurefficient_connect::webdav::Listing, String> {
    let dav = iure_webdav(&state)?;
    dav.list(&folder).await.map_err(|e| format!("{e:#}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureUploadRequest {
    job_id: String,
    folder: String,
    /// Rutas locales a subir, en orden.
    files: Vec<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct IureUploadProgress {
    job_id: String,
    file_name: String,
    index: usize,
    total_files: usize,
    sent: u64,
    total: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureUploadResult {
    /// `host[:puerto]` de la instancia: los pasos siguientes del trabajo van a ella.
    instance: String,
    folder: String,
    web_url: String,
    uploaded: Vec<iurefficient_connect::webdav::Uploaded>,
}

#[tauri::command]
async fn iure_upload(app: AppHandle, state: State<'_, AppState>, request: IureUploadRequest) -> Result<IureUploadResult, String> {
    let dav = iure_webdav(&state)?;
    let total_files = request.files.len();
    let mut uploaded = Vec::new();
    for (index, f) in request.files.iter().enumerate() {
        let local = PathBuf::from(f);
        let file_name = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let app2 = app.clone();
        let job_id = request.job_id.clone();
        let last = Arc::new(Mutex::new(std::time::Instant::now()));
        let progress = move |sent: u64, total: u64| {
            let mut last = last.lock().unwrap();
            if last.elapsed().as_millis() > 120 || sent == total {
                *last = std::time::Instant::now();
                let _ = app2.emit("iure-upload-progress", IureUploadProgress { job_id: job_id.clone(), file_name: file_name.clone(), index, total_files, sent, total });
            }
        };
        let res = dav.upload_with_fallback(&request.folder, &local, progress).await.map_err(|e| format!("{e:#}"))?;
        uploaded.push(res);
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.iure_last_folder = Some(request.folder.clone());
        let _ = s.save(&state.settings_path);
    }
    Ok(IureUploadResult { instance: dav.acc.host(), folder: request.folder, web_url: dav.acc.web_url(), uploaded })
}

// ---------------------------------------------------------------------------
// Iurefficient (fase 1): sesión REST, proyectos, minutas con el motor, CRM, horas
// ---------------------------------------------------------------------------
fn iure_account(state: &AppState) -> Result<Account, String> {
    let s = state.settings.lock().unwrap().clone();
    Account::new(&s.iure_domain, &s.iure_email).map_err(|e| e.to_string())
}

fn persist_session(acc: &Account, sess: &Session) {
    if let Ok(json) = serde_json::to_string(&sess.export()) {
        let _ = secrets::guardar(acc, secrets::Kind::Session, &json);
    }
}

fn session_key(acc: &Account) -> String {
    format!("{}|{}", acc.host(), acc.email)
}

/// Cuenta con la que se habla con `instance` (`host[:puerto]` de un trabajo guardado). Sin
/// instancia, o si es la de Ajustes, la de Ajustes; si no, la cuenta registrada en el equipo
/// para esa instancia (la pudo dejar cualquier app de la suite).
fn iure_account_for(state: &AppState, instance: Option<&str>) -> Result<Account, String> {
    let current = iure_account(state);
    let Some(instance) = instance.map(str::trim).filter(|i| !i.is_empty()) else { return current };
    let host = iurefficient_connect::account::normalize_host(instance).map_err(|e| e.to_string())?;
    if let Ok(acc) = &current {
        if acc.host() == host {
            return current;
        }
    }
    iurefficient_connect::registry::find(&host).ok_or_else(|| {
        tr!(
            "This was saved in {host}, which isn't connected on this computer. Sign in to it in Settings → Iurefficient.",
            "Esto se guardó en {host}, que no está conectada en este equipo. Inicia sesión en ella en Ajustes → Iurefficient."
        )
    })
}

/// Sesión REST viva de la cuenta de Ajustes: la cacheada, o la restaurada del llavero.
async fn iure_session(state: &AppState) -> Result<Arc<Session>, String> {
    iure_session_in(state, None).await
}

/// Sesión REST viva para `instance` (ver [`iure_account_for`]).
async fn iure_session_in(state: &AppState, instance: Option<&str>) -> Result<Arc<Session>, String> {
    let acc = iure_account_for(state, instance)?;
    let key = session_key(&acc);
    if let Some(s) = state.iure_sessions.lock().await.get(&key) {
        return Ok(s.clone());
    }
    let saved = secrets::leer(&acc, secrets::Kind::Session)
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str::<SessionExport>(&j).ok())
        .ok_or_else(|| tr!("Sign in to Iurefficient ({}) from Settings", "Inicia sesión en Iurefficient ({}) desde Ajustes", acc.host()))?;
    let sess = Session::new(acc.clone(), &iure_user_agent()).map_err(|e| e.to_string())?;
    sess.import(&saved).await.map_err(|e| format!("{e:#}"))?;
    persist_session(&acc, &sess);
    let sess = Arc::new(sess);
    state.iure_sessions.lock().await.insert(key, sess.clone());
    Ok(sess)
}

/// Una cuenta de Iurefficient registrada en el equipo, para el selector de Ajustes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureAccountInfo {
    domain: String,
    email: String,
    alias: String,
    color: Option<String>,
    is_default: bool,
    /// La que usa IureTranscribe (la de Ajustes).
    current: bool,
}

/// Cuentas de Iurefficient registradas en el equipo por cualquier app de la suite.
#[tauri::command]
fn iure_accounts(state: State<'_, AppState>) -> Vec<IureAccountInfo> {
    let current = iure_account(&state).ok();
    let reg = iurefficient_connect::registry::load();
    reg.accounts
        .iter()
        .filter_map(|e| {
            let acc = e.account().ok()?;
            Some(IureAccountInfo {
                domain: e.domain.clone(),
                email: e.email.clone(),
                alias: e.alias.clone(),
                color: e.color.clone(),
                is_default: reg.is_default(&acc),
                current: current.as_ref().is_some_and(|c| session_key(c) == session_key(&acc)),
            })
        })
        .collect()
}

/// Cambia la cuenta de Ajustes a otra (registrada o escrita a mano). La contraseña WebDAV
/// sale del llavero de esa cuenta; la de la anterior se queda en el llavero.
#[tauri::command]
fn iure_select_account(state: State<'_, AppState>, domain: String, email: String) -> Result<Settings, String> {
    let acc = Account::new(&domain, &email).map_err(|e| e.to_string())?;
    let mut s = state.settings.lock().unwrap();
    s.iure_domain = acc.host();
    s.iure_email = acc.email.clone();
    s.iure_last_folder = None;
    let mut to_disk = s.clone();
    to_disk.iure_app_password.clear();
    to_disk.save(&state.settings_path).map_err(|e| e.to_string())?;
    s.iure_app_password = secrets::leer(&acc, secrets::Kind::WebDav).ok().flatten().unwrap_or_default();
    Ok(s.clone())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureLoginResult {
    logged_in: bool,
    requires_totp: bool,
    totp_token: Option<String>,
    name: Option<String>,
}

#[tauri::command]
async fn iure_login(state: State<'_, AppState>, password: String, totp_code: Option<String>, totp_token: Option<String>) -> Result<IureLoginResult, String> {
    let acc = iure_account(&state)?;
    let sess = Session::new(acc.clone(), &iure_user_agent()).map_err(|e| e.to_string())?;
    let user = match (totp_token, totp_code) {
        (Some(t), Some(code)) if !t.is_empty() => sess.verify_totp(&t, &code).await.map_err(|e| format!("{e:#}"))?,
        _ => match sess.login(&password).await.map_err(|e| format!("{e:#}"))? {
            Login::Ok(u) => u,
            Login::TotpRequired { totp_token } => {
                return Ok(IureLoginResult { logged_in: false, requires_totp: true, totp_token: Some(totp_token), name: None });
            }
        },
    };
    persist_session(&acc, &sess);
    // Se registra para las demás apps sin cambiar la predeterminada de la suite (la
    // primera cuenta sí queda como predeterminada).
    let _ = iurefficient_connect::registry::add(&acc, "IureTranscribe");
    state.iure_sessions.lock().await.insert(session_key(&acc), Arc::new(sess));
    let name = user.name.clone().or_else(|| user.extra.get("full_name").and_then(|v| v.as_str()).map(str::to_string)).or(Some(user.email.clone()));
    Ok(IureLoginResult { logged_in: true, requires_totp: false, totp_token: None, name })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureSessionStatus {
    logged_in: bool,
    name: Option<String>,
    email: Option<String>,
    crm: bool,
    terminology: Option<api::Terminology>,
    error: Option<String>,
}

#[tauri::command]
async fn iure_session_status(state: State<'_, AppState>) -> Result<IureSessionStatus, String> {
    let sess = match iure_session(&state).await {
        Ok(s) => s,
        Err(e) => return Ok(IureSessionStatus { logged_in: false, name: None, email: None, crm: false, terminology: None, error: Some(e) }),
    };
    match sess.me().await {
        Ok(u) => {
            let crm = api::crm_available(&sess).await.unwrap_or(false);
            let terminology = api::terminology(&sess).await.ok();
            let name = u.name.clone().or_else(|| u.extra.get("full_name").and_then(|v| v.as_str()).map(str::to_string));
            Ok(IureSessionStatus { logged_in: true, name, email: Some(u.email), crm, terminology, error: None })
        }
        Err(e) => {
            state.iure_sessions.lock().await.remove(&session_key(sess.account()));
            Ok(IureSessionStatus { logged_in: false, name: None, email: None, crm: false, terminology: None, error: Some(format!("{e:#}")) })
        }
    }
}

#[tauri::command]
async fn iure_logout(state: State<'_, AppState>) -> Result<(), String> {
    if let Ok(acc) = iure_account(&state) {
        if let Some(s) = state.iure_sessions.lock().await.remove(&session_key(&acc)) {
            let _ = s.logout().await;
        }
        let _ = secrets::borrar(&acc, secrets::Kind::Session);
        let _ = iurefficient_connect::account::clear_active(&acc);
    }
    Ok(())
}

/// Garantiza una contraseña de aplicación WebDAV: si no hay ninguna en el llavero ni en
/// los ajustes, la crea con la sesión iniciada (a nombre de esta máquina) y la guarda.
#[tauri::command]
async fn iure_ensure_webdav_password(state: State<'_, AppState>) -> Result<bool, String> {
    let acc = iure_account(&state)?;
    let existing = secrets::leer(&acc, secrets::Kind::WebDav).ok().flatten().filter(|p| !p.trim().is_empty())
        .or_else(|| Some(state.settings.lock().unwrap().iure_app_password.clone()).filter(|p| !p.trim().is_empty()));
    if existing.is_some() {
        return Ok(false);
    }
    let sess = iure_session(&state).await?;
    let host = hostname_label();
    let created = api::create_webdav_token(&sess, &tr!("IureTranscribe on {host}", "IureTranscribe en {host}"), None).await.map_err(|e| format!("{e:#}"))?;
    if secrets::guardar(&acc, secrets::Kind::WebDav, &created.secret).is_err() {
        // Sin llavero: se conserva en los ajustes.
        let mut s = state.settings.lock().unwrap();
        s.iure_app_password = created.secret.clone();
        let _ = s.save(&state.settings_path);
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.iure_app_password = created.secret;
    }
    Ok(true)
}

fn hostname_label() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| lang::pick("this computer", "este equipo").into())
}

/// Instancias en las que se busca a la vez como mucho.
const MAX_SEARCH_ACCOUNTS: usize = 9;

/// Cuentas en las que se busca un destino: la de Ajustes primero y después las demás
/// registradas en el equipo, una por instancia.
fn search_accounts(current: Option<Account>, registered: Vec<Account>) -> Vec<Account> {
    let mut out: Vec<Account> = Vec::new();
    for acc in current.into_iter().chain(registered) {
        if out.len() >= MAX_SEARCH_ACCOUNTS {
            break;
        }
        if !out.iter().any(|a| a.host() == acc.host()) {
            out.push(acc);
        }
    }
    out
}

/// Una sesión viva y cómo se llama su instancia (alias del registro o host). El nombre va vacío
/// cuando solo hay una: no hace falta decir de cuál es cada resultado.
type NamedSession = (Arc<Session>, String);

/// Sesiones de todas las instancias conectadas en este equipo (o solo la de `instance`). Las
/// que no tienen sesión guardada se saltan; si ninguna la tiene, el error de la primera.
async fn iure_sessions_for_search(state: &AppState, instance: Option<&str>) -> Result<Vec<NamedSession>, String> {
    if let Some(i) = instance.map(str::trim).filter(|i| !i.is_empty()) {
        return Ok(vec![(iure_session_in(state, Some(i)).await?, String::new())]);
    }
    let reg = iurefficient_connect::registry::load();
    let registered: Vec<Account> = reg.accounts.iter().filter_map(|e| e.account().ok()).collect();
    let accounts = search_accounts(iure_account(state).ok(), registered);
    let mut out: Vec<NamedSession> = Vec::new();
    let mut first_err: Option<String> = None;
    for acc in &accounts {
        let host = acc.host();
        match iure_session_in(state, Some(&host)).await {
            Ok(s) => {
                let alias = reg.find(&host).map(|e| e.alias.trim().to_string()).filter(|a| !a.is_empty());
                out.push((s, alias.unwrap_or(host)));
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    if out.is_empty() {
        return Err(first_err.unwrap_or_else(|| tr!("Sign in to Iurefficient from Settings", "Inicia sesión en Iurefficient desde Ajustes")));
    }
    if out.len() == 1 {
        for s in &mut out {
            s.1.clear();
        }
    }
    Ok(out)
}

/// Un proyecto encontrado y la instancia donde vive (ahí se sube y se redacta su minuta).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureCaseHit {
    #[serde(flatten)]
    case: api::CaseSummary,
    /// `host[:puerto]` de su instancia.
    instance: String,
    /// Nombre de la instancia para mostrar; vacío si solo hay una conectada.
    instance_label: String,
}

/// Un lead u oportunidad encontrado y su instancia.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureCrmHit {
    #[serde(flatten)]
    item: api::CrmItem,
    instance: String,
    instance_label: String,
}

/// Junta lo que encontró cada instancia: una que falla no esconde lo de las demás; si fallan
/// todas, el error de la primera.
fn merge_hits<T, H>(found: Vec<(&NamedSession, anyhow::Result<Vec<T>>)>, hit: impl Fn(T, String, String) -> H) -> Result<Vec<H>, String> {
    let mut out = Vec::new();
    let mut first_err: Option<String> = None;
    let mut any_ok = false;
    for ((sess, label), r) in found {
        match r {
            Ok(items) => {
                any_ok = true;
                let host = sess.account().host();
                out.extend(items.into_iter().map(|i| hit(i, host.clone(), label.clone())));
            }
            Err(e) => {
                first_err.get_or_insert(format!("{e:#}"));
            }
        }
    }
    match first_err {
        Some(e) if !any_ok => Err(e),
        _ => Ok(out),
    }
}

/// Busca proyectos en las sesiones dadas (todas a la vez).
async fn search_cases_in(sessions: &[NamedSession], query: &str) -> Result<Vec<IureCaseHit>, String> {
    let found = futures_util::future::join_all(sessions.iter().map(|ns| async move { (ns, api::cases(&ns.0, Some(query), 50).await) })).await;
    merge_hits(found, |case, instance, instance_label| IureCaseHit { case, instance, instance_label })
}

/// Busca leads u oportunidades en las sesiones dadas (todas a la vez).
async fn search_crm_in(sessions: &[NamedSession], kind: api::CrmKind, query: &str) -> Result<Vec<IureCrmHit>, String> {
    let found = futures_util::future::join_all(sessions.iter().map(|ns| async move { (ns, api::crm_list(&ns.0, kind, Some(query), 100).await) })).await;
    merge_hits(found, |item, instance, instance_label| IureCrmHit { item, instance, instance_label })
}

/// Proyectos de **todas** las instancias conectadas (antes solo la de Ajustes: con varias, un
/// proyecto de otra no aparecía). Con `instance`, solo en esa (las tareas de una minuta van
/// donde vive la minuta).
#[tauri::command]
async fn iure_search_cases(state: State<'_, AppState>, query: String, instance: Option<String>) -> Result<Vec<IureCaseHit>, String> {
    let sessions = iure_sessions_for_search(&state, instance.as_deref()).await?;
    search_cases_in(&sessions, &query).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureCaseUploadRequest {
    job_id: String,
    /// None = documento sin proyecto (queda en «General»).
    case_id: Option<String>,
    files: Vec<String>,
    /// Ruta local de la transcripción (para marcarla como fuente de la minuta).
    transcript_path: Option<String>,
    /// Horas a registrar en el proyecto (None = no registrar).
    hours: Option<f64>,
    hours_description: Option<String>,
    /// Instancia del proyecto elegido (None = la de Ajustes).
    #[serde(default)]
    instance: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct IureDocRef {
    id: String,
    file_name: String,
    is_transcript: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureCaseUploadResult {
    instance: String,
    documents: Vec<IureDocRef>,
    time_entry_id: Option<String>,
    web_url: String,
}

fn remote_name_for(local: &Path) -> Option<String> {
    let name = local.file_name()?.to_string_lossy().into_owned();
    Some(webdav::fallback_name(&name).unwrap_or(name))
}

#[tauri::command]
async fn iure_upload_to_case(app: AppHandle, state: State<'_, AppState>, request: IureCaseUploadRequest) -> Result<IureCaseUploadResult, String> {
    let sess = iure_session_in(&state, request.instance.as_deref()).await?;
    let total_files = request.files.len();
    let mut documents = Vec::new();
    for (index, f) in request.files.iter().enumerate() {
        let local = PathBuf::from(f);
        let file_name = remote_name_for(&local).unwrap_or_default();
        let _ = app.emit("iure-upload-progress", IureUploadProgress { job_id: request.job_id.clone(), file_name: file_name.clone(), index, total_files, sent: 0, total: 0 });
        let is_transcript = request.transcript_path.as_deref() == Some(f.as_str());
        let opts = api::UploadOptions {
            case_id: request.case_id.clone(),
            file_name: Some(file_name.clone()),
            document_type: Some(if is_transcript { "transcript".into() } else { "other".into() }),
            tags: vec!["iuretranscribe".into()],
            ..Default::default()
        };
        let doc = api::upload_document(&sess, &local, &opts).await.map_err(|e| format!("{file_name}: {e:#}"))?;
        documents.push(IureDocRef { id: doc.id, file_name, is_transcript });
    }
    let time_entry_id = match (request.hours, request.case_id.as_deref()) {
        (Some(h), Some(case_id)) if h > 0.0 => Some(
            api::add_time_entry(&sess, case_id, h, request.hours_description.as_deref().unwrap_or(lang::pick("Meeting transcribed with IureTranscribe", "Reunión transcrita con IureTranscribe")), true, None)
                .await
                .map_err(|e| tr!("Documents uploaded, but the hours were not logged: {e:#}", "Documentos subidos, pero no se registraron las horas: {e:#}"))?,
        ),
        _ => None,
    };
    Ok(IureCaseUploadResult { instance: sess.account().host(), documents, time_entry_id, web_url: sess.account().web_url() })
}

#[tauri::command]
async fn iure_ai_options(state: State<'_, AppState>, document_id: String, instance: Option<String>) -> Result<api::AiOptions, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    api::ai_options(&sess, &document_id).await.map_err(|e| format!("{e:#}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureComposeRequest {
    blueprint_id: String,
    case_id: Option<String>,
    source_document_ids: Vec<String>,
    title: Option<String>,
    attendees: Vec<String>,
    extra_instructions: Option<String>,
}

#[tauri::command]
async fn iure_compose(state: State<'_, AppState>, request: IureComposeRequest, instance: Option<String>) -> Result<String, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    let req = api::ComposeRequest {
        case_id: request.case_id,
        source_document_ids: request.source_document_ids,
        title: request.title,
        extra_instructions: request.extra_instructions,
        attendees: request.attendees,
        ..Default::default()
    };
    api::compose(&sess, &request.blueprint_id, &req).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn iure_compose_status(state: State<'_, AppState>, task_id: String, instance: Option<String>) -> Result<api::ComposeStatus, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    api::compose_status(&sess, &task_id).await.map_err(|e| format!("{e:#}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureDownloadRequest {
    document_id: String,
    /// Carpeta local donde guardar (normalmente la de salida del trabajo).
    target_dir: String,
    /// Nombre base sin extensión; la extensión se toma del documento real (.md, .docx…).
    base_name: String,
}

/// Descarga un documento de la instancia (p. ej. la minuta generada) a la carpeta de salida.
#[tauri::command]
async fn iure_download_document(state: State<'_, AppState>, request: IureDownloadRequest, instance: Option<String>) -> Result<String, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    let dir = PathBuf::from(&request.target_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let info = api::document(&sess, &request.document_id).await.map_err(|e| format!("{e:#}"))?;
    let ext = Path::new(&info.file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .or_else(|| match info.mime_type.as_deref() {
            Some("text/markdown") => Some("md".into()),
            Some("text/plain") => Some("txt".into()),
            Some(m) if m.contains("wordprocessingml") => Some("docx".into()),
            Some("application/pdf") => Some("pdf".into()),
            _ => None,
        })
        .unwrap_or_else(|| "md".into());
    let safe: String = request.base_name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let path = dir.join(format!("{safe}.{ext}"));
    api::download_document(&sess, &request.document_id, &path).await.map_err(|e| format!("{e:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureSummaryRequest {
    document_id: String,
    output_dir: String,
    base_name: String,
}

/// Resumen con la IA de la instancia, usando las instrucciones de resumen de la app
/// como `system_prompt` y la transcripción subida como documento de contexto.
#[tauri::command]
async fn iure_summary_via_chat(state: State<'_, AppState>, request: IureSummaryRequest, instance: Option<String>) -> Result<DocumentResult, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    let prompt = state.settings.lock().unwrap().effective_summary_prompt();
    let content = api::global_chat(
        &sess,
        lang::pick(
            "Summarize the transcription in the attached document following your instructions. Reply only with the summary in Markdown.",
            "Resume la transcripción del documento adjunto siguiendo tus instrucciones. Responde sólo con el resumen en Markdown.",
        ),
        Some(&prompt),
        &[request.document_id.clone()],
    )
    .await
    .map_err(|e| format!("{e:#}"))?;
    let path = PathBuf::from(&request.output_dir).join(format!("{}{}", request.base_name, doc_suffix("summary")));
    std::fs::write(&path, format!("{content}\n")).map_err(|e| tr!("Could not write {}: {e}", "No se pudo escribir {}: {e}", path.display()))?;
    Ok(DocumentResult { kind: "summary".into(), content, path: path.to_string_lossy().into_owned() })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureCommitments {
    commitments: Vec<api::Commitment>,
    case_id: Option<String>,
}

/// Compromisos detectados por la instancia en una minuta (documento de la instancia).
#[tauri::command]
async fn iure_commitments(state: State<'_, AppState>, document_id: String, instance: Option<String>) -> Result<IureCommitments, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    let (commitments, case_id) = api::commitments(&sess, &document_id).await.map_err(|e| format!("{e:#}"))?;
    Ok(IureCommitments { commitments, case_id })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureApplyRequest {
    document_id: String,
    case_id: Option<String>,
    commitments: Vec<api::Commitment>,
}

/// Convierte compromisos en tareas del proyecto. Devuelve cuántas se crearon.
#[tauri::command]
async fn iure_apply_commitments(state: State<'_, AppState>, request: IureApplyRequest, instance: Option<String>) -> Result<u64, String> {
    let sess = iure_session_in(&state, instance.as_deref()).await?;
    api::apply_commitments(&sess, &request.document_id, &request.commitments, request.case_id.as_deref()).await.map_err(|e| format!("{e:#}"))
}

/// Leads u oportunidades de todas las instancias conectadas.
#[tauri::command]
async fn iure_crm_search(state: State<'_, AppState>, kind: String, query: String) -> Result<Vec<IureCrmHit>, String> {
    let sessions = iure_sessions_for_search(&state, None).await?;
    let k = if kind == "lead" { api::CrmKind::Lead } else { api::CrmKind::Opportunity };
    search_crm_in(&sessions, k, &query).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IureCrmUploadRequest {
    job_id: String,
    kind: String,
    id: String,
    files: Vec<String>,
    activity_subject: Option<String>,
    activity_description: Option<String>,
    duration_minutes: Option<u32>,
    /// Instancia del lead u oportunidad elegido (None = la de Ajustes).
    #[serde(default)]
    instance: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IureCrmUploadResult {
    instance: String,
    documents: Vec<IureDocRef>,
    activity_id: Option<String>,
    web_url: String,
}

#[tauri::command]
async fn iure_upload_to_crm(app: AppHandle, state: State<'_, AppState>, request: IureCrmUploadRequest) -> Result<IureCrmUploadResult, String> {
    let sess = iure_session_in(&state, request.instance.as_deref()).await?;
    let kind = if request.kind == "lead" { api::CrmKind::Lead } else { api::CrmKind::Opportunity };
    let total_files = request.files.len();
    let mut documents = Vec::new();
    for (index, f) in request.files.iter().enumerate() {
        let local = PathBuf::from(f);
        let file_name = remote_name_for(&local).unwrap_or_default();
        let _ = app.emit("iure-upload-progress", IureUploadProgress { job_id: request.job_id.clone(), file_name: file_name.clone(), index, total_files, sent: 0, total: 0 });
        let doc = api::crm_attach_file(&sess, kind, &request.id, &local, Some(&file_name)).await.map_err(|e| format!("{file_name}: {e:#}"))?;
        documents.push(IureDocRef { id: doc.id, file_name, is_transcript: false });
    }
    let activity_id = match request.activity_subject {
        Some(subject) if !subject.trim().is_empty() => {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            Some(
                api::crm_activity(&sess, kind, &request.id, "meeting", &subject, request.activity_description.as_deref(), request.duration_minutes, Some(&now))
                    .await
                    .map_err(|e| tr!("Files attached, but the activity was not logged: {e:#}", "Archivos adjuntados, pero no se registró la actividad: {e:#}"))?,
            )
        }
        _ => None,
    };
    Ok(IureCrmUploadResult { instance: sess.account().host(), documents, activity_id, web_url: sess.account().web_url() })
}

// ---------------------------------------------------------------------------
// Apps de Iurefficient (iureditor, IureDav): detección, lanzamiento y enlaces.
// ---------------------------------------------------------------------------

/// Estado de las apps de escritorio de Iurefficient (instalada, ruta, última versión en GitHub).
#[tauri::command]
async fn apps_status(with_network: bool) -> Vec<iurefficient_connect::apps::AppStatus> {
    if with_network {
        iurefficient_connect::apps::status(&iure_user_agent()).await
    } else {
        iurefficient_connect::apps::installed()
    }
}

/// Abre un archivo con otra app de Iurefficient (p. ej. la minuta con iureditor).
#[tauri::command]
fn open_with_app(app: String, path: String) -> Result<(), String> {
    let id = iurefficient_connect::apps::AppId::parse(&app).ok_or_else(|| tr!("unknown app: {app}", "app desconocida: {app}"))?;
    iurefficient_connect::apps::open_with(id, std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// Lanza otra app de Iurefficient (sin archivo).
#[tauri::command]
fn launch_app(app: String) -> Result<(), String> {
    let id = iurefficient_connect::apps::AppId::parse(&app).ok_or_else(|| tr!("unknown app: {app}", "app desconocida: {app}"))?;
    iurefficient_connect::apps::launch(id, &[]).map_err(|e| format!("{e:#}"))
}

/// Unidades de IureDav configuradas en este equipo (para sugerirlas como carpeta de salida).
#[tauri::command]
fn iuredav_mounts() -> Vec<iurefficient_connect::apps::DavMount> {
    iurefficient_connect::apps::iuredav_mounts()
}

/// Argumentos con los que se abrió la app (rutas de archivo o enlaces `iuretranscribe://`).
#[tauri::command]
fn launch_args() -> Vec<String> {
    std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect()
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RenamedJob {
    path: String,
    name: String,
    base_name: String,
    /// Pares (ruta anterior, ruta nueva) de todo lo que se renombró.
    moved: Vec<(String, String)>,
}

/// Renombra la grabación y sus archivos derivados (`<base>.srt`, `<base>_resumen.md`,
/// `<base>_minuta.docx`…) de la carpeta de salida. Nada se toca si algún destino ya existe.
#[tauri::command]
fn rename_job(path: String, output_dir: Option<String>, base_name: Option<String>, new_name: String) -> Result<RenamedJob, String> {
    let new_name = new_name.trim().trim_end_matches('.').to_string();
    if new_name.is_empty() || new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(tr!("The name cannot be empty or contain / \\ : * ? \" < > |", "El nombre no puede estar vacío ni llevar / \\ : * ? \" < > |"));
    }
    let src = PathBuf::from(&path);
    let old_stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut plan: Vec<(PathBuf, PathBuf)> = Vec::new();
    if src.exists() {
        plan.push((src.clone(), src.with_file_name(format!("{new_name}{ext}"))));
    }
    if let Some(dir) = output_dir.filter(|d| !d.is_empty()) {
        let base = base_name.filter(|b| !b.is_empty()).unwrap_or_else(|| old_stem.clone());
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let fname = e.file_name().to_string_lossy().into_owned();
                let Some(rest) = fname.strip_prefix(&base) else { continue };
                if !(rest.starts_with('.') || rest.starts_with('_')) || e.path() == src {
                    continue;
                }
                plan.push((e.path(), PathBuf::from(&dir).join(format!("{new_name}{rest}"))));
            }
        }
    }
    if plan.is_empty() {
        return Err(tr!("{path} was not found", "No se encontró {path}"));
    }
    if let Some((_, to)) = plan.iter().find(|(from, to)| from != to && to.exists()) {
        return Err(tr!("{} already exists", "Ya existe {}", to.display()));
    }
    let mut moved = Vec::new();
    for (from, to) in &plan {
        if let Err(e) = std::fs::rename(from, to) {
            // Deshace lo ya movido para no dejar la grabación a medias.
            for (a, b) in moved.iter().rev() {
                let _ = std::fs::rename(b, a);
            }
            return Err(tr!("Could not rename {}: {e}", "No se pudo renombrar {}: {e}", from.display()));
        }
        moved.push((from.clone(), to.clone()));
    }
    let new_path = src.with_file_name(format!("{new_name}{ext}"));
    diarize::rename_track(&src, &new_path);
    Ok(RenamedJob {
        path: new_path.to_string_lossy().into_owned(),
        name: format!("{new_name}{ext}"),
        base_name: new_name,
        moved: moved.into_iter().map(|(a, b)| (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned())).collect(),
    })
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| tr!("Could not read {path}: {e}", "No se pudo leer {path}: {e}"))
}

// ---------------------------------------------------------------------------
// Asistentes de IA: servidor MCP local (Claude Desktop, VS Code) y el de la
// instancia (Microsoft 365 Copilot)
// ---------------------------------------------------------------------------

/// Clave con la que IureTranscribe aparece en la configuración de los asistentes.
const MCP_KEY: &str = "iuretranscribe";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentsStatus {
    claude_desktop: agents::Status,
    vscode: agents::Status,
}

#[tauri::command]
fn agents_status() -> AgentsStatus {
    AgentsStatus { claude_desktop: agents::claude_desktop_status(MCP_KEY), vscode: agents::vscode_status(MCP_KEY) }
}

#[tauri::command]
fn claude_desktop_connect() -> Result<agents::Status, String> {
    agents::claude_desktop_connect(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    Ok(agents::claude_desktop_status(MCP_KEY))
}

#[tauri::command]
fn claude_desktop_disconnect() -> Result<agents::Status, String> {
    agents::claude_desktop_disconnect(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    Ok(agents::claude_desktop_status(MCP_KEY))
}

/// Abre el enlace `vscode:mcp/install?…`; VS Code pide confirmación y lo guarda.
#[tauri::command]
fn vscode_connect() -> Result<(), String> {
    let url = agents::vscode_install_url(MCP_KEY).map_err(|e| format!("{e:#}"))?;
    log::info!("VS Code: abriendo el enlace de instalación MCP");
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| tr!("Could not open VS Code: {e}", "No se pudo abrir VS Code: {e}"))
}

/// Los tokens de agente que creó esta función se reconocen por el nombre.
const COPILOT_TOKEN_NAME: &str = "Microsoft 365 Copilot";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopilotStatus {
    signed_in: bool,
    endpoint_url: Option<String>,
    /// Página de la instancia donde se administran los tokens de agente.
    manage_url: Option<String>,
    tokens: Vec<api::McpTokenInfo>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopilotToken {
    endpoint_url: String,
    token: String,
    info: api::McpTokenInfo,
}

fn manage_url(sess: &Session) -> Option<String> {
    sess.account().api("/dashboard/settings/agents").ok().map(|u| u.to_string())
}

#[tauri::command]
async fn copilot_status(state: State<'_, AppState>) -> Result<CopilotStatus, String> {
    let off = |error: Option<String>| CopilotStatus { signed_in: false, endpoint_url: None, manage_url: None, tokens: vec![], error };
    let Ok(sess) = iure_session(&state).await else { return Ok(off(None)) };
    match api::list_mcp_tokens(&sess).await {
        Ok(t) => Ok(CopilotStatus {
            signed_in: true,
            endpoint_url: Some(t.endpoint_url),
            manage_url: manage_url(&sess),
            tokens: t.tokens.into_iter().filter(|t| t.is_valid && t.name.starts_with(COPILOT_TOKEN_NAME)).collect(),
            error: None,
        }),
        Err(e) => Ok(CopilotStatus { signed_in: true, manage_url: manage_url(&sess), ..off(Some(format!("{e:#}"))) }),
    }
}

/// Crea un token de agente para Microsoft 365 Copilot (un año de vigencia). El secreto
/// sólo se muestra ahora: no se guarda en el equipo, porque lo usa Copilot, no la app.
#[tauri::command]
async fn copilot_create_token(state: State<'_, AppState>) -> Result<CopilotToken, String> {
    let sess = iure_session(&state).await?;
    let list = api::list_mcp_tokens(&sess).await.map_err(|e| format!("{e:#}"))?;
    let name = tr!("{COPILOT_TOKEN_NAME} (created from IureTranscribe)", "{COPILOT_TOKEN_NAME} (creado desde IureTranscribe)");
    let created = api::create_mcp_token(&sess, &name, Some(365)).await.map_err(|e| format!("{e:#}"))?;
    log::info!("token de agente para Microsoft 365 Copilot creado");
    Ok(CopilotToken { endpoint_url: list.endpoint_url, token: created.secret, info: created.info })
}

#[tauri::command]
async fn copilot_revoke_token(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let sess = iure_session(&state).await?;
    api::revoke_mcp_token(&sess, &id).await.map_err(|e| format!("{e:#}"))
}

/// La misma carpeta de recursos que usa Tauri, calculada sin arrancar Tauri.
fn standalone_resource_dir() -> Option<PathBuf> {
    let info = tauri::PackageInfo {
        name: "IureTranscribe".into(),
        version: env!("CARGO_PKG_VERSION").parse().ok()?,
        authors: env!("CARGO_PKG_AUTHORS"),
        description: env!("CARGO_PKG_DESCRIPTION"),
        crate_name: env!("CARGO_PKG_NAME"),
    };
    tauri::utils::platform::resource_dir(&info, &tauri::Env::default()).ok()
}

/// `IureTranscribe --mcp`: servidor MCP por stdio, sin ventana. Devuelve el código de salida.
pub fn run_mcp() -> i32 {
    init_logging("iuretranscribe-mcp");
    whisper_rs::install_logging_hooks();
    // Las mismas carpetas que `app_config_dir` / `app_data_dir` de Tauri.
    const ID: &str = "com.iurefficient.iuretranscribe";
    let settings_path = dirs::config_dir().map(|d| d.join(ID).join("settings.json")).unwrap_or_default();
    let data_dir = dirs::data_dir().map(|d| d.join(ID)).unwrap_or_default();
    let settings = Settings::load(&settings_path);
    lang::set(lang::resolve(&settings.ui_language));
    let bundled_models_dir = standalone_resource_dir().map(|r| r.join("models")).filter(|d| d.is_dir());
    log::info!("modo MCP; modelos en {}", data_dir.join("models").display());
    mcp::serve(
        settings,
        mcp::Paths {
            settings_path,
            models_dir: data_dir.join("models"),
            bundled_models_dir,
            recordings_default: dirs::audio_dir().unwrap_or_else(|| data_dir.clone()).join("IureTranscribe"),
            recordings_fallback: recordings_fallback(&data_dir),
            inbox_dir: (!data_dir.as_os_str().is_empty()).then(|| inbox_dir(&data_dir.join("jobs.json"))),
            jobs_path: data_dir.join("jobs.json"),
        },
    )
}

/// Configuración para registrar este ejecutable como servidor MCP en un cliente
/// (Claude Desktop, Claude Code, VS Code): `{"command": …, "args": ["--mcp"]}`.
pub fn mcp_client_config() -> serde_json::Value {
    let entry = agents::server_entry().unwrap_or_else(|_| serde_json::json!({"command": "IureTranscribe", "args": ["--mcp"]}));
    serde_json::json!({ "mcpServers": { MCP_KEY: entry } })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Ruta del registro de esta ejecución (None si no se pudo crear).
static LOG_PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// Escribe cada línea del registro en stderr y en el archivo de registro.
struct LogTee(std::fs::File);

impl std::io::Write for LogTee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        self.0.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        self.0.flush()
    }
}

/// Registro en archivo además de stderr. En Windows y en los lanzadores de escritorio
/// nadie ve stderr, y sin esto un cierre inesperado no dejaba rastro. Se reinicia en
/// cada arranque; el anterior queda como `iuretranscribe.prev.log`.
/// `file` es el nombre del registro: la ventana y el servidor MCP pueden correr a la vez
/// y cada uno rota el suyo.
fn init_logging(file: &str) {
    let env = env_logger::Env::default().default_filter_or("info,whisper_rs=warn");
    let mut builder = env_logger::Builder::from_env(env);
    let path = dirs::data_dir().map(|d| d.join("com.iurefficient.iuretranscribe").join("logs"));
    let file = path.and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        let log = dir.join(format!("{file}.log"));
        let _ = std::fs::rename(&log, dir.join(format!("{file}.prev.log")));
        std::fs::File::create(&log).ok().map(|f| (log, f))
    });
    match file {
        Some((log, f)) => {
            builder.target(env_logger::Target::Pipe(Box::new(LogTee(f))));
            let _ = LOG_PATH.set(Some(log));
        }
        None => {
            let _ = LOG_PATH.set(None);
        }
    }
    builder.init();
    // Con `panic = "abort"` el gancho sí se ejecuta antes de abortar: queda el motivo.
    std::panic::set_hook(Box::new(|info| {
        log::error!("la aplicación se cerró por un error interno: {info}");
    }));
    log::info!(
        "IureTranscribe {} ({}, {} {}) — registro en {}",
        env!("CARGO_PKG_VERSION"),
        transcribe::backend_name(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        LOG_PATH.get().and_then(|p| p.as_ref()).map(|p| p.display().to_string()).unwrap_or_else(|| "(sólo stderr)".into())
    );
}

pub fn run() {
    // El proceso hijo de la sonda de GPU no toca el archivo de registro del padre.
    if std::env::args().nth(1).as_deref() == Some("--gpu-probe") {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,whisper_rs=warn")).init();
    } else {
        init_logging("iuretranscribe");
    }
    whisper_rs::install_logging_hooks();
    // Proceso hijo de la sonda de GPU: no arranca la interfaz.
    if let Some(code) = gpu::handle_probe_args() {
        std::process::exit(code);
    }

    let builder = tauri::Builder::default()
        // Una sola instancia: si el usuario abre otro archivo o un enlace
        // `iuretranscribe://`, llega a la ventana ya abierta como evento.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
            // Los enlaces `iuretranscribe://` ya los entrega el plugin deep-link
            // (función `deep-link` de single-instance); aquí sólo van rutas de archivo.
            let args: Vec<String> = argv.into_iter().skip(1).filter(|a| !a.starts_with('-') && !a.contains("://")).collect();
            if !args.is_empty() {
                let _ = app.emit("launch-args", args);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init());
    // Instalada desde Microsoft Store no se actualiza sola (lo hace la Store): ni
    // siquiera se registra el actualizador de Tauri.
    let builder = if store::from_store() { builder } else { builder.plugin(tauri_plugin_updater::Builder::new().build()) };
    builder
        .setup(|app| {
            // Esquema `iuretranscribe://` (en Linux y Windows se registra en tiempo de
            // ejecución para que también funcione con AppImage y en desarrollo). En el
            // paquete MSIX lo declara el manifiesto (y el registro estaría virtualizado).
            #[cfg(any(windows, target_os = "linux"))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                if !store::from_store() {
                    if let Err(e) = app.deep_link().register_all() {
                        log::warn!("no se pudo registrar el esquema iuretranscribe://: {e}");
                    }
                }
            }
            let config_dir = app.path().app_config_dir()?;
            let data_dir = app.path().app_data_dir()?;
            let models_dir = data_dir.join("models");
            std::fs::create_dir_all(&models_dir)?;
            diarize::set_tracks_dir(data_dir.join("tracks"));
            let bundled_models_dir = app.path().resource_dir().ok().map(|r| r.join("models")).filter(|d| d.is_dir());
            let settings_path = config_dir.join("settings.json");
            let mut settings = Settings::load(&settings_path);
            // Idioma de la interfaz antes de cualquier mensaje (también los del conector).
            lang::set(lang::resolve(&settings.ui_language));
            // Sin cuenta configurada: si otra app de Iurefficient (IureDav, iureditor, IureOCR)
            // ya inició sesión en este equipo, se toma su instancia y correo; la sesión
            // y la contraseña WebDAV están en el llavero compartido.
            if settings.iure_domain.trim().is_empty() || settings.iure_email.trim().is_empty() {
                if let Some(a) = iurefficient_connect::account::active() {
                    log::info!("cuenta de Iurefficient tomada de la cuenta activa compartida (la dejó {})", a.app);
                    settings.iure_domain = a.domain;
                    settings.iure_email = a.email;
                    let _ = settings.save(&settings_path);
                }
            }
            if settings.iure_app_password.is_empty() {
                if let Ok(acc) = Account::new(&settings.iure_domain, &settings.iure_email) {
                    if let Ok(Some(p)) = secrets::leer(&acc, secrets::Kind::WebDav) {
                        settings.iure_app_password = p;
                    }
                }
            }
            app.manage(AppState {
                settings_path,
                jobs_path: data_dir.join("jobs.json"),
                bundled_models_dir,
                recordings_default: dirs::audio_dir().unwrap_or_else(|| data_dir.clone()).join("IureTranscribe"),
                recordings_fallback: recordings_fallback(&data_dir),
                recorder: Arc::new(Recorder::default()),
                models_dir,
                settings: Arc::new(Mutex::new(settings)),
                downloads: Arc::new(Downloads::default()),
                engine: Arc::new(Engine::default()),
                jobs: Mutex::new(HashMap::new()),
                iure_sessions: tokio::sync::Mutex::new(HashMap::new()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            system_info,
            ui_language,
            default_prompts,
            check_update_notice,
            agents_status,
            claude_desktop_connect,
            claude_desktop_disconnect,
            vscode_connect,
            copilot_status,
            copilot_create_token,
            copilot_revoke_token,
            get_settings,
            save_settings,
            list_models,
            download_model,
            cancel_download,
            delete_model,
            unload_model,
            probe_files,
            transcribe_file,
            save_live_transcript,
            cancel_job,
            generate_document,
            load_jobs,
            save_jobs,
            load_documents,
            job_from_disk,
            inbox_take,
            inbox_ack,
            iure_test_connection,
            iure_list,
            iure_upload,
            iure_login,
            iure_session_status,
            iure_logout,
            iure_accounts,
            iure_select_account,
            iure_ensure_webdav_password,
            iure_search_cases,
            iure_upload_to_case,
            iure_ai_options,
            iure_compose,
            iure_compose_status,
            iure_download_document,
            iure_summary_via_chat,
            iure_commitments,
            iure_apply_commitments,
            iure_crm_search,
            iure_upload_to_crm,
            list_audio_devices,
            start_recording,
            stop_recording,
            pause_recording,
            recording_status,
            open_path,
            reveal_path,
            read_text_file,
            rename_job,
            diarization_ready,
            diarize_job,
            rewrite_outputs,
            apps_status,
            open_with_app,
            launch_app,
            iuredav_mounts,
            launch_args,
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar IureTranscribe");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una instancia falsa de Iurefficient (HTTP, un hilo por conexión): renueva la sesión y
    /// responde la búsqueda de proyectos y de oportunidades con lo que le toca a `tag`.
    fn fake_instance(tag: &'static str, down: bool) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                let Ok(mut sock) = sock else { return };
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).to_string();
                    let target = req.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("").to_string();
                    let path = target.split('?').next().unwrap_or("");
                    let venta = target.to_lowercase().contains("search=venta");
                    let (status, body) = match path {
                        "/api/auth/refresh" => (200, "{}".to_string()),
                        "/api/auth/me" => (200, format!(r#"{{"user":{{"id":7,"email":"laura@{tag}.mx","name":"Laura {tag}"}}}}"#)),
                        _ if down => (500, r#"{"error":"caída"}"#.to_string()),
                        // «Venta de Iurefficient» solo existe en B.
                        "/api/cases" if tag == "B" && venta => (200, r#"{"cases":[{"id":"c9","case_number":"77/2026","title":"Venta de Iurefficient","status":"active"}]}"#.to_string()),
                        "/api/cases" => (200, r#"{"cases":[]}"#.to_string()),
                        "/api/plugins/crm/opportunities" if venta => (200, format!(r#"{{"items":[{{"id":"o1","name":"Venta {tag}","status":"open"}}]}}"#)),
                        "/api/plugins/crm/opportunities" => (200, r#"{"items":[]}"#.to_string()),
                        _ => (404, r#"{"error":"no existe"}"#.to_string()),
                    };
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes());
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    async fn fake_session(base: &str) -> Arc<Session> {
        let acc = Account::new(base, "laura@despacho.mx").unwrap();
        let sess = Session::new(acc, "iuretranscribe-test").unwrap();
        let saved = SessionExport { cookies: vec!["refresh_token_cookie=r1".into(), "csrf_refresh_token=c1".into()] };
        sess.import(&saved).await.unwrap();
        Arc::new(sess)
    }

    /// Fallo del dueño (2026-12-21): con varias instancias conectadas el buscador solo veía los
    /// proyectos de la de Ajustes, así que no se podía subir ni pedir la minuta para un proyecto
    /// de otra. Un proyecto que solo existe en la segunda se encuentra y dice de cuál es.
    #[tokio::test(flavor = "multi_thread")]
    async fn search_finds_a_project_that_only_the_second_instance_has() {
        let a = fake_session(&fake_instance("A", false)).await;
        let b = fake_session(&fake_instance("B", false)).await;
        let host_b = b.account().host();
        let sessions = vec![(a.clone(), "Despacho".to_string()), (b.clone(), "Notaría".to_string())];
        let hits = search_cases_in(&sessions, "venta").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].case.id.as_str(), hits[0].case.title.as_str()), ("c9", "Venta de Iurefficient"));
        assert_eq!((hits[0].instance.as_str(), hits[0].instance_label.as_str()), (host_b.as_str(), "Notaría"));
        // Lo que ve la interfaz: los campos del proyecto y su instancia, juntos.
        let json = serde_json::to_value(&hits[0]).unwrap();
        assert_eq!(json["caseNumber"], "77/2026");
        assert_eq!(json["instance"], host_b.as_str());
        assert_eq!(json["instanceLabel"], "Notaría");
        // El CRM también: el mismo id en las dos, cada uno con su instancia.
        let crm = search_crm_in(&sessions, api::CrmKind::Opportunity, "venta").await.unwrap();
        let places: Vec<(&str, &str)> = crm.iter().map(|h| (h.item.name.as_str(), h.instance.as_str())).collect();
        assert_eq!(places, [("Venta A", a.account().host().as_str()), ("Venta B", host_b.as_str())]);
        // Solo en la principal (lo de antes) no aparece.
        assert!(search_cases_in(&sessions[..1], "venta").await.unwrap().is_empty());
    }

    /// Una instancia caída no esconde lo que encontró la otra; si fallan todas, se dice.
    #[tokio::test(flavor = "multi_thread")]
    async fn search_survives_an_instance_that_fails() {
        let down = fake_session(&fake_instance("A", true)).await;
        let b = fake_session(&fake_instance("B", false)).await;
        let sessions = vec![(down.clone(), "Despacho".to_string()), (b, "Notaría".to_string())];
        let hits = search_cases_in(&sessions, "venta").await.unwrap();
        assert_eq!(hits.iter().map(|h| h.case.id.as_str()).collect::<Vec<_>>(), ["c9"]);
        assert!(search_cases_in(&sessions[..1], "venta").await.is_err());
    }

    /// La de Ajustes primero, una cuenta por instancia y con tope.
    #[test]
    fn search_accounts_start_with_the_settings_one() {
        let acc = |d: &str, e: &str| Account::new(d, e).unwrap();
        let v = search_accounts(Some(acc("b.example.mx", "yo@b.mx")), vec![acc("a.example.mx", "yo@a.mx"), acc("b.example.mx", "otra@b.mx"), acc("c.example.mx", "yo@c.mx")]);
        let got: Vec<(String, String)> = v.iter().map(|a| (a.host(), a.email.clone())).collect();
        assert_eq!(got, [("b.example.mx".to_string(), "yo@b.mx".to_string()), ("a.example.mx".into(), "yo@a.mx".into()), ("c.example.mx".into(), "yo@c.mx".into())]);
        assert_eq!(search_accounts(None, vec![acc("a.example.mx", "yo@a.mx")]).len(), 1);
        let many: Vec<Account> = (0..30).map(|i| acc(&format!("i{i}.example.mx"), "yo@x.mx")).collect();
        assert_eq!(search_accounts(None, many).len(), MAX_SEARCH_ACCOUNTS);
    }

    #[test]
    fn rename_job_moves_derived_files() {
        let dir = std::env::temp_dir().join(format!("iuret-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["Grabación 1.wav", "Grabación 1.srt", "Grabación 1_minuta.md", "Grabación 10.srt", "Otra.srt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let d = dir.to_string_lossy().into_owned();
        let r = rename_job(dir.join("Grabación 1.wav").to_string_lossy().into(), Some(d.clone()), Some("Grabación 1".into()), "Junta CDS".into()).unwrap();
        assert_eq!(r.name, "Junta CDS.wav");
        assert_eq!(r.moved.len(), 3);
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["Grabación 10.srt", "Junta CDS.srt", "Junta CDS.wav", "Junta CDS_minuta.md", "Otra.srt"]);
        // Un destino ocupado no toca nada.
        assert!(rename_job(dir.join("Junta CDS.wav").to_string_lossy().into(), Some(d), None, "Otra".into()).is_err());
        assert!(dir.join("Junta CDS.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
