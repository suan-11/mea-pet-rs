/* MeaPet v2 · 纯净交互逻辑（零演示按钮、零 innerHTML、零外网依赖） */
(function () {
  "use strict";

  var D = window.MEAPET_V2;
  var $ = function (id) { return document.getElementById(id); };
  function el(tag, cls, text) {
    var n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = text;
    return n;
  }
  function clear(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
    return node;
  }
  function clone(o) { return JSON.parse(JSON.stringify(o)); }

  function svgIcon(d, cls) {
    var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("class", cls || "icon");
    var p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", d);
    svg.appendChild(p);
    return svg;
  }

  var state = {
    theme: "light",
    scale: 1,
    reducedMotion: false,
    connected: true,
    freeGlobal: true,
    localGlobal: false,
    allowSub: false,
    defaultChoice: { model: "", strategy: "balanced", free_mode: false, local_only: false },
    sessionChoice: null,
    onceChoice: null,
    lastModel: null,
    models: clone(D.DEFAULT_MODELS),
    connectors: clone(D.DEFAULT_CONNECTORS),
    grants: clone(D.DEFAULT_GRANTS),
    plugins: clone(D.DEFAULT_PLUGINS),
    tasks: [],
    skills: [],
    messages: [],
    pendingProposal: null,
    skillOffer: null,
    streamingTimer: null,
    streamingId: null,
    composing: false,
    dirtyKeys: Object.create(null),
    memTab: "profile",
    memQuery: "",
    memory: clone(D.DEFAULT_MEMORY),
    taskQuery: "",
    attachments: [],
    listening: false,
    careDone: {},
    stagesOpen: false,
    dialogOpener: null
  };

  var settingsCtrl = null;

  /* ==================== 主题 / 缩放 / 动效 ==================== */
  function applyTheme() {
    document.documentElement.dataset.theme = state.theme;
    document.documentElement.style.setProperty("--ui-font-scale", String(state.scale));
    if (state.reducedMotion) document.documentElement.dataset.reducedMotion = "true";
    else delete document.documentElement.dataset.reducedMotion;

    var icon = $("theme-icon");
    clear(icon);
    var p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    if (state.theme === "dark") {
      // 太阳（提示切回浅色）
      p.setAttribute("d", "M12 4v2m0 12v2M4 12h2m12 0h2M6.3 6.3l1.4 1.4m8.6 8.6 1.4 1.4m0-11.4-1.4 1.4M7.7 16.3l-1.4 1.4M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0z");
    } else {
      // 月亮（提示切到深色）
      p.setAttribute("d", "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z");
    }
    icon.appendChild(p);
    $("cfg-theme").value = state.theme;
    $("cfg-font-scale").value = String(Math.round(state.scale * 100));
    $("cfg-font-scale-val").textContent = Math.round(state.scale * 100) + "%";
    $("cfg-reduced-motion").checked = state.reducedMotion;
    if (settingsCtrl) settingsCtrl.updateSummaries();
  }

  $("btn-theme-toggle").addEventListener("click", function () {
    state.theme = state.theme === "light" ? "dark" : "light";
    applyTheme();
  });

  /* ==================== 顶栏更多菜单 ==================== */
  var moreBtn = $("btn-more-menu");
  var moreMenu = $("more-menu");
  function closeMore() {
    moreMenu.hidden = true;
    moreBtn.setAttribute("aria-expanded", "false");
  }
  moreBtn.addEventListener("click", function (e) {
    e.stopPropagation();
    var open = moreMenu.hidden;
    moreMenu.hidden = !open;
    moreBtn.setAttribute("aria-expanded", String(open));
  });
  document.addEventListener("click", closeMore);
  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape" && !moreMenu.hidden) closeMore();
  });

  $("btn-pat-head").addEventListener("click", function () {
    closeMore();
    switchTab("chat");
    appendMsg({ role: "mea", text: "嗯，我在呢。" });
  });
  $("btn-watch-now").addEventListener("click", function () {
    closeMore();
    $("composer-feedback").textContent = "查看屏幕前会先向你确认范围。";
    setTimeout(function () { $("composer-feedback").textContent = ""; }, 2600);
  });
  $("btn-clear-log").addEventListener("click", function () {
    closeMore();
    stopStreaming(false);
    state.messages = [];
    state.pendingProposal = null;
    state.skillOffer = null;
    renderTimeline();
  });

  /* ==================== 6 分区导航 ==================== */
  var tabBtns = Array.prototype.slice.call(document.querySelectorAll(".tab-btn"));
  function switchTab(id, focusBtn) {
    $("main-area").dataset.tab = id;
    tabBtns.forEach(function (b) {
      var active = b.dataset.tab === id;
      b.classList.toggle("tab-btn--active", active);
      b.setAttribute("aria-selected", String(active));
      b.setAttribute("tabindex", active ? "0" : "-1");
      var pane = $(b.getAttribute("aria-controls"));
      if (pane) pane.hidden = !active;
      if (active && focusBtn) b.focus();
    });
    if (id === "growth") renderGrowth();
    if (id === "memory") renderMemory();
    if (id === "tasks") renderTasks();
    if (id === "doctor") { renderDoctor(); renderPlugins(); }
  }
  tabBtns.forEach(function (b, idx) {
    b.addEventListener("click", function () { switchTab(b.dataset.tab, false); });
    b.addEventListener("keydown", function (e) {
      var n = -1;
      if (e.key === "ArrowRight") n = (idx + 1) % tabBtns.length;
      else if (e.key === "ArrowLeft") n = (idx - 1 + tabBtns.length) % tabBtns.length;
      else if (e.key === "Home") n = 0;
      else if (e.key === "End") n = tabBtns.length - 1;
      if (n >= 0) { e.preventDefault(); switchTab(tabBtns[n].dataset.tab, true); }
    });
  });

  /* ==================== 弹窗辅助 ==================== */
  function openSheet(dlg, opener) {
    state.dialogOpener = opener || document.activeElement;
    if (!dlg.open) dlg.showModal();
  }
  function closeSheet(dlg) { if (dlg.open) dlg.close(); }
  document.querySelectorAll("dialog.sheet").forEach(function (d) {
    d.addEventListener("close", function () {
      var t = state.dialogOpener;
      state.dialogOpener = null;
      if (t && t.focus) t.focus();
    });
  });
  function confirmAction(title, body, okText, onOk) {
    $("confirm-title").textContent = title;
    $("confirm-body").textContent = body;
    $("confirm-ok").textContent = okText || "确认";
    $("confirm-ok").onclick = function () { closeSheet($("confirm-dialog")); onOk(); };
    $("confirm-cancel").onclick = function () { closeSheet($("confirm-dialog")); };
    openSheet($("confirm-dialog"), document.activeElement);
  }

  /* ==================== 模型路由 ==================== */
  function curChoice() { return state.onceChoice || state.sessionChoice || state.defaultChoice; }
  function flagsOf(c) {
    var x = c || curChoice();
    return { free: state.freeGlobal || !!x.free_mode, local: state.localGlobal || !!x.local_only };
  }
  function checkModel(m, f) {
    if (!m.authorized) return { ok: false, why: "未授权" };
    if (f.local && m.billing !== "local") return { ok: false, why: "仅本地已拦截" };
    if (f.free && (m.billing === "pay_as_you_go" || m.billing === "unknown")) return { ok: false, why: "免费模式已拦截" };
    if (f.free && m.billing === "free_quota" && !m.quota_verifiable) return { ok: false, why: "额度未核验" };
    if (m.billing === "subscription" && !state.allowSub) return { ok: false, why: "未允许订阅" };
    return { ok: true, why: m.loaded ? "就绪" : (m.allow_load ? "按需加载" : "未加载") };
  }
  function pickModel() {
    var c = curChoice();
    var f = flagsOf(c);
    if (c.model) {
      var found = state.models.find(function (m) { return m.id === c.model; });
      if (!found) return null;
      return checkModel(found, f).ok ? found : null;
    }
    var list = state.models.filter(function (m) { return checkModel(m, f).ok; });
    list.sort(function (a, b) { return (b.loaded ? 1 : 0) - (a.loaded ? 1 : 0); });
    return list[0] || null;
  }

  function renderRouteChip() {
    var c = curChoice();
    var f = flagsOf(c);
    var m = c.model ? state.models.find(function (x) { return x.id === c.model; }) : null;
    var parts = [m ? m.name : D.STRATEGIES[c.strategy]];
    if (f.local) parts.push("仅本地");
    else if (f.free) parts.push("免费");
    $("route-open-label").textContent = parts.join(" · ");
    $("composer-subtle-note").textContent = f.free && f.local
      ? "免费 · 仅本地"
      : f.local ? "仅在本地运行" : f.free ? "免费模式 · 不额外收费" : "按已授权模型计费";
  }

  function syncRouteDialog() {
    var scope = $("route-scope").value;
    var sessLock = scope === "once" && state.sessionChoice;
    var fEl = $("route-free"), lEl = $("route-local");
    fEl.disabled = state.freeGlobal || !!(sessLock && sessLock.free_mode);
    lEl.disabled = state.localGlobal || !!(sessLock && sessLock.local_only);
    if (fEl.disabled) fEl.checked = true;
    if (lEl.disabled) lEl.checked = true;

    var flags = { free: fEl.checked, local: lEl.checked };
    var sel = $("route-model");
    Array.prototype.slice.call(sel.options).forEach(function (opt) {
      if (!opt.value) return;
      var m = state.models.find(function (x) { return x.id === opt.value; });
      if (!m) return;
      var chk = checkModel(m, flags);
      opt.disabled = !chk.ok;
      opt.textContent = m.name + " · " + D.BILLING[m.billing] + (chk.ok ? "" : "（" + chk.why + "）");
    });
    var note = state.lastModel ? "上一条回复来自 " + state.lastModel + "。" : "按当前限制自动选择可用模型。";
    $("route-message").textContent = note;
    $("route-apply").disabled = !!(sel.selectedOptions[0] && sel.selectedOptions[0].disabled);
  }

  $("route-open").addEventListener("click", function () {
    var c = curChoice();
    $("route-scope").value = state.onceChoice ? "once" : (state.sessionChoice ? "session" : "once");
    var sel = clear($("route-model"));
    sel.appendChild(new Option("自动选择", ""));
    state.models.forEach(function (m) { sel.appendChild(new Option(m.name, m.id)); });
    sel.value = c.model || "";
    document.querySelectorAll('[name="route-strategy"]').forEach(function (r) { r.checked = r.value === c.strategy; });
    $("route-free").checked = state.freeGlobal || !!c.free_mode;
    $("route-local").checked = state.localGlobal || !!c.local_only;
    syncRouteDialog();
    openSheet($("route-dialog"), $("route-open"));
  });
  $("route-close").addEventListener("click", function () { closeSheet($("route-dialog")); });
  $("route-dialog").addEventListener("change", function (e) {
    if (e.target.name === "route-strategy") $("route-model").value = "";
    syncRouteDialog();
  });
  $("route-apply").addEventListener("click", function () {
    var st = document.querySelector('[name="route-strategy"]:checked');
    var ch = {
      model: $("route-model").value,
      strategy: st ? st.value : "balanced",
      free_mode: $("route-free").checked && !state.freeGlobal,
      local_only: $("route-local").checked && !state.localGlobal
    };
    var sc = $("route-scope").value;
    if (sc === "once") state.onceChoice = ch;
    else if (sc === "session") { state.sessionChoice = ch; state.onceChoice = null; }
    else { state.defaultChoice = ch; state.sessionChoice = null; state.onceChoice = null; }
    renderRouteChip();
    closeSheet($("route-dialog"));
  });
  $("route-reset").addEventListener("click", function () {
    state.onceChoice = null; state.sessionChoice = null;
    renderRouteChip();
    closeSheet($("route-dialog"));
  });
  $("route-edit").addEventListener("click", function () {
    closeSheet($("route-dialog"));
    switchTab("wizard", false);
    settingsCtrl.open("models", false);
  });

  /* ==================== 聊天消息流 ==================== */
  function scrollDown() {
    var sc = $("timeline-scroll");
    sc.scrollTop = sc.scrollHeight;
  }
  function nowLabel() {
    var d = new Date();
    return String(d.getHours()).padStart(2, "0") + ":" + String(d.getMinutes()).padStart(2, "0");
  }
  function appendMsg(m) {
    if (!m.time) m.time = nowLabel();
    state.messages.push(m);
    renderTimeline();
    scrollDown();
    return m;
  }

  function groupPos(list, idx) {
    var cur = list[idx];
    var prev = idx > 0 ? list[idx - 1] : null;
    var next = idx < list.length - 1 ? list[idx + 1] : null;
    var samePrev = prev && prev.role === cur.role && !prev.prompt;
    var sameNext = next && next.role === cur.role && !next.prompt;
    if (samePrev && sameNext) return { cls: "msg--grouped msg--group-mid", grouped: true };
    if (samePrev) return { cls: "msg--grouped msg--group-end", grouped: true };
    if (sameNext) return { cls: "msg--group-start", grouped: false };
    return { cls: "msg--group-single", grouped: false };
  }

  function copyText(text, btn, metaEl) {
    var done = function () {
      btn.classList.add("msg-copy-btn--done");
      metaEl.classList.add("msg-side-meta--copied");
      clear(btn);
      btn.appendChild(svgIcon("M20 6 9 17l-5-5", "icon icon-sm"));
      btn.title = "已复制";
      setTimeout(function () {
        btn.classList.remove("msg-copy-btn--done");
        metaEl.classList.remove("msg-side-meta--copied");
        clear(btn);
        btn.appendChild(svgIcon("M9 9h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2z M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1", "icon icon-sm"));
        btn.title = "复制";
      }, 1400);
    };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done, done);
    } else {
      done();
    }
  }

  function renderRichContent(container, text) {
    var src = String(text || "");
    var parts = src.split(/(```[\s\S]*?```)/g);
    parts.forEach(function (part) {
      if (!part) return;
      if (part.slice(0, 3) === "```" && part.slice(-3) === "```") {
        var inner = part.slice(3, -3).replace(/^\r?\n/, "");
        var langMatch = inner.match(/^([a-zA-Z0-9_+-]+)\r?\n/);
        var lang = langMatch ? langMatch[1] : "代码";
        var codeText = langMatch ? inner.slice(langMatch[0].length) : inner;
        var wrap = el("div", "md-codewrap");
        var head = el("div", "md-codehead");
        head.appendChild(el("span", "", lang));
        var cb = el("button", "msg-copy-btn");
        cb.type = "button";
        cb.title = "复制代码";
        cb.setAttribute("aria-label", "复制代码");
        cb.appendChild(svgIcon("M9 9h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2z M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1", "icon icon-sm"));
        cb.onclick = function () { copyText(codeText, cb, head); };
        head.appendChild(cb);
        var pre = el("pre", "md-code", codeText.replace(/\n$/, ""));
        wrap.append(head, pre);
        container.appendChild(wrap);
        return;
      }
      var lines = part.split(/\r?\n/);
      var listEl = null;
      var listType = null;
      function flushList() {
        if (listEl) { container.appendChild(listEl); listEl = null; listType = null; }
      }
      lines.forEach(function (line) {
        var olM = line.match(/^\s*\d+\.\s+(.+)$/);
        var ulM = line.match(/^\s*[-*•]\s+(.+)$/);
        if (olM || ulM) {
          var want = olM ? "ol" : "ul";
          if (!listEl || listType !== want) {
            flushList();
            listEl = el(want, "md-list");
            listType = want;
          }
          var li = el("li");
          appendInline(li, olM ? olM[1] : ulM[1]);
          listEl.appendChild(li);
          return;
        }
        flushList();
        if (!line.trim()) return;
        var p = el("p", "md-p");
        appendInline(p, line);
        container.appendChild(p);
      });
      flushList();
    });
  }

  function appendInline(parent, text) {
    var tokens = String(text).split(/(`[^`]+`|\*\*[^*]+\*\*)/g);
    tokens.forEach(function (tok) {
      if (!tok) return;
      if (tok.length > 2 && tok[0] === "`" && tok[tok.length - 1] === "`") {
        parent.appendChild(el("code", "md-inline-code", tok.slice(1, -1)));
      } else if (tok.length > 4 && tok.slice(0, 2) === "**" && tok.slice(-2) === "**") {
        parent.appendChild(el("strong", "", tok.slice(2, -2)));
      } else {
        parent.appendChild(document.createTextNode(tok));
      }
    });
  }

  function formatBytes(n) {
    if (n < 1024) return n + " B";
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + " KB";
    return (n / (1024 * 1024)).toFixed(1) + " MB";
  }

  function renderTimeline() {
    var list = clear($("timeline-list"));
    if (!state.messages.length && !state.pendingProposal && !state.skillOffer) {
      var empty = el("div", "chat-empty");
      empty.append(el("span", "cube cube--xl"), el("p", "", "有什么想聊的？"));
      list.appendChild(empty);
      return;
    }

    state.messages.forEach(function (m, idx) {
      var g = groupPos(state.messages, idx);
      var row = el("div", "msg msg--" + m.role + " " + g.cls);
      if (m.role === "mea") row.appendChild(el("span", "cube cube--sm"));
      var wrap = el("div", "msg-body-wrap");
      var bRow = el("div", "msg-bubble-row");

      var bubble = el("div", "msg-bubble" + (m.streaming ? " msg-bubble--streaming" : ""));
      if (m.thinking) {
        var dots = el("span", "typing-dots");
        dots.setAttribute("aria-label", "正在思考");
        dots.append(el("i"), el("i"), el("i"));
        bubble.appendChild(dots);
      } else {
        if (m.attachments && m.attachments.length) {
          var aList = el("div", "msg-attach-list");
          m.attachments.forEach(function (a) {
            var tag = el("span", "msg-attach-tag");
            tag.appendChild(svgIcon("M21.44 11.05 12.25 20.24a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48", "icon icon-sm"));
            tag.appendChild(document.createTextNode(a.name));
            aList.appendChild(tag);
          });
          bubble.appendChild(aList);
        }
        if (m.role === "mea") renderRichContent(bubble, m.text);
        else bubble.appendChild(document.createTextNode(m.text));
      }
      bRow.appendChild(bubble);

      if (!m.thinking) {
        var side = el("span", "msg-side-meta");
        if (m.time) side.appendChild(el("span", "msg-time", m.time));
        var copyBtn = el("button", "msg-copy-btn");
        copyBtn.type = "button";
        copyBtn.title = "复制";
        copyBtn.setAttribute("aria-label", "复制此条消息");
        copyBtn.appendChild(svgIcon("M9 9h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2z M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1", "icon icon-sm"));
        copyBtn.onclick = function () { copyText(m.text, copyBtn, side); };
        side.appendChild(copyBtn);
        bRow.appendChild(side);
      }

      wrap.appendChild(bRow);
      row.appendChild(wrap);
      list.appendChild(row);
    });

    if (state.pendingProposal) {
      list.appendChild(buildToolPrompt(state.pendingProposal));
    }
    if (state.skillOffer) {
      list.appendChild(buildSkillOffer(state.skillOffer));
    }
  }

  function buildToolPrompt(p) {
    var row = el("div", "msg msg--mea msg--group-single msg--prompt-row");
    row.appendChild(el("span", "cube cube--sm"));
    var wrap = el("div", "msg-body-wrap");
    var b = el("div", "msg-bubble", p.text);
    wrap.appendChild(b);

    var box = el("div", "inline-prompt");
    var head = el("div", "inline-prompt-head");
    head.appendChild(el("span", "inline-prompt-title", p.tool));
    var stMeta = p.status === "free_blocked"
      ? { label: "费用拦截", cls: "text-danger" }
      : { label: (D.TOOL_STATES[p.status] || { label: "待确认" }).label, cls: p.status === "executable" ? "text-ok" : "text-warn" };
    head.appendChild(el("span", "muted " + stMeta.cls, stMeta.label));
    box.appendChild(head);

    if (p.risk) {
      box.appendChild(el("p", "inline-prompt-risk" + (p.status === "free_blocked" ? " inline-prompt-risk--danger" : ""), p.risk));
    }

    var detailsOpen = !!p._expanded;
    var detailBox = el("div", "detail-sheet");
    detailBox.hidden = !detailsOpen;
    [
      ["调用工具", p.tool + "（" + stMeta.label + "）"],
      ["操作内容", p.payload],
      ["工作目录", p.cwd],
      ["访问范围", p.scope],
      ["网络与费用", p.network_cost],
      ["授权期限", p.expiry]
    ].forEach(function (pair) {
      var r = el("div", "kv");
      r.append(el("span", "kv-k", pair[0]), el("span", "kv-v", pair[1]));
      detailBox.appendChild(r);
    });
    box.appendChild(detailBox);

    var acts = el("div", "row");
    var toggle = el("button", "btn-subtle btn-sm", detailsOpen ? "收起详情" : "查看详情");
    toggle.type = "button";
    toggle.onclick = function () {
      p._expanded = !p._expanded;
      renderTimeline();
    };
    acts.appendChild(toggle);

    if (p.status === "executable") {
      var allow = el("button", "btn-primary btn-sm", "允许本次");
      allow.type = "button";
      allow.onclick = function () {
        state.pendingProposal = null;
        state.tasks.unshift({
          id: "t-" + Date.now(),
          title: p.action,
          status: "running",
          progress: 48,
          stage: "正在执行…"
        });
        updateTaskMark();
        appendMsg({ role: "mea", text: "好的，已交给 " + p.tool + " 处理。完成后我会告诉你，也可以在「任务」里随时查看或取消。" });
      };
      acts.appendChild(allow);
    }

    var deny = el("button", "btn-text btn-sm", "拒绝");
    deny.type = "button";
    deny.onclick = function () {
      state.pendingProposal = null;
      appendMsg({ role: "mea", text: "好的，没有执行这次操作。" });
    };
    acts.appendChild(deny);

    box.appendChild(acts);
    wrap.appendChild(box);
    row.appendChild(wrap);
    return row;
  }

  function buildSkillOffer(offer) {
    var prev = state.messages.length ? state.messages[state.messages.length - 1] : null;
    var row = el("div", "msg msg--mea msg--prompt-row " + (prev && prev.role === "mea" ? "msg--grouped msg--group-end" : "msg--group-single"));
    row.appendChild(el("span", "cube cube--sm"));
    var wrap = el("div", "msg-body-wrap");

    var box = el("div", "inline-prompt");
    box.appendChild(el("span", "inline-prompt-title", "要把它留成常用能力吗？"));
    box.appendChild(el("p", "muted", offer.name + "：" + offer.summary));

    var detail = el("div", "detail-sheet");
    detail.hidden = !offer._expanded;
    [["验证结果", offer.checks], ["权限范围", offer.permissions]].forEach(function (pair) {
      var r = el("div", "kv");
      r.append(el("span", "kv-k", pair[0]), el("span", "kv-v", pair[1]));
      detail.appendChild(r);
    });
    box.appendChild(detail);

    var acts = el("div", "row");
    var keep = el("button", "btn-primary btn-sm", "保留为技能");
    keep.type = "button";
    keep.onclick = function () {
      state.skills.push({ id: "s-" + Date.now(), name: offer.name, summary: offer.summary, version: "1.0.0", archived: false });
      state.skillOffer = null;
      appendMsg({ role: "mea", text: "记下来了。以后有需要时可以在「任务」里找到「" + offer.name + "」。" });
    };
    var once = el("button", "btn-subtle btn-sm", "仅用这次");
    once.type = "button";
    once.onclick = function () {
      state.skillOffer = null;
      appendMsg({ role: "mea", text: "好，只在这次用完，不保存。" });
    };
    var view = el("button", "btn-text btn-sm", offer._expanded ? "收起" : "查看验证结果");
    view.type = "button";
    view.onclick = function () { offer._expanded = !offer._expanded; renderTimeline(); };
    acts.append(keep, once, view);
    box.appendChild(acts);
    wrap.appendChild(box);
    row.appendChild(wrap);
    return row;
  }

  /* ==================== 流式发送与中文输入法 ==================== */
  function stopStreaming(cancelled) {
    if (state.streamingTimer) { clearInterval(state.streamingTimer); state.streamingTimer = null; }
    var msg = state.messages.find(function (m) { return m.id === state.streamingId; });
    state.streamingId = null;
    if (msg) {
      msg.streaming = false;
      if (cancelled && msg.text) msg.text += "（已停止）";
    }
    $("btn-send").hidden = false;
    $("btn-cancel-turn").hidden = true;
    renderTimeline();
  }

  $("btn-cancel-turn").addEventListener("click", function () { stopStreaming(true); });

  function startReply(userText, attachments) {
    if (!state.connected) {
      $("composer-feedback").textContent = "暂未连接，草稿已保留。";
      return;
    }
    var model = pickModel();
    if (!model) {
      $("composer-feedback").textContent = "当前限制下没有可用模型，可在右下角调整。";
      return;
    }
    $("composer-feedback").textContent = "";
    appendMsg({ role: "user", text: userText, attachments: attachments && attachments.length ? attachments.slice() : null });
    if (state.onceChoice) state.onceChoice = null;
    state.lastModel = model.name;
    renderRouteChip();

    var reply = "嗯，我听到了。\n\n这件事不急，我们可以按下面三步慢慢来：\n1. 先确定**今天只做最重要的一件**。\n2. 用简短记录记下来，比如 `待确认`。\n3. 完成后随时告诉我。";
    var msg = { id: "m-" + Date.now(), role: "mea", text: "", streaming: true };
    state.streamingId = msg.id;
    appendMsg(msg);
    $("btn-send").hidden = true;
    $("btn-cancel-turn").hidden = false;

    var i = 0;
    state.streamingTimer = setInterval(function () {
      i += 2;
      msg.text = reply.slice(0, i);
      renderTimeline();
      scrollDown();
      if (i >= reply.length) stopStreaming(false);
    }, state.reducedMotion ? 10 : 40);
  }

  var chatInput = $("chat-input");
  var composerForm = $("chat-form");
  var resizeHandle = $("composer-resize-handle");
  var manualComposerHeight = null;

  function clampComposerHeight(h) {
    var maxH = Math.max(120, Math.floor(window.innerHeight * 0.5));
    return Math.min(maxH, Math.max(28, Math.round(h)));
  }

  function autoGrow() {
    var prev = chatInput.style.height;
    chatInput.style.height = "auto";
    var contentH = Math.max(28, chatInput.scrollHeight);
    var autoMax = Math.max(120, Math.floor(window.innerHeight * 0.5));
    if (manualComposerHeight != null) {
      var target = clampComposerHeight(Math.max(manualComposerHeight, Math.min(contentH, autoMax)));
      chatInput.style.height = target + "px";
      composerForm.classList.add("composer--resizing");
    } else {
      chatInput.style.height = Math.min(140, contentH) + "px";
      composerForm.classList.remove("composer--resizing");
    }
    if (prev !== chatInput.style.height) scrollDown();
  }

  if (resizeHandle) {
    var dragging = false;
    var startY = 0;
    var startH = 28;
    resizeHandle.addEventListener("pointerdown", function (e) {
      if (e.button !== 0) return;
      e.preventDefault();
      dragging = true;
      startY = e.clientY;
      startH = chatInput.getBoundingClientRect().height;
      composerForm.classList.add("composer--resizing");
      resizeHandle.setPointerCapture(e.pointerId);
    });
    resizeHandle.addEventListener("pointermove", function (e) {
      if (!dragging) return;
      var nextH = clampComposerHeight(startH + (startY - e.clientY));
      manualComposerHeight = nextH;
      chatInput.style.height = nextH + "px";
    });
    var endDrag = function (e) {
      if (!dragging) return;
      dragging = false;
      try { resizeHandle.releasePointerCapture(e.pointerId); } catch (_) {}
      scrollDown();
    };
    resizeHandle.addEventListener("pointerup", endDrag);
    resizeHandle.addEventListener("pointercancel", endDrag);
    resizeHandle.addEventListener("dblclick", function () {
      manualComposerHeight = null;
      autoGrow();
    });
    resizeHandle.addEventListener("keydown", function (e) {
      if (e.key === "ArrowUp" || e.key === "ArrowDown") {
        e.preventDefault();
        var cur = chatInput.getBoundingClientRect().height;
        var next = clampComposerHeight(cur + (e.key === "ArrowUp" ? 20 : -20));
        manualComposerHeight = next;
        chatInput.style.height = next + "px";
        composerForm.classList.add("composer--resizing");
      } else if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        manualComposerHeight = null;
        autoGrow();
      }
    });
  }
  window.addEventListener("resize", function () {
    if (manualComposerHeight != null) {
      manualComposerHeight = clampComposerHeight(manualComposerHeight);
      chatInput.style.height = manualComposerHeight + "px";
    }
  });
  chatInput.addEventListener("input", autoGrow);
  chatInput.addEventListener("compositionstart", function () { state.composing = true; });
  chatInput.addEventListener("compositionend", function () { state.composing = false; });
  chatInput.addEventListener("keydown", function (e) {
    if (e.key === "Enter" && !e.shiftKey) {
      if (state.composing || e.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      $("chat-form").requestSubmit();
    }
  });
  function renderAttachments() {
    var tray = clear($("composer-attachments"));
    tray.hidden = !state.attachments.length;
    state.attachments.forEach(function (file, idx) {
      var chip = el("span", "attach-chip");
      chip.appendChild(el("span", "attach-chip-name", file.name));
      chip.appendChild(el("span", "attach-chip-size", formatBytes(file.size)));
      var rm = el("button", "attach-chip-x");
      rm.type = "button";
      rm.setAttribute("aria-label", "移除 " + file.name);
      rm.appendChild(svgIcon("M18 6 6 18M6 6l12 12", "icon icon-sm"));
      rm.onclick = function () { state.attachments.splice(idx, 1); renderAttachments(); };
      chip.appendChild(rm);
      tray.appendChild(chip);
    });
  }

  function setListening(on) {
    state.listening = !!on;
    $("listening-bar").hidden = !state.listening;
    $("btn-voice-toggle").classList.toggle("icon-btn--active", state.listening);
    $("btn-voice-toggle").setAttribute("aria-pressed", String(state.listening));
  }

  $("chat-form").addEventListener("submit", function (e) {
    e.preventDefault();
    if (state.streamingTimer) return;
    var val = chatInput.value.trim();
    if (!val && !state.attachments.length) return;
    var sentFiles = state.attachments.slice();
    state.attachments = [];
    renderAttachments();
    chatInput.value = "";
    autoGrow();
    setListening(false);
    startReply(val || "请看看这几个附件。", sentFiles);
  });
  $("btn-attach").addEventListener("click", function () {
    $("attach-file-input").click();
  });
  $("attach-file-input").addEventListener("change", function () {
    var files = Array.prototype.slice.call(this.files || []);
    files.forEach(function (f) {
      if (state.attachments.length < 6) state.attachments.push({ name: f.name, size: f.size });
    });
    this.value = "";
    renderAttachments();
    chatInput.focus();
  });
  $("btn-voice-toggle").addEventListener("click", function () {
    setListening(!state.listening);
  });
  $("btn-stop-listen").addEventListener("click", function () { setListening(false); });
  $("btn-reconnect").addEventListener("click", function () {
    state.connected = true;
    renderConn();
  });
  function renderConn() {
    var b = $("ipc-status-badge");
    b.className = "conn-indicator" + (state.connected ? "" : " conn-indicator--off");
    $("ipc-status-text").textContent = state.connected ? "在线" : "已断开";
    $("disconnect-banner").hidden = state.connected;
  }

  /* ==================== 任务与技能 ==================== */
  function updateTaskMark() {
    var active = state.tasks.filter(function (t) { return t.status === "running"; }).length;
    $("task-mark").textContent = active ? "·" + active : "";
  }
  function renderTasks() {
    updateTaskMark();
    var q = (state.taskQuery || "").trim().toLowerCase();
    var match = function (t) { return !q || (t.title || t.name || "").toLowerCase().indexOf(q) !== -1 || (t.summary || t.stage || "").toLowerCase().indexOf(q) !== -1; };
    var active = state.tasks.filter(function (t) { return t.status === "running" && match(t); });
    var recent = state.tasks.filter(function (t) { return t.status !== "running" && match(t); });
    var skills = state.skills.filter(function (s) { return !s.archived && match(s); });
    var totalAny = state.tasks.length || state.skills.some(function (s) { return !s.archived; });
    var empty = !active.length && !recent.length && !skills.length;

    $("task-empty").hidden = !empty || !!q;
    $("task-search").hidden = !totalAny;
    $("task-active-section").hidden = !active.length;
    $("task-recent-section").hidden = !recent.length;
    $("task-skills-section").hidden = !skills.length;
    $("task-message").textContent = (q && empty) ? "没有找到匹配的任务或技能。" : "";

    var aList = clear($("task-active-list"));
    active.forEach(function (t) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", t.title), el("span", "flat-row-sub", t.stage));
      var prog = el("div", "slim-progress");
      prog.style.marginTop = "6px";
      var fill = el("div", "slim-progress-fill");
      fill.style.width = t.progress + "%";
      prog.appendChild(fill);
      main.appendChild(prog);
      var cancel = el("button", "btn-text btn-sm", "取消");
      cancel.type = "button";
      cancel.onclick = function () {
        t.status = "cancelled";
        t.stage = "已取消";
        $("task-message").textContent = "已停止等待该任务。";
        renderTasks();
      };
      row.append(main, cancel);
      aList.appendChild(row);
    });

    var rList = clear($("task-recent-list"));
    recent.forEach(function (t) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", t.title), el("span", "flat-row-sub", t.stage));
      var det = el("details", "tool-row-details");
      det.append(el("summary", "", "查看简要结果"), el("p", "", "已完成处理并保留记录（本地只读摘要）。"));
      main.appendChild(det);
      row.appendChild(main);
      rList.appendChild(row);
    });

    var sList = clear($("task-skills-list"));
    skills.forEach(function (s) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", s.name), el("span", "flat-row-sub", s.summary));
      var right = el("div", "row");
      right.appendChild(el("span", "muted mono", "v" + s.version));
      var arc = el("button", "btn-text btn-sm", "归档");
      arc.type = "button";
      arc.onclick = function () { s.archived = true; renderTasks(); };
      right.appendChild(arc);
      row.append(main, right);
      sList.appendChild(row);
    });
  }
  $("task-query").addEventListener("input", function () { state.taskQuery = this.value; renderTasks(); });
  $("task-search").addEventListener("submit", function (e) { e.preventDefault(); renderTasks(); });
  $("task-refresh").addEventListener("click", renderTasks);

  /* ==================== 养成（温柔自然，无机械仪表盘） ==================== */
  function renderGrowth() {
    var g = D.DEFAULT_GROWTH;
    $("growth-tier-badge").textContent = g.tier_name;
    $("growth-tier-desc").textContent = g.mood_line;
    $("growth-next-stage-text").textContent = g.next_hint;
    $("growth-stage-progress-fill").style.width = g.progress + "%";
    $("growth-companionship").textContent = g.companionship;
    $("growth-state-note").textContent = g.state_note;

    var tl = clear($("growth-tiers-track"));
    tl.hidden = !state.stagesOpen;
    g.tiers.forEach(function (name, i) {
      var li = el("li", i + 1 === g.tier_index ? "is-current" : "", name);
      tl.appendChild(li);
    });
    $("growth-toggle-stages").textContent = state.stagesOpen ? "收起阶段" : "查看阶段";

    var care = clear($("growth-care-grid"));
    [
      ["feed", "喂点东西", "M12 3v3M4 12h16a8 8 0 0 1-16 0z"],
      ["play", "陪一会儿", "M12 20s-7-4.5-7-9.5A4.2 4.2 0 0 1 12 7.4a4.2 4.2 0 0 1 7 3.1C19 15.5 12 20 12 20z"],
      ["rest", "休息一下", "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z"]
    ].forEach(function (c) {
      var done = !!state.careDone[c[0]];
      var b = el("button", "care-pill");
      b.type = "button";
      b.disabled = done;
      b.appendChild(svgIcon(c[2], "icon icon-sm"));
      b.appendChild(document.createTextNode(done ? c[1] + " · 已完成" : c[1]));
      b.onclick = function () {
        state.careDone[c[0]] = true;
        $("growth-care-feedback").textContent = "谢谢你陪我。";
        renderGrowth();
      };
      care.appendChild(b);
    });
  }
  $("growth-toggle-stages").addEventListener("click", function () {
    state.stagesOpen = !state.stagesOpen;
    renderGrowth();
  });

  /* ==================== 记忆（自然语言列表 + 筛选 / 新增 / 锁定 / 删除） ==================== */
  function renderMemory() {
    document.querySelectorAll("[data-mem-subtab]").forEach(function (b) {
      b.classList.toggle("seg-btn--active", b.dataset.memSubtab === state.memTab);
    });
    var list = clear($("mem-content-list"));
    var data = state.memory;
    var q = (state.memQuery || "").trim().toLowerCase();
    var hitCount = 0;

    if (state.memTab === "profile") {
      data.profile.filter(function (p) { return !q || (p.label + p.value).toLowerCase().indexOf(q) !== -1; }).forEach(function (p) {
        hitCount += 1;
        var r = el("div", "flat-row");
        var m = el("div", "flat-row-main");
        m.append(el("span", "flat-row-title", p.label), el("span", "flat-row-sub", p.value));
        var lockBtn = el("button", "btn-text btn-sm", p.locked ? "已锁定" : "锁定");
        lockBtn.type = "button";
        lockBtn.onclick = function () { p.locked = !p.locked; renderMemory(); };
        r.append(m, lockBtn);
        list.appendChild(r);
      });
    } else if (state.memTab === "stream") {
      data.stream.filter(function (s) { return !q || (s.content + s.kind).toLowerCase().indexOf(q) !== -1; }).forEach(function (s, idx) {
        hitCount += 1;
        var r = el("div", "flat-row");
        var m = el("div", "flat-row-main");
        m.append(el("span", "flat-row-title", s.content), el("span", "flat-row-sub", s.kind + " · " + s.date));
        var acts = el("div", "row");
        var pin = el("button", "btn-text btn-sm", s.pinned ? "取消置顶" : "置顶");
        pin.type = "button";
        pin.onclick = function () { s.pinned = !s.pinned; renderMemory(); };
        var del = el("button", "btn-danger-text btn-sm", "删除");
        del.type = "button";
        del.onclick = function () {
          var pos = data.stream.indexOf(s);
          if (pos >= 0) data.stream.splice(pos, 1);
          renderMemory();
        };
        acts.append(pin, del);
        r.append(m, acts);
        list.appendChild(r);
      });
    } else if (state.memTab === "diary") {
      data.diary.filter(function (d) { return !q || (d.title + d.content).toLowerCase().indexOf(q) !== -1; }).forEach(function (d) {
        hitCount += 1;
        var r = el("div", "flat-row");
        var m = el("div", "flat-row-main");
        m.append(el("span", "flat-row-title", d.title + " · " + d.date), el("span", "flat-row-sub", d.content));
        r.appendChild(m);
        list.appendChild(r);
      });
    } else if (state.memTab === "lorebook") {
      data.lorebook.filter(function (l) { return !q || (l.title + l.content + l.keywords).toLowerCase().indexOf(q) !== -1; }).forEach(function (l) {
        hitCount += 1;
        var r = el("div", "flat-row");
        var m = el("div", "flat-row-main");
        m.append(el("span", "flat-row-title", l.title), el("span", "flat-row-sub", l.content));
        r.append(m, el("span", "muted", l.keywords));
        list.appendChild(r);
      });
    } else {
      data.foresight.filter(function (f) { return !q || f.content.toLowerCase().indexOf(q) !== -1; }).forEach(function (f) {
        hitCount += 1;
        var r = el("div", "flat-row");
        var m = el("div", "flat-row-main");
        m.append(el("span", "flat-row-title", f.content), el("span", "flat-row-sub", f.due));
        r.appendChild(m);
        list.appendChild(r);
      });
    }
    if (!hitCount) list.appendChild(el("p", "muted", q ? "没有找到匹配的记录。" : "这里还没有记录。"));
  }
  document.querySelectorAll("[data-mem-subtab]").forEach(function (b) {
    b.addEventListener("click", function () { state.memTab = b.dataset.memSubtab; renderMemory(); });
  });
  $("mem-search-input").addEventListener("input", function () { state.memQuery = this.value; renderMemory(); });
  $("btn-mem-toggle-add").addEventListener("click", function () {
    var f = $("mem-add-form");
    f.hidden = !f.hidden;
    if (!f.hidden) $("mem-add-text").focus();
  });
  $("btn-mem-add-cancel").addEventListener("click", function () { $("mem-add-form").hidden = true; });
  $("mem-add-form").addEventListener("submit", function (e) {
    e.preventDefault();
    var txt = $("mem-add-text").value.trim();
    if (!txt) return;
    state.memory.stream.unshift({ id: "m-" + Date.now(), kind: $("mem-add-kind").value, date: "刚刚", content: txt, pinned: false });
    $("mem-add-text").value = "";
    $("mem-add-form").hidden = true;
    state.memTab = "stream";
    $("mem-feedback").textContent = "已记在「记得的事」里。";
    renderMemory();
  });
  $("btn-mem-consolidate").addEventListener("click", function () { $("mem-feedback").textContent = "已加入整理队列。"; });
  $("btn-mem-export").addEventListener("click", function () { $("mem-feedback").textContent = "已准备导出预览。"; });

  /* ==================== 设置：7 大类 + 各自高级设置 + 精确搜索 ==================== */
  function renderModelsPool() {
    var pool = clear($("route-pool"));
    state.models.forEach(function (m) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", m.name), el("span", "flat-row-sub", D.BILLING[m.billing] + " · " + m.privacy));
      var right = el("div", "row");
      var ck = el("input", "switch");
      ck.type = "checkbox";
      ck.checked = m.authorized;
      ck.setAttribute("aria-label", "授权使用 " + m.name);
      ck.onchange = function () {
        m.authorized = ck.checked;
        markDirty("model-" + m.id);
        renderRouteChip();
        if (settingsCtrl) settingsCtrl.updateSummaries();
      };
      right.append(el("span", "muted", m.authorized ? "已授权" : "未授权"), ck);
      row.append(main, right);
      pool.appendChild(row);
    });
    var cls = clear($("cfg-route-classifier"));
    cls.appendChild(new Option("仅用本地规则", ""));
    state.models.filter(function (m) { return m.authorized && m.billing === "local" && m.uses.indexOf("classifier") !== -1; })
      .forEach(function (m) { cls.appendChild(new Option(m.name, m.id)); });
  }

  function renderCliTools() {
    var host = clear($("cli-settings"));
    var head = el("div", "row-between");
    head.append(el("span", "field-label", "已连接工具"), el("button", "btn-text btn-sm", "添加工具"));
    head.lastChild.type = "button";
    head.lastChild.onclick = function () { $("adv-tools").open = true; $("cfg-cli-path").focus(); };
    host.appendChild(head);

    var list = el("div", "flat-list");
    state.connectors.forEach(function (c) {
      var st = D.TOOL_STATES[c.status] || D.TOOL_STATES.not_found;
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", c.name), el("span", "flat-row-sub", c.note));
      if (c.next) {
        var more = el("details", "tool-row-details");
        more.append(el("summary", "", "下一步"), el("p", "", c.next));
        main.appendChild(more);
      }
      var right = el("div", "row");
      right.appendChild(el("span", "flat-row-meta text-" + (st.tone === "muted" ? "" : st.tone), st.label));
      var recheck = el("button", "btn-text btn-sm", "检测");
      recheck.type = "button";
      recheck.onclick = function () {
        if (c.status === "discovered") c.status = "connected";
        renderCliTools();
        if (settingsCtrl) settingsCtrl.updateSummaries();
      };
      right.appendChild(recheck);
      row.append(main, right);
      list.appendChild(row);
    });
    host.appendChild(list);

    var grantHead = el("p", "field-label", "授权管理");
    grantHead.style.margin = "10px 0 0";
    host.appendChild(grantHead);
    var gList = el("div", "flat-list");
    if (!state.grants.length) {
      gList.appendChild(el("p", "muted", "暂无长期授权，调用前都会先询问你。"));
    } else {
      state.grants.forEach(function (g, i) {
        var row = el("div", "flat-row");
        var main = el("div", "flat-row-main");
        main.append(el("span", "flat-row-title", g.target + " · " + g.action), el("span", "flat-row-sub", g.scope + " · " + g.expiry));
        var rev = el("button", "btn-danger-text btn-sm", "撤销");
        rev.type = "button";
        rev.onclick = function () { state.grants.splice(i, 1); renderCliTools(); };
        row.append(main, rev);
        gList.appendChild(row);
      });
    }
    host.appendChild(gList);
  }

  var GROUPS = [
    { id: "models", idx: "01", title: "模型与费用", icon: "M12 3 3 7.5 12 12l9-4.5zM3 12l9 4.5 9-4.5M3 16.5 12 21l9-4.5", bodyId: "grp-models-body",
      summary: function () { return [D.STRATEGIES[$("cfg-route-strategy").value], $("cfg-route-free").checked ? "免费" : "", $("cfg-route-local").checked ? "仅本地" : ""].filter(Boolean).join(" · "); } },
    { id: "tools", idx: "02", title: "工具与权限", icon: "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94z", bodyId: "grp-tools-body",
      summary: function () { var ok = state.connectors.filter(function (c) { return c.status === "executable"; }).length; return ok + " 个可执行"; } },
    { id: "pet", idx: "03", title: "外观与互动", icon: "M12 3a9 9 0 1 0 9 9 4 4 0 0 1-4 4h-1a2 2 0 0 0-2 2v1a2 2 0 0 1-2 2", bodyId: "grp-pet-body",
      summary: function () { return ($("cfg-theme").value === "light" ? "浅色" : "深色") + " · " + $("cfg-display-size").value + "%"; } },
    { id: "audio", idx: "04", title: "语音与听写", icon: "M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3zM5 12a7 7 0 0 0 14 0M12 19v2", bodyId: "grp-audio-body",
      summary: function () { var t = $("cfg-tts-enabled").checked, v = $("cfg-voice-enabled").checked; return t && v ? "播报与听写" : t ? "播报开" : v ? "听写开" : "已关闭"; } },
    { id: "privacy", idx: "05", title: "视觉与记忆", icon: "M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z", bodyId: "grp-privacy-body",
      summary: function () { return ($("cfg-watcher-enabled").checked ? "视觉开" : "视觉关") + " · " + ($("cfg-mem-enabled").checked ? "记忆开" : "记忆关"); } },
    { id: "messages", idx: "06", title: "消息接入", icon: "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z", bodyId: "grp-messages-body",
      summary: function () { return $("cfg-onebot-enabled").checked ? "已开启" : "未开启"; } },
    { id: "checks", idx: "07", title: "检测与更新", icon: "M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5", bodyId: "grp-checks-body",
      summary: function () { return "v0.3.0"; } }
  ];

  function markDirty(k) { state.dirtyKeys[k] = true; }

  function initSettings() {
    var form = $("config-wizard-form");
    var host = $("settings-sections");
    var search = $("settings-search");
    var items = [];

    GROUPS.forEach(function (g) {
      var box = el("details");
      box.name = "settings-group";
      box.id = "group-" + g.id;
      var sum = el("summary");
      var ic = el("span", "s-icon"); ic.appendChild(svgIcon(g.icon));
      var tw = el("span", "s-title-wrap");
      tw.append(el("span", "s-index", g.idx), el("span", "s-title", g.title));
      var sm = el("span", "s-summary", g.summary());
      var ch = el("span", "s-chevron"); ch.appendChild(svgIcon("m9 6 6 6-6 6", "icon icon-sm"));
      sum.append(ic, tw, sm, ch);

      var body = el("div", "s-body");
      var node = $(g.bodyId);
      if (node) body.appendChild(node);
      box.append(sum, body);
      host.appendChild(box);

      // 索引常用与高级设置字段标签（不索引密钥/路径值）
      var indexEntries = [];
      body.querySelectorAll(".field-label, .switch-title").forEach(function (lbl) {
        var txt = (lbl.textContent || "").trim();
        if (!txt) return;
        indexEntries.push({
          text: txt.toLowerCase(),
          inAdv: !!lbl.closest(".adv-details"),
          el: lbl.closest("label, .field") || box
        });
      });

      items.push({ g: g, box: box, sm: sm, entries: indexEntries, titleLow: g.title.toLowerCase() });
    });

    function updateSummaries() {
      items.forEach(function (it) { it.sm.textContent = it.g.summary(); });
      var cnt = Object.keys(state.dirtyKeys).length;
      $("cfg-feedback").textContent = cnt ? ("有 " + cnt + " 项未保存") : "已同步";
      var saveBtn = $("btn-cfg-save");
      saveBtn.className = cnt ? "btn-primary btn-sm" : "btn-subtle btn-save-idle btn-sm";
    }

    $("main-area").addEventListener("scroll", function () {
      var top = document.querySelector(".settings-top");
      if (top) top.classList.toggle("settings-top--stuck", this.scrollTop > 6);
    });

    function openGroup(id, openAdv, targetEl) {
      var it = items.find(function (x) { return x.g.id === id; });
      if (!it) return;
      it.box.hidden = false;
      it.box.open = true;
      var adv = it.box.querySelector(".adv-details");
      if (adv && openAdv) adv.open = true;
      if (targetEl) {
        setTimeout(function () {
          targetEl.scrollIntoView({ block: "center", behavior: state.reducedMotion ? "auto" : "smooth" });
          targetEl.classList.remove("field--flash");
          void targetEl.offsetWidth;
          targetEl.classList.add("field--flash");
          var input = targetEl.querySelector("input, select, textarea");
          if (input) input.focus();
        }, 40);
      }
    }

    function filter() {
      var q = search.value.trim().toLowerCase();
      $("settings-search-clear").hidden = !q;
      var shown = 0;
      items.forEach(function (it) {
        if (!q) {
          it.box.hidden = false;
          shown += 1;
          return;
        }
        var hit = it.entries.find(function (e) { return e.text.indexOf(q) !== -1; });
        var titleHit = it.titleLow.indexOf(q) !== -1;
        it.box.hidden = !hit && !titleHit;
        if (!it.box.hidden) {
          shown += 1;
          if (hit) {
            it.box.open = true;
            var adv = it.box.querySelector(".adv-details");
            if (adv && hit.inAdv) adv.open = true;
          }
        }
      });
      $("settings-empty").hidden = shown > 0;
    }

    search.addEventListener("input", filter);
    search.addEventListener("keydown", function (e) {
      if (e.key === "Enter") {
        e.preventDefault();
        var q = search.value.trim().toLowerCase();
        var first = items.find(function (it) { return !it.box.hidden; });
        if (!first) return;
        var hit = q ? first.entries.find(function (x) { return x.text.indexOf(q) !== -1; }) : null;
        openGroup(first.g.id, !!(hit && hit.inAdv), hit ? hit.el : null);
      }
    });
    $("settings-search-clear").addEventListener("click", function () { search.value = ""; filter(); search.focus(); });

    form.addEventListener("change", function (e) {
      if (e.target.id === "settings-search") return;
      if (e.target.id === "cfg-theme") state.theme = e.target.value;
      if (e.target.id === "cfg-font-scale") state.scale = Number(e.target.value) / 100;
      if (e.target.id === "cfg-reduced-motion") state.reducedMotion = e.target.checked;
      if (e.target.id === "cfg-route-free") state.freeGlobal = e.target.checked;
      if (e.target.id === "cfg-route-local") state.localGlobal = e.target.checked;
      if (e.target.id === "cfg-route-sub") state.allowSub = e.target.checked;
      if (e.target.id === "cfg-route-strategy") state.defaultChoice.strategy = e.target.value;
      markDirty(e.target.id || "change");
      applyTheme();
      renderRouteChip();
      updateSummaries();
    });
    form.addEventListener("input", function (e) {
      if (e.target.id === "cfg-display-size") $("cfg-display-size-val").textContent = e.target.value + "%";
      if (e.target.id === "cfg-tts-volume") $("cfg-tts-volume-val").textContent = e.target.value + "%";
      if (e.target.id === "cfg-font-scale") $("cfg-font-scale-val").textContent = e.target.value + "%";
    });

    function clearErrs() {
      form.querySelectorAll(".field--error").forEach(function (n) { n.classList.remove("field--error"); });
      ["err-direct-base", "err-mcp-port"].forEach(function (id) { $(id).hidden = true; $(id).textContent = ""; });
    }

    form.addEventListener("submit", function (e) {
      e.preventDefault();
      clearErrs();
      var base = $("cfg-direct-base").value.trim();
      var port = Number($("cfg-mcp-port").value);
      if (base && !/^https?:\/\//i.test(base)) {
        search.value = ""; filter();
        var eb = $("err-direct-base");
        eb.textContent = "请输入以 http:// 或 https:// 开头的有效地址。";
        eb.hidden = false;
        $("wrap-direct-base").classList.add("field--error");
        $("cfg-feedback").textContent = "保存未完成，请检查标记字段。";
        openGroup("models", true, $("wrap-direct-base"));
        return;
      }
      if (isNaN(port) || port < 0 || port > 65535) {
        search.value = ""; filter();
        var ep = $("err-mcp-port");
        ep.textContent = "端口范围应为 0–65535。";
        ep.hidden = false;
        $("cfg-mcp-port").closest(".field").classList.add("field--error");
        $("cfg-feedback").textContent = "保存未完成，请检查标记字段。";
        openGroup("tools", true, $("cfg-mcp-port").closest(".field"));
        return;
      }
      state.dirtyKeys = Object.create(null);
      $("cfg-feedback").textContent = "已保存";
      setTimeout(updateSummaries, 1400);
    });

    $("btn-cfg-reload").addEventListener("click", function () {
      var cnt = Object.keys(state.dirtyKeys).length;
      if (cnt > 0) {
        confirmAction("重新读取设置", "有 " + cnt + " 项尚未保存，重新读取会覆盖当前修改。", "放弃修改", function () {
          state.dirtyKeys = Object.create(null);
          clearErrs();
          $("cfg-direct-base").value = "http://127.0.0.1:11434";
          $("cfg-mcp-port").value = "8765";
          updateSummaries();
        });
      } else {
        $("cfg-feedback").textContent = "已是最新配置";
      }
    });

    $("btn-go-memory").addEventListener("click", function () { switchTab("memory", false); });
    $("btn-go-plugins").addEventListener("click", function () { switchTab("doctor", false); });
    $("btn-go-doctor").addEventListener("click", function () { switchTab("doctor", false); });
    document.querySelectorAll("[data-probe]").forEach(function (b) {
      b.addEventListener("click", function () { $("wizard-probe-result").textContent = b.dataset.probe; });
    });

    return {
      updateSummaries: updateSummaries,
      open: openGroup,
      closeAll: function () { items.forEach(function (it) { it.box.open = false; }); },
      triggerSearch: function (q) {
        search.value = q;
        filter();
      },
      triggerSaveError: function () {
        $("cfg-direct-base").value = "invalid-address";
        markDirty("cfg-direct-base");
        switchTab("wizard", false);
        form.requestSubmit();
      }
    };
  }

  /* ==================== 诊断与插件 ==================== */
    function renderDoctor() {
    var list = clear($("doctor-list"));
    D.DEFAULT_DIAGNOSTICS.forEach(function (d) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", d.name), el("span", "flat-row-sub", d.detail));
      var cls = d.status === "ready" ? "text-ok" : (d.status === "missing" ? "text-warn" : "text-danger");
      var txt = d.status === "ready" ? "正常" : (d.status === "missing" ? "未配置" : "异常");
      row.append(main, el("span", "flat-row-meta " + cls, txt));
      list.appendChild(row);
    });
    $("diag-raw-pre").textContent = JSON.stringify({ checked_at: new Date().toLocaleString(), checks: D.DEFAULT_DIAGNOSTICS }, null, 2);
  }
  function renderPlugins() {
    var list = clear($("plugin-list"));
    state.plugins.forEach(function (p) {
      var row = el("div", "flat-row");
      var main = el("div", "flat-row-main");
      main.append(el("span", "flat-row-title", p.name + " · " + p.version), el("span", "flat-row-sub", p.kind + " · " + p.note));
      var right = el("div", "row");
      if (p.update) {
        var upd = el("button", "btn-subtle btn-sm", "更新 " + p.update);
        upd.type = "button";
        upd.onclick = function () { p.rollback = p.version; p.version = p.update; p.update = null; renderPlugins(); };
        right.appendChild(upd);
      }
      if (p.rollback) {
        var rb = el("button", "btn-text btn-sm", "回滚");
        rb.type = "button";
        rb.title = "回滚至 " + p.rollback;
        rb.onclick = function () { var prev = p.rollback; p.rollback = p.version; p.version = prev; renderPlugins(); };
        right.appendChild(rb);
      }
      var tg = el("button", "btn-text btn-sm", p.enabled ? "停用" : "启用");
      tg.type = "button";
      tg.onclick = function () { p.enabled = !p.enabled; renderPlugins(); };
      right.appendChild(tg);
      row.append(main, right);
      list.appendChild(row);
    });
  }

  /* ==================== 快捷命令面板（Ctrl+K / Cmd+K） ==================== */
  var paletteDlg = $("palette-dialog");
  var paletteInput = $("palette-input");
  var paletteList = $("palette-list");
  var paletteIdx = 0;
  var paletteItems = [];

  function buildPaletteCommands() {
    var cmds = [
      { label: "对话", hint: "页面", run: function () { switchTab("chat", false); } },
      { label: "养成", hint: "页面", run: function () { switchTab("growth", false); } },
      { label: "记忆", hint: "页面", run: function () { switchTab("memory", false); } },
      { label: "任务与技能", hint: "页面", run: function () { switchTab("tasks", false); } },
      { label: "设置", hint: "页面", run: function () { switchTab("wizard", false); } },
      { label: "诊断与插件", hint: "页面", run: function () { switchTab("doctor", false); } },
      { label: "切换浅色 / 深色主题", hint: "外观", run: function () { state.theme = state.theme === "light" ? "dark" : "light"; applyTheme(); } },
      { label: "打开模型与隐私选择器", hint: "对话", run: function () { switchTab("chat", false); $("route-open").click(); } }
    ];
    GROUPS.forEach(function (g) {
      cmds.push({ label: "设置 › " + g.title, hint: g.idx, run: function () { switchTab("wizard", false); settingsCtrl.open(g.id, false); } });
    });
    return cmds;
  }

  function renderPalette() {
    var q = paletteInput.value.trim().toLowerCase();
    paletteItems = buildPaletteCommands().filter(function (c) { return !q || (c.label + c.hint).toLowerCase().indexOf(q) !== -1; });
    if (paletteIdx >= paletteItems.length) paletteIdx = 0;
    clear(paletteList);
    if (!paletteItems.length) {
      paletteList.appendChild(el("p", "muted", "没有匹配的快捷项。"));
      return;
    }
    paletteItems.forEach(function (c, i) {
      var b = el("button", "palette-item" + (i === paletteIdx ? " palette-item--active" : ""));
      b.type = "button";
      b.setAttribute("role", "option");
      b.setAttribute("aria-selected", String(i === paletteIdx));
      var l = el("span", "palette-item-left", c.label);
      b.append(l, el("span", "palette-kbd", c.hint));
      b.onclick = function () { closeSheet(paletteDlg); c.run(); };
      paletteList.appendChild(b);
    });
  }

  function openPalette() {
    paletteInput.value = "";
    paletteIdx = 0;
    renderPalette();
    openSheet(paletteDlg, document.activeElement);
    setTimeout(function () { paletteInput.focus(); }, 20);
  }
  $("btn-open-palette").addEventListener("click", function () { closeMore(); openPalette(); });
  paletteInput.addEventListener("input", function () { paletteIdx = 0; renderPalette(); });
  paletteInput.addEventListener("keydown", function (e) {
    if (e.key === "ArrowDown") { e.preventDefault(); paletteIdx = (paletteIdx + 1) % Math.max(1, paletteItems.length); renderPalette(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); paletteIdx = (paletteIdx - 1 + Math.max(1, paletteItems.length)) % Math.max(1, paletteItems.length); renderPalette(); }
    else if (e.key === "Enter" && paletteItems[paletteIdx]) { e.preventDefault(); var item = paletteItems[paletteIdx]; closeSheet(paletteDlg); item.run(); }
  });
  document.addEventListener("keydown", function (e) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (paletteDlg.open) closeSheet(paletteDlg);
      else openPalette();
    }
  });
  $("btn-run-doctor").addEventListener("click", renderDoctor);
  $("check-plugins").addEventListener("click", function () { $("plugin-status").textContent = "已检查本地更新目录。"; });
  $("install-plugin").addEventListener("click", function () { $("plugin-status").textContent = "请选择本地插件文件以核对权限后安装。"; });

  /* ==================== 外部评审台注入（app.html 本身无任何演示控件） ==================== */
  function applyScenario(name) {
    closeSheet($("route-dialog"));
    closeSheet($("confirm-dialog"));
    stopStreaming(false);
    state.pendingProposal = null;
    state.skillOffer = null;
    state.connected = true;
    renderConn();

    var sc = D.REVIEW_SCENARIOS;
    if (!name || name === "empty") {
      state.messages = [];
      switchTab("chat", false);
      renderTimeline();
    } else if (name === "conversation") {
      state.messages = clone(sc.conversation);
      switchTab("chat", false);
      renderTimeline();
      scrollDown();
    } else if (name === "bubbles") {
      state.messages = clone(sc.bubbles);
      switchTab("chat", false);
      renderTimeline();
      scrollDown();
    } else if (name === "router") {
      state.messages = clone(sc.conversation);
      switchTab("chat", false);
      renderTimeline();
      $("route-open").click();
    } else if (name === "tool_auth") {
      state.messages = clone(sc.tool_auth.messages);
      state.pendingProposal = clone(sc.tool_auth.proposal);
      state.pendingProposal._expanded = true;
      switchTab("chat", false);
      renderTimeline();
      scrollDown();
    } else if (name === "tool_login") {
      state.messages = clone(sc.tool_login.messages);
      state.pendingProposal = clone(sc.tool_login.proposal);
      switchTab("chat", false);
      renderTimeline();
    } else if (name === "tool_free_block") {
      state.messages = clone(sc.tool_free_block.messages);
      state.pendingProposal = clone(sc.tool_free_block.proposal);
      state.pendingProposal._expanded = true;
      switchTab("chat", false);
      renderTimeline();
    } else if (name === "task_running") {
      state.tasks = clone(sc.running_tasks);
      switchTab("tasks", false);
      renderTasks();
    } else if (name === "skill_install") {
      state.messages = clone(sc.skill_offer.messages);
      state.skillOffer = clone(sc.skill_offer.offer);
      state.skillOffer._expanded = true;
      switchTab("chat", false);
      renderTimeline();
      scrollDown();
    } else if (name === "settings_closed") {
      switchTab("wizard", false);
      settingsCtrl.triggerSearch("");
      settingsCtrl.closeAll();
    } else if (name === "settings_models") {
      switchTab("wizard", false);
      settingsCtrl.open("models", true);
    } else if (name === "settings_search") {
      switchTab("wizard", false);
      settingsCtrl.triggerSearch("采样温度");
    } else if (name === "settings_error") {
      settingsCtrl.triggerSaveError();
    } else if (name === "growth") {
      switchTab("growth", false);
    } else if (name === "memory") {
      switchTab("memory", false);
    } else if (name === "doctor") {
      switchTab("doctor", false);
    } else if (name === "tasks_empty") {
      state.tasks = [];
      state.skills = [];
      switchTab("tasks", false);
      renderTasks();
    }
  }

  window.addEventListener("message", function (ev) {
    var d = ev.data;
    if (!d || d.source !== "meapet-v2-workbench") return;
    if (d.theme) state.theme = d.theme;
    if (typeof d.scale === "number") state.scale = d.scale;
    if (typeof d.reducedMotion === "boolean") state.reducedMotion = d.reducedMotion;
    applyTheme();
    if (d.scenario) applyScenario(d.scenario);
  });

  /* ==================== 初始化 ==================== */
  renderModelsPool();
  renderCliTools();
  settingsCtrl = initSettings();
  renderConn();
  renderRouteChip();
  renderTimeline();
  renderGrowth();
  renderMemory();
  renderTasks();
  renderDoctor();
  renderPlugins();
  applyTheme();

  var qs = new URLSearchParams(window.location.search);
  if (qs.get("theme") === "dark" || qs.get("theme") === "light") state.theme = qs.get("theme");
  if (qs.get("scale")) state.scale = Number(qs.get("scale")) || 1;
  if (qs.get("reducedMotion") === "1") state.reducedMotion = true;
  applyTheme();
  if (qs.get("scenario")) applyScenario(qs.get("scenario"));
})();
