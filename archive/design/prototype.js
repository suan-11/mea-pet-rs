/* MeaPet 桌面面板重构原型交互脚本（100% 离线经典脚本，纯 DOM API / textContent，无外网/无模块依赖） */
(function () {
  "use strict";

  var M = window.MEAPET_MOCK;
  var $ = function (id) { return document.getElementById(id); };

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text != null) node.textContent = text;
    return node;
  }

  function clear(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
    return node;
  }

  function pill(text, tone) {
    var cls = "pill" + (tone ? " pill--" + tone : "");
    var s = el("span", cls);
    if (tone && tone !== "proto") s.appendChild(el("span", "pill-dot"));
    s.appendChild(document.createTextNode(text));
    return s;
  }

  function clone(obj) { return JSON.parse(JSON.stringify(obj)); }

  /* ==================== 全局模拟状态 ==================== */
  var state = {
    theme: "dark",
    scale: 1,
    reducedMotion: false,
    ipcConnected: true,
    activeTab: "chat",
    mode: "direct",
    freeGlobal: true,
    localGlobal: false,
    allowSub: false,
    defaultChoice: { model: "", strategy: "balanced", free_mode: false, local_only: false },
    sessionChoice: null,
    onceChoice: null,
    lastReply: null,
    models: clone(M.INITIAL_MODELS),
    connectors: clone(M.INITIAL_CONNECTORS),
    grants: clone(M.INITIAL_GRANTS),
    skills: clone(M.INITIAL_SKILLS),
    drafts: clone(M.INITIAL_DRAFTS),
    plugins: clone(M.INITIAL_PLUGINS),
    gitSkillInstalled: true,
    messages: [],
    streamingTimer: null,
    streamingMsgId: null,
    simImeComposing: false,
    realComposing: false,
    dirtyFields: Object.create(null),
    probeText: "尚未检测",
    taskJob: null,
    taskTimer: null,
    taskSelectedId: "git-module-checklist",
    taskCreation: false,
    taskPollFailed: false,
    taskReviewData: null,
    taskExportLast: null,
    lastFocusBeforeDialog: null,
    pendingProposal: null,
    careDone: { feed: false, play: false, rest: false },
    memSubtab: "profile",
    lastDraftOnFail: ""
  };

  var settingsController = null;

  /* ==================== 主题 / 缩放 / 减少动效 ==================== */
  function applyAppearance() {
    document.documentElement.dataset.theme = state.theme;
    document.documentElement.style.setProperty("--ui-font-scale", String(state.scale));
    if (state.reducedMotion) document.documentElement.dataset.reducedMotion = "true";
    else delete document.documentElement.dataset.reducedMotion;

    $("btn-theme-toggle").textContent = state.theme === "dark" ? "浅色" : "深色";
    $("cfg-theme").value = state.theme;
    $("cfg-font-scale").value = String(Math.round(state.scale * 100));
    $("cfg-font-scale-val").textContent = Math.round(state.scale * 100) + "%";
    $("cfg-reduced-motion").checked = state.reducedMotion;
    if (settingsController) settingsController.update();
  }

  $("btn-theme-toggle").addEventListener("click", function () {
    state.theme = state.theme === "dark" ? "light" : "dark";
    applyAppearance();
  });

  /* ==================== 页签导航（含方向键漫游焦点 & 保留聊天草稿） ==================== */
  var tabButtons = Array.prototype.slice.call(document.querySelectorAll(".tab-btn"));

  function switchTab(tabId, focusTab) {
    state.activeTab = tabId;
    var main = $("panel-main");
    main.dataset.activeTab = tabId;
    tabButtons.forEach(function (btn) {
      var active = btn.dataset.tab === tabId;
      btn.classList.toggle("tab-btn--active", active);
      btn.setAttribute("aria-selected", String(active));
      btn.setAttribute("tabindex", active ? "0" : "-1");
      var pane = $(btn.getAttribute("aria-controls"));
      if (pane) pane.hidden = !active;
      if (active && focusTab) btn.focus();
    });
    // 浮岛输入框仅在对话页展现，切页保留草稿
    $("composer-shell").hidden = tabId !== "chat";
    $("affection-badge").setAttribute("aria-pressed", String(tabId === "growth"));
    if (tabId === "growth") renderGrowth();
    if (tabId === "memory") renderMemory();
    if (tabId === "tasks") renderTaskLibrary();
    if (tabId === "doctor") { renderPlugins(); renderDoctor(); }
    if (tabId === "wizard" && settingsController) settingsController.update();
  }

  tabButtons.forEach(function (btn, idx) {
    btn.addEventListener("click", function () { switchTab(btn.dataset.tab, false); });
    btn.addEventListener("keydown", function (e) {
      var next = -1;
      if (e.key === "ArrowRight") next = (idx + 1) % tabButtons.length;
      else if (e.key === "ArrowLeft") next = (idx - 1 + tabButtons.length) % tabButtons.length;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = tabButtons.length - 1;
      if (next >= 0) {
        e.preventDefault();
        switchTab(tabButtons[next].dataset.tab, true);
      }
    });
  });

  $("affection-badge").addEventListener("click", function () { switchTab("growth", false); });

  /* ==================== 通用弹窗工具（Esc 关闭并还原焦点） ==================== */
  function openDialog(dlg, opener) {
    state.lastFocusBeforeDialog = opener || document.activeElement;
    if (!dlg.open) dlg.showModal();
  }

  function closeDialog(dlg) {
    if (dlg.open) dlg.close();
  }

  document.querySelectorAll("dialog.app-dialog").forEach(function (dlg) {
    dlg.addEventListener("close", function () {
      var target = state.lastFocusBeforeDialog;
      state.lastFocusBeforeDialog = null;
      if (target && typeof target.focus === "function") target.focus();
    });
  });

  function showConfirm(opts) {
    var dlg = $("confirm-dialog");
    $("confirm-title").textContent = opts.title || "确认";
    $("confirm-body").textContent = opts.body || "";
    var extra = clear($("confirm-extra"));
    if (opts.extra) extra.appendChild(opts.extra);
    $("confirm-ok").textContent = opts.okText || "确认";
    $("confirm-cancel").textContent = opts.cancelText || "取消";
    $("confirm-ok").onclick = function () {
      if (opts.onOk && opts.onOk() === false) return;
      closeDialog(dlg);
    };
    $("confirm-cancel").onclick = function () {
      if (opts.onCancel) opts.onCancel();
      closeDialog(dlg);
    };
    openDialog(dlg, opts.opener);
  }

  /* ==================== 模型路由核心逻辑 ==================== */
  function currentChoice() {
    return state.onceChoice || state.sessionChoice || state.defaultChoice;
  }

  function effectiveFlags(choice) {
    var c = choice || currentChoice();
    return {
      free: state.freeGlobal || !!c.free_mode,
      local: state.localGlobal || !!c.local_only
    };
  }

  function isModelEligible(m, flags) {
    if (!m.authorized) return { ok: false, reason: "未授权" };
    if (flags.local && m.billing !== "local") return { ok: false, reason: "仅本地已拦截云端" };
    if (flags.free && (m.billing === "pay_as_you_go" || m.billing === "unknown")) return { ok: false, reason: "免费模式已拦截" };
    if (flags.free && m.billing === "free_quota" && !m.quota_verifiable) return { ok: false, reason: "额度不可核验，已跳过" };
    if (m.billing === "subscription" && !state.allowSub) return { ok: false, reason: "需在设置开启订阅授权" };
    return { ok: true, reason: m.loaded ? "已加载可用" : (m.allow_load ? "允许按需加载" : "未加载") };
  }

  function pickNextModel() {
    if (state.mode === "agent") return { ok: false, reason: "当前为外部 Agent 对话模式，直连选择已禁用。" };
    var c = currentChoice();
    var flags = effectiveFlags(c);
    if (c.model) {
      var target = state.models.find(function (m) { return m.id === c.model; });
      if (!target) return { ok: false, reason: "所选模型已从模型池移除。" };
      var chk = isModelEligible(target, flags);
      if (!chk.ok) return { ok: false, reason: target.model + "：" + chk.reason };
      return { ok: true, model: target, reason: "手动指定" };
    }
    var candidates = state.models.filter(function (m) { return isModelEligible(m, flags).ok; });
    if (!candidates.length) {
      return { ok: false, reason: "当前「" + [flags.free ? "免费" : "", flags.local ? "仅本地" : ""].filter(Boolean).join(" + ") + "」限制下没有可用且已授权的模型。禁止静默切到收费服务。" };
    }
    candidates.sort(function (a, b) {
      return (b.loaded ? 1 : 0) - (a.loaded ? 1 : 0);
    });
    return { ok: true, model: candidates[0], reason: M.STRATEGY_LABELS[c.strategy] + "策略自动匹配" };
  }

  function renderIpcHeader() {
    var badge = $("ipc-status-badge");
    var text = $("ipc-status-text");
    if (state.ipcConnected) {
      badge.className = "pill pill--success";
      text.textContent = "桌宠在线";
      $("btn-reconnect").hidden = true;
    } else {
      badge.className = "pill pill--danger";
      text.textContent = "桌宠已断开";
      $("btn-reconnect").hidden = false;
    }
  }

  function renderRouteSummary() {
    var c = currentChoice();
    var flags = effectiveFlags(c);
    var pick = pickNextModel();
    var scopeTag = state.onceChoice ? "仅下条" : (state.sessionChoice ? "本会话" : "");
    var labelParts = [];
    if (scopeTag) labelParts.push(scopeTag);
    if (state.mode === "agent") {
      labelParts.push("Agent 模式");
    } else if (c.model && pick.ok) {
      labelParts.push(pick.model.model.slice(0, 16) + (pick.model.model.length > 16 ? "…" : ""));
    } else {
      labelParts.push(M.STRATEGY_LABELS[c.strategy]);
    }
    $("route-open-label").textContent = labelParts.join(" · ") + " ▾";
    $("route-open").title = pick.ok
      ? "下一条预计：" + pick.model.model + "（" + M.BILLING_LABELS[pick.model.billing] + "）"
      : pick.reason;

    var costPill = $("composer-cost-pill");
    if (flags.free) {
      costPill.className = "pill pill--success";
      costPill.textContent = "免费 · 上限 ¥0.00";
    } else {
      costPill.className = "pill pill--warning";
      costPill.textContent = "允许已授权付费";
    }

    var privacyPill = $("composer-privacy-pill");
    if (flags.local) {
      privacyPill.className = "pill pill--info";
      privacyPill.textContent = "仅本地 · 不离机";
    } else {
      privacyPill.className = "pill";
      privacyPill.textContent = "允许已授权云端";
    }

    var lastText = state.lastReply
      ? "上次实际回复：" + state.lastReply.model + " · " + M.BILLING_LABELS[state.lastReply.billing] + " · " + state.lastReply.reason
      : "上次实际回复：尚未发送";
    $("route-last").textContent = lastText;
    $("route-dialog-last").textContent = lastText;

    // 异常提示条（断连 / Agent 模式 / 无可用模型）
    var alertBar = $("chat-alert-bar");
    var alertText = $("chat-alert-text");
    var alertActs = clear($("chat-alert-actions"));
    if (!state.ipcConnected) {
      alertBar.hidden = false;
      alertBar.className = "chat-alert-bar";
      alertText.textContent = "未连接到桌宠进程（IPC 断开）。输入草稿已保留，重连后可继续发送。";
      var rb = el("button", "btn-secondary btn-xs", "重连桌宠");
      rb.type = "button";
      rb.onclick = function () { state.ipcConnected = true; renderIpcHeader(); renderRouteSummary(); };
      alertActs.appendChild(rb);
    } else if (state.mode === "agent") {
      alertBar.hidden = false;
      alertBar.className = "chat-alert-bar chat-alert-bar--info";
      alertText.textContent = "当前为外部 Agent 对话模式，直连模型选择已停用；工具调用在「设置 → 工具与权限」单独管理。";
    } else if (!pick.ok) {
      alertBar.hidden = false;
      alertBar.className = "chat-alert-bar chat-alert-bar--warn";
      alertText.textContent = pick.reason;
      var b1 = el("button", "btn-secondary btn-xs", "切换模型");
      b1.type = "button";
      b1.onclick = openRouteDialog;
      var b2 = el("button", "btn-secondary btn-xs", "前往模型池授权");
      b2.type = "button";
      b2.onclick = function () { switchTab("wizard", false); settingsController.open("models"); };
      alertActs.append(b1, b2);
    } else {
      alertBar.hidden = true;
    }

    $("mcp-active-risk").hidden = !($("cfg-mcp-enabled").checked && $("cfg-mcp-http").checked);
  }

  function syncRouteDialogFlags() {
    var scope = $("route-scope").value;
    var lockedBySession = scope === "once" && state.sessionChoice;
    var freeEl = $("route-free");
    var localEl = $("route-local");
    freeEl.disabled = state.freeGlobal || !!(lockedBySession && lockedBySession.free_mode);
    localEl.disabled = state.localGlobal || !!(lockedBySession && lockedBySession.local_only);
    if (freeEl.disabled) freeEl.checked = true;
    if (localEl.disabled) localEl.checked = true;

    $("route-limit").textContent = [
      freeEl.checked ? "额外 API 费用上限 ¥0.00" : "可能使用已授权的付费模型",
      localEl.checked ? "仅本机推理，数据不离机" : "允许已授权的云端服务",
      (state.freeGlobal || state.localGlobal) ? "放宽全局限制须在设置中确认" : "可在此收紧当前范围"
    ].join(" · ");

    var flags = { free: freeEl.checked, local: localEl.checked };
    var sel = $("route-model");
    Array.prototype.slice.call(sel.options).forEach(function (opt) {
      if (!opt.value) return;
      var m = state.models.find(function (item) { return item.id === opt.value; });
      if (!m) return;
      var chk = isModelEligible(m, flags);
      opt.disabled = !chk.ok;
      opt.textContent = m.model + " · " + M.BILLING_LABELS[m.billing] + " · " + chk.reason;
    });

    $("route-strategies").classList.toggle("route-muted", !!sel.value);
    var selectedOpt = sel.selectedOptions[0];
    $("route-message").textContent = state.mode === "agent"
      ? "当前为外部 Agent 模式，直连选择不可用。"
      : sel.value
        ? "仅使用指定模型，不可用时停止，不自动换模型。"
        : "按授权与可用性自动选择。开始生成后不会静默切换。";
    $("route-apply").disabled = state.mode === "agent" || !!(selectedOpt && selectedOpt.disabled);
  }

  function openRouteDialog() {
    var c = currentChoice();
    $("route-scope").value = state.onceChoice ? "once" : (state.sessionChoice ? "session" : "once");
    var sel = clear($("route-model"));
    sel.appendChild(new Option("自动选择", ""));
    state.models.forEach(function (m) {
      sel.appendChild(new Option(m.model, m.id));
    });
    sel.value = c.model || "";
    var radios = document.querySelectorAll('[name="route-strategy"]');
    radios.forEach(function (r) { r.checked = r.value === c.strategy; });
    $("route-free").checked = state.freeGlobal || !!c.free_mode;
    $("route-local").checked = state.localGlobal || !!c.local_only;
    syncRouteDialogFlags();
    openDialog($("route-dialog"), $("route-open"));
  }

  $("route-open").addEventListener("click", openRouteDialog);
  $("route-close").addEventListener("click", function () { closeDialog($("route-dialog")); });
  $("route-edit").addEventListener("click", function () {
    closeDialog($("route-dialog"));
    switchTab("wizard", false);
    settingsController.open("models");
  });
  $("route-dialog").addEventListener("change", function (e) {
    if (e.target.name === "route-strategy") $("route-model").value = "";
    syncRouteDialogFlags();
  });
  $("route-apply").addEventListener("click", function () {
    var stratEl = document.querySelector('[name="route-strategy"]:checked');
    var choice = {
      model: $("route-model").value,
      strategy: stratEl ? stratEl.value : "balanced",
      free_mode: $("route-free").checked && !state.freeGlobal,
      local_only: $("route-local").checked && !state.localGlobal
    };
    var scope = $("route-scope").value;
    if (scope === "once") {
      state.onceChoice = choice;
    } else if (scope === "session") {
      state.sessionChoice = choice;
      state.onceChoice = null;
    } else {
      state.defaultChoice = choice;
      state.sessionChoice = null;
      state.onceChoice = null;
    }
    renderRouteSummary();
    closeDialog($("route-dialog"));
  });
  $("route-reset").addEventListener("click", function () {
    state.sessionChoice = null;
    state.onceChoice = null;
    renderRouteSummary();
    closeDialog($("route-dialog"));
  });

  $("btn-reconnect").addEventListener("click", function () {
    state.ipcConnected = true;
    renderIpcHeader();
    renderRouteSummary();
  });

  /* ==================== 聊天消息流渲染 ==================== */
  function scrollTimeline() {
    var list = $("timeline-list");
    list.scrollTop = list.scrollHeight;
  }

  function appendMessage(msg) {
    state.messages.push(msg);
    renderTimeline();
    scrollTimeline();
    return msg;
  }

  function renderTimeline() {
    var list = clear($("timeline-list"));
    if (!state.messages.length) {
      var wrap = el("div", "empty-welcome");
      wrap.appendChild(el("span", "pet-cube pet-cube--stage"));
      wrap.appendChild(el("h2", "", "你好，有什么想一起做的？"));
      wrap.appendChild(el("p", "", "默认免费模式已开启，数据按上方限制处理。直接聊天，或试试下面两条演示路径。"));
      var starters = el("div", "starter-grid");
      var s1 = el("button", "starter-chip", "帮我根据 Git 变更列出回归清单（本地复用）");
      s1.type = "button";
      s1.onclick = function () { runPathAInChat(); };
      var s2 = el("button", "starter-chip", "演示本地未命中 · Mea 主动提议工具（原型）");
      s2.type = "button";
      s2.onclick = function () { runPathB2InChat(); };
      var s3 = el("button", "starter-chip", "流式回复与打断取消");
      s3.type = "button";
      s3.onclick = function () { startStreamingReply("给我简短说说今天的 UI 改版重点"); };
      starters.append(s1, s2, s3);
      wrap.appendChild(starters);
      list.appendChild(wrap);
      return;
    }

    state.messages.forEach(function (msg) {
      if (msg.role === "card") {
        var rowCard = el("div", "msg-row msg-row--mea");
        rowCard.appendChild(el("span", "pet-cube pet-cube--avatar"));
        var colCard = el("div", "msg-col");
        colCard.style.maxWidth = "min(94%, 560px)";
        colCard.appendChild(msg.build());
        rowCard.appendChild(colCard);
        list.appendChild(rowCard);
        return;
      }

      var row = el("div", "msg-row msg-row--" + (msg.role === "user" ? "user" : "mea"));
      if (msg.role !== "user") row.appendChild(el("span", "pet-cube pet-cube--avatar"));
      var col = el("div", "msg-col");
      var meta = el("div", "msg-meta");
      meta.appendChild(el("span", "", msg.role === "user" ? "你" : "Mea"));
      if (msg.metaText) meta.appendChild(el("span", "", msg.metaText));
      if (msg.badgeText) meta.appendChild(pill(msg.badgeText, msg.badgeTone || ""));
      col.appendChild(meta);

      var bubble = el("div", "msg-bubble" + (msg.streaming ? " msg-bubble--streaming" : ""), msg.text);
      col.appendChild(bubble);
      row.appendChild(col);
      list.appendChild(row);
    });
  }

  /* ==================== 流式回复 & 打断取消 ==================== */
  function finishStreaming(cancelled) {
    if (state.streamingTimer) {
      clearInterval(state.streamingTimer);
      state.streamingTimer = null;
    }
    var msg = state.messages.find(function (m) { return m.id === state.streamingMsgId; });
    state.streamingMsgId = null;
    $("btn-cancel-turn").hidden = true;
    $("btn-send").disabled = false;
    if (msg) {
      msg.streaming = false;
      if (cancelled) {
        msg.badgeText = "已取消 · 保留已生成";
        msg.badgeTone = "warning";
      } else {
        msg.badgeText = msg.billingLabel || "已完成";
        msg.badgeTone = "success";
      }
      renderTimeline();
    }
  }

  function startStreamingReply(userText, customReply) {
    if (!state.ipcConnected) {
      $("composer-feedback").textContent = "发送失败：未连接到桌宠进程。草稿已保留，请重连后重试。";
      state.lastDraftOnFail = userText;
      return;
    }
    var pick = pickNextModel();
    if (!pick.ok) {
      $("composer-feedback").textContent = "已拦截发送：" + pick.reason;
      return;
    }
    $("composer-feedback").textContent = "";
    appendMessage({ role: "user", text: userText, id: "u-" + Date.now() });

    // 消耗单次选择
    if (state.onceChoice) state.onceChoice = null;
    state.lastReply = {
      model: pick.model.model,
      billing: pick.model.billing,
      reason: pick.reason
    };
    renderRouteSummary();

    var full = customReply || (
      "好呀，我把这轮改版收拢成三件最直观的事：\n" +
      "1. 对话页去掉多余装饰与重复边框，把主要空间留给消息与浮岛输入框。\n" +
      "2. 发送前就能看清下一条模型、免费上限 ¥0.00，以及是否仅限本机。\n" +
      "3. 尚未接通的聊天 CLI 能力都会明确标注「原型 · 待接入」。\n\n" +
      "（模拟流式输出 · 取消不会中断后台运行中的任务）"
    );
    var msg = {
      id: "m-" + Date.now(),
      role: "mea",
      text: "",
      streaming: true,
      metaText: pick.model.model,
      billingLabel: M.BILLING_LABELS[pick.model.billing],
      badgeText: "生成中…",
      badgeTone: "info"
    };
    state.streamingMsgId = msg.id;
    appendMessage(msg);
    $("btn-cancel-turn").hidden = false;
    $("btn-send").disabled = true;

    var idx = 0;
    state.streamingTimer = setInterval(function () {
      idx += 4;
      msg.text = full.slice(0, idx);
      renderTimeline();
      scrollTimeline();
      if (idx >= full.length) finishStreaming(false);
    }, state.reducedMotion ? 10 : 35);
  }

  $("btn-cancel-turn").addEventListener("click", function () {
    finishStreaming(true);
    $("composer-feedback").textContent = "已打断本轮回复（未取消后台任务）。";
  });

  /* ==================== 中文输入法保护与发送 ==================== */
  function updateImePill() {
    var pillEl = $("ime-status-pill");
    var composing = state.realComposing || state.simImeComposing;
    if (composing) {
      pillEl.className = "ime-pill ime-pill--composing";
      pillEl.textContent = state.simImeComposing ? "模拟组词中（Enter 仅上屏）" : "组词中（Enter 仅上屏）";
    } else {
      pillEl.className = "ime-pill";
      pillEl.textContent = "IME 就绪";
    }
  }

  $("btn-sim-ime").addEventListener("click", function () {
    state.simImeComposing = !state.simImeComposing;
    this.setAttribute("aria-pressed", String(state.simImeComposing));
    updateImePill();
    $("chat-input").focus();
  });

  $("chat-input").addEventListener("compositionstart", function () {
    state.realComposing = true;
    updateImePill();
  });
  $("chat-input").addEventListener("compositionend", function () {
    state.realComposing = false;
    updateImePill();
  });
  $("chat-input").addEventListener("keydown", function (e) {
    if (e.key === "Enter" && !e.shiftKey) {
      if (state.realComposing || state.simImeComposing || e.isComposing || e.keyCode === 229) {
        e.preventDefault();
        // 模拟组词时，按 Enter 将拼音候选上屏并结束组词，不误发消息
        if (state.simImeComposing) {
          this.value += (this.value ? " " : "") + "回归清单";
          state.simImeComposing = false;
          $("btn-sim-ime").setAttribute("aria-pressed", "false");
          updateImePill();
          $("composer-feedback").textContent = "已上屏候选词，未误发消息。再次按 Enter 才会发送。";
        }
        return;
      }
      e.preventDefault();
      $("chat-form").requestSubmit();
    }
  });

  $("btn-paste-git").addEventListener("click", function () {
    var input = $("chat-input");
    input.value = "帮我根据 Git 变更列出回归清单\n" + M.GIT_SAMPLE_LINES;
    input.focus();
  });

  $("chat-form").addEventListener("submit", function (e) {
    e.preventDefault();
    if (state.streamingTimer) return;
    var input = $("chat-input");
    var text = input.value.trim();
    if (!text) {
      $("composer-feedback").textContent = "请输入消息内容。";
      return;
    }
    if (!state.ipcConnected) {
      $("composer-feedback").textContent = "未连接桌宠，发送已保留草稿。";
      return;
    }
    if (text.indexOf("Git") !== -1 || text.indexOf("回归清单") !== -1) {
      input.value = "";
      if (state.gitSkillInstalled) runPathAInChat(text);
      else runPathB2InChat(text);
      return;
    }
    var pick = pickNextModel();
    if (!pick.ok) {
      $("composer-feedback").textContent = pick.reason + "（草稿已保留）";
      return;
    }
    input.value = "";
    startStreamingReply(text);
  });

  $("btn-pat-head").addEventListener("click", function () {
    appendMessage({ role: "mea", text: "唔…谢谢你摸摸头（占位互动反馈 · 离线演示）。", badgeText: "本地互动", badgeTone: "primary" });
  });
  $("btn-voice-toggle").addEventListener("click", function () {
    var b = $("voice-status-badge");
    var active = b.textContent === "听写未开启（示例）";
    b.textContent = active ? "语音待命" : "听写未开启（示例）";
    $("composer-feedback").textContent = "原型不连接真实麦克风；可在「设置 → 语音与听写」查看开关。";
  });
  $("btn-watch-now").addEventListener("click", function () {
    $("composer-feedback").textContent = "看屏观察需每次本机隐私确认；原型不读取真实屏幕。";
  });
  $("btn-clear-log").addEventListener("click", function () {
    finishStreaming(true);
    state.messages = [];
    renderTimeline();
  });

  /* ==================== 路径 A：本地已有能力复用 ==================== */
  function runPathAInChat(userText) {
    state.gitSkillInstalled = true;
    var promptText = userText || ("帮我根据 Git 变更列出回归清单\n" + M.GIT_SAMPLE_LINES);
    appendMessage({ role: "user", text: promptText, id: "u-pa-" + Date.now() });

    var result = M.computeModuleChecklist(M.GIT_SAMPLE_LINES);
    var approved = false;
    var rejected = false;

    appendMessage({
      role: "card",
      id: "c-pa-" + Date.now(),
      build: function () {
        var box = el("div", "inline-card inline-card--local");
        var head = el("div", "row-between");
        head.appendChild(el("h3", "inline-card-title", "本地已命中 · Git 变更模块回归清单"));
        head.appendChild(pill("仅本机 · ¥0.00 · 无模型", "success"));
        box.appendChild(head);
        box.appendChild(el("p", "inline-card-desc", "未调用任何模型或外部工具。请确认是否仅针对粘贴的三行路径执行去重与模块排序（不读取磁盘）。"));
        var preIn = el("pre", "code-block", M.GIT_SAMPLE_LINES);
        box.appendChild(preIn);

        var bodySlot = el("div", "", "");
        bodySlot.style.display = "flex";
        bodySlot.style.flexDirection = "column";
        bodySlot.style.gap = "8px";
        box.appendChild(bodySlot);

        function paintState() {
          clear(bodySlot);
          if (rejected) {
            bodySlot.appendChild(el("p", "helper-text helper-text--warn", "已拒绝本次处理，未执行任务。输入草稿已为你保留。"));
            var retry = el("button", "btn-secondary btn-xs", "重新确认");
            retry.type = "button";
            retry.onclick = function () { rejected = false; paintState(); };
            bodySlot.appendChild(el("div", "row-wrap")).appendChild(retry);
            return;
          }
          if (!approved) {
            var actions = el("div", "row-wrap");
            var allow = el("button", "btn-primary btn-compact", "允许本次处理");
            allow.type = "button";
            allow.onclick = function () { approved = true; paintState(); };
            var deny = el("button", "btn-secondary btn-compact", "拒绝");
            deny.type = "button";
            deny.onclick = function () {
              rejected = true;
              $("chat-input").value = promptText;
              paintState();
            };
            actions.append(allow, deny);
            bodySlot.appendChild(actions);
            return;
          }
          var summary = result.modules.map(function (m) {
            return "• " + m.module + "（" + m.count + " 个文件）\n  - " + m.files.join("\n  - ") + "\n  回归要点：" + m.checklist;
          }).join("\n\n");
          bodySlot.appendChild(pill("已去重 " + result.duplicates_removed + " 行 · 按名称排序", "success"));
          bodySlot.appendChild(el("pre", "code-block", summary));
          var foot = el("div", "row-wrap");
          var reuseBtn = el("button", "btn-secondary btn-xs", "再次复用（无需模型）");
          reuseBtn.type = "button";
          reuseBtn.onclick = function () {
            appendMessage({
              role: "mea",
              text: "已直接复用本地技能完成第二次处理（全程未调用模型 · ¥0.00）：\n" + summary,
              badgeText: "本地复用",
              badgeTone: "success"
            });
          };
          var expBtn = el("button", "btn-secondary btn-xs", "另行授权导出 JSON");
          expBtn.type = "button";
          expBtn.onclick = function () { openExportConfirm(summary); };
          var closeBtn = el("button", "btn-ghost btn-xs", "收起结果");
          closeBtn.type = "button";
          closeBtn.onclick = function () { clear(bodySlot); bodySlot.appendChild(el("p", "helper-text", "结果已收起。")); };
          foot.append(reuseBtn, expBtn, closeBtn);
          bodySlot.appendChild(foot);
        }
        paintState();
        return box;
      }
    });
  }

  function openExportConfirm(summaryText) {
    var input = el("input", "text-input mono");
    input.placeholder = "示例导出目录路径（仅本次创建 1 份 JSON）";
    input.value = "C:\\示例目录\\meapet-export";
    showConfirm({
      title: "另行授权导出 JSON（按目录 · 单次）",
      body: "导出文件需要单独确认目录权限，不会持有常驻写入权。原型演示不会真的写入磁盘。",
      extra: input,
      okText: "仅本次创建 1 份 JSON",
      onOk: function () {
        $("composer-feedback").textContent = "已模拟导出至 " + (input.value.trim() || "示例目录") + "（未实际写盘）。";
        if ($("task-message")) $("task-message").textContent = "已模拟导出 1 份 JSON（未实际写盘）。";
        return true;
      }
    });
  }

  /* ==================== 路径 B2：聊天中 Mea 主动提议工具（原型 · 待接入） ==================== */
  function runPathB2InChat(userText) {
    var promptText = userText || ("帮我根据 Git 变更列出回归清单\n" + M.GIT_SAMPLE_LINES);
    appendMessage({ role: "user", text: promptText, id: "u-pb2-" + Date.now() });

    appendMessage({
      role: "mea",
      text: "我先搜了本机能力索引，当前没有完全匹配的回归清单技能。你可以去「任务」页用本机模型生成或导入 JSON；如果想请外部工具协助，我需要先请你确认这次请求。",
      badgeText: "本地未命中",
      badgeTone: "warning"
    });

    state.pendingProposal = {
      branch: "ok",
      payload: M.GIT_SAMPLE_LINES,
      draftText: promptText
    };

    appendMessage({
      role: "card",
      id: "c-pb2-" + Date.now(),
      build: function () {
        var box = el("div", "inline-card inline-card--proto");
        var head = el("div", "row-between");
        head.appendChild(el("h3", "inline-card-title", "建议调用外部工具 · 生成模块回归清单"));
        head.appendChild(pill("原型 · 待接入", "proto"));
        box.appendChild(head);
        box.appendChild(el("p", "inline-card-desc", "工具提议不会自动执行。点击下方按钮先查看目标工具、发出内容、工作目录、读写范围、费用边界和有效期。"));
        var actions = el("div", "row-wrap");
        var viewBtn = el("button", "btn-primary btn-compact", "查看本次请求");
        viewBtn.type = "button";
        viewBtn.onclick = function () { openToolApprovalDialog(viewBtn); };
        var toTaskBtn = el("button", "btn-secondary btn-compact", "改用任务页（已有路径）");
        toTaskBtn.type = "button";
        toTaskBtn.onclick = function () {
          state.gitSkillInstalled = false;
          switchTab("tasks", false);
          openTaskCreateChecklist();
        };
        actions.append(viewBtn, toTaskBtn);
        box.appendChild(actions);
        return box;
      }
    });
  }

  function renderToolApprovalContent() {
    var branch = $("tool-sim-branch").value;
    var kv = clear($("tool-approval-kv"));
    var rows = [];
    var allowBtn = $("tool-approval-allow");
    var warn = $("tool-approval-warning");
    warn.textContent = "";
    allowBtn.disabled = false;

    if (branch === "ok") {
      rows = [
        ["目标工具", "DeepSeek Harness（回环模拟 · 能执行）"],
        ["动作类型", "发送任务（独立于读取状态 / 写盘 / 安装）"],
        ["工作目录", "无磁盘访问（仅隔离回环）"],
        ["读写范围", "仅发送下方粘贴文本 · 不含历史/附件/凭据"],
        ["网络与费用", "回环模拟 ¥0.00（真实模型费用需另核实）"],
        ["授权有效期", "仅本次，5 分钟内有效"]
      ];
    } else if (branch === "free_block") {
      rows = [
        ["目标工具", "未知计费云端工具（演示）"],
        ["动作类型", "发送任务"],
        ["工作目录", "无"],
        ["网络与费用", "计费未知 · 免费模式生效中"],
        ["拦截说明", "单次授权不能覆盖全局免费模式限制"]
      ];
      allowBtn.disabled = true;
      warn.textContent = "已拦截：费用未知。免费模式下无法通过「仅本次允许」绕过 ¥0.00 上限。";
    } else if (branch === "auth_fail") {
      rows = [
        ["目标工具", "WorkBuddy CLI · 需登录"],
        ["检测结果", "握手通过，建会话要求认证"],
        ["费用边界", "认证后取决于账号额度（未核实）"],
        ["下一步", "请在原工具完成登录后手动重测；面板不收凭据"]
      ];
      allowBtn.disabled = true;
      warn.textContent = "需要登录：当前未建立可用会话，无法发起请求。";
    } else {
      rows = [
        ["目标工具", "Hermes CLI · 建会话失败"],
        ["检测结果", "握手通过，创建会话返回内部错误"],
        ["费用边界", "未发起任务，不产生费用"],
        ["下一步", "检查适配器路径与版本，或回到任务页改用本机方式"]
      ];
      warn.textContent = "演示模式：允许后将模拟建会话失败/超时与可恢复提示。";
    }

    rows.forEach(function (pair) {
      var r = el("div", "kv-row");
      r.append(el("span", "kv-key", pair[0]), el("span", "kv-val", pair[1]));
      kv.appendChild(r);
    });
    $("tool-approval-payload").textContent = (state.pendingProposal && state.pendingProposal.payload) || M.GIT_SAMPLE_LINES;
  }

  function openToolApprovalDialog(opener) {
    $("tool-approval-edit-area").hidden = true;
    $("tool-approval-edit-input").value = (state.pendingProposal && state.pendingProposal.payload) || M.GIT_SAMPLE_LINES;
    renderToolApprovalContent();
    openDialog($("tool-approval-dialog"), opener);
  }

  $("tool-sim-branch").addEventListener("change", renderToolApprovalContent);
  $("tool-approval-close").addEventListener("click", function () { closeDialog($("tool-approval-dialog")); });
  $("tool-approval-edit").addEventListener("click", function () {
    var area = $("tool-approval-edit-area");
    area.hidden = !area.hidden;
    if (!area.hidden) {
      $("tool-approval-edit-input").focus();
    } else if (state.pendingProposal) {
      state.pendingProposal.payload = $("tool-approval-edit-input").value;
      renderToolApprovalContent();
    }
  });
  $("tool-approval-reject").addEventListener("click", function () {
    var draft = (state.pendingProposal && state.pendingProposal.draftText) || "";
    $("chat-input").value = draft;
    closeDialog($("tool-approval-dialog"));
    appendMessage({
      role: "mea",
      text: "好的，已拒绝这次外部工具请求，未执行任何操作，你的输入草稿已保留在输入框。",
      badgeText: "已拒绝 · 无执行",
      badgeTone: "warning"
    });
  });
  $("tool-approval-allow").addEventListener("click", function () {
    var branch = $("tool-sim-branch").value;
    if (!$("tool-approval-edit-area").hidden && state.pendingProposal) {
      state.pendingProposal.payload = $("tool-approval-edit-input").value;
    }
    var payload = (state.pendingProposal && state.pendingProposal.payload) || M.GIT_SAMPLE_LINES;
    closeDialog($("tool-approval-dialog"));

    if (branch === "session_fail") {
      appendMessage({
        role: "card",
        id: "c-fail-" + Date.now(),
        build: function () {
          var box = el("div", "inline-card inline-card--error");
          box.appendChild(el("h3", "inline-card-title", "外部工具建会话失败 / 执行超时（原型模拟）"));
          box.appendChild(el("p", "inline-card-desc", "Hermes CLI 返回内部错误：未完成会话建立，未产生调用费用，草稿已保留。"));
          var actions = el("div", "row-wrap");
          var b1 = el("button", "btn-secondary btn-xs", "回到任务继续查看");
          b1.type = "button";
          b1.onclick = function () { switchTab("tasks", false); };
          var b2 = el("button", "btn-secondary btn-xs", "恢复草稿");
          b2.type = "button";
          b2.onclick = function () { $("chat-input").value = (state.pendingProposal && state.pendingProposal.draftText) || ""; $("chat-input").focus(); };
          actions.append(b1, b2);
          box.appendChild(actions);
          return box;
        }
      });
      return;
    }

    // 模拟回环通过 → 外部输出标“待核对数据” → 独立验收 → 仅用一次 / 确认安装
    var out = M.computeModuleChecklist(payload);
    var textOut = out.modules.map(function (m) {
      return m.module + "（" + m.count + " 文件）：" + m.files.join(", ");
    }).join("\n");

    appendMessage({
      role: "card",
      id: "c-ext-" + Date.now(),
      build: function () {
        var box = el("div", "inline-card inline-card--external");
        var head = el("div", "row-between");
        head.appendChild(el("h3", "inline-card-title", "已收到回环模拟回复 · 独立验收通过"));
        head.appendChild(pill("外部输出 · 待核对数据", "warning"));
        box.appendChild(head);
        box.appendChild(el("p", "inline-card-desc", "外部输出仅作为待核对数据，不会自动成为指令或自动安装。验收报告：3 项通过 / 0 项失败 / 未扩大权限。"));
        box.appendChild(el("pre", "code-block", textOut));
        var msgLine = el("p", "helper-text", "");
        var acts = el("div", "row-wrap");
        var onceBtn = el("button", "btn-primary btn-compact", "确认结果，仅用一次");
        onceBtn.type = "button";
        onceBtn.onclick = function () { msgLine.textContent = "已采用本次结果（未安装，不留常驻权限）。"; };
        var instBtn = el("button", "btn-secondary btn-compact", "确认安装并本地复用");
        instBtn.type = "button";
        instBtn.onclick = function () {
          state.gitSkillInstalled = true;
          msgLine.textContent = "已模拟安装「Git 变更模块回归清单」。下次无需调用模型即可本地复用。";
        };
        var taskLink = el("button", "btn-ghost btn-xs", "回到任务查看详情");
        taskLink.type = "button";
        taskLink.onclick = function () { switchTab("tasks", false); };
        acts.append(onceBtn, instBtn, taskLink);
        box.append(acts, msgLine);
        return box;
      }
    });
  });

  /* ==================== 任务中心（路径 A / B1） ==================== */
  function selectedSkill() {
    if (state.taskSelectedId && state.taskSelectedId.indexOf("draft-") === 0) {
      return state.drafts.find(function (d) { return d.sig === state.taskSelectedId; }) || state.drafts[0];
    }
    return state.skills.find(function (s) { return s.id === state.taskSelectedId; }) || state.skills[0];
  }

  function renderTaskLibrary() {
    var lib = clear($("task-library"));
    var shownSkills = state.gitSkillInstalled
      ? state.skills
      : state.skills.filter(function (s) { return s.id !== "git-module-checklist"; });

    $("task-toggle-hit-mode").textContent = state.gitSkillInstalled ? "模拟本地未命中" : "恢复本地已安装";

    shownSkills.forEach(function (s) {
      var b = el("button", "skill-chip", s.name + (s.active ? "" : " · 已归档"));
      b.type = "button";
      b.setAttribute("aria-pressed", String(!state.taskCreation && s.id === state.taskSelectedId));
      b.onclick = function () {
        state.taskCreation = false;
        state.taskSelectedId = s.id;
        renderTaskLibrary();
      };
      lib.appendChild(b);
    });

    var tray = clear($("task-drafts"));
    tray.hidden = !state.drafts.length;
    state.drafts.forEach(function (d) {
      var b = el("button", "skill-chip", "草稿 · " + d.name);
      b.type = "button";
      b.title = d.expires_label;
      b.setAttribute("aria-pressed", String(!state.taskCreation && d.sig === state.taskSelectedId));
      b.onclick = function () {
        state.taskCreation = false;
        state.taskSelectedId = d.sig;
        renderTaskLibrary();
      };
      tray.appendChild(b);
    });

    var occupied = !!(state.taskJob || state.taskReviewData);
    $("task-editor").hidden = occupied;
    $("task-progress").hidden = !state.taskJob || !!state.taskReviewData;
    $("task-review").hidden = !state.taskReviewData;
    $("task-mark").textContent = state.taskReviewData ? " · 待确认" : (state.taskJob ? " · 进行中" : "");

    if (occupied) return;

    $("task-author").hidden = !state.taskCreation;
    $("task-run").hidden = state.taskCreation;
    $("task-new").hidden = state.taskCreation;

    if (state.taskCreation) {
      $("task-name").textContent = "新建或导入技能";
      $("task-version-pill").textContent = "待预览";
      $("task-description").textContent = "生成前先核对「本机待处理输入」与「发送给生成器的请求」。";
      $("task-archive").hidden = true;
      $("task-rollback").hidden = true;
      updateTaskRouteHint();
      return;
    }

    var item = selectedSkill() || shownSkills[0];
    if (!item) return;
    state.taskSelectedId = item.id || item.sig;
    $("task-name").textContent = item.name;
    $("task-version-pill").textContent = item.sig ? ("草稿 · " + item.expires_label) : item.version;
    $("task-description").textContent = item.description + (item.suggest_archive ? "（60 天未使用，建议归档）" : "");
    $("task-archive").hidden = !!(item.sig || item.builtin || !item.active);
    $("task-rollback").hidden = !item.rollback;
    if (!$("task-input").value) $("task-input").value = item.example || M.GIT_SAMPLE_LINES;
  }

  function updateTaskRouteHint() {
    var r = $("task-route").value;
    $("task-model-label").hidden = !(r === "ollama" || r === "strata");
    $("task-file").hidden = r !== "file";
    $("task-route-hint").textContent = r === "file"
      ? "仅导入不超过 64 KiB 的 Skill JSON。验收通过后由你决定安装。"
      : r === "manual"
        ? "不会自动启动 CLI。复制请求自行交给外部工具，再粘贴返回的 JSON。"
        : "仅发送任务规则与合成样例，本机待处理输入留在本地。";
  }

  function openTaskCreateChecklist() {
    state.taskCreation = true;
    $("task-contract").value = "module_checklist";
    $("task-input").value = M.GIT_SAMPLE_LINES;
    renderTaskLibrary();
  }

  $("task-toggle-hit-mode").addEventListener("click", function () {
    state.gitSkillInstalled = !state.gitSkillInstalled;
    if (!state.gitSkillInstalled && state.taskSelectedId === "git-module-checklist") {
      state.taskSelectedId = "refund-balance";
    }
    $("task-message").textContent = state.gitSkillInstalled
      ? "已恢复本地技能「Git 变更模块回归清单」。"
      : "已模拟本地未命中：搜索 Git 变更会引导到新建/导入流程。";
    renderTaskLibrary();
  });

  $("task-search").addEventListener("submit", function (e) {
    e.preventDefault();
    var q = $("task-query").value.trim().toLowerCase();
    if (!q) {
      $("task-match").textContent = "已显示全部本地能力。";
      return;
    }
    var pool = state.gitSkillInstalled
      ? state.skills
      : state.skills.filter(function (s) { return s.id !== "git-module-checklist"; });
    var hit = pool.find(function (s) {
      return s.name.toLowerCase().indexOf(q) !== -1 ||
        s.keywords.some(function (k) { return q.indexOf(k) !== -1; });
    });
    if (hit) {
      state.taskCreation = false;
      state.taskSelectedId = hit.id;
      $("task-match").textContent = "本地命中「" + hit.name + "」，全程留在本机、不调用模型。";
      renderTaskLibrary();
    } else {
      $("task-match").textContent = "本地未找到完全匹配的能力，已展开创建/导入表单（尚未调用模型）。";
      openTaskCreateChecklist();
    }
  });

  $("task-example").addEventListener("click", function () {
    $("task-input").value = M.GIT_SAMPLE_LINES;
  });
  $("task-new").addEventListener("click", function () {
    state.taskCreation = true;
    renderTaskLibrary();
  });
  $("task-back").addEventListener("click", function () {
    state.taskCreation = false;
    renderTaskLibrary();
  });
  $("task-route").addEventListener("change", updateTaskRouteHint);
  $("task-refresh").addEventListener("click", function () {
    $("task-message").textContent = "已刷新本地能力索引（模拟）。";
    renderTaskLibrary();
  });
  $("task-archive").addEventListener("click", function () {
    var item = selectedSkill();
    if (item && !item.sig) {
      item.active = false;
      $("task-message").textContent = "已归档「" + item.name + "」，重新验收后可恢复。";
      renderTaskLibrary();
    }
  });
  $("task-rollback").addEventListener("click", function () {
    var item = selectedSkill();
    if (item && item.rollback) {
      showConfirm({
        title: "测试稳定版 / 回滚确认",
        body: "当前版本 " + item.version + "，将对稳定版 " + item.rollback + " 重新执行独立验收，通过后才替换。",
        okText: "回滚并验收",
        onOk: function () {
          $("task-message").textContent = "已模拟回滚至 " + item.rollback + " 并通过验收。";
        }
      });
    }
  });

  // 运行本地已有能力
  $("task-run").addEventListener("click", function () {
    var raw = $("task-input").value || M.GIT_SAMPLE_LINES;
    var item = selectedSkill();
    startTaskProgress("正在本机执行「" + (item ? item.name : "任务") + "」…", function () {
      var res = M.computeModuleChecklist(raw);
      showTaskReview({
        mode: "local",
        verified: true,
        installable: false,
        title: (item ? item.name : "本地任务") + " · 本地执行完成",
        summary: "未调用模型 · 额外费用 ¥0.00 · 去重 " + res.duplicates_removed + " 行",
        output: res.modules.map(function (m) {
          return m.module + "（" + m.count + " 文件）：" + m.files.join(", ");
        }).join("\n"),
        checks: ["[通过] 仅读取当次粘贴输入", "[通过] 去重与排序结果一致", "[通过] 无网络、无写盘"]
      });
    });
  });

  // 路径 B1：预览请求 → 拒绝留草稿 或 确认生成 → 进度 → 独立验收
  $("task-preview").addEventListener("click", function () {
    var raw = $("task-input").value || M.GIT_SAMPLE_LINES;
    var route = $("task-route").value;
    var manual = route === "manual";
    var scenario = $("task-verify-scenario").value;
    var rev = clear($("task-review"));
    state.taskReviewData = { kind: "preview" };
    renderTaskLibrary();

    rev.appendChild(el("h3", "inline-card-title", manual ? "手动交接 · 确认请求" : "生成前预览 · 确认权限与范围"));
    rev.appendChild(el("p", "helper-text", "最多生成一次、失败最多自动修复一次（禁止加权限）。授权 5 分钟有效。"));

    var diff = el("div", "diff-grid");
    var left = el("div", "diff-box");
    left.append(el("span", "field-label", "本机待处理输入（不发送）"), el("pre", "code-block", raw));
    var right = el("div", "diff-box");
    right.append(el("span", "field-label", "发送给生成器的内容"),
      el("pre", "code-block", "任务目标：module_checklist\n规则：路径去重、按模块排序\n样例：synthetic/demo.txt\n费用上限：¥0.00（本机/手动）"));
    diff.append(left, right);
    rev.appendChild(diff);

    var manualArea;
    if (manual) {
      manualArea = el("textarea", "text-input mono");
      manualArea.rows = 3;
      manualArea.placeholder = "手动交接：请在此粘贴外部工具返回的技能 JSON（模拟可直接点击确认）";
      rev.appendChild(manualArea);
    }

    var acts = el("div", "row-wrap");
    var confirmBtn = el("button", "btn-primary", manual ? "允许本次测试" : "确认本次生成和测试");
    confirmBtn.type = "button";
    confirmBtn.onclick = function () {
      state.taskReviewData = null;
      startTaskProgress(
        scenario === "fix_pass"
          ? "第 1 次验收未通过 → 自动修复 1 次（不加权限）…"
          : "正在独立沙箱中验收生成结果…",
        function () {
          var res = M.computeModuleChecklist(raw);
          var ok = scenario !== "fix_fail";
          showTaskReview({
            mode: "author",
            verified: ok,
            installable: ok,
            title: ok
              ? (scenario === "fix_pass" ? "自动修复 1 次后验收通过" : "已通过独立验收")
              : "修复 1 次后仍验收失败（禁止安装）",
            summary: ok
              ? "通过 3 项 · 失败 0 项 · 新增权限：无"
              : "通过 1 项 · 失败 2 项 · 未扩大权限，禁止安装",
            output: ok
              ? res.modules.map(function (m) { return m.module + "（" + m.count + " 文件）：" + m.files.join(", "); }).join("\n")
              : "错误摘要：模块分组键排序不稳定（合成失败演示）。",
            checks: ok
              ? ["[通过] 去重断言", "[通过] 排序断言", "[通过] 零额外权限"]
              : ["[通过] 空输入保护", "[失败] 去重断言", "[失败] 排序断言"]
          });
        }
      );
    };
    var cancelBtn = el("button", "btn-secondary", "拒绝（保留草稿）");
    cancelBtn.type = "button";
    cancelBtn.onclick = function () {
      state.taskReviewData = null;
      $("task-message").textContent = "已取消生成预览，未调用模型，输入已保留。";
      renderTaskLibrary();
    };
    acts.append(confirmBtn, cancelBtn);
    rev.appendChild(acts);
  });

  function startTaskProgress(stageText, doneFn) {
    state.taskJob = { id: "job-" + Date.now() };
    state.taskPollFailed = false;
    $("task-stage").textContent = stageText;
    $("task-progress-fill").style.width = "30%";
    $("task-poll-retry").hidden = true;
    $("task-message").textContent = "";
    renderTaskLibrary();

    var pct = 30;
    state.taskTimer = setInterval(function () {
      if (state.taskPollFailed) return;
      pct += 24;
      $("task-progress-fill").style.width = Math.min(100, pct) + "%";
      if (pct >= 100) {
        clearInterval(state.taskTimer);
        state.taskTimer = null;
        state.taskJob = null;
        doneFn();
      }
    }, state.reducedMotion ? 10 : 520);
  }

  $("task-cancel").addEventListener("click", function () {
    if (state.taskTimer) clearInterval(state.taskTimer);
    state.taskTimer = null;
    state.taskJob = null;
    $("task-message").textContent = "任务已取消（若曾有外部动作发出，取消不能保证撤销已发生的动作）。";
    renderTaskLibrary();
  });

  $("task-sim-poll-err").addEventListener("click", function () {
    state.taskPollFailed = true;
    $("task-stage").textContent = "暂时无法读取任务进度（轮询异常，任务可能仍在运行）";
    $("task-poll-retry").hidden = false;
  });
  $("task-poll-retry").addEventListener("click", function () {
    state.taskPollFailed = false;
    $("task-stage").textContent = "已恢复进度查询，继续等待结果…";
    $("task-poll-retry").hidden = true;
  });

  function showTaskReview(r) {
    state.taskReviewData = r;
    var rev = clear($("task-review"));
    var head = el("div", "row-between");
    head.appendChild(el("h3", "inline-card-title", r.title));
    head.appendChild(pill(r.verified ? "验收通过" : "验收失败", r.verified ? "success" : "danger"));
    rev.appendChild(head);
    rev.appendChild(el("p", "helper-text", r.summary));
    rev.appendChild(el("pre", "code-block", r.output));

    var detail = el("details", "sub-details");
    detail.appendChild(el("summary", "", "查看验收明细与来源"));
    var db = el("div", "sub-details-body");
    db.appendChild(el("pre", "code-block", r.checks.join("\n")));
    detail.appendChild(db);
    rev.appendChild(detail);

    var acts = el("div", "row-wrap");
    if (r.verified) {
      var onceBtn = el("button", "btn-primary btn-compact", "确认结果，仅用一次");
      onceBtn.id = "task-once";
      onceBtn.type = "button";
      onceBtn.onclick = function () {
        state.taskReviewData = null;
        $("task-message").textContent = "本次任务结果已确认（未安装）。";
        renderTaskLibrary();
      };
      acts.appendChild(onceBtn);
    }
    if (r.installable) {
      var instBtn = el("button", "btn-secondary btn-compact", "确认安装并本地复用");
      instBtn.id = "task-install";
      instBtn.type = "button";
      instBtn.onclick = function () {
        state.gitSkillInstalled = true;
        state.taskSelectedId = "git-module-checklist";
        state.taskCreation = false;
        state.taskReviewData = null;
        $("task-message").textContent = "已模拟安装，下次可在本地直接复用（无需模型）。";
        renderTaskLibrary();
      };
      acts.appendChild(instBtn);

      var draftBtn = el("button", "btn-secondary btn-compact", "保留草稿 7 天");
      draftBtn.type = "button";
      draftBtn.onclick = function () {
        state.taskReviewData = null;
        $("task-message").textContent = "已保留草稿 7 天（草稿不会直接运行）。";
        renderTaskLibrary();
      };
      acts.appendChild(draftBtn);
    }
    if (r.verified) {
      var expBtn = el("button", "btn-ghost btn-xs", "另行授权导出 JSON");
      expBtn.type = "button";
      expBtn.onclick = function () { openExportConfirm(r.output); };
      acts.appendChild(expBtn);
    }
    var disBtn = el("button", "btn-ghost btn-xs", "丢弃");
    disBtn.type = "button";
    disBtn.onclick = function () {
      state.taskReviewData = null;
      $("task-message").textContent = "已丢弃本次结果。";
      renderTaskLibrary();
    };
    acts.appendChild(disBtn);
    rev.appendChild(acts);
    renderTaskLibrary();
  }

  /* ==================== 设置页 7 大项折叠 + 搜索直达 + 校验定位 ==================== */
  var SETTINGS_GROUPS = [
    {
      id: "models", title: "模型与费用", note: "免费上限、仅本地、模型池、直连服务",
      icon: "M4 7l8-4 8 4-8 4z M4 12l8 4 8-4 M4 17l8 4 8-4",
      items: ["route-settings", "settings-connection"],
      state: function () {
        var f = $("cfg-route-free").checked;
        var l = $("cfg-route-local").checked;
        var p = state.models.filter(function (m) { return m.authorized; }).length;
        return [f ? "免费 ¥0.00" : "自定费用", l ? "仅本地" : "可云端", p + " 已授权"].join(" · ");
      }
    },
    {
      id: "tools", title: "工具与权限", note: "Agent/CLI 中心、授权台账、MCP 远程控制",
      icon: "M9 4v5m6-5v5M6 9h12v3a6 6 0 0 1-12 0zM12 18v3",
      items: ["settings-cli", "settings-agents", "settings-control"],
      state: function () {
        var exec = state.connectors.filter(function (c) { return c.status === "executable" || c.status === "replied"; }).length;
        var auth = state.connectors.filter(function (c) { return c.status === "auth_required"; }).length;
        return "原型 · " + exec + " 模拟可跑 · " + auth + " 需登录";
      }
    },
    {
      id: "pet", title: "外观与互动", note: "明暗主题、字号、灰色方块尺寸、互动",
      icon: "M12 3a9 9 0 1 0 9 9c0-3-2-4-4-4h-2a2 2 0 0 1-2-2V4a1 1 0 0 0-1-1z",
      items: ["settings-display", "settings-touch"],
      state: function () {
        return ($("cfg-theme").value === "light" ? "浅色" : "深色") + " · " + $("cfg-font-scale").value + "% · 方块";
      }
    },
    {
      id: "audio", title: "语音与听写", note: "播报开关、翻译、麦克风与唤醒词",
      icon: "M4 10v4m4-8v12m4-15v18m4-14v10m4-7v4",
      items: ["settings-speech", "settings-voice"],
      state: function () {
        var t = $("cfg-tts-enabled").checked;
        var v = $("cfg-voice-enabled").checked;
        return t && v ? "播报 + 听写" : t ? "仅播报开" : v ? "仅听写开" : "已关闭";
      }
    },
    {
      id: "privacy", title: "视觉与记忆", note: "屏幕观察、观察范围、整理与检索",
      icon: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12 M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
      items: ["settings-vision", "settings-memory"],
      state: function () {
        return ($("cfg-watcher-enabled").checked ? "观察开" : "观察关") + " · " + ($("cfg-mem-enabled").checked ? "记忆开" : "记忆关");
      }
    },
    {
      id: "messages", title: "消息接入", note: "QQ 与 OneBot 通道、账号白名单",
      icon: "M5 5h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9l-5 3v-3a2 2 0 0 1-1-2V7a2 2 0 0 1 2-2",
      items: ["settings-onebot"],
      state: function () {
        return $("cfg-onebot-enabled").checked ? "已开启" : "已关闭";
      }
    },
    {
      id: "checks", title: "检测与更新", note: "手动连接检查、试听和版本检查",
      icon: "M4 11a8 8 0 0 1 14-4l2 2M20 4v5h-5M20 13a8 8 0 0 1-14 4l-2-2M4 20v-5h5",
      items: ["settings-checks-box"],
      state: function () { return state.probeText; }
    }
  ];

  function renderModelPool() {
    var host = clear($("route-pool"));
    state.models.forEach(function (m, idx) {
      var card = el("details", "route-entry");
      var sum = el("summary");
      var head = el("div", "route-entry-head");
      head.appendChild(el("span", "route-entry-name", (idx + 1) + ". " + m.model));
      var badges = el("div", "row-wrap");
      badges.append(
        pill("已登记", ""),
        pill(m.authorized ? "已授权" : "未授权", m.authorized ? "success" : "warning"),
        pill(m.loaded ? "已加载" : "未加载", m.loaded ? "info" : "")
      );
      if (m.used_this_turn) badges.appendChild(pill("本轮已使用", "primary"));
      head.appendChild(badges);
      sum.appendChild(head);
      sum.appendChild(el("span", "helper-text", M.BILLING_LABELS[m.billing] + (m.billing === "free_quota" && !m.quota_verifiable ? " · 额度不可核验，免费模式跳过" : "")));

      var body = el("div", "route-entry-body");
      // 授权确认之前先明确用途、计费、隐私影响、按需加载
      var pre = el("div", "auth-prebox");
      pre.textContent = "用途：" + m.uses.map(function (u) { return M.PURPOSE_LABELS[u] || u; }).join(" / ")
        + "  |  计费：" + M.BILLING_LABELS[m.billing]
        + "  |  隐私：" + m.privacy_note
        + "  |  按需加载：" + (m.allow_load ? "允许（占用内存）" : "不允许");
      body.appendChild(pre);

      var authLabel = el("label", "checkbox-row");
      var ck = el("input");
      ck.type = "checkbox";
      ck.checked = m.authorized;
      ck.onchange = function () {
        m.authorized = ck.checked;
        markDirty("model-" + m.id);
        renderModelPool();
        renderRouteSummary();
      };
      authLabel.append(ck, el("span", "", "我已确认计费方式与隐私影响，授权上述用途"));
      body.appendChild(authLabel);

      var acts = el("div", "row-wrap");
      if (m.protocol === "ollama_chat" && m.billing === "local") {
        var loadCk = el("label", "checkbox-row");
        var lc = el("input");
        lc.type = "checkbox";
        lc.checked = m.allow_load;
        lc.onchange = function () { m.allow_load = lc.checked; markDirty("load-" + m.id); renderModelPool(); };
        loadCk.append(lc, el("span", "", "允许按需加载"));
        acts.appendChild(loadCk);
      }
      var up = el("button", "btn-secondary btn-xs", "上移");
      up.type = "button";
      up.disabled = idx === 0;
      up.onclick = function () { var t = state.models[idx - 1]; state.models[idx - 1] = m; state.models[idx] = t; markDirty("pool-order"); renderModelPool(); };
      var rm = el("button", "btn-ghost btn-xs", "移除");
      rm.type = "button";
      rm.onclick = function () { state.models.splice(idx, 1); markDirty("pool-rm"); renderModelPool(); renderRouteSummary(); };
      acts.append(up, rm);
      body.appendChild(acts);

      card.append(sum, body);
      host.appendChild(card);
    });

    var clsSel = clear($("cfg-route-classifier"));
    clsSel.appendChild(new Option("关闭 · 仅使用本地规则", ""));
    state.models.filter(function (m) {
      return m.authorized && m.billing === "local" && m.uses.indexOf("classifier") !== -1;
    }).forEach(function (m) {
      clsSel.appendChild(new Option(m.model, m.id));
    });

    $("cfg-route-status").textContent = [
      $("cfg-route-free").checked ? "额外 API 费用上限 ¥0.00" : "允许已授权付费服务",
      $("cfg-route-local").checked ? "推理仅限本机" : "允许已授权云端",
      state.models.length + " 个已登记配置"
    ].join(" · ");
  }

  function renderCliCenter() {
    var host = clear($("cli-settings"));
    var connWrap = el("div", "connector-list");
    state.connectors.forEach(function (c) {
      var meta = M.CLI_STATUS_META[c.status] || M.CLI_STATUS_META.untested;
      var tone = meta.tone === "error" ? "danger" : (meta.tone === "neutral" ? "" : meta.tone);
      var row = el("div", "connector-row");
      var top = el("div", "row-between");
      top.appendChild(el("strong", "", c.name));
      var rightBadges = el("div", "row-wrap");
      rightBadges.append(pill(meta.label, tone), pill("待接入", "proto"));
      top.appendChild(rightBadges);
      row.appendChild(top);
      row.appendChild(el("p", "helper-text", c.detail + " 费用说明：" + c.cost_note));
      row.appendChild(el("p", "helper-text", "下一步：" + c.next_step));

      var acts = el("div", "row-wrap");
      var probeBtn = el("button", "btn-secondary btn-xs", "手动检测");
      probeBtn.type = "button";
      probeBtn.onclick = function () {
        c.detected_at = "刚刚手动模拟";
        if (c.status === "untested") c.status = "discovered";
        else if (c.status === "discovered") c.status = "connected";
        renderCliCenter();
        if (settingsController) settingsController.update();
      };
      acts.appendChild(probeBtn);
      if (c.status === "executable") {
        var demoBtn = el("button", "btn-ghost btn-xs", "模拟提议调用");
        demoBtn.type = "button";
        demoBtn.onclick = function () { switchTab("chat", false); runPathB2InChat(); };
        acts.appendChild(demoBtn);
      }
      row.appendChild(acts);
      connWrap.appendChild(row);
    });
    host.appendChild(connWrap);

    // 权限授权台账（按插件 / 按次 / 按目录 + 4 类动作独立）
    host.appendChild(el("hr", "divider"));
    host.appendChild(el("strong", "sub-title", "授权台账（按插件 / 按次 / 按目录 · 可随时撤销）"));
    if (!state.grants.length) {
      host.appendChild(el("p", "helper-text", "当前没有任何持续或临时授权，缺失授权时默认拒绝。"));
    } else {
      state.grants.forEach(function (g, i) {
        var item = el("div", "grant-item");
        var left = el("div", "", "");
        left.style.flex = "1 1 180px";
        left.style.minWidth = "0";
        var titleRow = el("div", "row-wrap");
        titleRow.append(pill(g.scope_type, "info"), pill(g.action_kind, ""), el("strong", "", g.target));
        left.append(titleRow, el("p", "helper-text", g.note + " · 有效期：" + g.expiry));
        var rev = el("button", "btn-danger btn-xs", "撤销授权");
        rev.type = "button";
        rev.onclick = function () { state.grants.splice(i, 1); renderCliCenter(); };
        item.append(left, rev);
        host.appendChild(item);
      });
    }
  }

  function buildSettingsAccordion() {
    var form = $("config-wizard-form");
    var host = $("settings-sections");
    var search = $("settings-search");
    var hitsBox = $("settings-search-hits");

    var fieldIndex = [];
    var groups = SETTINGS_GROUPS.map(function (g) {
      var box = el("details");
      box.name = "settings-group";
      box.id = "group-" + g.id;

      var summary = el("summary");
      var iconBox = el("span", "settings-icon-box");
      var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("viewBox", "0 0 24 24");
      svg.setAttribute("aria-hidden", "true");
      var path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("d", g.icon);
      svg.appendChild(path);
      iconBox.appendChild(svg);

      var labelCol = el("span", "settings-label-col");
      labelCol.append(el("span", "settings-title", g.title), el("span", "settings-hint", g.note));
      var stateWrap = el("span", "settings-state-wrap");
      var stateTag = el("span", "settings-state");
      stateWrap.appendChild(stateTag);
      summary.append(iconBox, labelCol, stateWrap, el("span", "settings-chevron"));

      var body = el("div", "settings-body");
      g.items.forEach(function (id) {
        var node = $(id);
        if (node) body.appendChild(node);
      });
      box.append(summary, body);
      host.appendChild(box);

      // 只索引标题与说明文字，不索引密钥/路径/动态值
      var labels = Array.prototype.slice.call(body.querySelectorAll("legend, label .field-label, .checkbox-row > span"));
      labels.forEach(function (lbl) {
        var t = (lbl.textContent || "").trim();
        if (!t) return;
        fieldIndex.push({ groupId: g.id, groupTitle: g.title, label: t, target: lbl.closest("label, fieldset") || box });
      });

      var words = [g.title, g.note].concat(labels.map(function (l) { return l.textContent; })).join(" ").toLowerCase();
      return { id: g.id, title: g.title, box: box, stateTag: stateTag, stateFn: g.state, words: words };
    });

    function update() {
      groups.forEach(function (g) { g.stateTag.textContent = g.stateFn(); });
      var dirtyCount = Object.keys(state.dirtyFields).length;
      if (dirtyCount > 0) {
        $("cfg-status-pill").className = "pill pill--warning";
        $("cfg-status-pill").textContent = "有 " + dirtyCount + " 项未保存";
      } else {
        $("cfg-status-pill").className = "pill pill--success";
        $("cfg-status-pill").textContent = "已同步";
      }
    }

    function jumpTo(groupId, targetEl) {
      var box = $("group-" + groupId);
      if (!box) return;
      box.hidden = false;
      box.open = true;
      setTimeout(function () {
        if (targetEl && typeof targetEl.scrollIntoView === "function") {
          targetEl.scrollIntoView({ block: "center", behavior: state.reducedMotion ? "auto" : "smooth" });
          targetEl.classList.remove("field-focus-flash");
          void targetEl.offsetWidth;
          targetEl.classList.add("field-focus-flash");
          var focusable = targetEl.querySelector("input, select, textarea, button");
          if (focusable) focusable.focus();
        }
      }, 30);
    }

    function filter() {
      var q = search.value.trim().toLowerCase();
      $("settings-search-clear").hidden = !q;
      var visible = 0;
      groups.forEach(function (g) {
        g.box.hidden = !!q && g.words.indexOf(q) === -1;
        if (!g.box.hidden) visible += 1;
      });
      $("settings-empty").hidden = visible > 0;

      clear(hitsBox);
      if (!q) {
        hitsBox.hidden = true;
        return;
      }
      var hits = fieldIndex.filter(function (f) { return f.label.toLowerCase().indexOf(q) !== -1; }).slice(0, 6);
      hitsBox.hidden = !hits.length;
      hits.forEach(function (h) {
        var chip = el("button", "hit-chip", h.groupTitle + " › " + h.label.slice(0, 18));
        chip.type = "button";
        chip.onclick = function () { jumpTo(h.groupId, h.target); };
        hitsBox.appendChild(chip);
      });
    }

    search.addEventListener("input", filter);
    search.addEventListener("keydown", function (e) {
      if (e.key === "Enter") {
        e.preventDefault();
        var first = groups.find(function (g) { return !g.box.hidden; });
        if (first) first.box.open = true;
      }
    });
    $("settings-search-clear").addEventListener("click", function () { search.value = ""; filter(); search.focus(); });
    $("settings-empty-clear").addEventListener("click", function () { search.value = ""; filter(); search.focus(); });

    form.addEventListener("change", function (e) {
      if (e.target.id === "settings-search") return;
      if (e.target.id === "cfg-theme") state.theme = e.target.value;
      if (e.target.id === "cfg-font-scale") state.scale = Number(e.target.value) / 100;
      if (e.target.id === "cfg-reduced-motion") state.reducedMotion = e.target.checked;
      if (e.target.id === "cfg-mode") state.mode = e.target.value;
      if (e.target.id === "cfg-route-free") state.freeGlobal = e.target.checked;
      if (e.target.id === "cfg-route-local") state.localGlobal = e.target.checked;
      if (e.target.id === "cfg-route-sub") state.allowSub = e.target.checked;
      markDirty(e.target.id || "field");
      applyAppearance();
      renderModelPool();
      renderRouteSummary();
      update();
    });

    form.addEventListener("input", function (e) {
      if (e.target.id === "cfg-display-size") $("cfg-display-size-val").textContent = e.target.value + "%";
      if (e.target.id === "cfg-tts-volume") $("cfg-tts-volume-val").textContent = e.target.value + "%";
      if (e.target.id === "cfg-font-scale") $("cfg-font-scale-val").textContent = e.target.value + "%";
    });

    // 保存校验与出错精确定位
    function clearErrors() {
      form.querySelectorAll(".field-error-highlight").forEach(function (n) { n.classList.remove("field-error-highlight"); });
      ["cfg-direct-base-error", "cfg-mcp-port-error"].forEach(function (id) {
        $(id).hidden = true;
        $(id).textContent = "";
      });
    }

    form.addEventListener("submit", function (e) {
      e.preventDefault();
      clearErrors();
      var base = $("cfg-direct-base").value.trim();
      var port = Number($("cfg-mcp-port").value);
      if (base && !/^https?:\/\//i.test(base)) {
        search.value = ""; filter();
        var err1 = $("cfg-direct-base-error");
        err1.textContent = "保存失败：直连地址必须以 http:// 或 https:// 开头。";
        err1.className = "helper-text helper-text--error";
        err1.hidden = false;
        var grp1 = $("cfg-direct-base").closest("label");
        grp1.classList.add("field-error-highlight");
        $("cfg-status-pill").className = "pill pill--danger";
        $("cfg-status-pill").textContent = "保存失败";
        $("cfg-feedback").textContent = "已定位到「模型与费用 › 直连 API Base URL」，请修正后重试。";
        jumpTo("models", grp1);
        return;
      }
      if (isNaN(port) || port < 0 || port > 65535) {
        search.value = ""; filter();
        var err2 = $("cfg-mcp-port-error");
        err2.textContent = "保存失败：MCP 端口需在 0–65535 之间。";
        err2.className = "helper-text helper-text--error";
        err2.hidden = false;
        var grp2 = $("cfg-mcp-port").closest("label");
        grp2.classList.add("field-error-highlight");
        $("cfg-status-pill").className = "pill pill--danger";
        $("cfg-status-pill").textContent = "保存失败";
        $("cfg-feedback").textContent = "已定位到「工具与权限 › 监听端口」，请修正后重试。";
        jumpTo("tools", grp2);
        return;
      }
      $("cfg-status-pill").className = "pill pill--info";
      $("cfg-status-pill").textContent = "保存中…";
      setTimeout(function () {
        state.dirtyFields = Object.create(null);
        $("cfg-feedback").textContent = "已模拟保存设置（未写入真实 config.json）。";
        update();
      }, state.reducedMotion ? 10 : 280);
    });

    $("btn-cfg-reload").addEventListener("click", function () {
      var dirtyCount = Object.keys(state.dirtyFields).length;
      if (dirtyCount > 0) {
        showConfirm({
          title: "重新读取将覆盖未保存改动",
          body: "当前有 " + dirtyCount + " 项尚未保存，确定放弃并重新读取吗？",
          okText: "放弃改动并读取",
          onOk: function () {
            state.dirtyFields = Object.create(null);
            clearErrors();
            $("cfg-direct-base").value = "http://127.0.0.1:11434";
            $("cfg-mcp-port").value = "8765";
            $("cfg-feedback").textContent = "已重新读取脱敏配置（模拟）。";
            update();
          }
        });
      } else {
        $("cfg-feedback").textContent = "已重新读取脱敏配置（模拟）。";
      }
    });

    document.querySelectorAll("[data-probe]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        state.probeText = "已检测 · 模拟完成";
        $("wizard-probe-result").textContent = "手动执行：" + btn.dataset.probe + " → 模拟结果通过（未实际联网或出声）。";
        update();
      });
    });

    return {
      update: update,
      open: function (id) { search.value = ""; filter(); jumpTo(id, $("group-" + id)); },
      simulateSaveError: function () {
        $("cfg-direct-base").value = "bad-url-missing-scheme";
        markDirty("cfg-direct-base");
        switchTab("wizard", false);
        form.requestSubmit();
      }
    };
  }

  function markDirty(key) {
    state.dirtyFields[key] = true;
  }

  /* ==================== 养成 / 记忆 / 诊断插件 ==================== */
  function renderGrowth() {
    var g = M.GROWTH_DATA;
    $("growth-affection-value").textContent = String(g.affection);
    $("growth-tier-badge").textContent = g.tier_name;
    $("growth-tier-desc").textContent = g.tier_desc;
    $("growth-next-stage-text").textContent = "下一阶段：" + g.next_tier + "（还差 " + g.next_need + " 点）";
    $("growth-stage-range-label").textContent = g.range_label;
    $("growth-stage-progress-fill").style.width = g.stage_percent + "%";
    $("growth-companion-days").textContent = g.companion_days + " 天";
    $("growth-streak-days").textContent = g.streak_days + " 天";
    $("growth-daily-gain").textContent = g.daily_gain + " / " + g.daily_cap;
    $("growth-today-counts").textContent = "聊天 " + g.chats_today + " 次 · 摸头 " + g.pets_today + " 次";

    var track = clear($("growth-tiers-track"));
    g.tiers.forEach(function (t) {
      var cls = "stage-node" + (t.idx < g.tier_index ? " stage-node--done" : (t.idx === g.tier_index ? " stage-node--current" : ""));
      var li = el("li", cls);
      li.append(el("div", "", t.name), el("div", "mono", t.min + "+"));
      track.appendChild(li);
    });

    var vitals = clear($("growth-vitals-list"));
    [["饱腹", g.satiety, "progress-fill--warn"], ["活力", g.energy, "progress-fill--ok"], ["心情", g.happiness, "progress-fill--accent"]].forEach(function (v) {
      var wrap = el("div", "", "");
      wrap.style.display = "flex";
      wrap.style.flexDirection = "column";
      wrap.style.gap = "4px";
      var h = el("div", "row-between");
      h.append(el("span", "field-label", v[0]), el("span", "helper-text mono", v[1] + " / 100"));
      var bar = el("div", "progress-track");
      var fill = el("div", "progress-fill " + v[2]);
      fill.style.width = v[1] + "%";
      bar.appendChild(fill);
      wrap.append(h, bar);
      vitals.appendChild(wrap);
    });

    var care = clear($("growth-care-grid"));
    [["feed", "喂食", "补充饱腹 · 最多 +2 好感"], ["play", "陪玩", "提升心情 · 最多 +2 好感"], ["rest", "休息", "恢复活力 · 最多 +2 好感"]].forEach(function (c) {
      var done = !!state.careDone[c[0]];
      var btn = el("button", "care-btn" + (done ? " care-btn--done" : ""));
      btn.type = "button";
      btn.disabled = done;
      btn.append(el("strong", "", c[1]), el("span", "helper-text", done ? "今日已完成（模拟）" : c[2]));
      btn.onclick = function () {
        state.careDone[c[0]] = true;
        $("growth-care-feedback").textContent = "已完成「" + c[1] + "」（合成模拟反馈）。";
        renderGrowth();
      };
      care.appendChild(btn);
    });
  }

  function renderMemory() {
    var list = clear($("mem-content-list"));
    var tab = state.memSubtab;
    document.querySelectorAll("[data-mem-subtab]").forEach(function (b) {
      b.classList.toggle("subtab-btn--active", b.dataset.memSubtab === tab);
    });
    if (tab === "profile") {
      M.MEMORY_DATA.profile.forEach(function (p) {
        var card = el("div", "memory-item");
        var top = el("div", "row-between");
        top.append(el("strong", "", p.label), pill(p.locked ? "已锁定" : "可整理", p.locked ? "info" : ""));
        card.append(top, el("p", "helper-text", p.value));
        list.appendChild(card);
      });
    } else if (tab === "stream") {
      M.MEMORY_DATA.stream.forEach(function (m) {
        var card = el("div", "memory-item");
        var top = el("div", "row-between");
        top.append(pill(m.kind + " · 重要度 " + m.importance, ""), m.pinned ? pill("已钉选", "primary") : el("span", "", ""));
        card.append(top, el("p", "helper-text", m.content));
        list.appendChild(card);
      });
    } else if (tab === "diary") {
      M.MEMORY_DATA.diary.forEach(function (d) {
        var card = el("div", "memory-item");
        card.append(el("strong", "", d.date + " · " + d.title + "（" + d.mood + "）"), el("p", "helper-text", d.content));
        list.appendChild(card);
      });
    } else if (tab === "lorebook") {
      M.MEMORY_DATA.lorebook.forEach(function (l) {
        var card = el("div", "memory-item");
        card.append(el("strong", "", l.title + " · 优先级 " + l.priority), el("p", "helper-text", "触发词：" + l.keywords), el("p", "helper-text", l.content));
        list.appendChild(card);
      });
    } else {
      M.MEMORY_DATA.foresight.forEach(function (f) {
        var card = el("div", "memory-item");
        card.append(el("strong", "", f.content), el("p", "helper-text", "时间：" + f.due));
        list.appendChild(card);
      });
    }
  }

  document.querySelectorAll("[data-mem-subtab]").forEach(function (btn) {
    btn.addEventListener("click", function () { state.memSubtab = btn.dataset.memSubtab; renderMemory(); });
  });
  $("btn-mem-consolidate").addEventListener("click", function () { $("mem-feedback").textContent = "已模拟触发空闲记忆整理（无真实模型调用）。"; });
  $("btn-mem-export").addEventListener("click", function () { $("mem-feedback").textContent = "Markdown 预览仅展示合成记忆，不导出真实文件。"; });

  function renderPlugins() {
    var list = clear($("plugin-list"));
    state.plugins.forEach(function (p) {
      var card = el("div", "plugin-item");
      var top = el("div", "row-between");
      top.appendChild(el("strong", "", p.name + " · " + p.version));
      var badges = el("div", "row-wrap");
      badges.append(pill(p.api, ""), pill(p.archived ? "已归档" : (p.enabled ? "已启用" : "已停用"), p.enabled ? "success" : "warning"));
      if (p.update_available) badges.appendChild(pill("可更新至 " + p.update_available, "info"));
      top.appendChild(badges);
      card.appendChild(top);
      card.appendChild(el("p", "helper-text", p.note));

      if (p.cli_audit) {
        var det = el("details", "sub-details");
        det.appendChild(el("summary", "", "CLI 审核参数"));
        var db = el("div", "sub-details-body");
        db.appendChild(el("pre", "code-block", JSON.stringify(p.cli_audit, null, 2)));
        det.appendChild(db);
        card.appendChild(det);
      }

      var acts = el("div", "row-wrap");
      var toggle = el("button", "btn-secondary btn-xs", p.enabled ? "停用" : "启用");
      toggle.type = "button";
      toggle.onclick = function () {
        p.enabled = !p.enabled;
        $("plugin-status").textContent = "已模拟" + (p.enabled ? "启用" : "停用") + "「" + p.name + "」。";
        renderPlugins();
      };
      acts.appendChild(toggle);
      if (p.update_available) {
        var upd = el("button", "btn-secondary btn-xs", "逐个更新至 " + p.update_available);
        upd.type = "button";
        upd.onclick = function () {
          p.rollback = p.version;
          p.version = p.update_available;
          p.update_available = null;
          $("plugin-status").textContent = "已模拟更新「" + p.name + "」至 " + p.version + "（保留回滚）。";
          renderPlugins();
        };
        acts.appendChild(upd);
      }
      if (p.rollback) {
        var rb = el("button", "btn-ghost btn-xs", "回滚至 " + p.rollback);
        rb.type = "button";
        rb.onclick = function () {
          var prev = p.rollback;
          p.rollback = p.version;
          p.version = prev;
          $("plugin-status").textContent = "已模拟回滚「" + p.name + "」至 " + prev + "。";
          renderPlugins();
        };
        acts.appendChild(rb);
      }
      card.appendChild(acts);
      list.appendChild(card);
    });
  }

  function renderDoctor() {
    var list = clear($("doctor-list"));
    M.DOCTOR_REPORT.checks.forEach(function (c) {
      var row = el("div", "doctor-item");
      var left = el("div", "", "");
      left.style.flex = "1 1 200px";
      left.style.minWidth = "0";
      left.append(el("strong", "", c.name), el("p", "helper-text", c.detail));
      var tone = c.status === "ready" ? "success" : (c.status === "missing" ? "warning" : "danger");
      row.append(left, pill(c.status, tone));
      list.appendChild(row);
    });
  }

  $("install-plugin").addEventListener("click", function () {
    $("plugin-status").textContent = "原型仅演示安装审核流程，不加载外部文件或代码。";
  });
  $("check-plugins").addEventListener("click", function () {
    $("plugin-status").textContent = "已检查本地模拟更新清单，发现 2 个可逐个更新项。";
  });
  $("btn-run-doctor").addEventListener("click", function () {
    renderDoctor();
    $("plugin-status").textContent = "已刷新合成诊断报告（不读取本机凭据或环境变量）。";
  });

  /* ==================== 独立控制条 & 评审台 postMessage 联动 ==================== */
  function runScenario(name) {
    closeDialog($("route-dialog"));
    closeDialog($("tool-approval-dialog"));
    closeDialog($("confirm-dialog"));
    if (name === "chat") {
      state.ipcConnected = true;
      state.messages = [];
      renderIpcHeader();
      renderRouteSummary();
      switchTab("chat", false);
      renderTimeline();
    } else if (name === "ime_stream") {
      state.ipcConnected = true;
      state.messages = [];
      switchTab("chat", false);
      state.simImeComposing = true;
      $("btn-sim-ime").setAttribute("aria-pressed", "true");
      updateImePill();
      $("chat-input").value = "huiguiqingdan";
      startStreamingReply("帮我快速梳理这轮改版的重点");
    } else if (name === "path_a") {
      state.ipcConnected = true;
      state.messages = [];
      switchTab("chat", false);
      runPathAInChat();
    } else if (name === "path_b1") {
      state.gitSkillInstalled = false;
      switchTab("tasks", false);
      openTaskCreateChecklist();
    } else if (name === "path_b2") {
      state.ipcConnected = true;
      state.messages = [];
      switchTab("chat", false);
      runPathB2InChat();
      setTimeout(function () { openToolApprovalDialog($("route-open")); }, 60);
    } else if (name === "faults") {
      state.ipcConnected = false;
      renderIpcHeader();
      renderRouteSummary();
      switchTab("chat", false);
      $("chat-input").value = "断连测试：这条中文草稿应该被保留";
      $("composer-feedback").textContent = "已模拟 IPC 断连，草稿保留未丢失。";
    } else if (name === "settings") {
      switchTab("wizard", false);
      settingsController.open("models");
    } else if (name === "settings_closed") {
      switchTab("wizard", false);
      document.querySelectorAll("#settings-sections > details").forEach(function (d) { d.open = false; });
    } else if (name === "settings_tools") {
      switchTab("wizard", false);
      settingsController.open("tools");
    } else if (name === "settings_error") {
      settingsController.simulateSaveError();
    } else if (name === "router") {
      switchTab("chat", false);
      openRouteDialog();
    } else if (name === "growth") {
      switchTab("growth", false);
    } else if (name === "doctor") {
      switchTab("doctor", false);
    }
  }

  $("sa-path-a").addEventListener("click", function () { runScenario("path_a"); });
  $("sa-path-b1").addEventListener("click", function () { runScenario("path_b1"); });
  $("sa-path-b2").addEventListener("click", function () { runScenario("path_b2"); });
  $("sa-error-save").addEventListener("click", function () { runScenario("settings_error"); });
  $("sa-toggle-ipc").addEventListener("click", function () {
    state.ipcConnected = !state.ipcConnected;
    renderIpcHeader();
    renderRouteSummary();
  });

  window.addEventListener("message", function (ev) {
    var d = ev.data;
    if (!d || typeof d !== "object" || d.source !== "meapet-review") return;
    if (d.theme) state.theme = d.theme;
    if (typeof d.scale === "number") state.scale = d.scale;
    if (typeof d.reducedMotion === "boolean") state.reducedMotion = d.reducedMotion;
    applyAppearance();
    if (d.scenario) runScenario(d.scenario);
  });

  /* ==================== 初始化 ==================== */
  renderModelPool();
  renderCliCenter();
  settingsController = buildSettingsAccordion();
  renderIpcHeader();
  renderRouteSummary();
  renderTimeline();
  renderGrowth();
  renderMemory();
  renderPlugins();
  renderDoctor();
  updateTaskRouteHint();
  applyAppearance();

  var params = new URLSearchParams(window.location.search);
  if (params.get("embed") === "1") $("standalone-bar").hidden = true;
  if (params.get("theme") === "light" || params.get("theme") === "dark") state.theme = params.get("theme");
  if (params.get("scale")) state.scale = Number(params.get("scale")) || 1;
  if (params.get("reducedMotion") === "1") state.reducedMotion = true;
  applyAppearance();
  if (params.get("scenario")) runScenario(params.get("scenario"));
})();
