import {handoffOnce, handoffOptions} from "./chat-handoff.js";

// Real chat_tool_state integration & CLI connector permission center.
// Strictly follows docs/chat-tools.zh-CN.md:
// - Zero innerHTML; all external/untrusted content rendered via textContent only.
// - Never infers permissions from chat text, titles, or model output.
// - Holds per-turn editable material & active reviews strictly in panel memory.
// - Preview locks material as read-only; "返回修改" drops the old review first.
// - Active reviews survive tab switches via chat_tool_state.pending_review.
// - Fast job completions always re-fetch status when state/stage changes.
// - Manual / unknown-billing tools never display "dispatched" or fake progress.

const PURPOSE_LABELS = {
  diagnose: "报错诊断",
  review: "代码审阅",
  plan: "方案规划",
  explain: "文本解释",
  ask: "通用问答",
};

const BILLING_LABELS = {
  local: "本地推理",
  isolated: "宿主隔离执行（零网络）",
  unknown: "计费未知（请自行确认）",
  free: "免费",
  free_quota: "有限免费额度",
  subscription: "订阅内",
  pay_as_you_go: "按量计费",
};

const KIND_TITLES = {
  access: "工具权限申请",
  choose: "选择本次工具",
  reuse: "复用本地能力",
  generate: "本机生成新技能",
  skill: "通过工具生成技能",
  consult: "只读咨询交接",
  author: "技能工作流审核",
  cli_handoff: "本机模型交接审核",
};

const CONNECTION_STAGE_LABELS = {
  verify_files: "正在核对本机程序与入口摘要…",
  review: "本机入口已核对，等待单独确认连接检查",
  recheck: "正在二次核对本机程序…",
  initialize: "正在执行临时 ACP initialize 握手…",
  "session/new": "正在尝试创建临时测试会话 (session/new)…",
};

const CONNECTION_TERMINAL_LABELS = {
  cli_ready: "已核对本机程序版本，未验证账号、计费或任务回复。",
  session_ready: "临时测试会话可建立（已断开，未验证登录、计费和任务回复）",
  authentication_required: "连接需要认证：请先在外部工具中完成登录（不要在此粘贴密钥）",
  cancelled: "连接检查已取消",
  expired: "连接确认已过期，如需使用请重新发起",
  timeout: "连接检查超时，未发送任务",
  permission_denied: "权限不足，无法启动或访问本机程序",
  invalid_protocol: "协议响应无效，未建立会话",
  closed: "连接意外关闭，未发送任务",
  unsupported_method: "当前版本不支持所需 ACP 方法",
  provider_error: "第三方程序返回错误，未发送任务",
  rpc_error: "ACP 通信错误，未发送任务",
  installation_changed: "本机程序或入口文件已变更，请重新核对",
  launch_failed: "无法启动连接检查，未发送任务",
};

function el(tag, cls = "", text = null) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== null && text !== undefined) node.textContent = String(text);
  return node;
}

function btn(text, cls, onClick) {
  const b = el("button", cls, text);
  b.type = "button";
  b.addEventListener("click", onClick);
  return b;
}

function kvRow(grid, k, v) {
  if (v === undefined || v === null || v === "") return;
  const valText = String(v);
  const valEl = el("span", "ct-v", valText);
  if (valText.length > 28) valEl.title = valText;
  grid.append(el("span", "ct-k", k), valEl);
}

function prettyJson(v) {
  if (typeof v === "string") return v;
  try {
    return JSON.stringify(v, null, 2);
  } catch {
    return String(v);
  }
}

function formatBilling(obj) {
  if (!obj) return "计费未知（请自行确认）";
  if (obj.billing && BILLING_LABELS[obj.billing]) {
    if (obj.cost === 0 && obj.billing !== "unknown") {
      return `${BILLING_LABELS[obj.billing]} · ¥0`;
    }
    return BILLING_LABELS[obj.billing];
  }
  if (obj.cost === 0) return "¥0（本机）";
  if (obj.cost === null || obj.cost === undefined) return "计费未知（请自行确认）";
  return String(obj.cost);
}

function formatExpires(ms) {
  const sec = Math.max(0, Math.round(Number(ms || 0) / 1000));
  if (sec >= 60) return `约 ${Math.floor(sec / 60)} 分 ${sec % 60} 秒后过期`;
  return `约 ${sec} 秒后过期`;
}

function needsStatusFetch(pointer, cached) {
  if (!pointer?.job_id) return false;
  if (!cached) return true;
  if (cached.state !== pointer.state) return true;
  if (pointer.stage && cached.stage !== pointer.stage) return true;
  if (pointer.state === "running") return true;
  if (pointer.state === "completed" && cached.output === undefined) return true;
  if (pointer.state === "review" && !cached.seal) return true;
  return false;
}

function parseHandoffInput(raw, inputFormat) {
  if (inputFormat === "body_text") return String(raw ?? "");
  const trimmed = String(raw ?? "").trim();
  if (!trimmed) throw new Error("请先提供本次输入内容。");
  // Strictly parse typed JSON/number without silently coercing invalid strings
  if (/^-?(?:0|[1-9]\d*)$/.test(trimmed)) {
    const n = Number(trimmed);
    if (!Number.isSafeInteger(n)) throw new Error("整数超出安全范围。");
    return n;
  }
  if (trimmed.startsWith("{") || trimmed.startsWith("[") || trimmed.startsWith("\"")) {
    return JSON.parse(trimmed);
  }
  return trimmed;
}

export function createChatTools({
  callBackend,
  openSkill,
  openPlugin,
  openChat,
  openModels,
  onCatalogChange,
  notify,
  onStateChange,
  onSkillAnswer,
  getModelStatus,
  ensureModelStatus,
  onSuggestComposerText,
}) {
  const host = document.getElementById("chat-tools-host");
  const cliContainer = document.getElementById("cli-settings");
  const candidatesHost = document.getElementById("plugin-candidates");
  const autoContainer = document.getElementById("cli-automation-panel");
  const auditContainer = document.getElementById("cli-audit-panel");

  // Strictly in-memory per-turn body store (never written to storage/config/timeline)
  const turnBodies = new Map();
  const turnInstructions = new Map();
  let modelSetupDraft = null;

  let state = {
    access: {},
    automatic: [],
    notice: null,
    proposal: null,
    pending_review: null,
    skill_job: null,
    consultation: null,
    connection: null,
  };

  // Single source of truth for an active preview/review:
  // { kind, review_id, token, turn_id, data, input, expiresAt, proposalSnapshot, modelId }
  let activePreview = null;
  const folded = new Set();
  const dismissed = new Map();
  let answeredJob = null;
  let usedConnection = null;
  let shelfFolded = false;
  let jobDetails = new Map(); // job_id -> latest status payload
  let pollTimer = null;
  let busy = false;
  let refreshSeq = 0;
  let cliInspectResults = new Map();
  let cliPlugins = [];
  let cliDescriptions = new Map();
  let catalog = null, catalogSeq = 0, registryReady = false, accessReady = false;
  let pendingAutoPreview = null;

  async function task(action, fields = {}) {
    const res = await callBackend("skill_task", { request: { action, ...fields } });
    if (!res || res.ok === false) throw new Error(res?.detail || `操作 ${action} 失败`);
    return res.payload;
  }

  async function managePlugin(action, pluginId = "", pkg = "") {
    const res = await callBackend("manage_plugin", { action, pluginId, package: pkg });
    if (!res || res.ok === false) throw new Error(res?.detail || `插件操作 ${action} 失败`);
    return res.payload;
  }

  function showErr(err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (notify) notify(msg, true);
  }

  function showOk(msg) {
    if (notify) notify(msg, false);
  }

  function stageTurnBody(turnId, body, prefix, suffix = "") {
    if (!turnId || typeof body !== "string") return;
    turnBodies.set(String(turnId), body);
    if (typeof prefix === "string") turnInstructions.set(String(turnId), {prefix, suffix});
  }

  function restoreRequest(id, body, fallback = "") {
    const {prefix, suffix} = turnInstructions.get(id) || {prefix:fallback, suffix:""};
    return prefix + body + suffix;
  }

  function getTurnBody(turnId) {
    if (!turnId) return "";
    return turnBodies.get(String(turnId)) ?? "";
  }

  function clearTurnBody(turnId) {
    if (!turnId) return;
    turnBodies.delete(String(turnId));
    turnInstructions.delete(String(turnId));
    if (modelSetupDraft?.turn === turnId) modelSetupDraft = null;
  }

  function clearAllTurnBodies() {
    turnBodies.clear();
    turnInstructions.clear();
    modelSetupDraft = null;
    document.getElementById("ct-handoff-consent")?.close();
    activePreview = null;
    jobDetails.clear();
    folded.clear();
    dismissed.clear();
    shelfFolded = false;
  }

  function clearActivePreview({ dropTurnBody = false } = {}) {
    if (dropTurnBody && activePreview?.turn_id) {
      clearTurnBody(activePreview.turn_id);
    }
    activePreview = null;
  }

  function schedulePollIfActive() {
    if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
    const jobPointers = [state.skill_job, state.consultation].filter(j => j && j.job_id);
    const hasRunningJob = jobPointers.some(j => {
      const cached = jobDetails.get(j.job_id);
      return j.state === "running" || cached?.state === "running";
    });
    const hasRunningConn =
      state.connection && (state.connection.state === "checking" || state.connection.state === "running");

    if (hasRunningJob || hasRunningConn) {
      pollTimer = setTimeout(() => {
        pollTimer = null;
        void refresh({ fetchJobs: true });
      }, hasRunningConn ? 650 : 750);
    }
  }

  function reconcileActivePreview() {
    if (!activePreview) return;
    if (activePreview.expiresAt && Date.now() >= activePreview.expiresAt) {
      clearActivePreview({ dropTurnBody: true });
      return;
    }
    if (activePreview.data?.state === "confirm_reuse") {
      if (!state.proposal || state.proposal.token !== activePreview.token) {
        clearActivePreview({ dropTurnBody: false });
      }
      return;
    }
    // consult / author / cli_handoff consume proposal on preview: track via pending_review!
    if (activePreview.review_id) {
      if (!state.pending_review || state.pending_review.review_id !== activePreview.review_id) {
        clearActivePreview({ dropTurnBody: true });
      }
    }
  }

  async function refresh({ fetchJobs = true } = {}) {
    const seq = ++refreshSeq;
    try {
      const next = await task("chat_tool_state");
      if (seq !== refreshSeq) return;
      accessReady = Boolean(next?.access && typeof next.access === "object");

      state = {
        access: next?.access || {},
        automatic: Array.isArray(next?.automatic) ? next.automatic : [],
        notice: next?.notice || null,
        proposal: next?.proposal || null,
        pending_review: next?.pending_review || null,
        skill_job: next?.skill_job || null,
        consultation: next?.consultation || null,
        connection: next?.connection || null,
      };

      if (modelSetupDraft && ![state.proposal, state.pending_review].some(p => p?.turn_id === modelSetupDraft.turn)) {
        const draft = modelSetupDraft;
        modelSetupDraft = null;
        if (!state.skill_job && draft.text) onSuggestComposerText?.(draft.text, "原审核已失效，任务已放回草稿。请核对后重新发送。");
      }
      reconcileActivePreview();

      const jobPointers = [state.skill_job, state.consultation].filter(j => j && j.job_id);
      const activeIds = new Set(jobPointers.map(j => j.job_id));
      for (const id of Array.from(jobDetails.keys())) {
        if (!activeIds.has(id)) jobDetails.delete(id);
      }

      if (fetchJobs) {
        for (const ptr of jobPointers) {
          const cached = jobDetails.get(ptr.job_id);
          if (needsStatusFetch(ptr, cached)) {
            try {
              const detail = await task("status", { job_id: ptr.job_id });
              if (seq !== refreshSeq) return;
              jobDetails.set(ptr.job_id, detail);
            } catch (err) {
              if (seq !== refreshSeq) return;
              jobDetails.set(ptr.job_id, { state: "error", message: String(err) });
            }
          }
        }
      }

      // Publish the independent result before installation, even if the task card
      // was closed. Do not send the input or answer back into the transcript.
      const job = state.skill_job;
      const detail = job && jobDetails.get(job.job_id);
      if (job?.state === "review" && detail?.state === "review" && detail.seal &&
          detail.verified && detail.job_id === job.job_id && job.job_id !== answeredJob) {
        onSkillAnswer?.(job, detail);
        answeredJob = job.job_id;
      }

      // Refresh cached model status passively when a manual author review or session_ready connection is visible
      if (
        ensureModelStatus &&
        ((activePreview?.data?.state === "confirm_author" && activePreview?.data?.route?.mode === "manual") ||
          state.connection?.supports_local_handoff || state.proposal?.supports_handoff)
      ) {
        void ensureModelStatus().then(() => {
          if (seq === refreshSeq) renderChatCards();
        });
      }

      renderChatCards();
      renderCliSummaryState();
      renderAutomationPanel();
      if (onStateChange) onStateChange(state);
      schedulePollIfActive();
    } catch {
      if (seq === refreshSeq) {
        accessReady = false;
        renderCliSummaryState();
      }
    }
  }

  function renderCliSummaryState() {
    if (!cliContainer) return;
    const grantCount = Object.keys(state.access || {}).length;
    const autoCount = (state.automatic || []).length;
    const local = catalog?.items.filter(item => item.active).length ?? 0;
    if (catalogSeq && (!catalog || !registryReady || !accessReady)) cliContainer.dataset.state = "清单待刷新";
    else if (catalog) cliContainer.dataset.state = `本机 ${local} · CLI 可选 ${grantCount}` + (autoCount ? ` · 限次 ${autoCount}` : "");
    else cliContainer.dataset.state = "查看工具";
  }

  const automaticSkill = p => p?.kind === "skill" && p.mode === "manual" && p.supports_handoff;
  const canHandoff = rev => rev.data?.state === "confirm_author" &&
    rev.data.allow_rhai === false && rev.data.route?.supports_handoff && automaticSkill(rev.proposalSnapshot);

  // Keep collapse state separate from task state. A visibility event must
  // never acknowledge, revoke, cancel, discard or start anything.

  function renderChatCards(restored = null) {
    if (!host) return;
    const wasHidden = host.hidden;
    const scroller = host.closest(".timeline-scroll");
    const wasNearBottom = scroller
      ? scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 80
      : false;
    const previous = restored instanceof Map ? restored : new Map();
    for (const card of host.querySelectorAll("[data-ct-card]")) {
      const fields = Array.from(card.querySelectorAll("textarea"));
      const focus = fields.indexOf(document.activeElement);
      previous.set(card.dataset.ctCard, {
        details:new Map(Array.from(card.querySelectorAll("details"), d => [d.querySelector("summary")?.textContent,d.open])),
        focus, start:fields[focus]?.selectionStart, end:fields[focus]?.selectionEnd,
      });
    }
    const cards = [];
    const add = (kind, id, card) => cards.push({key:kind + ":" + id,kind,card});
    const pending = state.pending_review;
    if (pending && activePreview?.review_id === pending.review_id) {
      add("review", pending.review_id, buildActiveReviewCard(activePreview));
    } else if (pending) {
      add("review", pending.review_id, buildOrphanReviewCard(pending));
    }
    if (state.proposal) add("proposal",state.proposal.turn_id || "pending",buildProposalCard(state.proposal));
    if (state.connection && state.connection.job_id !== activePreview?.preflightJob &&
        state.connection.job_id !== usedConnection) {
      add("connection",state.connection.job_id,buildConnectionCard(state.connection));
    }
    if (state.skill_job) add("skill",state.skill_job.job_id,buildSkillJobCard(state.skill_job));
    if (state.consultation) add("consult",state.consultation.job_id,buildConsultationCard(state.consultation));
    const keys = new Set(cards.map(c => c.key));
    if (state.connection) keys.add("connection:" + state.connection.job_id);
    for (const key of folded) if (!keys.has(key)) folded.delete(key);
    for (const key of dismissed.keys()) if (!keys.has(key)) dismissed.delete(key);
    const visible = cards.filter(c => !dismissed.has(c.key));
    const hiddenCount = cards.length - visible.length;
    host.replaceChildren();
    host.hidden = !state.notice && !cards.length;
    if (!visible.length) shelfFolded = false;
    if (host.hidden) return;
    if (state.notice) host.append(el("div", "ct-notice", String(state.notice)));
    if (hiddenCount) {
      host.append(btn("找回工具卡 · " + hiddenCount, "btn-text btn-compact ct-restore", () => {
        for (const [key, details] of dismissed) previous.set(key, {details, focus:-1});
        dismissed.clear();
        shelfFolded = false;
        renderChatCards(previous);
      }));
    }
    if (visible.length > 1 || shelfFolded) {
      const group = btn((shelfFolded ? "展开工具" : "收起工具") + " · " + visible.length,

        "btn-text btn-compact ct-shelf-toggle", () => {
          shelfFolded = !shelfFolded;
          renderChatCards();
        });
      group.setAttribute("aria-expanded", String(!shelfFolded));
      host.append(group);
    }
    for (const {key,kind,card} of visible) {
      card.dataset.ctCard = key;
      card.dataset.kind = kind;
      card.hidden = shelfFolded;
      const head = card.querySelector(".ct-head");
      const title = head.querySelector(".ct-title")?.textContent;
      const collapsed = folded.has(key);
      if (collapsed) for (const child of card.children) if (child !== head) child.hidden = true;
      const toggle = btn(collapsed ? "展开" : "收起", "btn-text btn-compact ct-fold", () => {
        if (folded.has(key)) folded.delete(key); else folded.add(key);
        renderChatCards();
      });
      toggle.setAttribute("aria-label", toggle.textContent + title);
      toggle.setAttribute("aria-expanded", String(!collapsed));
      const close = btn("×", "btn-text btn-compact ct-close", () => {
        dismissed.set(key, new Map(Array.from(card.querySelectorAll("details"),
          d => [d.querySelector("summary")?.textContent,d.open])));
        renderChatCards();
      });
      close.title = "从聊天区移走，保留任务和输入";
      close.setAttribute("aria-label", "关闭" + title);
      head.append(toggle, close);
      const saved = previous.get(key);
      for (const d of card.querySelectorAll("details")) {
        const label = d.querySelector("summary")?.textContent;
        if (saved?.details.has(label)) d.open = saved.details.get(label);
      }
      host.append(card);
      if (!collapsed && !shelfFolded && saved?.focus >= 0) {
        const field = card.querySelectorAll("textarea")[saved.focus];
        field?.focus({preventScroll:true});
        field?.setSelectionRange(saved.start,saved.end);
      }
    }


    if (scroller && !host.hidden && (wasHidden || wasNearBottom)) {
      requestAnimationFrame(() => {
        if (!host.hidden) scroller.scrollTop = scroller.scrollHeight;
      });
    }
  }

  function buildOrphanReviewCard(pending) {
    const card = el("article", "ct-card ct-card--warn");
    const head = el("div", "ct-head");
    head.append(
      el("span", "ct-title", KIND_TITLES[pending.kind] || "待处理的工具审核"),
      el("span", "ct-tag ct-tag--warn", "内存材料已丢失")
    );
    card.append(head);
    const kv = el("div", "ct-kv");
    kvRow(kv, "审核编号", pending.review_id);
    if (pending.expires_in_ms) kvRow(kv, "有效期", formatExpires(pending.expires_in_ms));
    card.append(kv);
    card.append(
      el(
        "p",
        "ct-desc",
        "面板已重新打开，原待审核请求所需的材料与一次性凭据仅留在先前内存中，无法继续确认。请释放本次占用后重新发起。"
      )
    );
    card.append(
      el("div", "row").appendChild(
        btn("释放并重新发起", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("discard_chat_review", { review_id: pending.review_id });
            clearActivePreview({ dropTurnBody: true });
            showOk("已释放待审核占用，请重新发起请求。");
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      ).parentElement
    );
    return card;
  }

  function buildConnectionCard(conn) {
    const isWarn = conn.state === "confirm_cli_connection" || conn.state === "authentication_required";
    const card = el("article", isWarn ? "ct-card ct-card--warn" : "ct-card");
    const head = el("div", "ct-head");
    head.append(el("span", "ct-title", `临时连接检查 · ${conn.adapter || ""}`));

    let tagText = conn.state;
    let tagCls = "ct-tag";
    if (conn.state === "checking" || conn.state === "running") {
      tagText = conn.state === "checking" ? "核对程序中" : "连接检查中";
    } else if (conn.state === "confirm_cli_connection") {
      tagText = "等待确认";
      tagCls = "ct-tag ct-tag--warn";
    } else if (conn.state === "cli_ready") {
      tagText = "已核对版本";
      tagCls = "ct-tag ct-tag--ok";
    } else if (conn.state === "session_ready") {
      tagText = "测试会话就绪";
      tagCls = "ct-tag ct-tag--ok";
    } else if (conn.state === "authentication_required") {
      tagText = "需登录";
      tagCls = "ct-tag ct-tag--warn";
    } else {
      tagCls = "ct-tag ct-tag--danger";
    }
    head.append(el("span", tagCls, tagText));
    card.append(head);

    const grid = el("div", "ct-kv");
    kvRow(grid, "适配器", conn.adapter);
    kvRow(grid, "协议", conn.protocol || "acp");
    if (conn.program_version) kvRow(grid, "程序版本", conn.program_version);
    kvRow(grid, "登录状态", conn.login === "unchecked" ? "未核实" : conn.login);
    kvRow(grid, "费用说明", formatBilling(conn));
    if (conn.stage && (conn.state === "checking" || conn.state === "running")) {
      kvRow(grid, "当前阶段", CONNECTION_STAGE_LABELS[conn.stage] || conn.stage);
    }
    if (conn.expires_in_ms && conn.state === "confirm_cli_connection") {
      kvRow(grid, "确认期限", formatExpires(conn.expires_in_ms));
    }
    card.append(grid);

    if (conn.state === "checking" || conn.state === "running") {
      card.append(
        el("p", "ct-desc", CONNECTION_STAGE_LABELS[conn.stage] || "正在执行临时检查，未提交任务或聊天内容。")
      );
      const acts = el("div", "row");
      acts.append(
        btn("取消连接检查", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("cancel_cli_connection", { job_id: conn.job_id });
            showOk("已请求取消连接检查。");
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      );
      card.append(acts);
      return card;
    }

    if (conn.state === "confirm_cli_connection") {
      if (conn.warning) card.append(el("p", "ct-desc", conn.warning));
      if (conn.loopback_listener) {
        card.append(
          el("p", "ct-desc", "注意：WorkBuddy 在本次检查期间会短暂启动随机口令的本机监听服务。")
        );
      }
      if (!conn.warning) card.append(el("p", "ct-desc", "第三方程序以当前用户权限启动，可能联网，计费未知。本次仅检查连接。"));
      if (conn.installation) {
        const det = el("details", "ct-details");
        det.open = true;
        det.append(
          el("summary", "", "核对程序与入口摘要"),
          el("pre", "ct-pre", prettyJson(conn.installation))
        );
        card.append(det);
      }
      const acts = el("div", "row");
      acts.append(
        btn("确认临时连接检查", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("confirm_cli_connection", {
              job_id: conn.job_id,
              seal: conn.seal,
              approved: true,
            });
            showOk("已发起临时连接检查。");
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        }),
        btn("取消", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("cancel_cli_connection", { job_id: conn.job_id });
            showOk("已取消连接检查。");
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      );
      card.append(acts);
      return card;
    }

    const terminalMsg =
      CONNECTION_TERMINAL_LABELS[conn.state] || `连接检查已结束：${conn.state}`;
    card.append(el("p", "ct-desc", terminalMsg));
    if (["session_ready", "cli_ready"].includes(conn.state) && conn.supports_local_handoff) {
      card.append(
        el(
          "p",
          "ct-desc",
          "可以在聊天里交给它生成技能。确认一次后会自动收回结果并测试。"
        )
      );
    }
    return card;
  }

  function buildProposalCard(p) {
    const card = el("article", "ct-card");
    const isUnknownCost = p.billing === "unknown" || p.mode === "manual";
    if (isUnknownCost || p.kind === "access") card.classList.add("ct-card--warn");

    const head = el("div", "ct-head");
    head.append(el("span", "ct-title", KIND_TITLES[p.kind] || `工具提议 (${p.kind})`));
    const badges = el("div", "row");
    if (automaticSkill(p)) badges.append(el("span","ct-tag","自动收回结果"));
    else if (p.mode === "manual") badges.append(el("span", "ct-tag ct-tag--warn", "手动交接"));
    else if (p.mode === "local") badges.append(el("span", "ct-tag ct-tag--ok", "本机"));
    else if (p.mode === "offline") badges.append(el("span", "ct-tag", "隔离执行"));
    if (p.billing === "unknown") badges.append(el("span", "ct-tag ct-tag--warn", "计费未知"));
    if (p.expires_in_ms) badges.append(el("span", "ct-tag", formatExpires(p.expires_in_ms)));
    head.append(badges);
    card.append(head);

    if (p.kind === "choose") {
      card.append(el("p", "ct-desc", "选一个工具准备本轮请求。材料已保留，选中后不会直接派发。"));
      const row = el("div", "row");
      for (const item of p.choices) {
        const pick = btn(item.label, "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("select_chat_tool", {token:p.token, id:item.id});
            await refresh();
            const picked = state.proposal;
            const input = getTurnBody(p.turn_id);
            if (picked?.turn_id === p.turn_id && picked?.adapter === item.id &&
                automaticSkill(picked) && input.trim() &&
                handoffOptions(picked, await ensureModelStatus()).choices?.length) {
              // Choosing a name opens the consent sheet. It never implies consent.
              await reviewProposal(picked, input, true);
            }
          } catch (err) {showErr(err); await refresh();}
          finally {busy=false;}
        });
        pick.dataset.toolId = item.id;
        row.append(pick);
      }
      row.append(btn("取消选择", "btn-secondary btn-compact", async () => {
        if (busy) return;
        busy=true;
        try {
          await task("discard_chat_proposal",{token:p.token});
          clearTurnBody(p.turn_id);
          await refresh();
        } catch (err) { showErr(err); }
        finally { busy=false; }
      }));
      card.append(row);
    } else if (p.kind === "access") {
      renderAccessBody(card, p);
    } else {
      renderActionProposalBody(card, p);
    }
    return card;
  }

  function renderAccessBody(card, p) {
    const step = p.step || "allow";
    const grid = el("div", "ct-kv");
    kvRow(grid, "工具", p.adapter);
    kvRow(grid, "申请范围", "仅限本轮请求（不写入会话授权）");
    kvRow(grid, "状态", "尚未执行 (can_execute: false)");
    if (p.sha256) kvRow(grid, "摘要", String(p.sha256).slice(0, 16) + "…");
    card.append(grid);

    const actions = el("div", "row");

    if (step === "inspect") {
      card.append(el("p", "ct-desc", "仅被动检测本机程序入口是否存在，不登录账号，不启动外部工具。"));
      actions.append(
        btn("允许检测入口", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            const info = await task("allow_chat_request", {
              id: p.adapter,
              token: p.token,
              sha256: p.sha256,
              approved: true,
            });
            cliInspectResults.set(p.adapter, info);
            showOk(
              `${p.adapter} 检测结果：${info.state === "detected" ? "发现入口（未验证登录）" : "未发现程序"}`
            );
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      );
    } else if (step === "connect") {
      card.append(
        el(
          "p",
          "ct-desc",
          "将先核对本机程序与入口文件摘要（不启动程序）。核对通过后需你再单独确认是否启动临时连接检查。"
        )
      );
      actions.append(
        btn("核对本机程序", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("allow_chat_request", {
              id: p.adapter,
              token: p.token,
              sha256: p.sha256,
              approved: true,
            });
            showOk(`已开始核对 ${p.adapter} 本机程序。`);
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      );
    } else if (step === "setup") {
      card.append(
        el(
          "p",
          "ct-desc",
          "适配器尚未安装或批准。请先核对模板摘要并安装，安装后仍保持禁用，再由你独立批准参数。"
        )
      );
      if (p.template) {
        const det = el("details", "ct-details");
        det.append(el("summary", "", "查看内置适配器模板详情"), el("pre", "ct-pre", prettyJson(p.template)));
        card.append(det);
      }
      const existing = cliPlugins.find(item => item.id === p.adapter && item.sha256 === p.sha256);
      if (!existing) {
        actions.append(
          btn("第 1 步：安装适配器模板", "btn-primary btn-compact", async () => {
            if (busy) return;
            busy = true;
            try {
              const res = await managePlugin("install_cli_template", p.adapter, p.sha256);
              cliPlugins = (res?.plugins || []).filter(item => item.kind === "cli");
              showOk(`已安装 ${p.adapter} 模板（仍未启用），请核对参数后独立批准。`);
              await loadCliSettings();
              await refresh();
            } catch (err) {
              showErr(err);
            } finally {
              busy = false;
            }
          })
        );
      } else if (!existing.enabled) {
        const reviewDet = el("details", "ct-details");
        reviewDet.open = true;
        reviewDet.append(
          el("summary", "", `待批准连接器（已回放 ${existing.cli?.tests_passed ?? 0} 个样例）`),
          el("pre", "ct-pre", `SHA-256 ${existing.sha256}\n${prettyJson(existing.cli)}`)
        );
        card.append(reviewDet);
        actions.append(
          btn("第 2 步：批准此连接器", "btn-primary btn-compact", async () => {
            if (busy) return;
            busy = true;
            try {
              await managePlugin("approve_cli", p.adapter, existing.sha256);
              showOk(`已批准 ${p.adapter}（自动刷新获取新凭据，不会自动连接）。`);
              await loadCliSettings();
              await refresh();
            } catch (err) {
              showErr(err);
            } finally {
              busy = false;
            }
          })
        );
      }
    } else {
      card.append(el("p", "ct-desc", "允许本次请求准备工具提议（不直接执行或联网）。"));
      actions.append(
        btn("允许本次请求", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await task("allow_chat_request", {
              id: p.adapter,
              token: p.token,
              sha256: p.sha256,
              approved: true,
            });
            showOk("已准备本次提议，请继续核对发出内容。");
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        })
      );
    }

    actions.append(
      btn("拒绝", "btn-secondary btn-compact", async () => {
        if (busy) return;
        busy = true;
        try {
          await task("discard_chat_proposal", { token: p.token });
          clearTurnBody(p.turn_id);
          clearActivePreview({ dropTurnBody: false });
          showOk("已拒绝本次工具请求。");
          await refresh();
        } catch (err) {
          showErr(err);
          await refresh();
        } finally {
          busy = false;
        }
      })
    );
    card.append(actions);
  }

  async function reviewProposal(p, inputText, dispatch) {
    if (p.turn_id) stageTurnBody(p.turn_id, inputText);
    const prev = await task("preview_chat_proposal", { token: p.token, input: inputText });
    if (prev?.state === "reuse") {
      showOk("检测到已有可复用本地能力。");
      await refresh();
      return;
    }
    const expiresMs = Number(prev?.expires_in_ms || p.expires_in_ms || 300000);
    activePreview = {
      kind: prev?.state === "confirm_reuse" ? "reuse" : prev?.state === "confirm_consult" ? "consult" : "author",
      review_id: prev?.review_id || null,
      token: p.token,
      turn_id: prev?.turn_id || p.turn_id || null,
      data: prev,
      input: inputText,
      expiresAt: Date.now() + expiresMs,
      proposalSnapshot: p,
      modelId: null,
    };
    const rev = activePreview;
    // The host keeps only a digest of the submitted material.
    if (prev?.state === "confirm_reuse") {
      if (dispatch && p.kind === "reuse") await runLocal(rev);
      else renderChatCards();
    } else {
      await refresh();
      if (dispatch && activePreview === rev && canHandoff(rev)) await sendHandoff(rev);
      else if (dispatch && activePreview === rev && p.kind === "generate" && p.mode === "local" &&
          prev.state === "confirm_author" && !prev.allow_rhai &&
          ["strata","ollama"].includes(prev.route?.mode)) {
        await runAuthor(rev);
      }
    }
  }

  async function runAuthor(rev, reply) {
    const preview = rev.data;
    const fields = {
      seal: preview.seal,
      input: parseHandoffInput(rev.input, preview.input_format),
      approved: true,
    };
    if (reply !== undefined) fields.reply = reply;
    const job = await task("confirm_author", fields);
    if (job?.job_id) jobDetails.set(job.job_id, job);
    clearActivePreview({ dropTurnBody: true });
    await refresh();
  }

  async function runLocal(rev) {
    const job = await task("confirm_chat_reuse", {
      seal: rev.data.seal, input: rev.input, approved: true,
    });
    if (job?.job_id) jobDetails.set(job.job_id, job);
    clearActivePreview({ dropTurnBody: true });
    await refresh();
  }

  function renderActionProposalBody(card, p) {
    const isReusePreview =
      activePreview &&
      activePreview.data?.state === "confirm_reuse" &&
      activePreview.token === p.token;

    if (isReusePreview) {
      renderReviewBody(card, activePreview, { inlineReuse: true });
      return;
    }

    const grid = el("div", "ct-kv");
    if (p.adapter) kvRow(grid, "工具", p.label || p.adapter);
    if (p.skill?.name) kvRow(grid, "本地技能", p.skill.name);
    if (p.contract) kvRow(grid, "任务", contractLabel(p.contract));
    if (p.purpose) kvRow(grid, "咨询用途", PURPOSE_LABELS[p.purpose] || p.purpose);
    if (p.route?.model) kvRow(grid, "本机模型", p.route.model);
    if (p.route?.allow_load) kvRow(grid, "按需加载", "允许临时加载本机模型");
    if (p.route?.max_calls !== undefined) kvRow(grid, "调用上限", String(p.route.max_calls));
    kvRow(grid, "费用说明", formatBilling(p.route || p));
    kvRow(grid, "当前状态", automaticSkill(p) ? "未派发 · 仅在本次确认后运行" : "未派发 · 需核对预览后确认");
    card.append(grid);

    if (p.warning && !automaticSkill(p)) {
      card.append(el("p", "ct-desc", p.warning));
    }
    if (automaticSkill(p)) {
      explainHandoff(card, p, p);
    } else if (p.mode === "manual") {
      card.append(
        el(
          "p",
          "ct-desc",
          "此连接器为手动交接模式：宿主不会代发请求，也不会显示已派发或进度条。请自行确认外部工具费用与隐私后再粘贴回执。"
        )
      );
    }

    // Editable material strictly bound to THIS turn_id (locked once preview succeeds)
    const materialWrap = el("label", "field-group");
    materialWrap.append(el("span", "field-label", p.contract === "module_checklist"
      ? "本轮材料 · 请粘贴 git diff --name-only 的路径列表，每行一条。不会读取仓库。"
      : "本轮材料（仅保留在当前内存，拒绝后清除）"));
    const materialInput = el("textarea", "chat-textarea");
    materialInput.rows = 3;
    materialInput.maxLength = 32768;
    materialInput.spellcheck = false;
    materialInput.value = getTurnBody(p.turn_id);
    materialInput.readOnly = p.input_bound === true;
    materialInput.placeholder = p.contract === "module_checklist" ? "每行粘贴一个 Git 变更路径，例如 crates/meapet-core/src/lib.rs" :
      p.kind === "reuse" ? "输入或确认本轮要处理的材料…" : "粘贴要交接或核对的本轮正文…";
    materialInput.addEventListener("input", () => {
      if (p.turn_id) stageTurnBody(p.turn_id, materialInput.value);
    });
    materialWrap.append(materialInput);
    card.append(materialWrap);

    const actions = el("div", "row");
    const prepare = async (dispatch) => {
        if (busy) return;
        busy = true;
        try {
          const inputText = materialInput.value;
          if (dispatch && !inputText.trim()) {
            materialInput.focus();
            showErr(new Error(p.contract === "module_checklist" ? "请在本轮材料里粘贴变更路径，每行一条。" : "请先补充本轮材料。"));
            return;
          }
          await reviewProposal(p, inputText, dispatch);

        } catch (err) {
          showErr(err);
          await refresh();
        } finally {
          busy = false;
        }
    };
    if (p.kind === "reuse") {
      actions.append(btn("本机运行并显示结果", "btn-primary btn-compact", () => prepare(true)));
      actions.append(btn("先预览", "btn-text btn-compact", () => prepare(false)));
    } else if (p.kind === "generate" && p.mode === "local") {
      card.append(el("p","ct-desc","本机生成并独立测试。只给模型规则和合成样例，最多修复一次。"));
      actions.append(btn("本机生成并测试", "btn-primary btn-compact", () => prepare(true)));
      actions.append(btn("先预览", "btn-text btn-compact", () => prepare(false)));
    } else if (automaticSkill(p)) {
      if (handoffOptions(p,getModelStatus?.()).choices?.length) {
        actions.append(btn("交给 " + p.label, "btn-primary btn-compact", () => prepare(true)));
      }
      const backup = el("details","ct-details ct-manual");
      backup.append(el("summary","","手动交接（备用）"), btn("预览手动请求","btn-secondary btn-compact",()=>prepare(false)));
      card.append(backup);
    } else {
      actions.append(btn("预览发出内容","btn-primary btn-compact",()=>prepare(false)));
    }
    actions.append(
      btn("拒绝", "btn-secondary btn-compact", async () => {
        if (busy) return;
        busy = true;
        try {
          await task("discard_chat_proposal", { token: p.token });
          clearTurnBody(p.turn_id);
          clearActivePreview({ dropTurnBody: false });
          showOk("已丢弃本次提议。");
          await refresh();
        } catch (err) {
          showErr(err);
          await refresh();
        } finally {
          busy = false;
        }
      })
    );
    card.append(actions);
  }

  function contractLabel(value) {
    return ({module_checklist:"Git 模块回归清单",sorted_unique:"逐行去重并排序",double:"整数翻倍"})[value] || prettyJson(value);
  }

  function explainHandoff(card, route, proposal) {
    const {choices,reason} = handoffOptions(route, getModelStatus?.());
    if (reason) {
      card.append(el("p","ct-desc",reason));
      const row = el("div","row");
      row.append(btn("刷新可用模型","btn-secondary btn-compact", async () => {
        await ensureModelStatus?.();
        renderChatCards();
      }));
      if (!route.handoff_blocked) row.append(btn("打开模型池","btn-secondary btn-compact",() => {
        const turn = proposal.turn_id;
        const instruction = "让 " + (proposal.label || proposal.adapter) + " 帮我生成" + contractLabel(proposal.contract) + "：";
        modelSetupDraft = {turn,text:restoreRequest(turn,getTurnBody(turn),instruction)};
        openModels?.();
      }));
      card.append(row);
      return;
    }
    const selected = choices[0];
    card.append(el("p", "ct-desc", (choices.length > 1 ? "可选择本机模型。" : selected.model + "。") +
      "确认后自动收取回执并独立测试，无需粘贴 JSON。"));
  }

  async function sendHandoff(rev) {
    rev.error = null;
    try {
      const result = await handoffOnce(rev, {
        task, callBackend, status:await ensureModelStatus(), taskTitle:contractLabel(rev.proposalSnapshot.contract),
        isCurrent:() => rev === activePreview && rev.expiresAt > Date.now(),
        progress:msg => {rev.progress = msg; renderChatCards();},
        connectionError: code => CONNECTION_TERMINAL_LABELS[code] ||
          (["invalid_installation","not_found","unreadable_installation"].includes(code)
            ? "未找到可核对的本机程序，请检查安装后重试。材料已保留。" : "临时连接未就绪，请重新检查。未发送任务。"),
      });
      if (result?.job_id) {
        usedConnection = rev.preflightJob;
        jobDetails.set(result.job_id, result);
        if (activePreview === rev) clearActivePreview({dropTurnBody:true});
      }
    } catch (err) {
      rev.error = err.message || "交接未完成，请重试。";
      showErr(err);
    } finally {
      rev.progress = null;
      await refresh();
    }
  }

  function buildActiveReviewCard(rev) {
    const p = rev.data || {};
    const route = p.route || {};
    const card = el("article", "ct-card");
    const isWarn =
      route.billing === "unknown" ||
      route.mode === "manual" ||
      p.state === "confirm_cli_handoff" ||
      p.state === "confirm_consult";
    if (isWarn) card.classList.add("ct-card--warn");

    const head = el("div", "ct-head");
    const title =
      p.state === "confirm_cli_handoff"
        ? "确认用本机模型交接一次"
        : p.state === "confirm_consult"
          ? "确认只读咨询"
          : "确认生成并测试工作流";
    head.append(el("span", "ct-title", title));

    const badges = el("div", "row");
    if (canHandoff(rev)) badges.append(el("span","ct-tag","自动收回结果"));
    else if (route.mode === "manual") badges.append(el("span", "ct-tag ct-tag--warn", "手动交接"));
    else if (route.mode === "manual_acp") badges.append(el("span", "ct-tag ct-tag--warn", "临时 ACP 交接"));
    else if (route.mode === "offline") badges.append(el("span", "ct-tag", "隔离执行"));
    else badges.append(el("span", "ct-tag ct-tag--ok", "本机"));
    if (route.billing === "unknown" || route.vendor_billing === "unknown") {
      badges.append(el("span", "ct-tag ct-tag--warn", "第三方费用未知"));
    }
    const leftMs = Math.max(0, (rev.expiresAt || Date.now()) - Date.now());
    if (leftMs > 0) badges.append(el("span", "ct-tag", formatExpires(leftMs)));
    head.append(badges);
    card.append(head);

    renderReviewBody(card, rev, { inlineReuse: false });
    return card;
  }

  function renderReviewBody(card, rev, { inlineReuse }) {
    const preview = rev.data || {};
    const route = preview.route || rev.proposalSnapshot?.route || {};
    const isHandoff = preview.state === "confirm_cli_handoff";
    const isManual =
      !isHandoff &&
      (route.mode === "manual" ||
        route.requires_reply === true ||
        (route.billing === "unknown" &&
          route.can_execute === false &&
          preview.state !== "confirm_reuse"));

    const grid = el("div", "ct-kv");
    if (route.adapter || rev.proposalSnapshot?.adapter) {
      kvRow(grid, "工具", route.adapter || rev.proposalSnapshot?.adapter);
    }
    if (preview.skill?.name) kvRow(grid, "本地技能", preview.skill.name);
    if (route.local_model?.model) kvRow(grid, "本机模型", route.local_model.model);
    else if (route.model) kvRow(grid, "本机模型", route.model);
    kvRow(grid, "执行方式", canHandoff(rev) ? "本机模型生成 · 自动收回" : route.mode || "local");
    kvRow(grid, "费用属性", formatBilling(route));
    if (route.vendor_billing === "unknown") kvRow(grid, "第三方费用", "未知（可能联网或产生账号用量）");
    if (route.max_calls !== undefined) kvRow(grid, "调用上限", canHandoff(rev) ? "本机 1 次" : String(route.max_calls));
    if (route.input_sent === false) kvRow(grid, "是否发原文", "否（仅发合成任务）");
    if (route.history === false) kvRow(grid, "历史记录", "不发送");
    if (route.network === false && !canHandoff(rev)) kvRow(grid, "宿主联网", "否");
    if (route.reuse_session === false) kvRow(grid, "会话复用", "独立新会话");
    if (preview.allow_rhai === false) kvRow(grid, "Rhai 脚本", "已禁用（仅声明式工作流）");
    if (isHandoff) kvRow(grid, "安装策略", "需测试通过后另行确认");
    card.append(grid);

    if (route.warning && !canHandoff(rev)) {
      card.append(el("p", "ct-desc", route.warning));
    }

    // READ-ONLY locked material — single source of truth (`rev.input`)
    const lockWrap = el("div", "field-group");
    lockWrap.append(
      el("span", "field-label", "本次审核已锁定材料（如需改动请先点击「返回修改」）")
    );
    lockWrap.append(el("pre", "ct-locked-material", rev.input || "（空）"));
    card.append(lockWrap);

    // Preview details (closing <details> is NOT approve/reject!)
    const det = el("details", "ct-details");
    det.open = !canHandoff(rev);
    det.append(el("summary", "", "核对发出内容与权限"));
    if (preview.prompt) {
      det.append(el("pre", "ct-pre", prettyJson(preview.prompt)));
      det.append(
        btn("复制请求内容", "btn-secondary btn-compact", async () => {
          try {
            await navigator.clipboard.writeText(prettyJson(preview.prompt));
            showOk("已复制请求内容，请自行决定是否交给外部工具。");
          } catch {
            showErr(new Error("复制失败，请手动选中复制。"));
          }
        })
      );
    }
    if (isHandoff && route.installation) {
      det.append(el("pre", "ct-pre", `已核对程序：\n${prettyJson(route.installation)}`));
    }
    card.append(det);

    // Manual reply paste box
    let replyBox = null;
    const manualBackup = isManual && preview.state === "confirm_author" ? el("details","ct-details ct-manual") : null;
    if (manualBackup) {
      manualBackup.append(el("summary","",canHandoff(rev) ? "手动导入 JSON 回执（备用）" : "手动导入 JSON 回执"));
      card.append(manualBackup);
    }
    if (isManual) {
      const rWrap = el("label", "field-group");
      rWrap.append(
        el("span", "field-label", "粘贴外部工具回执（按不可信纯文本处理，宿主未代发）")
      );
      replyBox = el("textarea", "chat-textarea");
      replyBox.rows = 3;
      replyBox.maxLength = 65536;
      replyBox.spellcheck = false;
      replyBox.placeholder =
        preview.state === "confirm_author"
          ? "粘贴外部工具返回的工作流 JSON…"
          : "粘贴外部工具返回的只读答复文本…";
      replyBox.value = rev.reply || "";
      replyBox.addEventListener("input", () => {rev.reply = replyBox.value;});
      rWrap.append(replyBox);
      (manualBackup || card).append(rWrap);
    }

    const dropCurrentReview = async ({ restoreToInput = false } = {}) => {
      const savedInput = restoreRequest(rev.turn_id,rev.input);
      const seal = preview.seal;
      const reviewId = rev.review_id;

      try {
        if (preview.state === "confirm_reuse") {
          await task("discard_chat_proposal", {token:rev.token});
        } else if (preview.state === "confirm_consult") {
          await task("drop_consult", { seal });
        } else {
          await task("drop_author", { seal });
        }
      } catch {
        if (reviewId) {
          try {
            await task("discard_chat_review", { review_id: reviewId });
          } catch {
            // already expired/consumed
          }
        }
      }

      clearActivePreview({ dropTurnBody: true });
      if (restoreToInput && onSuggestComposerText) {
        onSuggestComposerText(savedInput, "已释放旧审核。如需调整材料请修改后重新发送。");
      }
      await refresh();
    };

    const actions = el("div", "row");

    if (inlineReuse && preview.state === "confirm_reuse") {
      actions.append(
        btn("确认本机运行一次", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await runLocal(rev);
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        }),
        btn("返回修改", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try { await dropCurrentReview({restoreToInput:true}); }
          finally { busy = false; }
        }),
        btn("放弃", "btn-text btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            if (rev.token) {
              try {
                await task("discard_chat_proposal", { token: rev.token });
              } catch {
                // ignore
              }
            }
            clearActivePreview({ dropTurnBody: true });
            await refresh();
          } finally {
            busy = false;
          }
        })
      );
    } else if (preview.state === "confirm_author") {
      if (canHandoff(rev)) {
        if (rev.progress) {
          card.append(el("p","ct-desc",rev.progress));
          if (rev.preflightJob) card.append(btn("取消本次连接","btn-secondary btn-compact",async () => {
            try {await task("cancel_cli_connection",{job_id:rev.preflightJob});} catch (err) {showErr(err);}
          }));
          return;
        }
        explainHandoff(card, route, rev.proposalSnapshot);
        if (rev.error) card.append(el("p","ct-desc tool-error",rev.error));
        if (handoffOptions(route,getModelStatus?.()).choices?.length) actions.append(btn("交给 " + rev.proposalSnapshot.label,"btn-primary btn-compact",async () => {
          if (busy) return;
          busy = true;
          try {await sendHandoff(rev);} finally {busy = false;}
        }));
      }
      (manualBackup || actions).append(
        btn(
          isManual ? "导入并独立测试" : "确认生成并测试",
          isManual ? "btn-secondary btn-compact" : "btn-primary btn-compact",
          async () => {
            if (busy) return;
            if (isManual && !replyBox?.value.trim()) {
              replyBox.focus();
              showErr(new Error("手动导入需要一份 JSON 回执。"));
              return;
            }
            busy = true;
            try {
              await runAuthor(rev, isManual ? replyBox.value : undefined);

            } catch (err) {
              showErr(err);
            } finally {
              busy = false;
            }
          }
        )
      );
      actions.append(
        btn("返回修改", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: true });
          } finally {
            busy = false;
          }
        }),
        btn("拒绝", "btn-text btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: false });
            showOk("已放弃本次技能生成。");
          } finally {
            busy = false;
          }
        })
      );

    } else if (preview.state === "confirm_cli_handoff") {
      actions.append(
        btn("确认本机模型交接", "btn-primary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            const payloadInput = parseHandoffInput(rev.input, preview.input_format);
            const job = await task("confirm_cli_handoff", {
              seal: preview.seal,
              approved: true,
              input: payloadInput,
              model_id: rev.modelId || route.model_id,
            });
            if (job?.job_id) jobDetails.set(job.job_id, job);
            clearActivePreview({ dropTurnBody: true });
            await refresh();
          } catch (err) {
            showErr(err);
          } finally {
            busy = false;
          }
        }),
        btn("返回修改", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: true });
          } finally {
            busy = false;
          }
        }),
        btn("拒绝", "btn-text btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: false });
            showOk("已放弃本次本机模型交接。");
          } finally {
            busy = false;
          }
        })
      );
    } else if (preview.state === "confirm_consult") {
      actions.append(
        btn(
          isManual ? "导入回执（标为不可信纯文本）" : "确认只读咨询",
          "btn-primary btn-compact",
          async () => {
            if (busy) return;
            if (isManual && !replyBox?.value.trim()) {
              showErr(new Error("请先粘贴外部工具的回执文本。"));
              return;
            }
            busy = true;
            try {
              const fields = {
                seal: preview.seal,
                input: rev.input,
                approved: true,
              };
              if (isManual) fields.reply = replyBox.value;
              const job = await task("confirm_consult", fields);
              if (job?.job_id) jobDetails.set(job.job_id, job);
              clearActivePreview({ dropTurnBody: true });
              await refresh();
            } catch (err) {
              showErr(err);
            } finally {
              busy = false;
            }
          }
        ),
        btn("返回修改", "btn-secondary btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: true });
          } finally {
            busy = false;
          }
        }),
        btn("拒绝", "btn-text btn-compact", async () => {
          if (busy) return;
          busy = true;
          try {
            await dropCurrentReview({ restoreToInput: false });
            showOk("已放弃本次咨询。");
          } finally {
            busy = false;
          }
        })
      );
    }

    card.append(actions);

  }


  function buildSkillJobCard(j) {
    const detail = jobDetails.get(j.job_id) || {};
    const status = j.state === "running" || detail.state !== j.state ? j.state : detail.state;
    const card = el("article", "ct-card");
    const head = el("div", "ct-head");
    const kindLabel = j.kind === "reuse" ? "本地复用任务" : j.kind === "cli_handoff" ? "技能生成 · " + j.adapter : "技能生成任务";
    head.append(el("span", "ct-title", kindLabel));
    const tagCls =
      status === "running"
        ? "ct-tag"
        : status === "review"
          ? "ct-tag ct-tag--ok"
          : "ct-tag ct-tag--danger";
    head.append(
      el("span", tagCls, status === "running" ? "进行中" : status === "review" ? "待验收" : status)
    );
    card.append(head);

    if (status === "running" && (detail.stage || j.stage)) {
      card.append(el("p", "ct-desc", detail.stage || j.stage));
    }

    if (status === "running") {
      const acts = el("div", "row");
      acts.append(
        btn("取消任务", "btn-secondary btn-compact", async () => {
          try {
            await task("cancel", { job_id: j.job_id });
            await refresh();
          } catch (err) {
            showErr(err);
          }
        })
      );
      card.append(acts);
    } else if (status === "review" && detail.seal) {
      if (j.kind === "cli_handoff" && detail.verified) {
        card.append(el("p","ct-desc","已自动收到回执，宿主独立验证通过。"));
      }
      if (!detail.verified) {
        card.append(el("p", "ct-desc", detail.report?.error || "尚未通过完整校验，仅可预览。"));
        card.append(el("pre", "ct-pre ct-result", prettyJson(detail.output) || "没有匹配的结果，请核对输入。"));
      }
      if (detail.report) {
        card.append(
          el(
            "p",
            "ct-desc",
            `验收通过 ${detail.report.passed ?? 0} 项 · 失败 ${detail.report.failed ?? 0} 项 · 跳过 ${detail.report.skipped ?? 0} 项`
          )
        );
      }
      if (detail.source) {
        const srcDet = el("details", "ct-details");
        srcDet.append(el("summary", "", "查看工作流源码"), el("pre", "ct-pre", prettyJson(detail.source)));
        card.append(srcDet);
      }
      const actions = el("div", "row");
      const decideAndRefresh = async decision => {
        if (busy) return;
        busy = true;
        try {
          await task("decide", {
            job_id: j.job_id,
            seal: detail.seal,
            decision,
            accepted: decision !== "discard",
          });
          jobDetails.delete(j.job_id);
          showOk(
            decision === "install"
              ? "已确认安装，可在本地复用。"
              : decision === "later"
                ? "已保留草稿 7 天。"
                : decision === "once"
                  ? "已完成本次使用。"
                  : "已丢弃。"
          );
          await refresh();
        } catch (err) {
          showErr(err);
          await refresh();
        } finally {
          busy = false;
        }
      };
      actions.append(btn("仅用一次", "btn-primary btn-compact", () => decideAndRefresh("once")));
      if (detail.installable) {
        actions.append(btn("保留草稿 7 天", "btn-secondary btn-compact", () => decideAndRefresh("later")));
        actions.append(btn("确认安装", "btn-secondary btn-compact", () => decideAndRefresh("install")));
      }
      actions.append(btn("丢弃", "btn-secondary btn-compact", () => decideAndRefresh("discard")));
      card.append(actions);
    } else if (status === "review" && !detail.seal) {
      card.append(el("p", "ct-desc", "正在读取验收结果…"));
    } else {
      if (detail.message) card.append(el("p", "ct-desc", detail.message));
    }

    return card;
  }

  function buildConsultationCard(c) {
    const detail = jobDetails.get(c.job_id) || {};
    const status = c.state;
    const card = el("article", "ct-card ct-card--warn");
    const head = el("div", "ct-head");
    head.append(
      el(
        "span",
        "ct-title",
        `只读咨询 · ${c.adapter || ""} (${PURPOSE_LABELS[c.purpose] || c.purpose || ""})`
      )
    );
    const tagText =
      status === "running"
        ? "运行中"
        : status === "completed"
          ? "外部不可信回执"
          : status;
    head.append(el("span", "ct-tag ct-tag--warn", tagText));
    card.append(head);

    if (status === "running") {
      card.append(el("p", "ct-desc", detail.stage || c.stage || "等待外部或隔离回执…"));
      card.append(
        btn("取消咨询", "btn-secondary btn-compact", async () => {
          try {
            await task("cancel", { job_id: c.job_id });
            await refresh();
          } catch (err) {
            showErr(err);
          }
        })
      );
    } else if (status === "completed") {
      // STRICT: untrusted plain text ONLY — textContent renders <b>...</b> verbatim
      const box = el("div", "ct-untrusted");
      box.append(
        el("span", "ct-untrusted-label", "外部不可信只读回执（纯文本，未写入记忆或安装）"),
        el("pre", "ct-untrusted-body", detail.output !== undefined ? String(detail.output) : "正在读取回执…")
      );
      card.append(box);
      card.append(
        btn("关闭并清除回执", "btn-secondary btn-compact", async () => {
          try {
            await task("cancel", { job_id: c.job_id });
          } catch {
            // already cleared
          }
          jobDetails.delete(c.job_id);
          await refresh();
        })
      );
    } else {
      card.append(el("p", "ct-desc", detail.message || `状态：${status}`));
      card.append(
        btn("关闭", "btn-secondary btn-compact", async () => {
          try {
            await task("cancel", { job_id: c.job_id });
          } catch {
            // already cleared
          }
          jobDetails.delete(c.job_id);
          await refresh();
        })
      );
    }

    return card;
  }

  // ============================================================================
  // Settings owns the chat switches. Connector setup lives on the Plugins page.
  // ============================================================================
  async function loadCliSettings(snapshot) {
    if (!cliContainer || !candidatesHost) return;
    const seq = ++catalogSeq;
    cliContainer.setAttribute("aria-busy", "true");
    cliContainer.replaceChildren(el("p", "helper-text", "正在读取聊天权限…"));
    // Catalogue reads never probe a vendor binary or start the skill worker.
    const [local, plugins] = await Promise.allSettled([
      task("list"), snapshot?.plugins ? snapshot : managePlugin("list"), refresh(),
    ]);
    if (seq !== catalogSeq) return;
    const data = local.value;
    const installed = plugins.value?.plugins;
    const cli = Array.isArray(installed) ? installed.filter(p => p.kind === "cli") : [];
    const descriptions = new Map();
    for (const p of cli) {
      if (!p.enabled) continue;
      try {
        const d = await task("describe_chat_tool", { id: p.id });
        if (d?.id === p.id && d.sha256 === p.sha256) descriptions.set(p.id, d);
      } catch {
        // Keep the adapter visible, but don't offer permissions on an unknown version.
      }
      if (seq !== catalogSeq) return;
    }
    catalog = Array.isArray(data?.items) && Array.isArray(data?.harness_templates) &&
      typeof data.worker_present === "boolean" ? data : null;
    registryReady = Array.isArray(installed);
    cliPlugins = cli;
    cliDescriptions = descriptions;
    cliContainer.removeAttribute("aria-busy");
    renderCliSettings();
    renderAutomationPanel();
  }

  function catalogAction(label, fn) {
    return btn(label, "btn-secondary btn-compact", async event => {
      const button = event.currentTarget;
      button.disabled = true;
      const row = button.closest(".cli-row, .plugin-row") || cliContainer;
      row.querySelector(".tool-error")?.remove();
      try { await fn(); }
      catch (err) {
        const warning = el("p", "helper-text tool-error", err?.message || "操作失败，请刷新后重试。");
        warning.setAttribute("role", "alert");
        row.append(warning);
      } finally { button.disabled = false; }
    });
  }

  function renderCliSettings() {
    if (!cliContainer) return;
    const permissions = el("div", "cli-list");
    let list = permissions;
    function heading(title, action) {
      const head = el("div", "cli-row-head");
      head.append(el("h3", "tool-section-title", title));
      if (action) head.append(action);
      list.append(head);
    }
    function hint(text, failed = false) {
      const item = el("p", failed ? "helper-text tool-error" : "helper-text", text);
      if (failed) item.setAttribute("role", "alert");
      list.append(item);
    }
    function entry(kind, id, name, status, available, description) {
      const row = el("div", "cli-row");
      row.dataset.toolKind = kind;
      row.dataset.toolId = id;
      const head = el("div", "cli-row-head");
      head.append(el("span", "cli-row-title", name),
        el("span", available ? "ct-tag ct-tag--ok" : "ct-tag", status));
      row.append(head);
      if (description) row.append(el("div", "cli-row-meta", description));
      list.append(row);
      return row;
    }

    heading("聊天工具" + (registryReady ? " · " + cliPlugins.length : ""),
      catalogAction("管理插件", () => openPlugin()));
    if (!registryReady) hint("连接器读取失败，暂时无法判断哪些工具已安装。请刷新清单。", true);
    else if (!cliPlugins.length) hint("还没有安装 CLI 连接器，可在「插件」中接入。");
    if (!accessReady) hint("聊天开关读取失败，请刷新清单。", true);
    else if (cliPlugins.length) hint("已启用的工具默认可在聊天中选择。开关即时保存，派发时再确认。");

    const templates = catalog?.harness_templates || [];
    const controls = new Map(Array.from(document.querySelectorAll("#plugin-installed [data-plugin]"),
      row => [row.dataset.plugin, row]));
    for (const p of cliPlugins) {
      const desc = cliDescriptions.get(p.id);
      const name = templates.find(h => h.id === p.id)?.label || p.id;
      const access = accessReady && state.access?.[p.id];
      const grant = access?.sha256 === p.sha256 ? access : null;
      const usable = desc?.mode === "manual" || desc?.status === "bound";
      const status = !p.enabled ? "未启用"
        : !desc ? "版本待核对"
        : !usable ? "未绑定"
        : !accessReady ? "开关未知"
        : grant ? "聊天可选" : "聊天已关闭";
      const info = !p.enabled ? "需先核对版本和参数，启用后可在聊天中使用。"
        : !desc ? "无法核对连接器状态，请刷新或检查插件版本。"
        : desc.supports_handoff ? "可用本机模型生成技能，确认后自动接收并测试。第三方费用未知。"
        : desc.mode === "manual" ? "支持手动交接，需自行回填结果。费用未知。"
        : desc.status === "bound" ? "已绑定隔离执行器，运行前会再次核对。"
        : desc.status === "incompatible" ? "当前绑定不支持独立的纯文本会话。"
        : "缺少离线程序绑定，请检查连接器配置。";

      const row = entry("installed", p.id, name, status, usable && grant,
        usable && accessReady ? "" : info);
      const meta = el("details", "ct-details");
      meta.append(el("summary", "", "连接器信息 · v" + p.version),
        el("p", "helper-text", info),
        el("div", "cli-row-meta", p.id + " · SHA-256 " + p.sha256));
      const control = controls.get(p.id);
      if (control && control.dataset.versionHash === p.sha256) {
        control.firstElementChild.textContent = name + " · " + p.version + (p.enabled ? " · 已启用" : " · 已停用");
        control.querySelector(".connector-info")?.remove();
        meta.classList.add("connector-info");
        control.append(meta);
      }
      const actions = el("div", "cli-actions");
      if (p.enabled && desc && accessReady) {
        const label = el("label", "checkbox-row");
        const toggle = el("input");
        toggle.type = "checkbox";
        toggle.setAttribute("role", "switch");
        toggle.setAttribute("aria-label", name + " 聊天工具");
        toggle.checked = Boolean(grant);
        label.append(toggle, el("span", "", "聊天"));
        row.firstElementChild.append(label);
        const purposes = ["技能提议", ...(desc.purposes || []).map(k => PURPOSE_LABELS[k] || k)];
        meta.append(el("p", "helper-text", "支持 " + purposes.join("、")));
        toggle.addEventListener("change", async () => {
          const enabled = toggle.checked;
          toggle.disabled = true;
          row.querySelector(".tool-error")?.remove();
          try {
            await task("set_chat_tool_enabled", {id:p.id, sha256:p.sha256, enabled});
            await refresh();
            if (!accessReady || Boolean(state.access[p.id]) !== enabled) throw Error("状态已变化，请刷新工具清单。");
            renderCliSettings();
            const updated = Array.from(cliContainer.querySelectorAll("[data-tool-id]")).find(item => item.dataset.toolId === p.id);
            updated?.querySelector('[role="switch"]')?.focus({preventScroll:true});
          } catch (err) {
            toggle.checked = Boolean(grant);
            const warn = el("p", "tool-error helper-text", err.message || "设置失败，请刷新后重试。");
            warn.setAttribute("role", "alert");
            row.append(warn);
          } finally { toggle.disabled = false; }
        });
      }

      actions.append(catalogAction(p.enabled ? "查看插件" : "去审核参数", () => openPlugin(p.id)));
      if (desc?.supports_connection_check && accessReady && grant) {
        const conn = state.connection;
        if (conn?.adapter === p.id && conn.sha256 === p.sha256) {
          const version = conn.state === "cli_ready" && conn.program_version ? "版本 " + conn.program_version + " · " : "";
          const result = version + (CONNECTION_TERMINAL_LABELS[conn.state] ||
            CONNECTION_STAGE_LABELS[conn.stage] || "可回到聊天查看本次核对进度。");
          row.append(el("div", "cli-row-meta", result));
          meta.append(el("div", "cli-row-meta", result));
        }
        meta.append(catalogAction("核对本机程序", async () => {
          await task("preview_cli_connection", { id: p.id, sha256: p.sha256 });
          openChat();
        }));
      }
      row.append(actions);
    }

    cliContainer.replaceChildren(permissions);
    list = el("div", "cli-list");
    if (!registryReady) hint("连接器读取失败，请刷新插件页。", true);
    else if (!catalog) hint("待接入的连接器清单读取失败，请刷新插件页。", true);
    else {
      const candidates = templates.filter(h => !cliPlugins.some(p => p.id === h.id));
      heading("待接入 · " + candidates.length);
      if (candidates.length) hint("以下是未安装的连接器模板。检测只查本机入口，不启动程序、不登录。");
      else hint("没有其他待接入的模板。");
      for (const h of candidates) {
        const info = cliInspectResults.get(h.id);
        const status = !info ? "未检测" : info.state === "detected" ? "发现入口 · 未验证登录" : "未发现入口";
        const row = entry("candidate", h.id, h.label, status, false, h.command +
          (h.supports_handoff ? " · 支持本机模型生成技能和自动收回结果。" : h.supports_connection_check ? " · 支持手动交接，可单独申请连接检查。" : " · 仅支持手动交接，需要自行回填结果。"));
        row.firstElementChild.append(catalogAction("检测本机入口", async () => {
          const res = await task("inspect_harness", { id: h.id, approved: true });
          if (res?.id !== h.id || !["detected", "not_found"].includes(res?.state)) throw new Error("未能核对入口，请重试。");
          cliInspectResults.set(h.id, res);
          renderCliSettings();
        }));
        if (info?.template?.id === h.id && info.template.sha256) {
          const details = el("details", "ct-details");
          details.append(el("summary", "", "查看模板并安装"), el("pre", "ct-pre", prettyJson(info.template)),
            el("p", "helper-text", "安装后请审核并启用该版本。不会自动启动程序。"),
            catalogAction("安装此模板", async () => {
              await managePlugin("install_cli_template", h.id, info.template.sha256);
              cliInspectResults.delete(h.id);
              if (!candidatesHost.closest("[hidden]")) openPlugin(h.id);
            }));
          row.append(details);
        }
      }
    }
    candidatesHost.replaceChildren(list);
    renderCliSummaryState();
    onCatalogChange?.(catalog?.items || []);
  }

  // ============================================================================
  // Settings → 02 工具与权限 → 高级设置 (#cli-automation-panel & #cli-audit-panel)
  // ============================================================================
  function renderAutomationPanel() {
    if (!autoContainer) return;
    autoContainer.replaceChildren();
    autoContainer.append(
      el(
        "p",
        "helper-text",
        "仅限 Windows 隔离绑定、独立新会话、纯文本且非 ask 用途。手动交接连接器不可开启限次自动授权。"
      )
    );

    const active = state.automatic || [];
    if (active.length > 0) {
      const wrap = el("div", "cli-list");
      for (const a of active) {
        const row = el("div", "cli-row");
        const head = el("div", "cli-row-head");
        head.append(
          el("span", "cli-row-title", `${a.adapter} · ${PURPOSE_LABELS[a.purpose] || a.purpose}`),
          el("span", "ct-tag ct-tag--ok", `剩余 ${a.remaining} 次`)
        );
        row.append(
          head,
          el("div", "cli-row-meta", `单次 ≤ ${a.max_bytes} B · ${formatExpires(a.expires_in_ms)}`),
          btn("撤销限次授权", "btn-danger-text btn-compact", async () => {
            try {
              await task("revoke_cli_automation", { id: a.adapter });
              showOk(`已撤销 ${a.adapter} 的限次自动授权。`);
              await refresh();
            } catch (err) {
              showErr(err);
            }
          })
        );
        wrap.append(row);
      }
      autoContainer.append(wrap);
    } else {
      autoContainer.append(el("p", "helper-text", "当前没有生效中的限次自动授权。"));
    }

    const eligible = cliPlugins.filter(p => {
      const desc = cliDescriptions.get(p.id);
      return p.enabled && desc && state.access?.[p.id]?.sha256 === p.sha256 && Array.isArray(desc.automation) && desc.automation.length > 0;
    });
    if (eligible.length > 0) {
      const row = el("div", "row");
      const idSel = el("select", "select-input select-compact");
      for (const p of eligible) idSel.add(new Option(p.id, p.id));
      const purposeSel = el("select", "select-input select-compact");
      const syncPurposes = () => {
        const desc = cliDescriptions.get(idSel.value);
        purposeSel.replaceChildren(
          ...(desc?.automation || []).map(k => new Option(PURPOSE_LABELS[k] || k, k))
        );
      };
      idSel.addEventListener("change", syncPurposes);
      syncPurposes();
      const maxCalls = el("input", "text-input");
      Object.assign(maxCalls, { type: "number", min: 1, max: 8, value: 2, style: "width:70px" });
      maxCalls.setAttribute("aria-label", "最多调用次数");
      const mins = el("input", "text-input");
      Object.assign(mins, { type: "number", min: 1, max: 60, value: 10, style: "width:70px" });
      mins.setAttribute("aria-label", "有效分钟数");
      const maxBytes = el("input", "text-input");
      Object.assign(maxBytes, { type: "number", min: 1, max: 8192, value: 1024, style: "width:84px" });
      maxBytes.setAttribute("aria-label", "单次字节上限");

      row.append(
        idSel,
        purposeSel,
        maxCalls,
        mins,
        maxBytes,
        btn("预览限次授权", "btn-secondary btn-compact", async () => {
          try {
            const p = eligible.find(item => item.id === idSel.value);
            pendingAutoPreview = await task("preview_cli_automation", {
              id: p.id,
              sha256: p.sha256,
              purpose: purposeSel.value,
              max_calls: Number(maxCalls.value),
              minutes: Number(mins.value),
              max_bytes: Number(maxBytes.value),
            });
            renderAutomationPanel();
          } catch (err) {
            showErr(err);
          }
        })
      );
      autoContainer.append(row);
    }

    if (pendingAutoPreview) {
      const box = el("div", "ct-card ct-card--warn");
      box.append(
        el("span", "ct-title", "确认限次自动授权"),
        el("pre", "ct-pre", prettyJson(pendingAutoPreview))
      );
      const acts = el("div", "row");
      acts.append(
        btn("确认启用", "btn-primary btn-compact", async () => {
          try {
            await task("confirm_cli_automation", {
              seal: pendingAutoPreview.seal,
              approved: true,
            });
            pendingAutoPreview = null;
            showOk("已启用限次自动授权。");
            await refresh();
          } catch (err) {
            showErr(err);
          }
        }),
        btn("放弃", "btn-secondary btn-compact", async () => {
          try {
            await task("drop_consult", { seal: pendingAutoPreview.seal });
          } catch {
            // ignore
          }
          pendingAutoPreview = null;
          renderAutomationPanel();
        })
      );
      box.append(acts);
      autoContainer.append(box);
    }
  }

  function initAuditPanel() {
    if (!auditContainer) return;
    const output = el(
      "pre",
      "raw-diag-pre mono",
      "点击「读取审计元数据」查看最近 64 条事件（不含正文或密钥）。"
    );
    const refreshBtn = btn("读取审计元数据", "btn-secondary btn-compact", async () => {
      try {
        const res = await task("chat_tool_audit");
        const events = res?.events || [];
        output.textContent = events.length ? prettyJson(events) : "暂无审计事件。";
      } catch (err) {
        output.textContent = `读取失败：${err}`;
      }
    });
    auditContainer.replaceChildren(refreshBtn, output);
  }

  initAuditPanel();

  return {
    refresh,
    loadCliSettings,
    stageTurnBody,
    getTurnBody,
    clearTurnBody,
    clearAllTurnBodies,
    hasActiveProposal: () => Boolean(state.proposal || state.pending_review),
    destroy: () => {
      if (pollTimer !== null) clearTimeout(pollTimer);
      clearAllTurnBodies();
    },
  };
}
