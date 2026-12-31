// Only imported by test-desktop-actions.mjs on a fresh test desktop.
// The separate model-strata mode sends two synthetic chat turns exclusively
// to the already-loaded local Qwen. All other tests require the HTTP fixture.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const kinds=['chat','vision','hearing','tools','video'];
const labels=['文字','视觉','听力','工具调用','视频理解'];
const marker='MEA_PREF_310';
const firstLine='合成小镇的图书馆每周三开放，代号 MEA_PREF_310。请只回复已记下。';
const safeHost=/^http:\/\/127\.0\.0\.1:\d+$/;

export async function exerciseModelPreferences({ui,dir,bus,until,calls,round,strata=false}) {
  assert.match(path.basename(dir),/^mea-actions-[\w-]{6}$/);
  assert.equal(path.relative(fs.realpathSync(os.tmpdir()),path.dirname(fs.realpathSync(dir))),'');
  assert(process.argv.includes('--trayless'));
  assert.deepEqual(process.argv.filter(arg=>arg.startsWith('--project-task=')),
    [strata?'--project-task=model-strata':'--project-task=model-preferences']);
  const profile=path.join(dir,'config.json');
  assert(!fs.lstatSync(profile).isSymbolicLink());
  const saved=()=>JSON.parse(fs.readFileSync(profile,'utf8'));
  const cfg=saved();
  const {models}=cfg.model_router;
  assert(cfg.memory.enabled);
  if(strata) assert(cfg.memory.sleep_consolidation?.enabled,'Trusted chat fallback requires memory consolidation enabled');
  assert(cfg.model_router.free_mode && cfg.model_router.local_only);
  assert.equal(cfg.llm.mode,'direct');
  assert.equal(cfg.llm.direct.api_base,models[0].api_base);
  assert(!cfg.llm.direct.api_key && !cfg.memory.embedding?.enabled && !cfg.memory.sleep_consolidation?.model_override?.enabled);
  assert(models.every(m=>m.billing==='local' && !m.key_env && !m.allow_load && m.api_base===models[0].api_base));
  assert(models[0].authorized && models[0].uses.includes('chat') && !models[0].uses.includes('memory'));
  if(strata) {
    assert.equal(round,1);
    assert.equal(models.length,1);
    assert.equal(models[0].model,'qwen4-35b-a3b-ud-iq4_xs');
    assert.equal(models[0].protocol,'openai_chat');
    assert.match(models[0].api_base,/^http:\/\/127\.0\.0\.1:8085(?:\/v1)?\/?$/);
    const health=await fetch('http://127.0.0.1:8085/health',{redirect:'error',signal:AbortSignal.timeout(3000)});
    assert(health.ok,'local Strata did not report health');
    const live=await health.json();
    assert(live.loaded && live.model===models[0].model,'requires an already-loaded local Qwen, no cold load');
  } else {
    assert.deepEqual(models.map(m=>m.model),['loopback','fixture-deep']);
    assert(models.every(m=>m.protocol==='ollama_chat' && safeHost.test(m.api_base)));
    assert(!['11434','8085'].includes(new URL(models[0].api_base).port));
    assert(!models[1].authorized && models[1].uses.includes('memory'));
  }
  const q=s=>'document.querySelector('+JSON.stringify(s)+')';
  const ev=s=>ui.evaluate(s);
  const click=s=>ev(q(s)+'.click()');
  const text=s=>ev(q(s)+'.textContent');
  const tab=name=>click('.tab-btn[data-tab="'+name+'"]');
  const invoke=async(name,args)=>{
    const r=await ev('window.__TAURI__.core.invoke('+JSON.stringify(name)+','+JSON.stringify(args)+')');
    assert.equal(r.ok,true,r.detail);
    return r.payload;
  };
  const snapshot=async name=>{
    const {data}=await ui.command('Page.captureScreenshot',{format:'png',fromSurface:true});
    fs.writeFileSync(path.join(dir,name+'.png'),Buffer.from(data,'base64'));
  };
  const overview=()=>invoke('get_memory_overview',{scope:'owner'});
  const turns=async()=>(await invoke('get_timeline',{limit:20})).turns;
  const memory=async()=> {
    await tab('memory');
    await ui.poll(q('#mem-scope-select')+'?.value==="owner"');
    await ui.poll(q('#btn-mem-consolidate')+'?.offsetHeight>0');
  };
  const send=async message=>{
    await tab('chat');
    const start=bus.frames.length;
    const prev=calls();
    await ev(q('#chat-input')+'.value='+JSON.stringify(message)+';'+q('#chat-input')+
      '.dispatchEvent(new Event("input",{bubbles:true}));'+q('#chat-form')+'.requestSubmit()');
    const terminal=await until('synthetic memory input',()=>bus.frames.slice(start).find(f=>
      ['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)),strata?110000:15000);
    assert.equal(terminal.event_kind,'turn_finished',terminal.payload.safe_message);
    assert.equal(calls()-prev,strata?0:1);
    await ui.poll('!'+q('#btn-send')+'.disabled && !'+q('#btn-cancel-turn')+'.classList.contains("cancel-turn-btn--active")');
    assert.equal(await ev(q('#chat-input')+'.value'),'');
    assert.equal(bus.frames.slice(start).filter(f=>f.event_kind==='turn_started').length,1);
    assert((await turns()).some(t=>t.turn_id===terminal.payload.turn_id && t.user_text===message));
  };
  const organize=async allowed=>{
    await memory();
    const prior=(await overview()).diagnostics;
    const before=await turns();
    assert(prior.pending_consolidation_chats>=2);
    const count=calls();
    const begin=bus.frames.length;
    await click('#btn-mem-consolidate');
    const terminal=await until('immediate consolidation',async()=>{
      const feedback=await text('#mem-feedback');
      const success=bus.frames.slice(begin).find(f=>f.event_kind==='memory_consolidated');
      if(success) return success;
      return /失败|未授权|没有可用/.test(feedback)?{failure:feedback}:null;
    },strata?140000:20000);
    const diag=(await overview()).diagnostics;
    assert(!bus.frames.slice(begin).some(f=>f.event_kind==='turn_started'));
    assert.deepEqual(await turns(),before);
    assert.equal(calls()-count,allowed && !strata?1:0);
    if(!allowed) {
      assert.match(terminal.failure,/模型|授权|用途|记忆/);
      assert.equal(diag.pending_consolidation_chats,prior.pending_consolidation_chats);
      assert.equal(diag.active_memory_count,prior.active_memory_count);
      console.log('PASS random-port fixture cannot inherit trusted memory access; refused without sending, pending records intact');
      return;
    }
    assert(!terminal.failure,terminal.failure);
    assert.equal(terminal.payload.scope,'owner');
    assert.equal(diag.pending_consolidation_chats,0);
    assert.equal(diag.active_memory_count,prior.active_memory_count+terminal.payload.memories_added);
    if(!strata) {
      assert.equal(terminal.payload.memories_added,1);
      const list=await invoke('list_memories',{page:1,pageSize:20,query:null,memoryType:null,
        scope:'owner',pinnedOnly:false,includeInactive:false});
      assert(list.items.some(entry=>entry.content.includes(marker)));
    } else {
      const now=saved().model_router.models;
      assert.equal(now.length,1);
      assert(!now[0].uses.includes('memory'),'background permission must not be persisted');
    }
    await ui.poll('!'+q('#mem-feedback')+'.textContent.startsWith("正在")');
    await snapshot('organized-memory');
    console.log('PASS owner memory organized',strata?'actual local Qwen with chat permission':'mock inference with SQLite apply',
      'pending',prior.pending_consolidation_chats,'to',diag.pending_consolidation_chats,'memories added',terminal.payload.memories_added);
  };

  await ui.poll(q('#route-open')+'?.textContent.includes("免费")');
  const initial=await overview();
  assert(initial.memory_enabled);
  if(round===1) {
    assert.equal((await turns()).length,0,'empty isolated profile required');
    assert.equal(initial.diagnostics.pending_consolidation_chats,0);
    await send(firstLine);
    if(strata) await send('在这个虚构小镇中，我习惯每周三下午去图书馆读书。请只回复收到。');
    await organize(strata);
  }
  const row=n=>'#route-pool .route-entry:nth-child('+n+')';
  const orderKey='#route-order-kind';
  const caps=n=>row(n)+' .route-capabilities input[data-uses]';
  const auth=n=>row(n)+' .route-auth-hint + .route-grant input';
  const select=async kind=>{
    await ev(q(orderKey)+'.value='+JSON.stringify(kind)+';'+q(orderKey)+'.dispatchEvent(new Event("change",{bubbles:true}))');
    const current=await ev('({name:'+q(orderKey)+'.selectedOptions[0]?.textContent.trim(),'+
      'rows:Array.from(document.querySelectorAll("#route-order-list input[data-order-enabled]"),e=>e.dataset.orderEnabled),'+
      'hint:'+q('#route-order-tip')+'.textContent})');
    assert.equal(current.name,labels[kinds.indexOf(kind)]);
    assert.deepEqual(current.rows,models.map(()=>kind));
    assert.equal(current.hint.includes('未接入'),kind==='hearing'||kind==='video');
  };
  const order=()=>ev('Array.from(document.querySelectorAll("#route-order-list [data-order-id]"),n=>n.dataset.orderId)');
  const readChecks=n=>ev('Array.from(document.querySelectorAll('+JSON.stringify(caps(n))+'),c=>[c.dataset.uses,c.checked])');
  const openRow=async n=>{
    await ev(q(row(n))+'.open=true;'+q(row(n))+'.scrollIntoView({block:"center",behavior:"instant"})');
    await ui.poll(q(row(n)+' .route-cap-name')+'?.offsetHeight>0');
  };
  const save=async predicate=>{
    await click('#btn-cfg-save');
    await until('model settings saved',async()=>{
      const message=await text('#cfg-feedback');
      assert(!/失败|错误/.test(message),message);
      assert(!await ev('!!document.querySelector("dialog[open]")'),'no new provider or extra permission dialogue');
      return !message.includes('正在') && predicate(saved().model_router);
    });
    await ui.poll(q(row(2))+' && !'+q('#btn-cfg-save')+'.disabled');
  };
  const context=async (m,options={})=>invoke('model_route',{request:{action:'context_window',model_id:m.id,
    api_base:m.api_base,model:m.model,protocol:m.protocol,context_window:8192,context_mode:'auto',...options}});
  await tab('wizard');
  await ui.poll(q('#group-models')+' && '+q(caps(1))+' && '+q('#cfg-feedback')+'.textContent.includes("已加载")');
  await ev(q('#group-models')+'.open=true');
  const entries=await ev('Array.from('+q(orderKey)+'.options,c=>[c.value,c.textContent.trim()])');
  assert.deepEqual(entries,kinds.map((k,i)=>[k,labels[i]]));
  assert.deepEqual((await readChecks(1)).map(([k])=>k),kinds);
  assert.deepEqual(await ev('Array.from(document.querySelectorAll('+JSON.stringify(row(1)+' .route-cap-name')+'),s=>s.textContent.trim())'),labels);
  assert(!await ev('!!document.querySelector(\'#route-pool input[data-field="context_window"]\')'));
  assert(await ev('!!'+q('#cfg-direct-context')));
  const detected=await context(models[0]);
  if(strata) {
    assert(['runtime','metadata'].includes(detected.source));
    assert(detected.reported>0 && detected.effective>0 && detected.effective<=detected.reported);
    await openRow(1);
    await ui.poll(q(row(1)+' .route-context')+'?.textContent.length>0');
    await snapshot('actual-context');
    console.log('PASS actual Strata context detection',detected.source,detected.reported,detected.effective);
    return;
  }
  assert.equal(detected.source,'fallback');
  assert.equal(detected.reported,null);
  assert(detected.effective>0);
  const manual=await context(models[0],{context_window:12000,context_mode:'manual'});
  assert.equal(manual.manual,true);
  assert.equal(manual.effective,12000);
  console.log('PASS arbitrary-port context has no invented runtime size; explicit context retained');

  const ids=models.map(m=>m.id);
  const reversed=[...ids].reverse();
  const expectOrders=async flipped=>{
    for(const category of kinds) {
      await select(category);
      assert.deepEqual(await order(),flipped.includes(category)?reversed:ids,category);
    }
    assert.deepEqual(await ev('Array.from(document.querySelectorAll(\'#route-pool input[data-field="model"]\'),i=>i.value)'),models.map(m=>m.model));
  };
  const move=async(kind,id)=>{
    await select(kind);
    const button='#route-order-list [data-order-id="'+id+'"] [data-order-move="up"]';
    await ui.poll(q(button)+' && !'+q(button)+'.disabled');
    await click(button);
  };
  const off=m=>m.disabled_capabilities?.includes('hearing')===true;
  const readOrder=r=>r.capability_order?.vision;
  if(round===1) {
    await expectOrders([]);
    for(const category of kinds) {
      await move(category,ids[1]);
      await expectOrders([category]);
      await move(category,ids[0]);
      await expectOrders([]);
    }
    await move('vision',ids[1]);
    await select('hearing');
    const first='#route-order-list [data-order-id="'+ids[0]+'"] input[data-order-enabled]';
    assert(await ev(q(first)+'.checked'));
    await click(first);
    await until('active hearing preference saved without a new grant',()=>off(saved().model_router.models[0]));
    await ui.poll('!'+q(first)+'.disabled');
    assert.equal(Object.fromEntries(await readChecks(1)).hearing,false);
    await select('vision');
    await ev(q('#route-order-list')+'.scrollIntoView({block:"center",behavior:"instant"})');
    await snapshot('independent-order');
    await save(r=>readOrder(r)?.[0]===ids[1] && off(r.models[0]));
    const r=saved().model_router;
    assert.deepEqual(readOrder(r),reversed);
    assert.equal(r.models[1].authorized,false);
    assert.equal(r.models[0].authorized,true);
    assert.deepEqual(r.models.map(m=>m.uses),models.map(m=>m.uses));
    assert(!saved().voice_input.enabled && !saved().vision.enabled);
    console.log('PASS changed and restored each of five independent priorities, persisted only vision order and hearing opt-out; disabled model stayed off');
    return;
  }
  assert.equal(round,2);
  await expectOrders(['vision']);
  assert(off(models[0]));
  assert.equal(Object.fromEntries(await readChecks(1)).hearing,false);
  assert.equal(await ev(q(auth(2))+'.checked'),false);
  await openRow(2);
  await click(auth(2));
  await save(r=>r.models[1].authorized);
  assert.deepEqual(saved().model_router.models[1].uses,models[1].uses);
  console.log('PASS independent order, opt-out and disabled state survived process restart; explicit test memory model enabled separately');
  await organize(true);
  await tab('wizard');
  await ui.poll(q(row(2))+' && '+q('#cfg-feedback')+'.textContent.includes("已加载")');
  await ev(q('#group-models')+'.open=true');
  await ev(q('#cfg-direct-model')+'.value="fixture-unsaved";'+q('#cfg-direct-model')+'.dispatchEvent(new Event("input",{bubbles:true}))');
  await click('#route-add-direct');
  await ui.poll('!!'+q(caps(3)));
  assert.deepEqual(await readChecks(3),kinds.map(k=>[k,true]));
  assert.equal(await ev(q(auth(3))+'.checked'),false);
  assert.equal(saved().model_router.models.length,2);
  await openRow(3);
  for(const index of [2,4]) {
    const status=await ev('document.querySelectorAll('+JSON.stringify(row(3)+' .route-cap-status')+')['+index+'].textContent');
    assert.match(status,/不支持|未接入|尚未|未提供|未启用|不可用|未报告|未检测|仅.*偏好/);
  }
  await snapshot('new-model-preferences');
  console.log('PASS five preferences default on for an added model, endpoints inactive until granted, hearing and video not represented as in use');
  await simulateContext({ev,q,ui,until,invoke,row,saved,snapshot});
}

// Deliberately last, after the real host has been tested. Rebind only the
// disposable page's model editor, retaining production debounce/render logic.
// Synthetic out-of-order replies here never change configuration or the host.
async function simulateContext({ev,q,ui,until,invoke,row,saved,snapshot}) {
  const original=saved().model_router;
  const status=await invoke('model_route',{request:{action:'status'}});
  const mount=async()=>{
    const {createModelRouter}=await import('./model-router.js');
    const scenario=window.__meaPreferenceProbe;
    const call=async(name,{request:r})=>{
      if(name!=='model_route') throw new Error('Unexpected fixture command');
      if(r.action==='status') return {ok:true,payload:scenario.status};
      if(r.action==='list_local_models') return {ok:true,payload:{models:[]}};
      if(r.action!=='context_window') throw new Error('Unexpected fixture action');
      scenario.probes.push(r.model);
      if(r.model==='qa-slow') await new Promise(resolve=>{scenario.release=resolve;});
      if(r.model==='qa-error') throw new Error('simulated metadata outage');
      const current=r.model==='qa-new';
      const limit=current ? 131072 : 16384;
      return {ok:true,payload:{source:'runtime',reported:limit,effective:limit,manual:false,
        detection:{vision:current?'unsupported':'unknown',hearing:'unknown',video:'unknown'}}};
    };
    scenario.router=createModelRouter({call,manage:()=>{},saved:()=>{},switched:()=>{}});
    scenario.router.load(scenario.source);
  };
  await ev('window.__meaPreferenceProbe='+JSON.stringify({source:original,status,probes:[]})+';('+mount.toString()+')()');
  const card=row(1), model=q(card+' input[data-field="model"]');
  const details=q(card+' .route-context');
  const vision='document.querySelectorAll('+JSON.stringify(card+' .route-cap-status')+')[1]';
  const report=()=>ev(details+'.textContent.replace(/[,\\s]/g,"")');
  const change=async value=>ev(model+'.value='+JSON.stringify(value)+';'+model+'.dispatchEvent(new Event("input",{bubbles:true}))');
  await ev(q(card)+'.open=true');
  await until('initial editor metadata',async()=>(await report()).includes('16384'));
  assert.equal(await ev(vision+'.dataset.state'),'unknown');
  assert.match(await ev(vision+'.textContent'),/未报告/);
  assert(await ev(q(card+' .route-cap-warning')+'.hidden'));
  await change('qa-slow');
  await ui.poll('!!window.__meaPreferenceProbe.release');
  await change('qa-new');
  await until('new model wins before old probe finishes',async()=>(await report()).includes('131072'));
  assert.equal(await ev(vision+'.dataset.state'),'unsupported');
  assert.match(await ev(vision+'.textContent'),/不支持/);
  await ev('window.__meaPreferenceProbe.release();new Promise(r=>setTimeout(()=>r(true),0))');
  assert((await report()).includes('131072'));
  assert.equal(await ev(vision+'.dataset.state'),'unsupported');
  // A newly saved setting may warn for an explicit negative capability.
  // An unreported one must not be classified as an unsupported capability.
  const reload=value=>ev('(()=>{const t=window.__meaPreferenceProbe;const s=structuredClone(t.source);'+
    's.models[0].model='+JSON.stringify(value)+';t.router.providersSaved();t.router.load(s);return true;})()');
  await reload('qa-new');
  await ui.poll('!'+q(card+' .route-cap-warning')+'.hidden');
  assert.match(await ev(q(card+' .route-cap-warning')+'.textContent'),/不支持视觉/);
  await ev(q(card+' .route-cap-warning')+'.scrollIntoView({block:"center",behavior:"instant"})');
  await snapshot('context-mock-unsupported');
  await reload('qa-unreported');
  await until('unreported, not unsupported',async()=>(await report()).includes('16384'));
  assert.equal(await ev(vision+'.dataset.state'),'unknown');
  assert(await ev(q(card+' .route-cap-warning')+'.hidden'));
  await change('qa-error');
  await until('safe UI fallback after failed probe',async()=>/自动估算|未报告/.test(await report()));
  assert(!/131072|16384/.test(await report()));
  assert.notEqual(await ev(vision+'.dataset.state'),'unsupported');
  assert(await ev(q(card+' .route-cap-warning')+'.hidden'));
  assert.deepEqual(saved().model_router,original);
  console.log('PASS simulated metadata in actual model editor: unreported and unsupported differ, stale model ignored, outage clears stale size and support state');
}
