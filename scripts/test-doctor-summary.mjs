// Called by test-desktop-actions.mjs --project-task=doctor-summary in its private
// desktop and disposable profile. Do not change settings, start a model or send a turn.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export async function exerciseDoctor({ui,dir,bus,until,calls}) {
  const profile=fs.realpathSync(dir);
  assert.equal(path.dirname(profile),fs.realpathSync(os.tmpdir()));
  assert.match(path.basename(profile),/^mea-actions-[A-Za-z0-9]+$/);
  const file=path.join(profile,'config.json');
  assert.equal(fs.realpathSync(file),file);
  const cfg=JSON.parse(fs.readFileSync(file,'utf8'));
  assert.equal(cfg.llm.direct.model,'loopback');
  assert.match(cfg.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert.equal(cfg.model_router.models.length,1);
  const model=cfg.model_router.models[0];
  assert(model.authorized && model.uses.includes('chat') && model.billing==='local');
  assert.equal(model.api_base,cfg.llm.direct.api_base);
  assert(!cfg.tts.enabled && !cfg.voice_input.enabled && cfg.memory.enabled);
  assert(cfg.onebot.enabled && ['forward_ws','reverse_ws','http_api','http_post','hub'].every(k=>!cfg.onebot[k].enabled));
  const ev=s=>ui.evaluate(s);
  const q=sel=>'document.querySelector('+JSON.stringify(sel)+')';
  const click=async sel=>{
    await ui.poll(q(sel)+'?.offsetHeight > 0 && !'+q(sel)+'.disabled');
    await ev(q(sel)+'.click()');
  };
  const tab=name=>ui.poll(q('#tab-'+name)+'.hidden===false && '+q('.tab-btn[data-tab='+name+']')+'.getAttribute("aria-selected")==="true"');
  const row=id=>'#doctor-checks [data-doctor-id='+id+']';
  const check=async()=>{
    await tab('doctor');
    await until('doctor summary loaded',()=>ev(q('#doctor-summary')+'.dataset.state==="checked" && !'+q('#btn-run-doctor')+'.disabled'));
  };
  const enter=async()=>{await click('.tab-btn[data-tab=doctor]');await check();};
  const optional=async()=>{
    if(!await ev(q('#doctor-optional')+'.open')) await click('#doctor-optional > summary');
    await ui.poll(q(row('onebot'))+'.offsetHeight>0');
  };
  const start=bus.frames.length;
  assert.equal(calls(),0);
  await ui.poll('!!window.__TAURI__?.core && !!'+q('#doctor-report'));
  const active=await ev('window.__TAURI__.core.invoke("get_config").then(r=>r.payload.llm.direct.api_base)');
  assert.equal(active,cfg.llm.direct.api_base);
  const report=(await bus.request('run_doctor')).payload;
  assert.equal(report.summary?.chat,'configured');
  assert.equal(report.summary?.memory,'ready');
  assert.equal(report.onebot.state,'idle');
  await enter();
  assert.equal(await ev(q('#doctor-title')+'.textContent'),'聊天已配置');
  assert.match(await ev(q('#doctor-impact')+'.textContent'),/没有发送消息/);
  assert(!await ev('!!'+q('#tab-doctor pre,#doctor-json-output,#tab-doctor .raw-diag-pre')));
  assert(!await ev(q('#doctor-optional')+'.open || '+q('#doctor-debug')+'.open'));
  assert(!await ev(q('#tab-doctor')+'.innerText.includes("自定义端点")'));
  assert(!await ev(q('#doctor-optional-title')+'.innerText.includes("需检查")'));
  const states=await ev('Object.fromEntries(Array.from(document.querySelectorAll("#doctor-checks [data-doctor-id]"),n=>[n.dataset.doctorId,n.dataset.state]))');
  assert.equal(states.chat,'configured');
  assert.equal(states.memory,'ready');
  assert.equal(states.tts,'disabled');
  assert.equal(states.voice,'disabled');
  assert.equal(states.onebot,'idle');
  const safe=async()=>{
    const html=await ev(q('#tab-doctor')+'.outerHTML');
    for(const secret of [profile,path.basename(profile),cfg.llm.direct.api_base,report.config?.path,
      report.memory?.path,report.backend?.endpoint,'DOCTOR_FIXTURE_PRIVATE','doctor_schema_version','overall_ready','missing_api_key']) {
      if(typeof secret==='string' && secret.length>4) assert(!html.includes(secret),'diagnostic field leaked into markup');
    }
    assert(!/(?:[A-Za-z]:[\\/]|\b(?:http|https):\/\/|\b(?:Error|StackTrace):|\bapi_key\b|原始诊断报告)/.test(html),'technical details in diagnostic markup');
    assert.equal(await ev(q('#endpoint-input')+'.value'),'');
  };
  await safe();
  await optional();
  assert.match(await ev(q(row('onebot'))+'.innerText'),/待接入/);
  assert.match(await ev(q(row('voice'))+'.innerText'),/键盘输入/);
  await click(row('voice')+' [data-doctor-target=audio]');
  await tab('wizard');
  await ui.poll(q('#group-audio')+'.open && '+q('#cfg-voice-enabled')+'.offsetHeight>0');
  assert(!await ev(q('#cfg-voice-enabled')+'.checked'));
  await enter();
  await click(row('chat')+' [data-doctor-target=chat]');
  await tab('chat');
  await enter();
  console.log('PASS real host and panel, configured chat, idle messages, safe optional states, collapsed debug controls, chat and voice navigation');

  // Inject a single synthetic read error only into the view function. No IPC
  // replacement, host change, disconnect or external request. Retry uses the real host.
  await ev('import(new URL("./doctor.js",document.baseURI).href).then(({refreshDoctor})=>refreshDoctor(async()=>{throw new Error("DOCTOR_FIXTURE_PRIVATE")},()=>{}))');
  assert.equal(await ev(q('#doctor-summary')+'.dataset.state'),'unavailable');
  assert.equal(await ev(q('#btn-run-doctor')+'.innerText'),'重试');
  assert(!await ev('!!'+q('#doctor-checks [data-doctor-id]')));
  await safe();
  await click('#btn-run-doctor');
  await check();
  assert.equal(await ev(q(row('chat'))+'.dataset.state'),'configured');
  assert.equal(await ev(q(row('onebot'))+'.dataset.state'),'idle');
  await safe();
  assert.equal(calls(),0);
  assert(!bus.frames.slice(start).some(f=>['turn_started','turn_finished','turn_failed'].includes(f.event_kind)));
  console.log('PASS synthetic read failure in the panel, real retry, no model requests or chat turns');
}
