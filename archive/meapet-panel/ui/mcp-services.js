// UI-only controller. Discovery and one-use execution permits live in Rust.
// Never interpret a service description, field, error or result as markup.
function el(tag,cls,text) {
  const n = document.createElement(tag);
  if (cls) n.className=cls;
  if (text!==undefined) n.textContent=text;
  return n;
}
function button(label,fn,primary=false) {
  const b=el("button",(primary?"btn-primary":"btn-secondary")+" btn-compact",label);
  b.type="button";
  b.onclick=fn;
  return b;
}
function input(id,label,hint) {
  const field=el("input","text-input");
  field.id=id;
  field.autocomplete="off";
  field.setAttribute("aria-label",label);
  field.placeholder=hint;
  return field;
}
const safeError=e=>String(e?.message || e || "暂时无法连接本机服务。");

function consent(choices,choose) {
  const dialog=el("dialog","sheet");
  dialog.id="mcp-consent";
  dialog.setAttribute("aria-labelledby","mcp-title");
  const sheet=el("form","sheet-inner");
  const title=el("h2","sheet-title","允许这次调用？");
  title.id="mcp-title";
  const target=el("select","select-input");
  target.id="mcp-target";
  target.setAttribute("aria-label","选择处理这项任务的服务和工具");
  if(choose) target.add(new Option("请选择服务和工具",""));
  choices.forEach((x,i)=>target.add(new Option(x.service_name+" · "+x.tool,String(i))));
  const destination=el("p","ct-desc");
  const fields=el("div","sheet-inner");
  const error=el("p","ct-desc");
  error.setAttribute("role","alert");
  const actions=el("div","row");
  const cancel=button("取消",()=>dialog.close());
  cancel.id="mcp-decline";
  cancel.autofocus=true;
  const allow=button("允许这次",()=>{},true);
  allow.id="mcp-confirm";
  allow.type="submit";
  const values=new Map();
  const current=()=>target.value==="" ? null : choices[Number(target.value)];
  function paint() {
    values.clear();
    fields.replaceChildren();
    const item=current();
    allow.disabled=!item;
    destination.textContent=item ? item.service_name+" · "+item.tool+" · "+item.url : "多个工具都能处理，请选一个。";
    error.textContent="";
    if (!item) return;
    const props=Object.entries(item.schema.properties || {});
    if (!props.length) fields.append(el("p","ct-desc","无需发送参数。"));
    for(const [key,spec] of props) {
      const required=item.schema.required?.includes(key);
      const label=el("label","field-group");
      const shown=({city:"城市",query:"查询内容",text:"文字",message:"消息",location:"地点",code:"代码",language:"语言",target_language:"目标语言",expression:"算式"})[key];
      label.append(el("span","field-label", (typeof shown==="string"?shown+" · "+key:key)+(required?"":"（选填）")));
      let field;
      if (spec.type==="boolean"||spec.enum) {
        field=el("select","select-input");
        field.add(new Option("请选择",""));
        for (const entry of (spec.enum || [true,false])) field.add(new Option(String(entry),String(entry)));
      } else if(spec.type==="string"){
        field=el("textarea","chat-textarea");
        field.rows=key==="city"?1:3;
        field.maxLength=Math.min(spec.maxLength ?? 16384,16384);
        if(spec.minLength)field.minLength=spec.minLength;
      } else {
        field=el("input","text-input");
        field.type="number";
        field.step=spec.type==="integer"?"1":"any";
        if(spec.minimum!==undefined) field.min=spec.minimum;
        if(spec.maximum!==undefined) field.max=spec.maximum;
      }
      field.dataset.field=key;
      if(Object.hasOwn(item.arguments,key))field.value=String(item.arguments[key]);
      field.required=!!required;
      label.append(field);
      if(spec.description)label.append(el("small","helper-text","服务说明 · "+spec.description));
      values.set(key,{field,type:spec.type});
      fields.append(label);
    }
  }
  target.onchange=paint;
  paint();
  actions.append(cancel,allow);
  sheet.append(title,target,destination,fields,
    el("p","ct-desc","只发送上面列出的参数，不发送对话历史。本机服务可能联网、产生费用或改变数据。"),
    error,actions);
  dialog.append(sheet);
  document.body.append(dialog);
  let approved=null;
  sheet.onsubmit=e=>{
    e.preventDefault();
    const item=current();
    if(!item||allow.disabled)return;
    const args=Object.create(null);
    for(const [key,{field,type}] of values) {
      if(!field.value)continue;
      const v=type==="boolean"?field.value==="true":type==="string"?field.value:Number(field.value);
      if((type==="integer"&&!Number.isSafeInteger(v))||(type==="number"&&!Number.isFinite(v))){
        error.textContent="请检查数字是否过大。";return;
      }
      args[key]=v;
    }
    allow.disabled=true;
    approved={item,args};
    dialog.close();
  };
  return new Promise(resolve=>{
    dialog.onclose=()=>{dialog.remove();resolve(approved);};
    dialog.showModal();
  });
}

export function createMcpServices({call,report,answer,onBusy}) {
  const root=document.getElementById("mcp-services");
  const name=input("mcp-name","服务名称","例如 本机天气");
  const url=input("mcp-url","本机 MCP 地址","http://127.0.0.1:端口/mcp");
  const list=el("div","mcp-list");
  const info=el("p","helper-text");
  info.setAttribute("role","status");
  const add=button("添加服务",async()=>{
    if(!name.value.trim() || !url.value.trim()){
      info.textContent="请填写名称和本机服务地址。";return;
    }
    const fields={name:name.value.trim(),url:url.value.trim()};
    if(await change("mcp_add",fields)){
      if(name.value.trim()===fields.name && url.value.trim()===fields.url) { name.value="";url.value=""; }
    }
  },true);
  add.id="mcp-add";
  const form=el("div","mcp-setup");
  form.append(name,url,add);
  root.append(el("p","helper-text","接入已运行的本机服务，让 Mea 在聊天时选用。添加或刷新会读取工具清单，实际调用前再由你确认。"),
    form,info,list);
  let seq=0, running=null,changing=false;
  async function request(action,fields={}) {
    const r=await call("skill_task",{request:{action,...fields}});
    if(!r?.ok)throw Error(r?.detail||"读取服务失败。");
    return r.payload;
  }
  function paint(services) {
    list.replaceChildren();
    if(!services.length)list.append(el("p","helper-text","还没有添加 MCP 服务。支持本机 HTTP 地址，无需填写密钥。"));
    for(const s of services) {
      const row=el("article","mcp-service");
      row.dataset.serviceId=s.id;
      const heading=el("div","row");
      const label=el("label","row");
      const toggle=el("input");
      toggle.type="checkbox";
      toggle.checked=s.enabled;
      toggle.setAttribute("role","switch");
      toggle.setAttribute("aria-label","启用 "+s.name);
      toggle.onchange=async()=>{
        const on=toggle.checked;
        if(!await change("mcp_set_enabled",{id:s.id,enabled:on}))toggle.checked=!on;
      };
      label.append(toggle,el("strong","",s.name));
      heading.append(label,el("span","ct-tag",!s.enabled?"已停用":s.error?"暂不可用":s.refreshing?"正在读取":"已列出 "+s.tools.length+" 项"));
      const refresh=button("刷新",()=>change("mcp_refresh",{id:s.id}));
      refresh.dataset.refresh="";
      refresh.disabled=!s.enabled;
      const remove=button("移除",()=>change("mcp_remove",{id:s.id}));
      remove.dataset.remove="";
      heading.append(refresh,remove);
      row.append(heading,el("p","ct-desc",s.url));
      if (s.error)row.append(el("p","ct-desc",s.error));
      if(s.enabled && !s.error) {
        for(const t of s.tools){
          const tool=el("div","mcp-tool");
          tool.append(el("strong","",t.name));
          if(t.description)tool.append(el("span","ct-desc",t.description));
          row.append(tool);
        }
        if (!s.tools.length && !s.refreshing)row.append(el("p","helper-text","没有适用的工具。当前只支持无参数和简单的文字、数字、开关参数。"));
      }
      list.append(row);
    }
  }
  async function change(action,fields={}) {
    if(changing)return false;
    const current=++seq;
    changing=action!=="mcp_list";
    if(changing) {
      add.disabled=true;
      list.inert=true;
      info.textContent="正在更新服务清单…";
    }
    try {
      const data=await request(action,fields);
      if(seq!==current)return false;
      paint(data.services);
      info.textContent="";
      return true;
    } catch(e) {
      if(current===seq)info.textContent=safeError(e);
      return false;
    } finally {
      if(seq===current){add.disabled=false; list.inert=false; changing=false;}
    }
  }
  const refresh=()=>change("mcp_list");
  document.getElementById("tab-plugins")?.addEventListener("plugin-refresh",refresh);
  // Polling and cancellation can both return the same final result. Only the
  // owner of the current slot can release it or publish a private chat turn.
  function settle(job,state) {
    if(running!==job)return;
    if(state?.job_id!==job.id || !["running","completed","failed","cancelled"].includes(state.state)) {
      throw Error("服务返回了不匹配的任务状态。");
    }
    if(state.state==="running")return;
    running=null;
    onBusy(false);
    const completed=state.state==="completed";
    const text=completed ? state.output||"服务已完成，没有返回文字。" :
      state.message||(state.state==="cancelled"?"本次请求已取消。":"服务未完成本次请求。");
    answer(job.question,job.label,text,!completed);
    report(completed?"已收到服务返回的结果。":text,state.state==="failed");
    void refresh();
  }
  async function watch(job) {
    try {
      while(running===job) {
        settle(job,await request("mcp_status",{job_id:job.id}));
        if(running!==job)return;
        await new Promise(resolve=>setTimeout(resolve,300));
      }
    } catch(e) {
      if(job.cancelling)await job.cancelling.catch(()=>{});
      settle(job,{job_id:job.id,state:"failed",message:safeError(e)});
    }
  }
  return {
    get running(){return !!running;},
    async cancel(){
      const job=running;
      if(!job)return;
      if(!job.cancelling) {
        job.cancelling=request("mcp_cancel",{job_id:job.id})
          .then(outcome=>settle(job,outcome))
          .catch(e=>{if(running===job)throw e;})
          .finally(()=>{job.cancelling=null;});
      }
      return job.cancelling;
    },
    async match(text,route) {
      const choice=await request("match_chat",{text,route:route??null});
      if(choice.kind==="none")return "pass";
      if(choice.kind==="local") {
        answer(text,choice.label,choice.output);
        report("已在本机完成。",false);
        return "done";
      }
      if(choice.kind==="notice") {
        report(choice.message,true);
        return "keep";
      }
      if(choice.kind!=="mcp" || !choice.choices?.length)throw Error("没有可用的工具，尚未发送。");
      if(running?.cancelling)await running.cancelling;
      if(running){report("还有一个服务在处理请求。可先取消或稍后再试。",false);return "keep";}
      const approved=await consent(choice.choices,choice.needs_choice);
      if(!approved){report("已取消，本次内容未发送。",false);return "keep";}
      const {item,args}=approved;
      const p=await request("mcp_prepare",{service_id:item.service_id,tool:item.tool,arguments:args});
      if(!p.seal || p.url!==item.url || p.service_id!==item.service_id || p.service_name!==item.service_name ||
          p.tool!==item.tool || Object.keys(p.arguments).length!==Object.keys(args).length ||
          Object.keys(args).some(k=>p.arguments[k]!==args[k])){
        if (p.seal)await request("mcp_cancel",{seal:p.seal}).catch(()=>{});
        throw Error("服务或参数已变更，未发送。请重新核对。");
      }
      const receipt=await request("mcp_confirm",{seal:p.seal,approved:true});
      running={id:receipt.job_id,question:text,label:item.service_name+" · "+item.tool};
      report("正在等待 "+item.service_name+" 的结果…",false);
      onBusy(true);
      void watch(running);
      return "done";
    },
  };
}
