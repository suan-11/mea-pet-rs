// Real Tauri UI in an isolated profile. No screenshots of the desktop.
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
export async function exerciseRouter({ui,dir,mode,calls,bus,routedModels}) {
  const frame=()=>ui.evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))');
  const press=id=>ui.evaluate("document.getElementById('"+id+"').click()");
  const size=(width,height)=>ui.command('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:1,mobile:false});
  const capture=async name=>{
    await frame();
    const result=await ui.command('Page.captureScreenshot',{format:'png',fromSurface:true});
    fs.writeFileSync(path.join(dir,name+'.png'),Buffer.from(result.data,'base64'));
    console.log('PASS captured',name);
  };
  await ui.poll("document.getElementById('route-open')?.textContent.includes('免费')");
  await size(780,840);
  if(mode==='routing')return runTurns({ui,bus,calls,routedModels,press,dir});
  const tab=key=>ui.evaluate("document.querySelector('[data-tab="+key+"]').click()");
  await capture('chat');
  await tab('growth');
  await ui.poll("document.getElementById('growth-affection-value').textContent !== '--'");
  await capture('growth');
  await tab('memory');
  await capture('memory');
  await tab('tasks');
  await ui.poll("document.getElementById('task-editor').getAttribute('aria-busy')==='false'");
  await capture('tasks');
  await tab('chat');
  await press('route-open');
  await ui.poll("document.getElementById('route-dialog').open");
  await capture('router');
  await press('route-edit');
  await ui.poll("document.getElementById('route-pool').childElementCount>=1");
  assert.equal(await ui.evaluate("document.querySelectorAll('#settings-sections > details').length"),7);
  await ui.evaluate("document.getElementById('group-models').open=false;document.getElementById('config-wizard-form').scrollIntoView({block:'start',behavior:'instant'})");
  await capture('settings');
  await ui.evaluate("document.getElementById('group-tools').open=true;document.getElementById('group-tools').scrollIntoView({block:'start',behavior:'instant'})");
  await capture('tools');
  await ui.evaluate("document.getElementById('group-models').open=true;document.getElementById('group-models').scrollIntoView({block:'start',behavior:'instant'})");
  await capture('pool');
  await ui.evaluate("document.querySelector('#route-pool details').open=true;document.querySelector('#route-pool').scrollIntoView({block:'start',behavior:'instant'})");
  await capture('grant');
  await ui.evaluate("document.querySelector('[data-tab=chat]').click()");
  await size(420,760);
  await press('route-open');
  await ui.poll("document.getElementById('route-dialog').open");
  await capture('compact');
  assert.equal(calls(),0);
}

async function runTurns({ui,bus,calls,routedModels,press,dir}) {
  const field=id=>"document.getElementById('"+id+"')";
  const status=()=>ui.evaluate('window.__TAURI__.core.invoke("model_route",{request:{action:"status"}}).then(r=>r.payload)');
  const open=async()=>{
    await press('route-open');
    await ui.poll(field('route-dialog')+'.open');
  };
  const choose=async(scope,id)=>{
    await open();
    await ui.evaluate(field('route-scope')+'.value='+JSON.stringify(scope)+';'+field('route-scope')+'.dispatchEvent(new Event("change",{bubbles:true}));');
    await ui.evaluate(field('route-model')+'.value='+JSON.stringify(id)+';'+field('route-model')+'.dispatchEvent(new Event("change",{bubbles:true}));');
    assert.equal(await ui.evaluate(field('route-apply')+'.disabled'),false);
    await press('route-apply');
    await ui.poll('!'+field('route-dialog')+'.open');
  };
  const send=async(text,expected)=>{
    const start=bus.frames.length,count=calls();
    await ui.evaluate(field('chat-input')+'.value='+JSON.stringify(text)+';'+field('chat-form')+'.requestSubmit()');
    await bus.event(expected?'turn_finished':'turn_failed',start,16000);
    assert.equal(calls(),count+Number(!!expected));
    if(expected){
      assert.equal(routedModels.at(-1),expected);
      assert.equal((await status()).last.model,expected);
    }
    await ui.poll('!'+field('btn-send')+'.disabled');
  };
  const initial=await status();
  assert.equal(initial.free_mode,true);
  assert.equal(initial.local_only,false);
  assert.equal(initial.rules.local_only,false);
  assert.equal(initial.rules.free_mode,true);
  assert.deepEqual(initial.strategies,['fast','balanced','deep','custom']);
  assert.equal(initial.session,null);
  assert.deepEqual(initial.models.filter(m=>!m.allowed).map(m=>m.id),['paid','unknown']);
  await assert.rejects(bus.request('model_route',{request:{action:'status'}}),/控制面板/);
  await assert.rejects(bus.request('save_config',{config_json:'{}'}),/控制面板/);
  await send('早上好','loopback');
  await send('解释 Rust 编译原理','fixture-deep');
  await send('继续','fixture-deep');
  await choose('session','deep');
  await send('你好','fixture-deep');
  await choose('once','fixture');
  await send('重构代码','loopback');
  await send('早上好','fixture-deep');
  await choose('once','cold');
  await send('未加载的模型不准回退',null);
  await open();
  await press('route-reset');
  await ui.poll('!'+field('route-dialog')+'.open');
  assert.equal((await status()).session,null);
  await choose('default','fixture');
  const stored=JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  assert.equal(stored.model_router.default_choice.model,'fixture');
  assert.equal(stored.llm.direct.model,'loopback');
  assert.equal(stored.model_router.free_mode,true);
  await send('请解释 Rust 代码','loopback');
  assert.equal(routedModels.length,7);
  console.log('PASS auto, follow-up, session, once, offline refusal, reset, global, IPC grants',routedModels.join(','));

  // An invalid edit must leave the active policy untouched. A valid empty
  // pool still permits owner-only local work without accepting ordinary chat.
  const save=cfg=>ui.evaluate('window.__TAURI__.core.invoke("save_config",'+
    JSON.stringify({configJson:JSON.stringify(cfg)})+').catch(()=>({ok:false}))');
  const invalid=structuredClone(stored);
  invalid.model_router.free_mode=false;
  invalid.model_router.models.push(invalid.model_router.models[0]);
  assert.equal((await save(invalid)).ok,false);
  assert.equal((await status()).rules.free_mode,true);
  assert.equal(JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8')).model_router.free_mode,true);
  for (const m of stored.model_router.models) m.authorized=false;
  assert.equal((await save(stored)).ok,true);
  assert((await status()).models.every(m=>!m.allowed));
  const draft='没有可用模型时保留本轮文字\n第二行  ';
  const start=bus.frames.length, count=calls();
  await ui.evaluate(field('chat-input')+'.value='+JSON.stringify(draft)+';'+field('chat-form')+'.requestSubmit()');
  await ui.poll(field('composer-feedback')+'.textContent.includes("消息未提交")');
  assert.equal(await ui.evaluate(field('chat-input')+'.value'),draft);
  assert(!bus.frames.slice(start).some(f=>f.event_kind==='turn_started'));
  assert.equal(calls(),count);
  await ui.evaluate(field('chat-input')+'.value="帮我逐行去重\\nX\\nX";'+field('chat-form')+'.requestSubmit()');
  await bus.event('turn_finished',start,16000);
  const task=request=>ui.evaluate('window.__TAURI__.core.invoke("skill_task",'+
    JSON.stringify({request})+').then(r=>r.payload)');
  const p=(await task({action:'chat_tool_state'})).proposal;
  assert.equal(p.kind,'reuse');
  assert.equal(p.can_execute,false);
  await task({action:'discard_chat_proposal',token:p.token});
  assert.equal(calls(),count);
  console.log('PASS rejected policy change, no-model draft intact, no turn started and local reuse still available');
}
