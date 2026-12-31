// A preset is just an editing shortcut. Only an explicit click fetches a catalog.
function target({ protocol, api_base }) {
  const base = api_base.trim().replace(/\/+$/, "");
  // Match the protocol's catalog endpoint, including any gateway prefix.
  // A host named "models" and a path ending in "/models" are distinct.
  const prefix = protocol + ":";
  const match = /^https?:\/\/[^/?#]+(\/[^?#]*)?$/i.exec(base);
  if (!match) return prefix + base;
  const path = match[1] || "";
  if (protocol === "ollama_chat") {
    const suffix = /\/api(?:\/(?:tags|chat))?$/.exec(path)?.[0] || "";
    return prefix + base.slice(0, base.length - suffix.length) + "/api/tags";
  }
  const endpoint = {
    openai_chat: "/chat/completions", openai_responses: "/responses",
    anthropic_messages: "/messages",
  }[protocol];
  if (path.endsWith(endpoint)) return prefix + base.slice(0, -endpoint.length) + "/models";
  if (path.endsWith("/models")) return prefix + base;
  return prefix + base + (/\/[vV]\d+$/.test(path) ? "/models" : "/v1/models");
}

export function createProviderPicker(callBackend) {
  const byId = (id) => document.getElementById(id);
  const preset = byId("cfg-provider-preset");
  const protocol = byId("cfg-direct-protocol");
  const base = byId("cfg-direct-base");
  const key = byId("cfg-direct-key");
  const model = byId("cfg-direct-model");
  const context = byId("cfg-direct-context");
  const toggle = byId("toggle-models");
  const list = byId("model-options");
  const fetchButton = byId("fetch-models");
  const feedback = byId("model-feedback");

  let presets = [];
  // The upstream panel saves one active connection. Other key drafts live
  // only in this editor and never enter IPC or persisted model preferences.
  const services = new Map();
  let current = service({ protocol: protocol.value, api_base: base.value });
  let unboundKey = "";
  let revision = 0;
  let catalog = [];
  let active = -1;

  const connection = () => ({ protocol: protocol.value, api_base: base.value.trim() });
  function match() {
    const current = target(connection());
    return presets.find((p) => p.api_base && target(p) === current);
  }
  function service(address) {
    const id = target(address);
    if (!services.has(id)) {
      services.set(id, {
        protocol: address.protocol, api_base: address.api_base,
        key: "", model: "", manual: new Map(), reported: new Map(), selected: new Set(),
      });
    }
    return services.get(id);
  }

  function showContext() {
    const id = model.value.trim();
    context.value = current.manual.get(id) || current.reported.get(id)?.context_window || 1048576;
  }

  context.addEventListener("input", () => {
    const id = model.value.trim();
    if (!context.value) current.manual.delete(id);
    else if (context.validity.valid) current.manual.set(id, context.valueAsNumber);
  });
  context.addEventListener("blur", () => {
    if (!context.value && !context.validity.badInput) showContext();
  });

  function read() {
    unboundKey = "";
    current.selected.add(model.value.trim());
    const model_limits = [];
    for (const entry of services.values()) {
      // Persist selected models, never an entire account's catalog.
      if (!entry.api_base || /[?#@]/.test(entry.api_base)) continue;
      const ids = new Set(entry.manual.keys());
      if (entry === current) entry.selected.forEach((id) => ids.add(id));
      for (const id of ids) {
        const manual_context = entry.manual.get(id);
        const report = entry === current && entry.reported.get(id);
        if (!id || (!manual_context && !report)) continue;
        model_limits.push({
          protocol: entry.protocol, api_base: entry.api_base, model: id,
          manual_context, reported_context: report?.context_window,
          max_output_tokens: report?.max_output_tokens,
        });
      }
    }
    return { ...connection(), api_key: key.value.trim(), model: model.value.trim(), model_limits };
  }

  function close() {
    list.hidden = true;
    model.setAttribute("aria-expanded", "false");
    model.removeAttribute("aria-activedescendant");
    active = -1;
  }

  function highlight(index) {
    list.children[active]?.setAttribute("aria-selected", "false");
    active = index;
    const option = list.children[index];
    if (!option) return;
    option.setAttribute("aria-selected", "true");
    model.setAttribute("aria-activedescendant", option.id);
    option.scrollIntoView({ block: "nearest" });
  }

  function open(filter = "") {
    close();
    const query = filter.toLowerCase();
    const choices = catalog.filter((s) => s.toLowerCase().includes(query));
    if (!choices.length) return;
    list.replaceChildren(...choices.map((name, i) => {
      const option = document.createElement("li");
      option.id = "model-option-" + i;
      option.setAttribute("role", "option");
      option.textContent = name;
      return option;
    }));
    list.hidden = false;
    list.scrollTop = 0;
    model.setAttribute("aria-expanded", "true");
    highlight(choices.indexOf(model.value));
  }

  function choose(option) {
    model.value = option.textContent;
    current.selected.add(model.value);
    showContext();
    close();
    model.focus();
  }

  toggle.addEventListener("click", () => {
    model.focus();
    if (list.hidden) open();
    else close();
  });
  list.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    if (event.target.getAttribute("role") === "option") choose(event.target);
  });
  model.addEventListener("input", () => {
    showContext();
    open(model.value);
  });
  model.closest(".model-picker").addEventListener("focusout", (event) => {
    if (!event.currentTarget.contains(event.relatedTarget)) close();
  });
  model.addEventListener("keydown", (event) => {
    if (event.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (list.hidden) open();
      if (list.hidden) return;
      const last = list.children.length - 1;
      const next = event.key === "ArrowDown" ? active + 1 : active - 1;
      highlight(next < 0 ? last : next > last ? 0 : next);
    } else if (!list.hidden && event.key === "Enter" && active >= 0) {
      event.preventDefault();
      choose(list.children[active]);
    } else if (!list.hidden && event.key === "Escape") {
      event.preventDefault();
      close();
    }
  });

  function invalidate() {
    revision++;
    catalog = [];
    fetchButton.disabled = false;
    feedback.textContent = "";
    close();
    list.replaceChildren();
  }

  function changeTarget() {
    invalidate();
    const next = service(connection());
    if (next !== current) {
      if (current) {
        current.model = model.value;
        if (!unboundKey) current.key = key.value;
        if (!current.key && !current.model && !current.manual.size && !current.reported.size) {
          services.delete(target(current));
        }
      }
      current = next;
      key.value = unboundKey || current.key;
      if (unboundKey) current.reported.clear();
      model.value = current.model;
      showContext();
    }
    preset.value = match()?.id || "";
  }
  base.addEventListener("input", changeTarget);
  base.addEventListener("change", () => { unboundKey = ""; });
  protocol.addEventListener("change", changeTarget);
  key.addEventListener("input", () => {
    // A key entered before a custom address belongs to the first address
    // entered. Never carry a key from a previously addressed draft.
    unboundKey = base.value.trim() ? "" : key.value;
    invalidate();
    current.reported.clear();
    showContext();
  });
  preset.addEventListener("change", () => {
    const chosen = presets.find((p) => p.id === preset.value);
    byId("cfg-mode").value = "direct";
    protocol.value = chosen?.protocol || "openai_chat";
    base.value = chosen?.api_base || "";
    changeTarget();
    if (base.value) unboundKey = "";
    if (chosen && !chosen.api_base) preset.value = chosen.id;
  });

  fetchButton.addEventListener("click", async () => {
    invalidate();
    unboundKey = "";
    const request = revision;
    const draft = { ...connection(), api_key: key.value.trim() };
    const previous = model.value;
    const valid = () => revision === request && target(connection()) === target(draft)
      && key.value.trim() === draft.api_key;
    fetchButton.disabled = true;
    try {
      const result = await callBackend("list_provider_models", { draft });
      if (!valid()) return;
      const names = result.payload.models;
      current.reported = new Map(Object.entries(result.payload.limits || {}));
      showContext();
      if (!names.length) {
        feedback.textContent = "服务返回的模型列表为空，可以手填模型名。";
        return;
      }
      catalog = names;
      const stillHere = [document.body, fetchButton, model].includes(document.activeElement);
      if (stillHere && model.value === previous && !model.closest(".tab-pane")?.hidden) {
        model.focus();
        open();
      }
    } catch (error) {
      if (valid()) feedback.textContent = String(error);
    } finally {
      if (revision === request) fetchButton.disabled = false;
    }
  });

  return {
    read,
    hasPresets: () => presets.length > 0,
    setPresets(values) {
      presets = values;
      preset.replaceChildren(new Option("自定义", ""), ...values.map((p) => new Option(p.name, p.id)));
      preset.value = match()?.id || "";
    },
    load(direct) {
      unboundKey = "";
      current = null;
      services.clear();
      protocol.value = direct.protocol || "openai_chat";
      base.value = direct.api_base || "";
      for (const row of direct.model_limits || []) {
        const entry = service(row);
        if (row.manual_context) entry.manual.set(row.model, row.manual_context);
        if (row.reported_context || row.max_output_tokens) {
          entry.selected.add(row.model);
          entry.reported.set(row.model, {
            context_window: row.reported_context, max_output_tokens: row.max_output_tokens,
          });
        }
      }
      const saved = service(connection());
      saved.model = direct.model || "";
      saved.key = direct.api_key || "";
      changeTarget();
    },
    saved(sent, redacted) {
      const saved = service(sent);
      for (const entry of services.values()) {
        // Only the active saved endpoint can resolve the backend's secret mask.
        if (entry !== saved && (entry.key === "***" || entry.key.startsWith("$"))) {
          entry.key = "";
          entry.reported.clear();
          if (entry === current && (key.value === "***" || key.value.startsWith("$"))) {
            key.value = "";
            invalidate();
            showContext();
          }
        }
      }
      if (current === saved && key.value.trim() === sent.api_key) {
        saved.key = key.value = redacted.api_key || "";
      } else if (saved.key.trim() === sent.api_key) {
        saved.key = redacted.api_key || "";
      }
    },
  };
}
