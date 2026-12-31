// Loaded on the first visit. All strings from plugins, agents and jobs are plain text.
export function createTaskPanel(callBackend) {
  const el = id => document.getElementById("task-" + id);
  const node = (tag, text, cls) => {
    const item = document.createElement(tag);
    if (cls) item.className = cls;
    if (text != null) item.textContent = text;
    return item;
  };
  const row = () => node("div", "", "task-row");
  const pretty = value => typeof value === "string" ? value : JSON.stringify(value, null, 2);
  const review = el("review");
  const input = el("input");
  const routes = el("route");
  const types = {text: "文本", integer: "整数", integers: "整数数组", lines: "文本数组", ledger: "原单和退款记录"};
  let items = [], drafts = [], selected, job, timer, reviewing, generation, busy = false;
  let creation = false, lastSample = "", factor, preset, filtered;

  function message(text = "", error = false) {
    el("message").textContent = text;
    el("message").dataset.error = String(error);
  }
  async function task(action, fields = {}) {
    const response = await callBackend("skill_task", {request: {action, ...fields}});
    if (!response.ok) throw new Error(response.detail);
    return response.payload;
  }
  async function run(fn) {
    if (busy) return;
    busy = true;
    el("editor").setAttribute("aria-busy", "true");
    message();
    try { await fn(); }
    catch (e) { message(String(e), true); }
    finally {
      busy = false;
      el("editor").setAttribute("aria-busy", "false");
    }
  }
  function button(parent, text, fn, primary = false) {
    const b = node("button", text, primary ? "btn-primary" : "btn-secondary btn-compact");
    b.type = "button";
    b.onclick = () => run(fn);
    parent.append(b);
    return b;
  }
  function detail(parent, title, data, open = false) {
    const box = node("details");
    box.open = open;
    box.append(node("summary", title), node("pre", pretty(data)));
    parent.append(box);
  }
  function updateVisibility() {
    const occupied = Boolean(job || generation);
    for (const id of ["search", "library", "drafts", "editor"]) el(id).hidden = occupied;
    if (!occupied) el("drafts").hidden = !drafts.length;
    el("progress").hidden = !job || Boolean(reviewing);
    el("mark").textContent = reviewing ? " · 待确认" : job ? " · 进行中" : "";
    review.hidden = !review.childElementCount;
  }

  function paintLibrary() {
    const target = el("library");
    target.replaceChildren();
    const displayed = filtered ?? items;
    for (const item of displayed) {
      const b = button(target, item.name + (item.active ? "" : " · 已归档"), () => select(item));
      b.title = item.description;
      b.dataset.id = item.id;
      b.setAttribute("aria-pressed", String(!creation && item.id === selected?.id));
    }
    const tray = el("drafts");
    tray.replaceChildren();
    for (const item of drafts) {
      const b = button(tray, "草稿 · " + item.name, () => select(item));
      b.title = new Date(item.expires * 1000).toLocaleString() + " 到期";
      b.setAttribute("aria-pressed", String(!creation && item.sig === selected?.sig));
    }
    updateVisibility();
  }
  function controls() {
    const target = el("params");
    target.replaceChildren();
    factor = preset = null;
    target.hidden = creation || !selected.active || selected.factor == null;
    if (target.hidden) return;
    factor = node("input", null, "text-input");
    Object.assign(factor, {type: "number", min: "-1000000", max: "1000000", step: "1", value: selected.factor});
    factor.setAttribute("aria-label", "本次倍率");
    target.append(node("span", "本次倍率"), factor);
    factor.oninput = () => { preset = null; };
    for (const p of selected.presets || []) {
      button(target, p.name + " × " + p.value, () => { factor.value = p.value; preset = p.name; });
    }
  }
  function select(item, create = false, keepInput = false) {
    selected = item;
    creation = create;
    if (!job && !generation) review.replaceChildren();
    el("author").hidden = !creation;
    el("run").hidden = el("new").hidden = creation;
    el("archive").hidden = creation || item.builtin || !item.active;
    el("rollback").hidden = creation || !item.rollback;
    el("run").textContent = item.active === false ? "允许本次测试归档版" : "允许并运行一次";
    el("name").textContent = creation ? "新技能" : item.name + (item.builtin ? " · 内置" : item.version ? " · " + item.version : " · 草稿");
    el("description").textContent = creation ? "先选验收目标。生成前会再次检查本地是否可复用。" :
      (item.description || "草稿不会直接运行，需重新验收。") + (item.suggest_archive ? " 60 天未使用，建议归档。" : "");
    const kind = item.input ?? (typeof item.example === "string" ? "text" : "integer");
    el("input-label").textContent = "本次输入 · " + types[kind] + (kind === "text" ? "" : "（JSON）");
    const sample = pretty(item.example);
    if (!keepInput && (!input.value || input.value === lastSample)) input.value = sample;
    lastSample = sample;
    controls();
    paintLibrary();
  }
  function create() {
    const checklist = el("contract").value === "module_checklist";
    const text = checklist || el("contract").value === "sorted_unique";
    el("factor-label").hidden = el("contract").value !== "scale";
    const example = checklist ? "apps/meapet-panel/ui/app.js\ncrates/meapet-core/src/lib.rs\napps/meapet-panel/ui/index.html\napps/meapet-panel/ui/app.js" : text ? "香蕉\n苹果\n香蕉" : 21;
    select({input: text ? "text" : "integer", example}, true);
    if (checklist) {
      el("input-label").textContent = "Git 变更路径 · 每行一条，粘贴 git diff --name-only 的输出";
      el("rhai").checked = false;
    }
    routeHint();
  }
  function routeHint() {
    const file = routes.value === "file";
    el("model-label").hidden = !["ollama", "strata"].includes(routes.value);
    const model = el("model");
    if (model.dataset.provider !== routes.value) {
      model.dataset.provider = routes.value;
      model.value = routes.value === "strata" ? "qwen4-35b-a3b-ud-iq4_xs" : "";
      model.placeholder = routes.value === "strata" ? "已在 Strata 加载的模型 ID" : "例如 qwen3.5:4b";
    }
    el("file").hidden = !file;
    el("rhai-label").hidden = file || el("contract").value === "module_checklist";
    el("preview").textContent = file ? "允许本次测试并预览" : "检查复用并预览请求";
    el("route-hint").textContent = file ? "仅导入 Skill JSON。测试通过后可核对源码再决定是否安装。" :
      routes.value === "strata" ? "只连接 127.0.0.1:8085 上已就绪的 Strata。仅发送任务规则与合成样例。" :
      "生成器只接收任务规则和合成样例。可在「插件」中安装并审核工具连接器。";
  }
  async function library() {
    const data = await task("list");
    items = data.items;
    drafts = data.drafts;
    filtered = null;
    el("match").textContent = "";
    if (!creation) {
      selected = (selected?.sig ? drafts.find(p => p.sig === selected.sig) : items.find(p => p.id === selected?.id)) ?? items[0];
    }
    return data.current;
  }
  async function refresh(skillId) {
    if (busy || generation) {
      if (skillId) message("请先处理当前任务，再切换工具。");
      return;
    }
    await run(async () => {
      const current = await library();
      if (current) {
        if (current !== job || !reviewing) follow(current);
      } else if (job) {
        await poll(job);
      } else if (skillId && !review.childElementCount) {
        const item = items.find(p => p.id === skillId);
        if (!item) {
          paintLibrary();
          message("此工具已经变更，请刷新工具清单。", true);
        } else if (creation || (selected?.id !== skillId && input.value && input.value !== lastSample)) {
          paintLibrary();
          message("保留了当前输入。请先处理草稿，再从技能库选择“" + item.name + "”。");
        } else {
          select(item);
          el("name").scrollIntoView({ block: "nearest" });
        }
      } else if (!review.childElementCount) {
        select(selected, creation);
      } else {
        paintLibrary();
      }
      const res = await callBackend("manage_plugin", {action: "list", pluginId: "", package: ""});
      const last = routes.value;
      for (const o of [...routes.options]) if (o.value.startsWith("adapter:")) o.remove();
      for (const p of res.payload.plugins.filter(p => p.kind === "cli" && p.enabled && p.cli)) {
        routes.add(new Option(p.id + (p.cli.mode === "offline" ? " · 隔离执行" : " · 手动交接"), "adapter:" + p.id));
      }
      if ([...routes.options].some(o => o.value === last)) routes.value = last;
      routeHint();
    });
  }

  function integer(field) {
    if (!field.value || !field.checkValidity() || !Number.isSafeInteger(field.valueAsNumber)) throw new Error("请输入有效的整数倍率");
    return field.valueAsNumber;
  }
  function value() {
    const kind = selected.input ?? (typeof selected.example === "string" ? "text" : "integer");
    if (kind === "text") return input.value;
    let v;
    try { v = JSON.parse(input.value); }
    catch { throw new Error("请按示例格式输入 JSON。"); }
    const check = x => {
      if (typeof x === "number" && !Number.isSafeInteger(x)) throw new Error("请输入可精确表示的整数。");
      if (x && typeof x === "object") Object.values(x).forEach(check);
    };
    check(v);
    return v;
  }
  async function start(source) {
    const result = await task("start", {source, input: value(), read_once: true, preview_once: true});
    follow(result.job_id);
  }
  function local() {
    if (selected.sig) return start({kind: "draft", sig: selected.sig});
    const source = {kind: selected.active ? "installed" : "restore", id: selected.id};
    if (preset) source.preset = preset;
    else if (factor && integer(factor) !== selected.factor) source.factor = integer(factor);
    return start(source);
  }

  function reuse(found) {
    generation = null;
    const item = found.draft ? drafts.find(p => p.sig === found.draft) : items.find(p => p.id === found.id);
    if (!item) throw new Error("能力库已变化，请刷新。");
    filtered = null;
    select(item, false, true);
    if (factor && found.factor != null) factor.value = found.factor;
    message("已有可复用的" + (found.draft ? "草稿" : found.active ? "能力" : "归档，请先恢复") + "。未调用生成器，请核对后运行。");
  }
  async function preview() {
    const contract = el("contract").value === "scale" ? {scale: {factor: integer(el("factor"))}} : el("contract").value;
    if (routes.value === "file") {
      const file = el("file").files[0];
      if (!file || file.size > 65536) throw new Error("请选择不超过 64 KiB 的技能文件。");
      return start({kind: "package", contract, package: await file.text()});
    }
    const route = ["ollama", "strata"].includes(routes.value) ? {kind: routes.value, model: el("model").value.trim()}
      : {kind: "adapter", id: routes.value.slice("adapter:".length)};
    const data = value();
    const p = await task("preview_author", {contract, route, input: data, allow_rhai: el("rhai").checked});
    if (p.state === "reuse") return reuse(p);
    generation = p;
    review.replaceChildren();
    const manual = p.route.mode === "manual";
    review.append(node("h3", manual ? "手动交接" : "确认本次生成"),
      node("p", manual ? "未启动 CLI。请自行核对外部工具的费用和权限，只粘贴其返回的工作流 JSON。" :
        "最多生成一次、修复一次。本次只允许读取已选输入并预览结果。授权 5 分钟有效。", "helper-text"));
    detail(review, "本机待处理输入", data);
    detail(review, "执行方式与授权范围", {...p.route, permissions: p.permissions, allow_rhai: p.allow_rhai}, true);
    detail(review, "提供给生成器的完整请求", p.prompt, true);
    let reply;
    if (manual) {
      reply = node("textarea", "", "chat-textarea");
      reply.placeholder = "粘贴返回的 JSON";
      reply.setAttribute("aria-label", "返回的工作流 JSON");
      reply.maxLength = 65536;
      reply.spellcheck = false;
      review.append(reply);
    }
    const actions = row();
    button(actions, manual ? "允许本次测试" : "确认本次生成和测试", async () => {
      if (manual && !reply.value.trim()) throw new Error("请先粘贴返回的 JSON。");
      try {
        const r = await task("confirm_author", {seal: p.seal, input: data, approved: true, reply: reply?.value});
        if (r.state === "reuse") return reuse(r);
        follow(r.job_id);
      } catch (e) {
        generation = null;
        review.replaceChildren();
        updateVisibility();
        throw e;
      }
    }, true);
    button(actions, "返回", async () => {
      await task("drop_author");
      generation = null;
      review.replaceChildren();
      updateVisibility();
    });
    review.append(actions);
    updateVisibility();
  }

  function follow(id) {
    generation = reviewing = null;
    job = id;
    el("rhai").checked = false;
    el("file").value = "";
    review.replaceChildren();
    el("stage").textContent = "正在准备任务…";
    el("cancel").disabled = false;
    updateVisibility();
    void poll(id);
  }
  async function poll(id) {
    clearTimeout(timer);
    try {
      const r = await task("status", {job_id: id});
      if (job !== id || reviewing) return;
      if (r.state === "running") {
        el("stage").textContent = r.stage;
        timer = setTimeout(() => void poll(id), 800);
      } else if (r.seal) {
        reviewing = r;
        showReview(r);
      } else {
        job = null;
        updateVisibility();
        message(r.message || (r.state === "cancelled" ? "任务已取消。" : "任务已结束。"), Boolean(r.message));
      }
    } catch (e) {
      if (job === id) message("暂时无法读取进度，请刷新。 " + String(e), true);
    }
  }
  function foldReview(label) {
    const heading = review.firstElementChild;
    const toggle = node("button", "收起" + label, "btn-text btn-compact");
    toggle.type = "button";
    toggle.setAttribute("aria-expanded", "true");
    toggle.onclick = () => {
      const collapse = toggle.getAttribute("aria-expanded") === "true";
      for (const item of review.children) if (item !== heading) item.hidden = collapse;
      toggle.textContent = (collapse ? "展开" : "收起") + label;
      toggle.setAttribute("aria-expanded", String(!collapse));
    };
    heading.append(toggle);
  }
  function showReview(r) {
    review.replaceChildren();
    review.append(node("h3", r.skill.name + " · " + (r.verified ? "已通过验收" : r.report.error ? "验收失败" : "仅可预览")),
      node("p", "通过 " + r.report.passed + " 项 · 失败 " + r.report.failed + " 项 · 跳过 " + r.report.skipped + " 项", "helper-text"));
    if (r.report.error) review.append(node("p", r.report.error));
    if (r.duplicate) review.append(node("p", "已存在相同能力 · " + r.duplicate, "helper-text"));
    if (r.state === "review") {
      const out = node("pre", pretty(r.output));
      out.id = "task-result";
      review.append(out);
    }
    detail(review, "本次输入", r.input);
    detail(review, "验收明细", r.report.checks);
    detail(review, "来源、权限与版本", {
      技能: r.skill.id, 版本: r.skill.version, 验收目标: r.skill.contract, 权限: r.skill.permissions,
      新增权限: r.new_permissions, 生成器: r.generator || "无", 自动调用次数: r.generation_calls || 0,
      发出内容: r.external, 本机自动费用: r.cost, 运行版本: r.runtime,
      工作程序摘要: r.worker_sha256, 技能摘要: r.skill.sha256
    }, r.installable);
    if (r.previous) detail(review, "上个版本", r.previous);
    detail(review, "本次工作流源码", r.source);
    const actions = row();
    if (r.state === "review") {
      button(actions, "确认结果，仅用一次", () => decide(r, "once"), true).id = "task-once";
      if (r.installable) {
        button(actions, "保留草稿 7 天", () => decide(r, "later"));
        button(actions, r.previous ? "确认替换此版本" : "确认安装", () => decide(r, "install")).id = "task-install";
      }
      if (r.can_preset) {
        const name = node("input", null, "text-input");
        name.placeholder = "预设名称";
        name.maxLength = 32;
        name.setAttribute("aria-label", "预设名称");
        actions.append(name);
        button(actions, "保存倍率预设", () => decide(r, "preset", name.value.trim()));
      }
    }
    button(actions, "丢弃", () => decide(r, "discard")).id = "task-discard";
    review.append(actions);
    foldReview("审核");
    updateVisibility();
  }
  async function decide(r, decision, label) {
    const result = await task("decide", {job_id: r.job_id, seal: r.seal, decision, accepted: decision !== "discard", preset: label});
    job = reviewing = null;
    review.replaceChildren();
    updateVisibility();
    await library();
    const saved = items.find(p => p.id === r.skill.id && p.active);
    select(saved || (creation ? items[0] : selected));
    const delivered = result.state === "delivered";
    message(result.recommend ? "近 30 天多次成功使用。下次可在验收通过后选择安装。" :
      ({discard: "已丢弃。", later: "已保存草稿，7 天后过期。", once: "本次任务已完成。", install: "已安装，可在本地复用。", preset: "已保存倍率预设。"})[decision]);
    if (!delivered) return;
    review.append(node("h3", "本次结果"), node("pre", pretty(result.output)));
    const destination = row();
    const dir = node("input", null, "text-input");
    dir.placeholder = "本机目录的完整路径";
    dir.setAttribute("aria-label", "仅本次允许新建一个 JSON 的目录");
    destination.append(dir);
    button(destination, "仅在此目录新建一份 JSON", async () => {
      const result = await task("export", {directory: dir.value.trim(), job_id: r.job_id, create_once: true});
      destination.remove();
      message("已保存至 " + result.created);
    });
    review.append(destination);
    foldReview("结果");
    updateVisibility();
  }

  el("search").onsubmit = e => {
    e.preventDefault();
    void run(async () => {
      const query = el("query").value.trim();
      const found = query ? await task("search", {query}) : null;
      filtered = found?.candidates;
      const count = filtered?.length ?? items.length;
      el("match").textContent = !query ? "" : count ? "本地匹配 " + count + " 项，运行前请核对所选能力。" :
        "未找到匹配项。可以换个关键词，或创建技能。";
      if (found?.reuse?.draft) {
        reuse(found.reuse);
        el("match").textContent = "匹配到可复用草稿，需重新验收。";
      } else if (count) {
        select((filtered ?? items)[0]);
        if (factor && found?.reuse?.factor != null) factor.value = found.reuse.factor;
      } else if (found?.goal) {
        const goal = typeof found.goal === "string" ? found.goal : "scale";
        el("contract").value = goal;
        if (goal === "scale") el("factor").value = found.goal.scale.factor;
        create();
        el("match").textContent = "没有完全匹配的能力。请核对下方验收目标，尚未调用模型。";
      } else {
        el("match").textContent = "没有完全匹配的能力。可以换个关键词，或手动选择验收目标。";
        create();
      }
    });
  };
  el("refresh").onclick = refresh;
  el("example").onclick = () => { input.value = lastSample; };
  el("archive").onclick = () => run(async () => {
    await task("archive", {id: selected.id});
    await library();
    select(selected);
    message("已归档，重新验收后可恢复。");
  });
  el("rollback").onclick = () => run(() => start({kind: "rollback", id: selected.id}));
  el("run").onclick = () => run(local);
  el("new").onclick = create;
  el("contract").onchange = create;
  routes.onchange = routeHint;
  el("back").onclick = () => { filtered = null; select(items[0]); };
  el("preview").onclick = () => run(preview);
  el("cancel").onclick = () => run(async () => {
    await task("cancel", {job_id: job});
    el("cancel").disabled = true;
    el("stage").textContent = "正在取消…";
    reviewing = null;
    await poll(job);
  });
  return {refresh};
}
