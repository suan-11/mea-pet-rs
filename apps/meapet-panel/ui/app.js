// MeaPet Phase 3 Panel frontend (vanilla ESM, zero bundler / zero node_modules).
// Strictly zero innerHTML/eval XSS sinks: builds DOM via createElement + textContent.

import {createModelRouter} from "./model-router.js";
import {groupSettings} from "./settings.js";
import {refreshDoctor} from "./doctor.js";
import {createChatTools} from "./chat-tools.js";
import {createToolLibrary} from "./tool-library.js";
import {createChatSession, skillAnswer} from "./chat-session.js";
import {createContextControl, requestsCompaction} from "./context-control.js";
import {createMcpServices} from "./mcp-services.js";

const tauriGlobal = window.__TAURI__ ?? null;
const invoke = tauriGlobal?.core?.invoke ?? null;
const listen = tauriGlobal?.event?.listen ?? null;

const MAX_ATTACHMENT_BYTES = 2 * 1024 * 1024; // 2 MiB raw cap (~2.7 MiB base64 inside 4 MiB IPC frame)
const MAX_IMAGES = 4;

// Core DOM references
const elVoiceBadge = document.getElementById("voice-status-badge");
const elAffectionBadge = document.getElementById("affection-badge");
const elStatusBadge = document.getElementById("ipc-status-badge");
const elStatusText = document.getElementById("ipc-status-text");
const elEndpointLabel = document.getElementById("ipc-endpoint-label");
const elEndpointInput = document.getElementById("endpoint-input");
const elRenderMode = document.getElementById("pet-render-mode");
const elGeometry = document.getElementById("pet-geometry");
const elLatencyMain = document.getElementById("ipc-latency-main");
const elLatencyDetail = document.getElementById("ipc-latency-detail");
const elStandbyText = document.getElementById("pet-standby-text");
const elBtnStandby = document.getElementById("btn-toggle-standby");
const elBenchFill = document.getElementById("bench-bar-fill");
const elBenchSummary = document.getElementById("bench-summary-text");
const elLastAction = document.getElementById("pet-last-action");
const elChatCount = document.getElementById("chat-count-label");
const elTimelineScope = document.getElementById("timeline-scope-label");
const elTimeline = document.getElementById("timeline-list");
const elTimelineScroll = document.querySelector(".timeline-scroll");
const elChatToolsHost = document.getElementById("chat-tools-host");
const elChatForm = document.getElementById("chat-form");
const elChatInput = document.getElementById("chat-input");
const elAttachInput = document.getElementById("chat-attach-input");
const elAttachChips = document.getElementById("attachment-chips");
const elAttachTray = document.getElementById("attachment-tray");
const elAttachTotal = document.getElementById("attachment-total");
const elBtnSend = document.getElementById("btn-send");
const elBtnVoiceToggle = document.getElementById("btn-voice-toggle");
const elBtnComposerTools = document.getElementById("btn-composer-tools");
const elComposerToolsDrawer = document.getElementById("composer-tools-drawer");
const elImeStatus = document.getElementById("ime-status-pill");
const elFeedback = document.getElementById("composer-feedback");
const elComposerNote = document.querySelector(".composer-note");
const elExprInput = document.getElementById("expr-input");
const elBubblePreview = document.getElementById("speech-bubble-preview");
const elBubbleText = document.getElementById("speech-bubble-text");
const elPanelRoot = document.getElementById("panel-root");
const elPanelMain = document.querySelector(".panel-main");
const elTabBar = document.querySelector(".tab-bar");
const elComposerShell = document.getElementById("composer-shell") || document.querySelector(".composer-shell");
const elChatEmpty = document.getElementById("chat-empty-state");
const elBtnCancelTurn = document.getElementById("btn-cancel-turn");
const elBtnThemeToggle = document.getElementById("btn-theme-toggle");
const elBtnMoreMenu = document.getElementById("btn-more-menu");
const elMoreMenu = document.getElementById("more-menu");
const elBtnOpenPalette = document.getElementById("btn-open-palette");
const elComposerResize = document.getElementById("composer-resize-handle");
const elPaletteDialog = document.getElementById("palette-dialog");
const elPaletteInput = document.getElementById("palette-input");
const elPaletteList = document.getElementById("palette-list");
const elDraftRecoveryBar = document.getElementById("draft-recovery-bar");
const elDraftRecoveryText = document.getElementById("draft-recovery-text");
const elBtnRecoverDraft = document.getElementById("btn-recover-draft");
const elBtnDismissDraft = document.getElementById("btn-dismiss-draft");

// Growth (strictly single numeric affection value)
const elGrowthTabBtn = document.getElementById("growth-tab-btn");
const elGrowthPane = document.getElementById("growth-pane");
const elGrowthAlert = document.getElementById("growth-alert");
const elGrowthAlertText = document.getElementById("growth-alert-text");
const elGrowthStatusPill = document.getElementById("growth-status-pill");
const elGrowthBtnRefresh = document.getElementById("growth-btn-refresh");
const elGrowthAffectionVal = document.getElementById("growth-affection-value");

// Memory v2 Notebook references
const elMemScope = document.getElementById("mem-scope-select");
const elMemModeBanner = document.getElementById("mem-mode-banner");
const elMemSearch = document.getElementById("mem-search-input");
const elMemKindFilter = document.getElementById("mem-kind-filter");
const elMemIncludeInactive = document.getElementById("mem-include-inactive");
const elMemList = document.getElementById("memory-list");
const elMemFeedback = document.getElementById("mem-feedback");
const elMemSummary = document.getElementById("memory-summary-label");
const elMemProfileSlots = document.getElementById("mem-profile-slots");
const elMemDiaryNote = document.getElementById("mem-diary-note");
const elMemDiaryList = document.getElementById("mem-diary-list");
const elMemLorebookList = document.getElementById("mem-lorebook-list");
const elMemForesightList = document.getElementById("mem-foresight-list");
const elFsIncludeClosed = document.getElementById("fs-include-closed");
const elMemExportBox = document.getElementById("mem-export-box");
const elMemExportPre = document.getElementById("mem-export-pre");
let activeMemSubtab = "profile";
let lastExportMarkdown = "";

// Wizard Memory v2 references
const elCfgMemEnabled = document.getElementById("cfg-mem-enabled");
const elCfgMemSleepEnabled = document.getElementById("cfg-mem-sleep-enabled");
const elCfgMemIdleMins = document.getElementById("cfg-mem-idle-mins");
const elCfgMemMinMsgs = document.getElementById("cfg-mem-min-msgs");
const elCfgMemOwnerQqs = document.getElementById("cfg-mem-owner-qqs");
const elCfgMemOvEnabled = document.getElementById("cfg-mem-ov-enabled");
const elMemOvPanel = document.getElementById("mem-ov-panel");
const elCfgMemOvProto = document.getElementById("cfg-mem-ov-proto");
const elCfgMemOvModel = document.getElementById("cfg-mem-ov-model");
const elCfgMemOvBase = document.getElementById("cfg-mem-ov-base");
const elCfgMemOvKey = document.getElementById("cfg-mem-ov-key");
const elCfgMemEmbEnabled = document.getElementById("cfg-mem-emb-enabled");
const elMemEmbPanel = document.getElementById("mem-emb-panel");
const elCfgMemEmbProto = document.getElementById("cfg-mem-emb-proto");
const elCfgMemEmbModel = document.getElementById("cfg-mem-emb-model");
const elCfgMemEmbBase = document.getElementById("cfg-mem-emb-base");
const elCfgMemEmbKey = document.getElementById("cfg-mem-emb-key");

// Wizard references
const elCfgForm = document.getElementById("config-wizard-form");
const elWizardProbe = document.getElementById("wizard-probe-result");
const elCfgMode = document.getElementById("cfg-mode");
const elCfgProviderPreset = document.getElementById("cfg-provider-preset");
const elCfgPresetNote = document.getElementById("cfg-preset-note");
const elCfgDirectProto = document.getElementById("cfg-direct-protocol");
const elCfgDirectBase = document.getElementById("cfg-direct-base");
const elCfgDirectModel = document.getElementById("cfg-direct-model");
const elCfgDirectKey = document.getElementById("cfg-direct-key");
const elCfgDirectMaxTokens = document.getElementById("cfg-direct-max-tokens");
const elCfgAgentKind = document.getElementById("cfg-agent-kind");
function showHarnessNote() {
  document.getElementById("harness-note").hidden = elCfgAgentKind.value !== "harness";
}
elCfgAgentKind.addEventListener("change", showHarnessNote);
const elCfgAgentUrl = document.getElementById("cfg-agent-url");
const elCfgAgentToken = document.getElementById("cfg-agent-token");
const elCfgAgentSessionKey = document.getElementById("cfg-agent-session-key");
const elCfgMcpEnabled = document.getElementById("cfg-mcp-enabled");

// Display & Live2D tuner
const elCfgDisplaySize = document.getElementById("cfg-display-size");
const elCfgDisplaySizeVal = document.getElementById("cfg-display-size-val");
const elCfgDisplayFps = document.getElementById("cfg-display-fps");
const elCfgDisplayFpsVal = document.getElementById("cfg-display-fps-val");
const elCfgL2dEnabled = document.getElementById("cfg-live2d-enabled");
const elCfgL2dScale = document.getElementById("cfg-live2d-scale");
const elCfgL2dScaleVal = document.getElementById("cfg-live2d-scale-val");
const elCfgL2dOx = document.getElementById("cfg-live2d-ox");
const elCfgL2dOxVal = document.getElementById("cfg-live2d-ox-val");
const elCfgL2dOy = document.getElementById("cfg-live2d-oy");
const elCfgL2dOyVal = document.getElementById("cfg-live2d-oy-val");
const elCfgL2dModelDir = document.getElementById("cfg-live2d-model-dir");
const elCfgReducedMotion = document.getElementById("cfg-reduced-motion");
const elCfgClickFeedback = document.getElementById("cfg-click-feedback-enabled");

// Live2D Window Mask & Placement Anchor Editor
const elL2dCropDetails = document.getElementById("l2d-crop-details");
const elL2dCropSummaryBadge = document.getElementById("l2d-crop-summary-badge");
const elCfgL2dMaskEnabled = document.getElementById("cfg-live2d-mask-enabled");
const elBtnL2dPreviewRefresh = document.getElementById("btn-l2d-preview-refresh");
const elBtnL2dCropReset = document.getElementById("btn-l2d-crop-reset");
const elL2dPreviewStatus = document.getElementById("l2d-preview-status");
const elL2dPreviewStage = document.getElementById("l2d-preview-stage");
const elL2dPreviewImg = document.getElementById("l2d-preview-img");
const elL2dPreviewEmpty = document.getElementById("l2d-preview-empty");
const elL2dPreviewEmptyText = document.getElementById("l2d-preview-empty-text");
const elL2dShadeLayer = document.getElementById("l2d-shade-layer");
const elL2dShadeCutout = document.getElementById("l2d-shade-cutout");
const elL2dCropBox = document.getElementById("l2d-crop-box");
const elL2dAnchorPin = document.getElementById("l2d-anchor-pin");
const elCfgL2dCropLeft = document.getElementById("cfg-live2d-crop-left");
const elCfgL2dCropTop = document.getElementById("cfg-live2d-crop-top");
const elCfgL2dCropRight = document.getElementById("cfg-live2d-crop-right");
const elCfgL2dCropBottom = document.getElementById("cfg-live2d-crop-bottom");
const elCfgL2dAnchorX = document.getElementById("cfg-live2d-anchor-x");
const elCfgL2dAnchorY = document.getElementById("cfg-live2d-anchor-y");

// Voice & ASR
const elCfgVoiceEnabled = document.getElementById("cfg-voice-enabled");
const elCfgVoiceAutoSend = document.getElementById("cfg-voice-auto-send");
const elCfgVoiceWakeEnabled = document.getElementById("cfg-voice-wake-enabled");
const elCfgVoiceMode = document.getElementById("cfg-voice-mode");
const elCfgVoicePtt = document.getElementById("cfg-voice-ptt");
const elCfgAsrProvider = document.getElementById("cfg-asr-provider");
const elCfgAsrModel = document.getElementById("cfg-asr-model");
const elCfgAsrModelDir = document.getElementById("cfg-asr-model-dir");
const elCfgAsrApiBase = document.getElementById("cfg-asr-api-base");
const elCfgAsrApiKey = document.getElementById("cfg-asr-api-key");

// Vision & Watcher
const elCfgVisionMode = document.getElementById("cfg-vision-mode");
const elCfgVisionScope = document.getElementById("cfg-vision-scope");
const elCfgVisionBackend = document.getElementById("cfg-vision-backend");
const elCfgVisionModel = document.getElementById("cfg-vision-model");
const elCfgVisionBase = document.getElementById("cfg-vision-base");
const elCfgVisionEnabled = document.getElementById("cfg-vision-enabled");
const elCfgVisionAllowCloud = document.getElementById("cfg-vision-allow-cloud");
const elCfgWatcherEnabled = document.getElementById("cfg-watcher-enabled");
const elCfgWatcherMin = document.getElementById("cfg-watcher-min");
const elCfgWatcherMax = document.getElementById("cfg-watcher-max");

// TTS Advanced
const clickField = key => document.getElementById("click-" + key);
function loadClickFeedback(cf = {}) {
  clickField("enabled").checked = cf.enabled !== false;
  clickField("preset").value = cf.weights?.preset ?? 100;
  clickField("key").value = cf.crawler?.api_key || "";
  for (const name of ["crawler", "poetry"]) {
    const entry = cf[name] || {};
    clickField(name).checked = entry.enabled === true;
    clickField(name + "-agree").checked = entry.privacy_acknowledged === true;
    clickField(name + "-words").value = Array.isArray(entry.keywords) ? entry.keywords.join("，") : "";
    clickField(name + "-weight").value = cf.weights?.[name] ?? 50;
  }
  for (const id of ["hitokoto", "wikisource"]) {
    clickField(id).checked = cf.poetry?.sources?.includes(id) ?? true;
  }
}
function saveClickFeedback(cf) {
  const weight = id => Math.max(0, Math.min(10000, Math.floor(Number(clickField(id).value) || 0)));
  cf.enabled = clickField("enabled").checked;
  cf.weights = { ...cf.weights, preset: weight("preset") };
  for (const name of ["crawler", "poetry"]) {
    const entry = cf[name] ||= {};
    entry.enabled = clickField(name).checked;
    entry.privacy_acknowledged = clickField(name + "-agree").checked;
    entry.keywords = clickField(name + "-words").value.split(/[,，]/).map(s => s.trim()).filter(Boolean);
    cf.weights[name] = weight(name + "-weight");
  }
  cf.crawler.api_key = clickField("key").value.trim();
  const order = Array.isArray(cf.poetry.sources) ? cf.poetry.sources : [];
  cf.poetry.sources = [...new Set([...order, "hitokoto", "wikisource"])]
    .filter(id => ["hitokoto", "wikisource"].includes(id) && clickField(id).checked);
}
const elCfgTtsEngine = document.getElementById("cfg-tts-engine");
const elCfgTtsLang = document.getElementById("cfg-tts-lang");
const elCfgTtsEnabled = document.getElementById("cfg-tts-enabled");
const elCfgTtsVol = document.getElementById("cfg-tts-volume");
const elCfgTtsVolVal = document.getElementById("cfg-tts-volume-val");
const elCfgTtsOnnxDir = document.getElementById("cfg-tts-onnx-dir");
const elCfgTtsVitsDir = document.getElementById("cfg-tts-vits-dir");
const elCfgTtsGsvDir = document.getElementById("cfg-tts-gsv-dir");
const gsvFields = [
  ["gsv_timeout_seconds", document.getElementById("cfg-gsv-timeout"), 120],
  ["gsv_top_k", document.getElementById("cfg-gsv-k"), 5],
  ["gsv_top_p", document.getElementById("cfg-gsv-p"), 1],
  ["gsv_temperature", document.getElementById("cfg-gsv-temp"), 1],
  ["gsv_speed", document.getElementById("cfg-gsv-speed"), 1],
];
const ttsRefs = ["zh", "jp", "en"].map(lang => [
  lang,
  document.getElementById("cfg-tts-ref-" + lang),
  document.getElementById("cfg-tts-ref-" + lang + "-text"),
]);
const wizardExtraFields = [
  ["llm.agent.session_id", "cfg-agent-session-id", "str"],
  ["llm.agent.model", "cfg-agent-model", "str"],
  ["llm.agent.history_turns", "cfg-agent-history", "int", { min: 0, max: 100, def: 5, label: "Hermes 最近对话轮数" }],
  ["llm.agent.timeout_seconds", "cfg-agent-timeout", "int", { min: 1, def: 120, label: "Agent 请求超时" }],
  ["llm.agent.allow_insecure_ws", "cfg-agent-ws", "bool"],
  ["llm.agent.tls.verify", "cfg-agent-verify", "bool", { def: true }],
  ["llm.agent.tls.ca_file", "cfg-agent-ca", "str"],
  ["agent_control.listen_host", "cfg-mcp-host", "str", { def: "127.0.0.1" }],
  ["agent_control.allowed_agent_ip", "cfg-mcp-allowed-ip", "str", { def: "127.0.0.1" }],
  ["agent_control.port", "cfg-mcp-port", "int", { min: 0, max: 65535, def: 8765, label: "MCP 端口" }],
  ["agent_control.auth_token", "cfg-mcp-token", "str"],
  ["agent_control.allow_insecure_http", "cfg-mcp-http", "bool"],
  ["agent_control.cert_file", "cfg-mcp-cert", "str"],
  ["agent_control.key_file", "cfg-mcp-key", "str"],
  ["agent_control.ca_file", "cfg-mcp-ca", "str"],
  ["llm.direct.temperature", "cfg-direct-temperature", "num", { min: 0, label: "采样温度" }],
  ["llm.direct.timeout_seconds", "cfg-direct-timeout", "int", { min: 1, label: "请求超时（秒）" }],
  ["voice_input.language", "cfg-voice-language", "str", { def: "zh" }],
  ["voice_input.asr.precision", "cfg-asr-precision", "str", { def: "int8" }],
  ["vision.api_key", "cfg-vision-api-key", "str"],
  ["vision.main_model_supports_images", "cfg-vision-main-supports-images", "bool"],
  ["tts.api_base", "cfg-tts-api-base", "str"],
  ["tts.api_key", "cfg-tts-api-key", "str"],
  ["tts.model", "cfg-tts-model", "str"],
  ["tts.voice", "cfg-tts-voice", "str"],
  ["tts.style", "cfg-tts-style", "str"],
  ["tts.voice_clone", "cfg-tts-voice-clone", "bool"],
  ["tts.clone_ref", "cfg-tts-clone-ref", "str"],
  ["tts.clone_dir", "cfg-tts-clone-dir", "str"],
  ["tts.onnx_speed", "cfg-tts-onnx-speed", "num", { min: 0.3, max: 3, def: 1, label: "本地 ONNX 语速" }],
  ["tts.onnx_num_threads", "cfg-tts-onnx-threads", "int", { min: 1, max: 16, def: 2, label: "推理线程数" }],
  ["tts.onnx_speaker", "cfg-tts-onnx-speaker", "int", { min: 0, max: 1000, def: 0, label: "说话人编号" }],
  ["onebot.reverse_ws.port", "cfg-ob-rev-port", "int", { def: 14321, min: 1, max: 65535, label: "反向 WebSocket 端口" }],
  ["onebot.forward_ws.reconnect_initial_ms", "cfg-ob-fwd-initial", "int", { min: 100, max: 600000, def: 1000, label: "重连初始等待（毫秒）" }],
  ["onebot.forward_ws.reconnect_max_ms", "cfg-ob-fwd-max", "int", { min: 100, max: 3600000, def: 30000, label: "重连最长等待（毫秒）" }],
  ["onebot.http_api.timeout_s", "cfg-ob-api-timeout", "num", { min: 0.5, max: 120, def: 10, label: "HTTP API 超时（秒）" }],
  ["onebot.hub.push_timeout_s", "cfg-ob-push-timeout", "num", { min: 0.5, max: 60, def: 5, label: "Hub 推送超时（秒）" }],
  ["onebot.queue.max_pending", "cfg-ob-queue-limit", "int", { min: 1, max: 256, def: 16, label: "等待队列上限" }],
  ["onebot.queue.turn_timeout_s", "cfg-ob-turn-timeout", "num", { min: 5, max: 3600, def: 180, label: "单轮会话超时（秒）" }],
  ["onebot.forward_ws.reconnect", "cfg-ob-fwd-retry", "bool", { def: true }],
  ["onebot.reverse_ws.allow_insecure_remote", "cfg-ob-rev-remote", "bool"],
  ["onebot.http_post.allow_insecure_remote", "cfg-ob-post-remote", "bool"],
  ["onebot.hub.allow_insecure_remote", "cfg-ob-hub-remote", "bool"],
  ["onebot.http_post.host", "cfg-ob-http-post-host", "str", { def: "127.0.0.1" }],
  ["onebot.http_post.port", "cfg-ob-http-post-port", "int", { def: 14321, min: 1, max: 65535, label: "HTTP POST 端口" }],
  ["onebot.hub.host", "cfg-ob-hub-host", "str", { def: "127.0.0.1" }],
  ["onebot.hub.port", "cfg-ob-hub-port", "int", { def: 14321, min: 1, max: 65535, label: "Hub 端口" }],
  ["onebot.hub.access_token", "cfg-ob-hub-token", "str"],
  ["onebot.hub.publish_events", "cfg-ob-hub-publish", "bool"],
  ["onebot.hub.allow_send", "cfg-ob-hub-allow-send", "bool"],
  ["onebot.hub.push_urls", "cfg-ob-hub-push-urls", "lines"],
  ["onebot.hub.push_token", "cfg-ob-hub-push-token", "str"],
  ["onebot.self_ids", "cfg-ob-self-ids", "u64s", { label: "自身账号 ID (self_ids)" }],
  ["onebot.allow.users", "cfg-ob-allow-users", "u64s", { label: "允许用户 ID (allow.users)" }],
  ["onebot.allow.group_ids", "cfg-ob-allow-group-ids", "u64s", { label: "允许群号 (allow.group_ids)" }],
  ["onebot.allow.private", "cfg-ob-allow-private", "bool"],
  ["onebot.allow.groups", "cfg-ob-allow-groups", "bool"],
  ["onebot.allow.require_at", "cfg-ob-allow-require-at", "bool", { def: true }],
].map(([path, id, kind, opts = {}]) => ({ path: path.split("."), id, el: document.getElementById(id), kind, opts }));
const wizardExtraInit = new Map();
const ttsRefInit = new Map();

function getCfgPath(obj, keys) {
  let cur = obj;
  for (const k of keys) {
    if (!cur || typeof cur !== "object") return undefined;
    cur = cur[k];
  }
  return cur;
}

function setCfgPath(obj, keys, value) {
  let cur = obj;
  for (let i = 0; i < keys.length - 1; i++) {
    const k = keys[i];
    if (!cur[k] || typeof cur[k] !== "object") cur[k] = {};
    cur = cur[k];
  }
  cur[keys[keys.length - 1]] = value;
}

function delCfgPath(obj, keys) {
  let cur = obj;
  for (let i = 0; i < keys.length - 1; i++) {
    cur = cur?.[keys[i]];
    if (!cur || typeof cur !== "object") return;
  }
  delete cur[keys[keys.length - 1]];
}

function openAncestorDetails(el) {
  for (let p = el?.parentElement; p; p = p.parentElement) {
    if (p.tagName === "DETAILS") p.open = true;
    if (p.classList?.contains("disclosure-body") && p.hidden) p.hidden = false;
  }
}

function failWizardField(el, msg) {
  if (typeof settings?.openField === "function") settings.openField(el);
  else openAncestorDetails(el);
  elCfgFeedback.textContent = msg;
  elCfgFeedback.style.color = "var(--danger)";
  if (el) {
    el.setCustomValidity(msg);
    el.focus();
    el.reportValidity();
  }
  return false;
}

function parseSafePosIntList(raw, label) {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, value: [] };
  const parts = trimmed.split(/[\s,，]+/).filter(Boolean);
  if (parts.length === 0) return { ok: false, error: `${label} 不能为空分隔符，请输入正整数或留空。` };
  const out = [];
  for (const part of parts) {
    if (!/^[1-9]\d*$/.test(part)) {
      return { ok: false, error: `${label} 包含无效值「${part}」，仅支持十进制正整数。` };
    }
    const num = Number(part);
    if (!Number.isSafeInteger(num) || num < 1 || String(num) !== part) {
      return { ok: false, error: `${label} 数值「${part}」超出安全正整数范围（1–${Number.MAX_SAFE_INTEGER}）。` };
    }
    out.push(num);
  }
  return { ok: true, value: out };
}

function loadExtraWizardFields(cfg) {
  for (const { path, id, el, kind, opts } of wizardExtraFields) {
    if (!el) continue;
    el.setCustomValidity("");
    const raw = getCfgPath(cfg, path);
    if (kind === "bool") {
      const checked = raw === undefined || raw === null ? Boolean(opts.def) : Boolean(raw);
      el.checked = checked;
      wizardExtraInit.set(id, checked);
    } else if (kind === "lines") {
      el.value = Array.isArray(raw) ? raw.join("\n") : "";
      wizardExtraInit.set(id, el.value);
    } else if (kind === "u64s") {
      el.value = Array.isArray(raw) ? raw.join(", ") : "";
      wizardExtraInit.set(id, el.value);
    } else if (kind === "num" || kind === "int") {
      el.value = raw !== undefined && raw !== null ? String(raw) : (opts.def !== undefined ? String(opts.def) : "");
      wizardExtraInit.set(id, el.value);
    } else {
      el.value = raw !== undefined && raw !== null && raw !== "" ? String(raw) : (opts.def ?? "");
      wizardExtraInit.set(id, el.value);
    }
  }
  for (const [lang, pathEl, textEl] of ttsRefs) {
    const ref = cfg.tts?.reference_audios?.[lang];
    const path = ref?.path || "";
    const text = ref?.text || "";
    if (pathEl) pathEl.value = path;
    if (textEl) textEl.value = text;
    ttsRefInit.set(lang, { path, text });
  }
}

function saveExtraWizardFields(next) {
  for (const { path, id, el, kind, opts } of wizardExtraFields) {
    if (!el) continue;
    el.setCustomValidity("");
    const raw = getCfgPath(next, path);
    const init = wizardExtraInit.get(id);
    if (kind === "bool") {
      if (el.checked === init && raw === undefined) continue;
      setCfgPath(next, path, el.checked);
    } else if (kind === "str") {
      if (el.value === init) {
        if (opts.def && (raw === undefined || raw === null || raw === "")) setCfgPath(next, path, opts.def);
        continue;
      }
      setCfgPath(next, path, el.value.trim() || (opts.def ?? ""));
    } else if (kind === "lines") {
      if (el.value === init && (raw === undefined || Array.isArray(raw))) continue;
      setCfgPath(next, path, el.value.split(/\r?\n/).map(s => s.trim()).filter(Boolean));
    } else if (kind === "u64s") {
      if (el.value === init && (raw === undefined || Array.isArray(raw))) continue;
      const parsed = parseSafePosIntList(el.value, opts.label || id);
      if (!parsed.ok) return failWizardField(el, parsed.error);
      setCfgPath(next, path, parsed.value);
    } else if (kind === "num" || kind === "int") {
      const unmodified = el.value === init && !el.validity.badInput;
      if (unmodified) {
        if ((raw === undefined || raw === null) && opts.def !== undefined) setCfgPath(next, path, opts.def);
        continue;
      }
      if (el.value === "" && !el.validity.badInput) {
        if (opts.def !== undefined) {
          el.value = String(opts.def);
          setCfgPath(next, path, opts.def);
        } else if (raw !== undefined) {
          delCfgPath(next, path);
        }
        continue;
      }
      const n = el.valueAsNumber;
      const label = opts.label || id;
      if (el.validity.badInput || !Number.isFinite(n)) {
        return failWizardField(el, `${label} 必须是有效数字。`);
      }
      if (kind === "int" && !Number.isInteger(n)) {
        return failWizardField(el, `${label} 必须是整数。`);
      }
      if (opts.min !== undefined && n < opts.min) {
        return failWizardField(el, `${label} 不能小于 ${opts.min}。`);
      }
      if (opts.max !== undefined && n > opts.max) {
        return failWizardField(el, `${label} 不能大于 ${opts.max}。`);
      }
      setCfgPath(next, path, n);
    }
  }
  for (const [lang, pathEl, textEl] of ttsRefs) {
    if (!pathEl || !textEl) continue;
    const init = ttsRefInit.get(lang) || { path: "", text: "" };
    const path = pathEl.value.trim();
    const pathChanged = pathEl.value !== init.path && path !== init.path.trim();
    const textChanged = textEl.value !== init.text;
    if (!pathChanged && !textChanged) continue;
    next.tts.reference_audios ||= {};
    const prev = next.tts.reference_audios[lang];
    const base = prev && typeof prev === "object" ? prev : {};
    next.tts.reference_audios[lang] = {
      ...base,
      path,
      text: pathChanged && !textChanged ? "" : textEl.value.trim(),
    };
  }
  return true;
}
const elCfgTtsTransPrefer = document.getElementById("cfg-tts-trans-prefer");
const elCfgTtsTransUnsup = document.getElementById("cfg-tts-trans-unsup");
const elVoicePacksList = document.getElementById("voice-packs-list");

// OneBot progressive disclosure
const elCfgOneBotEnabled = document.getElementById("cfg-onebot-enabled");
const elCfgOneBotMode = document.getElementById("cfg-onebot-mode");
const elOneBotHubNote = document.getElementById("onebot-hub-allow-note");
const elObFwdEnabled = document.getElementById("cfg-ob-fwd-enabled");
const elObFwdPanel = document.getElementById("ob-fwd-panel");
const elObFwdUrl = document.getElementById("cfg-ob-fwd-url");
const elObFwdToken = document.getElementById("cfg-ob-fwd-token");
const elObRevEnabled = document.getElementById("cfg-ob-rev-enabled");
const elObRevPanel = document.getElementById("ob-rev-panel");
const elObRevHost = document.getElementById("cfg-ob-rev-host");
const elObRevPath = document.getElementById("cfg-ob-rev-path");
const elObRevToken = document.getElementById("cfg-ob-rev-token");
const elObHttpApiEnabled = document.getElementById("cfg-ob-http-api-enabled");
const elObHttpApiPanel = document.getElementById("ob-http-api-panel");
const elObHttpApiBase = document.getElementById("cfg-ob-http-api-base");
const elObHttpApiToken = document.getElementById("cfg-ob-http-api-token");
const elObHttpPostEnabled = document.getElementById("cfg-ob-http-post-enabled");
const elObHttpPostPanel = document.getElementById("ob-http-post-panel");
const elObHttpPostPath = document.getElementById("cfg-ob-http-post-path");
const elObHttpPostToken = document.getElementById("cfg-ob-http-post-token");
const elObHubEnabled = document.getElementById("cfg-ob-hub-enabled");
const elObHubPanel = document.getElementById("ob-hub-panel");
const elObHubWs = document.getElementById("cfg-ob-hub-ws");
const elObHubHttp = document.getElementById("cfg-ob-hub-http");

const elPaidNotice = document.getElementById("paid-channel-notice");
const elOfficialChannels = document.getElementById("official-channels-list");
const elCfgFeedback = document.getElementById("cfg-feedback");

// Runtime state
let standbyEnabled = false;
let voiceState = "idle";
let isSending = false;
let loadedConfig = null;
let providerPresets = [];
let attachmentReads = Promise.resolve();
let pendingAttachments = [];
let imeComposing = false;
let lastCompositionEndAt = 0;
let globalImeComposing = false;
let lastGlobalCompositionEndAt = 0;
let activeTab = "chat";
let ipcConnected = false;

// Panel navigation & timeline concurrency state
let panelNavSeq = 0;
let timelineRequestSeq = 0;
let activeReplyFocus = null;
let pendingConnectedTarget = null;
let bootstrapCompleted = false;

// Growth (single numeric affection) state
let lastAffection = null;
let growthLoading = false;
let growthRequestSeq = 0;
let growthRefreshTimer = null;

// Draft versioning & in-flight turn tracking
let draftVersion = 0;
let submitSeq = 0;
let pendingSubmits = []; // [{ id, raw, text, firstLine, body, attachments, createdAt }]
const turnSnapshots = new Map(); // turn_id -> { raw, text, body, attachments }
const chatSession = createChatSession(() => scrollChatBottomIfNeeded(false));
let pendingRecoverSnapshot = null;
let activeTurnId = null;
let latestChatTurnId = null;
let thinkingNode = null;
let paletteImeComposing = false;
let lastPaletteCompositionEndAt = 0;

function formatClock(date = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

let feedbackClearTimer = null;
let timelinePinnedBottom = true;

function syncComposerNoteVisibility() {
  if (!elComposerNote) return;
  const hasFeedback = Boolean(elFeedback?.textContent?.trim());
  const hasIme = Boolean(elImeStatus?.textContent?.trim());
  elComposerNote.classList.toggle("composer-note--empty", !hasFeedback && !hasIme);
}

function setFeedback(msg, isError = true) {
  if (feedbackClearTimer !== null) {
    clearTimeout(feedbackClearTimer);
    feedbackClearTimer = null;
  }
  const text = msg || "";
  elFeedback.textContent = text;
  elFeedback.style.color = isError ? "var(--danger)" : "var(--success)";
  syncComposerNoteVisibility();
  if (!isError && text.startsWith("已提交")) {
    feedbackClearTimer = setTimeout(() => {
      feedbackClearTimer = null;
      if (elFeedback.textContent === text) {
        elFeedback.textContent = "";
        syncComposerNoteVisibility();
      }
    }, 2500);
  }
}

function setConnectionBadge(connected, text, title = "") {
  const wasConnected = ipcConnected;
  ipcConnected = connected === true;
  elStatusBadge.classList.remove(
    "status-pill--connected",
    "status-pill--error",
    "status-pill--pending"
  );
  if (connected === true) elStatusBadge.classList.add("status-pill--connected");
  else if (connected === false) elStatusBadge.classList.add("status-pill--error");
  else elStatusBadge.classList.add("status-pill--pending");
  elStatusText.textContent = text;
  if (title) elStatusBadge.title = title;
  syncGrowthInteractiveState({ showDisconnectNotice: connected === false && (wasConnected || isGrowthTabVisible()) });
}

function setVoiceBadge(state, detail) {
  voiceState = state || "idle";
  if (elVoiceBadge) {
    elVoiceBadge.textContent =
      voiceState === "listening"
        ? "收音中…"
        : voiceState === "processing"
          ? "语音转写中…"
          : voiceState === "error"
            ? "语音异常"
            : "语音待命";
    if (detail) elVoiceBadge.title = detail;
  }
  if (elBtnVoiceToggle) {
    const active = voiceState === "listening" || voiceState === "processing";
    elBtnVoiceToggle.classList.toggle("icon-btn--active", active);
    elBtnVoiceToggle.title = active ? "停止语音" : "语音输入";
    elBtnVoiceToggle.setAttribute("aria-label", active ? "停止语音" : "语音输入");
  }
}

function setImeBadge(mode, text) {
  if (!elImeStatus) return;
  elImeStatus.classList.remove("ime-pill--idle", "ime-pill--composing", "ime-pill--committed");
  elImeStatus.classList.add(`ime-pill--${mode}`);
  elImeStatus.textContent = mode === "composing" ? text : "";
  syncComposerNoteVisibility();
}

function updateAffectionBadge(affection) {
  if (affection === undefined || affection === null) return;
  const num = Number(affection);
  if (!Number.isFinite(num)) return;
  lastAffection = num;
  if (elAffectionBadge) {
    elAffectionBadge.textContent = `好感 ${num}`;
  }
  if (elGrowthAffectionVal) {
    elGrowthAffectionVal.textContent = String(num);
  }
}

function applyPetSnapshot(snapshot) {
  if (!snapshot) return;
  elRenderMode.textContent = snapshot.render_mode === "live2d" ? "动态形象"
    : ["sprite", "png", "sprite_fallback"].includes(snapshot.render_mode) ? "静态形象"
    : snapshot.render_mode === "headless" ? "无窗口" : "未检查";
  document.querySelectorAll("[data-model-controls]").forEach(group => {
    group.hidden = snapshot.render_mode !== "live2d";
  });
  const [x, y] = snapshot.window_pos || [0, 0];
  const [w, h] = snapshot.window_size || [0, 0];
  elGeometry.textContent = [x, y, w, h].every(Number.isFinite)
    ? `位置 (${x}, ${y}) · 尺寸 ${w}×${h}` : "窗口信息不可用";

  standbyEnabled = Boolean(snapshot.standby_click_through);
  elStandbyText.textContent = standbyEnabled ? "开启（穿透）" : "关闭（可交互）";
  elBtnStandby.setAttribute("aria-pressed", String(standbyEnabled));

  elChatCount.textContent = `累计回传 ${Number(snapshot.chat_count ?? 0)} 条 · 支持流式分段、语音闭环与多模态附件`;
  if (snapshot.voice_state) setVoiceBadge(snapshot.voice_state);
}

let motionSeq = 0;
function applyMotionPreference(enabled) {
  motionSeq++;
  document.documentElement.toggleAttribute("data-reduced-motion", Boolean(enabled));
}

const controlField = key => document.getElementById("cfg-mcp-" + key);
function viaAgentLink(llm) {
  return llm?.mode === "agent" && llm.agent?.kind === "agent_link";
}

function updateControlWarning(cfg) {
  const c = cfg?.agent_control;
  const local = /^(127\.|::1$)/.test(c?.listen_host || "127.0.0.1");
  document.getElementById("mcp-active-risk").hidden = !(
    c?.enabled && !viaAgentLink(cfg.llm) && !local && c.allow_insecure_http && !c.cert_file && !c.key_file
  );
}

const voiceDevice = document.getElementById("cfg-voice-device");
const voiceDeviceStatus = document.getElementById("voice-device-status");
const refreshDevices = document.getElementById("btn-voice-devices");
let deviceListVersion = 0;

function loadVoiceDevices(voice, names = null) {
  const current = voice.input_device_name || "";
  const pending = !current && voice.input_device_index != null;
  const devices = [...new Set(names || [])];
  const options = [new Option("系统默认麦克风", "")];
  if (current && !devices.includes(current)) {
    options.push(new Option(current + (names ? "（当前不可用）" : ""), current));
  }
  for (const name of devices) options.push(new Option(name, name));
  if (pending) {
    const old = new Option("原版设备 #" + voice.input_device_index + "（请重选）", "");
    old.dataset.pending = "true";
    old.disabled = true;
    options.unshift(old);
  }
  voiceDevice.replaceChildren(...options);
  if (pending) voiceDevice.selectedIndex = 0;
  else voiceDevice.value = current;
  voiceDeviceStatus.textContent = pending
    ? "原版设备编号无法对应到本机。请选择麦克风或系统默认设备，保存后生效。"
    : names ? "找到 " + devices.length + " 个输入设备。刷新不会开始录音。"
    : "刷新只列出设备名称，不会打开录音。";
}

function selectedInput() {
  return {
    input_device_name: voiceDevice.value,
    input_device_index: voiceDevice.selectedOptions[0]?.dataset.pending
      ? loadedConfig?.voice_input?.input_device_index : null,
  };
}

voiceDevice.addEventListener("change", () => {
  voiceDeviceStatus.textContent = "保存后，语音输入和唤醒使用同一台设备。";
});

refreshDevices.addEventListener("click", async () => {
  const version = ++deviceListVersion;
  refreshDevices.disabled = true;
  try {
    const res = await callBackend("list_input_devices");
    if (version === deviceListVersion) loadVoiceDevices(selectedInput(), res.payload.devices);
  } catch (err) {
    if (version === deviceListVersion) voiceDeviceStatus.textContent = "刷新失败：" + err;
  } finally {
    refreshDevices.disabled = false;
  }
});

function updateAgentWarnings() {
  const verify = document.getElementById("cfg-agent-verify");
  verify.disabled = loadedConfig?.llm?.agent?.tls?.verify !== false;
  document.getElementById("cfg-agent-verify-note").hidden = verify.checked;
  document.getElementById("cfg-agent-ws-warning").hidden = !document.getElementById("cfg-agent-ws").checked;
}

function updateControlForm() {
  const shared = elCfgMode.value === "agent" && elCfgAgentKind.value === "agent_link";
  const saved = loadedConfig?.agent_control;
  const enabled = elCfgMcpEnabled.checked && !shared;
  controlField("summary").textContent = shared
    ? "Agent Link 在当前连接上提供工具，不另开 MCP 监听。"
    : "Hermes 和 OpenClaw 可连接此服务。默认仅限本机。";
  controlField("warning").hidden = !enabled || !controlField("http").checked;
  const ready = enabled && saved?.enabled && !viaAgentLink(loadedConfig?.llm) &&
    controlField("token").value === (saved.auth_token || "");
  for (const button of document.querySelectorAll("[data-mcp-action]")) {
    button.disabled = !ready;
  }
  controlField("feedback").textContent = ready
    ? "仅操作已保存的令牌，需要在桌宠窗口确认。"
    : "先启用并保存控制服务，再管理令牌。";
}

const elCfgTheme = document.getElementById("cfg-theme");
const elCfgTextColor = document.getElementById("cfg-text-color");
const elCfgFontScale = document.getElementById("cfg-font-scale");
const elCfgFontValue = document.getElementById("cfg-font-scale-val");
const elAppearanceNote = document.getElementById("appearance-note");
const themeChoice = cfg => cfg?.ui?.theme?.trim().toLowerCase() === "light" ? "light" : "dark";
const fontScale = cfg => Math.min(1.5, Math.max(0.8, Number(cfg?.display?.font_scale) || 1));
const rgbHex = text => /^#?[0-9a-f]{6}$/i.test(text.trim())
  ? "#" + text.trim().replace(/^#/, "").toUpperCase() : "";

function colorLuminance(hex) {
  const [r, g, b] = [1, 3, 5].map(i => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function applyAppearance(cfg) {
  const root = document.documentElement;
  root.dataset.theme = themeChoice(cfg);
  root.style.setProperty("--ui-font-scale", String(fontScale(cfg)));
  root.style.removeProperty("--text-primary");
  const color = rgbHex(cfg.ui?.text_color || "");
  const style = getComputedStyle(root);
  const fg = colorLuminance(color);
  const readable = color && ["--canvas", "--surface", "--surface-elevated"].every(name => {
    const bg = colorLuminance(style.getPropertyValue(name).trim());
    return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05) >= 4.5;
  });
  if (readable) root.style.setProperty("--text-primary", color);
  elAppearanceNote.textContent = !readable && cfg.ui?.text_color
    ? "已保留原字色。颜色无效或与背景太接近，当前显示主题默认字色。"
    : "保存后应用。正文颜色与背景太接近时使用主题默认字色。";
}

function loadAppearance(cfg) {
  elCfgTheme.value = themeChoice(cfg);
  elCfgTextColor.value = cfg.ui?.text_color || "";
  elCfgTextColor.setCustomValidity("");
  elCfgFontScale.value = String(Math.round(fontScale(cfg) * 100));
  elCfgFontValue.textContent = elCfgFontScale.value + "%";
  applyAppearance(cfg);
}

function saveAppearance(next) {
  next.ui ||= {};
  if (elCfgTheme.value !== themeChoice(next)) next.ui.theme = elCfgTheme.value;
  if (elCfgTextColor.value !== (next.ui.text_color || "")) {
    const text = elCfgTextColor.value.trim();
    const color = rgbHex(text);
    if (text && !color) return failWizardField(elCfgTextColor, "请输入六位十六进制颜色，例如 #304050。");
    next.ui.text_color = color;
  }
  if (Number(elCfgFontScale.value) !== Math.round(fontScale(next) * 100)) {
    next.display.font_scale = Number(elCfgFontScale.value) / 100;
  }
  return true;
}

elCfgTextColor.addEventListener("input", () => elCfgTextColor.setCustomValidity(""));
elCfgFontScale.addEventListener("input", () => {
  elCfgFontValue.textContent = elCfgFontScale.value + "%";
});

async function restoreDisplayPreferences() {
  const seq = ++motionSeq;
  try {
    const cfg = (await callBackend("get_config")).payload;
    if (cfg && seq === motionSeq) {
      applyMotionPreference(cfg.display?.reduced_motion);
      applyAppearance(cfg);
      updateControlWarning(cfg);
    }
  } catch (_) {
    // Fall back to the system preference while disconnected.
  }
}

function applyConnectionInfo(info) {
  if (!info) return;
  // The host remembers the active endpoint. Keep addresses and errors out of the panel.
  elEndpointLabel.textContent = info.connected ? "已连接" : "未连接";
  if (info.connected) {
    if (!ipcConnected) void restoreDisplayPreferences();
    setConnectionBadge(true, "已连接", "已连接桌宠");
    setFeedback("");
  } else {
    setConnectionBadge(false, "未连接", "暂时无法连接桌宠");
    if (info.last_error) setFeedback("请确认桌宠正在运行，然后重新连接。", true);
  }
  if (info.snapshot) applyPetSnapshot(info.snapshot);
}

function isTimelineNearBottom() {
  if (!elTimelineScroll) return true;
  return elTimelineScroll.scrollHeight - elTimelineScroll.scrollTop - elTimelineScroll.clientHeight <= 64;
}

if (elTimelineScroll) {
  elTimelineScroll.addEventListener("scroll", () => {
    timelinePinnedBottom = isTimelineNearBottom();
  }, { passive: true });
}

function scrollChatBottomIfNeeded(force = false) {
  if (!elTimelineScroll) return;
  if (force || timelinePinnedBottom) {
    elTimelineScroll.scrollTop = elTimelineScroll.scrollHeight;
    timelinePinnedBottom = true;
  }
}

function syncChatEmptyState() {
  if (!elChatEmpty || !elTimeline) return;
  const hasTools = Boolean(elChatToolsHost && !elChatToolsHost.hidden && elChatToolsHost.childElementCount > 0);
  elChatEmpty.hidden = elTimeline.children.length > 0 || hasTools;
}

function clearThinkingBubble() {
  if (thinkingNode) {
    thinkingNode.remove();
    thinkingNode = null;
  }
  syncChatEmptyState();
}

function showThinkingBubble() {
  if (!elTimeline || thinkingNode) return;
  const row = document.createElement("div");
  row.className = "msg msg--mea msg--thinking";
  const avatar = document.createElement("span");
  avatar.className = "cube cube--sm";
  avatar.setAttribute("aria-hidden", "true");
  const wrap = document.createElement("div");
  wrap.className = "msg-body-wrap";
  const bubble = document.createElement("div");
  bubble.className = "msg-bubble";
  const dots = document.createElement("span");
  dots.className = "typing-dots";
  dots.setAttribute("aria-label", "Mea 正在思考");
  for (let i = 0; i < 3; i++) dots.append(document.createElement("i"));
  bubble.append(dots);
  wrap.append(bubble);
  row.append(avatar, wrap);
  elTimeline.append(row);
  thinkingNode = row;
  syncChatEmptyState();
  scrollChatBottomIfNeeded(false);
}

function appendSafeInlineText(parent, text) {
  // Strictly DOM-only inline code parsing (zero innerHTML)
  const str = String(text ?? "");
  const parts = str.split(/(`[^`\n]+`)/g);
  for (const part of parts) {
    if (!part) continue;
    if (part.length >= 2 && part.startsWith("`") && part.endsWith("`")) {
      const code = document.createElement("code");
      code.className = "md-inline-code";
      code.textContent = part.slice(1, -1);
      parent.append(code);
    } else {
      parent.append(document.createTextNode(part));
    }
  }
}

function renderSafeRichText(container, rawText) {
  const str = String(rawText ?? "");
  const fenceRe = /```([a-zA-Z0-9_-]*)\n?([\s\S]*?)```/g;
  let lastIdx = 0;
  let match;
  while ((match = fenceRe.exec(str)) !== null) {
    const before = str.slice(lastIdx, match.index);
    if (before.trim()) {
      const p = document.createElement("p");
      p.className = "md-p";
      appendSafeInlineText(p, before.replace(/^\n+|\n+$/g, ""));
      container.append(p);
    }
    const wrap = document.createElement("div");
    wrap.className = "md-codewrap";
    const head = document.createElement("div");
    head.className = "md-codehead";
    head.append(document.createTextNode(match[1] || "text"));
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "btn-text btn-sm";
    copyBtn.textContent = "复制";
    const codeContent = match[2].replace(/\n$/, "");
    copyBtn.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(codeContent);
        copyBtn.textContent = "已复制";
        setTimeout(() => { copyBtn.textContent = "复制"; }, 1400);
      } catch {}
    });
    head.append(copyBtn);
    const pre = document.createElement("pre");
    pre.className = "md-code";
    pre.textContent = codeContent;
    wrap.append(head, pre);
    container.append(wrap);
    lastIdx = fenceRe.lastIndex;
  }
  const tail = str.slice(lastIdx);
  if (tail || lastIdx === 0) {
    const p = document.createElement("p");
    p.className = "md-p";
    appendSafeInlineText(p, lastIdx === 0 ? tail : tail.replace(/^\n+/, ""));
    container.append(p);
  }
}

function makeBubbleRow(role, text, { meta = "", grouped = false, isError = false, rich = false } = {}) {
  const row = document.createElement("div");
  row.className = `msg msg--${role}${grouped ? " msg--grouped" : ""}${isError ? " msg--error" : ""}`;
  if (role === "mea") {
    const avatar = document.createElement("span");
    avatar.className = "cube cube--sm";
    avatar.setAttribute("aria-hidden", "true");
    row.append(avatar);
  }
  const wrap = document.createElement("div");
  wrap.className = "msg-body-wrap";
  const bubbleRow = document.createElement("div");
  bubbleRow.className = "msg-bubble-row";

  const bubble = document.createElement("div");
  bubble.className = "msg-bubble";
  if (rich && !isError) {
    renderSafeRichText(bubble, text);
  } else {
    bubble.textContent = text ?? "";
  }

  const side = document.createElement("div");
  side.className = "msg-side-meta";
  if (meta) {
    const time = document.createElement("span");
    time.className = "msg-time";
    time.textContent = meta;
    side.append(time);
  }
  if (text) {
    const cp = document.createElement("button");
    cp.type = "button";
    cp.className = "msg-copy-btn";
    cp.title = "复制内容";
    cp.setAttribute("aria-label", "复制内容");
    cp.textContent = "⎘";
    cp.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(String(text));
        cp.classList.add("msg-copy-btn--done");
        side.classList.add("msg-side-meta--copied");
        cp.textContent = "✓";
        setTimeout(() => {
          cp.classList.remove("msg-copy-btn--done");
          side.classList.remove("msg-side-meta--copied");
          cp.textContent = "⎘";
        }, 1200);
      } catch {}
    });
    side.append(cp);
  }

  bubbleRow.append(bubble, side);
  wrap.append(bubbleRow);
  row.append(wrap);
  return row;
}

function appendTimelineCard({
  kind = "turn",
  title,
  meta,
  body,
  ack,
  turnId = null,
  files = [],
  isTarget = false,
  autoScroll = true,
  container = elTimeline,
}) {
  const card = document.createElement("article");
  card.className = `turn-card${kind !== "turn" ? ` turn-card--${kind}` : ""}${isTarget ? " turn-card--target" : ""}`;
  if (turnId !== null && turnId !== undefined && String(turnId).trim()) {
    card.dataset.turnId = String(turnId).trim();
  }

  if (kind === "system") {
    const sysRow = document.createElement("div");
    sysRow.className = "msg msg--system";
    const pill = document.createElement("span");
    pill.className = "msg-system-pill";
    pill.textContent = body ? `${title ? title + " · " : ""}${body}` : (title || "");
    sysRow.append(pill);
    card.append(sysRow);
  } else if (kind === "event") {
    // Mea bubble (or voice transcript notice)
    const isMea = !String(title || "").includes("语音识别转写");
    const role = isMea ? "mea" : "user";
    const displayBody = body ?? "";
    card.append(makeBubbleRow(role, displayBody, { meta: meta || formatClock(), rich: isMea }));
  } else if (kind === "error") {
    const errText = ack ? `${body ? body + "\n" : ""}${ack}` : (body ?? "");
    card.append(makeBubbleRow("mea", errText, { meta: meta || formatClock(), isError: true }));
  } else {
    if (isTarget) {
      const targetBadge = document.createElement("span");
      targetBadge.className = "turn-target-badge";
      targetBadge.textContent = "当前定位";
      card.append(targetBadge);
    }
    const userText = chatSession.userText(body, files);
    const userRow = makeBubbleRow("user", userText, { meta: meta || "" });
    chatSession.decorate(userRow, turnId, files, userText, kind === "failed-turn");
    card.append(userRow);

    if (ack) {
      const meaText = String(ack).replace(/^Mea：/, "");
      card.append(makeBubbleRow("mea", meaText, { meta: isTarget ? "完整回复" : "", rich: true, isError: kind === "failed-turn" }));
    }
  }

  if (container === elTimeline && thinkingNode) {
    elTimeline.insertBefore(card, thinkingNode);
  } else {
    container.appendChild(card);
  }
  if (container === elTimeline) {
    syncChatEmptyState();
    if (autoScroll) {
      scrollChatBottomIfNeeded(false);
    }
  }
  return card;
}

// ============================================================================
// Focused Reply Readable Area (Safe DOM API, dynamically mounted in timeline)
// ============================================================================
let replyFocusElements = null;

function ensureReplyFocusPanel() {
  if (replyFocusElements) return replyFocusElements;
  const parent = elTimeline?.parentElement;
  if (!parent) return null;

  const panel = document.createElement("aside");
  panel.id = "reply-focus-panel";
  panel.className = "reply-focus-panel";
  panel.setAttribute("aria-live", "polite");
  panel.hidden = true;

  const head = document.createElement("div");
  head.className = "reply-focus-head";

  const tags = document.createElement("div");
  tags.className = "reply-focus-tags";

  const badge = document.createElement("span");
  badge.className = "reply-focus-badge";
  badge.textContent = "定位回复";

  const status = document.createElement("span");
  status.className = "reply-focus-status";

  tags.append(badge, status);

  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "reply-focus-close";
  closeBtn.setAttribute("aria-label", "收起定位回复");
  closeBtn.textContent = "×";
  closeBtn.addEventListener("click", () => {
    hideReplyFocusPanel({ clearFocus: true });
  });

  head.append(tags, closeBtn);

  const prompt = document.createElement("p");
  prompt.className = "reply-focus-prompt";
  prompt.hidden = true;

  const body = document.createElement("p");
  body.className = "reply-focus-body";

  const hint = document.createElement("p");
  hint.className = "reply-focus-hint";
  hint.hidden = true;

  panel.append(head, prompt, body, hint);
  parent.insertBefore(panel, elTimeline);

  replyFocusElements = { panel, badge, status, prompt, body, hint };
  return replyFocusElements;
}

function clearTimelineTargetHighlight() {
  if (!elTimeline) return;
  elTimeline.querySelectorAll(".turn-card--target").forEach((card) => {
    card.classList.remove("turn-card--target");
    card.querySelectorAll(".turn-target-badge").forEach((b) => b.remove());
  });
}

function hideReplyFocusPanel({ clearFocus = true } = {}) {
  if (clearFocus) {
    activeReplyFocus = null;
    clearTimelineTargetHighlight();
  }
  if (!replyFocusElements) return;
  const { panel, status, prompt, body, hint } = replyFocusElements;
  panel.hidden = true;
  panel.classList.remove("reply-focus-panel--notice");
  status.textContent = "";
  prompt.textContent = "";
  prompt.hidden = true;
  body.textContent = "";
  hint.textContent = "";
  hint.hidden = true;
}

function extractTurnSegments(turn) {
  return (turn.segments || []).map((seg) => seg.display_text?.trim()).filter(Boolean);
}

function extractTurnReplyText(turn) {
  return extractTurnSegments(turn).join("\n") || turn.error_text || "";
}

function showReplyFocusTurn(turn, { generating = false } = {}) {
  const ui = ensureReplyFocusPanel();
  if (!ui) return;
  const { panel, badge, status, prompt, body, hint } = ui;
  const segParts = extractTurnSegments(turn);
  const fullReply = extractTurnReplyText(turn);
  const userText = typeof turn?.user_text === "string" ? turn.user_text.trim() : "";
  const isError = String(turn?.status || "").trim().toLowerCase() === "error" ||
    String(turn?.status || "").trim().toLowerCase() === "failed";

  panel.classList.remove("reply-focus-panel--notice");
  badge.textContent = generating ? "定位回复 · 生成中" : "定位完整回复";

  if (generating) {
    status.textContent = segParts.length > 0
      ? `已生成 ${segParts.length} 段，完成后自动刷新`
      : "正在生成中，完成后自动刷新";
  } else if (isError) {
    status.textContent = "该轮回复未完成";
  } else if (segParts.length > 1) {
    status.textContent = `完整显示全部 ${segParts.length} 段`;
  } else {
    status.textContent = "已定位到对应回合";
  }

  if (userText) {
    prompt.textContent = `我：${userText}`;
    prompt.hidden = false;
  } else {
    prompt.textContent = "";
    prompt.hidden = true;
  }

  if (fullReply) {
    body.textContent = fullReply;
  } else if (generating) {
    body.textContent = "Mea 正在思考并生成回复，完成后会自动刷新完整内容…";
  } else {
    body.textContent = "本轮暂无可显示的回复内容。";
  }

  if (generating) {
    hint.textContent = "该轮仍在生成中，生成结束后将自动再刷新一次。";
    hint.hidden = false;
  } else {
    hint.textContent = "";
    hint.hidden = true;
  }

  panel.hidden = false;
}

function showReplyFocusNotice(title, message) {
  const ui = ensureReplyFocusPanel();
  if (!ui) return;
  const { panel, badge, status, prompt, body, hint } = ui;
  panel.classList.add("reply-focus-panel--notice");
  badge.textContent = title || "提示";
  status.textContent = "";
  prompt.textContent = "";
  prompt.hidden = true;
  body.textContent = message;
  hint.textContent = "";
  hint.hidden = true;
  panel.hidden = false;
}

function scrollTimelineToCard(card) {
  const scroller = elTimelineScroll || elTimeline;
  if (!scroller || !card) return;
  const listRect = scroller.getBoundingClientRect();
  const cardRect = card.getBoundingClientRect();
  const offsetInList = cardRect.top - listRect.top;
  const centerPad = Math.max(0, (scroller.clientHeight - cardRect.height) / 2);
  scroller.scrollTop = Math.max(0, scroller.scrollTop + offsetInList - centerPad);
  timelinePinnedBottom = isTimelineNearBottom();
}

function scrollPanelMainToElement(el) {
  if (!elPanelMain || !el) return;
  const mainRect = elPanelMain.getBoundingClientRect();
  const elRect = el.getBoundingClientRect();
  const targetTop = elPanelMain.scrollTop + (elRect.top - mainRect.top) - 10;
  elPanelMain.scrollTop = Math.max(0, targetTop);
}

function scrollTimelineToLatest(navSeq = null, reqSeq = null) {
  const apply = () => {
    if (activeTab !== "chat") return;
    if (navSeq !== null && navSeq !== panelNavSeq) return;
    if (reqSeq !== null && reqSeq !== timelineRequestSeq) return;
    scrollChatBottomIfNeeded(true);
    const timelineCard = elTimeline?.closest(".timeline-section");
    if (timelineCard) {
      scrollPanelMainToElement(timelineCard);
    }
  };
  apply();
  requestAnimationFrame(apply);
}

function focusChatInput(navSeq = null) {
  const apply = () => {
    if (activeTab !== "chat" || !elChatInput || elComposerShell?.hidden) return;
    if (navSeq !== null && navSeq !== panelNavSeq) return;
    elChatInput.focus();
  };
  apply();
  requestAnimationFrame(apply);
}

function updateLatencyMeter(rttMs, detailText) {
  const safeMs = Number.isFinite(rttMs) ? rttMs : 0;
  elLatencyMain.textContent = `${safeMs.toFixed(3)} ms`;
  if (detailText) elLatencyDetail.textContent = detailText;
  const pct = Math.max(4, Math.min(100, (safeMs / 10.0) * 100));
  elBenchFill.style.width = `${pct.toFixed(1)}%`;
}

async function callBackend(cmd, args = {}) {
  if (!invoke) throw new Error("未检测到 Tauri 运行时（请通过 meapet-panel 启动）");
  return invoke(cmd, args);
}

// ============================================================================
// Attachment Chips (In-Memory Base64, Privacy-Safe)
// ============================================================================
// Keep the estimate in sync with meapet-core/attachments.rs. Images have
// independent provider costs and are excluded from the text total.
function attachmentCost(encoded) {
  const bytes = Uint8Array.from(atob(encoded), ch => ch.charCodeAt(0));
  const [a, b, c] = bytes;
  const decode = name => new TextDecoder(name, { fatal: true }).decode(bytes);
  let value;
  if (a === 0xff && b === 0xfe) value = decode("utf-16le");
  else if (a === 0xfe && b === 0xff) value = decode("utf-16be");
  else if (a === 0xef && b === 0xbb && c === 0xbf) value = decode("utf-8");
  else {
    try { value = decode("utf-8"); }
    catch { value = decode("gbk"); }
  }
  let units = 0;
  for (const ch of value) units += ch.codePointAt(0) < 128 ? 1 : 6;
  return 50 + (units ? Math.floor(units / 4) + 1 : 0);
}

function renderAttachmentChips() {
  elAttachChips.replaceChildren();
  elAttachTray.hidden = pendingAttachments.length === 0;
  const tokens = pendingAttachments.reduce((sum, a) => sum + a.tokens, 0);
  const images = pendingAttachments.filter(a => a.image).length;
  elAttachTotal.textContent = [
    tokens ? `文本约 ${tokens} tokens` : "",
    images ? `${images} 张图片` : "",
  ].filter(Boolean).join(" · ");
  for (const file of pendingAttachments) {
    const chip = document.createElement("span");
    chip.className = "attach-chip";
    const label = document.createElement("span");
    label.className = "attach-name";
    label.textContent = file.file_name;
    label.title = file.file_name;
    const size = document.createElement("span");
    size.textContent = `${Math.max(1, Math.round(file.size / 1024))} KiB`;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "attach-chip-rm";
    remove.setAttribute("aria-label", `移除 ${file.file_name}`);
    remove.textContent = "×";
    remove.addEventListener("click", () => {
      if (isSending) return;
      pendingAttachments = pendingAttachments.filter(a => a !== file);
      draftVersion += 1;
      renderAttachmentChips();
    });
    chip.append(label, size, remove);
    elAttachChips.appendChild(chip);
  }
}

function readFileAsBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result || "");
      const idx = result.indexOf(",");
      resolve(idx >= 0 ? result.slice(idx + 1) : result);
    };
    reader.onerror = () => reject(new Error(`读取文件失败: ${file.name}`));
    reader.readAsDataURL(file);
  });
}

async function addFilesAsAttachments(files) {
  // Reading a file is asynchronous. Serialize paste/picker batches so they
  // share a single size limit and cannot race a form submission.
  if (isSending) return;
  attachmentReads = attachmentReads.then(async () => {
    for (const file of files) {
      const image = file.type.startsWith("image/");
      if (image && pendingAttachments.filter(a => a.image).length >= MAX_IMAGES) {
        setFeedback(`单次最多附带 ${MAX_IMAGES} 张图片。`);
        continue;
      }
      if (pendingAttachments.reduce((size, a) => size + a.size, file.size) > MAX_ATTACHMENT_BYTES) {
        setFeedback(`附件总大小不能超过 2 MiB，已跳过 ${file.name}。`);
        continue;
      }
      try {
        const base64_data = await readFileAsBase64(file);
        pendingAttachments.push({
          file_name: file.name || "pasted_image.png",
          media_type: file.type || "application/octet-stream",
          base64_data, size: file.size, image,
          tokens: image ? 0 : attachmentCost(base64_data),
        });
        draftVersion += 1;
        if (/\.env$/i.test(file.name)) setFeedback("环境文件可能包含密钥，发送前请检查内容。");
      } catch {
        setFeedback(`无法读取 ${file.name}，请检查文件和文本编码。`);
      }
    }
    renderAttachmentChips();
  });
  return attachmentReads;
}

elAttachInput.addEventListener("change", async () => {
  if (elAttachInput.files?.length) {
    await addFilesAsAttachments(Array.from(elAttachInput.files));
    elAttachInput.value = "";
  }
});

elChatInput.addEventListener("paste", async (event) => {
  const items = event.clipboardData?.items;
  if (!items) return;
  const imageFiles = [];
  for (const item of items) {
    if (item.type && item.type.startsWith("image/")) {
      const f = item.getAsFile();
      if (f) imageFiles.push(f);
    }
  }
  if (imageFiles.length > 0) {
    await addFilesAsAttachments(imageFiles);
  }
});

// ============================================================================
// Tab Switching (with Keyboard Navigation & Scroll Reset)
// ============================================================================
let taskPanel;
async function showTaskPanel(skillId) {
  try {
    const module = await import("./tasks.js");
    taskPanel ??= module.createTaskPanel(callBackend);
    await taskPanel.refresh(skillId);
  } catch (err) {
    document.getElementById("task-message").textContent = String(err);
  }
}

function getTabPaneId(target) {
  return target === "growth" ? "growth-pane" : `tab-${target}`;
}

function isGrowthTabVisible() {
  return activeTab === "growth" && Boolean(elGrowthPane) && !elGrowthPane.hidden;
}

function switchTab(target, { focusTab = false, userInitiated = true, skillId, pluginId, pluginSection, toolQuery } = {}) {
  if (!target) return;
  const tabButtons = Array.from(document.querySelectorAll(".tab-btn"));
  const targetBtn = tabButtons.find((b) => b.getAttribute("data-tab") === target);
  if (!targetBtn) return;

  if (userInitiated) {
    panelNavSeq += 1;
    pendingConnectedTarget = null;
    hideReplyFocusPanel();
  }

  activeTab = target;
  const targetPaneId = getTabPaneId(target);

  tabButtons.forEach((b) => {
    const active = b === targetBtn;
    b.classList.toggle("tab-btn--active", active);
    b.setAttribute("aria-selected", String(active));
    b.setAttribute("tabindex", active ? "0" : "-1");
  });

  document.querySelectorAll(".tab-pane").forEach((pane) => {
    pane.hidden = pane.id !== targetPaneId;
  });

  const onGrowth = target === "growth";
  const hideComposer = target !== "chat";
  if (elPanelMain) {
    elPanelMain.dataset.tab = target;
  }
  if (elPanelRoot) {
    elPanelRoot.classList.toggle("panel-shell--growth-active", onGrowth);
  }
  if (elComposerShell) {
    elComposerShell.hidden = hideComposer;
  }
  if (elMoreMenu) elMoreMenu.hidden = true;
  if (elBtnMoreMenu) elBtnMoreMenu.setAttribute("aria-expanded", "false");

  if (elAffectionBadge) {
    elAffectionBadge.classList.toggle("growth-header-badge--active", onGrowth);
    elAffectionBadge.setAttribute("aria-pressed", String(onGrowth));
  }

  if (elPanelMain) {
    elPanelMain.scrollTop = 0;
  }

  targetBtn.scrollIntoView({ block: "nearest", inline: "nearest" });
  if (focusTab) {
    targetBtn.focus();
  }

  if (target === "chat") void chatTools.refresh();
  if (target === "tools") void toolLibrary.refresh(toolQuery);
  if (target === "tasks") void showTaskPanel(skillId);
  if (target === "growth") void loadGrowth();
  if (target === "memory") void loadMemories();
  if (target === "wizard") {
    void loadProviderPresets();
    void loadConfigIntoWizard();
    void chatTools.loadCliSettings();
  }
  if (target === "plugins") {
    pluginAnchor = {pluginId, pluginSection};
    refreshPlugins();
  }
  if (target === "doctor") void loadDoctorReport();
}

document.querySelectorAll(".tab-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    const target = btn.getAttribute("data-tab");
    switchTab(target);
  });
});

if (elTabBar) {
  elTabBar.addEventListener("keydown", (event) => {
    const tabButtons = Array.from(elTabBar.querySelectorAll(".tab-btn"));
    const currentIdx = tabButtons.indexOf(document.activeElement);
    if (currentIdx < 0) return;

    let nextIdx = -1;
    if (event.key === "ArrowRight") nextIdx = (currentIdx + 1) % tabButtons.length;
    else if (event.key === "ArrowLeft") nextIdx = (currentIdx - 1 + tabButtons.length) % tabButtons.length;
    else if (event.key === "Home") nextIdx = 0;
    else if (event.key === "End") nextIdx = tabButtons.length - 1;

    if (nextIdx >= 0) {
      event.preventDefault();
      const nextTarget = tabButtons[nextIdx].getAttribute("data-tab");
      switchTab(nextTarget, { focusTab: true });
    }
  });
}

if (elAffectionBadge) {
  elAffectionBadge.addEventListener("click", () => {
    switchTab("growth", { focusTab: true });
  });
}

// ============================================================================
// Growth (strictly single numeric affection value)
// ============================================================================
function setGrowthStatusPill(kind, text) {
  if (!elGrowthStatusPill) return;
  elGrowthStatusPill.classList.remove(
    "growth-state-tag--ready",
    "growth-state-tag--busy",
    "growth-state-tag--error"
  );
  if (kind) elGrowthStatusPill.classList.add(`growth-state-tag--${kind}`);
  elGrowthStatusPill.textContent = text;
}

function setGrowthAlert(message, warn = false) {
  if (!elGrowthAlert || !elGrowthAlertText) return;
  if (!message) {
    elGrowthAlert.hidden = true;
    elGrowthAlertText.textContent = "";
    elGrowthAlert.classList.remove("growth-alert--warn");
    return;
  }
  elGrowthAlert.hidden = false;
  elGrowthAlert.classList.toggle("growth-alert--warn", Boolean(warn));
  elGrowthAlertText.textContent = message;
}

function syncGrowthInteractiveState({ showDisconnectNotice = false } = {}) {
  if (elGrowthBtnRefresh) {
    elGrowthBtnRefresh.disabled = growthLoading;
  }
  if (showDisconnectNotice && !ipcConnected && !growthLoading) {
    setGrowthStatusPill("error", "未同步");
    if (elGrowthAffectionVal && lastAffection === null) {
      elGrowthAffectionVal.textContent = "—";
    }
    if (isGrowthTabVisible()) {
      setGrowthAlert("当前未连接到桌宠后端，显示上次同步数值（若有）。", true);
    }
  }
}

function renderGrowthState(payload) {
  if (!payload || typeof payload !== "object") return;
  const raw = payload.affection;
  if (raw === undefined || raw === null || !Number.isFinite(Number(raw))) {
    throw new Error("好感度数值格式异常");
  }
  const affection = Number(raw);
  updateAffectionBadge(affection);
  setGrowthStatusPill("ready", "已同步");
  setGrowthAlert("");
  syncGrowthInteractiveState();
}

async function loadGrowth({ silent = false } = {}) {
  const reqSeq = ++growthRequestSeq;
  growthLoading = true;
  if (!silent) {
    setGrowthStatusPill("busy", "同步中…");
  }
  syncGrowthInteractiveState();

  try {
    const res = await callBackend("get_growth");
    if (reqSeq !== growthRequestSeq) return;
    if (!res || res.ok === false) {
      throw new Error(res?.detail || "获取好感度失败");
    }
    if (!res.payload || typeof res.payload !== "object") {
      throw new Error("好感度数据格式异常");
    }
    ipcConnected = true;
    renderGrowthState(res.payload);
  } catch (err) {
    if (reqSeq !== growthRequestSeq) return;
    const msg = err instanceof Error ? err.message : String(err);
    setGrowthStatusPill("error", "未同步");
    setGrowthAlert(`读取好感度失败：${msg}`, !ipcConnected);
  } finally {
    if (reqSeq === growthRequestSeq) {
      growthLoading = false;
      syncGrowthInteractiveState();
    }
  }
}

function scheduleGrowthRefresh() {
  if (!isGrowthTabVisible() || document.visibilityState === "hidden") return;
  if (growthRefreshTimer !== null) {
    clearTimeout(growthRefreshTimer);
  }
  growthRefreshTimer = setTimeout(() => {
    growthRefreshTimer = null;
    if (isGrowthTabVisible() && document.visibilityState !== "hidden") {
      void loadGrowth({ silent: true });
    }
  }, 120);
}

if (elGrowthBtnRefresh) {
  elGrowthBtnRefresh.addEventListener("click", () => {
    void loadGrowth();
  });
}

// ============================================================================
// IPC Connection, Ping, Chat & Timeline
// ============================================================================
async function refreshConnection(customEndpoint = null) {
  setConnectionBadge(null, "正在连接 IPC…");
  try {
    const info = await callBackend("reconnect_ipc", { endpoint: customEndpoint || null });
    applyConnectionInfo(info);
    if (info.connected) {
      await runSinglePing(true);
      await restorePanelTarget();
      if (isGrowthTabVisible()) void loadGrowth();
    }
  } catch {
    setConnectionBadge(false, "连接失败");
    elEndpointLabel.textContent = "连接失败，请确认桌宠正在运行。";
    setFeedback(elEndpointLabel.textContent, true);
  }
}

async function runSinglePing(silent = false) {
  try {
    const metric = await callBackend("ipc_ping");
    updateLatencyMeter(metric.rtt_ms, metric.rtt_ms < 10 ? "响应低于 10 毫秒" : "响应达到或超过 10 毫秒");
    elEndpointLabel.textContent = "已连接";
    setConnectionBadge(true, `IPC 已连接 · ${metric.rtt_ms.toFixed(2)}ms`);
    if (!silent) elBenchSummary.textContent = `最近一次响应耗时 ${metric.rtt_ms.toFixed(3)} 毫秒`;
  } catch {
    setConnectionBadge(false, "连接检查失败");
    elEndpointLabel.textContent = "未收到桌宠响应，请重新连接。";
    if (!silent) elBenchSummary.textContent = elEndpointLabel.textContent;
  }
}

async function runPingBenchmark(count = 20) {
  const btn = document.getElementById("btn-ping-bench");
  btn.disabled = true;
  elBenchSummary.textContent = `正在测量 ${count} 次响应延迟…`;
  try {
    const res = await callBackend("ipc_ping_benchmark", { count });
    updateLatencyMeter(
      res.p50_ms,
      `p50 ${res.p50_ms.toFixed(3)} · p95 ${res.p95_ms.toFixed(3)} · max ${res.max_ms.toFixed(3)} ms`
    );
    elBenchSummary.textContent = `完成 ${Number(res.count)} 次测量，最快 ${res.min_ms.toFixed(3)} 毫秒，最慢 ${res.max_ms.toFixed(3)} 毫秒。`;
  } catch {
    elBenchSummary.textContent = "测量未完成，请检查桌宠连接后重试。";
  } finally {
    btn.disabled = false;
  }
}

// Only terminal transcripts are persisted. A click during streaming must
// survive the interval between the first bubble and the SQLite commit.
async function loadTimeline({ scrollToList = false } = {}) {
  const request = ++timelineRequestSeq;
  const nav = panelNavSeq;
  const focus = activeReplyFocus;
  const isCurrent = () => request === timelineRequestSeq && nav === panelNavSeq && focus === activeReplyFocus;
  try {
    const res = await callBackend("get_timeline", { limit: 20 });
    if (!isCurrent()) return;
    if (!res.ok) throw new Error(res.detail || "读取时间线失败");
    const p = res.payload || {};
    updateAffectionBadge(p.affection);
    if (p.conversation_key) {
      const k = p.conversation_key;
      elTimelineScope.textContent = `作用域：${k.mode} / ${k.profile_id} / ${k.session_id}`;
    }

    const turns = p.turns || [];
    const frag = document.createDocumentFragment();
    let match = null;
    let matchedCard = null;
    for (const turn of turns) {
      const isTarget = Boolean(focus && turn.turn_id === focus.turnId);
      const reply = extractTurnReplyText(turn);
      const files = turn.file_attachments || [];
      const failed = ["error", "failed"].includes(turn.status);
      const card = appendTimelineCard({
        kind: failed ? (files.length ? "failed-turn" : "error") : "turn",
        title: `我 → Mea (${turn.status})`, files,

        meta: turn.turn_id, body: turn.user_text,
        ack: reply ? `Mea：${reply}` : undefined,
        turnId: turn.turn_id, isTarget, container: frag,
      });
      if (isTarget) {
        matchedCard = card;
        match = turn;
      }
    }
    chatSession.restoreAnswers(frag);
    // A not-yet-committed turn can still have a live image when the user refreshes.
    if (p.active_turn_id && p.active_turn_id === activeTurnId && !turns.some(t => t.turn_id === activeTurnId)) {
      for (const row of [...elTimeline.children]) {
        if (row.dataset.turnId === activeTurnId || row === thinkingNode) frag.append(row);
      }
    }
    elTimeline.replaceChildren(frag);
    syncChatEmptyState();
    if (activeTab !== "chat") return;
    if (!focus) {
      if (scrollToList) scrollTimelineToLatest(nav, request);
      else scrollChatBottomIfNeeded(false);
      return;
    }
    if (match) {
      focus.waiting = false;
      showReplyFocusTurn(match);
    } else if (p.active_turn_id === focus.turnId && focus.waiting) {
      showReplyFocusTurn({}, { generating: true });
    } else {
      focus.waiting = false;
      showReplyFocusNotice("未找到该轮回复", "这条回复不在当前会话最近的 20 轮记录中。");
    }
    const positionTarget = () => {
      if (!isCurrent() || activeTab !== "chat") return;
      scrollPanelMainToElement(elTimeline.closest(".timeline-section"));
      if (matchedCard) scrollTimelineToCard(matchedCard);
    };
    positionTarget();
    requestAnimationFrame(positionTarget);
  } catch (err) {
    if (!isCurrent()) return;
    if (focus) {
      if (!ipcConnected) pendingConnectedTarget = "reply:" + focus.turnId;
      showReplyFocusNotice("暂时无法读取回复", ipcConnected ? "请刷新时间线后重试。" : "连接桌宠后会自动重新定位。");
    } else if (scrollToList && !ipcConnected) {
      pendingConnectedTarget = "open_timeline";
    } else if (ipcConnected) {
      setFeedback(String(err), true);
    }
  }
}

// The pet offers a draft only after the owner chose to open this panel.
// Do not merge it with unrelated files or overwrite text typed during IPC.
async function receiveFloatingDraft(nav) {
  if (!ipcConnected || pendingRecoverSnapshot) return;
  try {
    const reply = await callBackend("skill_task", {request: {action:"take_floating_draft"}});
    const text = reply?.ok && reply.payload?.text;
    if (typeof text !== "string" || !text.trim() || elChatInput.value === text) return;
    const snap = {text, raw:text, attachments:[], floating:true, workspace:true};
    if (nav === panelNavSeq && activeTab === "chat" && !elChatInput.value && !pendingAttachments.length) {
      restoreSnapshotIntoComposer(snap, "已从桌宠带来草稿，确认内容后再发送。");
    } else if (!pendingRecoverSnapshot) {
      pendingRecoverSnapshot = snap;
      elDraftRecoveryText.textContent = "从桌宠带来的草稿还没有发送。";
      elDraftRecoveryBar.hidden = false;
    }
  } catch { /* The native editor retains its draft if the panel is unavailable. */ }
}

async function navigatePanelTarget(target) {
  const nav = ++panelNavSeq;
  pendingConnectedTarget = null;
  hideReplyFocusPanel();
  const tabs = new Map([["open_settings", "wizard"], ["open_status", "doctor"], ["open_growth", "growth"],
    ["open_plugins", "plugins"], ["open_tools", "tools"]]);
  if (tabs.has(target)) {
    switchTab(tabs.get(target), { userInitiated: false });
    return;
  }
  switchTab("chat", { userInitiated: false });
  if (typeof target === "string" && target.startsWith("reply:")) {
    // Arm this before the first RPC. A finish event supersedes any stale read.
    activeReplyFocus = { turnId: target.slice(6).trim(), waiting: true };
  } else if (target !== "open_timeline") {
    focusChatInput(nav);
    if (ipcConnected) await loadTimeline();
    return;
  }
  if (!ipcConnected) {
    pendingConnectedTarget = target;
    if (activeReplyFocus) showReplyFocusNotice("等待连接", "连接桌宠后会自动定位回复。");
    return;
  }
  if (target === "open_timeline") void receiveFloatingDraft(nav);
  await loadTimeline({ scrollToList: true });
}

async function restorePanelTarget() {
  if (pendingConnectedTarget) await navigatePanelTarget(pendingConnectedTarget);
  else await loadTimeline();
}

function handleReplyTurnLifecycle(ev) {
  if (activeReplyFocus?.waiting && ev.turn_id === activeReplyFocus.turnId) {
    activeReplyFocus.waiting = false;
    void loadTimeline();
  }
}

function hideDraftRecovery() {
  pendingRecoverSnapshot = null;
  if (elDraftRecoveryBar) elDraftRecoveryBar.hidden = true;
}

function restoreSnapshotIntoComposer(snap, statusMsg = "已恢复上一条草稿与附件。") {
  if (!snap) return;
  elChatInput.value = snap.raw ?? snap.text ?? "";
  draftVersion += 1;
  if (Array.isArray(snap.attachments) && snap.attachments.length > 0) {
    pendingAttachments = snap.attachments.slice();
    renderAttachmentChips();
  }
  autoResizeComposer();
  setFeedback(statusMsg, false);
  if (activeTab === "chat") elChatInput.focus();
}

function offerDraftRecovery(snap, reasonText = "上一条消息发送失败，未覆盖你当前的新输入。") {
  if (!snap) return;
  const composerEmpty = !elChatInput.value.trim() && pendingAttachments.length === 0;
  if (composerEmpty) {
    hideDraftRecovery();
    restoreSnapshotIntoComposer(snap, "发送失败，已恢复上一条草稿。");
    return;
  }
  pendingRecoverSnapshot = snap;
  if (elDraftRecoveryText) elDraftRecoveryText.textContent = reasonText;
  if (elDraftRecoveryBar) elDraftRecoveryBar.hidden = false;
}

function consumePendingSubmitForTurn(userText, turnId) {
  if (pendingSubmits.length === 0) return null;
  const incoming = String(userText ?? "");
  // Prefer the host's turn ID. Before ACK, match only unbound submissions.
  let idx = turnId ? pendingSubmits.findIndex(item => item.turn === turnId) : -1;
  if (idx < 0) idx = pendingSubmits.findIndex(item => !item.turn && item.text === incoming);
  // The host supplies a prompt for attachment-only messages.
  if (idx < 0 && incoming === "请查看我附带的文件或图片。") {
    idx = pendingSubmits.findIndex(item => !item.turn && !item.text && item.attachments.length > 0);
  }
  // 2. Host-redacted tool summary match (contains "本次材料已隐藏" or matches firstLine)
  if (idx < 0 && incoming.includes("本次材料已隐藏")) {
    idx = pendingSubmits.findIndex(item => !item.turn && !item.attachments.length && item.body.length > 0);
  }
  // 3. Single-line prefix match (only if entry has matching firstLine)
  if (idx < 0) {
    idx = pendingSubmits.findIndex(item => !item.turn && !item.attachments.length && item.firstLine && incoming.startsWith(item.firstLine));
  }
  // 4. Only take FIFO fallback for an in-flight redacted submit with body? No — avoid cross-turn pollution!
  if (idx < 0 && pendingSubmits.length === 1 && !pendingSubmits[0].turn && !pendingSubmits[0].attachments.length && incoming.includes("本次材料已隐藏")) {
    idx = 0;
  }
  if (idx < 0) return null;
  const [entry] = pendingSubmits.splice(idx, 1);
  return entry;
}

elBtnRecoverDraft?.addEventListener("click", () => {
  const snap = pendingRecoverSnapshot;
  if (snap?.workspace && (elChatInput.value.trim() || pendingAttachments.length)) {
    setFeedback("输入框里还有内容。清空后即可取回草稿。", false);
    return;
  }
  hideDraftRecovery();
  if (snap) restoreSnapshotIntoComposer(snap, snap.floating ? "已取回桌宠草稿，尚未发送。" : snap.workspace ? "已取回项目请求，尚未发送。" : "已恢复上一条草稿与附件。");
});
elBtnDismissDraft?.addEventListener("click", hideDraftRecovery);

const mcpServices = createMcpServices({
  call:callBackend, report:setFeedback,
  onBusy(running) {
    elBtnCancelTurn?.classList.toggle("cancel-turn-btn--active", running || !!activeTurnId || contextControl.active);
  },
  answer(text,label,result,failed=false) {
    const card=document.createElement("article");
    card.className="turn-card turn-card--answer";
    card.dataset.privateAnswer="";
    const row=makeBubbleRow("mea",String(result),{meta:formatClock(),isError:failed});
    const title=document.createElement("strong");
    title.className="msg-result-label";
    title.textContent=label;
    row.querySelector(".msg-bubble").prepend(title);
    card.append(makeBubbleRow("user",text,{meta:formatClock()}),row);
    chatSession.addPrivateTurn(card,elTimeline);
    syncChatEmptyState();
    scrollChatBottomIfNeeded(true);
  },
});
const contextControl = createContextControl({
  call:callBackend, report:setFeedback,
  busy(running) {
    elBtnCancelTurn?.classList.toggle("cancel-turn-btn--active", running || !!activeTurnId || !!mcpServices.running);
    if (elBtnCancelTurn) {
      elBtnCancelTurn.title = running ? "取消压缩" : "停止当前回复";
      elBtnCancelTurn.setAttribute("aria-label", elBtnCancelTurn.title);
    }
  },
});

async function submitChatMessage() {
  if (isSending) return;
  const submittedRaw = elChatInput.value;
  const text = submittedRaw.trim();
  const submittedVersion = draftVersion;
  await attachmentReads;
  if (isSending) return;
  const submittedAtts = pendingAttachments.slice();
  if (requestsCompaction(text) && (!submittedAtts.length || text === "/compact")) {
    if (submittedAtts.length) {
      setFeedback("压缩只处理当前对话。请先移除待发送的附件，附件尚未发送。", true);
      return;
    }
    if (activeTurnId || contextControl.active) {
      setFeedback("当前请求还在处理，请稍后再压缩。", false);
      return;
    }
    isSending = true;
    elBtnSend.disabled = true;
    try {
      const status = await contextControl.run();
      if (status !== "failed" && draftVersion === submittedVersion && elChatInput.value === submittedRaw) {
        elChatInput.value = "";
        autoResizeComposer();
      }
    } finally {
      isSending = false;
      elBtnSend.disabled = false;
    }
    return;
  }
  if (!text && submittedAtts.length === 0) {
    setFeedback("请输入中文或英文内容，或附带图片/文件后再发送。", true);
    elChatInput.focus();
    return;
  }

  const attachmentsPayload = submittedAtts.map((a) => ({
    file_name: a.file_name,
    media_type: a.media_type,
    base64_data: a.base64_data,
  }));

  const nlIdx = text.indexOf("\n");
  const submitEntry = {
    id: ++submitSeq,
    raw: submittedRaw,
    text,
    firstLine: nlIdx >= 0 ? text.slice(0, nlIdx) : text,
    body: nlIdx >= 0 ? text.slice(nlIdx + 1) : "",
    attachments: submittedAtts,
  };

  isSending = true;
  elBtnSend.disabled = true;
  setFeedback("");
  hideDraftRecovery();

  // Push BEFORE IPC so turn_started arriving earlier than send_chat ack can still match cleanly
  pendingSubmits.push(submitEntry);

  try {
    const route = modelRouter.once();
    if (!submittedAtts.length && !text.startsWith("/")) {
      const result=await mcpServices.match(text,route);
      if (result!=="pass") {
        pendingSubmits=pendingSubmits.filter(item=>item.id!==submitEntry.id);
        if (result==="done" && draftVersion===submittedVersion && elChatInput.value===submittedRaw) {
          elChatInput.value="";
          autoResizeComposer();
        }
        return;
      }
    }
    const ack = await callBackend("send_chat", {
      route,
      text,
      motion: null,
      attachments: attachmentsPayload.length ? attachmentsPayload : null,
    });
    if (!ack.ok) throw new Error(ack.detail || "消息未提交，请保留草稿重试。");
    modelRouter.accepted(route);
    // The event pipe may deliver a failed turn before the submit ack.
    // In that case the composer still owns the submitted text and attachments.
    if (submitEntry.failed) return;
    submitEntry.accepted = true;
    submitEntry.turn = /^turn_started:(\S+)$/.exec(ack.detail || "")?.[1];
    applyPetSnapshot(ack.state);
    updateLatencyMeter(ack.rtt_ms, `对话回传 ${ack.rtt_ms.toFixed(3)} ms`);
    hideReplyFocusPanel({ clearFocus: true });

    // Clear ONLY the exact submitted draft version and exact submitted attachments
    if (draftVersion === submittedVersion && elChatInput.value === submittedRaw) {
      elChatInput.value = "";
      autoResizeComposer();
    }
    const submittedSet = new Set(submittedAtts);
    pendingAttachments = pendingAttachments.filter(a => !submittedSet.has(a));
    renderAttachmentChips();

    setFeedback(`已提交（${ack.rtt_ms.toFixed(2)} ms）`, false);
    scrollChatBottomIfNeeded(true);
    if (activeTab === "chat") elChatInput.focus();
  } catch (err) {
    // Remove unmatched pending entry on immediate reject; preserve draft & attachments intact
    pendingSubmits = pendingSubmits.filter(item => item.id !== submitEntry.id);
    const msg = err instanceof Error ? err.message : String(err);
    setFeedback(msg.includes("消息未提交") ? msg : `消息未提交：${msg}`, true);
  } finally {
    isSending = false;
    elBtnSend.disabled = false;
  }
}

// ============================================================================
// Memory v2 Companion Notebook (5 Sub-views, Zero XSS)
// ============================================================================
function currentMemScope() {
  return (elMemScope?.value || "owner").trim() || "owner";
}

function formatScopeLabel(scope) {
  if (scope === "owner") return "主人私域 (owner)";
  if (scope.startsWith("onebot_group:")) return `QQ群 ${scope.slice("onebot_group:".length)}`;
  if (scope.startsWith("onebot_user:")) return `QQ私聊 ${scope.slice("onebot_user:".length)}`;
  return scope;
}

function formatUnixDateLocal(ts) {
  if (!ts || !Number.isFinite(ts)) return "";
  const d = new Date(ts * 1000);
  return d.toLocaleDateString("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" });
}

function switchMemSubtab(target) {
  activeMemSubtab = target;
  document.querySelectorAll("[data-mem-subtab]").forEach((btn) => {
    btn.classList.toggle("subtab-btn--active", btn.getAttribute("data-mem-subtab") === target);
  });
  ["profile", "stream", "diary", "lorebook", "foresight"].forEach((name) => {
    const pane = document.getElementById(`mem-sub-${name}`);
    if (pane) pane.hidden = name !== target;
  });
  if (target === "profile") void loadMemoryOverview();
  if (target === "stream") void loadMemoriesStream();
  if (target === "diary") void loadDiaries();
  if (target === "lorebook") void loadLorebook();
  if (target === "foresight") void loadForesights();
}

async function loadMemories() {
  await loadMemoryOverview();
  if (activeMemSubtab === "stream") await loadMemoriesStream();
  if (activeMemSubtab === "diary") await loadDiaries();
  if (activeMemSubtab === "lorebook") await loadLorebook();
  if (activeMemSubtab === "foresight") await loadForesights();
}

async function loadMemoryOverview() {
  try {
    const scope = currentMemScope();
    const res = await callBackend("get_memory_overview", { scope });
    const p = res.payload || {};
    const diag = p.diagnostics || {};
    updateAffectionBadge(diag.affection);

    // Populate scope dropdown preserving selection
    const scopes = Array.isArray(p.scopes) && p.scopes.length ? p.scopes : ["owner"];
    elMemScope.replaceChildren();
    for (const s of scopes) {
      const opt = document.createElement("option");
      opt.value = s;
      opt.textContent = formatScopeLabel(s);
      elMemScope.appendChild(opt);
    }
    if (scopes.includes(scope)) elMemScope.value = scope;

    const modeHint =
      p.mode === "agent"
        ? "当前为 Agent 模式：本地仅保留时间线与好感度，不干预外部 Agent 记忆系统。"
        : p.memory_enabled
          ? `Direct 模式运行中 · 待整理对话 ${diag.pending_consolidation_chats ?? 0} 条 · 上次整理：${diag.last_consolidation_status || "never"}`
          : "本地记忆引擎已关闭（可在向导 6.5 中开启）。";
    elMemModeBanner.textContent = modeHint;
    elMemSummary.textContent = `Schema v${diag.schema_version ?? 7} · 有效记忆 ${diag.active_memory_count ?? 0}（钉选 ${diag.pinned_count ?? 0}） · 日记 ${diag.diary_count ?? 0} · 世界书 ${diag.lorebook_count ?? 0} · 惦记 ${diag.active_foresight_count ?? 0}`;

    // Render Core Profile Slots
    const slotDefs = p.slot_defs || [];
    const existingMap = new Map((p.profile_slots || []).map((s) => [s.slot_key, s]));
    elMemProfileSlots.replaceChildren();
    for (const def of slotDefs) {
      const existing = existingMap.get(def.slot_key);
      const card = document.createElement("article");
      card.className = "memory-item";

      const head = document.createElement("div");
      head.className = "memory-item-head";
      const title = document.createElement("strong");
      title.textContent = `${def.label} (${def.slot_key})`;

      const lockLabel = document.createElement("label");
      lockLabel.className = "checkbox-row";
      const lockBox = document.createElement("input");
      lockBox.type = "checkbox";
      lockBox.checked = Boolean(existing?.locked);
      const lockText = document.createElement("span");
      lockText.textContent = "🔒 锁定";
      lockLabel.append(lockBox, lockText);

      const saveBtn = document.createElement("button");
      saveBtn.type = "button";
      saveBtn.className = "btn-secondary btn-compact";
      saveBtn.textContent = "保存槽位";

      const input = document.createElement("input");
      input.type = "text";
      input.className = "text-input text-input--compact";
      input.value = existing?.content || "";
      input.placeholder = `填写${def.label}（留空则不注入）…`;

      saveBtn.addEventListener("click", async () => {
        try {
          const r = await callBackend("update_core_profile_slot", {
            scope: currentMemScope(),
            slotKey: def.slot_key,
            content: input.value.trim(),
            locked: lockBox.checked,
          });
          elMemFeedback.textContent = r.detail || "已保存核心档案槽位。";
        } catch (err) {
          elMemFeedback.textContent = `保存失败：${err}`;
        }
      });

      const right = document.createElement("div");
      right.className = "mem-actions";
      right.append(lockLabel, saveBtn);
      head.append(title, right);
      card.append(head, input);
      elMemProfileSlots.appendChild(card);
    }
  } catch (err) {
    elMemFeedback.textContent = `读取记忆概览失败：${err}`;
  }
}

async function loadMemoriesStream() {
  elMemFeedback.textContent = "正在加载记忆流…";
  try {
    const query = elMemSearch.value.trim() || null;
    const kind = elMemKindFilter.value || null;
    const res = await callBackend("list_memories", {
      page: 1,
      pageSize: 40,
      query,
      memoryType: kind,
      scope: currentMemScope(),
      pinnedOnly: false,
      includeInactive: elMemIncludeInactive.checked,
    });
    const p = res.payload || {};
    updateAffectionBadge(p.affection);
    const items = p.items || [];
    elMemList.replaceChildren();
    if (items.length === 0) {
      elMemFeedback.textContent = query ? "未检索到匹配记忆。" : "当前作用域暂无长期记忆。";
      return;
    }
    elMemFeedback.textContent = "";
    for (const mem of items) {
      const card = document.createElement("article");
      const inactive = mem.superseded_by != null;
      card.className = `memory-item${mem.pinned ? " memory-item--pinned" : ""}${inactive ? " memory-item--inactive" : ""}`;

      const head = document.createElement("div");
      head.className = "memory-item-head";
      const meta = document.createElement("span");
      meta.className = "mono";
      const badges = [
        `#${mem.id}`,
        mem.kind || mem.memory_type || "fact",
        `重要度 ${mem.importance}`,
      ];
      if (mem.emotion) badges.push(`情绪:${mem.emotion}`);
      if (mem.pinned) badges.push("📌已钉选");
      if (mem.locked) badges.push("🔒已锁定");
      if (inactive) badges.push(`已被 #${mem.superseded_by} 取代`);
      if ((mem.tags || []).length) badges.push(`[${mem.tags.join(", ")}]`);
      meta.textContent = badges.join(" · ");

      const actions = document.createElement("div");
      actions.className = "mem-actions";

      const pinBtn = document.createElement("button");
      pinBtn.type = "button";
      pinBtn.className = "btn-ghost-inline";
      pinBtn.textContent = mem.pinned ? "取消钉选" : "📌钉选";
      pinBtn.addEventListener("click", async () => {
        await callBackend("update_memory", { id: mem.id, pinned: !mem.pinned });
        await loadMemoriesStream();
      });

      const lockBtn = document.createElement("button");
      lockBtn.type = "button";
      lockBtn.className = "btn-ghost-inline";
      lockBtn.textContent = mem.locked ? "解锁" : "🔒锁定";
      lockBtn.addEventListener("click", async () => {
        await callBackend("update_memory", { id: mem.id, locked: !mem.locked });
        await loadMemoriesStream();
      });

      actions.append(pinBtn, lockBtn);

      if (inactive) {
        const restoreBtn = document.createElement("button");
        restoreBtn.type = "button";
        restoreBtn.className = "btn-ghost-inline";
        restoreBtn.textContent = "恢复生效";
        restoreBtn.addEventListener("click", async () => {
          await callBackend("restore_superseded_memory", { id: mem.id });
          await loadMemoriesStream();
        });
        actions.append(restoreBtn);
      }

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-ghost-inline";
      delBtn.textContent = "遗忘";
      delBtn.addEventListener("click", async () => {
        try {
          await callBackend("delete_memory", { id: mem.id });
          await loadMemoriesStream();
        } catch (err) {
          elMemFeedback.textContent = `删除失败：${err}`;
        }
      });
      actions.append(delBtn);

      head.append(meta, actions);
      const body = document.createElement("p");
      body.className = "memory-item-body";
      body.textContent = mem.content;

      card.append(head, body);
      elMemList.appendChild(card);
    }
  } catch (err) {
    elMemFeedback.textContent = `读取记忆流失败：${err}`;
  }
}

async function loadDiaries() {
  try {
    const scope = currentMemScope();
    const res = await callBackend("list_diaries", { scope, limit: 30 });
    const p = res.payload || {};
    elMemDiaryList.replaceChildren();
    if (!p.allows_diary) {
      elMemDiaryNote.textContent = "当前为非主人分域（QQ群/外部私聊），按隐私隔离原则不生成也不显示角色日记。";
      return;
    }
    elMemDiaryNote.textContent = "主人私域角色日记：睡眠期自动生成，手动保存后会加修订保护锁不被覆盖。";
    const items = p.items || [];
    if (items.length === 0) {
      const empty = document.createElement("p");
      empty.className = "helper-text";
      empty.textContent = "暂无角色日记，聊天后点击「立即整理」或等待睡眠期自动生成。";
      elMemDiaryList.appendChild(empty);
      return;
    }
    for (const d of items) {
      const card = document.createElement("article");
      card.className = "memory-item";
      const head = document.createElement("div");
      head.className = "memory-item-head";
      const meta = document.createElement("span");
      meta.className = "mono";
      meta.textContent = `${d.diary_date} · 心情：${d.mood}${d.title ? ` · 《${d.title}》` : ""}${d.user_edited ? " · 🔒已手改" : ""}`;
      const actions = document.createElement("div");
      actions.className = "mem-actions";
      const editBtn = document.createElement("button");
      editBtn.type = "button";
      editBtn.className = "btn-ghost-inline";
      editBtn.textContent = "载入编辑";
      editBtn.addEventListener("click", () => {
        document.getElementById("diary-date-input").value = d.diary_date;
        document.getElementById("diary-mood-input").value = d.mood || "";
        document.getElementById("diary-title-input").value = d.title || "";
        document.getElementById("diary-content-input").value = d.content || "";
      });
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-ghost-inline";
      delBtn.textContent = "删除";
      delBtn.addEventListener("click", async () => {
        await callBackend("delete_diary", { id: d.id });
        await loadDiaries();
      });
      actions.append(editBtn, delBtn);
      head.append(meta, actions);
      const body = document.createElement("p");
      body.className = "memory-item-body";
      body.textContent = d.content;
      card.append(head, body);
      elMemDiaryList.appendChild(card);
    }
  } catch (err) {
    elMemFeedback.textContent = `读取日记失败：${err}`;
  }
}

async function loadLorebook() {
  try {
    const res = await callBackend("list_lorebook", { scope: currentMemScope() });
    const items = res.payload?.items || [];
    elMemLorebookList.replaceChildren();
    if (items.length === 0) {
      const empty = document.createElement("p");
      empty.className = "helper-text";
      empty.textContent = "暂无世界书词条。";
      elMemLorebookList.appendChild(empty);
      return;
    }
    for (const lb of items) {
      const card = document.createElement("article");
      card.className = `memory-item${lb.enabled ? "" : " memory-item--inactive"}`;
      const head = document.createElement("div");
      head.className = "memory-item-head";
      const meta = document.createElement("span");
      meta.className = "mono";
      meta.textContent = `【${lb.title}】 · 优先级 ${lb.priority} · 触发词：[${(lb.keywords || []).join(", ")}]`;
      const actions = document.createElement("div");
      actions.className = "mem-actions";
      const toggleBtn = document.createElement("button");
      toggleBtn.type = "button";
      toggleBtn.className = "btn-ghost-inline";
      toggleBtn.textContent = lb.enabled ? "停用" : "启用";
      toggleBtn.addEventListener("click", async () => {
        await callBackend("upsert_lorebook_entry", {
          id: lb.id,
          scope: lb.scope,
          title: lb.title,
          keywords: lb.keywords,
          content: lb.content,
          priority: lb.priority,
          enabled: !lb.enabled,
        });
        await loadLorebook();
      });
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-ghost-inline";
      delBtn.textContent = "删除";
      delBtn.addEventListener("click", async () => {
        await callBackend("delete_lorebook_entry", { id: lb.id });
        await loadLorebook();
      });
      actions.append(toggleBtn, delBtn);
      head.append(meta, actions);
      const body = document.createElement("p");
      body.className = "memory-item-body";
      body.textContent = lb.content;
      card.append(head, body);
      elMemLorebookList.appendChild(card);
    }
  } catch (err) {
    elMemFeedback.textContent = `读取世界书失败：${err}`;
  }
}

async function loadForesights() {
  try {
    const res = await callBackend("list_foresights", {
      scope: currentMemScope(),
      includeClosed: Boolean(elFsIncludeClosed?.checked),
    });
    const items = res.payload?.items || [];
    elMemForesightList.replaceChildren();
    if (items.length === 0) {
      const empty = document.createElement("p");
      empty.className = "helper-text";
      empty.textContent = "当前没有惦记事项。";
      elMemForesightList.appendChild(empty);
      return;
    }
    for (const f of items) {
      const closed = f.status === "done" || f.status === "expired";
      const card = document.createElement("article");
      card.className = `memory-item${closed ? " memory-item--inactive" : ""}`;
      const head = document.createElement("div");
      head.className = "memory-item-head";
      const meta = document.createElement("span");
      meta.className = "mono";
      const dueStr = f.due_at ? ` · 目标:${formatUnixDateLocal(f.due_at)}` : "";
      meta.textContent = `#${f.id} · ${f.status}${dueStr} · 归档:${formatUnixDateLocal(f.expires_at)}`;
      const actions = document.createElement("div");
      actions.className = "mem-actions";
      if (!closed) {
        const doneBtn = document.createElement("button");
        doneBtn.type = "button";
        doneBtn.className = "btn-ghost-inline";
        doneBtn.textContent = "标已完成";
        doneBtn.addEventListener("click", async () => {
          await callBackend("set_foresight_status", { id: f.id, status: "done" });
          await loadForesights();
        });
        actions.append(doneBtn);
      }
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-ghost-inline";
      delBtn.textContent = "删除";
      delBtn.addEventListener("click", async () => {
        await callBackend("delete_foresight", { id: f.id });
        await loadForesights();
      });
      actions.append(delBtn);
      head.append(meta, actions);
      const body = document.createElement("p");
      body.className = "memory-item-body";
      body.textContent = f.content;
      card.append(head, body);
      elMemForesightList.appendChild(card);
    }
  } catch (err) {
    elMemFeedback.textContent = `读取惦记事项失败：${err}`;
  }
}

// ============================================================================
// Complete ConfigV2 Wizard & Progressive Disclosure
// ============================================================================
function syncOneBotDisclosures() {
  elObFwdPanel.hidden = !elObFwdEnabled.checked;
  elObRevPanel.hidden = !elObRevEnabled.checked;
  elObHttpApiPanel.hidden = !elObHttpApiEnabled.checked;
  elObHttpPostPanel.hidden = !elObHttpPostEnabled.checked;
  elObHubPanel.hidden = !elObHubEnabled.checked;
  elOneBotHubNote.hidden = elCfgOneBotMode.value !== "hub";
  if (elMemOvPanel) elMemOvPanel.hidden = !elCfgMemOvEnabled.checked;
  if (elMemEmbPanel) elMemEmbPanel.hidden = !elCfgMemEmbEnabled.checked;
}

async function loadProviderPresets() {
  if (providerPresets.length > 0) return;
  try {
    const res = await callBackend("list_provider_presets");
    const p = res.payload || {};
    providerPresets = p.presets || [];
    elCfgProviderPreset.replaceChildren();
    const defOpt = document.createElement("option");
    defOpt.value = "";
    defOpt.textContent = "自定义 / 保持当前地址";
    elCfgProviderPreset.appendChild(defOpt);
    for (const preset of providerPresets) {
      const opt = document.createElement("option");
      opt.value = preset.id;
      opt.textContent = preset.name;
      elCfgProviderPreset.appendChild(opt);
    }
    if (p.paid_channel_notice) {
      elPaidNotice.textContent = p.paid_channel_notice;
    }
    if (Array.isArray(p.acquisition_channels)) {
      elOfficialChannels.textContent = p.acquisition_channels
        .map((c) => `${c.label}: ${c.value}`)
        .join("  |  ");
    }
  } catch (_) {}
}

let directCredentialTarget = "";
function directTarget() {
  return JSON.stringify([elCfgDirectProto.value, elCfgDirectBase.value.trim().replace(/\/+$/, "")]);
}
function resetChangedDirectCredential() {
  const target = directTarget();
  if (directCredentialTarget && directCredentialTarget !== target) elCfgDirectKey.value = "";
  directCredentialTarget = target;
}
elCfgDirectBase.addEventListener("input", resetChangedDirectCredential);
elCfgDirectProto.addEventListener("change", resetChangedDirectCredential);
elCfgProviderPreset.addEventListener("change", () => {
  const chosen = providerPresets.find((p) => p.id === elCfgProviderPreset.value);
  if (!chosen) {
    elCfgPresetNote.textContent = "";
    return;
  }
  elCfgMode.value = "direct";
  elCfgDirectProto.value = chosen.protocol || "openai_chat";
  if (chosen.api_base) elCfgDirectBase.value = chosen.api_base;
  resetChangedDirectCredential();
  if (chosen.default_model) elCfgDirectModel.value = chosen.default_model;
  if (chosen.env_key && (!elCfgDirectKey.value || elCfgDirectKey.value.startsWith("$"))) {
    elCfgDirectKey.value = chosen.env_key;
  }
  elCfgPresetNote.textContent = chosen.note || `已填充 ${chosen.name} 预设参数`;
});

async function loadConfigIntoWizard(snapshot = null) {
  elCfgFeedback.style.color = "";
  elCfgFeedback.textContent = "正在读取 ConfigV2…";
  try {
    const cfg = snapshot ?? (await callBackend("get_config")).payload;
    if (!cfg?.schema_version) throw new Error("没有收到有效配置");
    loadedConfig = cfg;
    modelRouter.load(cfg.model_router);

    // 1. Backend
    elCfgMode.value = cfg.llm?.mode || "direct";
    elCfgDirectProto.value = cfg.llm?.direct?.protocol || "openai_chat";
    elCfgDirectBase.value = cfg.llm?.direct?.api_base || "";
    elCfgDirectModel.value = cfg.llm?.direct?.model || "";
    elCfgDirectKey.value = cfg.llm?.direct?.api_key || "";
    directCredentialTarget = directTarget();
    elCfgDirectMaxTokens.value = String(cfg.llm?.direct?.max_tokens ?? 2048);
    elCfgAgentKind.value = cfg.llm?.agent?.kind || "agent_link";
    showHarnessNote();
    elCfgAgentUrl.value = cfg.llm?.agent?.base_url || "";
    elCfgAgentToken.value = cfg.llm?.agent?.auth_token || "";
    elCfgAgentSessionKey.value = cfg.llm?.agent?.session_key || "";
    elCfgMcpEnabled.checked = Boolean(cfg.agent_control?.enabled);

    // 2. Display & Live2D
    const sfPct = Math.round(Number(cfg.display?.size_factor ?? 1.0) * 100);
    elCfgDisplaySize.value = String(sfPct);
    elCfgDisplaySizeVal.textContent = `${sfPct}%`;
    const fps = Number(cfg.display?.fps ?? 30);
    elCfgDisplayFps.value = String(fps);
    elCfgDisplayFpsVal.textContent = `${fps} FPS`;
    elCfgL2dEnabled.checked = Boolean(cfg.live2d?.enabled);
    const l2dScale = Number(cfg.live2d?.scale ?? 1.0);
    const l2dPct = Math.round(Math.max(0.3, Math.min(3.0, l2dScale)) * 100);
    elCfgL2dScale.value = String(l2dPct);
    elCfgL2dScaleVal.textContent = `${(l2dPct / 100).toFixed(2)}×`;
    const ox = Number(cfg.live2d?.offset_x ?? 0);
    const oy = Number(cfg.live2d?.offset_y ?? 0);
    elCfgL2dOx.value = String(Math.round(ox * 100));
    elCfgL2dOxVal.textContent = ox.toFixed(2);
    elCfgL2dOy.value = String(Math.round(oy * 100));
    elCfgL2dOyVal.textContent = oy.toFixed(2);
    if (elCfgL2dModelDir) elCfgL2dModelDir.value = cfg.live2d?.model_dir || "";
    loadLive2dCropFromConfig(cfg.live2d);
    elCfgReducedMotion.checked = Boolean(cfg.display?.reduced_motion);
    applyMotionPreference(elCfgReducedMotion.checked);
    loadAppearance(cfg);
    elCfgClickFeedback.checked = cfg.click_feedback?.enabled !== false;

    // 3. Voice & ASR
    elCfgVoiceEnabled.checked = Boolean(cfg.voice_input?.enabled);
    elCfgVoiceAutoSend.checked = Boolean(cfg.voice_input?.auto_send);
    elCfgVoiceWakeEnabled.checked = Boolean(cfg.voice_input?.wake_word?.enabled);
    elCfgVoiceMode.value = cfg.voice_input?.mode || "toggle";
    elCfgVoicePtt.value = cfg.voice_input?.ptt_hotkey || "";
    deviceListVersion++;
    loadVoiceDevices(cfg.voice_input || {});
    elCfgAsrProvider.value = cfg.voice_input?.asr?.provider || "sherpa_onnx";
    elCfgAsrModel.value = cfg.voice_input?.asr?.model || "whisper-1";
    elCfgAsrModelDir.value = cfg.voice_input?.asr?.model_dir || "";
    elCfgAsrApiBase.value = cfg.voice_input?.asr?.api_base || "";
    elCfgAsrApiKey.value = cfg.voice_input?.asr?.api_key || "";

    // 4. Vision & Watcher
    elCfgVisionMode.value = cfg.vision?.mode || "disabled";
    elCfgVisionScope.value = cfg.vision?.default_scope || "full_screen";
    elCfgVisionBackend.value = cfg.vision?.backend || "ollama";
    elCfgVisionModel.value = cfg.vision?.model || "";
    elCfgVisionBase.value = cfg.vision?.api_base || "";
    elCfgVisionEnabled.checked = Boolean(cfg.vision?.enabled);
    elCfgVisionAllowCloud.checked = Boolean(cfg.vision?.allow_cloud);
    elCfgWatcherEnabled.checked = Boolean(cfg.watcher?.enabled);
    elCfgWatcherMin.value = String(Math.round(Number(cfg.watcher?.min_interval_ms ?? 180000) / 1000));
    elCfgWatcherMax.value = String(Math.round(Number(cfg.watcher?.max_interval_ms ?? 420000) / 1000));

    // 5. TTS
    elCfgTtsEngine.value = cfg.tts?.engine || "disabled";
    elCfgTtsLang.value = cfg.tts?.voice_lang === "jp" ? "ja" : (cfg.tts?.voice_lang || "zh-CN");
    loadClickFeedback(cfg.click_feedback);
    elCfgTtsEnabled.checked = Boolean(cfg.tts?.enabled);
    const vol = Number(cfg.audio?.tts_volume_percent ?? 60);
    elCfgTtsVol.value = String(vol);
    elCfgTtsVolVal.textContent = `${vol}%`;
    elCfgTtsOnnxDir.value = cfg.tts?.onnx_model_dir || "";
    elCfgTtsVitsDir.value = cfg.tts?.vits_model_dir || "";
    elCfgTtsGsvDir.value = cfg.tts?.gsv_root || "";
    for (const [key, field, fallback] of gsvFields) field.value = cfg.tts?.[key] ?? fallback;
    elCfgTtsTransPrefer.checked = Boolean(cfg.tts?.translation?.prefer_model_target_lang);
    elCfgTtsTransUnsup.checked = Boolean(cfg.tts?.translation?.translate_when_unsupported);

    // 6. OneBot
    elCfgOneBotEnabled.checked = Boolean(cfg.onebot?.enabled);
    elCfgOneBotMode.value = cfg.onebot?.reply_mode || "pet";
    elObFwdEnabled.checked = Boolean(cfg.onebot?.forward_ws?.enabled);
    elObFwdUrl.value = cfg.onebot?.forward_ws?.url || "";
    elObFwdToken.value = cfg.onebot?.forward_ws?.access_token || "";
    elObRevEnabled.checked = Boolean(cfg.onebot?.reverse_ws?.enabled);
    elObRevHost.value = cfg.onebot?.reverse_ws?.host || "127.0.0.1";
    elObRevPath.value = cfg.onebot?.reverse_ws?.path || "/onebot/v11/ws";
    elObRevToken.value = cfg.onebot?.reverse_ws?.access_token || "";
    elObHttpApiEnabled.checked = Boolean(cfg.onebot?.http_api?.enabled);
    elObHttpApiBase.value = cfg.onebot?.http_api?.api_base || "";
    elObHttpApiToken.value = cfg.onebot?.http_api?.access_token || "";
    elObHttpPostEnabled.checked = Boolean(cfg.onebot?.http_post?.enabled);
    elObHttpPostPath.value = cfg.onebot?.http_post?.path || "/onebot/v11/http";
    elObHttpPostToken.value = cfg.onebot?.http_post?.access_token || "";
    elObHubEnabled.checked = Boolean(cfg.onebot?.hub?.enabled);
    elObHubWs.value = cfg.onebot?.hub?.ws_path || "/onebot/v11/hub";
    elObHubHttp.value = cfg.onebot?.hub?.http_path || "/onebot/v11/hub/http";

    // 6.5 Memory v2
    elCfgMemEnabled.checked = cfg.memory?.enabled !== false;
    elCfgMemSleepEnabled.checked = cfg.memory?.sleep_consolidation?.enabled !== false;
    elCfgMemIdleMins.value = String(cfg.memory?.sleep_consolidation?.idle_minutes ?? 10);
    elCfgMemMinMsgs.value = String(cfg.memory?.sleep_consolidation?.min_messages ?? 4);
    elCfgMemOwnerQqs.value = (cfg.memory?.owner_onebot_user_ids || []).join(", ");
    elCfgMemOvEnabled.checked = Boolean(cfg.memory?.sleep_consolidation?.model_override?.enabled);
    elCfgMemOvProto.value = cfg.memory?.sleep_consolidation?.model_override?.protocol || "openai_chat";
    elCfgMemOvModel.value = cfg.memory?.sleep_consolidation?.model_override?.model || "";
    elCfgMemOvBase.value = cfg.memory?.sleep_consolidation?.model_override?.api_base || "";
    elCfgMemOvKey.value = cfg.memory?.sleep_consolidation?.model_override?.api_key || "";
    elCfgMemEmbEnabled.checked = Boolean(cfg.memory?.embedding?.enabled);
    elCfgMemEmbProto.value = cfg.memory?.embedding?.protocol || "openai";
    elCfgMemEmbModel.value = cfg.memory?.embedding?.model || "text-embedding-3-small";
    elCfgMemEmbBase.value = cfg.memory?.embedding?.api_base || "";
    elCfgMemEmbKey.value = cfg.memory?.embedding?.api_key || "";
    loadExtraWizardFields(cfg);
    updateControlWarning(cfg);
    updateAgentWarnings();
    updateControlForm();
    syncOneBotDisclosures();

    settings.update();
    elCfgFeedback.textContent = "已加载 · 展开一项进行设置";
  } catch (err) {
    elCfgFeedback.textContent = `读取配置失败：${err}`;
  }
}

async function saveConfigFromWizard(event) {
  event.preventDefault();
  elCfgFeedback.style.color = "";
  if (!loadedConfig) await loadConfigIntoWizard();
  if (!loadedConfig) return;
  const next = structuredClone(loadedConfig);

  next.llm = next.llm || {};
  next.llm.mode = elCfgMode.value;
  next.llm.direct = next.llm.direct || {};
  next.llm.direct.protocol = elCfgDirectProto.value;
  next.llm.direct.api_base = elCfgDirectBase.value.trim();
  next.llm.direct.model = elCfgDirectModel.value.trim();
  next.llm.direct.api_key = elCfgDirectKey.value.trim();
  next.llm.direct.max_tokens = Math.max(64, Number(elCfgDirectMaxTokens.value) || 2048);
  next.llm.agent = next.llm.agent || {};
  next.llm.agent.kind = elCfgAgentKind.value || "agent_link";
  next.llm.agent.base_url = elCfgAgentUrl.value.trim();
  next.llm.agent.auth_token = elCfgAgentToken.value.trim();
  next.llm.agent.session_key = elCfgAgentSessionKey.value.trim();
  next.agent_control = next.agent_control || {};
  next.agent_control.enabled = elCfgMcpEnabled.checked;

  next.display = next.display || {};
  next.display.size_factor = Number(elCfgDisplaySize.value) / 100.0;
  next.display.fps = Number(elCfgDisplayFps.value) || 30;
  next.display.reduced_motion = elCfgReducedMotion.checked;
  if (!saveAppearance(next)) return;
  next.live2d = next.live2d || {};
  next.live2d.enabled = elCfgL2dEnabled.checked;
  next.live2d.scale = Number(elCfgL2dScale.value) / 100.0;
  next.live2d.offset_x = Number(elCfgL2dOx.value) / 100.0;
  next.live2d.offset_y = Number(elCfgL2dOy.value) / 100.0;
  if (elCfgL2dModelDir) {
    const modelDirVal = elCfgL2dModelDir.value.trim();
    if (modelDirVal || next.live2d.model_dir !== undefined) {
      next.live2d.model_dir = modelDirVal;
    }
  }
  applyLive2dCropToConfig(next.live2d);
  next.click_feedback = next.click_feedback || {};
  next.click_feedback.enabled = elCfgClickFeedback.checked;

  next.voice_input = next.voice_input || {};
  next.voice_input.enabled = elCfgVoiceEnabled.checked;
  next.voice_input.auto_send = elCfgVoiceAutoSend.checked;
  next.voice_input.mode = elCfgVoiceMode.value || "toggle";
  next.voice_input.ptt_hotkey = elCfgVoicePtt.value.trim();
  Object.assign(next.voice_input, selectedInput());
  next.voice_input.wake_word = next.voice_input.wake_word || {};
  next.voice_input.wake_word.enabled = elCfgVoiceWakeEnabled.checked;
  next.voice_input.asr = next.voice_input.asr || {};
  next.voice_input.asr.provider = elCfgAsrProvider.value || "sherpa_onnx";
  next.voice_input.asr.model = elCfgAsrModel.value.trim() || "whisper-1";
  next.voice_input.asr.model_dir = elCfgAsrModelDir.value.trim();
  next.voice_input.asr.api_base = elCfgAsrApiBase.value.trim();
  next.voice_input.asr.api_key = elCfgAsrApiKey.value.trim();

  next.vision = next.vision || {};
  next.vision.mode = elCfgVisionMode.value || "disabled";
  next.vision.default_scope = elCfgVisionScope.value || "full_screen";
  next.vision.backend = elCfgVisionBackend.value || "ollama";
  next.vision.model = elCfgVisionModel.value.trim();
  next.vision.api_base = elCfgVisionBase.value.trim();
  next.vision.enabled = elCfgVisionEnabled.checked;
  next.vision.allow_cloud = elCfgVisionAllowCloud.checked;
  next.watcher = next.watcher || {};
  next.watcher.enabled = elCfgWatcherEnabled.checked;
  next.watcher.min_interval_ms = Math.max(10_000, (Number(elCfgWatcherMin.value) || 180) * 1000);
  next.watcher.max_interval_ms = Math.max(
    next.watcher.min_interval_ms,
    (Number(elCfgWatcherMax.value) || 420) * 1000
  );

  saveClickFeedback(next.click_feedback ||= {});
  next.tts = next.tts || {};
  next.tts.engine = elCfgTtsEngine.value;
  next.tts.voice_lang = elCfgTtsLang.value || "zh-CN";
  next.tts.enabled = elCfgTtsEnabled.checked;
  next.tts.onnx_model_dir = elCfgTtsOnnxDir.value.trim();
  next.tts.vits_model_dir = elCfgTtsVitsDir.value.trim();
  next.tts.gsv_root = elCfgTtsGsvDir.value.trim();
  for (const [key, field, fallback] of gsvFields) {
    if (field.value === "" && !field.validity.badInput) field.value = fallback;
    if (!field.reportValidity()) return;
    next.tts[key] = field.valueAsNumber;
  }
  next.tts.translation = next.tts.translation || {};
  next.tts.translation.prefer_model_target_lang = elCfgTtsTransPrefer.checked;
  next.tts.translation.translate_when_unsupported = elCfgTtsTransUnsup.checked;

  next.audio = next.audio || {};
  next.audio.tts_volume_percent = Number(elCfgTtsVol.value);

  next.onebot = next.onebot || {};
  next.onebot.enabled = elCfgOneBotEnabled.checked;
  next.onebot.reply_mode = elCfgOneBotMode.value || "pet";
  next.onebot.forward_ws = next.onebot.forward_ws || {};
  next.onebot.forward_ws.enabled = elObFwdEnabled.checked;
  next.onebot.forward_ws.url = elObFwdUrl.value.trim();
  next.onebot.forward_ws.access_token = elObFwdToken.value.trim();
  next.onebot.reverse_ws = next.onebot.reverse_ws || {};
  next.onebot.reverse_ws.enabled = elObRevEnabled.checked;
  next.onebot.reverse_ws.host = elObRevHost.value.trim() || "127.0.0.1";
  next.onebot.reverse_ws.path = elObRevPath.value.trim() || "/onebot/v11/ws";
  next.onebot.reverse_ws.access_token = elObRevToken.value.trim();
  next.onebot.http_api = next.onebot.http_api || {};
  next.onebot.http_api.enabled = elObHttpApiEnabled.checked;
  next.onebot.http_api.api_base = elObHttpApiBase.value.trim();
  next.onebot.http_api.access_token = elObHttpApiToken.value.trim();
  next.onebot.http_post = next.onebot.http_post || {};
  next.onebot.http_post.enabled = elObHttpPostEnabled.checked;
  next.onebot.http_post.path = elObHttpPostPath.value.trim() || "/onebot/v11/http";
  next.onebot.http_post.access_token = elObHttpPostToken.value.trim();
  next.onebot.hub = next.onebot.hub || {};
  next.onebot.hub.enabled = elObHubEnabled.checked;
  next.onebot.hub.ws_path = elObHubWs.value.trim() || "/onebot/v11/hub";
  next.onebot.hub.http_path = elObHubHttp.value.trim() || "/onebot/v11/hub/http";

  next.memory = next.memory || {};
  next.memory.enabled = elCfgMemEnabled.checked;
  next.memory.owner_onebot_user_ids = elCfgMemOwnerQqs.value
    .split(/[,，\s]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  next.memory.sleep_consolidation = next.memory.sleep_consolidation || {};
  next.memory.sleep_consolidation.enabled = elCfgMemSleepEnabled.checked;
  next.memory.sleep_consolidation.idle_minutes = Math.max(1, Number(elCfgMemIdleMins.value) || 10);
  next.memory.sleep_consolidation.min_messages = Math.max(2, Number(elCfgMemMinMsgs.value) || 4);
  next.memory.sleep_consolidation.model_override = next.memory.sleep_consolidation.model_override || {};
  next.memory.sleep_consolidation.model_override.enabled = elCfgMemOvEnabled.checked;
  next.memory.sleep_consolidation.model_override.protocol = elCfgMemOvProto.value || "openai_chat";
  next.memory.sleep_consolidation.model_override.model = elCfgMemOvModel.value.trim();
  next.memory.sleep_consolidation.model_override.api_base = elCfgMemOvBase.value.trim();
  next.memory.sleep_consolidation.model_override.api_key = elCfgMemOvKey.value.trim();
  next.memory.embedding = next.memory.embedding || {};
  next.memory.embedding.enabled = elCfgMemEmbEnabled.checked;
  next.memory.embedding.protocol = elCfgMemEmbProto.value || "openai";
  next.memory.embedding.model = elCfgMemEmbModel.value.trim() || "text-embedding-3-small";
  next.memory.embedding.api_base = elCfgMemEmbBase.value.trim();
  next.memory.embedding.api_key = elCfgMemEmbKey.value.trim();
  if (!saveExtraWizardFields(next)) return;
  const fwd = next.onebot.forward_ws;
  if (fwd.reconnect_max_ms < fwd.reconnect_initial_ms) {
    return failWizardField(document.getElementById("cfg-ob-fwd-max"), "最长等待不能小于初始等待。");
  }

  elCfgFeedback.style.color = "";
  elCfgFeedback.textContent = "正在保存并热重载后端…";
  try {
    if (await modelRouter.beforeSave() === false) {
      elCfgFeedback.textContent = "尚未保存，已保留填写的内容。";
      return;
    }
    next.model_router = modelRouter.serialize(next.model_router);
    const res = await callBackend("save_config", { configJson: JSON.stringify(next) });
    modelRouter.providersSaved();
    // Refill from the redacted response. Do not retain newly typed keys in
    // controls or reuse stale reference text on a subsequent save.
    await loadConfigIntoWizard(res.payload);
    void modelRouter.refresh().then(() => chatTools.refresh());
    elCfgFeedback.textContent = "已保存，模型和偏好已更新。";
  } catch (err) {
    elCfgFeedback.style.color = "var(--danger)";
    elCfgFeedback.textContent = `保存失败：${err}`;
    // Keep loadedConfig unchanged and refresh active host policy so UI never pretends permissions relaxed
    void modelRouter.refresh();
  }
}

// ============================================================================
// Live2D Window Mask & Placement Anchor Editor
// ============================================================================
const L2D_MIN_SPAN = 0.2;
const L2D_DEFAULT_ASPECT = 429 / 600;
const L2D_RECOMMENDED = {
  enabled: true,
  left: 0.24,
  top: 0.0,
  right: 0.84,
  bottom: 0.8,
  anchorX: 0.54,
  anchorY: 0.8,
};

let l2dCropState = {
  enabled: false,
  left: 0,
  top: 0,
  right: 1,
  bottom: 1,
  anchorX: 0.5,
  anchorY: 1,
};
let l2dMaskEnabledDirty = false;
let l2dMaskRectDirty = false;
let l2dAnchorDirty = false;
let l2dPreviewSeq = 0;
let l2dHasPreviewImage = false;
let l2dDragState = null;

function finiteNum(v) {
  if (v === null || v === undefined || v === "" || typeof v === "boolean") return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

function clampUnit(v) {
  const n = finiteNum(v);
  if (n === null) return 0;
  return Math.max(0, Math.min(1, n));
}

function roundCoord(v) {
  return Math.round(clampUnit(v) * 10000) / 10000;
}

function formatPct(unitVal) {
  const pct = Math.round(clampUnit(unitVal) * 1000) / 10;
  return Number.isInteger(pct) ? String(pct) : pct.toFixed(1);
}

function isValidPngDataUrl(value) {
  if (typeof value !== "string") return false;
  const prefix = "data:image/png;base64,";
  if (!value.startsWith(prefix)) return false;
  const body = value.slice(prefix.length).trim();
  return body.length > 0 && /^[A-Za-z0-9+/=\s]+$/.test(body);
}

function setL2dStageAspect(width, height) {
  if (!elL2dPreviewStage) return;
  const w = Number(width);
  const h = Number(height);
  const ratio = Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0
    ? Math.max(0.25, Math.min(4, w / h))
    : L2D_DEFAULT_ASPECT;
  elL2dPreviewStage.style.setProperty("--l2d-ar", ratio.toFixed(4));
}

function setL2dPreviewEmpty(message) {
  l2dHasPreviewImage = false;
  if (elL2dPreviewImg) {
    elL2dPreviewImg.hidden = true;
    elL2dPreviewImg.removeAttribute("src");
  }
  if (elL2dPreviewStage) {
    elL2dPreviewStage.classList.add("l2d-stage--empty");
  }
  if (elL2dPreviewEmpty) {
    elL2dPreviewEmpty.hidden = false;
  }
  if (elL2dPreviewEmptyText) {
    elL2dPreviewEmptyText.textContent = message;
  }
}

function renderL2dCropUi({ skipInput = null } = {}) {
  if (!elL2dCropDetails) return;
  const { enabled, left, top, right, bottom, anchorX, anchorY } = l2dCropState;
  const w = Math.max(0, right - left);
  const h = Math.max(0, bottom - top);

  if (elCfgL2dMaskEnabled) elCfgL2dMaskEnabled.checked = enabled;

  const setInputVal = (el, val) => {
    if (!el || el === skipInput) return;
    el.value = formatPct(val);
  };
  setInputVal(elCfgL2dCropLeft, left);
  setInputVal(elCfgL2dCropTop, top);
  setInputVal(elCfgL2dCropRight, right);
  setInputVal(elCfgL2dCropBottom, bottom);
  setInputVal(elCfgL2dAnchorX, anchorX);
  setInputVal(elCfgL2dAnchorY, anchorY);

  [elCfgL2dCropLeft, elCfgL2dCropTop, elCfgL2dCropRight, elCfgL2dCropBottom].forEach((el) => {
    if (el) el.disabled = !enabled;
  });

  if (elL2dShadeLayer && elL2dShadeCutout && elL2dCropBox) {
    elL2dShadeLayer.hidden = !enabled;
    elL2dCropBox.hidden = !enabled;
    const styleRect = (node) => {
      node.style.left = `${(left * 100).toFixed(3)}%`;
      node.style.top = `${(top * 100).toFixed(3)}%`;
      node.style.width = `${(w * 100).toFixed(3)}%`;
      node.style.height = `${(h * 100).toFixed(3)}%`;
    };
    styleRect(elL2dShadeCutout);
    styleRect(elL2dCropBox);
  }

  if (elL2dAnchorPin) {
    elL2dAnchorPin.style.left = `${(anchorX * 100).toFixed(3)}%`;
    elL2dAnchorPin.style.top = `${(anchorY * 100).toFixed(3)}%`;
    elL2dAnchorPin.setAttribute("aria-valuenow", String(Math.round(anchorX * 100)));
    elL2dAnchorPin.setAttribute("aria-valuetext", `X ${formatPct(anchorX)}%，Y ${formatPct(anchorY)}%`);
  }

  if (elL2dCropSummaryBadge) {
    const anchorLabel = `锚点 ${formatPct(anchorX)}%, ${formatPct(anchorY)}%`;
    elL2dCropSummaryBadge.textContent = enabled
      ? `裁剪 ${formatPct(w)}%×${formatPct(h)}% · ${anchorLabel}`
      : `完整画布 · ${anchorLabel}`;
  }
}

function loadLive2dCropFromConfig(live2dCfg) {
  const mask = live2dCfg?.window_mask;
  const anchor = live2dCfg?.placement_anchor;

  let enabled = false;
  let cx = 0.5;
  let cy = 0.5;
  let rw = 0.5;
  let rh = 0.5;
  let left = 0;
  let top = 0;
  let right = 1;
  let bottom = 1;

  if (mask && typeof mask === "object") {
    enabled = Boolean(mask.enabled);
    const rawCx = finiteNum(mask.cx);
    const rawCy = finiteNum(mask.cy);
    const rawRw = finiteNum(mask.rw);
    const rawRh = finiteNum(mask.rh);
    cx = rawCx !== null ? rawCx : 0.5;
    cy = rawCy !== null ? rawCy : 0.5;
    rw = rawRw !== null ? Math.abs(rawRw) : 0.5;
    rh = rawRh !== null ? Math.abs(rawRh) : 0.5;
    left = clampUnit(cx - rw);
    right = clampUnit(cx + rw);
    top = clampUnit(cy - rh);
    bottom = clampUnit(cy + rh);
    if (right < left) [left, right] = [right, left];
    if (bottom < top) [top, bottom] = [bottom, top];
  }

  const defaultAnchorX = enabled ? clampUnit(cx) : 0.5;
  const defaultAnchorY = enabled ? clampUnit(Math.min(1, cy + rh)) : 1.0;
  const rawAx = anchor && typeof anchor === "object" ? finiteNum(anchor.x) : null;
  const rawAy = anchor && typeof anchor === "object" ? finiteNum(anchor.y) : null;
  const anchorX = rawAx !== null ? clampUnit(rawAx) : defaultAnchorX;
  const anchorY = rawAy !== null ? clampUnit(rawAy) : defaultAnchorY;

  l2dCropState = { enabled, left, top, right, bottom, anchorX, anchorY };
  l2dMaskEnabledDirty = false;
  l2dMaskRectDirty = false;
  l2dAnchorDirty = false;
  renderL2dCropUi();
}

function applyLive2dCropToConfig(live2dTarget) {
  if (!live2dTarget || typeof live2dTarget !== "object") return;
  if (l2dMaskEnabledDirty || l2dMaskRectDirty) {
    const prevMask = live2dTarget.window_mask && typeof live2dTarget.window_mask === "object"
      ? live2dTarget.window_mask
      : {};
    const hasPrevGeom =
      finiteNum(prevMask.cx) !== null &&
      finiteNum(prevMask.cy) !== null &&
      finiteNum(prevMask.rw) !== null &&
      finiteNum(prevMask.rh) !== null;
    if (l2dMaskRectDirty || !hasPrevGeom) {
      const left = clampUnit(l2dCropState.left);
      const right = clampUnit(l2dCropState.right);
      const top = clampUnit(l2dCropState.top);
      const bottom = clampUnit(l2dCropState.bottom);
      live2dTarget.window_mask = {
        ...prevMask,
        enabled: Boolean(l2dCropState.enabled),
        cx: roundCoord((left + right) / 2),
        cy: roundCoord((top + bottom) / 2),
        rw: roundCoord(Math.max(0, right - left) / 2),
        rh: roundCoord(Math.max(0, bottom - top) / 2),
      };
    } else {
      live2dTarget.window_mask = {
        ...prevMask,
        enabled: Boolean(l2dCropState.enabled),
      };
    }
  }
  if (l2dAnchorDirty) {
    const prevAnchor = live2dTarget.placement_anchor && typeof live2dTarget.placement_anchor === "object"
      ? live2dTarget.placement_anchor
      : {};
    live2dTarget.placement_anchor = {
      ...prevAnchor,
      x: roundCoord(l2dCropState.anchorX),
      y: roundCoord(l2dCropState.anchorY),
    };
  }
}

function normalizeCropRect(left, top, right, bottom) {
  let l = clampUnit(left);
  let r = clampUnit(right);
  let t = clampUnit(top);
  let b = clampUnit(bottom);
  if (r - l < L2D_MIN_SPAN) {
    r = Math.min(1, l + L2D_MIN_SPAN);
    l = Math.max(0, r - L2D_MIN_SPAN);
  }
  if (b - t < L2D_MIN_SPAN) {
    b = Math.min(1, t + L2D_MIN_SPAN);
    t = Math.max(0, b - L2D_MIN_SPAN);
  }
  return { left: l, top: t, right: r, bottom: b };
}

async function loadLive2dPreview() {
  if (!elL2dCropDetails) return;
  const reqSeq = ++l2dPreviewSeq;
  if (elBtnL2dPreviewRefresh) elBtnL2dPreviewRefresh.disabled = true;
  if (elL2dPreviewStatus) elL2dPreviewStatus.textContent = "正在获取 Live2D 完整画布预览…";

  try {
    const res = await callBackend("get_live2d_preview");
    if (reqSeq !== l2dPreviewSeq) return;
    if (!res || res.ok !== true || !res.payload) {
      throw new Error(res?.detail || "后端未返回 Live2D 预览图");
    }
    const { image, width, height } = res.payload;
    if (!isValidPngDataUrl(image)) {
      throw new Error("预览图格式无效（仅支持 data:image/png;base64,）");
    }
    setL2dStageAspect(width, height);
    l2dHasPreviewImage = true;
    elL2dPreviewImg.src = image;
    elL2dPreviewImg.hidden = false;
    elL2dPreviewEmpty.hidden = true;
    elL2dPreviewStage.classList.remove("l2d-stage--empty");
    const dimLabel = Number(width) > 0 && Number(height) > 0
      ? `${Math.round(Number(width))} × ${Math.round(Number(height))} px`
      : "完整画布";
    const staticNote = "";
    elL2dPreviewStatus.textContent = `已加载 Live2D 内存完整画布（${dimLabel}）${staticNote}`;
  } catch (err) {
    if (reqSeq !== l2dPreviewSeq) return;
    const isStaticMode = elCfgL2dEnabled && !elCfgL2dEnabled.checked;
    const isOffline = !invoke || !ipcConnected;
    const fallbackHint = isStaticMode
      ? "当前为静态立绘模式，无 Live2D 预览；仍可在占位画布拖动或输入数值。"
      : isOffline
        ? "未连接到桌宠后端，暂无法读取预览；可直接拖拽占位画布或输入数值。"
        : `未获取到 Live2D 预览（${err instanceof Error ? err.message : String(err)}），仍可直接编辑数值。`;
    setL2dStageAspect(429, 600);
    setL2dPreviewEmpty(isStaticMode ? "静态立绘模式（无 Live2D 预览）" : isOffline ? "离线预览占位（未连接桌宠）" : "暂无 Live2D 预览图");
    if (elL2dPreviewStatus) elL2dPreviewStatus.textContent = fallbackHint;
  } finally {
    if (reqSeq === l2dPreviewSeq && elBtnL2dPreviewRefresh) {
      elBtnL2dPreviewRefresh.disabled = false;
    }
  }
}

function updateCropEdgeFromInput(edge, inputEl, commit = false) {
  const raw = inputEl.value.trim();
  if (raw === "") {
    if (commit) renderL2dCropUi();
    return;
  }
  const num = Number(raw);
  if (!Number.isFinite(num)) {
    if (commit) renderL2dCropUi();
    return;
  }
  const unit = clampUnit(num / 100);
  let { left, top, right, bottom } = l2dCropState;
  if (edge === "left") {
    left = Math.min(unit, 1 - L2D_MIN_SPAN);
    if (right - left < L2D_MIN_SPAN) right = Math.min(1, left + L2D_MIN_SPAN);
  } else if (edge === "right") {
    right = Math.max(unit, L2D_MIN_SPAN);
    if (right - left < L2D_MIN_SPAN) left = Math.max(0, right - L2D_MIN_SPAN);
  } else if (edge === "top") {
    top = Math.min(unit, 1 - L2D_MIN_SPAN);
    if (bottom - top < L2D_MIN_SPAN) bottom = Math.min(1, top + L2D_MIN_SPAN);
  } else if (edge === "bottom") {
    bottom = Math.max(unit, L2D_MIN_SPAN);
    if (bottom - top < L2D_MIN_SPAN) top = Math.max(0, bottom - L2D_MIN_SPAN);
  }
  const norm = normalizeCropRect(left, top, right, bottom);
  l2dCropState = { ...l2dCropState, ...norm };
  l2dMaskRectDirty = true;
  renderL2dCropUi({ skipInput: commit ? null : inputEl });
}

function updateAnchorFromInput(axis, inputEl, commit = false) {
  const raw = inputEl.value.trim();
  if (raw === "") {
    if (commit) renderL2dCropUi();
    return;
  }
  const num = Number(raw);
  if (!Number.isFinite(num)) {
    if (commit) renderL2dCropUi();
    return;
  }
  const unit = clampUnit(num / 100);
  if (axis === "x") l2dCropState.anchorX = unit;
  else l2dCropState.anchorY = unit;
  l2dAnchorDirty = true;
  renderL2dCropUi({ skipInput: commit ? null : inputEl });
}

function bindL2dNumericInput(inputEl, onApply) {
  if (!inputEl) return;
  inputEl.addEventListener("input", () => onApply(inputEl, false));
  inputEl.addEventListener("change", () => onApply(inputEl, true));
  inputEl.addEventListener("blur", () => onApply(inputEl, true));
  inputEl.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    const cur = Number(inputEl.value);
    const base = Number.isFinite(cur) ? cur : 0;
    const step = event.shiftKey ? 5 : 1;
    const nextVal = Math.max(0, Math.min(100, base + (event.key === "ArrowUp" ? step : -step)));
    inputEl.value = String(Math.round(nextVal * 10) / 10);
    onApply(inputEl, true);
  });
}

function startL2dPointerDrag(event, mode, captureEl) {
  if (event.pointerType === "mouse" && event.button !== 0) return;
  if (mode !== "anchor" && !l2dCropState.enabled) return;
  const rect = elL2dPreviewStage?.getBoundingClientRect();
  if (!rect || rect.width <= 0 || rect.height <= 0) return;

  event.preventDefault();
  event.stopPropagation();

  try {
    captureEl.setPointerCapture(event.pointerId);
  } catch (_) {}

  l2dDragState = {
    mode,
    pointerId: event.pointerId,
    captureEl,
    startX: event.clientX,
    startY: event.clientY,
    rect,
    start: { ...l2dCropState },
  };
  if (mode === "anchor") elL2dAnchorPin?.classList.add("l2d-anchor-pin--dragging");
  else elL2dCropBox?.classList.add("l2d-crop-box--dragging");
}

function moveL2dPointerDrag(event) {
  if (!l2dDragState || event.pointerId !== l2dDragState.pointerId) return;
  const { mode, startX, startY, rect, start } = l2dDragState;
  const dx = (event.clientX - startX) / rect.width;
  const dy = (event.clientY - startY) / rect.height;

  if (mode === "anchor") {
    l2dCropState.anchorX = clampUnit(start.anchorX + dx);
    l2dCropState.anchorY = clampUnit(start.anchorY + dy);
    l2dAnchorDirty = true;
    renderL2dCropUi();
    return;
  }

  let { left, top, right, bottom } = start;
  if (mode === "move") {
    const w = Math.max(L2D_MIN_SPAN, right - left);
    const h = Math.max(L2D_MIN_SPAN, bottom - top);
    left = Math.max(0, Math.min(1 - w, start.left + dx));
    top = Math.max(0, Math.min(1 - h, start.top + dy));
    right = left + w;
    bottom = top + h;
  } else {
    if (mode.includes("w")) {
      left = Math.max(0, Math.min(start.right - L2D_MIN_SPAN, start.left + dx));
    }
    if (mode.includes("e")) {
      right = Math.min(1, Math.max(start.left + L2D_MIN_SPAN, start.right + dx));
    }
    if (mode.includes("n")) {
      top = Math.max(0, Math.min(start.bottom - L2D_MIN_SPAN, start.top + dy));
    }
    if (mode.includes("s")) {
      bottom = Math.min(1, Math.max(start.top + L2D_MIN_SPAN, start.bottom + dy));
    }
  }
  l2dCropState = { ...l2dCropState, left, top, right, bottom };
  l2dMaskRectDirty = true;
  renderL2dCropUi();
}

function endL2dPointerDrag(event) {
  if (!l2dDragState || event.pointerId !== l2dDragState.pointerId) return;
  const { captureEl, pointerId } = l2dDragState;
  l2dDragState = null;
  elL2dCropBox?.classList.remove("l2d-crop-box--dragging");
  elL2dAnchorPin?.classList.remove("l2d-anchor-pin--dragging");
  try {
    if (captureEl.hasPointerCapture(pointerId)) {
      captureEl.releasePointerCapture(pointerId);
    }
  } catch (_) {}
}

function initLive2dCropEditor() {
  if (!elL2dCropDetails) return;
  setL2dStageAspect(429, 600);
  renderL2dCropUi();

  elL2dCropDetails.addEventListener("toggle", () => {
    if (elL2dCropDetails.open) {
      void loadLive2dPreview();
    }
  });

  elBtnL2dPreviewRefresh?.addEventListener("click", () => {
    void loadLive2dPreview();
  });

  elCfgL2dMaskEnabled?.addEventListener("change", () => {
    l2dCropState.enabled = elCfgL2dMaskEnabled.checked;
    if (l2dCropState.enabled) {
      const norm = normalizeCropRect(
        l2dCropState.left,
        l2dCropState.top,
        l2dCropState.right,
        l2dCropState.bottom
      );
      if (
        norm.left !== l2dCropState.left ||
        norm.top !== l2dCropState.top ||
        norm.right !== l2dCropState.right ||
        norm.bottom !== l2dCropState.bottom
      ) {
        l2dCropState = { ...l2dCropState, ...norm };
        l2dMaskRectDirty = true;
      }
    }
    l2dMaskEnabledDirty = true;
    renderL2dCropUi();
  });

  elCfgL2dEnabled?.addEventListener("change", () => {
    if (!l2dHasPreviewImage && elL2dCropDetails.open) {
      const isStatic = !elCfgL2dEnabled.checked;
      setL2dPreviewEmpty(isStatic ? "静态立绘模式（无 Live2D 预览）" : "暂无 Live2D 预览图");
      if (elL2dPreviewStatus) {
        elL2dPreviewStatus.textContent = isStatic
          ? "当前为静态立绘模式，无 Live2D 预览；仍可在占位画布拖动或输入数值。"
          : "点击「刷新预览」获取当前 Live2D 完整画布，或直接编辑数值。";
      }
    }
  });

  elBtnL2dCropReset?.addEventListener("click", () => {
    l2dCropState = { ...L2D_RECOMMENDED };
    l2dMaskEnabledDirty = true;
    l2dMaskRectDirty = true;
    l2dAnchorDirty = true;
    renderL2dCropUi();
  });

  elL2dPreviewImg?.addEventListener("load", () => {
    if (elL2dPreviewImg.naturalWidth > 0 && elL2dPreviewImg.naturalHeight > 0) {
      setL2dStageAspect(elL2dPreviewImg.naturalWidth, elL2dPreviewImg.naturalHeight);
    }
  });

  elL2dPreviewImg?.addEventListener("error", () => {
    setL2dPreviewEmpty("预览图解码失败，可直接编辑数值");
    if (elL2dPreviewStatus) elL2dPreviewStatus.textContent = "预览图数据无法显示，仍可拖拽占位画布或输入数值。";
  });

  bindL2dNumericInput(elCfgL2dCropLeft, (el, commit) => updateCropEdgeFromInput("left", el, commit));
  bindL2dNumericInput(elCfgL2dCropTop, (el, commit) => updateCropEdgeFromInput("top", el, commit));
  bindL2dNumericInput(elCfgL2dCropRight, (el, commit) => updateCropEdgeFromInput("right", el, commit));
  bindL2dNumericInput(elCfgL2dCropBottom, (el, commit) => updateCropEdgeFromInput("bottom", el, commit));
  bindL2dNumericInput(elCfgL2dAnchorX, (el, commit) => updateAnchorFromInput("x", el, commit));
  bindL2dNumericInput(elCfgL2dAnchorY, (el, commit) => updateAnchorFromInput("y", el, commit));

  if (elL2dCropBox) {
    elL2dCropBox.addEventListener("pointerdown", (e) => {
      const handle = e.target?.closest?.("[data-handle]");
      if (handle) {
        startL2dPointerDrag(e, handle.getAttribute("data-handle"), handle);
      } else {
        startL2dPointerDrag(e, "move", elL2dCropBox);
      }
    });
    elL2dCropBox.addEventListener("pointermove", moveL2dPointerDrag);
    elL2dCropBox.addEventListener("pointerup", endL2dPointerDrag);
    elL2dCropBox.addEventListener("pointercancel", endL2dPointerDrag);
    elL2dCropBox.addEventListener("lostpointercapture", endL2dPointerDrag);
    elL2dCropBox.addEventListener("keydown", (event) => {
      if (!l2dCropState.enabled) return;
      const step = event.shiftKey ? 0.05 : 0.01;
      let dx = 0;
      let dy = 0;
      if (event.key === "ArrowLeft") dx = -step;
      else if (event.key === "ArrowRight") dx = step;
      else if (event.key === "ArrowUp") dy = -step;
      else if (event.key === "ArrowDown") dy = step;
      else return;
      event.preventDefault();
      const w = Math.max(L2D_MIN_SPAN, l2dCropState.right - l2dCropState.left);
      const h = Math.max(L2D_MIN_SPAN, l2dCropState.bottom - l2dCropState.top);
      const left = Math.max(0, Math.min(1 - w, l2dCropState.left + dx));
      const top = Math.max(0, Math.min(1 - h, l2dCropState.top + dy));
      l2dCropState = { ...l2dCropState, left, top, right: left + w, bottom: top + h };
      l2dMaskRectDirty = true;
      renderL2dCropUi();
    });
  }

  if (elL2dAnchorPin) {
    elL2dAnchorPin.addEventListener("pointerdown", (e) => startL2dPointerDrag(e, "anchor", elL2dAnchorPin));
    elL2dAnchorPin.addEventListener("pointermove", moveL2dPointerDrag);
    elL2dAnchorPin.addEventListener("pointerup", endL2dPointerDrag);
    elL2dAnchorPin.addEventListener("pointercancel", endL2dPointerDrag);
    elL2dAnchorPin.addEventListener("lostpointercapture", endL2dPointerDrag);
    elL2dAnchorPin.addEventListener("keydown", (event) => {
      const step = event.shiftKey ? 0.05 : 0.01;
      let dx = 0;
      let dy = 0;
      if (event.key === "ArrowLeft") dx = -step;
      else if (event.key === "ArrowRight") dx = step;
      else if (event.key === "ArrowUp") dy = -step;
      else if (event.key === "ArrowDown") dy = step;
      else return;
      event.preventDefault();
      l2dCropState.anchorX = clampUnit(l2dCropState.anchorX + dx);
      l2dCropState.anchorY = clampUnit(l2dCropState.anchorY + dy);
      l2dAnchorDirty = true;
      renderL2dCropUi();
    });
  }
}

initLive2dCropEditor();

async function pushLiveDisplayTuning() {
  const sizeFactor = Number(elCfgDisplaySize.value) / 100.0;
  const live2dScale = Number(elCfgL2dScale.value) / 100.0;
  const live2dOffsetX = Number(elCfgL2dOx.value) / 100.0;
  const live2dOffsetY = Number(elCfgL2dOy.value) / 100.0;
  const fps = Number(elCfgDisplayFps.value);
  const reducedMotion = elCfgReducedMotion.checked;
  applyMotionPreference(reducedMotion);

  elCfgDisplaySizeVal.textContent = `${Math.round(sizeFactor * 100)}%`;
  elCfgDisplayFpsVal.textContent = `${fps} FPS`;
  elCfgL2dScaleVal.textContent = `${live2dScale.toFixed(2)}×`;
  elCfgL2dOxVal.textContent = live2dOffsetX.toFixed(2);
  elCfgL2dOyVal.textContent = live2dOffsetY.toFixed(2);

  try {
    const ack = await callBackend("update_pet_display", {
      sizeFactor,
      live2dScale,
      live2dOffsetX,
      live2dOffsetY,
      fps,
      reducedMotion,
    });
    applyPetSnapshot(ack.state);
  } catch (_) {}
}

async function loadDoctorReport() {
  return refreshDoctor(() => callBackend("run_doctor"), (target, field) => {
    if (target === "chat" || target === "memory") {
      switchTab(target, {focusTab: true});
      return;
    }
    switchTab("wizard", {focusTab: true});
    settings.open(target);
    if (field) settings.openField(document.getElementById(field));
  });
}

// ============================================================================
// Live RuntimeEvent Handler
// ============================================================================
function handleRuntimeEvent(msg) {
  const ev = msg?.payload;
  if (!ev || !ev.kind) return;
  switch (ev.kind) {
    case "config_reloaded":
      void modelRouter.refresh().then(() => chatTools.refresh());
      void restoreDisplayPreferences();
      break;
    case "turn_started": {
      activeTurnId = ev.turn_id || null;
      latestChatTurnId = activeTurnId;
      if (elBtnCancelTurn) elBtnCancelTurn.classList.add("cancel-turn-btn--active");
      const matched = consumePendingSubmitForTurn(ev.user_text, ev.turn_id);
      if (matched && ev.turn_id) {
        turnSnapshots.set(ev.turn_id, matched);
        chatSession.remember(ev.turn_id, matched.attachments);
        // Only the owning WebView holds the source text. Rust provides UTF-16
        // offsets for inline snippets, multiline inputs and standalone questions.
        const [start,end] = ev.tool_material || [];
        if (ev.workspace_request) {
          matched.workspace = true;
        } else if (!matched.attachments.length && Number.isInteger(start) && Number.isInteger(end) &&
                   start >= 0 && end > start && end <= matched.text.length) {
          chatTools.stageTurnBody(ev.turn_id, matched.text.slice(start,end), matched.text.slice(0,start), matched.text.slice(end));
        }
      }
      if (ev.user_text || matched?.attachments.length) {
        appendTimelineCard({
          kind: "turn",
          title: "我 → Mea",
          meta: formatClock(),
          body: ev.user_text,
          files: matched?.attachments,
          turnId: ev.turn_id,
          autoScroll: !activeReplyFocus,
        });
      }
      showThinkingBubble();
      break;
    }
    case "bubble_update":
      if (elBubblePreview) elBubblePreview.hidden = false;
      elBubbleText.textContent = ev.text || "";
      break;
    case "bubble_finalize":
      clearThinkingBubble();
      if (elBubblePreview) {
        elBubblePreview.hidden = false;
        elBubblePreview.setAttribute("data-mood", ev.segment?.mood || "neutral");
      }
      elBubbleText.textContent = ev.segment?.display_text || "";
      appendTimelineCard({
        kind: "event",
        title: `Mea（${ev.segment?.mood || "neutral"} · ${ev.has_audio ? "语音+气泡" : "纯文本"}）`,
        meta: `${formatClock()}`,
        body: ev.segment?.display_text || "",
        turnId: ev.turn_id,
        autoScroll: !activeReplyFocus,
      });
      break;
    case "voice_state_changed":
      setVoiceBadge(ev.state, ev.detail);
      if (ev.transcript) {
        if (!elChatInput.value.trim()) {
          elChatInput.value = ev.transcript;
        }
        appendTimelineCard({
          kind: "event",
          title: "语音识别转写",
          meta: formatClock(),
          body: ev.transcript,
          autoScroll: !activeReplyFocus,
        });
      }
      break;
    case "pet_interaction":
      elBubblePreview.setAttribute("data-mood", ev.mood || "neutral");
      elBubbleText.textContent = ev.display_text || "";
      break;
    case "status_update":
      appendTimelineCard({
        kind: "system",
        title: `状态 (${ev.state})`,
        meta: formatClock(),
        body: ev.safe_text,
        autoScroll: !activeReplyFocus,
      });
      break;
    case "affection_changed":
      updateAffectionBadge(ev.affection);
      scheduleGrowthRefresh();
      break;
    case "turn_finished":
      clearThinkingBubble();
      activeTurnId = null;
      if (turnSnapshots.get(ev.turn_id)?.workspace && !pendingRecoverSnapshot) {
        pendingRecoverSnapshot = turnSnapshots.get(ev.turn_id);
        elDraftRecoveryText.textContent = "项目请求未派发，可以取回原文继续编辑。";
        elDraftRecoveryBar.hidden = false;
      }
      if (ev.turn_id) turnSnapshots.delete(ev.turn_id);
      if (elBtnCancelTurn) elBtnCancelTurn.classList.remove("cancel-turn-btn--active");
      void modelRouter.refresh();
      void chatTools.refresh();
      handleReplyTurnLifecycle(ev);
      break;
    case "turn_failed": {
      clearThinkingBubble();
      activeTurnId = null;
      if (elBtnCancelTurn) elBtnCancelTurn.classList.remove("cancel-turn-btn--active");
      const snap = ev.turn_id ? turnSnapshots.get(ev.turn_id) : null;
      if (ev.turn_id) turnSnapshots.delete(ev.turn_id);
      chatSession.forget(ev.turn_id, "本轮未完成");
      const failure = ev.safe_message || "回复失败";
      if (snap) {
        snap.failed = true;
        if (snap.accepted || elChatInput.value !== snap.raw || !snap.attachments.every(a => pendingAttachments.includes(a))) {
          offerDraftRecovery(snap, `发送失败（${failure}），未覆盖你当前的新输入。`);
        }
      }
      setFeedback(failure + (snap && !pendingRecoverSnapshot ? (snap.attachments.length ? " 草稿与附件已保留。" : " 草稿已保留。") : ""), true);
      appendTimelineCard({
        kind: "error",
        title: `回复失败 (${ev.category})`,
        meta: formatClock(),
        body: ev.safe_message || "未知错误",
        turnId: ev.turn_id,
        autoScroll: !activeReplyFocus,
      });
      void modelRouter.refresh();
      void chatTools.refresh();
      handleReplyTurnLifecycle(ev);
      break;
    }
    case "turn_cancelled":
      clearThinkingBubble();
      turnSnapshots.delete(ev.turn_id);
      chatSession.forget(ev.turn_id, "本轮已取消");
      activeTurnId = null;
      if (elBtnCancelTurn) elBtnCancelTurn.classList.remove("cancel-turn-btn--active");
      setFeedback("已取消当前回合", false);
      void chatTools.refresh();
      handleReplyTurnLifecycle(ev);
      break;
    case "memory_consolidated":
      elMemFeedback.textContent = `后台记忆整理完成（${ev.scope}）：新增 ${ev.memories_added ?? 0} 条，更新 ${ev.memories_superseded ?? 0} 条`;
      if (!document.getElementById("tab-memory")?.hidden) {
        void loadMemories();
      }
      break;
    default:
      break;
  }
}

// ============================================================================
// Chinese IME Composition Handling (Microsoft Pinyin, fcitx5, ibus)
// ============================================================================
elChatInput.addEventListener("compositionstart", () => {
  imeComposing = true;
  setImeBadge("composing", "中文输入法组词中…（Enter 仅确认候选词）");
});

elChatInput.addEventListener("compositionupdate", (event) => {
  imeComposing = true;
  const preedit = event.data ? `「${event.data}」` : "";
  setImeBadge("composing", `中文组词中 ${preedit}（Enter 不触发发送）`);
});

elChatInput.addEventListener("compositionend", (event) => {
  imeComposing = false;
  lastCompositionEndAt = performance.now();
  const committed = event.data ? `「${event.data}」` : "";
  setImeBadge("committed", `已上屏 ${committed} · 按 Enter 可发送`);
});

elChatInput.addEventListener("keydown", (event) => {
  const isImeKey =
    event.isComposing ||
    imeComposing ||
    event.keyCode === 229 ||
    event.which === 229 ||
    event.key === "Process";
  const justCommittedIme = performance.now() - lastCompositionEndAt < 40;
  if (event.key === "Enter" && !event.shiftKey) {
    if (isImeKey || justCommittedIme) return;
    event.preventDefault();
    void submitChatMessage();
  }
});

document.addEventListener("compositionstart", () => {
  globalImeComposing = true;
}, true);

document.addEventListener("compositionend", () => {
  globalImeComposing = false;
  lastGlobalCompositionEndAt = performance.now();
}, true);

document.addEventListener("focusout", () => {
  globalImeComposing = false;
  imeComposing = false;
}, true);

window.addEventListener("blur", () => {
  globalImeComposing = false;
  imeComposing = false;
});

function isImeComposingEvent(event) {
  return Boolean(
    event.isComposing ||
    imeComposing ||
    globalImeComposing ||
    event.keyCode === 229 ||
    event.which === 229 ||
    event.key === "Process" ||
    performance.now() - lastCompositionEndAt < 40 ||
    performance.now() - lastGlobalCompositionEndAt < 40
  );
}

function isElementVisible(el) {
  if (!el || el.hidden || el.getAttribute("aria-hidden") === "true") return false;
  const style = window.getComputedStyle(el);
  return style.display !== "none" && style.visibility !== "hidden";
}

function closeTopmostDialog() {
  const openDialogs = Array.from(document.querySelectorAll("dialog[open]"));
  if (openDialogs.length > 0) {
    const topDialog = openDialogs[openDialogs.length - 1];
    if (topDialog.id === "provider-capability-dialog" && topDialog.getAttribute("aria-busy") === "true") return true;
    if (typeof topDialog.close === "function") {
      topDialog.close();
    } else {
      topDialog.removeAttribute("open");
    }
    return true;
  }

  const ariaDialogs = Array.from(
    document.querySelectorAll('[role="dialog"], [role="alertdialog"], [aria-modal="true"]')
  ).filter((el) => isElementVisible(el));
  if (ariaDialogs.length > 0) {
    const topDialog = ariaDialogs[ariaDialogs.length - 1];
    const closeBtn = topDialog.querySelector(
      '[data-dialog-close], [aria-label*="关闭"], [aria-label*="收起"], .dialog-close, .modal-close'
    );
    if (closeBtn instanceof HTMLElement) {
      closeBtn.click();
    } else {
      topDialog.hidden = true;
    }
    return true;
  }

  return false;
}

async function hidePanelWindow() {
  if (!invoke) return;
  try {
    await callBackend("hide_panel");
  } catch (_) {}
}

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey) return;
  if (isImeComposingEvent(event)) return;

  if (closeTopmostDialog()) {
    event.preventDefault();
    return;
  }

  if (elMoreMenu && !elMoreMenu.hidden) {
    event.preventDefault();
    closeMoreMenu();
    elBtnMoreMenu?.focus();
    return;
  }

  if (event.repeat) return;
  event.preventDefault();
  if (elFeedback.textContent) setFeedback("");
  void hidePanelWindow();
});

// Wire controls
elChatForm.addEventListener("submit", (e) => {
  e.preventDefault();
  if (!imeComposing) void submitChatMessage();
});
document.getElementById("btn-reconnect").addEventListener("click", () => {
  void refreshConnection(elEndpointInput.value.trim() || null);
});
document.getElementById("btn-connect-custom").addEventListener("click", () => {
  const custom = elEndpointInput.value.trim();
  if (custom) void refreshConnection(custom);
});
document.getElementById("btn-ping-once").addEventListener("click", () => void runSinglePing(false));
document.getElementById("btn-ping-bench").addEventListener("click", () => void runPingBenchmark(20));
document.getElementById("btn-refresh-timeline").addEventListener("click", () => void loadTimeline());
document.getElementById("btn-pat-head").addEventListener("click", async () => {
  try {
    const res = await callBackend("trigger_pet_interaction", { zone: "upper" });
    setFeedback(res.detail || "摸头互动已触发", false);
  } catch (err) {
    setFeedback(String(err), true);
  }
});
elBtnVoiceToggle.addEventListener("click", async () => {
  try {
    const res = await callBackend("voice_toggle", { action: "toggle" });
    setVoiceBadge(res.payload?.state || "idle", res.detail);
  } catch (err) {
    setFeedback(String(err), true);
  }
});
document.getElementById("btn-watch-now").addEventListener("click", async () => {
  setFeedback("正在发起单次屏幕观察（需本机确认）…", false);
  try {
    const res = await callBackend("trigger_watch_now", { scope: null, application: null });
    setFeedback(res.detail || "已启动屏幕观察", false);
  } catch (err) {
    setFeedback(String(err), true);
  }
});
document.getElementById("btn-cancel-turn").addEventListener("click", async () => {
  if (contextControl.active) return contextControl.cancel();
  try {
    if (!activeTurnId && mcpServices.running) return await mcpServices.cancel();
    await callBackend("cancel_turn");
    setFeedback("已发送取消请求", false);
  } catch (err) {
    setFeedback(String(err), true);
  }
});
document.getElementById("btn-clear-log").addEventListener("click", () => {
  hideReplyFocusPanel({ clearFocus: true });
  timelineRequestSeq++;
  chatSession.clear();
  elTimeline.replaceChildren();
  clearThinkingBubble();
  syncChatEmptyState();
});
document.querySelectorAll("[data-mem-subtab]").forEach((btn) => {
  btn.addEventListener("click", () => switchMemSubtab(btn.getAttribute("data-mem-subtab")));
});
elMemScope.addEventListener("change", () => void loadMemories());
document.getElementById("btn-mem-reload").addEventListener("click", () => void loadMemories());
document.getElementById("btn-mem-search").addEventListener("click", () => void loadMemoriesStream());
elMemKindFilter.addEventListener("change", () => void loadMemoriesStream());
elMemIncludeInactive.addEventListener("change", () => void loadMemoriesStream());
elFsIncludeClosed.addEventListener("change", () => void loadForesights());

document.getElementById("btn-mem-consolidate").addEventListener("click", async () => {
  elMemFeedback.textContent = "正在执行睡眠期记忆整理…";
  try {
    const res = await callBackend("trigger_consolidation_now", { scope: currentMemScope() });
    elMemFeedback.textContent = res.detail || "整理完成。";
    await loadMemories();
  } catch (err) {
    elMemFeedback.textContent = `整理失败：${err}`;
  }
});

document.getElementById("btn-mem-export").addEventListener("click", async () => {
  try {
    const res = await callBackend("export_memory_markdown", { scope: currentMemScope() });
    lastExportMarkdown = res.payload?.markdown || "";
    elMemExportPre.textContent = lastExportMarkdown;
    elMemExportBox.hidden = false;
    elMemFeedback.textContent = "已生成可读 Markdown 记忆本。";
  } catch (err) {
    elMemFeedback.textContent = `导出失败：${err}`;
  }
});

document.getElementById("btn-mem-copy-md").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(lastExportMarkdown);
    elMemFeedback.textContent = "已复制 Markdown 到剪贴板。";
  } catch (err) {
    elMemFeedback.textContent = `复制失败：${err}`;
  }
});

document.getElementById("btn-mem-download-md").addEventListener("click", () => {
  const blob = new Blob([lastExportMarkdown], { type: "text/markdown;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `meapet-memory-${currentMemScope().replace(/[^a-zA-Z0-9_-]/g, "_")}.md`;
  a.click();
  URL.revokeObjectURL(url);
});

document.getElementById("btn-mem-close-md").addEventListener("click", () => {
  elMemExportBox.hidden = true;
});

document.getElementById("mem-create-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const content = document.getElementById("mem-new-content").value.trim();
  if (!content) return;
  const importance = Number(document.getElementById("mem-new-importance").value);
  const memoryType = document.getElementById("mem-new-kind").value || "fact";
  const emotion = document.getElementById("mem-new-emotion").value.trim() || null;
  const pinned = document.getElementById("mem-new-pinned").checked;
  const rawTags = document.getElementById("mem-new-tags").value.trim();
  const tags = rawTags ? rawTags.split(/[,，]/).map((s) => s.trim()).filter(Boolean) : [];
  try {
    await callBackend("create_memory", {
      content,
      importance,
      memoryType,
      tags,
      scope: currentMemScope(),
      emotion,
      entities: [],
      pinned,
      locked: false,
    });
    document.getElementById("mem-new-content").value = "";
    document.getElementById("mem-new-emotion").value = "";
    document.getElementById("mem-new-tags").value = "";
    document.getElementById("mem-new-pinned").checked = false;
    await loadMemories();
  } catch (err) {
    elMemFeedback.textContent = `新增失败：${err}`;
  }
});

document.getElementById("mem-diary-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const diaryDate = document.getElementById("diary-date-input").value.trim() || new Date().toISOString().slice(0, 10);
  const mood = document.getElementById("diary-mood-input").value.trim() || "平静";
  const title = document.getElementById("diary-title-input").value.trim();
  const content = document.getElementById("diary-content-input").value.trim();
  if (!content) return;
  try {
    const res = await callBackend("upsert_diary", {
      scope: currentMemScope(),
      diaryDate,
      mood,
      title,
      content,
      highlights: [],
    });
    elMemFeedback.textContent = res.detail || "已保存日记。";
    await loadDiaries();
  } catch (err) {
    elMemFeedback.textContent = `保存日记失败：${err}`;
  }
});

document.getElementById("mem-lorebook-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const title = document.getElementById("lb-title-input").value.trim();
  const rawKw = document.getElementById("lb-keywords-input").value.trim();
  const content = document.getElementById("lb-content-input").value.trim();
  const priority = Number(document.getElementById("lb-priority-input").value) || 5;
  const keywords = rawKw.split(/[,，]/).map((s) => s.trim()).filter(Boolean);
  if (!title || !content || keywords.length === 0) return;
  try {
    await callBackend("upsert_lorebook_entry", {
      id: null,
      scope: currentMemScope(),
      title,
      keywords,
      content,
      priority,
      enabled: true,
    });
    document.getElementById("lb-title-input").value = "";
    document.getElementById("lb-keywords-input").value = "";
    document.getElementById("lb-content-input").value = "";
    await loadLorebook();
  } catch (err) {
    elMemFeedback.textContent = `保存世界书失败：${err}`;
  }
});

document.getElementById("mem-foresight-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const content = document.getElementById("fs-content-input").value.trim();
  if (!content) return;
  const dueStr = document.getElementById("fs-due-input").value.trim();
  const dueAt = dueStr ? Math.floor(new Date(`${dueStr}T12:00:00`).getTime() / 1000) : null;
  try {
    await callBackend("upsert_foresight", {
      id: null,
      scope: currentMemScope(),
      content,
      dueAt,
      expiresAt: null,
    });
    document.getElementById("fs-content-input").value = "";
    document.getElementById("fs-due-input").value = "";
    await loadForesights();
  } catch (err) {
    elMemFeedback.textContent = `新增惦记事项失败：${err}`;
  }
});

document.getElementById("btn-mem-clear-all").addEventListener("click", async () => {
  try {
    const res = await callBackend("clear_memory");
    elMemFeedback.textContent = res.detail || "已清除。";
    await loadMemories();
  } catch (err) {
    elMemFeedback.textContent = `清除失败：${err}`;
  }
});

// Wizard controls & connectivity tests
for (const id of ["cfg-agent-verify", "cfg-agent-ws"]) {
  document.getElementById(id).addEventListener("input", updateAgentWarnings);
}
for (const field of [elCfgMode, elCfgAgentKind, elCfgMcpEnabled, controlField("http"), controlField("token")]) {
  field.addEventListener("input", updateControlForm);
}
for (const button of document.querySelectorAll("[data-mcp-action]")) {
  button.addEventListener("click", async () => {
    try {
      const result = await callBackend("manage_control_token", { action: button.dataset.mcpAction });
      controlField("feedback").textContent = result.detail || "请在桌宠的本机窗口确认。";
    } catch (err) {
      controlField("feedback").textContent = String(err);
    }
  });
}
elCfgForm.addEventListener("submit", (e) => void saveConfigFromWizard(e));
elCfgForm.addEventListener("invalid", (e) => openAncestorDetails(e.target), true);
for (const { el } of wizardExtraFields) {
  el?.addEventListener("input", () => el.setCustomValidity(""));
}
document.getElementById("btn-cfg-reload").addEventListener("click", () => {
  void (async () => {
    try {
      const cfg = (await callBackend("get_config")).payload;
      if (cfg?.schema_version) {
        await loadConfigIntoWizard(cfg);
        return;
      }
    } catch (_) {}
    if (loadedConfig) {
      await loadConfigIntoWizard(structuredClone(loadedConfig));
      elCfgFeedback.textContent = "已恢复上次保存的配置。";
    } else {
      await loadConfigIntoWizard();
    }
  })();
});
elCfgTtsVol.addEventListener("input", async () => {
  const val = Number(elCfgTtsVol.value);
  elCfgTtsVolVal.textContent = `${val}%`;
  try {
    await callBackend("set_volume", { ttsVolumePercent: val });
  } catch (_) {}
});

[elCfgDisplaySize, elCfgDisplayFps, elCfgL2dScale, elCfgL2dOx, elCfgL2dOy, elCfgReducedMotion].forEach((el) => {
  el.addEventListener("change", () => void pushLiveDisplayTuning());
});

[
  elObFwdEnabled,
  elObRevEnabled,
  elObHttpApiEnabled,
  elObHttpPostEnabled,
  elObHubEnabled,
  elCfgOneBotMode,
  elCfgMemOvEnabled,
  elCfgMemEmbEnabled,
].forEach((el) => el.addEventListener("change", syncOneBotDisclosures));

document.querySelectorAll("[data-test-target]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const target = btn.getAttribute("data-test-target");
    elWizardProbe.textContent = `正在检测 ${target}…`;
    try {
      const res = await callBackend("test_connectivity", { target });
      elWizardProbe.textContent = res.detail || res.payload?.message || "检测通过";
    } catch (err) {
      elWizardProbe.textContent = `检测未通过：${err}`;
    }
  });
});

const pluginList = document.getElementById("plugin-list");
const pluginPackages = document.getElementById("plugin-packages");
const pluginInstalled = document.getElementById("plugin-installed");
const refreshPluginButton = document.getElementById("refresh-plugins");
let pluginAnchor;
function refreshPlugins() {
  document.getElementById("tab-plugins").dispatchEvent(new Event("plugin-refresh"));
  void managePlugin("list");
}
function focusPluginSection(node) {
  if (!node || activeTab !== "plugins") return;
  // Long candidate lists must land at the section title.
  const anchor = node.querySelector(".section-subtitle") || node;
  anchor.scrollIntoView({block:anchor === node ? "center" : "start", behavior:"instant"});
  node.focus({preventScroll:true});
}
function focusPluginAnchor() {
  const {pluginId, pluginSection} = pluginAnchor || {};
  pluginAnchor = null;
  if (!pluginId && !pluginSection) return;
  const row = pluginId
    ? Array.from(pluginList.querySelectorAll("[data-plugin]")).find(n => n.dataset.plugin === pluginId)
    : pluginSection === "appearance" ? pluginList.querySelector('[data-plugin-kind="appearance"]') : null;
  focusPluginSection(row?.querySelector("[data-review-plugin]") || row ||
    document.getElementById(pluginSection) || installPlugin);
}
refreshPluginButton.addEventListener("click", refreshPlugins);
for (const btn of document.querySelectorAll("[data-plugin-jump]")) {
  btn.addEventListener("click", () => {
    const target = document.getElementById(btn.dataset.pluginJump);
    if (target?.closest("#tab-wizard")) {
      switchTab("wizard");
      settings.openField(target);
    } else focusPluginSection(target);
  });
}
function openPluginSection(section) {
  switchTab("plugins", {focusTab:true, pluginSection:section});
}
document.getElementById("appearance-plugins").onclick = () => openPluginSection("appearance");
document.getElementById("settings-open-tools").onclick = () => switchTab("tools", {focusTab:true, toolQuery:""});
document.getElementById("settings-open-connectors").onclick = () => openPluginSection("plugin-connectors");
document.getElementById("settings-tools-result").onclick = event =>
  switchTab("tools", {focusTab:true, toolQuery:event.currentTarget.dataset.query || ""});
document.getElementById("settings-plugin-result").onclick = () => openPluginSection();
for (const id of ["settings-open-services","settings-mcp-result"]) {
  document.getElementById(id).onclick = () => openPluginSection("mcp-services");
}
const pluginStatus = document.getElementById("plugin-status");
const installPlugin = document.getElementById("install-plugin");
const checkPlugins = document.getElementById("check-plugins");
checkPlugins.addEventListener("click", () => managePlugin("check"));

function choosePlugin(pluginId = "") {
  const input = document.createElement("input");
  input.type = "file";
  input.accept = ".json,application/json";
  input.addEventListener("change", async () => {
    const file = input.files[0];
    if (!file) return;
    if (file.size > 65536) {
      pluginStatus.textContent = "插件文件不能超过 64 KiB。";
      return;
    }
    try {
      await managePlugin(pluginId ? "update" : "install", pluginId, await file.text());
    } catch (err) {
      pluginStatus.textContent = "读取文件失败 · " + err;
    }
  });
  input.click();
}

const pluginKinds = { interaction: "互动", voice: "语音", model: "对话模型", appearance: "形象", cli: "CLI 连接器", growth: "养成" };

function onlinePluginForm(row, plugin) {
  if (row.querySelector("form")) return;
  const form = document.createElement("form");
  form.className = "plugin-row plugin-online";
  const input = (label, type, maxLength) => {
    const el = document.createElement("input");
    el.type = type;
    el.required = true;
    el.placeholder = label;
    el.setAttribute("aria-label", label);
    el.maxLength = maxLength;
    el.autocomplete = "off";
    el.spellcheck = false;
    form.append(el);
    return el;
  };
  const url = input("插件 JSON 的 HTTPS 直链", "url", 2048);
  url.pattern = "https://.+";
  const sha = input("可信渠道提供的 SHA-256（64 位）", "text", 64);
  sha.pattern = "[0-9a-fA-F]{64}";
  const submit = document.createElement("button");
  submit.className = "btn-secondary btn-compact";
  submit.type = "submit";
  submit.textContent = "校验并更新";
  const cancel = document.createElement("button");
  cancel.className = submit.className;
  cancel.type = "button";
  cancel.textContent = "取消";
  cancel.onclick = () => form.remove();
  form.onsubmit = event => {
    event.preventDefault();
    void managePlugin("online", plugin.id, JSON.stringify({url: url.value.trim(), sha256: sha.value.trim()}));
  };
  form.append(submit, cancel);
  row.append(form);
  url.focus();
}

async function managePlugin(action, pluginId = "", packageText = "") {
  if (installPlugin.disabled) return;
  installPlugin.disabled = checkPlugins.disabled = refreshPluginButton.disabled = true;
  pluginList.setAttribute("aria-busy", "true");
  pluginList.inert = true;
  pluginStatus.textContent = action === "online" ? "正在下载并校验 " + pluginId + "…" : "正在读取插件…";
  try {
    const res = await callBackend("manage_plugin", { action, pluginId, package: packageText });
    if (!res.ok) throw new Error(res.detail);
    const plugins = res.payload.plugins;
    const checks = new Map(res.payload.updates.map(item => [item.id, item]));
    const available = res.payload.updates.filter(item => item.candidate).length;
    pluginPackages.replaceChildren();
    pluginInstalled.replaceChildren();
    for (const p of plugins) {
      const row = document.createElement("div");
      row.className = "plugin-row";
      row.dataset.plugin = p.id;
      row.dataset.pluginKind = p.kind;
      if (p.kind === "cli") row.dataset.versionHash = p.sha256;
      row.tabIndex = -1;
      const label = document.createElement("span");
      label.textContent = (pluginKinds[p.kind] || "互动") + " · " + p.id + " · " + p.version + (p.enabled ? " · 已启用" : " · 已停用");
      row.append(label);
      const button = (title, handler) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "btn-secondary btn-compact";
        btn.textContent = title;
        btn.addEventListener("click", handler);
        row.append(btn);
        return btn;
      };
      if (p.kind === "cli" && !p.enabled) {
        button("审核参数", () => {
          const details = document.createElement("div");
          details.className = "plugin-review";
          const warning = document.createElement("p");
          warning.textContent = p.cli
            ? "已回放 " + p.cli.tests_passed + " 个解析样例。请核对程序、参数、输入方式和摘要。批准连接器不代表授权执行、联网或付费。"
            : "插件校验失败，请重新安装。";
          const code = document.createElement("pre");
          code.textContent = "SHA-256 " + p.sha256 + "\n" + JSON.stringify(p.cli, null, 2);
          const approve = document.createElement("button");
          approve.type = "button";
          approve.className = "btn-secondary btn-compact";
          approve.textContent = "批准此版本";
          approve.disabled = !p.cli;
          approve.onclick = () => managePlugin("approve_cli", p.id, p.sha256);
          const cancel = document.createElement("button");
          cancel.type = "button";
          cancel.className = approve.className;
          cancel.textContent = "取消";
          cancel.onclick = () => details.remove();
          row.querySelector(".plugin-review")?.remove();
          details.append(warning, code, approve, cancel);
          row.append(details);
          cancel.focus();
        }).dataset.reviewPlugin = p.id;
      } else {
        button(p.enabled ? "停用" : "启用", () => managePlugin(p.enabled ? "disable" : "enable", p.id));
      }
      if (p.kind === "interaction") {
        const pref = document.createElement("label");
        pref.className = "checkbox-row";
        const toggle = document.createElement("input");
        toggle.type = "checkbox";
        toggle.checked = p.preferred;
        toggle.addEventListener("change", () => {
          toggle.checked = p.preferred; // Show the saved state until the write succeeds.
          void managePlugin(p.preferred ? "fallback" : "prefer", p.id);
        });
        pref.append(toggle, "插件优先");
        row.append(pref);
      }
      button("从文件更新", () => choosePlugin(p.id));
      button("在线更新", () => onlinePluginForm(row, p));
      if (p.previous) button("回滚到 " + p.previous, () => managePlugin("rollback", p.id));
      button("卸载", () => {
        const confirm = document.createElement("div");
        confirm.className = "plugin-row";
        const warning = document.createElement("span");
        warning.textContent = "卸载 " + p.id + " 并删除其回滚副本？原始文件会保留。";
        const cancel = document.createElement("button");
        cancel.type = "button";
        cancel.className = "btn-secondary btn-compact";
        cancel.textContent = "取消";
        cancel.onclick = () => { confirm.replaceWith(row); row.querySelector("button").focus(); };
        const remove = cancel.cloneNode();
        remove.textContent = "确认卸载";
        remove.onclick = () => managePlugin("remove", p.id);
        confirm.append(warning, cancel, remove);
        row.replaceWith(confirm);
        cancel.focus();
      });
      const check = checks.get(p.id);
      if (check) {
        const note = document.createElement("span");
        note.className = "helper-text";
        row.append(note);
        if (check.candidate) {
          const { version, reactions, sha256 } = check.candidate;
          note.textContent = (reactions ? reactions + " 条互动 · " : "") + "SHA-256 " + sha256.slice(0, 12) + "…";
          note.title = sha256;
          button("更新到 " + version, () => managePlugin("apply_update", p.id, sha256));
        } else {
          note.textContent = "跳过更新包 · " + check.error;
        }
      }
      (p.kind === "cli" ? pluginInstalled : pluginPackages).append(row);
    }
    // Reuse this version of the manifest list so the connection checks and
    // review buttons always refer to the same version.
    if (activeTab === "plugins") await chatTools.loadCliSettings({plugins});
    pluginStatus.textContent = action === "check"
      ? "可更新 " + available + " 个，跳过异常文件 " + (checks.size - available) + " 个。"
      : action === "online" ? pluginId + " 已更新至 " + plugins.find(p => p.id === pluginId)?.version
      : plugins.length ? "已安装 " + plugins.length + " 个插件" : "尚未安装插件。";
  } catch (err) {
    if (action === "list") {
      pluginPackages.replaceChildren();
      pluginInstalled.replaceChildren();
      document.getElementById("plugin-candidates").replaceChildren();
    }
    pluginStatus.textContent = "插件操作失败 · " + err;
  } finally {
    pluginList.inert = false;
    installPlugin.disabled = checkPlugins.disabled = refreshPluginButton.disabled = false;
    pluginList.removeAttribute("aria-busy");
    focusPluginAnchor();
  }
}

installPlugin.addEventListener("click", () => choosePlugin());

document.getElementById("btn-scan-voice-packs").addEventListener("click", async () => {
  elVoicePacksList.textContent = "正在扫描离线语音包…";
  try {
    const res = await callBackend("list_voice_packs");
    const packs = res.payload?.packs || [];
    if (packs.length === 0) {
      elVoicePacksList.textContent = "未扫描到离线 ONNX / VITS / GPT-SoVITS 语音包。";
    } else {
      elVoicePacksList.textContent = packs
        .map((p) => `[${p.kind}] ${p.name} (${p.ready ? "就绪" : `缺: ${(p.missing_files || []).join(",")}`})`)
        .join(" | ");
    }
  } catch (err) {
    elVoicePacksList.textContent = `扫描失败：${err}`;
  }
});

document.getElementById("btn-check-updates").addEventListener("click", async () => {
  elWizardProbe.textContent = "正在检查 GitHub Release 元数据（只读，绝不自动下载）…";
  try {
    const res = await callBackend("check_updates");
    const u = res.payload || {};
    if (u.status === "update_available") {
      elWizardProbe.textContent = `发现新版本 ${u.latest_version}（当前 ${u.current_version}）· 资产 ${u.asset_name || "--"} · SHA256 ${u.asset_sha256 || "未提供"}`;
    } else if (u.status === "up_to_date") {
      elWizardProbe.textContent = `当前已是最新版本 ${u.current_version}（远端 ${u.latest_version}）。`;
    } else {
      elWizardProbe.textContent = `检查更新结果：${u.error || res.detail}`;
    }
  } catch (err) {
    elWizardProbe.textContent = `检查更新失败：${err}`;
  }
});

document.getElementById("btn-run-doctor").addEventListener("click", () => void loadDoctorReport());
elBtnStandby.addEventListener("click", async () => {
  try {
    const ack = await callBackend("set_standby", { enabled: !standbyEnabled });
    applyPetSnapshot(ack.state);
  } catch {
    setFeedback("暂时无法切换点击穿透，请检查桌宠连接。", true);
  }
});
document.querySelectorAll("[data-motion-group]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const group = btn.getAttribute("data-motion-group");
    const index = Number(btn.getAttribute("data-motion-index") ?? "0");
    try {
      const ack = await callBackend("trigger_motion", { group, index });
      applyPetSnapshot(ack.state);
      elLastAction.textContent = "动作请求已送达。";
    } catch {
      elLastAction.textContent = "无法触发动作，请检查桌宠连接和形象支持的动作。";
    }
  });
});
document.getElementById("btn-set-expr").addEventListener("click", async () => {
  const name = elExprInput.value.trim();
  if (!name) return;
  try {
    const ack = await callBackend("set_expression", { name });
    applyPetSnapshot(ack.state);
    elLastAction.textContent = "表情请求已送达。";
  } catch {
    elLastAction.textContent = "无法应用表情，请检查桌宠连接和表情名称。";
  }
});

async function bootstrapPanel() {
  if (listen) {
    await listen("meapet://show-panel", ({ payload }) => {
      void navigatePanelTarget(payload?.reason);
    });
    await listen("meapet://runtime-event", ({ payload }) => handleRuntimeEvent(payload));
    await listen("meapet://ipc-status", ({ payload }) => {
      applyConnectionInfo(payload);
      if (!payload?.connected || !bootstrapCompleted) return;
      void runSinglePing(true);
      void restorePanelTarget();
      if (isGrowthTabVisible()) void loadGrowth();
      if (activeTab === "wizard" && !loadedConfig) {
        void loadProviderPresets();
        void loadConfigIntoWizard();
      }
      if (activeTab === "doctor") void loadDoctorReport();
      if (activeTab === "plugins") refreshPlugins();
      if (activeTab === "tools") void toolLibrary.refresh();
    });
  }
  let initialTarget = null;
  if (invoke) {
    try {
      const info = await callBackend("get_connection_info");
      applyConnectionInfo(info);
      initialTarget = await callBackend("take_panel_target");
    } catch (err) {
      setFeedback(String(err), true);
    }
  } else {
    setConnectionBadge(false, "离线静态预览");
  }
  bootstrapCompleted = true;
  if (ipcConnected) void runSinglePing(true);
  if (panelNavSeq === 0) await navigatePanelTarget(initialTarget);
  else if (ipcConnected && pendingConnectedTarget) await restorePanelTarget();
}

const settings = groupSettings();
const toolLibrary = createToolLibrary({
  list: async () => {
    const res = await callBackend("skill_task", {request:{action:"list"}});
    if (!res.ok) throw new Error(res.detail);
    return res.payload;
  },
  openSkill: skillId => switchTab("tasks", {skillId, focusTab:true}),
  openChat: () => switchTab("chat", {focusTab:true}),
});
const modelRouter = createModelRouter({
  call: callBackend,
  manage() {
    switchTab("wizard");
    settings.open("models");
  },
  switched(source,usage,enabled) {
    const router = loadedConfig?.model_router;
    const match = router?.models.find(m => m.id === source.id);
    if (!match) return;
    match.authorized = source.authorized;
    match.uses = [...source.uses];
    match.disabled_capabilities = [...(source.disabled_capabilities || [])];
    if (!usage && !enabled && router.classifier === source.id) router.classifier = "";
    settings.update();
    void chatTools.refresh();
  },
  saved(state) {
    if (!loadedConfig?.model_router) return;
    Object.assign(loadedConfig.model_router, {
      default_choice: state.default_choice,
      free_mode: state.free_mode,
      local_only: state.local_only,
    });
    document.getElementById("cfg-route-free").checked = Boolean(state.free_mode);
    document.getElementById("cfg-route-local").checked = Boolean(state.local_only);
    settings.update();
    void chatTools.refresh();
  }
});
const chatTools = createChatTools({
  callBackend,
  onSkillAnswer: (job, detail) => {
    chatSession.addAnswer(job, () => {
      const answer = skillAnswer(detail);
      if (latestChatTurnId && latestChatTurnId === job.turn_id) {
        elBubbleText.textContent = "本次运行已完成，结果已显示在对话中。";
      }
      const card = document.createElement("article");
      card.className = "turn-card turn-card--answer";
      if (job.turn_id) card.dataset.turnId = job.turn_id;
      // Plain text only. Never interpret external text as HTML, links or tool commands.
      const row = makeBubbleRow("mea", answer, {meta:formatClock()});
      const caption = document.createElement("strong");
      caption.className = "msg-result-label";
      caption.textContent = detail.skill?.name || "运行结果";
      row.querySelector(".msg-bubble").prepend(caption);
      card.append(row);
      elTimeline.append(card);
      syncChatEmptyState();
      if (!activeReplyFocus) scrollChatBottomIfNeeded(false);
      return card;
    });
  },
  openSkill: skillId => switchTab("tasks", { skillId }),
  openPlugin: pluginId => switchTab("plugins", {pluginId, focusTab:true}),
  openChat: () => switchTab("chat"),
  openModels: () => {
    switchTab("wizard");
    settings.open("models");
    document.getElementById("route-settings")?.scrollIntoView({ block: "nearest" });
  },
  onCatalogChange: items => { settings.update(); settings.refreshSearch(items); },
  notify: (msg, isErr) => setFeedback(msg, isErr),
  onStateChange: () => {
    if (typeof settings?.update === "function") settings.update();
  },
  getModelStatus: () => modelRouter.getStatus(),
  ensureModelStatus: () => modelRouter.ensureStatus(),
  onSuggestComposerText: (text, noticeMsg) => {
    if (typeof text === "string" && text) {
      if (!elChatInput.value.trim() && pendingAttachments.length === 0) {
        elChatInput.value = text;
        draftVersion += 1;
        autoResizeComposer();
      } else {
        offerDraftRecovery({ raw: text, text, attachments: [] }, noticeMsg || "已释放旧审核，如需回填刚才的材料请点击恢复。");
        return;
      }
    }
    if (noticeMsg) setFeedback(noticeMsg, false);
  },
});

// Track draft edits strictly for safe clear-on-ack
elChatInput.addEventListener("input", () => {
  draftVersion += 1;
  autoResizeComposer();
});

// ============================================================================
// Resizable Floating Composer (drag top invisible handle / keyboard / double-click reset)
// ============================================================================
let composerCustomHeight = null;
function composerHeightLimits() {
  const isShort = window.innerHeight < 600;
  return isShort
    ? { rows: 1, min: 24, max: Math.min(108, Math.max(48, Math.floor(window.innerHeight * 0.24))) }
    : { rows: 2, min: 36, max: Math.min(220, Math.floor(window.innerHeight * 0.35)) };
}

function autoResizeComposer() {
  if (!elChatInput) return;
  const { rows, min, max } = composerHeightLimits();
  if (elChatInput.rows !== rows) elChatInput.rows = rows;
  if (composerCustomHeight !== null) {
    elChatInput.style.height = Math.max(min, Math.min(max, composerCustomHeight)) + "px";
    return;
  }
  elChatInput.style.height = "auto";
  const next = Math.min(Math.max(elChatInput.scrollHeight, min), max);
  elChatInput.style.height = next + "px";
}

function closeComposerTools() {
  const card = elBtnComposerTools?.closest(".composer");
  if (!card || !card.classList.contains("composer--tools-open")) return;
  card.classList.remove("composer--tools-open");
  elBtnComposerTools?.setAttribute("aria-expanded", "false");
}

elBtnComposerTools?.addEventListener("click", e => {
  e.stopPropagation();
  const card = elBtnComposerTools.closest(".composer");
  if (!card) return;
  const open = card.classList.toggle("composer--tools-open");
  elBtnComposerTools.setAttribute("aria-expanded", String(open));
});

document.addEventListener("click", e => {
  if (!elBtnComposerTools || !elComposerToolsDrawer) return;
  const card = elBtnComposerTools.closest(".composer");
  if (!card?.classList.contains("composer--tools-open")) return;
  if (elBtnComposerTools.contains(e.target) || elComposerToolsDrawer.contains(e.target)) return;
  closeComposerTools();
});

window.addEventListener("resize", () => {
  autoResizeComposer();
  if (window.innerWidth >= 560) closeComposerTools();
});

if (elComposerResize && elChatInput) {
  let dragStartY = 0;
  let dragStartH = 0;
  const composerCard = elComposerResize.closest(".composer");
  elComposerResize.addEventListener("pointerdown", e => {
    if (e.button !== 0 && e.pointerType === "mouse") return;
    e.preventDefault();
    dragStartY = e.clientY;
    dragStartH = elChatInput.getBoundingClientRect().height;
    elComposerResize.setPointerCapture(e.pointerId);
    composerCard?.classList.add("composer--resizing");
  });
  elComposerResize.addEventListener("pointermove", e => {
    if (!elComposerResize.hasPointerCapture(e.pointerId)) return;
    const maxH = Math.max(120, Math.floor(window.innerHeight * 0.55));
    const h = Math.max(36, Math.min(maxH, dragStartH + (dragStartY - e.clientY)));
    composerCustomHeight = h;
    elChatInput.style.height = h + "px";
  });
  const endDrag = e => {
    if (elComposerResize.hasPointerCapture?.(e.pointerId)) {
      elComposerResize.releasePointerCapture(e.pointerId);
    }
    composerCard?.classList.remove("composer--resizing");
  };
  elComposerResize.addEventListener("pointerup", endDrag);
  elComposerResize.addEventListener("pointercancel", endDrag);
  elComposerResize.addEventListener("dblclick", () => {
    composerCustomHeight = null;
    autoResizeComposer();
  });
  elComposerResize.addEventListener("keydown", e => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    e.preventDefault();
    const maxH = Math.max(120, Math.floor(window.innerHeight * 0.55));
    const cur = elChatInput.getBoundingClientRect().height;
    const next = Math.max(36, Math.min(maxH, cur + (e.key === "ArrowUp" ? 20 : -20)));
    composerCustomHeight = next;
    elChatInput.style.height = next + "px";
  });
}

// ============================================================================
// Theme Toggle & Overflow Popover Menu
// ============================================================================
function toggleTheme() {
  const cur = document.documentElement.dataset.theme === "light" ? "light" : "dark";
  const next = cur === "light" ? "dark" : "light";
  if (elCfgTheme) {
    elCfgTheme.value = next;
    settings.update();
  }
  const previewCfg = loadedConfig ? structuredClone(loadedConfig) : {};
  previewCfg.ui = { ...(previewCfg.ui || {}), theme: next };
  applyAppearance(previewCfg);
}
elBtnThemeToggle?.addEventListener("click", toggleTheme);

function closeMoreMenu() {
  if (!elMoreMenu || elMoreMenu.hidden) return;
  elMoreMenu.hidden = true;
  elBtnMoreMenu?.setAttribute("aria-expanded", "false");
}
elBtnMoreMenu?.addEventListener("click", e => {
  e.stopPropagation();
  if (!elMoreMenu) return;
  const open = elMoreMenu.hidden;
  elMoreMenu.hidden = !open;
  elBtnMoreMenu.setAttribute("aria-expanded", String(open));
});
elMoreMenu?.addEventListener("click", e => {
  if (e.target.closest("button")) closeMoreMenu();
});
document.addEventListener("click", e => {
  if (elMoreMenu && !elMoreMenu.hidden && !elMoreMenu.contains(e.target) && e.target !== elBtnMoreMenu) {
    closeMoreMenu();
  }
});

// ============================================================================
// Quick Jump Palette (Ctrl+K / Cmd+K) with Strict Chinese IME Composition Guard
// ============================================================================
const paletteActions = [
  { label: "对话", hint: "主页面", run: () => switchTab("chat") },
  { label: "养成（好感度）", hint: "主页面", run: () => switchTab("growth") },
  { label: "记忆管理", hint: "主页面", run: () => switchTab("memory") },
  { label: "工具", hint: "已学技能与基础能力", run: () => switchTab("tools", {focusTab:true, toolQuery:""}) },
  { label: "任务与技能", hint: "主页面", run: () => switchTab("tasks") },
  { label: "插件管理", hint: "形象与工具连接器", run: () => openPluginSection() },
  { label: "MCP 服务", hint: "插件", run: () => openPluginSection("mcp-services") },
  { label: "设置", hint: "主页面", run: () => switchTab("wizard") },
  { label: "诊断", hint: "主页面", run: () => switchTab("doctor") },
  ...settings.sections.map(s => ({
    label: `设置 · ${s.index} ${s.title}`,
    hint: "分组",
    run: () => { switchTab("wizard"); settings.open(s.id); },
  })),
  {
    label: "模型请求仅发往本机",
    hint: "模型高级设置",
    run: () => { switchTab("wizard"); settings.openAdvanced("models", "cfg-route-local"); },
  },
  {
    label: "切换浅色 / 深色主题",
    hint: "外观",
    run: toggleTheme,
  },
];
let paletteSelectedIdx = 0;
let paletteFiltered = paletteActions;

function renderPalette() {
  if (!elPaletteList) return;
  const q = (elPaletteInput?.value || "").trim().toLowerCase();
  paletteFiltered = q
    ? paletteActions.filter(a => (a.label + " " + a.hint).toLowerCase().includes(q))
    : paletteActions;
  if (paletteSelectedIdx >= paletteFiltered.length) paletteSelectedIdx = 0;
  elPaletteList.replaceChildren();
  paletteFiltered.forEach((item, idx) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = `palette-item${idx === paletteSelectedIdx ? " palette-item--active" : ""}`;
    b.setAttribute("role", "option");
    b.setAttribute("aria-selected", String(idx === paletteSelectedIdx));
    const l = document.createElement("span");
    l.textContent = item.label;
    const r = document.createElement("span");
    r.className = "palette-item-hint";
    r.textContent = item.hint;
    b.append(l, r);
    b.addEventListener("click", () => {
      elPaletteDialog?.close();
      item.run();
    });
    elPaletteList.append(b);
  });
}

function openPalette() {
  if (!elPaletteDialog || !elPaletteInput) return;
  closeMoreMenu();
  elPaletteInput.value = "";
  paletteSelectedIdx = 0;
  renderPalette();
  if (!elPaletteDialog.open) elPaletteDialog.showModal();
  elPaletteInput.focus();
}

elBtnOpenPalette?.addEventListener("click", openPalette);
elPaletteInput?.addEventListener("compositionstart", () => {
  paletteImeComposing = true;
});
elPaletteInput?.addEventListener("compositionend", () => {
  paletteImeComposing = false;
  lastPaletteCompositionEndAt = performance.now();
});
elPaletteInput?.addEventListener("input", () => {
  paletteSelectedIdx = 0;
  renderPalette();
});
elPaletteInput?.addEventListener("keydown", e => {
  const isIme =
    e.isComposing ||
    paletteImeComposing ||
    globalImeComposing ||
    e.keyCode === 229 ||
    e.which === 229 ||
    e.key === "Process" ||
    performance.now() - lastPaletteCompositionEndAt < 50;
  if (e.key === "ArrowDown") {
    if (isIme) return;
    e.preventDefault();
    paletteSelectedIdx = Math.min(paletteFiltered.length - 1, paletteSelectedIdx + 1);
    renderPalette();
  } else if (e.key === "ArrowUp") {
    if (isIme) return;
    e.preventDefault();
    paletteSelectedIdx = Math.max(0, paletteSelectedIdx - 1);
    renderPalette();
  } else if (e.key === "Enter") {
    // STRICT IME guard: confirming Chinese candidates with Enter must NOT jump pages
    if (isIme) return;
    e.preventDefault();
    const chosen = paletteFiltered[paletteSelectedIdx];
    if (chosen) {
      elPaletteDialog?.close();
      chosen.run();
    }
  }
});
elPaletteDialog?.addEventListener("click", e => {
  if (e.target === elPaletteDialog) elPaletteDialog.close();
});
document.addEventListener("keydown", e => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k" && !e.shiftKey && !e.altKey) {
    e.preventDefault();
    if (elPaletteDialog?.open) elPaletteDialog.close();
    else openPalette();
  }
});

// Clean up in-memory tool bodies on unload
window.addEventListener("beforeunload", () => {
  turnSnapshots.clear();
  chatSession.clear();
  pendingSubmits = [];
  chatTools.clearAllTurnBodies();
  chatTools.destroy();
});

syncComposerNoteVisibility();
syncChatEmptyState();
autoResizeComposer();
void bootstrapPanel().then(() => {
  void modelRouter.refresh();
  void chatTools.refresh();
});
