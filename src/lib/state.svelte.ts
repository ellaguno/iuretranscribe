import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  type AppId,
  type AppStatus,
  type DavMount,
  api,
  type IureAiOptions,
  type IureBlueprint,
  type IureCrmKind,
  type IureDocRef,
  type IureSessionStatus,
  type IureUploadProgress,
  type DeviceList,
  type DiskJob,
  type DocKind,
  type InboxRecord,
  type RecordingStatus,
  type DownloadProgress,
  type ModelInfo,
  type ProgressEvent,
  type Segment,
  type SegmentEvent,
  type Settings,
  type SystemInfo,
  type TranscriptResult,
  type GpuNotice,
} from "./api";
import { locale, setLang, t, tn, type Key } from "./i18n.svelte";

export type View = "transcribe" | "record" | "models" | "settings";
/** `external`: lo graba o transcribe otro proceso (el servidor MCP, p. ej. para IureDesk); ver `external` en `Job`. */
export type JobStatus = "queued" | "decoding" | "loading" | "transcribing" | "done" | "error" | "cancelled" | "external";

export interface DocState {
  status: "idle" | "loading" | "done" | "error";
  content?: string;
  path?: string;
  error?: string;
}

/** Datos de la reunión que el usuario puede capturar en cualquier momento. */
export interface JobMeta {
  /** Título de la reunión (lo da quien graba por MCP, p. ej. IureDesk). */
  title?: string;
  participants: string;
  date: string;
  place: string;
  notes: string;
}

/** Fecha de hoy en el idioma de la interfaz, p. ej. «19 de septiembre de 2026». */
export function todayLabel(): string {
  try {
    return new Date().toLocaleDateString(locale(), { day: "numeric", month: "long", year: "numeric" });
  } catch {
    return new Date().toISOString().slice(0, 10);
  }
}

/** Fecha y hora actuales, p. ej. «12 de noviembre de 2026, 10:32». */
export function nowLabel(): string {
  try {
    return new Date().toLocaleString(locale(), { day: "numeric", month: "long", year: "numeric", hour: "2-digit", minute: "2-digit" });
  } catch {
    return new Date().toISOString().slice(0, 16).replace("T", " ");
  }
}

export function emptyMeta(): JobMeta {
  return { participants: "", date: todayLabel(), place: "", notes: "" };
}

/** Última fecha sugerida automáticamente en la grabación (para no pisar una que escribió el usuario). */
let autoPendingDate = "";

/** Detalles en blanco para la próxima grabación. */
function freshPendingMeta(): JobMeta {
  const m = emptyMeta();
  autoPendingDate = m.date;
  return m;
}

/**
 * Pone la fecha de hoy (y la hora, al empezar a grabar) en los detalles pendientes si está
 * vacía o si sigue siendo la sugerida (la app pudo quedarse abierta desde ayer, o cambió el idioma).
 */
export function refreshPendingDate(withTime = false) {
  const d = app.pendingMeta.date.trim();
  if (!d || d === autoPendingDate) {
    autoPendingDate = withTime ? nowLabel() : todayLabel();
    app.pendingMeta.date = autoPendingDate;
  }
}

/** ¿El usuario capturó algo más allá de la fecha sugerida? */
export function metaFilledByUser(m: JobMeta): boolean {
  return !!(m.title?.trim() || m.place.trim() || m.participants.trim() || m.notes.trim() || (m.date.trim() && !m.date.trim().startsWith(todayLabel())));
}

export function metaToContext(m: JobMeta): string {
  const lines: string[] = [];
  if (m.title?.trim()) lines.push(t("meta.ctxTitle", { v: m.title.trim() }));
  if (m.date.trim()) lines.push(t("meta.ctxDate", { v: m.date.trim() }));
  if (m.place.trim()) lines.push(t("meta.ctxPlace", { v: m.place.trim() }));
  if (m.participants.trim()) {
    const people = m.participants.split(/\n|,|;/).map((x) => x.trim()).filter(Boolean);
    lines.push(t("meta.ctxParticipants", { v: people.join(", ") }));
  }
  if (m.notes.trim()) lines.push(t("meta.ctxNotes", { v: m.notes.trim() }));
  return lines.join("\n");
}

export function metaFilled(m: JobMeta): boolean {
  return !!(m.title?.trim() || m.date.trim() || m.place.trim() || m.participants.trim() || m.notes.trim());
}

/** Resultado de guardar un trabajo en Iurefficient (carpeta WebDAV, proyecto o CRM). */
export interface IureSaved {
  /**
   * Instancia (`host[:puerto]`) donde quedó. La minuta, el resumen y los compromisos
   * se piden a ella aunque Ajustes ya use otra. Los trabajos guardados antes no la
   * tienen: van a la de Ajustes.
   */
  instance?: string;
  /** Carpeta WebDAV, o etiqueta del destino (p. ej. «Proyecto EXP-001 · Cliente»). */
  folder: string;
  webUrl: string;
  files: string[];
  savedAt: number;
  mode?: "webdav" | "case" | "crm";
  caseId?: string;
  caseTitle?: string;
  documents?: IureDocRef[];
  crm?: { kind: IureCrmKind; id: string; name: string; activityId: string | null };
  timeEntryId?: string | null;
  /** Documentos generados con el motor de Iurefficient (minuta, resumen…). */
  composed?: ComposedDoc[];
}

export interface ComposedDoc {
  taskId: string;
  blueprintId: string;
  blueprintName: string;
  genre: string;
  documentId: string | null;
  link: string | null;
  /** Copia local descargada a la carpeta de salida. */
  localPath: string | null;
  state: string;
  section: string | null;
  current: number;
  total: number;
  error: string | null;
  startedAt: number;
}

export interface Job {
  id: string;
  path: string;
  name: string;
  sizeBytes: number;
  durationSecs: number | null;
  status: JobStatus;
  percent: number;
  error?: string;
  result?: TranscriptResult;
  liveSegments: Segment[];
  summary: DocState;
  minutes: DocState;
  meta: JobMeta;
  iure?: IureSaved;
  iureUpload?: { fileName: string; index: number; totalFiles: number; sent: number; total: number } | null;
  /** Grabación con micrófono y sistema: [tú, interlocutor] para identificar hablantes. */
  speakerNames?: [string, string];
  startedAt?: number;
  finishedAt?: number;
  /** Con `status: "external"`: qué hace el otro proceso con este archivo. */
  external?: "recording" | "transcribing";
  /** Último registro del buzón aplicado (ms), para dar por perdido un `external` viejo. */
  updatedAt?: number;
}

export interface Toast {
  id: number;
  kind: "info" | "success" | "error";
  text: string;
}

export interface DownloadState {
  downloaded: number;
  total: number | null;
}

export const app = $state({
  ready: false,
  view: "transcribe" as View,
  settings: null as Settings | null,
  sys: null as SystemInfo | null,
  models: [] as ModelInfo[],
  jobs: [] as Job[],
  selectedJobId: null as string | null,
  running: false,
  dragging: false,
  downloads: {} as Record<string, DownloadState>,
  toasts: [] as Toast[],
  now: Date.now(),
  devices: null as DeviceList | null,
  recording: { active: false, elapsedSecs: 0, micLevel: 0, sysLevel: 0, path: null, error: null, livePendingSecs: 0, live: false, paused: false } as RecordingStatus,
  /** Segmentos transcritos en vivo durante la grabación actual. */
  liveSegments: [] as Segment[],
  recordingBusy: false,
  /** Detalles capturados durante la grabación; se adjuntan al trabajo al detenerla. */
  pendingMeta: freshPendingMeta(),
  /** Sesión REST con Iurefficient (null = no comprobada todavía). */
  iureSession: null as IureSessionStatus | null,
  /** Versión nueva disponible en GitHub, si se detectó. */
  updateNotice: null as { version: string; url: string } | null,
  /** La GPU de esta máquina no sirve para esta variante (CUDA/Vulkan); se sugiere la versión sin GPU. */
  gpuNotice: null as GpuNotice | null,
  /** Apps de Iurefficient en este equipo (null = sin consultar). */
  apps: null as AppStatus[] | null,
  /** Unidades de IureDav configuradas en este equipo. */
  davMounts: [] as DavMount[],
  /** Modelos de identificación de hablantes descargados (null = sin consultar). */
  diarReady: null as boolean | null,
  /** Trabajos a los que se les está identificando hablantes. */
  diarizing: {} as Record<string, boolean>,
  /** Instrucciones predeterminadas de resumen y minuta en el idioma actual. */
  defaultPrompts: { summary: "", minutes: "" },
});

export function appStatus(id: AppId): AppStatus | undefined {
  return app.apps?.find((a) => a.id === id);
}

/** Refresca el estado de las apps; con red consulta también la última versión en GitHub. */
export async function refreshApps(withNetwork: boolean): Promise<void> {
  try {
    app.apps = await api.appsStatus(withNetwork);
  } catch (e) {
    console.warn("apps_status:", e);
  }
  try {
    app.davMounts = await api.iuredavMounts();
  } catch {
    app.davMounts = [];
  }
}

/** Abre un archivo con iureditor; si no está instalada, ofrece descargarla. */
export async function openWithEditor(path: string): Promise<void> {
  const ed = appStatus("editor");
  if (ed && !ed.installed) {
    const { ask } = await import("@tauri-apps/plugin-dialog");
    const go = await ask(t("toast.editorMissing"), { title: "IureTranscribe", kind: "info", okLabel: t("toast.download"), cancelLabel: t("toast.cancel") });
    if (go) openUrl(ed.downloadUrl).catch(() => {});
    return;
  }
  try {
    await api.openWithApp("editor", path);
  } catch (e) {
    toast(String(e), "error", 6000);
  }
}

/**
 * Argumentos de arranque o de una segunda instancia: rutas de archivo (se agregan a
 * la cola) o enlaces `iuretranscribe://` (`transcribe?path=…`, `record`, `settings`).
 */
let launchChain: Promise<void> = Promise.resolve();
export function handleLaunchArgs(args: string[]): Promise<void> {
  // En serie: dos entregas casi simultáneas (arranque + segunda instancia) no
  // deben encolar el mismo archivo dos veces.
  launchChain = launchChain.then(() => handleLaunchArgsNow(args)).catch((e) => console.warn("launch-args:", e));
  return launchChain;
}
async function handleLaunchArgsNow(args: string[]): Promise<void> {
  const paths: string[] = [];
  for (const raw of args) {
    if (!raw) continue;
    if (raw.startsWith("iuretranscribe:")) {
      let u: URL;
      try {
        u = new URL(raw);
      } catch {
        continue;
      }
      // «iuretranscribe://record/start?…» o «iuretranscribe:record/start»: acción y subacción
      const [action = "", sub = ""] = (u.host + u.pathname).replace(/^\/+|\/+$/g, "").toLowerCase().split("/");
      if ((action === "record" || action === "grabar") && sub) {
        app.view = "record";
        await recordFromLink(sub, u.searchParams);
      } else if (action === "record" || action === "grabar") app.view = "record";
      else if (action === "settings" || action === "ajustes") app.view = "settings";
      else if (action === "models" || action === "modelos") app.view = "models";
      else if (action === "open" || action === "abrir") {
        // «iuretranscribe://open?path=…»: muestra esa grabación, sin volver a transcribirla.
        for (const p of u.searchParams.getAll("path")) await openRecording(p);
      } else {
        for (const p of u.searchParams.getAll("path")) paths.push(p);
        if (!u.searchParams.has("path")) app.view = "transcribe";
      }
    } else if (/^file:/i.test(raw)) {
      try {
        paths.push(decodeURIComponent(new URL(raw).pathname));
      } catch {
        /* ignorar */
      }
    } else {
      paths.push(raw);
    }
  }
  if (paths.length) {
    app.view = "transcribe";
    const added = await addFiles(paths);
    // Quien abre con IureTranscribe quiere transcribir: arranca la cola si está libre.
    if (added.length && !app.running) void startQueue();
  }
}

/** Acciones de grabación por enlace: `start`/`iniciar` (con `participants`, `place`, `notes` opcionales) y `stop`/`detener`, `pause`/`pausar` y `resume`/`reanudar`. */
async function recordFromLink(sub: string, q: URLSearchParams): Promise<void> {
  // al abrir en frío por el enlace, la configuración puede no haber cargado todavía
  for (let i = 0; i < 40 && !app.settings; i++) await new Promise((r) => setTimeout(r, 100));
  if (sub === "start" || sub === "iniciar") {
    if (app.recording.active) return;
    const meta = { ...app.pendingMeta };
    const people = q.getAll("participants").flatMap((p) => p.split(",")).map((p) => p.trim()).filter(Boolean);
    if (people.length) meta.participants = people.join("\n");
    if (q.get("place")) meta.place = q.get("place")!;
    if (q.get("notes")) meta.notes = q.get("notes")!;
    app.pendingMeta = meta;
    await startRecording();
  } else if (sub === "stop" || sub === "detener") {
    await stopRecording();
  } else if (sub === "pause" || sub === "pausar") {
    await setRecordingPaused(true);
  } else if (sub === "resume" || sub === "reanudar") {
    await setRecordingPaused(false);
  }
}

let toastSeq = 0;
let stopRequested = false;
let notifyOk: boolean | null = null;

/** Notificación del sistema (además del aviso dentro de la app), si el usuario lo permite. */
export async function notify(title: string, body: string) {
  try {
    if (notifyOk === null) {
      notifyOk = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    }
    if (notifyOk && !document.hasFocus()) sendNotification({ title, body });
  } catch {
    /* sin notificaciones del sistema */
  }
}

export function toast(text: string, kind: Toast["kind"] = "info", ms = 4500) {
  const id = ++toastSeq;
  app.toasts.push({ id, kind, text });
  setTimeout(() => {
    const i = app.toasts.findIndex((t) => t.id === id);
    if (i >= 0) app.toasts.splice(i, 1);
  }, ms);
}

export function applyTheme() {
  const pref = app.settings?.theme ?? "system";
  const dark = pref === "dark" || (pref === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

/** Forma en que se guardan los trabajos en disco (sin segmentos en vivo). */
type StoredJob = Omit<Job, "liveSegments">;

function serializeJobs(): string {
  const stored: StoredJob[] = app.jobs.map((j) => ({
    id: j.id,
    path: j.path,
    name: j.name,
    sizeBytes: j.sizeBytes,
    durationSecs: j.durationSecs,
    status: isActive(j) ? "queued" : j.status,
    percent: isActive(j) ? 0 : j.percent,
    error: j.error,
    result: j.result,
    summary: j.summary.status === "loading" ? { status: "idle" } : j.summary,
    minutes: j.minutes.status === "loading" ? { status: "idle" } : j.minutes,
    meta: { title: j.meta.title || undefined, participants: j.meta.participants, date: j.meta.date, place: j.meta.place, notes: j.meta.notes },
    iure: j.iure,
    speakerNames: j.speakerNames,
    startedAt: j.startedAt,
    finishedAt: j.finishedAt,
    external: j.status === "external" ? j.external : undefined,
    updatedAt: j.updatedAt,
  }));
  return JSON.stringify(stored);
}

let persistTimer: ReturnType<typeof setTimeout> | undefined;
function startPersistence() {
  $effect.root(() => {
    $effect(() => {
      const json = serializeJobs(); // lee sólo los campos persistidos → se re-ejecuta cuando cambian
      clearTimeout(persistTimer);
      persistTimer = setTimeout(() => api.saveJobs(json).catch((e) => console.error("saveJobs", e)), 400);
    });
  });
}

async function restoreJobs() {
  let stored: StoredJob[] = [];
  try {
    stored = JSON.parse(await api.loadJobs());
  } catch (e) {
    console.error("loadJobs", e);
    return;
  }
  if (!Array.isArray(stored) || !stored.length) return;
  const jobs: Job[] = stored.map((j) => ({
    ...j,
    iure: j.iure && j.iure.composed && !Array.isArray(j.iure.composed) ? { ...j.iure, composed: [j.iure.composed as unknown as ComposedDoc] } : j.iure,
    // Un «external» sin noticias en horas: el otro proceso terminó sin avisar (se cerró IureDesk…).
    status: isActive(j as Job) || (j.status === "external" && Date.now() - (j.updatedAt ?? 0) > EXTERNAL_STALE_MS) ? "queued" : j.status,
    liveSegments: [],
    summary: j.summary ?? { status: "idle" },
    minutes: j.minutes ?? { status: "idle" },
    meta: { ...emptyMeta(), ...(j.meta ?? {}) },
  }));
  // Recupera resumen/minuta que ya existan en disco (p. ej. tras un reinicio).
  await Promise.all(
    jobs
      .filter((j) => j.result && (j.summary.status !== "done" || j.minutes.status !== "done"))
      .map(async (j) => {
        try {
          const docs = await api.loadDocuments(j.result!.outputDir, j.result!.baseName);
          if (docs.summary && j.summary.status !== "done") j.summary = { status: "done", content: docs.summary.content, path: docs.summary.path };
          if (docs.minutes && j.minutes.status !== "done") j.minutes = { status: "done", content: docs.minutes.content, path: docs.minutes.path };
        } catch { /* sin documentos */ }
      }),
  );
  app.jobs = jobs;
  app.selectedJobId = [...jobs].reverse().find((j) => j.status === "done")?.id ?? jobs.at(-1)?.id ?? null;
  const interrupted = stored.filter((j) => isActive(j as Job)).length;
  if (interrupted) toast(tn("toast.interrupted", interrupted), "info", 7000);
}

// ---------------------------------------------------------------------------
// Buzón de trabajos: lo que se graba o transcribe por MCP (p. ej. desde IureDesk)
// ---------------------------------------------------------------------------

/** Tras este tiempo sin noticias, un trabajo `external` se da por terminado sin resultado. */
const EXTERNAL_STALE_MS = 12 * 3600 * 1000;
/** Registros que devuelve `inbox_take` como mucho (igual que `inbox::MAX_BATCH`). */
const INBOX_BATCH = 100;
let restored = false;
let inboxRun: Promise<void> | null = null;

/**
 * Incorpora a la lista lo que dejó el servidor MCP en el buzón. Guarda `jobs.json` y sólo
 * entonces borra los registros aplicados: si la app se cierra a medias, se repiten (son
 * idempotentes) en vez de perderse. Una sola pasada a la vez.
 */
export function mergeInbox(): Promise<void> {
  if (!restored) return Promise.resolve();
  if (!inboxRun) {
    inboxRun = mergeInboxNow()
      .catch((e) => console.warn("inbox:", e))
      .finally(() => {
        inboxRun = null;
      });
  }
  return inboxRun;
}

async function mergeInboxNow(): Promise<void> {
  const finished: string[] = [];
  for (let pass = 0; pass < 20; pass++) {
    const entries = await api.inboxTake();
    if (!entries.length) break;
    for (const e of entries) {
      try {
        if (await applyInboxRecord(e.record)) finished.push(e.record.name ?? fileName(e.record.path));
      } catch (err) {
        console.warn("inbox record:", err);
      }
    }
    clearTimeout(persistTimer);
    await api.saveJobs(serializeJobs());
    await api.inboxAck(entries.map((e) => e.file));
    if (entries.length < INBOX_BATCH) break;
  }
  if (finished.length) toast(tn("toast.inboxDone", finished.length, { name: finished[0] }), "success", 6000);
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

/** Agrega un trabajo a la lista y devuelve el de la lista (el reactivo). */
function pushJob(job: Job): Job {
  app.jobs.push(job);
  return app.jobs[app.jobs.length - 1];
}

function newJob(path: string, name: string, sizeBytes: number, durationSecs: number | null, meta: JobMeta = emptyMeta()): Job {
  return { id: crypto.randomUUID(), path, name, sizeBytes, durationSecs, status: "queued", percent: 0, liveSegments: [], summary: { status: "idle" }, minutes: { status: "idle" }, meta };
}

/** Trabajo terminado a partir de lo que ya está en el disco. */
function jobFromDisk(d: DiskJob): Job {
  const job = newJob(d.path, d.name, d.sizeBytes, d.durationSecs, { ...emptyMeta(), date: "" });
  job.status = "done";
  job.percent = 100;
  job.result = { ...d.result, jobId: job.id };
  if (d.summary) job.summary = { status: "done", content: d.summary.content, path: d.summary.path };
  if (d.minutes) job.minutes = { status: "done", content: d.minutes.content, path: d.minutes.path };
  return job;
}

async function loadDocInto(job: Job, kind: DocKind, path: string): Promise<void> {
  try {
    const content = await api.readTextFile(path);
    const doc: DocState = { status: "done", content, path };
    if (kind === "summary") job.summary = doc;
    else job.minutes = doc;
  } catch (e) {
    console.warn("inbox doc:", e);
  }
}

/** Aplica un registro del buzón. Devuelve true si el trabajo acaba de quedar transcrito. */
async function applyInboxRecord(r: InboxRecord): Promise<boolean> {
  if (!r || typeof r.path !== "string" || !r.path) return false;
  const res = r.result;
  let job =
    app.jobs.find((j) => j.path === r.path) ??
    (res ? app.jobs.find((j) => j.result && j.result.outputDir === res.outputDir && j.result.baseName === res.baseName) : undefined);
  // La ventana lo está transcribiendo ella misma: su resultado manda.
  if (job && isActive(job)) return false;
  if (!job) {
    if (!r.status && !res) {
      // Sólo trae un documento (resumen o minuta): el trabajo sale del disco.
      const d = await api.jobFromDisk(r.path).catch(() => null);
      if (!d) return false;
      job = pushJob(jobFromDisk(d));
    } else {
      job = pushJob(newJob(r.path, r.name || fileName(r.path), r.sizeBytes ?? 0, r.durationSecs ?? null));
    }
  }
  const at = r.at || Date.now();
  if (r.sizeBytes) job.sizeBytes = r.sizeBytes;
  if (typeof r.durationSecs === "number") job.durationSecs = r.durationSecs;
  if (r.meta) {
    const m = r.meta;
    if (m.title?.trim()) job.meta.title = m.title;
    if (m.date?.trim()) job.meta.date = m.date;
    if (m.place?.trim()) job.meta.place = m.place;
    if (m.participants?.trim()) job.meta.participants = m.participants;
    if (m.notes?.trim()) job.meta.notes = m.notes;
  }
  job.updatedAt = at;
  let finished = false;
  switch (r.status) {
    case "recording":
    case "transcribing":
      job.status = "external";
      job.external = r.status;
      job.percent = 0;
      job.error = undefined;
      job.startedAt = at;
      job.finishedAt = undefined;
      break;
    case "recorded":
      // Grabado y sin transcribir todavía (lo hará quien grabó, o el usuario desde aquí).
      if (job.status === "external") {
        job.status = "queued";
        job.external = undefined;
      }
      break;
    case "error":
      // Si ya tenía una transcripción (se repetía por MCP), se conserva la anterior.
      if (job.result) job.status = "done";
      else {
        job.status = /cancel/i.test(r.error ?? "") ? "cancelled" : "error";
        job.error = r.error;
      }
      job.external = undefined;
      job.finishedAt = at;
      break;
    case "done": {
      // Sin segmentos en el registro (era demasiado grande): se leen del disco.
      const result = res ?? (await api.jobFromDisk(job.path).catch(() => null))?.result ?? null;
      if (result) {
        job.result = { ...result, jobId: job.id };
        job.status = "done";
        job.percent = 100;
        if (result.audioSecs) job.durationSecs = result.audioSecs;
        job.finishedAt = at;
        job.startedAt = at - (result.elapsedSecs || 0) * 1000;
        job.error = undefined;
        finished = true;
      } else if (job.status === "external") {
        job.status = "queued";
      }
      job.external = undefined;
      break;
    }
  }
  if (r.summaryPath) await loadDocInto(job, "summary", r.summaryPath);
  if (r.minutesPath) await loadDocInto(job, "minutes", r.minutesPath);
  if (!app.selectedJobId) app.selectedJobId = job.id;
  return finished;
}

/** `iuretranscribe://open?path=…`: selecciona esa grabación; si no está en la lista, la toma del disco. */
async function openRecording(path: string): Promise<void> {
  await mergeInbox();
  let job = app.jobs.find((j) => j.path === path);
  if (!job) {
    const d = await api.jobFromDisk(path).catch(() => null);
    if (d) job = pushJob(jobFromDisk(d));
    else {
      // Sin transcripción todavía: queda en la cola, sin arrancarla.
      const [added] = await addFiles([path]);
      if (added && !added.sizeBytes && added.durationSecs == null) {
        removeJob(added.id);
      } else job = added;
    }
    if (!job) {
      toast(t("toast.openNotFound", { path }), "error", 8000);
      return;
    }
  } else if (job.result && (job.summary.status !== "done" || job.minutes.status !== "done")) {
    try {
      const docs = await api.loadDocuments(job.result.outputDir, job.result.baseName);
      if (docs.summary && job.summary.status !== "done") job.summary = { status: "done", content: docs.summary.content, path: docs.summary.path };
      if (docs.minutes && job.minutes.status !== "done") job.minutes = { status: "done", content: docs.minutes.content, path: docs.minutes.path };
    } catch {
      /* sin documentos */
    }
  }
  app.view = "transcribe";
  app.selectedJobId = job.id;
}

/** Toma del backend el idioma resuelto de la interfaz y las instrucciones predeterminadas. */
export async function refreshLanguage() {
  try {
    setLang(await api.uiLanguage());
  } catch (e) {
    console.warn("ui_language:", e);
  }
  try {
    app.defaultPrompts = await api.defaultPrompts();
  } catch (e) {
    console.warn("default_prompts:", e);
  }
}

export async function init() {
  await refreshLanguage();
  const [settings, sys, models] = await Promise.all([api.getSettings(), api.systemInfo(), api.listModels()]);
  app.settings = settings;
  app.sys = sys;
  app.models = models;
  applyTheme();
  await restoreJobs();
  startPersistence();
  restored = true;
  // Lo grabado o transcrito por MCP mientras la ventana estaba cerrada, y lo que llegue después.
  await mergeInbox();
  setInterval(() => void mergeInbox(), 4000);
  window.addEventListener("focus", () => void mergeInbox());
  refreshIureSession();
  refreshDiarReady();
  // Si se inició sesión en otra app de Iurefficient, al volver a esta ventana se toma
  // del llavero compartido sin reiniciar.
  window.addEventListener("focus", () => {
    if (!app.iureSession?.loggedIn) refreshIureSession();
  });
  if (settings.checkUpdates && !sys.fromStore) {
    setTimeout(() => {
      import("./updater").then((m) => m.checkForUpdates(true)).catch(() => {});
    }, 6000);
  }
  pollRecording().then(() => {
    if (app.recording.active && !pollTimer) pollTimer = setInterval(pollRecording, 250);
  });
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", applyTheme);

  await listen<ProgressEvent>("job-progress", (e) => {
    const job = app.jobs.find((j) => j.id === e.payload.jobId);
    if (!job || job.status === "done" || job.status === "error" || job.status === "cancelled") return;
    job.status = e.payload.stage;
    job.percent = e.payload.percent;
  });
  await listen<SegmentEvent>("job-segment", (e) => {
    const job = app.jobs.find((j) => j.id === e.payload.jobId);
    if (job && job.status !== "done") job.liveSegments.push(e.payload.segment);
  });
  await listen<DownloadProgress>("model-download-progress", (e) => {
    const p = e.payload;
    if (p.id.startsWith("diar-")) {
      // Los dos modelos de hablantes se descargan juntos: el aviso lo da downloadDiarModels.
      if (p.status === "downloading") app.downloads[p.id] = { downloaded: p.downloaded, total: p.total };
      else delete app.downloads[p.id];
      return;
    }
    if (p.status === "downloading") {
      app.downloads[p.id] = { downloaded: p.downloaded, total: p.total };
    } else {
      delete app.downloads[p.id];
      refreshModels();
      const name = app.models.find((m) => m.id === p.id)?.name ?? p.id;
      if (p.status === "done") toast(t("models.downloaded", { name }), "success");
      else if (p.status === "error") toast(t("models.downloadError", { name, error: p.message ?? "" }), "error", 8000);
    }
  });
  await listen<IureUploadProgress>("iure-upload-progress", (e) => {
    const job = app.jobs.find((j) => j.id === e.payload.jobId);
    if (job) job.iureUpload = { fileName: e.payload.fileName, index: e.payload.index, totalFiles: e.payload.totalFiles, sent: e.payload.sent, total: e.payload.total };
  });
  await listen<Segment>("live-segment", (e) => {
    app.liveSegments.push(e.payload);
  });
  await listen<string>("gpu-probe", () => {
    toast(t("toast.gpuProbe"), "info", 8000);
  });
  await listen<GpuNotice>("gpu-notice", (e) => {
    const first = !app.gpuNotice;
    app.gpuNotice = e.payload;
    if (first) toast(e.payload.message, e.payload.level === "none" ? "error" : "info", 15000);
  });
  await getCurrentWebview().onDragDropEvent((event) => {
    const t = event.payload.type;
    if (t === "enter" || t === "over") app.dragging = true;
    else if (t === "leave") app.dragging = false;
    else if (t === "drop") {
      app.dragging = false;
      addFiles(event.payload.paths);
    }
  });
  setInterval(() => (app.now = Date.now()), 1000);
  app.ready = true;
  // Apps hermanas y unidades de IureDav (sin red); archivos o enlaces con los que se abrió.
  refreshApps(false);
  await listen<string[]>("launch-args", (e) => void handleLaunchArgs(e.payload));
  try {
    const { getCurrent, onOpenUrl } = await import("@tauri-apps/plugin-deep-link");
    await onOpenUrl((urls) => void handleLaunchArgs(urls));
    const current = await getCurrent();
    if (current?.length) void handleLaunchArgs(current);
    else void api.launchArgs().then((a) => { if (a.length) void handleLaunchArgs(a); });
  } catch (e) {
    console.warn("deep-link:", e);
    void api.launchArgs().then((a) => { if (a.length) void handleLaunchArgs(a); });
  }
}

export async function refreshModels() {
  app.models = await api.listModels();
}

export async function saveSettings(patch: Partial<Settings>) {
  if (!app.settings) return;
  Object.assign(app.settings, patch);
  applyTheme();
  try {
    await api.saveSettings($state.snapshot(app.settings));
  } catch (e) {
    toast(t("toast.settingsFailed", { error: String(e) }), "error");
  }
  if ("uiLanguage" in patch) {
    // El backend ya cambió de idioma: se recargan los textos que vienen de él.
    await refreshLanguage();
    await refreshModels().catch(() => {});
    if (app.devices) await loadDevices();
    if (app.apps) void refreshApps(true);
  }
}

export function selectedModel(): ModelInfo | undefined {
  return app.models.find((m) => m.id === app.settings?.modelId);
}

export function downloadedModels(): ModelInfo[] {
  return app.models.filter((m) => m.downloaded);
}

export async function addFiles(paths: string[]): Promise<Job[]> {
  const fresh = paths.filter((p) => !app.jobs.some((j) => j.path === p));
  if (!fresh.length) return [];
  const probes = await api.probeFiles(fresh);
  let skipped = 0;
  const added: Job[] = [];
  for (const p of probes) {
    if (!p.supported) {
      skipped++;
      continue;
    }
    added.push({
      id: crypto.randomUUID(),
      path: p.path,
      name: p.name,
      sizeBytes: p.sizeBytes,
      durationSecs: p.durationSecs,
      status: "queued",
      percent: 0,
      liveSegments: [],
      summary: { status: "idle" },
      minutes: { status: "idle" },
      meta: emptyMeta(),
    });
  }
  app.jobs.push(...added);
  if (!app.selectedJobId && app.jobs.length) app.selectedJobId = app.jobs.at(-1)!.id;
  if (skipped) toast(tn("toast.skipped", skipped), "error");
  app.view = "transcribe";
  return app.jobs.filter((j) => added.some((a) => a.id === j.id));
}

// ---------------------------------------------------------------------------
// Grabación
// ---------------------------------------------------------------------------
let pollTimer: ReturnType<typeof setInterval> | undefined;

export async function loadDevices() {
  try {
    app.devices = await api.listAudioDevices();
  } catch (e) {
    toast(t("record.devicesFailed", { error: String(e) }), "error");
  }
}

async function pollRecording() {
  try {
    const prevError = app.recording.error;
    app.recording = await api.recordingStatus();
    // Avisa aunque no estés en la vista de grabación (p. ej. el disco se llenó).
    if (app.recording.active && app.recording.error && app.recording.error !== prevError) toast(app.recording.error, "error", 12000);
  } catch {
    /* ignorar */
  }
  if (!app.recording.active) stopPolling();
}

function stopPolling() {
  if (pollTimer) clearInterval(pollTimer);
  pollTimer = undefined;
}

/** Nombres para etiquetar [micrófono, sistema] a partir de tu nombre y los asistentes capturados. */
export function speakerNames(meta: JobMeta = app.pendingMeta): [string, string] {
  const me = myName();
  const others = otherParticipants(meta, me);
  const other = others.length === 1 ? others[0].split(" ").slice(0, 2).join(" ") : t("record.otherParty");
  return [me, other];
}

export function myName(): string {
  const s = app.settings;
  return (s?.myName?.trim() || app.iureSession?.name?.trim() || t("record.me")).split(" ").slice(0, 2).join(" ");
}

function participants(meta: JobMeta): string[] {
  return meta.participants
    .split(/\n|,|;/)
    .map((x) => x.trim())
    .filter(Boolean);
}

/** Asistentes capturados que no eres tú. */
function otherParticipants(meta: JobMeta, me = myName()): string[] {
  return participants(meta).filter((x) => !x.toLowerCase().includes(me.toLowerCase().split(" ")[0]));
}

/** Texto de un segmento con el hablante como prefijo. */
export function segmentLine(s: Segment): string {
  return s.speaker ? `${s.speaker}: ${s.text.trim()}` : s.text.trim();
}

export async function startRecording() {
  if (app.recordingBusy || app.recording.active) return;
  app.recordingBusy = true;
  app.liveSegments = [];
  refreshPendingDate(true);
  try {
    const split = !!app.settings?.speakerSplit && !!app.settings?.recordMic && !!app.settings?.recordSystem;
    const info = await api.startRecording(split ? speakerNames() : null);
    if (info.liveNote) toast(info.liveNote, "info", 7000);
    await pollRecording();
    if (!pollTimer) pollTimer = setInterval(pollRecording, 250);
  } catch (e) {
    toast(String(e), "error", 8000);
  } finally {
    app.recordingBusy = false;
  }
}

/** Pausa o reanuda la grabación en curso. */
export async function setRecordingPaused(paused: boolean) {
  if (app.recordingBusy || !app.recording.active || app.recording.paused === paused) return;
  try {
    await api.pauseRecording(paused);
    app.recording.paused = paused;
  } catch (e) {
    toast(String(e), "error", 6000);
  }
}

export async function stopRecording() {
  if (app.recordingBusy || !app.recording.active) return;
  app.recordingBusy = true;
  stopPolling();
  try {
    const recordingStartedAt = Date.now() - app.recording.elapsedSecs * 1000;
    const wasLive = app.recording.live;
    const res = await api.stopRecording();
    app.recording = { active: false, elapsedSecs: 0, micLevel: 0, sysLevel: 0, path: null, error: null, livePendingSecs: 0, live: false, paused: false };
    const [job] = await addFiles([res.path]);
    const live = app.liveSegments.map((s) => ({ ...s }));
    app.liveSegments = [];
    if (job) {
      job.meta = { ...app.pendingMeta };
      job.liveSegments = live;
      // Con las dos fuentes se guardó el canal del sistema: tú quedas aparte al identificar hablantes.
      if (app.settings?.recordMic && app.settings?.recordSystem) job.speakerNames = speakerNames(job.meta);
      app.selectedJobId = job.id;
    }
    app.pendingMeta = freshPendingMeta();
    toast(t("record.saved", { secs: Math.round(res.durationSecs) }), "success");
    if (res.warning) toast(res.warning, "error", 20000);
    const s = app.settings;
    if (job && wasLive && live.length && s?.liveIsFinal) {
      // La transcripción en vivo es el resultado final: se escriben las salidas sin repetir.
      await finalizeFromLive(job, live, res.durationSecs, (Date.now() - recordingStartedAt) / 1000);
    } else if (s?.autoTranscribeRecording) {
      await startQueue();
    }
  } catch (e) {
    app.recording = { active: false, elapsedSecs: 0, micLevel: 0, sysLevel: 0, path: null, error: null, livePendingSecs: 0, live: false, paused: false };
    toast(String(e), "error", 9000);
  } finally {
    app.recordingBusy = false;
  }
}

export function removeJob(id: string) {
  const i = app.jobs.findIndex((j) => j.id === id);
  if (i < 0) return;
  const job = app.jobs[i];
  if (isActive(job)) return;
  app.jobs.splice(i, 1);
  if (app.selectedJobId === id) app.selectedJobId = app.jobs.at(-1)?.id ?? null;
}

export function clearFinished() {
  app.jobs = app.jobs.filter((j) => isActive(j) || j.status === "queued" || j.status === "external");
  if (!app.jobs.some((j) => j.id === app.selectedJobId)) app.selectedJobId = app.jobs.at(-1)?.id ?? null;
}

export function retryJob(id: string) {
  const job = app.jobs.find((j) => j.id === id);
  if (!job || isActive(job)) return;
  job.status = "queued";
  job.percent = 0;
  job.error = undefined;
  job.result = undefined;
  job.liveSegments = [];
  job.summary = { status: "idle" };
  job.minutes = { status: "idle" };
}

export function isActive(job: Job): boolean {
  return job.status === "decoding" || job.status === "loading" || job.status === "transcribing";
}

export function queuedCount(): number {
  return app.jobs.filter((j) => j.status === "queued").length;
}

export async function startQueue() {
  if (app.running) return;
  const model = selectedModel();
  if (!model?.downloaded) {
    toast(t("toast.downloadModelFirst"), "error");
    app.view = "models";
    return;
  }
  app.running = true;
  stopRequested = false;
  let done = 0;
  try {
    while (!stopRequested) {
      const job = app.jobs.find((j) => j.status === "queued");
      if (!job) break;
      await runJob(job);
      done++;
    }
  } finally {
    app.running = false;
  }
  if (done > 0 && !stopRequested) notify("IureTranscribe", tn("toast.transcriptionDone", done));
}

export function stopQueue() {
  stopRequested = true;
  for (const job of app.jobs) if (isActive(job)) api.cancelJob(job.id);
}

export async function cancelJob(id: string) {
  const job = app.jobs.find((j) => j.id === id);
  if (job && isActive(job)) await api.cancelJob(id);
}

async function runJob(job: Job) {
  job.status = "decoding";
  job.percent = 0;
  job.liveSegments = [];
  job.error = undefined;
  job.startedAt = Date.now();
  if (!app.selectedJobId || !app.jobs.some((j) => j.id === app.selectedJobId && isActive(j))) app.selectedJobId = job.id;
  try {
    const result = await api.transcribeFile(job.id, job.path);
    job.result = result;
    job.durationSecs = result.audioSecs;
    job.status = "done";
    job.percent = 100;
    job.finishedAt = Date.now();
    const s = app.settings;
    if (s?.autoDiarize && app.diarReady) await diarizeJob(job, true);
    if (s?.autoSummary) await generateDoc(job, "summary");
    if (s?.autoMinutes) await generateDoc(job, "minutes");
  } catch (e) {
    const msg = String(e);
    job.finishedAt = Date.now();
    job.status = /cancel/i.test(msg) ? "cancelled" : "error";
    job.error = msg;
    if (job.status === "error") toast(t("toast.jobError", { name: job.name, error: msg }), "error", 8000);
  }
}

async function finalizeFromLive(job: Job, segments: Segment[], audioSecs: number, elapsedSecs: number) {
  job.status = "decoding";
  try {
    const result = await api.saveLiveTranscript(job.id, job.path, segments, audioSecs, elapsedSecs);
    job.result = result;
    job.durationSecs = result.audioSecs;
    job.status = "done";
    job.percent = 100;
    job.startedAt = Date.now() - elapsedSecs * 1000;
    job.finishedAt = Date.now();
    const s = app.settings;
    if (s?.autoDiarize && app.diarReady) await diarizeJob(job, true);
    if (s?.autoSummary) await generateDoc(job, "summary");
    if (s?.autoMinutes) await generateDoc(job, "minutes");
  } catch (e) {
    job.status = "queued";
    toast(t("toast.liveSaveFailed", { error: String(e) }), "error", 8000);
    await startQueue();
  }
}

/** Comprueba (sin bloquear) si hay sesión REST válida con la instancia. */
export async function refreshIureSession() {
  // La sesión REST sólo necesita instancia y correo; la contraseña WebDAV se crea después
  // con la sesión (en un equipo nuevo todavía no existe).
  const s = app.settings;
  if (!s?.iureDomain.trim() || !s.iureEmail.trim()) {
    app.iureSession = { loggedIn: false, name: null, email: null, crm: false, terminology: null, error: null };
    return;
  }
  try {
    app.iureSession = await api.iureSessionStatus();
  } catch (e) {
    app.iureSession = { loggedIn: false, name: null, email: null, crm: false, terminology: null, error: String(e) };
  }
}

export function iureLoggedIn(): boolean {
  return !!app.iureSession?.loggedIn;
}

/** Etiquetas de la instancia («proyecto»/«caso», «cliente»/«paciente»), capitalizadas. */
export function term(key: "case" | "cases" | "client" | "clients"): string {
  const terms = app.iureSession?.terminology;
  const v = terms?.[key] || t(`term.${key}` as Key);
  return v.charAt(0).toUpperCase() + v.slice(1);
}

/** Horas de la reunión redondeadas a cuartos, a partir de la duración del audio. */
export function suggestedHours(job: Job): number {
  const secs = job.result?.audioSecs ?? job.durationSecs ?? 0;
  return Math.max(0.25, Math.round((secs / 3600) * 4) / 4);
}

/** `instance`: la del proyecto elegido (con varias conectadas puede no ser la de Ajustes). */
export async function saveToCase(job: Job, caseId: string, caseTitle: string, includeMedia: boolean, hours: number | null, instance?: string): Promise<boolean> {
  const files = iureFilesFor(job, includeMedia);
  if (!files.length) {
    toast(t("toast.nothingToUpload"), "error");
    return false;
  }
  job.iureUpload = { fileName: "", index: 0, totalFiles: files.length, sent: 0, total: 0 };
  try {
    const transcriptPath = transcriptPathOf(job);
    const res = await api.iureUploadToCase({ jobId: job.id, caseId, files, transcriptPath, hours, hoursDescription: hours ? t("toast.meeting", { name: job.name }) : null, instance: instance ?? null });
    job.iure = { instance: res.instance, mode: "case", folder: caseTitle, webUrl: res.webUrl, files: res.documents.map((d) => d.fileName), savedAt: Date.now(), caseId, caseTitle, documents: res.documents, timeEntryId: res.timeEntryId, composed: [] };
    toast(tn("toast.savedToCase", res.documents.length, { title: caseTitle, hours: res.timeEntryId ? t("toast.hoursLogged") : "" }), "success", 6000);
    autoComposeMinutes(job); // en segundo plano
    return true;
  } catch (e) {
    toast(t("toast.iureSaveFailed", { error: String(e) }), "error", 9000);
    return false;
  } finally {
    job.iureUpload = null;
  }
}

export async function saveToCrm(job: Job, kind: IureCrmKind, id: string, name: string, includeMedia: boolean, withActivity: boolean, instance?: string): Promise<boolean> {
  const files = iureFilesFor(job, includeMedia);
  if (!files.length) {
    toast(t("toast.nothingToUpload"), "error");
    return false;
  }
  job.iureUpload = { fileName: "", index: 0, totalFiles: files.length, sent: 0, total: 0 };
  try {
    const minutes = Math.max(1, Math.round((job.result?.audioSecs ?? job.durationSecs ?? 0) / 60));
    const description = job.summary.status === "done" && job.summary.content ? job.summary.content : job.result?.text.slice(0, 2000) ?? null;
    const res = await api.iureUploadToCrm({
      jobId: job.id,
      kind,
      id,
      files,
      activitySubject: withActivity ? t("toast.meeting", { name: job.name.replace(/\.[^.]+$/, "") }) : null,
      activityDescription: withActivity ? description : null,
      durationMinutes: withActivity ? minutes : null,
      instance: instance ?? null,
    });
    const label = `${kind === "lead" ? t("toast.lead") : t("toast.opportunity")} · ${name}`;
    job.iure = { instance: res.instance, mode: "crm", folder: label, webUrl: res.webUrl, files: res.documents.map((d) => d.fileName), savedAt: Date.now(), documents: res.documents, crm: { kind, id, name, activityId: res.activityId } };
    toast(t("toast.attached", { label, activity: res.activityId ? t("toast.activityLogged") : "" }), "success", 6000);
    return true;
  } catch (e) {
    toast(t("toast.crmFailed", { error: String(e) }), "error", 9000);
    return false;
  } finally {
    job.iureUpload = null;
  }
}

/** Ruta local de la transcripción en texto (txt, o srt como respaldo). */
export function transcriptPathOf(job: Job): string | null {
  return job.result?.outputs.find((o) => o.format === "txt")?.path ?? job.result?.outputs.find((o) => o.format === "srt")?.path ?? null;
}

/** Sube únicamente la transcripción a la instancia (a un proyecto o sin proyecto) para poder componer con el motor. */
export async function uploadTranscriptOnly(job: Job, caseId: string | null, caseTitle: string | null, instance?: string): Promise<boolean> {
  const path = transcriptPathOf(job);
  if (!path) {
    toast(t("toast.noTranscript"), "error");
    return false;
  }
  job.iureUpload = { fileName: "", index: 0, totalFiles: 1, sent: 0, total: 0 };
  try {
    const res = await api.iureUploadToCase({ jobId: job.id, caseId, files: [path], transcriptPath: path, hours: null, hoursDescription: null, instance: instance ?? null });
    const label = caseTitle ?? t("toast.generalNoProject");
    // Lo de otra instancia no se mezcla: sus documentos y minutas no existen en esta.
    const prev = job.iure && (job.iure.instance ?? res.instance) === res.instance ? job.iure : undefined;
    job.iure = {
      instance: res.instance,
      mode: "case",
      folder: prev?.mode === "webdav" ? prev.folder : label,
      webUrl: res.webUrl,
      files: [...(prev?.files ?? []), ...res.documents.map((d) => d.fileName)],
      savedAt: Date.now(),
      caseId: caseId ?? undefined,
      caseTitle: caseTitle ?? undefined,
      documents: [...(prev?.documents ?? []).filter((d) => !d.isTranscript), ...res.documents],
      composed: prev?.composed ?? [],
      crm: prev?.crm,
      timeEntryId: prev?.timeEntryId,
    };
    return true;
  } catch (e) {
    toast(t("toast.uploadTranscriptFailed", { error: String(e) }), "error", 9000);
    return false;
  } finally {
    job.iureUpload = null;
  }
}

/** Documento de transcripción subido a la instancia para este trabajo. */
export function iureTranscriptDoc(job: Job): IureDocRef | undefined {
  return job.iure?.documents?.find((d) => d.isTranscript) ?? job.iure?.documents?.[0];
}

/** Espera a que la instancia tenga texto del documento (extracción asíncrona) y devuelve las opciones. */
export async function iureWaitAiOptions(docId: string, tries = 10, instance?: string): Promise<IureAiOptions> {
  let last: IureAiOptions | null = null;
  for (let i = 0; i < tries; i++) {
    last = await api.iureAiOptions(docId, instance);
    if (last.canGenerate || last.reason !== "no_text") return last;
    await new Promise((r) => setTimeout(r, 3000));
  }
  return last!;
}

/** Genera un documento (minuta, resumen…) con el motor de Iurefficient a partir de la transcripción subida. */
export async function composeWithIurefficient(job: Job, blueprint: { id: string; name: string; genre: string }): Promise<boolean> {
  const transcript = iureTranscriptDoc(job);
  if (!job.iure || !transcript) {
    toast(t("toast.saveToProjectFirst"), "error");
    return false;
  }
  const attendees = job.meta.participants.split(/\n|,|;/).map((x) => x.trim()).filter(Boolean);
  try {
    const taskId = await api.iureCompose({
      blueprintId: blueprint.id,
      caseId: job.iure.caseId ?? null,
      sourceDocumentIds: [transcript.id],
      title: `${blueprint.name} · ${job.name.replace(/\.[^.]+$/, "")}`,
      attendees,
      extraInstructions: metaToContext(job.meta) || null,
    }, job.iure.instance);
    if (!job.iure.composed) job.iure.composed = [];
    job.iure.composed.push({ taskId, blueprintId: blueprint.id, blueprintName: blueprint.name, genre: blueprint.genre, documentId: null, link: null, localPath: null, state: "PENDING", section: null, current: 0, total: 0, error: null, startedAt: Date.now() });
    toast(t("toast.generating", { name: blueprint.name }), "info", 4000);
    pollCompose(job);
    return true;
  } catch (e) {
    toast(t("toast.composeFailed", { error: String(e) }), "error", 9000);
    return false;
  }
}

/** Resumen con la IA de la instancia usando el prompt de resumen de la app (sin llave local). */
export async function summaryWithIurefficient(job: Job): Promise<boolean> {
  const transcript = iureTranscriptDoc(job);
  if (!transcript) {
    toast(t("toast.uploadFirst"), "error");
    return false;
  }
  if (job.summary.status === "loading") return false;
  job.summary = { status: "loading" };
  try {
    const res = await api.iureSummaryViaChat(transcript.id, job.result!.outputDir, job.result!.baseName, job.iure?.instance);
    job.summary = { status: "done", content: res.content, path: res.path };
    toast(t("toast.summaryDone"), "success", 6000);
    notify("IureTranscribe", t("toast.summaryDoneNotify", { name: job.name }));
    return true;
  } catch (e) {
    job.summary = { status: "error", error: String(e) };
    toast(t("toast.summaryFailed", { error: String(e) }), "error", 9000);
    return false;
  }
}

/** Tras guardar en un proyecto: lanza el formato de minuta sugerido por la instancia. */
export async function autoComposeMinutes(job: Job) {
  const transcript = iureTranscriptDoc(job);
  if (!transcript || !app.settings?.iureAutoCompose) return;
  try {
    const o = await iureWaitAiOptions(transcript.id, 10, job.iure?.instance);
    if (!o.canGenerate) {
      toast(o.reason === "no_text" ? t("toast.noTextYet") : t("toast.cannotGenerate"), "info", 8000);
      return;
    }
    const isMinuta = (b: IureBlueprint) => /minuta|minute|acta/i.test(`${b.genre} ${b.name}`);
    const pick = o.blueprints.find((b) => b.suggested && isMinuta(b)) ?? o.blueprints.find(isMinuta) ?? o.blueprints.find((b) => b.suggested);
    if (!pick) {
      toast(t("toast.noMinutesFormat"), "info", 8000);
      return;
    }
    await composeWithIurefficient(job, pick);
  } catch (e) {
    toast(t("toast.autoMinutesFailed", { error: String(e) }), "error", 8000);
  }
}

const composePolls = new Map<string, ReturnType<typeof setInterval>>();

export function pollCompose(job: Job) {
  if (composePolls.has(job.id)) return;
  const tick = async () => {
    const pending = (job.iure?.composed ?? []).filter((c) => !c.error && c.state !== "SUCCESS" && c.state !== "FAILURE");
    if (!pending.length || !job.iure) return stopComposePoll(job.id);
    for (const c of pending) {
      try {
        const st = await api.iureComposeStatus(c.taskId, job.iure.instance);
        c.state = st.state;
        c.section = st.section;
        c.current = st.current;
        c.total = st.total;
        if (st.state === "SUCCESS") {
          c.documentId = st.documentId;
          c.link = st.link ? (st.link.startsWith("http") ? st.link : job.iure.webUrl.replace(/\/$/, "") + st.link) : null;
          toast(t("toast.composed", { name: c.blueprintName }), "success", 7000);
          notify("IureTranscribe", t("toast.composedNotify", { name: c.blueprintName, job: job.name }));
          downloadComposed(job, c);
        } else if (st.state === "FAILURE" || st.state === "REVOKED") {
          c.error = st.error ?? t("toast.composeError");
          toast(t("toast.composeFailedName", { name: c.blueprintName, error: c.error }), "error", 9000);
          notify("IureTranscribe", t("toast.composeFailedNotify", { name: c.blueprintName }));
        } else if (Date.now() - c.startedAt > 30 * 60 * 1000) {
          c.error = t("toast.composeTimeout");
        }
      } catch (e) {
        c.error = String(e);
      }
    }
  };
  tick();
  composePolls.set(job.id, setInterval(tick, 3000));
}

function stopComposePoll(jobId: string) {
  const t = composePolls.get(jobId);
  if (t) clearInterval(t);
  composePolls.delete(jobId);
}

/** Descarga el documento generado a la carpeta de salida del trabajo (con su extensión real)
 *  y, si es texto o Markdown, lo muestra como contenido de la pestaña correspondiente. */
export async function downloadComposed(job: Job, c: ComposedDoc) {
  if (!c.documentId || !job.result) return;
  const base = job.result.baseName;
  const slug = c.blueprintName.toLowerCase().replace(/[^a-z0-9áéíóúñü]+/gi, "-").replace(/^-|-$/g, "");
  try {
    c.localPath = await api.iureDownloadDocument(c.documentId, job.result.outputDir, `${base}_${slug}`, job.iure?.instance);
    if (/\.(md|markdown|txt)$/i.test(c.localPath)) {
      const content = await api.readTextFile(c.localPath);
      const slot = /resumen|summary|síntesis|sintesis/i.test(`${c.genre} ${c.blueprintName}`) ? job.summary : job.minutes;
      slot.status = "done";
      slot.content = content;
      slot.path = c.localPath;
      slot.error = undefined;
    }
  } catch (e) {
    console.warn("descarga de documento generado", e);
  }
}

/** Renombra la grabación y sus archivos derivados; `stem` es el nombre sin extensión. */
export async function renameJob(job: Job, stem: string): Promise<boolean> {
  try {
    const r = await api.renameJob(job.path, job.result?.outputDir ?? null, job.result?.baseName ?? null, stem);
    const map = new Map(r.moved);
    const fix = (p: string | null | undefined) => (p && map.get(p)) || p;
    job.path = r.path;
    job.name = r.name;
    if (job.result) {
      job.result.baseName = r.baseName;
      for (const o of job.result.outputs) o.path = fix(o.path)!;
    }
    job.summary.path = fix(job.summary.path) ?? undefined;
    job.minutes.path = fix(job.minutes.path) ?? undefined;
    for (const c of job.iure?.composed ?? []) c.localPath = fix(c.localPath) ?? null;
    toast(t("toast.renamed", { name: r.name }), "success", 3000);
    return true;
  } catch (e) {
    toast(t("toast.renameFailed", { error: String(e) }), "error", 8000);
    return false;
  }
}

export function iureConfigured(): boolean {
  const s = app.settings;
  return !!(s && s.iureDomain.trim() && s.iureEmail.trim() && s.iureAppPassword.trim());
}

/** Archivos locales que se subirían a Iurefficient para un trabajo terminado. */
export function iureFilesFor(job: Job, includeMedia: boolean): string[] {
  const files: string[] = [];
  if (includeMedia) files.push(job.path);
  if (job.result) for (const o of job.result.outputs) files.push(o.path);
  if (job.summary.status === "done" && job.summary.path) files.push(job.summary.path);
  if (job.minutes.status === "done" && job.minutes.path) files.push(job.minutes.path);
  return files;
}

export async function saveToIurefficient(job: Job, folder: string, includeMedia: boolean): Promise<boolean> {
  const files = iureFilesFor(job, includeMedia);
  if (!files.length) {
    toast(t("toast.nothingToUpload"), "error");
    return false;
  }
  job.iureUpload = { fileName: "", index: 0, totalFiles: files.length, sent: 0, total: 0 };
  try {
    const res = await api.iureUpload(job.id, folder, files);
    job.iure = { instance: res.instance, folder: res.folder, webUrl: res.webUrl, files: res.uploaded.map((u) => u.fileName), savedAt: Date.now() };
    if (app.settings) app.settings.iureLastFolder = res.folder;
    const versions = res.uploaded.filter((u) => !u.created).length;
    const renamed = res.uploaded.filter((u) => u.renamedFrom);
    toast(tn("toast.savedIure", res.uploaded.length, { versions: versions ? t("toast.asNewVersion", { count: versions }) : "" }), "success", 6000);
    if (renamed.length) toast(t("toast.renamedOnUpload", { exts: renamed.map((u) => u.renamedFrom!.split(".").pop()).join("/"), names: renamed.map((u) => u.fileName).join(", ") }), "info", 9000);
    return true;
  } catch (e) {
    toast(t("toast.iureSaveFailed", { error: String(e) }), "error", 9000);
    return false;
  } finally {
    job.iureUpload = null;
  }
}

/** Vuelve a transcribir un archivo ya terminado con el proceso completo (calidad alta). */
export async function retranscribe(id: string) {
  retryJob(id);
  await startQueue();
}

export async function generateDoc(job: Job, kind: DocKind) {
  if (!job.result) return;
  const slot = kind === "summary" ? job.summary : job.minutes;
  if (slot.status === "loading") return;
  slot.status = "loading";
  slot.error = undefined;
  try {
    const res = await api.generateDocument(kind, job.result.text, job.result.outputDir, job.result.baseName, metaToContext(job.meta));
    slot.status = "done";
    slot.content = res.content;
    slot.path = res.path;
  } catch (e) {
    slot.status = "error";
    slot.error = String(e);
  }
}

export async function downloadModel(id: string) {
  app.downloads[id] = { downloaded: 0, total: null };
  await refreshModels();
  try {
    await api.downloadModel(id);
  } catch (e) {
    delete app.downloads[id];
    await refreshModels();
    if (!/cancel/i.test(String(e))) toast(String(e), "error", 8000);
  }
}

export const DIAR_MODELS = ["diar-segmentation", "diar-embedding"];

export async function refreshDiarReady() {
  try {
    app.diarReady = await api.diarizationReady();
  } catch {
    app.diarReady = false;
  }
}

/** Descarga los dos modelos de identificación de hablantes (~34 MB). */
export async function downloadDiarModels() {
  try {
    for (const id of DIAR_MODELS) {
      app.downloads[id] = { downloaded: 0, total: null };
      await api.downloadModel(id);
    }
    toast(t("diar.downloaded"), "success");
  } catch (e) {
    if (!/cancel/i.test(String(e))) toast(t("diar.downloadError", { error: String(e) }), "error", 8000);
  } finally {
    for (const id of DIAR_MODELS) delete app.downloads[id];
    await refreshDiarReady();
  }
}

/**
 * Identifica quién habla y reescribe los archivos. En una grabación con micrófono y
 * sistema, si los asistentes capturados dicen que al otro lado hay una sola persona, no
 * se separa la bocina. `auto` = tras transcribir (sin notificación del sistema).
 */
export async function diarizeJob(job: Job, auto = false) {
  if (!job.result || app.diarizing[job.id]) return;
  app.diarizing[job.id] = true;
  try {
    const names = job.speakerNames ?? null;
    const single = !!names && otherParticipants(job.meta).length === 1;
    const r = await api.diarizeJob(job.path, job.result.segments, single ? 1 : null, names);
    job.result.segments = r.segments;
    job.result.outputs = r.outputs;
    job.result.text = r.text;
    const secs = Math.round(r.elapsedSecs);
    toast(tn(r.split ? "diar.doneSplit" : "diar.done", r.speakers, { secs }), "success", 7000);
    if (!auto) notify("IureTranscribe", t("diar.notify", { name: job.name }));
  } catch (e) {
    toast(String(e), "error", 9000);
  } finally {
    delete app.diarizing[job.id];
  }
}

/** Renombra un hablante en toda la transcripción (con un nombre ya usado, se fusionan) y reescribe los archivos. */
export async function renameSpeaker(job: Job, from: string, to: string) {
  const name = to.trim();
  if (!job.result || !name || name === from) return;
  const segments = job.result.segments.map((s) => (s.speaker === from ? { ...s, speaker: name } : s));
  try {
    job.result.outputs = await api.rewriteOutputs(job.path, segments);
    job.result.segments = segments;
    job.result.text = segments.map(segmentLine).filter(Boolean).join(" ");
    if (job.speakerNames?.[0] === from) job.speakerNames = [name, job.speakerNames[1]];
    toast(t("diar.renamed", { from, to: name }), "success", 4000);
  } catch (e) {
    toast(String(e), "error", 8000);
  }
}

export async function cancelDownload(id: string) {
  await api.cancelDownload(id);
}

export async function deleteModel(id: string) {
  try {
    await api.deleteModel(id);
    await refreshModels();
    toast(t("models.deleted"), "info");
  } catch (e) {
    toast(String(e), "error");
  }
}
