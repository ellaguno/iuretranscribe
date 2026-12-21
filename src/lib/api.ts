import { invoke } from "@tauri-apps/api/core";

export interface Settings {
  modelId: string;
  language: string;
  translate: boolean;
  formats: string[];
  outputMode: "same" | "custom";
  outputDir: string | null;
  useGpu: boolean;
  threads: number;
  beamSize: number;
  vocabulary: string;
  corrections: Correction[];
  autoSummary: boolean;
  autoMinutes: boolean;
  openrouterApiKey: string;
  openrouterModel: string;
  summaryPrompt: string;
  minutesPrompt: string;
  theme: "system" | "light" | "dark";
  recordingsDir: string | null;
  recordMic: boolean;
  recordSystem: boolean;
  micDevice: string | null;
  autoTranscribeRecording: boolean;
  liveTranscription: boolean;
  liveChunkSecs: number;
  liveIsFinal: boolean;
  iureDomain: string;
  iureEmail: string;
  iureAppPassword: string;
  iureUploadMedia: boolean;
  iureLastFolder: string | null;
  iureAutoCompose: boolean;
  speakerSplit: boolean;
  autoDiarize: boolean;
  myName: string;
  checkUpdates: boolean;
  /** Idioma de la interfaz: "auto" (el del sistema), "en" o "es". */
  uiLanguage: "auto" | "en" | "es";
}

/** Variantes (separadas por comas) que se reemplazan por `right` en el texto transcrito. */
export interface Correction {
  wrong: string;
  right: string;
}

export interface IureEntry {
  name: string;
  path: string;
  isFolder: boolean;
  canUpload: boolean;
  size: number | null;
}

export interface IureListing {
  path: string;
  canUpload: boolean;
  entries: IureEntry[];
}

export interface IureConnectionInfo {
  webUrl: string;
  rootFolders: string[];
}

export interface IureUploaded {
  fileName: string;
  remotePath: string;
  created: boolean;
  renamedFrom: string | null;
}

export interface IureUploadResult {
  /** Instancia (`host[:puerto]`) donde quedó: los pasos siguientes del trabajo van a ella. */
  instance: string;
  folder: string;
  webUrl: string;
  uploaded: IureUploaded[];
}

export interface IureLoginResult {
  loggedIn: boolean;
  requiresTotp: boolean;
  totpToken: string | null;
  name: string | null;
}

export interface IureTerminology {
  case: string;
  cases: string;
  client: string;
  clients: string;
  specialty: string | null;
}

export interface IureSessionStatus {
  loggedIn: boolean;
  name: string | null;
  email: string | null;
  crm: boolean;
  terminology: IureTerminology | null;
  error: string | null;
}

export interface IureCase {
  id: string;
  caseNumber: string;
  title: string;
  status: string;
  clientName: string | null;
  clientId: string | null;
  /** `host[:puerto]` de la instancia donde vive (ahí se sube y se redacta su minuta). */
  instance: string;
  /** Nombre de la instancia para mostrar; vacío si solo hay una conectada. */
  instanceLabel: string;
}

export interface IureDocRef {
  id: string;
  fileName: string;
  isTranscript: boolean;
}

/** Cuenta de Iurefficient registrada en el equipo. */
export interface IureAccount {
  domain: string;
  email: string;
  alias: string;
  color: string | null;
  isDefault: boolean;
  /** La que usa IureTranscribe (la de Ajustes). */
  current: boolean;
}

export interface IureCaseUploadResult {
  instance: string;
  documents: IureDocRef[];
  timeEntryId: string | null;
  webUrl: string;
}

export interface IureBlueprint {
  id: string;
  name: string;
  description: string;
  genre: string;
  sectionCount: number;
  hasDesign: boolean;
  suggested: boolean;
}

export interface IureAiOptions {
  canGenerate: boolean;
  reason: string | null;
  isTranscript: boolean;
  composing: boolean;
  blueprints: IureBlueprint[];
}

export interface IureComposeStatus {
  state: string;
  current: number;
  total: number;
  section: string | null;
  documentId: string | null;
  link: string | null;
  error: string | null;
}

export type IureCrmKind = "lead" | "opportunity";

export interface IureCrmItem {
  kind: IureCrmKind;
  id: string;
  name: string;
  organization: string | null;
  status: string | null;
  stage: string | null;
  amount: number | null;
  /** `host[:puerto]` de su instancia. */
  instance: string;
  /** Nombre de la instancia para mostrar; vacío si solo hay una conectada. */
  instanceLabel: string;
}

export interface IureCrmUploadResult {
  instance: string;
  documents: IureDocRef[];
  activityId: string | null;
  webUrl: string;
}

export interface IureUploadProgress {
  jobId: string;
  fileName: string;
  index: number;
  totalFiles: number;
  sent: number;
  total: number;
}

export interface ModelInfo {
  id: string;
  name: string;
  fileName: string;
  sizeMb: number;
  description: string;
  quality: "alta" | "media" | "baja";
  recommended: boolean;
  downloaded: boolean;
  downloading: boolean;
  bundled: boolean;
  path: string;
}

export type AppId = "transcribe" | "editor" | "dav" | "ocr";
export interface AppStatus {
  id: AppId;
  name: string;
  description: string;
  installed: boolean;
  path: string | null;
  downloadUrl: string;
  latestVersion: string | null;
}
/** Unidad de IureDav configurada en este equipo. */
export interface DavMount {
  id: string;
  name: string;
  url: string;
  user: string;
  mountPoint: string;
  mounted: boolean;
  writable: boolean;
}

export interface SystemInfo {
  backend: string;
  cpuThreads: number;
  platform: string;
  modelsDir: string;
  settingsPath: string;
  /** Archivo de registro de esta ejecución (null si no se pudo crear). */
  logPath: string | null;
  ffmpegAvailable: boolean;
  recordingsDir: string;
  version: string;
  updateTarget: string;
  /** Instalada desde Microsoft Store: la actualiza la Store (sin actualizador ni avisos). */
  fromStore: boolean;
  supportedExtensions: string[];
}

export interface FileProbe {
  path: string;
  name: string;
  sizeBytes: number;
  durationSecs: number | null;
  supported: boolean;
}

export interface Segment {
  startMs: number;
  endMs: number;
  text: string;
  /** Quién habla, cuando la grabación distinguió micrófono y sistema. */
  speaker?: string | null;
}

export interface IureCommitment {
  title: string;
  description: string | null;
  assigneeName: string | null;
  assignedToId: string | null;
  dueDate: string | null;
  dueHint: string | null;
}

export interface OutputFile {
  format: string;
  path: string;
}

export interface TranscriptResult {
  jobId: string;
  segments: Segment[];
  text: string;
  audioSecs: number;
  elapsedSecs: number;
  outputs: OutputFile[];
  outputDir: string;
  baseName: string;
  detectedLanguage: string | null;
}

export type DocKind = "summary" | "minutes";

/** Datos de la reunión tal como llegan del servidor MCP. */
export interface InboxMeta {
  title: string;
  date: string;
  place: string;
  participants: string;
  notes: string;
}

/** Un cambio de un trabajo hecho por el servidor MCP (buzón `jobs-inbox/`). */
export interface InboxRecord {
  path: string;
  name?: string;
  sizeBytes?: number;
  durationSecs?: number;
  status?: "recording" | "recorded" | "transcribing" | "done" | "error";
  error?: string;
  result?: TranscriptResult;
  meta?: InboxMeta;
  summaryPath?: string;
  minutesPath?: string;
  /** ms desde 1970 */
  at: number;
}

export interface InboxEntry {
  file: string;
  record: InboxRecord;
}

/** Trabajo terminado reconstruido desde el disco (transcripción ya escrita). */
export interface DiskJob {
  path: string;
  name: string;
  sizeBytes: number;
  durationSecs: number | null;
  result: TranscriptResult;
  summary: DocumentResult | null;
  minutes: DocumentResult | null;
}

export interface DocumentResult {
  kind: DocKind;
  content: string;
  path: string;
}

export interface DownloadProgress {
  id: string;
  downloaded: number;
  total: number | null;
  status: "downloading" | "done" | "cancelled" | "error";
  message: string | null;
}

export interface ProgressEvent {
  jobId: string;
  stage: "decoding" | "loading" | "transcribing";
  percent: number;
}

export interface SegmentEvent {
  jobId: string;
  segment: Segment;
}

export interface AudioDevice {
  id: string;
  name: string;
  isDefault: boolean;
}

export interface DeviceList {
  inputs: AudioDevice[];
  systemCapture: "native" | "virtual" | "unavailable";
  note: string;
  backend: string;
}

export interface RecordingStatus {
  active: boolean;
  elapsedSecs: number;
  micLevel: number;
  sysLevel: number;
  path: string | null;
  error: string | null;
  livePendingSecs: number;
  live: boolean;
  paused: boolean;
}

export interface StartRecordingInfo {
  path: string;
  live: boolean;
  liveNote: string | null;
}

export interface RecordingResult {
  path: string;
  durationSecs: number;
  /** Lo que salió mal sin perder la grabación (p. ej. disco lleno un momento). */
  warning: string | null;
}

/** Estado de IureTranscribe en un asistente con servidor MCP local. */
export interface AgentStatus {
  /** El asistente está en este equipo. */
  installed: boolean;
  /** IureTranscribe está registrado y apunta a este ejecutable. */
  connected: boolean;
  /** Está registrado pero con otra ruta (la app se movió o se reinstaló). */
  stale: boolean;
  configPath: string | null;
  downloadUrl: string;
  /** Sólo VS Code: tiene la extensión de GitHub Copilot. */
  copilot?: boolean;
}

export interface AgentsStatus {
  claudeDesktop: AgentStatus;
  vscode: AgentStatus;
}

export interface McpTokenInfo {
  id: string;
  name: string;
  tokenPrefix: string | null;
  isValid: boolean;
  createdAt: string | null;
  expiresAt: string | null;
  lastUsedAt: string | null;
  callCount: number;
}

/** Microsoft 365 Copilot: usa el servidor MCP de la instancia, no el de este equipo. */
export interface CopilotStatus {
  signedIn: boolean;
  endpointUrl: string | null;
  manageUrl: string | null;
  tokens: McpTokenInfo[];
  error: string | null;
}

export interface CopilotToken {
  endpointUrl: string;
  token: string;
  info: McpTokenInfo;
}

export interface UpdateNotice {
  version: string;
  url: string;
}

/** Aviso de la sonda de GPU (variantes CUDA/Vulkan): "cpu" = sigue con procesador; "none" = esta variante no sirve aquí. */
export interface GpuNotice {
  level: "cpu" | "none";
  message: string;
  url: string;
}

export interface DiarizeResult {
  segments: Segment[];
  text: string;
  outputs: OutputFile[];
  speakers: number;
  /** Se usó el canal del sistema: tú quedas aparte y sólo se separan las voces de la bocina. */
  split: boolean;
  elapsedSecs: number;
}

export const api = {
  checkUpdateNotice: () => invoke<UpdateNotice | null>("check_update_notice"),
  agentsStatus: () => invoke<AgentsStatus>("agents_status"),
  claudeDesktopConnect: () => invoke<AgentStatus>("claude_desktop_connect"),
  claudeDesktopDisconnect: () => invoke<AgentStatus>("claude_desktop_disconnect"),
  vscodeConnect: () => invoke<void>("vscode_connect"),
  copilotStatus: () => invoke<CopilotStatus>("copilot_status"),
  copilotCreateToken: () => invoke<CopilotToken>("copilot_create_token"),
  copilotRevokeToken: (id: string) => invoke<void>("copilot_revoke_token", { id }),
  iureTestConnection: () => invoke<IureConnectionInfo>("iure_test_connection"),
  iureList: (folder: string) => invoke<IureListing>("iure_list", { folder }),
  iureUpload: (jobId: string, folder: string, files: string[]) =>
    invoke<IureUploadResult>("iure_upload", { request: { jobId, folder, files } }),
  iureLogin: (password: string, totpCode?: string, totpToken?: string) =>
    invoke<IureLoginResult>("iure_login", { password, totpCode: totpCode ?? null, totpToken: totpToken ?? null }),
  iureSessionStatus: () => invoke<IureSessionStatus>("iure_session_status"),
  iureLogout: () => invoke<void>("iure_logout"),
  /** Cuentas de Iurefficient registradas en el equipo por cualquier app de la suite. */
  iureAccounts: () => invoke<IureAccount[]>("iure_accounts"),
  /** Cambia la cuenta de Ajustes (la contraseña WebDAV sale del llavero de esa cuenta). */
  iureSelectAccount: (domain: string, email: string) => invoke<Settings>("iure_select_account", { domain, email }),
  /** true si creó una contraseña de aplicación nueva con la sesión; false si ya había. */
  iureEnsureWebdavPassword: () => invoke<boolean>("iure_ensure_webdav_password"),
  /** Proyectos de todas las instancias conectadas; con `instance`, solo de esa. */
  iureSearchCases: (query: string, instance?: string) => invoke<IureCase[]>("iure_search_cases", { query, instance: instance ?? null }),
  /** `instance`: la del proyecto elegido (sin ella, la de Ajustes). */
  iureUploadToCase: (req: { jobId: string; caseId: string | null; files: string[]; transcriptPath: string | null; hours: number | null; hoursDescription: string | null; instance?: string | null }) =>
    invoke<IureCaseUploadResult>("iure_upload_to_case", { request: req }),
  iureAiOptions: (documentId: string, instance?: string) => invoke<IureAiOptions>("iure_ai_options", { documentId, instance: instance ?? null }),
  iureCompose: (req: { blueprintId: string; caseId: string | null; sourceDocumentIds: string[]; title: string | null; attendees: string[]; extraInstructions: string | null }, instance?: string) =>
    invoke<string>("iure_compose", { request: req, instance: instance ?? null }),
  iureComposeStatus: (taskId: string, instance?: string) => invoke<IureComposeStatus>("iure_compose_status", { taskId, instance: instance ?? null }),
  /** `baseName` sin extensión: el backend añade la del documento real (.md, .docx…). */
  iureDownloadDocument: (documentId: string, targetDir: string, baseName: string, instance?: string) =>
    invoke<string>("iure_download_document", { request: { documentId, targetDir, baseName }, instance: instance ?? null }),
  iureSummaryViaChat: (documentId: string, outputDir: string, baseName: string, instance?: string) =>
    invoke<DocumentResult>("iure_summary_via_chat", { request: { documentId, outputDir, baseName }, instance: instance ?? null }),
  iureCommitments: (documentId: string, instance?: string) =>
    invoke<{ commitments: IureCommitment[]; caseId: string | null }>("iure_commitments", { documentId, instance: instance ?? null }),
  iureApplyCommitments: (documentId: string, caseId: string | null, commitments: IureCommitment[], instance?: string) =>
    invoke<number>("iure_apply_commitments", { request: { documentId, caseId, commitments }, instance: instance ?? null }),
  iureCrmSearch: (kind: IureCrmKind, query: string) => invoke<IureCrmItem[]>("iure_crm_search", { kind, query }),
  iureUploadToCrm: (req: { jobId: string; kind: IureCrmKind; id: string; files: string[]; activitySubject: string | null; activityDescription: string | null; durationMinutes: number | null; instance?: string | null }) =>
    invoke<IureCrmUploadResult>("iure_upload_to_crm", { request: req }),
  listAudioDevices: () => invoke<DeviceList>("list_audio_devices"),
  startRecording: (speakers: [string, string] | null) => invoke<StartRecordingInfo>("start_recording", { speakers }),
  stopRecording: () => invoke<RecordingResult>("stop_recording"),
  pauseRecording: (paused: boolean) => invoke<void>("pause_recording", { paused }),
  recordingStatus: () => invoke<RecordingStatus>("recording_status"),
  systemInfo: () => invoke<SystemInfo>("system_info"),
  /** Idioma efectivo de la interfaz ya resuelto por el backend. */
  uiLanguage: () => invoke<"en" | "es">("ui_language"),
  defaultPrompts: () => invoke<{ summary: string; minutes: string }>("default_prompts"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  listModels: () => invoke<ModelInfo[]>("list_models"),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  cancelDownload: (id: string) => invoke<boolean>("cancel_download", { id }),
  deleteModel: (id: string) => invoke<void>("delete_model", { id }),
  unloadModel: () => invoke<void>("unload_model"),
  probeFiles: (paths: string[]) => invoke<FileProbe[]>("probe_files", { paths }),
  transcribeFile: (jobId: string, path: string) =>
    invoke<TranscriptResult>("transcribe_file", { request: { jobId, path } }),
  saveLiveTranscript: (jobId: string, path: string, segments: Segment[], audioSecs: number, elapsedSecs: number) =>
    invoke<TranscriptResult>("save_live_transcript", { request: { jobId, path, segments, audioSecs, elapsedSecs } }),
  cancelJob: (jobId: string) => invoke<boolean>("cancel_job", { jobId }),
  generateDocument: (kind: DocKind, text: string, outputDir: string, baseName: string, context: string) =>
    invoke<DocumentResult>("generate_document", { request: { kind, text, outputDir, baseName, context } }),
  loadJobs: () => invoke<string>("load_jobs"),
  saveJobs: (json: string) => invoke<void>("save_jobs", { json }),
  loadDocuments: (outputDir: string, baseName: string) =>
    invoke<{ summary: DocumentResult | null; minutes: DocumentResult | null }>("load_documents", { outputDir, baseName }),
  jobFromDisk: (path: string) => invoke<DiskJob | null>("job_from_disk", { path }),
  inboxTake: () => invoke<InboxEntry[]>("inbox_take"),
  inboxAck: (files: string[]) => invoke<number>("inbox_ack", { files }),
  openPath: (path: string) => invoke<void>("open_path", { path }),
  /** Apps de escritorio de Iurefficient: instaladas en este equipo y última versión publicada. */
  appsStatus: (withNetwork: boolean) => invoke<AppStatus[]>("apps_status", { withNetwork }),
  openWithApp: (app: AppId, path: string) => invoke<void>("open_with_app", { app, path }),
  launchApp: (app: AppId) => invoke<void>("launch_app", { app }),
  iuredavMounts: () => invoke<DavMount[]>("iuredav_mounts"),
  launchArgs: () => invoke<string[]>("launch_args"),
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),
  readTextFile: (path: string) => invoke<string>("read_text_file", { path }),
  rewriteOutputs: (path: string, segments: Segment[]) => invoke<OutputFile[]>("rewrite_outputs", { path, segments }),
  diarizationReady: () => invoke<boolean>("diarization_ready"),
  diarizeJob: (path: string, segments: Segment[], numSpeakers: number | null, names: [string, string] | null) =>
    invoke<DiarizeResult>("diarize_job", { path, segments, numSpeakers, names }),
  renameJob: (path: string, outputDir: string | null, baseName: string | null, newName: string) =>
    invoke<{ path: string; name: string; baseName: string; moved: [string, string][] }>("rename_job", { path, outputDir, baseName, newName }),
};
