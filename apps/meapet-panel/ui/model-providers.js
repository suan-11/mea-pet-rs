// Models keep a stable provider reference. The Rust host validates all
// references and migrates old profiles before they reach this editor.
const $ = id => document.getElementById(id);
const direct = p => !/^wss?:/i.test(p.api_base);
const keyName = /^[A-Za-z_][A-Za-z0-9_]{0,95}$/;
const baseOf = p => (p.api_base || "").replace(/\/+$/, "");
const endpoint = p => JSON.stringify([p.protocol,baseOf(p)]);
const identity = p => JSON.stringify([endpoint(p),p.key_env || "",p.legacy_model || ""]);
const binding = p => ({
  provider_id:p.id, api_base:p.api_base, protocol:p.protocol, key_env:p.key_env || "",
});
const permitsText = m => m.authorized && m.uses?.includes("chat") &&
  !m.disabled_capabilities?.includes("chat");

function serviceLocation(p) {
  try {
    const u = new URL(p.api_base);
    if (u.username || u.password || u.search || u.hash ||
        /[\\?#]/.test(p.api_base) || p.api_base.length > 512) return "";
    if (["https:", "wss:"].includes(u.protocol) ||
        (["http:", "ws:"].includes(u.protocol) && (/^127\.\d+\.\d+\.\d+$/.test(u.hostname) || u.hostname==="[::1]"))) {
      return u.host;
    }
  } catch { /* incomplete address */ }
  return "";
}

function localTarget(p) {
  if (p.key_env || p.legacy_model) return false;
  const base=baseOf(p);
  return (p.protocol==="ollama_chat" && base==="http://127.0.0.1:11434") ||
    (p.protocol==="openai_chat" && ["http://127.0.0.1:8085","http://127.0.0.1:8085/v1"].includes(base));
}

function newProvider(m={}) {
  return {
    id:"provider-" + crypto.randomUUID(),
    name:serviceLocation(m) || "",
    api_base:m.api_base || "",
    protocol:m.protocol || "openai_chat",
    key_env:m.key_env || "",
  };
}

export function createModelProviders({invoke,models,changed,addModel}) {
  let entries=[], savedConnections=new Map();
  const results=new Map();
  const field=$("provider-fields"), name=$("provider-name"), url=$("provider-base");
  const protocol=$("provider-protocol"), key=$("provider-key-env"), menu=$("provider-select");
  const edit=$("provider-edit"), status=$("provider-state"), test=$("provider-test");
  const add=$("provider-add-model");
  const remove=$("provider-remove"), clear=$("provider-key-clear"), note=$("provider-change-hint");
  const dialog=$("provider-capability-dialog"), info=$("provider-confirm-info");
  const cancel=$("provider-cancel"), proceed=$("provider-save-anyway"), auto=$("provider-auto");
  const get=id=>entries.find(p=>p.id===id);
  const current=()=>get(menu.value) || null;
  const linked=p=>models().filter(m=>m.provider_id===p.id);
  const dirty=p=>savedConnections.get(p.id)!==identity(p);

  function label(p) {
    const base=p.name || serviceLocation(p) || "新提供商";
    if (entries.filter(x=>x.name===p.name).length<2) return base;
    // An account is never identified by its credential or the service name.
    return base+" · "+(serviceLocation(p) || "地址待填")+" · "+(entries.indexOf(p)+1);
  }

  function options(id) {
    menu.replaceChildren(...entries.map(p=>new Option(label(p),p.id)));
    menu.disabled=edit.disabled=!entries.length;
    if (get(id)) menu.value=id;
    if (!entries.length) menu.add(new Option("尚未添加提供商",""));
  }

  function state() {
    const p=current();
    const result=p && results.get(p.id);
    test.disabled=!p || result?.state==="checking";
    add.disabled=!p || !direct(p) || !serviceLocation(p);
    add.title=add.disabled ? "选择提供商并填写有效的直连地址后即可添加模型。" : "使用这个提供商添加模型";
    status.dataset.state=result?.state || "unknown";
    if (!p) {
      status.textContent="添加提供商后，可以让多个模型使用同一连接。";
      return;
    }
    const n=linked(p).length;
    const summary=n ? "已关联 "+n+" 个模型" : "尚未关联模型";
    const last=result?.message || "尚未检测";
    const hint=dirty(p) && /^https:/i.test(p.api_base) && !p.key_env && !p.legacy_model
      ? "。如需密钥，请在「管理」填写环境变量名，旧直连凭据不会自动复制。" : "";
    status.textContent=summary+" · "+last+hint;
    remove.disabled=!!n;
    remove.title=n ? "请先将关联模型移到其他提供商，或从模型池中移除。" : "";
  }

  function mask(p) {
    // Credentials are host-owned. Never put the saved reference or its value
    // in an input, option, title, error message or status line.
    key.value="";
    delete key.dataset.pendingKey;
    key.placeholder=p.legacy_model ? "旧凭据仅限原模型使用" :
      p.key_env ? "已设置，留空保留" : "可选";
    clear.disabled=!p.key_env && !p.legacy_model;
  }

  function expand(show) {
    field.hidden=!show;
    edit.textContent=show ? "收起" : "管理";
    edit.setAttribute("aria-expanded",String(show));
  }

  function display(open) {
    const p=current();
    expand(open && !!p);
    note.textContent="";
    name.value=p?.name || "";
    url.value=p?.api_base || "";
    protocol.querySelector("[data-extra]")?.remove();
    if (p && !Array.from(protocol.options).some(o=>o.value===p.protocol)) {
      const option=new Option(p.protocol,p.protocol);
      option.dataset.extra="";
      protocol.add(option);
    }
    protocol.value=p?.protocol || "openai_chat";
    mask(p || {});
    state();
  }

  function update(p, next) {
    const old=identity(p), previous=endpoint(p);
    Object.assign(p,next);
    if (endpoint(p)!==previous) {
      p.key_env="";
      delete p.legacy_model;
      mask(p);
    }
    const changedTarget=old!==identity(p);
    if (changedTarget) {
      results.delete(p.id);
      for (const m of linked(p)) {
        Object.assign(m,binding(p));
        m.authorized=false;
        delete m.provider_reconfirmed;
      }
      note.textContent=linked(p).length ?
        "连接已变更。关联模型已暂停，检查新连接后可逐个启用。" :
        "新地址或账号不会沿用旧凭据。";
    } else if (next.api_base!=null) {
      for (const m of linked(p)) m.api_base=p.api_base;
    }
    options(p.id);
    state();
  }

  // Propagate the change at input time so save/automatic probes cannot use a
  // previous account. Only redraw model cards after editing has settled.
  let redraw;
  function editConnection(values) {
    const p=current();
    if (!p) return;
    update(p,values);
    clearTimeout(redraw);
    redraw=setTimeout(changed,240);
  }

  name.oninput=()=>editConnection({name:name.value.trim()});
  protocol.onchange=()=>editConnection({protocol:protocol.value});
  url.oninput=()=>editConnection({api_base:url.value.trim()});
  key.oninput=()=>{
    const p=current();
    if (!p) return;
    if (!key.value && !("pendingKey" in key.dataset)) return;
    key.dataset.pendingKey="";
    editConnection({key_env:key.value.trim(),legacy_model:undefined});
    clear.disabled=!key.value;
  };
  clear.onclick=()=>{
    editConnection({key_env:"",legacy_model:undefined});
    mask(current());
  };
  edit.onclick=()=>expand(field.hidden);
  menu.onchange=()=>display(!field.hidden);
  add.onclick=()=>{
    if (add.disabled) return;
    clearTimeout(redraw);
    addModel(current());
  };
  $("provider-add").onclick=()=>{
    if (entries.length>=64) { status.textContent="最多可以保存 64 个提供商。";return; }
    const p=newProvider();
    entries.push(p);
    options(p.id);
    display(true);
    name.focus();
    changed();
  };
  remove.onclick=()=>{
    const p=current();
    if (!p || linked(p).length) { state(); return; }
    results.delete(p.id);
    entries=entries.filter(x=>x!==p);
    options();
    display(false);
    changed();
  };

  async function list(p) {
    if (!localTarget(p)) return {state:"unavailable",models:[]};
    return invoke("list_local_models",{protocol:p.protocol,api_base:p.api_base});
  }

  // A successful metadata read is evidence of a response, not an inference,
  // account check or permission. Do not supersede an explicit service check.
  function report(m, metadata) {
    const p=get(m.provider_id);
    if (!p || !models().includes(m) || identity(p)!==identity(m) || !localTarget(p)) return;
    const result=results.get(p.id);
    if (result && !result.observed) return;
    if (["runtime","metadata"].includes(metadata?.source) && metadata.reported) {
      results.set(p.id,{state:"ready",message:"已收到模型信息",observed:true});
    } else if (metadata?.detection?.vision==="offline" && result?.state!=="ready") {
      results.set(p.id,{state:"offline",message:"本机服务暂未响应",observed:true});
    } else return;
    if (current()===p) state();
  }

  test.onclick=async()=>{
    const p=current();
    if (!p) return;
    const token={state:"checking",message:"正在读取模型列表…"};
    results.set(p.id,token);
    state();
    const reply=await list(p).catch(()=>({state:"offline"}));
    if (results.get(p.id)!==token) return;
    const message=reply.state==="ready" ? "服务已响应，报告 "+reply.models.length+" 个模型" :
      reply.state==="offline" ? "未能连接，请检查本机服务是否已启动。" :
      "此连接不支持无凭据检测，尚未验证。";
    results.set(p.id,{state:reply.state,message});
    state();
  };

  function link(m, provider) {
    // Implicit imports are limited to an exact, unambiguous account match.
    // A migrated credential remains scoped to its former model.
    const matches=entries.filter(p=>identity(p)===identity(m) && !p.legacy_model && (p.key_env || localTarget(p)));
    let p=provider || get(m.provider_id) || (matches.length===1 && matches[0]);
    if (!p) {
      p=newProvider(m);
      entries.push(p);
      options(p.id);
      display(false);
    }
    Object.assign(m,binding(p));
    state();
    return p;
  }

  function selector(m,onChanged) {
    const group=document.createElement("label");
    group.className="field-group";
    const title=document.createElement("span");
    title.className="field-label";
    title.textContent="提供商";
    const select=document.createElement("select");
    select.className="select-input";
    select.dataset.field="provider_id";
    const isDirect=!m.uses?.includes("agent");
    for (const p of entries) {
      if (direct(p)===isDirect || p.id===m.provider_id) select.add(new Option(label(p),p.id));
    }
    select.value=m.provider_id || "";
    select.onchange=()=>{
      const p=get(select.value);
      if (!p || p.id===m.provider_id) return;
      Object.assign(m,binding(p));
      m.authorized=false;
      delete m.provider_reconfirmed;
      options(p.id);
      display(false);
      onChanged();
    };
    group.append(title,select);
    return group;
  }

  function check() {
    for (const p of entries) {
      const invalid=!p.name || [...p.name].length>64 ? [name,"请给提供商起一个便于辨认的名称。"] :
        !dirty(p) ? null :
        !serviceLocation(p) ? [url,"请填写完整的安全服务地址，不要包含账号、密钥或查询参数。"] :
        p.key_env && !keyName.test(p.key_env) ? [key,"请填写环境变量名，不要直接粘贴密钥。"] : null;
      if (!invalid) continue;
      $("group-models").open=true;
      if (p!==current()) { options(p.id); display(true); }
      else expand(true);
      note.textContent=invalid[1];
      invalid[0].focus();
      throw Error(invalid[1]);
    }
  }

  async function beforeSave(configure) {
    check();
    const missing=entries.filter(p=>dirty(p) && direct(p) && !linked(p).some(permitsText));
    if (!missing.length) return true;
    if (dialog.open) return false;
    $("provider-confirm-scope").textContent=missing.map(label).join("、")+" 还没有可用的文字模型。";
    info.textContent="自动配置只使用本机服务报告的能力，保留已排好的顺序和关闭的选项。也可以先保存连接，稍后再选。";
    return new Promise(resolve=>{
      let working=false;
      const lock=busy=>{
        working=busy;
        dialog.setAttribute("aria-busy",String(busy));
        cancel.disabled=proceed.disabled=auto.disabled=busy;
      };
      const finish=ok=>{
        cancel.onclick=proceed.onclick=auto.onclick=dialog.oncancel=dialog.onclose=null;
        if (dialog.open) dialog.close();
        resolve(ok);
      };
      lock(false);
      dialog.oncancel=e=>{ e.preventDefault(); if (!working) finish(false); };
      dialog.onclose=()=>{if (!dialog.open) finish(false);};
      cancel.onclick=()=>finish(false);
      proceed.onclick=()=>finish(true);
      auto.onclick=async()=>{
        lock(true);
        info.textContent="正在读取本机服务报告的模型能力…";
        let ok=false;
        try { ok=await configure(missing); }
        catch { /* No raw transport or credential errors in this dialog. */ }
        lock(false);
        if (ok) {
          state();
          finish(true);
        } else {
          info.textContent="未找到可自动配置的本机模型。请检查服务是否开启，或选择「仍然保存」稍后再配置。";
          proceed.focus();
        }
      };
      dialog.showModal();
    });
  }

  function saved() {
    savedConnections=new Map(entries.map(p=>[p.id,identity(p)]));
    if (current()) mask(current());
    state();
  }

  return {
    beforeSave, current, selector, list, link, saved, report, sync:state,
    load(source) {
      clearTimeout(redraw);
      results.clear();
      const id=current()?.id;
      entries=structuredClone(source.providers || []);
      for (const m of models()) if (!get(m.provider_id)) link(m);
      options(id);
      display(false);
      saved();
    },
    serialize() {
      check();
      return structuredClone(entries);
    },
  };
}
