// Model router UI controller. The Rust host owns eligibility, billing,
// policy enforcement, availability and final selection.
// "模型请求仅发往本机" (local_only) lives strictly in Settings → Models → Advanced.

import { createModelProviders } from "./model-providers.js";
import { capabilities, capabilityOn, changeCapability, capabilityState,
  contextText, modelKey, probeRequest, validOrder } from "./model-preferences.js";

const $ = id => document.getElementById(id);

const costs = {
  local: "本地推理",
  free: "永久免费",
  free_quota: "有限免费额度",
  subscription: "订阅内",
  pay_as_you_go: "按量计费",
  unknown: "计费未知",
};
const scenes = {
  quick: "日常",
  role: "角色与情感",
  deep: "推理",
  code: "编程",
  vision: "识图",
  memory: "摘要",
};
const strategies = {
  fast: "极速",
  balanced: "均衡",
  deep: "深度思考",
  custom: "自定义",
};

function node(tag, cls = "", label = "") {
  const el = document.createElement(tag);
  if (cls) el.className = cls;
  if (label) el.textContent = label;
  return el;
}

function options(select, map) {
  select.replaceChildren(...Object.entries(map).map(([key, name]) => new Option(name, key)));
}

function detailsLine(status) {
  const last = status?.last;
  if (!last) return "尚无已完成的直连回复";
  return (
    "上次使用 " +
    last.model +
    " · " +
    (costs[last.billing] || last.billing) +
    " · " +
    (scenes[last.scene] || "自动") +
    " · " +
    last.reason
  );
}

// Match Model::local_controls. A loopback proxy or an arbitrary OpenAI
// endpoint is not evidence of free local inference.
function localModel(m) {
  if (!m || m.billing !== "local" || m.key_env || !m.model || /cloud/i.test(m.model)) return false;
  const base = m.api_base?.replace(/\/+$/, "");
  return (m.protocol === "ollama_chat" && base === "http://127.0.0.1:11434") ||
    (m.protocol === "openai_chat" && ["http://127.0.0.1:8085","http://127.0.0.1:8085/v1"].includes(base));
}

const localUses = ["chat","vision","skill_generation","tool_routing"];
export function createModelRouter({ call, manage, saved, switched }) {
  let pendingSwitches = 0;
  let status = null;
  let once = null;
  let pool = [];
  let lastSource = null;
  let order = {};
  let justSaved = false;
  let reports = new WeakMap();
  let savedChanges = new Set();
  const orderKind = $("route-order-kind");
  const orderList = $("route-order-list");
  options(orderKind, capabilities);
  orderKind.onchange = () => renderOrder();
  const providers = createModelProviders({
    invoke: request, models:()=>pool, changed:()=>renderPool(), addModel:p=>add(false,p),
  });

  const dlg = $("route-dialog");
  const model = $("route-model");
  const free = $("route-free");
  const scope = $("route-scope");
  const note = $("route-message");
  const btn = $("route-open");

  const effectiveFree = () => Boolean(status?.rules?.free_mode ?? status?.free_mode);
  const effectiveLocal = () => Boolean(status?.rules?.local_only ?? status?.local_only);
  const selected = () => once || status.session || status.default_choice;

  function paint() {
    if (!status) return;
    const c = selected();
    const isFree = effectiveFree() || Boolean(c.free_mode);
    const isLocal = effectiveLocal() || Boolean(c.local_only);
    const manual = status.models.find(m => m.id === c.model);
    const stratName = strategies[c.strategy] || "均衡";
    const parts = [
      once ? "本轮" : status.session ? "会话" : null,
      isFree ? "免费" : null,
      manual ? manual.model : stratName,
    ].filter(Boolean);

    if (status.mode === "agent") {
      btn.textContent = "Agent" + (isFree ? " · 免费" : "") + " ▾";
    } else {
      btn.textContent = (parts.join(" · ") || "模型") + " ▾";
    }
    const privacyHint = isLocal ? " · 当前规则仅发往本机" : "";
    btn.title = detailsLine(status) + privacyHint + "。点击选择模型和生效范围";
    $("route-last").textContent = detailsLine(status);
  }

  async function request(action, params = {}) {
    const reply = await call("model_route", { request: { action, ...params } });
    if (!reply?.ok || !reply.payload) throw Error(reply?.detail || "无法读取模型路由");
    return reply.payload;
  }

  async function invoke(action, params = {}) {
    const payload = await request(action, params);
    if (!payload.models) throw Error("无法读取模型路由");
    status = payload;
    paint();
    return status;
  }

  function refresh() {
    return invoke("status").catch(() => {
      btn.title = "连接桌宠后可选择模型";
    });
  }

  function flags() {
    if (!status) return;
    const locked = scope.value === "once" ? status.session : null;
    const globalFree = effectiveFree();
    const globalLocal = effectiveLocal();

    free.disabled = globalFree || Boolean(locked?.free_mode);
    if (free.disabled) free.checked = true;

    const limitParts = [
      free.checked ? "额外 API 费用上限 ¥0.00" : "可能使用已授权的付费模型",
      globalLocal ? "已开启仅本机（可在高级设置调整）" : "允许已授权的云端服务",
      "放宽全局限制需在设置中确认",
    ];
    $("route-limit").textContent = limitParts.join(" · ");

    for (const opt of model.options) {
      const m = status.models.find(item => item.id === opt.value);
      if (m) {
        opt.disabled =
          !(m.chat_allowed ?? m.allowed) ||
          (globalLocal && m.billing !== "local") ||
          (free.checked && ["pay_as_you_go", "unknown"].includes(m.billing));
      }
    }
    $("route-strategies").classList.toggle("route-muted", Boolean(model.value));
    note.textContent = model.value
      ? "仅锁定文字对话。发图和工具调用仍按各自的顺序选择。"
      : "按各项能力的优先顺序选择，开始回复后不会切换。";
    if (status.mode === "agent") {
      note.textContent = "当前由外部 Agent 回复。切换到直连后即可选择对话模型。";
    }
    $("route-apply").disabled =
      status.mode === "agent" || Boolean(model.selectedOptions[0]?.disabled);
  }

  btn.onclick = async () => {
    try {
      await invoke("status");
      const c = selected();
      scope.value = once ? "once" : status.session ? "session" : "once";
      model.replaceChildren(new Option("自动选择", ""));
      for (const m of status.models) {
        model.add(new Option(m.model + " · " + (costs[m.billing] || m.billing) + " 〔" + m.id + "〕", m.id));
      }
      model.value = c.model;
      if (model.selectedIndex < 0) model.selectedIndex = 0;

      const allowedStrategies = Array.isArray(status.strategies) && status.strategies.length
        ? status.strategies
        : ["fast", "balanced", "deep", "custom"];
      dlg.querySelectorAll('[name="route-strategy"]').forEach(el => {
        el.disabled = !allowedStrategies.includes(el.value);
        el.checked = el.value === c.strategy;
      });
      free.checked = effectiveFree() || Boolean(c.free_mode);
      flags();
    } catch (e) {
      note.textContent = String(e);
      $("route-apply").disabled = true;
    }
    if (!dlg.open) dlg.showModal();
  };

  $("route-close").onclick = () => dlg.close();
  $("route-edit").onclick = () => {
    dlg.close();
    manage();
  };
  dlg.addEventListener("change", ev => {
    if (!status) return;
    if (ev.target.name === "route-strategy") model.value = "";
    flags();
  });

  $("route-apply").onclick = async () => {
    const picked = dlg.querySelector('[name="route-strategy"]:checked');
    const choice = {
      model: model.value,
      strategy: picked ? picked.value : "balanced",
      free_mode: free.checked && !effectiveFree(),
      // Chat selector never alters global local_only rule
      local_only: false,
    };
    try {
      if (scope.value === "once") {
        once = choice;
      } else {
        await invoke(scope.value, { choice });
        once = null;
        if (scope.value === "default") saved(status);
      }
      paint();
      dlg.close();
    } catch (e) {
      note.textContent = String(e);
    }
  };

  $("route-reset").onclick = async () => {
    try {
      await invoke("session", { choice: null });
      once = null;
      paint();
      dlg.close();
    } catch (e) {
      note.textContent = String(e);
    }
  };

  function updatePolicy() {
    const freeOn = $("cfg-route-free").checked;
    const localOn = $("cfg-route-local").checked;
    $("cfg-route-status").textContent =
      (freeOn ? "额外 API 费用上限 ¥0.00" : "允许已授权的按量计费服务") +
      " · " +
      (localOn ? "推理仅发往本机" : "允许已授权的云端模型") +
      " · " +
      pool.length +
      " 个配置";
  }

  function classifiers(id = $("cfg-route-classifier").value) {
    const field = $("cfg-route-classifier");
    field.replaceChildren(new Option("关闭 · 仅使用本地规则", ""));
    for (const m of pool.filter(
      item =>
        item.authorized &&
        Array.isArray(item.uses) &&
        item.uses.includes("classifier") &&
        item.protocol === "ollama_chat" &&
        item.billing === "local"
    )) {
      field.add(new Option(m.model + " 〔" + m.id + "〕", m.id));
    }
    field.value = id;
    if (field.selectedIndex < 0) field.selectedIndex = 0;
  }

  function button(text, click) {
    const b = node("button", "btn-secondary btn-compact", text);
    b.type = "button";
    b.onclick = click;
    return b;
  }

  // Only metadata requests share this path. They do not grant a capability,
  // change a model's saved limit or wait on the settings save transaction.
  function contextReader(read, element, paintReport) {
    let serial = 0;
    let timer;
    return (delay = 240) => {
      const current = ++serial;
      clearTimeout(timer);
      const m = read();
      const identity = modelKey(m);
      const valid = () => current === serial && element.isConnected && identity === modelKey(read());
      paintReport?.(null);
      if (!m.model || !m.api_base || !m.protocol) {
        element.textContent = "上下文 · 选择提供商和模型后自动识别";
        return;
      }
      element.textContent = "上下文 · 正在识别…";
      timer = setTimeout(async () => {
        if (!valid()) return;
        const report = await request("context_window", probeRequest(m)).catch(()=>null);
        if (!valid()) return;
        element.textContent = contextText(report, m);
        paintReport?.(report);
      }, delay);
    };
  }
  const probeDirect = contextReader(() => ({
    model:$("cfg-direct-model").value.trim(), api_base:$("cfg-direct-base").value.trim(),
    protocol:$("cfg-direct-protocol").value,
  }), $("cfg-direct-context"));
  for (const id of ["cfg-direct-model","cfg-direct-base","cfg-direct-protocol","cfg-provider-preset"]) {
    for (const type of ["input","change"]) $(id).addEventListener(type, () => queueMicrotask(()=>probeDirect()));
  }

  function renderOrder() {
    const key = orderKind.value || "chat";
    const ids = validOrder(order[key], pool, true);
    const rows = document.createDocumentFragment();
    $("route-order-tip").textContent = (key === "hearing" || key === "video"
      ? "通道暂未接入，可先设置偏好。"
      : "优先用排在前面且可用的模型，无法使用时依次尝试。") + "调整顺序后保存，仅影响此项。";
    for (const [i,id] of ids.entries()) {
      const m = pool.find(item => item.id === id);
      const row = node("div","route-order-row");
      row.dataset.orderId = id;
      const check = node("input");
      check.type = "checkbox";
      check.dataset.orderEnabled = key;
      check.checked = capabilityOn(m,key,localModel(m));
      const card = $("route-pool").children[pool.indexOf(m)];
      const sourceBox = card?.querySelector('input[data-uses="'+key+'"]');
      check.disabled = !sourceBox || sourceBox.disabled;
      check.onchange = () => {
        if (!sourceBox.disabled && sourceBox.checked !== check.checked) sourceBox.click();
        renderOrder();
      };
      const name = node("span","", (i+1)+". "+ (m.model || "未填写模型"));
      const [,state] = capabilityState(m,key,reports.get(m));
      name.append(node("small","",!m.authorized ? (localModel(m) ? "模型已关闭" : "尚未授权") : state));
      const label = node("label");
      label.append(check,name);
      row.append(label);
      for (const [direction,delta,title] of [["up",-1,"上移"],["down",1,"下移"]]) {
        const b = button(title,()=>{
          const next = [...ids];
          [next[i],next[i+delta]] = [next[i+delta],next[i]];
          order[key] = next;
          renderOrder();
        });
        b.dataset.orderMove = direction;
        b.disabled = !ids[i+delta];
        b.setAttribute("aria-label",title+" "+m.model);
        row.append(b);
      }
      rows.append(row);
    }
    if (!ids.length) rows.append(node("p","helper-text","添加模型后即可设置顺序。"));
    orderList.replaceChildren(rows);
  }

  function render(m, i) {
    const card = node("details", "route-entry");
    const sum = node("summary");
    const body = node("div", "route-fields");
    const grant = node("label", "route-grant");
    const auth = node("input");
    auth.type = "checkbox";
    auth.checked = Boolean(m.authorized);
    const authLabel = document.createTextNode("");
    grant.append(auth, authLabel);
    const permissionHint = node("p", "helper-text route-auth-hint");
    permissionHint.setAttribute("role", "status");
    const context = node("span","helper-text route-context field-group--wide");
    context.setAttribute("role","status");
    const caps = node("div","route-capabilities");
    const capWarning = node("div","route-cap-warning helper-text");
    capWarning.setAttribute("role","status");
    capWarning.hidden = true;
    const capHelp = node("p","helper-text");
    const requests = node("div","route-actions");
    const boxes = new Map();
    const source = lastSource.models.find(x => x.id === m.id);
    const stored = () => source && modelKey(m) === modelKey(source) && source.billing === m.billing;
    const immediate = () => stored() && localModel(m) && localModel(source);
    let changed = false;
    let busy = false;
    let notified = false;
    m.uses = Array.isArray(m.uses) ? m.uses : [];
    m.preferred = Array.isArray(m.preferred) ? m.preferred : [];

    function paintCapabilities() {
      const local = localModel(m);
      const report = reports.get(m);
      const unsupported = [];
      requests.replaceChildren();
      for (const [key,{box,detail}] of boxes) {
        box.checked = capabilityOn(m,key,local);
        box.disabled = busy;
        const [state,caption] = capabilityState(m,key,report);
        detail.dataset.state = state;
        detail.textContent = caption;
        if (box.checked && state === "unsupported") unsupported.push(capabilities[key]);
        // An old, remote profile may have a narrower grant than its preferences.
        // Adding a new purpose must be a separate explicit user action.
        const use = {chat:"chat",vision:"vision",tools:"tool_routing"}[key];
        if (!local && !m.uses.includes("agent") && box.checked && use &&
            !m.uses.includes(use) && state !== "unsupported") {
          detail.textContent += " · 未授权";
          const add = button("申请"+capabilities[key]+"用途", () => {
            if (!m.uses.includes(use)) m.uses.push(use);
            update(true);
          });
          add.disabled = busy;
          add.dataset.requestUse = use;
          requests.append(add);
        }
      }
      const warn = unsupported.length && savedChanges.has(m.id) && stored();
      capWarning.hidden = !warn;
      if (warn) {
        if (!notified) card.open = true;
        notified = true;
        capWarning.replaceChildren(node("span","", "当前模型明确不支持"+unsupported.join("、")+"。可关闭对应偏好或更换模型。"),
          button("更换模型",()=>{card.open=true; modelName.focus(); modelName.select();}));
      }
      capHelp.textContent = (stored() ? "偏好开关即时生效。" : "保存后应用这些偏好。") +
        "工具由 Mea 代选，模型原生函数调用尚未核验。听力与语音转写分开，开启偏好不会录音。";
    }
    function update(revoke = false) {
      const local = localModel(m);
      const approved = [];
      if (m.uses.includes("chat") || m.uses.includes("memory")) approved.push("文字");
      if (m.uses.includes("vision")) approved.push("视觉");
      if (m.uses.includes("tool_routing")) approved.push("工具调用");
      if (m.uses.includes("agent")) approved.push("Agent 对话");
      if (m.uses.some(u=>!["chat","memory","vision","tool_routing","agent"].includes(u))) approved.push("原有其他用途");
      authLabel.textContent = local ? " 启用本机模型" : " 我确认计费方式，并授权" + (approved.join("、") || "所列用途");
      auth.toggleAttribute("data-local-enabled", local);
      if (revoke && !local) {
        auth.checked = false;
        changed = true;
        delete m.provider_reconfirmed;
      }
      m.authorized = auth.checked;
      permissionHint.hidden = local || auth.checked || (!changed && !m.uses.includes("vision"));
      permissionHint.textContent = permissionHint.hidden ? "" :
        (changed ? "用途或配置已变更，原授权已取消。" : "此模型尚未授权。") +
        "请核对后勾选下方授权框，再点「保存设置」。";
      sum.textContent = (i+1)+"  "+(m.model || "未填写模型")+"  ·  "+(costs[m.billing] || m.billing) + "  ·  " +
        (local ? (m.authorized ? "已启用" : "已关闭") : (m.authorized ? "已授权" : "未授权"));
      quota.hidden = m.billing !== "free_quota";
      cold.hidden = m.protocol !== "ollama_chat" || m.billing !== "local";
      paintCapabilities();
      classifiers();
      if (card.isConnected) renderOrder();
    }

    async function switchPreference(usage, enabled) {
      const local = localModel(m);
      const persist = usage ? stored() : immediate();
      const previous = {authorized:m.authorized,uses:[...m.uses],disabled_capabilities:m.disabled_capabilities};
      const apply = item => {
        if (usage) changeCapability(item,usage,enabled,local);
        else item.authorized = enabled;
      };
      apply(m);
      if (!persist) {update();return;}
      pendingSwitches++;
      busy = true;
      auth.disabled = true;
      update();
      try {
        await invoke("local_switch",{model_id:m.id, model:m.model, protocol:m.protocol, api_base:m.api_base, usage, enabled});
        apply(source);
        switched?.(source,usage,enabled);
      } catch (e) {
        Object.assign(m,previous);
        auth.checked = previous.authorized;
        update();
        permissionHint.hidden = false;
        permissionHint.textContent = "未能更改开关，已恢复原值。" + String(e);
      } finally {
        pendingSwitches--;
        auth.disabled = busy = false;
        paintCapabilities();
        renderOrder();
      }
    }
    auth.onchange = () => {
      if (!localModel(m) && auth.checked && source?.authorized && !stored()) m.provider_reconfirmed = true;
      else delete m.provider_reconfirmed;
      void switchPreference(null,auth.checked);
    };

    const probe = contextReader(()=>m,context,report=>{
      reports.set(m,report);
      if (report) providers.report?.(m,report);
      paintCapabilities();
      if (card.isConnected) renderOrder();
    });
    function field(key, title, items = null) {
      const group = node("label", "field-group");
      const edit = node(items ? "select" : "input", items ? "select-input" : "text-input mono");
      if (items) options(edit,items);
      else {edit.type="text";edit.autocomplete="off";}
      edit.value = String(m[key] ?? "");
      edit.dataset.field = key;
      edit.oninput = () => {
        m[key] = edit.value.trim();
        if (key==="model") probe();
        if (!source && localModel(m) && key==="billing" && !m.uses.includes("agent")) {
          m.uses = localUses.filter(u=>!m.disabled_capabilities?.includes(
            u==="skill_generation" || u==="tool_routing" ? "tools" : u));
        }
        update(true);
      };
      group.append(node("span","field-label",title),edit);
      body.append(group);
      return group;
    }

    const modelName = field("model","模型名称").querySelector("input");
    body.append(providers.selector(m,()=>renderPool(pool.indexOf(m))));
    field("billing","计费属性",costs);
    const quota = field("quota_path","同源额度回执路径");
    body.append(context);

    for (const [key,title] of Object.entries(capabilities)) {
      const label=node("label");
      const box=node("input");
      box.type="checkbox";
      box.dataset.uses=key;
      box.setAttribute("aria-label", title);
      const detail=node("span","route-cap-status");
      label.append(box,node("span","route-cap-name",title),detail);
      boxes.set(key,{box,detail});
      box.onchange=()=>void switchPreference(key,box.checked);
      caps.append(label);
    }
    const cold = node("label","route-grant");
    const wake = node("input");
    wake.type="checkbox";
    wake.checked=Boolean(m.allow_load);
    wake.onchange=()=>{m.allow_load=wake.checked;update(wake.checked);};
    cold.append(wake," 允许按需加载已下载的 Ollama 模型（占用内存）");

    const remove = button("移除",()=>{
      pool.splice(i,1);
      for (const key of Object.keys(capabilities)) order[key]=validOrder(order[key],pool);
      renderPool();
    });
    remove.classList.add("route-remove");
    const tools = node("div","route-row");
    tools.append(node("small","helper-text","标识 "+m.id),remove);
    card.append(sum,body,caps,capHelp,capWarning,requests,cold,permissionHint,grant,tools);
    if (immediate()) body.before(grant);
    update();
    probe(savedChanges.has(m.id) ? 0 : 90);
    return card;
  }

  function renderPool(open = -1) {
    const classifier = $("cfg-route-classifier").value;
    const target = $("route-pool");
    target.replaceChildren(...pool.map(render));
    if (target.children[open]) target.children[open].open = true;
    providers.sync?.();
    classifiers(classifier);
    updatePolicy();
    renderOrder();
  }

  function newModel(name, agent = false) {
    return {
      id:"model-"+crypto.randomUUID().slice(0,12),
      model:name, protocol:"", api_base:"", billing:"unknown",
      authorized:false, uses:[agent ? "agent" : "chat"], disabled_capabilities:[],
      preferred:[], context_mode:"auto", context_window:8192,
      key_env:"", quota_path:"", allow_load:false,
    };
  }

  // Only the explicit “自动配置” path may add an already loaded model.
  // Stage the changes so a partial failure cannot alter “仍然保存”.
  async function configure(changedProviders) {
    const staged = [];
    for (const provider of changedProviders) {
      const draft = newModel("probe");
      providers.link(draft,provider);
      draft.billing = "local";
      if (!localModel(draft) || provider.legacy_model || pool.length+staged.length>=24) return false;
      const listing = await providers.list(provider).catch(()=>null);
      const names = (listing?.models || []).filter(entry=>entry.loaded && entry.model);
      const existing = [...pool,...lastSource.models,...staged];
      const possible = names.filter(({model})=>!existing.some(m=>m.protocol===provider.protocol &&
        m.api_base?.replace(/\/+$/,"")===provider.api_base?.replace(/\/+$/,"") && m.model===model));
      let added = false;
      const needsVision = !existing.some(m=>m.provider_id===provider.id && m.authorized &&
        m.uses.includes("vision") && capabilityOn(m,"vision",localModel(m)));
      for (const {model} of possible) {
        if (pool.length+staged.length>=24) break;
        const candidate = {...draft,id:newModel(model).id,model};
        if (!localModel(candidate)) continue;
        const report = await request("context_window",probeRequest(candidate)).catch(()=>null);
        if (!report || !report.reported || !["runtime","metadata"].includes(report.source) ||
            ["offline","unavailable"].includes(report.detection?.vision)) continue;
        const vision = report.detection?.vision === "supported";
        if (added && !vision) continue;
        candidate.uses = ["chat","tool_routing","skill_generation"];
        if (vision) candidate.uses.push("vision");
        candidate.authorized = true;
        staged.push(candidate);
        added = true;
        if (vision || !needsVision) break;
      }
      if (!added) return false;
    }
    if (!staged.length) return false;
    // Keep the previous effective order, including the implicit pool order.
    for (const key of ["chat","vision","tools"]) {
      const matches = staged.filter(m=>capabilityOn(m,key,true)).map(m=>m.id);
      if (matches.length) order[key]=[...validOrder(order[key],pool,true), ...matches];
    }
    pool.push(...staged);
    renderPool(pool.length-1);
    return true;
  }

  function add(agent,provider = null) {
    if (pool.length >= 24) {
      $("cfg-route-status").textContent = "最多添加 24 个配置。";
      return;
    }
    const protocol = $(agent ? "cfg-agent-kind" : "cfg-direct-protocol").value;
    const api_base = $(agent ? "cfg-agent-url" : "cfg-direct-base").value.trim();
    const modelName = $(agent ? "cfg-agent-model" : "cfg-direct-model").value.trim() || (agent ? "default" : "");
    const item = {...newModel(provider ? "" : modelName,agent),protocol,api_base};
    providers.link(item,provider);
    pool.push(item);
    renderPool(pool.length - 1);
    $("route-pool").lastElementChild.scrollIntoView({ block: "nearest" });
    if (provider) $("route-pool").lastElementChild.querySelector('input[data-field="model"]').focus();
  }

  $("route-add-direct").onclick = () => add(false);
  $("route-add-agent").onclick = () => add(true);
  $("route-settings").addEventListener("change", updatePolicy);
  $("cfg-route-local").addEventListener("change", updatePolicy);

  return {
    refresh,
    async beforeSave() {
      return providers.beforeSave(configure);
    },
    providersSaved() {
      justSaved = true;
      providers.saved();
    },
    getStatus: () => status,
    async ensureStatus() {
      try {
        return await invoke("status");
      } catch {
        return status;
      }
    },
    once: () => once,
    accepted(ticket) {
      if (ticket === once) once = null;
      paint();
    },
    load(source) {
      if (!source) return;
      const old = lastSource?.models || [];
      savedChanges = new Set(justSaved ? source.models.filter(m=>
        !old.some(p=>p.id===m.id && modelKey(m)===modelKey(p))).map(m=>m.id) : []);
      justSaved = false;
      lastSource = structuredClone(source);
      pool = structuredClone(source.models || []);
      order = structuredClone(source.capability_order || {});
      reports = new WeakMap();
      providers.load(source);
      // Providers can assign a stable reference to an older imported model.
      lastSource.models = structuredClone(pool);
      $("cfg-route-free").checked = Boolean(source.free_mode);
      $("cfg-route-local").checked = Boolean(source.local_only);
      $("cfg-route-sub").checked = Boolean(source.allow_subscription);
      renderPool();
      classifiers(source.classifier || "");
      // loadConfigIntoWizard fills the direct fields immediately after load.
      queueMicrotask(()=>probeDirect(90));
      void refresh();
    },
    serialize(source) {
      if (pendingSwitches) throw Error("模型开关正在更新，请稍等。");
      if (!lastSource || !source) throw Error("请先重新读取模型路由配置");
      const out = {
        ...source,
        free_mode: $("cfg-route-free").checked,
        local_only: $("cfg-route-local").checked,
        allow_subscription: $("cfg-route-sub").checked,
        providers: providers.serialize(),
        models: structuredClone(pool),
        capability_order: Object.fromEntries(Object.entries(order).map(([k,v])=>[k,validOrder(v,pool)])),
        classifier: $("cfg-route-classifier").value,
      };
      if (out.default_choice && !pool.some(m => m.id === out.default_choice.model)) {
        out.default_choice = { ...out.default_choice, model: "" };
      }
      return out;
    },
  };
}
