// One app-local consent for a host-pinned, one-shot skill handoff. Only the
// trusted panel can reach these actions. Never infer consent from model text.
export function handoffOptions(route, status) {
  if (route.handoff_blocked || status?.rules?.local_only || status?.local_only) {
    return { reason: "本轮或当前会话限制为仅本机，不能启动第三方程序。材料已保留。" };
  }
  if (!status) return { reason: "尚未读到模型状态。请刷新后重试。" };
  const choices = (status.handoff_models || []).filter(m => !route.handoff_model_id || m.id === route.handoff_model_id);

  if (!choices.length) {
    return { reason: route.handoff_model_id
      ? "本轮指定的模型无法生成技能。请核对本机模型、用途和至少 4096 的上下文。"
      : "缺少可用的本机模型。请在模型池打开 Strata 或 Ollama 和「技能生成」，上下文至少 4096。" };
  }
  return { choices };
}

function node(tag, cls, text) {
  const n = document.createElement(tag);
  n.className = cls;
  if (text != null) n.textContent = text;
  return n;
}

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const ready = c => c?.supports_local_handoff === true &&
  ((c.protocol === "claude_print" && c.state === "cli_ready") ||
   (c.protocol === "acp" && c.state === "session_ready"));

export async function handoffOnce(rev, {task, callBackend, status, taskTitle, isCurrent, progress, connectionError}) {
  const route = rev.data.route;
  const options = handoffOptions(route, status);
  if (!options.choices) throw Error(options.reason);
  const current = async () => {
    const snapshot = await task("chat_tool_state");
    if (!isCurrent() || !rev.review_id || snapshot.pending_review?.review_id !== rev.review_id) {
      throw Error("本轮审核已失效。请重新发起，不会自动重发。");
    }
    return snapshot.connection;
  };
  const matches = c => c?.adapter === route.adapter && c.sha256 === route.sha256;
  const requireSame = (c, jobId) => {
    if (!matches(c) || c.job_id !== jobId) throw Error("连接已变化，请重新核对。未派发任务。");
  };

  const dialog = node("dialog", "sheet");
  dialog.id = "ct-handoff-consent";
  dialog.setAttribute("aria-labelledby", "ct-consent-title");
  const body = node("div", "sheet-inner");
  const name = rev.proposalSnapshot.label || route.adapter;
  const title = node("h2", "sheet-title", "允许 " + name + " 完成本次任务？");
  title.id = "ct-consent-title";
  const model = node("select", "select-input");
  model.setAttribute("aria-label", "本次生成模型");
  for (const m of options.choices) {
    model.add(new Option(m.model, m.id));
  }
  if (options.choices.some(m => m.id === rev.modelId)) model.value = rev.modelId;
  const purpose = node("p", "ct-desc");
  const description = node("p", "ct-desc",
    "只发送固定规则和合成示例。你的材料留在本机验证，不发送聊天记录、文件或原文。自动收回结果并测试，安装另行决定。");
  const warning = node("p", "ct-desc",
    "本机模型最多调用 1 次。第三方程序使用临时配置，以当前用户权限运行，可能联网，第三方费用未知。");
  const detail = node("details", "ct-details");
  const files = node("pre", "ct-pre");
  detail.append(node("summary", "", "查看本次材料、发出内容和程序"), node("pre", "ct-locked-material", rev.input),
    node("pre", "ct-pre", typeof rev.data.prompt === "string" ? rev.data.prompt : JSON.stringify(rev.data.prompt, null, 2)), files);
  const info = node("p", "ct-desc", "正在核对本机模型和程序…");
  info.setAttribute("role", "status");
  const actions = node("div", "row");
  const allow = node("button", "btn-primary btn-compact", "允许这次");
  const retry = node("button", "btn-secondary btn-compact", "重新检查");
  const cancel = node("button", "btn-secondary btn-compact", "取消");
  allow.disabled = true;
  retry.hidden = true;
  cancel.autofocus = true;
  actions.append(allow, retry, cancel);
  body.append(title, node("p","ct-desc",taskTitle + " · 本机材料 " + rev.input.split("\n").length + " 行"),
    model, purpose, description, warning, detail, info, actions);
  dialog.append(body);
  document.body.append(dialog);
  let selected, verified, ownedJob, approved = false;
  let seq = 0;
  const closed = new Promise(resolve => dialog.addEventListener("close", resolve, {once:true}));
  cancel.onclick = () => dialog.close();
  allow.onclick = () => {
    if (!allow.disabled && verified && selected && isCurrent()) {
      approved = true;
      allow.disabled = true;
      dialog.close();
    }
  };

  async function check() {
    const turn = ++seq;
    const active = () => dialog.open && turn === seq;
    const m = options.choices.find(item => item.id === model.value);
    rev.modelId = m.id;
    verified = selected = null;
    allow.disabled = true;
    retry.hidden = true;
    info.textContent = "正在核对本机模型和程序…";
    purpose.textContent = "技能由本机模型生成。" +
      (m.allow_load ? "必要时会加载本机模型。" : "");
    try {
      const result = await callBackend("model_route", {request:{action:"check_handoff", model_id:m.id}});
      if (!active()) return;
      if (!result?.ok || !result.payload?.ready || result.payload.id !== m.id || result.payload.model !== m.model) {
        throw Error(result?.detail || "模型暂未就绪。请加载所选模型后重试。");
      }
      let c = await current();
      if (!active()) return;
      if (!matches(c) || !(ready(c) || ["checking", "confirm_cli_connection"].includes(c.state))) {
        if (["checking","confirm_cli_connection","running"].includes(c?.state)) {
          throw Error("另一项连接检查正在进行，请先完成或取消它。");
        }
        // File checks only. No vendor executable starts before the button click.
        c = await task("preview_cli_connection", {id:route.adapter, sha256:route.sha256});
        ownedJob = c.job_id;
        if (!active()) {
          if (!dialog.open) await task("cancel_cli_connection", {job_id:ownedJob});
          return;
        }
        rev.preflightJob = ownedJob;
      }
      const jobId = c.job_id;
      const deadline = Date.now() + 34000;
      while (c.state === "checking" && Date.now() < deadline) {
        await wait(180);
        if (!active()) return;
        c = await current();
        requireSame(c, jobId);
      }
      if (!active()) return;
      requireSame(c, jobId);
      if (!ready(c) && !(c.state === "confirm_cli_connection" && c.seal)) throw Error(connectionError(c.state));
      files.textContent = c.installation ? JSON.stringify(c.installation, null, 2) :
        name + " · " + (c.program_version || "临时会话已核对") + " · " + c.sha256;
      info.textContent = ready(c) ? "连接已核对。允许后派发一次。" :
        "允许后先检查程序版本或临时会话。通过后派发一次，失败即停止。";
      selected = m;
      verified = c;
      allow.disabled = false;
    } catch (e) {
      if (!active()) return;
      info.textContent = e.message || "检查失败。未派发任务。";
      retry.hidden = false;
    }
  }
  dialog.showModal();
  model.onchange = retry.onclick = check;
  void check();
  await closed;
  dialog.remove();
  if (!approved) {
    if (ownedJob) await task("cancel_cli_connection", {job_id:ownedJob}).catch(() => {});
    return null;
  }

  const jobId = verified.job_id;
  rev.preflightJob = jobId;
  let c = await current();
  requireSame(c, jobId);
  if (verified.state === "confirm_cli_connection") {
    if (c.state !== verified.state || c.seal !== verified.seal) throw Error("程序核对已失效，请重试。");
    progress("正在检查 " + name + " 的本机连接…");
    c = await task("confirm_cli_connection", {job_id:jobId, seal:verified.seal, approved:true});
    const deadline = Date.now() + 115000;
    while (c.state === "running" && Date.now() < deadline) {
      await wait(350);
      c = await current();
      requireSame(c, jobId);
    }
  }
  if (!ready(c)) throw Error(connectionError(c.state));
  progress("正在派发并等待自动回执…");
  return task("confirm_chat_handoff", {
    seal:rev.data.seal, connection_job_id:jobId, input:rev.input, approved:true,
    model_id:selected.id, model:selected.model, provider:selected.provider,
    allow_load:selected.allow_load === true,
  });
}
