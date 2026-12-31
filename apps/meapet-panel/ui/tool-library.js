// The host catalog determines what exists. Opening a tool preselects the task
// editor, which owns draft protection, permission checks and execution.
const byId = id => document.getElementById(id);
function node(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text != null) n.textContent = text;
  return n;
}
function action(text, fn, primary = false) {
  const b = node("button", (primary ? "btn-primary" : "btn-text") + " btn-compact", text);
  b.type = "button";
  b.onclick = fn;
  return b;
}

const inputs = {text:"文本", integer:"整数", integers:"一组整数", lines:"多行文本", ledger:"订单与退款记录"};
const iconPaths = {
  checklist: "M9 6h11M9 12h11M9 18h11M3 6l1 1 2-2M3 12l1 1 2-2M3 18l1 1 2-2",
  text: "M4 5h16M4 10h12M4 15h16M4 20h9",
  number: "M10 4 6 20M18 4l-4 16M4 9h16M3 15h16",
};
function icon(item) {
  const key = item.contract === "module_checklist" ? "checklist" :
    item.input?.startsWith("integer") ? "number" : "text";
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "icon tool-icon");
  svg.setAttribute("aria-hidden","true");
  const path = document.createElementNS(svg.namespaceURI, "path");
  path.setAttribute("d", iconPaths[key]);
  svg.append(path);
  return svg;
}

export function createToolLibrary({list, openSkill, openChat}) {
  const host = byId("local-tools");
  const library = byId("tool-library");
  const search = byId("tool-search");
  const status = byId("tool-status");
  const reload = byId("refresh-tools");
  let catalog, read = 0, basicOpen = false, archiveOpen = false;

  function render() {
    if (!catalog) return;
    const {items, worker_present: worker, current, drafts} = catalog;
    const q = search.value.trim().toLowerCase();
    const found = items.filter(item => [item.name, item.id, item.description, ...(item.aliases || [])]
      .some(value => value?.toLowerCase().includes(q)));
    const learned = found.filter(item => !item.builtin && item.active);
    const basic = found.filter(item => item.builtin && item.active);
    const archived = found.filter(item => !item.active);
    library.replaceChildren();
    search.hidden = !q && !items.some(item => !item.builtin);
    byId("tools-manage").textContent = drafts?.length ? "管理技能和草稿 · " + drafts.length : "管理技能";
    const blocked = !worker ? "缺少本机运行程序" : current ? "已有任务在处理" : "";
    status.textContent = blocked || (q ? "找到 " + found.length + " 项" : "");
    status.hidden = !status.textContent;

    function use(item, compact = false) {
      const label = !item.active ? "查看归档" : current ? "查看任务" : !worker ? "查看详情" :
        compact ? "查看" : "试一试";
      const b = action(label, () => openSkill(item.id), !compact && !blocked);
      b.setAttribute("aria-label", label + " · " + item.name);
      return b;
    }
    if (learned.length) {
      const grid = node("div", "tool-grid");
      for (const item of learned) {
        const card = node("article", "tool-tile");
        card.dataset.toolKind = "skill";
        card.dataset.toolId = item.id;
        const title = node("div", "tool-tile-heading");
        title.append(icon(item), node("h3", "section-subtitle", item.name));
        const row = node("div", "row-between");
        const checklist = item.contract === "module_checklist";
        const purpose = checklist
          ? "粘贴 Git 变更路径，按模块整理回归清单。"
          : item.description;
        row.append(node("span", "helper-text", blocked || ("可使用 · " +
          (checklist ? "每行一个路径" : inputs[item.input] || "本机运行"))), use(item));
        card.append(title, node("p", "tool-purpose", purpose), row);
        grid.append(card);
      }
      library.append(grid);
    } else if (!q) {
      const empty = node("div", "tool-welcome");
      empty.append(node("h3", "section-subtitle", "还没有保存的工具"),
        node("p", "helper-text", "在聊天里说说你想解决的问题。把验证通过的技能安装后，就能在这里再次使用。"),
        action("去聊天", openChat, true));
      library.append(empty);
    } else if (!found.length) {
      library.append(action("显示所有工具", () => { search.value = ""; render(); }));
    }

    function group(title, entries, kind) {
      if (!entries.length) return;
      const simple = kind === "builtin";
      const details = node("details", "tool-secondary");
      details.open = !!q || (simple ? basicOpen : archiveOpen);
      details.ontoggle = () => {
        if (q || !details.isConnected) return;
        if (simple) basicOpen = details.open;
        else archiveOpen = details.open;
      };
      details.append(node("summary", "", title + " · " + entries.length));
      if (simple) details.append(node("p", "helper-text", "这些小事可以直接交给 Mea 代办。"));
      for (const item of entries) {
        const row = node("div", "tool-secondary-row");
        row.dataset.toolKind = kind;
        row.dataset.toolId = item.id;
        row.append(node("span", "", item.name), use(item, true));
        details.append(row);
      }
      library.append(details);
    }
    group("基础能力", basic, "builtin");
    group("已归档", archived, "archive");
  }

  async function refresh(query) {
    if (typeof query === "string") search.value = query;
    const seq = ++read;
    host.setAttribute("aria-busy", "true");
    reload.disabled = true;
    try {
      const data = await list();
      if (seq !== read) return;
      if (!Array.isArray(data?.items) || typeof data.worker_present !== "boolean") throw Error();
      catalog = data;
      render();
    } catch {
      if (seq !== read) return;
      catalog = null;
      library.replaceChildren();
      status.hidden = false;
      status.textContent = "暂时读不到工具清单。请检查桌宠连接后刷新。";
    } finally {
      if (seq === read) {
        reload.disabled = false;
        host.removeAttribute("aria-busy");
      }
    }
  }
  search.oninput = render;
  reload.onclick = () => refresh();
  byId("tools-manage").onclick = () => openSkill();
  return {refresh};
}
