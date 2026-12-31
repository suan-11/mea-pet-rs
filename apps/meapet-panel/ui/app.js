// MeaPet Phase 3 Panel frontend (vanilla ESM, zero bundler / zero node_modules).
// Strictly zero innerHTML/eval XSS sinks: builds DOM via createElement + textContent.

import { createProviderPicker } from "./provider-picker.js";

const tauriGlobal = window.__TAURI__ ?? null;
const invoke = tauriGlobal?.core?.invoke ?? null;
const listen = tauriGlobal?.event?.listen ?? null;

const MAX_ATTACHMENT_BYTES = 2 * 1024 * 1024; // 2 MiB raw cap (~2.7 MiB base64 inside 4 MiB IPC frame)
const MAX_ATTACHMENTS = 4;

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
const elChatForm = document.getElementById("chat-form");
const elChatInput = document.getElementById("chat-input");
const elChatMotion = document.getElementById("chat-motion-select");
const elAttachInput = document.getElementById("chat-attach-input");
const elAttachChips = document.getElementById("attachment-chips");
const elBtnSend = document.getElementById("btn-send");
const elBtnVoiceToggle = document.getElementById("btn-voice-toggle");
const elImeStatus = document.getElementById("ime-status-pill");
const elFeedback = document.getElementById("composer-feedback");
const elExprInput = document.getElementById("expr-input");
const elBubblePreview = document.getElementById("speech-bubble-preview");
const elBubbleText = document.getElementById("speech-bubble-text");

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
const providerPicker = createProviderPicker(callBackend);
const elCfgDirectMaxTokens = document.getElementById("cfg-direct-max-tokens");
const elCfgAgentKind = document.getElementById("cfg-agent-kind");
const elCfgAgentUrl = document.getElementById("cfg-agent-url");
const elCfgAgentToken = document.getElementById("cfg-agent-token");
const elCfgAgentSessionKey = document.getElementById("cfg-agent-session-key");
const elCfgMcpEnabled = document.getElementById("cfg-mcp-enabled");

// Display & Live2D tuner
const elCfgDisplaySize = document.getElementById("cfg-display-size");
const elCfgDisplaySizeVal = document.getElementById("cfg-display-size-val");
const elCfgDisplayFps = document.getElementById("cfg-display-fps");
const elCfgDisplayFpsVal = document.getElementById("cfg-display-fps-val");
const elCfgL2dScale = document.getElementById("cfg-live2d-scale");
const elCfgL2dScaleVal = document.getElementById("cfg-live2d-scale-val");
const elCfgL2dOx = document.getElementById("cfg-live2d-ox");
const elCfgL2dOxVal = document.getElementById("cfg-live2d-ox-val");
const elCfgL2dOy = document.getElementById("cfg-live2d-oy");
const elCfgL2dOyVal = document.getElementById("cfg-live2d-oy-val");
const elCfgReducedMotion = document.getElementById("cfg-reduced-motion");
const elCfgClickFeedback = document.getElementById("cfg-click-feedback-enabled");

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
const elCfgTtsEngine = document.getElementById("cfg-tts-engine");
const elCfgTtsLang = document.getElementById("cfg-tts-lang");
const elCfgTtsEnabled = document.getElementById("cfg-tts-enabled");
const elCfgTtsVol = document.getElementById("cfg-tts-volume");
const elCfgTtsVolVal = document.getElementById("cfg-tts-volume-val");
const elCfgTtsOnnxDir = document.getElementById("cfg-tts-onnx-dir");
const elCfgTtsGsvPython = document.getElementById("cfg-tts-gsv-python");
const elCfgTtsGsvScript = document.getElementById("cfg-tts-gsv-script");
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
const elObRevPort = document.getElementById("cfg-ob-rev-port");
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
const elDoctorPre = document.getElementById("doctor-json-output");

// Runtime state
let standbyEnabled = false;
let voiceState = "idle";
let isSending = false;
let loadedConfig = null;
let pendingAttachments = []; // [{ file_name, media_type, base64_data, size }]
let imeComposing = false;
let lastCompositionEndAt = 0;

function formatClock(date = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function setFeedback(msg, isError = true) {
  elFeedback.textContent = msg || "";
  elFeedback.style.color = isError ? "var(--danger)" : "var(--success)";
}

function setConnectionBadge(connected, text) {
  elStatusBadge.classList.remove(
    "status-pill--connected",
    "status-pill--error",
    "status-pill--pending"
  );
  if (connected === true) elStatusBadge.classList.add("status-pill--connected");
  else if (connected === false) elStatusBadge.classList.add("status-pill--error");
  else elStatusBadge.classList.add("status-pill--pending");
  elStatusText.textContent = text;
}

function setVoiceBadge(state, detail) {
  voiceState = state || "idle";
  elVoiceBadge.classList.remove("status-pill--connected", "status-pill--pending", "status-pill--error");
  if (voiceState === "listening") {
    elVoiceBadge.classList.add("status-pill--pending");
    elVoiceBadge.textContent = "收音中…";
    elBtnVoiceToggle.textContent = "停止语音";
  } else if (voiceState === "processing") {
    elVoiceBadge.classList.add("status-pill--connected");
    elVoiceBadge.textContent = "语音转写中…";
    elBtnVoiceToggle.textContent = "停止语音";
  } else if (voiceState === "error") {
    elVoiceBadge.classList.add("status-pill--error");
    elVoiceBadge.textContent = "语音异常";
    elBtnVoiceToggle.textContent = "语音输入";
  } else {
    elVoiceBadge.textContent = "语音待命";
    elBtnVoiceToggle.textContent = "语音输入";
  }
  if (detail) elVoiceBadge.title = detail;
}

function setImeBadge(mode, text) {
  elImeStatus.classList.remove("ime-pill--idle", "ime-pill--composing", "ime-pill--committed");
  elImeStatus.classList.add(`ime-pill--${mode}`);
  elImeStatus.textContent = text;
}

function updateAffectionBadge(affection, tier) {
  if (affection !== undefined && tier) {
    elAffectionBadge.textContent = `好感 ${affection} · ${tier}`;
  }
}

function applyPetSnapshot(snapshot) {
  if (!snapshot) return;
  elRenderMode.textContent = snapshot.render_mode || "--";
  const [x, y] = snapshot.window_pos || [0, 0];
  const [w, h] = snapshot.window_size || [0, 0];
  elGeometry.textContent = `位置 (${x}, ${y}) · 尺寸 ${w}×${h}`;

  standbyEnabled = Boolean(snapshot.standby_click_through);
  elStandbyText.textContent = standbyEnabled ? "开启（穿透）" : "关闭（可交互）";
  elBtnStandby.setAttribute("aria-pressed", String(standbyEnabled));

  elLastAction.textContent = `最近动作：${snapshot.last_motion || "--"} · 最近表情：${snapshot.last_expression || "--"}`;
  elChatCount.textContent = `累计回传 ${Number(snapshot.chat_count ?? 0)} 条 · 支持流式分段、语音闭环与多模态附件`;
  if (snapshot.voice_state) setVoiceBadge(snapshot.voice_state);
}

function applyConnectionInfo(info) {
  if (!info) return;
  elEndpointLabel.textContent = `端点：${info.endpoint} (${info.address})`;
  if (!elEndpointInput.value) elEndpointInput.value = info.endpoint || "";
  if (info.connected) {
    setConnectionBadge(true, `IPC 已连接 · ${info.endpoint}`);
    setFeedback("");
  } else {
    setConnectionBadge(false, "IPC 未连接");
    if (info.last_error) setFeedback(info.last_error, true);
  }
  if (info.snapshot) applyPetSnapshot(info.snapshot);
}

function appendTimelineCard({ kind = "turn", title, meta, body, ack }) {
  const card = document.createElement("article");
  card.className = `turn-card${kind !== "turn" ? ` turn-card--${kind}` : ""}`;

  const header = document.createElement("div");
  header.className = "turn-meta";
  const titleSpan = document.createElement("span");
  titleSpan.textContent = title;
  const metaSpan = document.createElement("span");
  metaSpan.className = "mono";
  metaSpan.textContent = meta || formatClock();
  header.append(titleSpan, metaSpan);
  card.appendChild(header);

  const bodyP = document.createElement("p");
  bodyP.className = "turn-body";
  bodyP.textContent = body;
  card.appendChild(bodyP);

  if (ack) {
    const ackP = document.createElement("p");
    ackP.className = "turn-ack";
    ackP.textContent = ack;
    card.appendChild(ackP);
  }

  elTimeline.appendChild(card);
  elTimeline.scrollTop = elTimeline.scrollHeight;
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
function renderAttachmentChips() {
  elAttachChips.replaceChildren();
  elAttachChips.hidden = pendingAttachments.length === 0;
  for (let i = 0; i < pendingAttachments.length; i++) {
    const att = pendingAttachments[i];
    const chip = document.createElement("span");
    chip.className = "attach-chip";
    const label = document.createElement("span");
    const kb = Math.max(1, Math.round((att.size || 0) / 1024));
    label.textContent = `${att.file_name} (${kb} KiB)`;
    const rmBtn = document.createElement("button");
    rmBtn.type = "button";
    rmBtn.className = "attach-chip-rm";
    rmBtn.setAttribute("aria-label", `移除 ${att.file_name}`);
    rmBtn.textContent = "×";
    rmBtn.addEventListener("click", () => {
      pendingAttachments.splice(i, 1);
      renderAttachmentChips();
    });
    chip.append(label, rmBtn);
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

async function addFilesAsAttachments(fileList) {
  let totalBytes = pendingAttachments.reduce((acc, a) => acc + (a.size || 0), 0);
  for (const file of fileList) {
    if (pendingAttachments.length >= MAX_ATTACHMENTS) {
      setFeedback(`单次最多附带 ${MAX_ATTACHMENTS} 个文件。`, true);
      break;
    }
    if (totalBytes + file.size > MAX_ATTACHMENT_BYTES) {
      setFeedback(`附件总大小不能超过 2 MiB（跳过 ${file.name}）。`, true);
      continue;
    }
    try {
      const base64_data = await readFileAsBase64(file);
      pendingAttachments.push({
        file_name: file.name || "pasted_image.png",
        media_type: file.type || "application/octet-stream",
        base64_data,
        size: file.size,
      });
      totalBytes += file.size;
    } catch (err) {
      setFeedback(String(err), true);
    }
  }
  renderAttachmentChips();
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
// Tab Switching
// ============================================================================
document.querySelectorAll(".tab-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    const target = btn.getAttribute("data-tab");
    document.querySelectorAll(".tab-btn").forEach((b) => {
      const active = b === btn;
      b.classList.toggle("tab-btn--active", active);
      b.setAttribute("aria-selected", String(active));
    });
    document.querySelectorAll(".tab-pane").forEach((pane) => {
      pane.hidden = pane.id !== `tab-${target}`;
    });
    if (target === "memory") void loadMemories();
    if (target === "wizard") {
      void loadProviderPresets();
      void loadConfigIntoWizard();
    }
    if (target === "doctor") void loadDoctorReport();
  });
});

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
      await loadTimeline();
    }
  } catch (err) {
    setConnectionBadge(false, "连接失败");
    setFeedback(String(err), true);
  }
}

async function runSinglePing(silent = false) {
  try {
    const metric = await callBackend("ipc_ping");
    updateLatencyMeter(metric.rtt_ms, `单次 Ping #${metric.id} · 达标 (<10ms)`);
    setConnectionBadge(true, `IPC 已连接 · ${metric.rtt_ms.toFixed(2)}ms`);
    if (!silent) elBenchSummary.textContent = `最近单次 Ping: ${metric.rtt_ms.toFixed(3)} ms`;
  } catch (err) {
    setConnectionBadge(false, "Ping 失败");
    setFeedback(String(err), true);
  }
}

async function runPingBenchmark(count = 20) {
  const btn = document.getElementById("btn-ping-bench");
  btn.disabled = true;
  elBenchSummary.textContent = `正在执行 ${count} 次 IPC 往返压测…`;
  try {
    const res = await callBackend("ipc_ping_benchmark", { count });
    updateLatencyMeter(
      res.p50_ms,
      `p50 ${res.p50_ms.toFixed(3)} · p95 ${res.p95_ms.toFixed(3)} · max ${res.max_ms.toFixed(3)} ms`
    );
    const verdict = res.max_ms < 10.0 ? "PASS (<10ms)" : "WARN (>=10ms)";
    elBenchSummary.textContent = `${res.count}× Ping 完成：min ${res.min_ms.toFixed(3)} / p50 ${res.p50_ms.toFixed(3)} / p95 ${res.p95_ms.toFixed(3)} / max ${res.max_ms.toFixed(3)} ms [${verdict}]`;
  } catch (err) {
    elBenchSummary.textContent = `压测失败：${err}`;
    setFeedback(String(err), true);
  } finally {
    btn.disabled = false;
  }
}

async function loadTimeline() {
  try {
    const res = await callBackend("get_timeline", { limit: 20 });
    const p = res.payload || {};
    updateAffectionBadge(p.affection, p.affection_tier);
    if (p.conversation_key) {
      const k = p.conversation_key;
      elTimelineScope.textContent = `作用域：${k.mode} / ${k.profile_id} / ${k.session_id}`;
    }
    const turns = p.turns || [];
    if (turns.length > 0) {
      elTimeline.replaceChildren();
      for (const turn of turns) {
        const replyText = (turn.segments || []).map((s) => s.display_text).join("\n") || turn.error_text || "";
        const attNames = (turn.file_attachments || []).map((a) => a.file_name);
        const attSuffix = attNames.length ? ` [附件: ${attNames.join(", ")}]` : "";
        appendTimelineCard({
          kind: turn.status === "error" ? "error" : "turn",
          title: `我 → Mea (${turn.status})${attSuffix}`,
          meta: turn.turn_id,
          body: turn.user_text,
          ack: replyText ? `Mea：${replyText}` : undefined,
        });
      }
    }
  } catch (_) {}
}

async function submitChatMessage() {
  if (isSending) return;
  const text = elChatInput.value.trim();
  if (!text && pendingAttachments.length === 0) {
    setFeedback("请输入中文或英文内容，或附带图片/文件后再发送。", true);
    elChatInput.focus();
    return;
  }

  const motion = elChatMotion.value || null;
  const attachmentsPayload = pendingAttachments.map((a) => ({
    file_name: a.file_name,
    media_type: a.media_type,
    base64_data: a.base64_data,
  }));

  isSending = true;
  elBtnSend.disabled = true;
  setFeedback("");

  try {
    const ack = await callBackend("send_chat", {
      text,
      motion,
      attachments: attachmentsPayload.length ? attachmentsPayload : null,
    });
    applyPetSnapshot(ack.state);
    updateLatencyMeter(ack.rtt_ms, `对话回传 ${ack.rtt_ms.toFixed(3)} ms`);
    const attLabel = attachmentsPayload.length
      ? `（含 ${attachmentsPayload.length} 个附件）`
      : "";
    appendTimelineCard({
      kind: "turn",
      title: motion ? `我 → Mea（动作 ${motion}）${attLabel}` : `我 → Mea${attLabel}`,
      meta: `${formatClock()} · ${ack.rtt_ms.toFixed(2)}ms`,
      body: text || "(仅附带文件)",
      ack: `状态：${ack.detail}`,
    });
    elChatInput.value = "";
    pendingAttachments = [];
    renderAttachmentChips();
    setFeedback(`已提交（${ack.rtt_ms.toFixed(2)} ms）`, false);
    elChatInput.focus();
  } catch (err) {
    setFeedback(String(err), true);
    appendTimelineCard({ kind: "error", title: "发送失败", meta: formatClock(), body: text, ack: String(err) });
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
    updateAffectionBadge(diag.affection, diag.affection_tier);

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
    updateAffectionBadge(p.affection, p.affection_tier);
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
  if (providerPicker.hasPresets()) return;
  try {
    const res = await callBackend("list_provider_presets");
    const p = res.payload || {};
    providerPicker.setPresets(p.presets || []);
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

async function loadConfigIntoWizard() {
  elCfgFeedback.textContent = "正在读取 ConfigV2…";
  try {
    const res = await callBackend("get_config");
    const cfg = res.payload || {};
    loadedConfig = cfg;

    // 1. Backend
    elCfgMode.value = cfg.llm?.mode || "direct";
    providerPicker.load(cfg.llm?.direct || {});
    elCfgDirectMaxTokens.value = String(cfg.llm?.direct?.max_tokens ?? 2048);
    elCfgAgentKind.value = cfg.llm?.agent?.kind || "agent_link";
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
    const l2dScale = Number(cfg.live2d?.scale ?? 1.0);
    const l2dPct = Math.round(Math.max(0.3, Math.min(2.5, l2dScale)) * 100);
    elCfgL2dScale.value = String(l2dPct);
    elCfgL2dScaleVal.textContent = `${(l2dPct / 100).toFixed(2)}×`;
    const ox = Number(cfg.live2d?.offset_x ?? 0);
    const oy = Number(cfg.live2d?.offset_y ?? 0);
    elCfgL2dOx.value = String(Math.round(ox * 100));
    elCfgL2dOxVal.textContent = ox.toFixed(2);
    elCfgL2dOy.value = String(Math.round(oy * 100));
    elCfgL2dOyVal.textContent = oy.toFixed(2);
    elCfgReducedMotion.checked = Boolean(cfg.display?.reduced_motion);
    elCfgClickFeedback.checked = cfg.click_feedback?.enabled !== false;

    // 3. Voice & ASR
    elCfgVoiceEnabled.checked = Boolean(cfg.voice_input?.enabled);
    elCfgVoiceAutoSend.checked = Boolean(cfg.voice_input?.auto_send);
    elCfgVoiceWakeEnabled.checked = Boolean(cfg.voice_input?.wake_word?.enabled);
    elCfgVoiceMode.value = cfg.voice_input?.mode || "toggle";
    elCfgVoicePtt.value = cfg.voice_input?.ptt_hotkey || "";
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
    elCfgTtsLang.value = cfg.tts?.voice_lang || "zh-CN";
    elCfgTtsEnabled.checked = Boolean(cfg.tts?.enabled);
    const vol = Number(cfg.audio?.tts_volume_percent ?? 60);
    elCfgTtsVol.value = String(vol);
    elCfgTtsVolVal.textContent = `${vol}%`;
    elCfgTtsOnnxDir.value = cfg.tts?.onnx_model_dir || "";
    elCfgTtsGsvPython.value = cfg.tts?.gsv_python || "";
    elCfgTtsGsvScript.value = cfg.tts?.gsv_script || "";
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
    elObRevPort.value = String(cfg.onebot?.reverse_ws?.port ?? 14321);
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
    syncOneBotDisclosures();

    elCfgFeedback.textContent = `已加载 ConfigV2 (schema_version=${cfg.schema_version ?? 2})`;
  } catch (err) {
    elCfgFeedback.textContent = `读取配置失败：${err}`;
  }
}

async function saveConfigFromWizard(event) {
  event.preventDefault();
  if (!loadedConfig) await loadConfigIntoWizard();
  const next = structuredClone(loadedConfig || { schema_version: 2 });

  next.llm = next.llm || {};
  next.llm.mode = elCfgMode.value;
  next.llm.direct = { ...next.llm.direct, ...providerPicker.read() };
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
  next.live2d = next.live2d || {};
  next.live2d.scale = Number(elCfgL2dScale.value) / 100.0;
  next.live2d.offset_x = Number(elCfgL2dOx.value) / 100.0;
  next.live2d.offset_y = Number(elCfgL2dOy.value) / 100.0;
  next.click_feedback = next.click_feedback || {};
  next.click_feedback.enabled = elCfgClickFeedback.checked;

  next.voice_input = next.voice_input || {};
  next.voice_input.enabled = elCfgVoiceEnabled.checked;
  next.voice_input.auto_send = elCfgVoiceAutoSend.checked;
  next.voice_input.mode = elCfgVoiceMode.value || "toggle";
  next.voice_input.ptt_hotkey = elCfgVoicePtt.value.trim();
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

  next.tts = next.tts || {};
  next.tts.engine = elCfgTtsEngine.value;
  next.tts.voice_lang = elCfgTtsLang.value || "zh-CN";
  next.tts.enabled = elCfgTtsEnabled.checked;
  next.tts.onnx_model_dir = elCfgTtsOnnxDir.value.trim();
  next.tts.gsv_python = elCfgTtsGsvPython.value.trim();
  next.tts.gsv_script = elCfgTtsGsvScript.value.trim();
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
  next.onebot.reverse_ws.port = Number(elObRevPort.value) || 14321;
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

  elCfgFeedback.textContent = "正在保存并热重载后端…";
  try {
    const res = await callBackend("save_config", { configJson: JSON.stringify(next) });
    loadedConfig = res.payload || next;
    providerPicker.saved(next.llm.direct, loadedConfig.llm.direct);
    elCfgFeedback.textContent = res.detail || "配置已保存并热重载。";
  } catch (err) {
    elCfgFeedback.textContent = `保存失败：${err}`;
  }
}

async function pushLiveDisplayTuning() {
  const sizeFactor = Number(elCfgDisplaySize.value) / 100.0;
  const live2dScale = Number(elCfgL2dScale.value) / 100.0;
  const live2dOffsetX = Number(elCfgL2dOx.value) / 100.0;
  const live2dOffsetY = Number(elCfgL2dOy.value) / 100.0;
  const fps = Number(elCfgDisplayFps.value);
  const reducedMotion = elCfgReducedMotion.checked;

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
  elDoctorPre.textContent = "正在运行全链路诊断…";
  try {
    const res = await callBackend("run_doctor");
    elDoctorPre.textContent = JSON.stringify(res.payload, null, 2);
  } catch (err) {
    elDoctorPre.textContent = `诊断失败：${err}`;
  }
}

// ============================================================================
// Live RuntimeEvent Handler
// ============================================================================
function handleRuntimeEvent(msg) {
  const ev = msg?.payload;
  if (!ev || !ev.kind) return;
  switch (ev.kind) {
    case "bubble_update":
      elBubbleText.textContent = ev.text || "";
      break;
    case "bubble_finalize":
      elBubblePreview.setAttribute("data-mood", ev.segment?.mood || "neutral");
      elBubbleText.textContent = ev.segment?.display_text || "";
      appendTimelineCard({
        kind: "event",
        title: `Mea（${ev.segment?.mood || "neutral"} · ${ev.has_audio ? "语音+气泡" : "纯文本"}）`,
        meta: `${formatClock()} · ${ev.duration_ms}ms`,
        body: ev.segment?.display_text || "",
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
      });
      break;
    case "affection_changed":
      updateAffectionBadge(ev.affection, ev.tier);
      if (ev.milestone_line) {
        appendTimelineCard({
          kind: "event",
          title: `好感度升级：${ev.tier}`,
          meta: formatClock(),
          body: ev.milestone_line,
        });
      }
      break;
    case "turn_failed":
      setFeedback(ev.safe_message || "回复失败", true);
      appendTimelineCard({
        kind: "error",
        title: `回复失败 (${ev.category})`,
        meta: formatClock(),
        body: ev.safe_message || "未知错误",
      });
      break;
    case "turn_cancelled":
      setFeedback("已取消当前回合", false);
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

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && elFeedback.textContent) setFeedback("");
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
  try {
    await callBackend("cancel_turn");
    setFeedback("已发送取消请求", false);
  } catch (err) {
    setFeedback(String(err), true);
  }
});
document.getElementById("btn-clear-log").addEventListener("click", () => {
  elTimeline.replaceChildren();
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
elCfgForm.addEventListener("submit", (e) => void saveConfigFromWizard(e));
document.getElementById("btn-cfg-reload").addEventListener("click", () => void loadConfigIntoWizard());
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
  } catch (err) {
    setFeedback(String(err), true);
  }
});
document.querySelectorAll("[data-motion-group]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const group = btn.getAttribute("data-motion-group");
    const index = Number(btn.getAttribute("data-motion-index") ?? "0");
    try {
      const ack = await callBackend("trigger_motion", { group, index });
      applyPetSnapshot(ack.state);
    } catch (err) {
      setFeedback(String(err), true);
    }
  });
});
document.getElementById("btn-set-expr").addEventListener("click", async () => {
  const name = elExprInput.value.trim();
  if (!name) return;
  try {
    const ack = await callBackend("set_expression", { name });
    applyPetSnapshot(ack.state);
  } catch (err) {
    setFeedback(String(err), true);
  }
});

async function bootstrapPanel() {
  if (listen) {
    await listen("meapet://ipc-status", (event) => {
      applyConnectionInfo(event.payload);
      if (event.payload?.connected) {
        void runSinglePing(true);
        void loadTimeline();
      }
    });
    await listen("meapet://show-panel", (event) => {
      const reason = event.payload?.reason || "pet_double_click";
      appendTimelineCard({
        kind: "event",
        title: "收到桌宠唤起信号 (ShowPanel)",
        meta: formatClock(),
        body: `来源：${reason} — 已恢复并聚焦面板输入框。`,
      });
      elChatInput.focus();
    });
    await listen("meapet://runtime-event", (event) => {
      handleRuntimeEvent(event.payload);
    });
  }

  if (invoke) {
    try {
      const info = await callBackend("get_connection_info");
      applyConnectionInfo(info);
      if (info.connected) {
        await runSinglePing(true);
        await loadTimeline();
      }
    } catch (err) {
      setConnectionBadge(false, "初始化失败");
      setFeedback(String(err), true);
    }
  } else {
    setConnectionBadge(false, "离线静态预览");
  }
  elChatInput.focus();
}

void bootstrapPanel();
