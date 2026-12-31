// A preference cannot grant a provider permission or assert hardware support.
export const capabilities = Object.freeze({
  chat:"文字", vision:"视觉", hearing:"听力", tools:"工具调用", video:"视频理解",
});
const localUsages = {
  chat:["chat","memory"], vision:["vision"], tools:["tool_routing","skill_generation"],
};

export function capabilityOn(m, key, local) {
  if (m.disabled_capabilities?.includes(key)) return false;
  // The older trusted local presets stored switches directly in uses.
  return !local || !localUsages[key] || localUsages[key].some(u => m.uses.includes(u));
}

export function changeCapability(m, key, enabled, local) {
  const disabled = new Set(m.disabled_capabilities || []);
  if (enabled) disabled.delete(key);
  else disabled.add(key);
  m.disabled_capabilities = [...disabled];
  if (!local || !localUsages[key]) return;
  const all = localUsages[key];
  if (!enabled) m.uses = m.uses.filter(u => !all.includes(u));
  else m.uses = [...new Set([...m.uses,...(key === "chat" ? ["chat"] : all)])];
}

export function capabilityState(m, key, report) {
  const detected = report?.detection?.[key];
  const notConnected = key === "hearing" || key === "video";
  if (detected === "unsupported") return ["unsupported", "模型不支持"];
  if (notConnected) return ["unavailable", detected === "supported" ? "模型支持，通道未接入" : "通道未接入"];
  if (m.uses.includes("agent")) return ["unknown", key === "chat" ? "由 Agent 提供" : "由 Agent 决定"];
  if (key === "vision") return [detected || "unknown", ({
    supported:"模型支持", offline:"服务离线", unavailable:"未能核验", unknown:"模型未报告",
  })[detected] || "模型未报告"];
  if (key === "tools") return ["managed", "Mea 代选"];
  return ["text", "文字对话与已启用的整理"];
}

export function validOrder(ids, pool, complete = false) {
  const all = pool.map(m=>m.id);
  const live = new Set(all);
  const kept = new Set((Array.isArray(ids) ? ids : []).filter(id=>live.has(id)));
  if (complete) for (const id of all) kept.add(id);
  return [...kept];
}

export function modelKey(m) {
  return m && JSON.stringify([m.provider_id, m.protocol, m.api_base, m.model, m.key_env]);
}

export function probeRequest(m) {
  // Never send key names or secrets for metadata detection.
  const {model, api_base, protocol, context_mode, context_window} = m;
  return {model, api_base, protocol, context_mode, context_window, model_id:m.id};
}

export function contextText(report, m) {
  const limit = n => Number.isInteger(n) && n>0 ? n.toLocaleString("zh-CN") + " tokens" : "";
  const real = limit(report?.reported);
  const effective = limit(report?.effective);
  if (report?.manual || report?.source === "manual" || (!report && m.context_mode === "manual")) {
    return "上下文 · 保留原有上限 " + (limit(m.context_window) || effective) +
      (real ? " · 服务报告 " + real : " · 服务未报告") +
      (effective && report?.effective !== m.context_window ? " · 实际上限 " + effective : "");
  }
  if (report?.source === "runtime" || report?.source === "metadata") {
    return "上下文 · " + (effective || real || "未报告") +
      (report.source === "runtime" ? " · 运行时报告" : " · 模型元数据");
  }
  return "上下文 · " + (report?.detection?.vision === "offline" ? "服务离线" : "未报告") +
    " · 自动估算" + (effective ? " " + effective : "");
}
