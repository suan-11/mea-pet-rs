// Imported only by the private Win32 launcher. All UI inputs and files are
// synthetic. --extended has no model requests. --strata is a separate opt-in.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const modelName='qwen4-35b-a3b-ud-iq4_xs';
const strataBase='http://127.0.0.1:8085/v1';
const slot='小镇开放日';
const value='仅测试使用的虚构图书馆每周三开放。';
const changed='虚构图书馆每周三和周五开放。';
const providerName='合成连接 312';
const kinds=['chat','vision','hearing','tools','video'];
const labels=['文字','视觉','听力','工具调用','视频理解'];
const ordered=['vision','tools'];
const lab=path.resolve(import.meta.dirname,'../../.dev');
function guard(dir,strata) {
  assert(process.argv.includes(strata?'--strata':'--extended'));
  assert.equal(path.relative(lab,path.dirname(fs.realpathSync.native(dir))),'');
  assert.match(path.basename(dir),/^mea-native-[A-Za-z0-9_-]{6}$/);
}
async function alreadyLoaded() {
  const response=await fetch('http://127.0.0.1:8085/health',{redirect:'error',signal:AbortSignal.timeout(4000)});
  assert(response.ok,'Local Strata unavailable');
  const health=await response.json();
  assert(health.loaded===true && health.images===true && health.model===modelName,
    'Requires the already loaded, vision-enabled local Qwen4; no install, cold load or fallback');
}
export async function setupNativeExtended({dir,cfg,childEnv,strata}) {
  guard(dir,strata);
  for(const key of ['HOME','USERPROFILE','APPDATA','LOCALAPPDATA','TEMP','TMP']) assert.equal(childEnv[key],dir);
  assert(cfg.model_router.free_mode && cfg.model_router.local_only && cfg.llm.mode==='direct');
  assert(cfg.memory.enabled && !cfg.memory.embedding.enabled && !cfg.vision.enabled && !cfg.voice_input.enabled && !cfg.tts.enabled);
  if(!strata) {
    assert.match(cfg.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:[0-9]+$/);
    assert(cfg.model_router.models.every(m=>m.api_base===cfg.llm.direct.api_base && !m.key_env && !m.allow_load));
    return;
  }
  await alreadyLoaded();
  const api={protocol:'openai_chat',api_base:strataBase,model:modelName};
  cfg.llm.direct={...api,timeout_seconds:120};
  // Model a user who switched tools off. The bare [chat,vision] preset is a
  // legacy default and intentionally gains local skill generation on upgrade.
  // Leave the migration marker absent to exercise the explicit opt-out guard.
  cfg.model_router.models=[{...api,id:'qwen4',billing:'local',authorized:true,uses:['chat','vision'],
    disabled_capabilities:['tools'],allow_load:false,context_mode:'auto',context_window:32768}];
  cfg.memory.sleep_consolidation={enabled:true,idle_minutes:1440,min_messages:50,max_batch_messages:100};
}
const config=dir=>JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
const overview=bus=>bus.request('get_memory_overview',{scope:'owner'});

function checkExtended(cfg,afterSave) {
  const [primary,spare]=cfg.model_router.models;
  assert.deepEqual(cfg.model_router.models.map(m=>m.id),['fixture','spare']);
  assert(primary.authorized && !spare.authorized);
  assert.deepEqual(primary.uses,['chat','vision']);
  assert(!cfg.vision.enabled && !cfg.voice_input.enabled && !cfg.tts.enabled);
  assert(cfg.model_router.free_mode && cfg.model_router.local_only);
  if(afterSave) {
    assert.deepEqual(primary.disabled_capabilities,['hearing']);
    for(const kind of kinds) {
      const ids=cfg.model_router.capability_order?.[kind]||[];
      assert.deepEqual(ids.length?ids:['fixture','spare'],ordered.includes(kind)?['spare','fixture']:['fixture','spare']);
    }
  }
}
async function models({dir,click,view,select,snap,field,body,round,until}) {
  await click('chat.models');
  await click('route.manage');
  const input='model.use.fixture';
  const spare='model.use.spare';
  const category=async k=>{
    const index=kinds.indexOf(k);
    await select('model.kind',index);
    return view(k+' category title and controls',s=>field(s,'model.kind')?.label===labels[index] &&
      field(s,input) && field(s,spare) && body(s).includes('通道尚未接入')===(k==='hearing'||k==='video'));
  };
  const assertOrder=async (reversed,off=[])=>{
    for(const k of kinds) {
      const state=await category(k);
      const first=field(state,reversed.includes(k)?spare:input);
      assert(first.label.startsWith('1. '),k+' priority changed unexpectedly');
      assert(field(state,spare).label.includes('未启用'));
      assert.equal(field(state,input).checked,!off.includes(k),'independent '+k+' switch');
    }
  };
  const flip=async (kind,enabled)=>{
    const before=await category(kind);
    assert.equal(field(before,input).checked,!enabled);
    await click(input);
    await view('switch saved for '+kind,s=>field(s,input)?.checked===enabled && /已保存开关/.test(body(s)));
    await until('persisted '+kind+' preference',()=>{
      const row=config(dir).model_router.models[0];
      return (row.disabled_capabilities||[]).includes(kind)!==enabled;
    });
    checkExtended(config(dir),false);
  };
  if(round===2) {
    await assertOrder(ordered,['hearing']);
    checkExtended(config(dir),true);
    await snap('restart-model-order');
    await flip('hearing',true);
    await assertOrder(ordered);
    console.log('PASS restarted native panel preserved priorities and opt-outs; one-click re-enable without widening uses');
    return;
  }
  await assertOrder([]);
  for(const kind of kinds) {
    await flip(kind,false);
    await assertOrder([],[kind]);
    await flip(kind,true);
  }
  await flip('hearing',false);
  const reversed=[];
  for(const kind of kinds) {
    await category(kind);
    await click('model.up.spare');
    reversed.push(kind);
    await assertOrder(reversed,['hearing']);
    if(!ordered.includes(kind)) {
      await category(kind);
      await click('model.up.fixture');
      reversed.pop();
      await assertOrder(reversed,['hearing']);
    }
  }
  await click('model.save');
  await view('native order saved',s=>!field(s,'model.save') && field(s,input) && /已保存模型设置/.test(body(s)));
  checkExtended(config(dir),true);
  await category('vision');
  await snap('extended-model-order');
  await click('model.pick.fixture');
  const info=await view('independent checkboxes in model detail',s=>kinds.every(k=>field(s,'model.cap.'+k)));
  assert.deepEqual(kinds.map(k=>field(info,'model.cap.'+k).checked),[true,true,false,true,true]);
  console.log('PASS all five independent native switches and orderings with inactive model preserved');
}

async function profiles({bus,click,edit,view,body,field,snap,round,dir,probe,until}) {
  await click('nav.memory');
  await view('dynamic owner profile',s=>field(s,'new')?.label==='添加档案项' && !/正在读取/.test(body(s)));
  const read=async()=>{
    const info=await overview(bus);
    assert.equal(info.scope,'owner');
    return info.profile_slots.filter(row=>row.slot_key===slot);
  };
  const verify=async content=>{
    await view('saved dynamic profile field',s=>field(s,'new') && body(s).includes(slot) && body(s).includes(content));
    const rows=await read();
    assert.equal(rows.length,1);
    assert.equal(rows[0].content,content);
    assert.equal(rows[0].locked,true);
  };
  if(round===1) {
    assert.equal((await read()).length,0);
    await click('new');
    await edit('name',slot);
    await edit('content',value);
    await click('locked');
    await view('profile lock',s=>field(s,'locked')?.checked);
    await click('save');
    await verify(value);
    await snap('dynamic-owner-profile');
    console.log('PASS owner profile custom key and protected content persisted through real IPC');
    const dest=path.join(dir,'test-memory.md');
    assert(!fs.existsSync(dest));
    await click('export');
    await until('native Markdown save dialog',async()=>(await probe('state')).dialog);
    await probe('export-synthetic');
    await until('Markdown save dialog closed',async()=>!(await probe('state')).dialog);
    await view('finished Markdown export',s=>body(s).includes('已另存为 Markdown'));
    const content=fs.readFileSync(dest,'utf8');
    assert(content.includes('的记忆本（owner）') && content.includes('## 核心档案'));
    assert(content.includes('**'+slot+'** 🔒：'+value));
    console.log('PASS native Save As exported only the selected synthetic owner notebook, lock and custom title');
  } else {
    await verify(value);
    const list=await view('edit restored slot',s=>s.controls.some(c=>/^edit\.\d+$/.test(c.key)));
    const at=list.controls.findIndex(c=>c.label===value);
    assert(at>=0);
    const key=list.controls.slice(at+1).find(c=>/^edit\.\d+$/.test(c.key))?.key;
    assert(key,'no edit button for saved profile slot');
    await click(key);
    await view('edit same slot',s=>field(s,'content')?.label===value && field(s,'locked')?.checked);
    await edit('content',changed);
    await click('save');
    await verify(changed);
    await snap('restart-dynamic-profile');
    console.log('PASS restored owner profile edited in place without duplicate entries or lost lock');
  }
}
async function provider({dir,click,view,body,field,edit,snap,round}) {
  const saved=()=>config(dir).model_router.providers||[];
  const target=config(dir).llm.direct.api_base+'/v1';
  await click('nav.settings');
  const state=await view('native settings groups',s=>field(s,'group_models'));
  if(!field(state,'providers')) await click('group_models');
  await click('providers');
  await view('native provider list',s=>field(s,'add'));
  if(round===2) {
    const row=saved().filter(p=>p.name===providerName);
    assert.equal(row.length,1);
    assert.equal(row[0].api_base,target);
    assert(!row[0].key_env);
    assert(!config(dir).model_router.models.some(m=>m.provider_id===row[0].id));
    await view('provider retained after restart',s=>body(s).includes(providerName));
    console.log('PASS restart preserved standalone provider without creating a model or permission');
    return;
  }
  const baseline=saved();
  await click('add');
  await edit('provider_name',providerName);
  await edit('provider_base',target);
  const choice=async()=>{
    await click('save');
    await view('three provider choices',s=>field(s,'cancel') && field(s,'auto') && field(s,'keep') &&
      body(s).includes('没有配置模型能力'));
  };
  await choice();
  await snap('provider-three-options');
  await click('cancel');
  await view('provider draft remains editable',s=>field(s,'provider_name')?.label===providerName &&
    field(s,'provider_base')?.label===target);
  assert.deepEqual(saved(),baseline);
  await choice();
  await click('auto');
  await view('no auto configuration on an untrusted random port',s=>field(s,'keep') &&
    /不能无凭据|不能自动|无法自动/.test(body(s)));
  assert.deepEqual(saved(),baseline);
  await click('keep');
  await view('provider saved without credentials',s=>field(s,'add') && body(s).includes(providerName));
  assert.equal(saved().length,baseline.length+1);
  assert(saved().some(p=>p.name===providerName && p.api_base===target && !p.key_env));
  checkExtended(config(dir),true);
  console.log('PASS three provider decisions: cancel retained input, untrusted auto refused, save only created connection');
}

function checkStrata(dir) {
  const cfg=config(dir), r=cfg.model_router;
  assert(r.free_mode && r.local_only && r.models.length===1 && cfg.llm.mode==='direct');
  assert(cfg.memory.enabled && cfg.memory.sleep_consolidation.enabled && !cfg.memory.sleep_consolidation.model_override?.enabled);
  assert(!cfg.voice_input.enabled && !cfg.tts.enabled && !cfg.vision.enabled && !cfg.memory.embedding?.enabled);
  for(const m of [cfg.llm.direct,r.models[0]]) {
    assert.equal(m.protocol,'openai_chat');
    assert.equal(m.api_base,strataBase);
    assert.equal(m.model,modelName);
    assert(!m.api_key && !m.key_env && !m.allow_load);
  }
  assert(r.models[0].authorized && r.models[0].billing==='local');
  assert.deepEqual(r.models[0].disabled_capabilities,['tools'],'tool opt-out must survive startup and consolidation');
  assert.deepEqual(r.models[0].uses,['chat','vision']);
}
async function localQwen({dir,probe,view,field,body,click,snap,bus,calls,until,draft}) {
  const active=()=>checkStrata(dir);
  active();
  await alreadyLoaded();
  const ask=async (message,image=false)=>{
    active();
    await draft(message);
    if(image) {
      await click('attach');
      await until('Strata image picker',async()=>(await probe('state')).dialog);
      await probe('choose');
      await until('image picker closed',async()=>{
        const state=await probe('state');
        return state.ready&&!state.dialog;
      });
      await view('synthetic image available',s=>field(s,'detach.0')?.label.includes('synthetic.png'));
    }
    const start=bus.frames.length;
    await click('send');
    const terminal=await until('real local turn',()=>bus.frames.slice(start).find(f=>
      ['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)),160000);
    assert.equal(terminal.event_kind,'turn_finished',terminal.payload.safe_message);
    const id=terminal.payload.turn_id;
    const frames=bus.frames.slice(start);
    assert.equal(frames.filter(f=>f.event_kind==='turn_started').length,1);
    const answer=frames.filter(f=>f.event_kind==='bubble_finalize' && f.payload.turn_id===id)
      .map(f=>f.payload.segment.display_text).join('').trim();
    assert(answer,'no actual response');
    await view('native turn completed',s=>field(s,'composer')?.label==='' && field(s,'send') &&
      !field(s,'detach.0') && body(s).includes(message));
    const item=(await bus.turns()).find(t=>t.turn_id===id);
    assert.equal(item?.user_text,message);
    if(image) {
      assert.deepEqual(item.file_attachments.map(f=>f.file_name),['synthetic.png']);
      assert(!JSON.stringify(item).includes('iVBOR'),'unexpected raw image in timeline');
    }
    return answer;
  };
  const compact=async(expected)=>{
    active();
    const offset=bus.frames.length, prior=await bus.turns();
    await draft('/compact');
    await click('send');
    const state=await view('real local compaction',s=>field(s,'send') &&
      (field(s,'composer')?.label==='' || /失败|不能|没有可用|未能/.test(field(s,'nav.feedback')?.label)),190000);
    assert.match(field(state,'nav.feedback')?.label||'',expected);
    assert.equal(field(state,'composer').label,'');
    assert.deepEqual(await bus.turns(),prior,'compaction changed source history');
    assert(!bus.frames.slice(offset).some(f=>f.event_kind==='turn_started'));
  };
  assert.equal((await overview(bus)).diagnostics.pending_consolidation_chats,0);
  await ask('我们在写一个童话，里面的小镇叫青柚镇，图书馆每周三开放。请只回复“已记下”。');
  await ask('在这个故事里我习惯每周三去青柚镇的图书馆读书。请只回复“收到”。');
  const history=await bus.turns();
  assert.equal(history.length,2);
  await click('nav.memory');
  await view('four synthetic chat records',s=>field(s,'consolidate') && /待整理对话\s*4\s*条/.test(body(s)));
  const before=await overview(bus);
  assert.equal(before.diagnostics.pending_consolidation_chats,4);
  assert(before.sleep_enabled && !before.embedding_enabled);
  active();
  const start=bus.frames.length;
  await click('consolidate');
  const event=await until('real local Qwen memory consolidation',async()=>{
    const done=bus.frames.slice(start).find(f=>f.event_kind==='memory_consolidated');
    if(done) return done;
    const state=await probe('state');
    assert(!state.dialog,'no extra memory grant was expected');
    if(state.ready && field(state,'consolidate') && /失败|未执行|未能整理|没有可用/.test(body(state)))
      throw Error('Local Qwen memory request failed before committing');
    return null;
  },230000);
  assert.equal(event.payload.scope,'owner');
  assert(!bus.frames.slice(start).some(f=>f.event_kind==='turn_started'));
  await view('native consolidation receipt',s=>/已整理\s*4\s*条对话/.test(body(s)) && /待整理对话\s*0\s*条/.test(body(s)));
  const after=await overview(bus);
  assert.equal(after.diagnostics.pending_consolidation_chats,0);
  assert.equal(after.diagnostics.active_memory_count,before.diagnostics.active_memory_count+event.payload.memories_added);
  assert.deepEqual(await bus.turns(),history);
  active();
  await snap('strata-memory');
  console.log('PASS actual local Qwen, four records organized using chat permission. Added',event.payload.memories_added,
    'memories; profile fields updated',event.payload.profile_updated);
  await click('nav.chat');
  await compact(/已在本机压缩旧对话/);
  await snap('strata-compact');
  await compact(/暂无需要压缩/);
  console.log('PASS real /compact, duplicate skipped, original exchanges retained');
  await alreadyLoaded();
  const result=await ask('请只说出所附图片左半部分和右半部分的颜色，先左后右。',true);
  const shown=await snap('strata-real-image');
  assert(shown.red>=4 && shown.blue>=4,'sent image thumbnail not visible');
  assert(/(?:红|紅|red)[\s\S]*?(?:蓝|藍|blue)/i.test(result),'Qwen did not identify left red and right blue');
  assert.equal((await bus.turns()).length,3);
  assert.equal(calls.length,0);
  active();
  console.log('PASS real local vision: correct red/blue order, native thumbnail, no screen capture or added memory grant');
}

export async function exerciseNativeExtended(args) {
  guard(args.dir,args.strata);
  if(args.strata) return localQwen(args);
  const {round,dir,bus,calls}=args;
  assert([1,2].includes(round));
  checkExtended(config(dir),round===2);
  assert.equal((await bus.turns()).length,0);
  await models(args);
  await profiles(args);
  await provider(args);
  assert.equal((await bus.turns()).length,0);
  assert.equal(calls.length,0);
  console.log('PASS extended round',round,'no inference, no external accounts');
}
