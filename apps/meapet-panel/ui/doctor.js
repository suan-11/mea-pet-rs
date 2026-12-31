// The host report also contains paths, device names and diagnostics. Project only
// known states into fixed copy. Never render a host message or stringify a report.
const states = {
  ready: "就绪", configured: "已配置", disabled: "未启用", missing: "待配置",
  connecting: "连接中", failed: "暂不可用", unknown: "未检查",
  blocked: "受限", idle: "待接入", running: "运行中", shared: "复用连接",
};
const coreStates = ["ready", "configured", "disabled", "missing", "connecting", "failed", "unknown"];
const coreState = value => coreStates.includes(value) ? value : "unknown";
const needsAttention = state => ["failed", "missing", "blocked"].includes(state);
const row = (id, name, state, detail, target, action, field) =>
  ({id, name, state, label: states[state], detail, target, action, field});

function coreChecks(summary) {
  const chat = coreState(summary?.chat);
  const memory = coreState(summary?.memory);
  const chatDetail = {
    ready: "聊天服务已就绪。可以发一条消息试试。",
    configured: "已有聊天配置，尚未实际发送消息。",
    disabled: "聊天已关闭。需要时可在模型设置中开启。",
    missing: "还没有可用的聊天配置，请选择模型或接入服务。",
    connecting: "正在连接聊天服务，稍后可重新检查。",
    failed: "暂时无法使用聊天服务，请检查所选模型或连接。",
    unknown: "还不能判断聊天状态，请重新检查。",
  };
  const memoryDetail = {
    ready: "本地记忆库可用。",
    configured: "已配置本地记忆，还未确认读写状态。",
    disabled: "已关闭记忆，不会使用长期记忆补充回复。",
    missing: "还没有可用的本地记忆库。",
    connecting: "正在打开本地记忆库，稍后可重新检查。",
    failed: "本地记忆可能无法读取或保存，请稍后重新检查。",
    unknown: "还不能判断记忆状态，请重新检查。",
  };
  const canTry = chat === "configured" || chat === "ready";
  return [
    row("chat", "文字聊天", chat, chatDetail[chat], canTry ? "chat" : "models", canTry ? "去聊天" : "模型设置"),
    row("memory", "本地记忆", memory, memoryDetail[memory],
      memory === "ready" ? "memory" : "privacy", memory === "ready" ? "查看记忆" : "记忆设置", "cfg-mem-enabled"),
  ];
}

function speechState(probe) {
  switch (probe?.state) {
    case "configured": case "ready": return "configured";
    case "missing_library": case "missing_model": case "missing_endpoint":
    case "missing_api_key": case "missing_worker": case "missing_reference":
    case "missing_weights": case "invalid_config": return "missing";
    case "load_failed": case "init_failed": case "symbol_mismatch":
    case "synthesis_failed": return "failed";
    default: return "unknown";
  }
}

function speechCheck(report, playback) {
  const source = playback ? report.tts : report.voice;
  const check = (state, detail) => playback
    ? row("tts", "语音播报", state, detail, "audio", "播报设置", "cfg-tts-enabled")
    : row("voice", "语音输入", state, detail, "audio", "听写设置", "cfg-voice-enabled");
  if (source?.enabled === false) return check("disabled", playback ? "回复只显示文字。" : "仍可用键盘输入。");
  if (source?.enabled === true) {
    let state;
    if (playback) {
      const engine = source.active_engine;
      if (engine === "disabled") return check("missing", "尚未选择播报引擎，仍可阅读文字回复。");
      if (["no_output_device", "init_failed"].includes(report.audio?.status?.state)) {
        return check("failed", "音频输出不可用，请检查系统播放设备。");
      }
      // Ignore unused providers, even if their dependencies are missing.
      state = ["sherpa_onnx", "vits_onnx", "gpt_sovits", "mimo"].includes(engine)
        ? speechState(source[engine]) : "unknown";
      if (state === "configured" && report.audio?.status?.state === "ready") {
        return check(state, "检测到播放设备，尚未实际播报。");
      }
    } else {
      if (source.input_devices?.count === 0) return check("failed", "没有检测到麦克风，仍可用键盘输入。");
      state = speechState(source.asr);
      if (state === "configured" && source.mode === "hands_free") state = speechState(source.vad);
      if (state === "configured" && source.input_devices?.count > 0) {
        return check(state, "检测到麦克风，尚未实际录音。");
      }
    }
    if (needsAttention(state)) return check(state, playback
      ? "请检查所选播报引擎和语音资源，仍可阅读文字回复。"
      : "请检查语音识别配置，仍可用键盘输入。");
  }
  return check("unknown", "未能确认设备和语音配置。");
}

function optionalChecks(report) {
  const screen = report.vision?.state;
  const vision = (state, text) => row("vision", "屏幕识图", state, text, "privacy", "识图设置", "cfg-vision-enabled");
  const watcher = (state, text) => row("watcher", "主动观察", state, text, "privacy", "观察设置", "cfg-watcher-enabled");
  const messages = (state, text) => row("onebot", "消息接入", state, text, "messages", "接入设置", "cfg-onebot-enabled");
  const control = (state, text) => row("companion_mcp", "远程控制", state, text, "tools", "控制设置", "cfg-mcp-enabled");
  const rows = [speechCheck(report, true), speechCheck(report, false)];
  switch (screen) {
    case "disabled": rows.push(vision("disabled", "不读取屏幕，聊天发图单独设置。")); break;
    case "ready": rows.push(vision("configured", "已配置屏幕识图，本次没有截屏。")); break;
    case "blocked": rows.push(vision("blocked", "请检查识图和隐私设置。聊天发图单独设置。")); break;
    default: rows.push(vision("unknown", "未能确认屏幕识图状态。"));
  }
  if (report.watcher?.enabled === false) rows.push(watcher("disabled", "不会定时观察屏幕。"));
  else if (report.watcher?.enabled === true && screen === "ready") rows.push(watcher("configured", "已开启定时观察，未测试实际触发。"));
  else if (report.watcher?.enabled === true && ["blocked", "disabled"].includes(screen)) rows.push(watcher("blocked", "定时观察需要先启用可用的屏幕识图。"));
  else rows.push(watcher("unknown", "未能确认定时观察状态。"));
  switch (report.onebot?.state) {
    case "disabled": rows.push(messages("disabled", "不接收外部消息。")); break;
    case "idle": rows.push(messages("idle", "未选择消息通道，需要接收外部消息时再配置。")); break;
    case "running": rows.push(messages("running", "消息服务已启动，未测试消息收发。")); break;
    case "invalid_config": rows.push(messages("missing", "请检查消息通道设置，暂时无法转发消息。")); break;
    case "failed": rows.push(messages("failed", "消息服务启动失败，请检查连接设置。")); break;
    default: rows.push(messages("unknown", "未能确认消息接入状态。"));
  }
  switch (report.companion_mcp?.state) {
    case "disabled": rows.push(control("disabled", "不单独提供远程控制服务。")); break;
    case "skipped_for_agent_link": rows.push(control("shared", "通过现有的智能体通道控制，未单独测试连接。")); break;
    case "running": rows.push(control("running", "控制服务已启动，未测试外部连接。")); break;
    case "failed": rows.push(control("failed", "控制服务启动失败，请检查监听设置。")); break;
    default: rows.push(control("unknown", "未能确认远程控制状态。"));
  }
  return rows;
}

export function doctorView(report) {
  const core = coreChecks(report?.summary);
  const optional = optionalChecks(report || {});
  const [chat, memory] = core.map(item => item.state);
  const trouble = optional.filter(item => needsAttention(item.state)).map(item => item.name);
  let title, impact;
  if (needsAttention(chat)) {
    title = chat === "missing" ? "聊天还需要配置" : "聊天服务暂不可用";
    impact = memory === "ready" ? "仍可查看本地记忆、管理工具和插件。" : "仍可查看工具和插件，调整聊天设置后再试。";
  } else if (chat === "disabled") {
    title = "聊天已关闭";
    impact = "仍可查看工具和插件。需要聊天时再开启。";
  } else if (chat === "connecting") {
    title = "正在连接聊天服务";
    impact = "连接期间仍可查看工具和插件，稍后请重新检查。";
  } else if (chat === "unknown") {
    title = "暂时无法确认聊天状态";
    impact = "请重新检查，或打开模型设置查看当前配置。";
  } else if (needsAttention(memory)) {
    title = "记忆需要检查";
    impact = "已有聊天配置，可先尝试文字聊天。部分记忆可能无法保存。";
  } else {
    title = chat === "ready" ? "聊天服务已就绪" : "聊天已配置";
    impact = "本次检查没有发送消息。可选功能单独列出，按需设置即可。";
  }
  return {title, impact, core, optional, trouble};
}

function renderCheck(item, navigate) {
  const section = document.createElement("div");
  section.className = "doctor-row";
  section.dataset.doctorId = item.id;
  section.dataset.state = item.state;
  const info = document.createElement("div");
  const name = document.createElement("strong");
  name.textContent = item.name;
  const status = document.createElement("span");
  status.className = "doctor-label";
  status.textContent = item.label;
  const detail = document.createElement("p");
  detail.className = "helper-text";
  detail.textContent = item.detail;
  info.append(name, status, detail);
  const button = document.createElement("button");
  button.className = "btn-secondary btn-compact";
  button.type = "button";
  button.dataset.doctorTarget = item.target;
  button.textContent = item.action;
  button.addEventListener("click", () => navigate(item.target, item.field));
  section.append(info, button);
  return section;
}

let latest = 0;
export async function refreshDoctor(read, navigate) {
  const request = ++latest;
  const byId = id => document.getElementById(id);
  const button = byId("btn-run-doctor");
  const core = byId("doctor-core");
  const optional = byId("doctor-optional");
  const options = byId("doctor-options");
  const summary = (state, title, impact) => {
    byId("doctor-summary").dataset.state = state;
    byId("doctor-title").textContent = title;
    byId("doctor-impact").textContent = impact;
  };
  button.disabled = true;
  optional.hidden = true;
  core.replaceChildren();
  options.replaceChildren();
  summary("loading", "正在检查", "读取当前配置和运行状态，不发送测试消息。");
  try {
    const res = await read();
    if (request !== latest) return;
    if (!res?.payload || typeof res.payload !== "object" || Array.isArray(res.payload) || res.ok === false) {
      throw new Error();
    }
    const view = doctorView(res.payload);
    summary("checked", view.title, view.impact);
    core.replaceChildren(...view.core.map(item => renderCheck(item, navigate)));
    options.replaceChildren(...view.optional.map(item => renderCheck(item, navigate)));
    byId("doctor-optional-title").textContent = view.trouble.length
      ? "可选功能 · " + view.trouble.join("、") + "需检查" : "可选功能";
    optional.hidden = false;
    button.textContent = "重新检查";
  } catch {
    if (request !== latest) return;
    summary("unavailable", "暂时无法读取诊断", "请确认桌宠正在运行，然后重试。此次未能检查各项功能。");
    button.textContent = "重试";
  } finally {
    if (request === latest) button.disabled = false;
  }
}
