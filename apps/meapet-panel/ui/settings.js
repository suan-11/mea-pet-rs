// 7 collapsible settings groups, each with its own secondary "高级设置" section.
// Preserves exact pre-search open/collapsed states when clearing search.

const byId = id => document.getElementById(id);
const checked = id => Boolean(byId("cfg-" + id)?.checked);
const on = id => (checked(id) ? "已开启" : "已关闭");

const sections = [
  {
    id: "models",
    index: "01",
    title: "模型与费用",
    path: "M4 7l8-4 8 4-8 4z M4 12l8 4 8-4 M4 17l8 4 8-4",
    common: ["model-providers", "route-settings", "settings-connection"],
    adv: "settings-models-adv",
    aliases: ["仅本机", "仅本地", "模型请求仅发往本机", "local_only", "本机隐私", "模型提供商", "服务商", "服务地址", "凭据", "Ollama", "Strata"],
    advAliases: ["仅本机", "仅本地", "模型请求仅发往本机", "local_only", "本机隐私"],
    state: () => {
      const parts = [checked("route-free") ? "免费" : "自定费用"];
      if (checked("route-local")) parts.push("仅本机");
      return parts.join(" · ");
    },
  },
  {
    id: "tools",
    index: "02",
    title: "工具与权限",
    path: "M9 4v5m6-5v5M6 9h12v3a6 6 0 0 1-12 0zM12 18v3",
    common: ["settings-cli", "settings-agents"],
    aliases: ["聊天权限", "工具连接器", "连接器管理"],
    adv: "settings-tools-adv",
    state: () => byId("cli-settings")?.dataset.state || "按次确认",
  },
  {
    id: "pet",
    index: "03",
    title: "外观与互动",
    path: "M12 3a9 9 0 1 0 0 18c1.1 0 2-.9 2-2 0-.5-.2-1-.5-1.3-.3-.3-.5-.8-.5-1.3 0-1.1.9-2 2-2h2.3a3.7 3.7 0 0 0 3.7-3.7C21 6.5 17 3 12 3z",
    common: ["settings-display", "l2d-crop-details"],
    aliases: ["形象", "形象插件"],
    adv: "settings-pet-adv",
    state: () => ({ light: "浅色", dark: "深色", system: "跟随系统" }[byId("cfg-theme")?.value] || "深色"),
  },
  {
    id: "audio",
    index: "04",
    title: "语音与听写",
    path: "M4 10v4m4-8v12m4-15v18m4-14v10m4-7v4",
    common: ["settings-speech"],
    adv: "settings-audio-adv",
    state: () =>
      checked("tts-enabled")
        ? checked("voice-enabled")
          ? "双向语音"
          : "播报开启"
        : checked("voice-enabled")
          ? "听写开启"
          : "已关闭",
  },
  {
    id: "privacy",
    index: "05",
    title: "视觉与记忆",
    path: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12 M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
    common: ["settings-vision"],
    adv: "settings-privacy-adv",
    state: () =>
      checked("watcher-enabled")
        ? "观察开启"
        : checked("mem-enabled")
          ? "记忆开启"
          : "已关闭",
  },
  {
    id: "messages",
    index: "06",
    title: "消息接入",
    path: "M5 5h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H9l-5 3v-3a2 2 0 0 1-1-2V7a2 2 0 0 1 2-2M8 10h8m-8 4h5",
    common: ["settings-onebot"],
    adv: "settings-messages-adv",
    state: () => on("onebot-enabled"),
  },
  {
    id: "checks",
    index: "07",
    title: "检测与更新",
    path: "M4 11a8 8 0 0 1 14-4l2 2M20 4v5h-5M20 13a8 8 0 0 1-14 4l-2-2M4 20v-5h5",
    common: ["settings-checks-common"],
    adv: "settings-checks-adv",
    state: () => "手动检测",
  },
];

function el(tag, cls = "", text = "") {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text) node.textContent = text;
  return node;
}

function makeIcon(d, cls = "icon icon-sm") {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", cls);
  const path = document.createElementNS(svg.namespaceURI, "path");
  path.setAttribute("d", d);
  svg.append(path);
  return svg;
}

export function groupSettings() {
  const form = byId("config-wizard-form");
  const host = byId("settings-sections");
  const search = byId("settings-search");
  const emptyHint = byId("settings-empty");
  const pool = byId("settings-pool");
  const links = byId("settings-links");
  const toolLink = byId("settings-tools-result");
  const pluginLink = byId("settings-plugin-result");
  const serviceLink = byId("settings-mcp-result");
  let toolNames = [];

  const groups = sections.map(spec => {
    const box = document.createElement("details");
    box.id = "group-" + spec.id;

    const summary = document.createElement("summary");
    const iconTile = el("span", "s-icon");
    iconTile.append(makeIcon(spec.path));

    const titleWrap = el("span", "s-title-wrap");
    titleWrap.append(el("span", "s-index", spec.index), el("span", "s-title", spec.title));

    const tag = el("span", "settings-state");
    const chev = el("span", "s-chevron");
    chev.append(makeIcon("m9 6 6 6-6 6"));

    summary.append(iconTile, titleWrap, tag, chev);

    const body = el("div", "settings-body");
    for (const itemId of spec.common) {
      const node = byId(itemId);
      if (node) body.append(node);
    }

    const advNode = byId(spec.adv);
    let advDetails = null;
    if (advNode) {
      advDetails = document.createElement("details");
      advDetails.className = "adv-details";
      advDetails.id = "adv-" + spec.id;
      const advSum = document.createElement("summary");
      const advChev = el("span", "adv-chevron");
      advChev.append(makeIcon("m9 6 6 6-6 6"));
      advSum.append(advChev, el("span", "", "高级设置"));
      advDetails.append(advSum, advNode);
      body.append(advDetails);
    }

    box.append(summary, body);
    host.append(box);

    // Label-only search index (never reads passwords, values, or tokens)
    const commonLabels = [];
    for (const itemId of spec.common) {
      const node = byId(itemId);
      if (node) {
        commonLabels.push(
          ...Array.from(node.querySelectorAll("legend, summary, label, .field-label"), n => n.textContent)
        );
      }
    }
    const nestedDetails = Array.from(body.querySelectorAll("details"));
    const wordsAll = [
      spec.title,
      ...(spec.aliases || []),
      ...Array.from(body.querySelectorAll("legend, summary, label, .field-label"), n => n.textContent),
    ]
      .join(" ")
      .toLowerCase();
    const wordsCommon = [spec.title, ...commonLabels].join(" ").toLowerCase();
    const advAliases = (spec.advAliases || []).map(a => a.toLowerCase());

    return { spec, box, tag, advDetails, nestedDetails, wordsAll, wordsCommon, advAliases };
  });

  if (pool && pool.childElementCount === 0) {
    pool.remove();
  }

  let preSearchOpen = null;

  function captureOpenStates() {
    const snap = new Map();
    for (const g of groups) {
      snap.set(g.box, g.box.open);
      for (const d of g.nestedDetails) {
        snap.set(d, d.open);
      }
    }
    return snap;
  }

  function restoreOpenStates(snap) {
    if (!snap) return;
    for (const [detailsEl, wasOpen] of snap.entries()) {
      detailsEl.open = wasOpen;
    }
  }

  function clearFlash() {
    form.querySelectorAll(".field--flash").forEach(n => n.classList.remove("field--flash"));
  }

  function update() {
    for (const g of groups) {
      const txt = g.spec.state();
      g.tag.textContent = txt;
      g.tag.title = txt;
    }
  }

  function filter() {
    const q = search.value.trim().toLowerCase();
    clearFlash();

    if (!q) {
      links.hidden = true;
      for (const g of groups) g.box.hidden = false;
      if (preSearchOpen) {
        restoreOpenStates(preSearchOpen);
        preSearchOpen = null;
      }
      if (emptyHint) emptyHint.hidden = true;
      return;
    }

    if (!preSearchOpen) {
      preSearchOpen = captureOpenStates();
    }

    const namedTool = toolNames.some(name => name.includes(q));
    toolLink.hidden = !namedTool && !["工具", "本机工具", "技能", "基础能力"].includes(q);
    toolLink.dataset.query = namedTool ? q : "";
    pluginLink.hidden = !["插件管理", "管理插件", "安装插件", "插件更新", "连接器", "形象插件", "plugin"].some(s => s.includes(q));
    serviceLink.hidden = !["mcp 服务", "mcp服务", "外部服务"].some(s => s.includes(q));
    links.hidden = toolLink.hidden && pluginLink.hidden && serviceLink.hidden;
    let matchCount = links.hidden ? 0 : 1;
    for (const g of groups) {
      // Dynamic tool names are plain labels. Never index input or permission values.
      const matched = g.wordsAll.includes(q) || (g.spec.id === "tools" &&
        Array.from(byId("cli-settings")?.querySelectorAll(".cli-row-title, .tool-section-title") || [])
          .some(label => label.textContent.toLowerCase().includes(q)));
      g.box.hidden = !matched;
      if (!matched) continue;
      matchCount += 1;
      g.box.open = true;

      // Expand any nested <details> (including .adv-details) whose label text contains query
      for (const d of g.nestedDetails) {
        const labelText = Array.from(d.querySelectorAll("legend, summary, label, .field-label"))
          .map(n => n.textContent)
          .join(" ")
          .toLowerCase();
        if (labelText.includes(q)) {
          d.open = true;
          for (let p = d.parentElement; p && p !== g.box; p = p.parentElement) {
            if (p.tagName === "DETAILS") p.open = true;
          }
        }
      }
      // If query didn't match common labels, ensure adv-details opens when matching inside adv or advAliases
      if (g.advDetails && !g.wordsCommon.includes(q)) {
        const advText = Array.from(g.advDetails.querySelectorAll("legend, summary, label, .field-label"))
          .map(n => n.textContent)
          .join(" ")
          .toLowerCase();
        if (advText.includes(q) || g.advAliases.some(a => a.includes(q) || q.includes(a))) {
          g.advDetails.open = true;
        }
      }
    }
    if (emptyHint) emptyHint.hidden = matchCount > 0;
  }

  function clearSearch({ restore = true } = {}) {
    if (!search.value && !preSearchOpen) return;
    search.value = "";
    links.hidden = true;
    for (const g of groups) g.box.hidden = false;
    if (restore && preSearchOpen) {
      restoreOpenStates(preSearchOpen);
    }
    preSearchOpen = null;
    if (emptyHint) emptyHint.hidden = true;
  }

  function openGroup(id, { adv = false, focusEl = null } = {}) {
    clearSearch({ restore: false });
    const g = groups.find(item => item.spec.id === id);
    if (!g) return;
    g.box.hidden = false;
    g.box.open = true;
    if (adv && g.advDetails) g.advDetails.open = true;
    const target = focusEl || g.box;
    target.scrollIntoView({ block: "nearest", behavior: "instant" });
    if (focusEl) {
      clearFlash();
      const row = focusEl.closest(".field-group, .adv-block, .checkbox-row") || focusEl;
      row.classList.add("field--flash");
      if (typeof focusEl.focus === "function") focusEl.focus();
    }
  }

  function openField(target) {
    if (!target) return;
    clearSearch({ restore: false });
    for (let p = target; p; p = p.parentElement) {
      if (p.tagName === "DETAILS") p.open = true;
      if (p.classList?.contains("disclosure-body") && p.hidden) p.hidden = false;
    }
    const row = target.closest(".field-group, .adv-block, .checkbox-row") || target;
    clearFlash();
    row.classList.add("field--flash");
    target.scrollIntoView({ block: "center", behavior: "instant" });
    if (typeof target.focus === "function") target.focus();
  }

  search.addEventListener("input", filter);
  search.addEventListener("keydown", e => {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "Enter") {
      e.preventDefault();
      if (!links.hidden) {
        links.querySelector("button:not([hidden])")?.click();
        return;
      }
      const elMatch = groups.find(g => !g.box.hidden);
      if (elMatch) {
        elMatch.box.open = true;
        elMatch.box.scrollIntoView({ block: "nearest", behavior: "instant" });
      }
    } else if (e.key === "Escape" && search.value) {
      e.preventDefault();
      e.stopPropagation();
      search.value = "";
      filter();
    }
  });

  form.addEventListener("change", update);
  form.addEventListener(
    "invalid",
    ev => {
      openField(ev.target);
    },
    true
  );

  // Subtle sticky border when scrolling settings
  const mainArea = document.querySelector(".main-area");
  const stickyTop = form.querySelector(".settings-top");
  if (mainArea && stickyTop) {
    mainArea.addEventListener(
      "scroll",
      () => {
        stickyTop.classList.toggle("settings-top--stuck", mainArea.scrollTop > 8);
      },
      { passive: true }
    );
  }

  update();

  return {
    update,
    refreshSearch: items => {
      if (Array.isArray(items)) toolNames = items.flatMap(item => [item.name, item.id])
        .filter(name => typeof name === "string").map(name => name.toLowerCase());
      if (search.value.trim()) filter();
    },
    clearSearch,
    open: id => openGroup(id),
    openAdvanced: (id, focusId = null) => openGroup(id, { adv: true, focusEl: focusId ? byId(focusId) : null }),
    openField,
    sections: sections.map(s => ({ id: s.id, title: s.title, index: s.index })),
  };
}
