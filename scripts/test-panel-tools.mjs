// Only disposable, locally launched Tauri profiles. All screenshots are of
// this WebView alone. No OS capture, clipboard, account or user files.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

export async function exercisePanel({ui,dir,bus,until,mode,calls,images}) {
  const value = s => ui.evaluate(s);
  const q = selector => 'document.querySelector(' + JSON.stringify(selector) + ')';
  const click = selector => value(q(selector) + '.click()');
  const text = selector => value(q(selector) + '.textContent');
  const tab = name => click('.tab-btn[data-tab="' + name + '"]');
  const task = async (action, fields={}) => {
    const r=await value('window.__TAURI__.core.invoke("skill_task",'+JSON.stringify({request:{action,...fields}})+')');
    assert(r.ok,r.detail);
    return r.payload;
  };
  const shot = async name => {
    const {data} = await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(dir,name+'.png'),Buffer.from(data,'base64'));
  };
  const submit = async raw => {
    const start=bus.frames.length;
    if (raw !== null) await value(q('#chat-input')+'.value='+JSON.stringify(raw)+';'+q('#chat-input')+'.dispatchEvent(new Event("input",{bubbles:true}))');
    await click('#btn-send');
    return start;
  };
  const finish = async (start, expected='turn_finished') => {
    const r=await until('panel turn',()=>bus.frames.slice(start).find(f=>['turn_cancelled','turn_finished','turn_failed'].includes(f.event_kind)),120000);
    assert.equal(r.event_kind,expected,r.payload.safe_message);
    await ui.poll('!'+q('#btn-send')+'.disabled');
    return bus.frames.slice(start).filter(f=>f.event_kind==='bubble_finalize' && f.payload.turn_id===r.payload.turn_id)
      .map(f=>f.payload.segment.display_text).join('');
  };
  await ui.poll(q('.tab-btn[data-tab="chat"]')+' && !!window.__TAURI__?.core');
  await tab('chat');
  if (mode !== 'inventory') {
    await exerciseImages({ui,dir,bus,until,mode,calls,images,value,q,click,text,tab,shot,submit,finish});
    return;
  }
  const inventory = async () => {
    await tab('wizard');
    await ui.poll(q('#group-tools')+' && !'+q('#cli-settings')+'.hasAttribute("aria-busy") && '+q('#cli-settings .tool-section-title'));
    await value(q('#group-tools')+'.open=true;'+q('#group-tools')+'.scrollIntoView({block:"start",behavior:"instant"})');
    await ui.poll(q('#cli-settings .tool-section-title')+'.getBoundingClientRect().height > 0');
  };
  const library = async () => {
    await tab('tools');
    await ui.poll('!'+q('#local-tools')+'.hasAttribute("aria-busy") && '+q('#tool-library .tool-secondary'));
  };
  const connectors = async () => {
    await tab('plugins');
    await ui.poll('!'+q('#plugin-list')+'.hasAttribute("aria-busy") && '+q('#plugin-candidates .tool-section-title'));
  };
  const rows = root => value('Array.from(document.querySelectorAll('+JSON.stringify(root+' [data-tool-kind]')+'),n=>[n.dataset.toolKind,n.dataset.toolId,n.innerText,n.getBoundingClientRect().height>0])');
  const tool = id => '#local-tools [data-tool-id="'+id+'"]';
  const row = id => '#cli-settings [data-tool-id="'+id+'"]';
  const initial = await task('list');
  assert(initial.worker_present);
  assert.equal(initial.items.length,5);
  assert(initial.items.every(item=>item.builtin && item.active));
  assert.equal(initial.drafts.length,0);
  assert.match(await finish(await submit('工具槽为什么还是空的')),/5 个本机工具.*0 个 CLI/);
  for(const [line,id] of [['能不能试试看连上claudecodecli','claude-code'],['有权限哦，先试试deepseekharnesscli','deepseek']]) {
    await finish(await submit(line));
    const state = await task('chat_tool_state');
    const p=state.proposal;
    assert.equal(p?.adapter,id);
    assert.equal(p.step,'setup');
    assert.equal(p.request_kind,'connection');
    assert.equal(p.can_execute,false);
    assert.deepEqual(state.access,{});
    assert.equal(state.connection,null);
    await ui.poll(q('#chat-tools-host')+'.innerText.includes("安装适配器模板")');
    await task('discard_chat_proposal',{token:p.token});
  }
  console.log('PASS actual chat both joined names -> visible setup, no grant or execution');
  await library();
  const blank=await rows('#local-tools');
  // Chromium may retain layout boxes in a closed <details> subtree. Verify
  // the actual disclosure and that all basic operations are inside it.
  assert(await value('[...document.querySelectorAll("#local-tools [data-tool-kind=builtin]")].every(n=>n.closest("details:not([open])") && !n.checkVisibility({contentVisibilityAuto:true}))'),
    'basic tools must be in a closed disclosure');
  assert.equal(blank.filter(r=>r[0]==='builtin').length,5);
  assert.equal(blank.filter(r=>r[0]==='skill'||r[0]==='installed').length,0);
  assert.match(await text('#local-tools'),/还没有保存的工具/);
  await shot('empty');
  await connectors();
  assert.deepEqual((await rows('#plugin-candidates')).map(r=>r[1]),initial.harness_templates.map(h=>h.id));
  assert.equal(initial.harness_templates.length,7);
  assert(!/gemini/i.test(await text('#plugin-candidates')));
  await inventory();
  assert.match(await text('#cli-settings'),/还没有安装 CLI/);
  assert.equal((await rows('#cli-settings')).length,0);
  await library();
  await click('#tool-library .tool-secondary summary');
  await click(tool('unique-lines')+' button');
  await ui.poll(q('#task-name')+'?.textContent.includes("逐行去重")');
  assert.equal((await task('list')).current,null);
  console.log('PASS fresh profile: 5 real builtins, no installed skill or CLI, 7 passive templates; preselect without running');
  const pkg=fs.readFileSync(new URL('../examples/skills/sorted-unique.json',import.meta.url),'utf8');
  const job=await task('start',{input:'b\na\na',source:{kind:'package',package:pkg,contract:'sorted_unique'},read_once:true,preview_once:true});
  const result=await until('real skill verification',async()=>{
    const r=await task('status',{job_id:job.job_id});
    return r.state==='running'?null:r;
  },45000);
  assert(result.verified && result.installable,result.message);
  assert.equal(result.output,'a\nb');
  await task('decide',{job_id:job.job_id,seal:result.seal,decision:'install',accepted:true});
  await library();
  await ui.poll(q(tool('sorted-unique'))+'?.innerText.includes("试一试")');
  await shot('learned');
  await connectors();
  const candidate='#plugin-candidates [data-tool-id="antigravity"]';
  const ant=row('antigravity');
  await value(q(candidate)+'.scrollIntoView({block:"center",behavior:"instant"})');
  await shot('candidates');
  await click(candidate+' button');
  await ui.poll(q(candidate+' details')+' !== null');
  assert.match(await text(candidate),/未验证登录|未发现入口/);
  assert.equal((await task('chat_tool_state')).connection,null);
  await click(candidate+' summary');
  await click(candidate+' details button');
  await ui.poll('!'+q('#plugin-list')+'.hasAttribute("aria-busy") && '+q('.plugin-row[data-plugin=antigravity]')+'?.innerText.includes("审核参数")');
  assert(!await value('!!'+q(candidate)));
  await inventory();
  await ui.poll(q(ant)+'?.innerText.includes("未启用")');
  assert.equal((await rows('#cli-settings')).filter(r=>r[1]==='antigravity').length,1);
  await click(ant+' .cli-actions button');
  await ui.poll('!'+q('#plugin-list')+'.hasAttribute("aria-busy") && '+q('.plugin-row[data-plugin=antigravity]')+'?.innerText.includes("审核参数")');
  await click('.plugin-row[data-plugin=antigravity] button');
  await click('.plugin-row[data-plugin=antigravity] .plugin-review button');
  await ui.poll('!'+q('#plugin-list')+'.hasAttribute("aria-busy") && '+q('.plugin-row[data-plugin=antigravity]')+'?.innerText.includes("已启用")');
  assert.match(await text('.plugin-row[data-plugin=antigravity] .connector-info'),/手动交接/);
  await inventory();
  await ui.poll(q(ant)+'?.innerText.includes("聊天可选")');
  const enabled = (await task('chat_tool_state')).access.antigravity;
  assert.equal(enabled.scope,'enabled');
  assert.equal(enabled.propose,true);
  assert.equal(enabled.consult.length,5);
  await value(q(ant)+'.scrollIntoView({block:"center",behavior:"instant"})');
  await shot('installed');
  await click(ant+' [role="switch"]');
  await ui.poll(q(ant)+'?.innerText.includes("聊天已关闭")');
  assert.deepEqual((await task('chat_tool_state')).access,{});
  assert.equal((await task('chat_tool_state')).connection,null);
  console.log('PASS isolated manual adapter: default chat availability, immediate opt-out, no CLI started');
  await value(q('#settings-search')+'.value="Antigravity";'+q('#settings-search')+'.dispatchEvent(new Event("input"))');
  assert(await value('!'+q('#group-tools')+'.hidden'));
  await value(q('#settings-search')+'.value="";'+q('#settings-search')+'.dispatchEvent(new Event("input"))');
  await library();
  await click(tool('sorted-unique')+' button');
  await ui.poll(q('#task-name')+'?.textContent.includes("去重后排序")');
  assert.equal((await task('list')).current,null);
  assert.equal(calls(),0);
  console.log('PASS verified installed workflow, preselection, Antigravity candidate -> installed disabled -> enabled -> chat off, chat calls 0');
  await inventory();
  await ui.command('Emulation.setDeviceMetricsOverride',{width:390,height:730,deviceScaleFactor:1,mobile:false});
  await value(q('#group-tools')+'.scrollIntoView({block:"start",behavior:"instant"})');
  assert(await value('document.documentElement.scrollWidth<=innerWidth && '+q('#cli-settings')+'.scrollWidth<='+q('#cli-settings')+'.clientWidth+1'));
  await shot('narrow');
  await ui.command('Emulation.clearDeviceMetricsOverride');
  // Simulate a read failure only inside this disposable page, never patch the host.
  await value(`import("./chat-tools.js").then(({createChatTools})=>createChatTools({
    callBackend:async()=>{ throw new Error("offline fixture") }
  }).loadCliSettings())`);
  assert.match(await text('#plugin-candidates'),/连接器读取失败/);
  assert.match(await text('#cli-settings'),/连接器读取失败/);
  assert.equal((await rows('#cli-settings')).length,0);
  assert.equal((await rows('#plugin-candidates')).length,0);
  console.log('PASS narrow layout, and simulated catalog outage has retry guidance, no invented candidates');
}

async function exerciseImages({ui,dir,bus,until,mode,calls,images,value,q,click,text,tab,shot,submit,finish}) {
  const real=mode==='vision-strata';
  const model='qwen4-35b-a3b-ud-iq4_xs';
  const saved=()=>JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  const row=n=>'#route-pool .route-entry:nth-child('+n+')';
  const vision=n=>row(n)+' input[data-uses="vision"]';
  const auth=n=>row(n)+' input[data-local-enabled],'+row(n)+' .route-auth-hint + .route-grant input';
  const chat='#chat-input';
  const verifyDraft=async prompt=>{
    await ui.poll('document.querySelectorAll(".attach-chip").length === 1 && !'+q('#btn-send')+'.disabled');
    assert.equal(await value(q(chat)+'.value'),prompt);
    assert.equal(await text('.attach-name'),'fixture.png');
    assert.equal(calls(),0);
    assert.equal(images(),0);
  };
  const settings=async()=>{
    await tab('wizard');
    await ui.poll(q('#group-models')+' && '+q(vision(2))+' && '+q('#cfg-feedback')+'.textContent.includes("已加载")');
    await value(q('#group-models')+'.open=true; '+q(row(2))+'.open=true');
  };
  const save=async authorized=>{
    await click('#btn-cfg-save');
    await until('persisted test permissions',async()=>{
      const status=await text('#cfg-feedback');
      assert(!/失败/.test(status),status);
      const entries=saved().model_router.models;
      return entries[1].uses.includes('vision') && entries[1].authorized===authorized && !status.includes('正在');
    });
    assert.equal(saved().vision.enabled,false);
    assert.equal(saved().vision.allow_cloud,false);
    assert.equal(saved().model_router.local_only,true);
    await tab('chat');
  };
  if (real) {
    const health=await (await fetch('http://127.0.0.1:8085/health',{redirect:'error',signal:AbortSignal.timeout(3000)})).json();
    assert(health.loaded && health.images && health.model===model,'expected loaded, image-capable local Strata Qwen4');
    assert.equal(saved().model_router.models[1].api_base,'http://127.0.0.1:8085/v1');
    console.log('PASS local Strata Qwen4 reports loaded=true and images=true');
  }
  // A known solid colour, generated entirely in this disposable WebView.
  const addImage=async()=>value(`(async()=>{
    const c=document.createElement("canvas");
    c.width=c.height=256;
    const ctx=c.getContext("2d");
    ctx.fillStyle="#001bff"; ctx.fillRect(0,0,256,256);
    const png=await new Promise(r=>c.toBlob(r,"image/png"));
    const d=new DataTransfer();
    d.items.add(new File([png],"fixture.png",{type:"image/png"}));
    const input=document.getElementById("chat-attach-input");
    input.files=d.files;input.dispatchEvent(new Event("change",{bubbles:true}));
  })()`);
  await addImage();
  await verifyDraft('');
  const prompt='这张图只有一种主色。请只回答颜色名称。';
  const first=await submit(prompt);
  await ui.poll(q('#composer-feedback')+'.textContent.includes("可用范围")');
  assert(!bus.frames.slice(first).some(f=>f.event_kind==='turn_started'));
  await verifyDraft(prompt);
  console.log('PASS no vision use: rejected before start with text and attachment intact');
  await settings();
  if (real) {
    const skill=row(2)+' input[data-uses="tools"]';
    const local=async(selector,check)=>{
      await click(selector);
      await ui.poll('!'+q(selector)+'.disabled');
      await until('immediate local switch',()=>check(saved().model_router.models[1]));
      assert(!await value('!!document.querySelector("dialog[open]")'));
      assert.equal(saved().vision.enabled,false);
      assert.equal(saved().vision.allow_cloud,false);
      assert.equal(saved().model_router.local_only,true);
    };
    assert.equal(await value(q(auth(2))+'.checked'),true);
    assert(!/我确认计费/.test(await text(row(2))));
    await local(vision(2),m=>m.uses.includes('vision') && m.authorized);
    await local(skill,m=>m.uses.includes('skill_generation') && m.authorized);
    await local(skill,m=>!m.uses.includes('skill_generation') && m.authorized);
    await local(auth(2),m=>!m.authorized);
    await tab('chat');
    await verifyDraft(prompt);
    await submit(null);
    await ui.poll(q('#composer-feedback')+'.textContent.includes("启用本机模型")');
    await verifyDraft(prompt);
    await settings();
    assert.equal(await value(q(auth(2))+'.checked'),false);
    assert.equal(await value(q(skill)+'.checked'),false);
    await local(auth(2),m=>m.authorized && m.uses.includes("vision") && !m.uses.includes("skill_generation"));
    await value(q(vision(2))+'.scrollIntoView({block:"center",behavior:"instant"})');
    await shot('vision-grant');
    await tab('chat');
    console.log('PASS local chat, vision and skill switches without secondary consent or Save, off and on, blocked draft retained');
  } else {
    await value(q(row(1))+'.open=true');
    for (const i of [1,2]) {
      assert(await value(q(auth(i))+'.checked'));
      await click(row(i)+' input[data-request-use="vision"]');
      assert(!await value(q(auth(i))+'.checked'));
      assert(await value('!'+q(row(i)+' .route-auth-hint')+'.hidden'));
      if (i===1) await click(auth(i));
    }
    await value(q(row(1))+'.open=false;'+q(auth(2))+'.scrollIntoView({block:"center",behavior:"instant"})');
    await shot('vision-grant');
    await save(false);
    assert.equal(saved().model_router.models[0].authorized,true);
    await verifyDraft(prompt);
    for (const msg of [null,'']) {
      await finish(await submit(msg),'turn_failed');
      await ui.poll(q('#composer-feedback')+'.textContent.includes("附件已保留")');
      const reason=await text('#composer-feedback');
      for (const phrase of ['未加载','未允许按需加载','第 2 项','未授权','重新勾选','保存设置','无需开启屏幕识图']) assert(reason.includes(phrase),reason);
      await verifyDraft(msg===null?prompt:'');
      if (msg===null) await shot('vision-blocked');
    }
    console.log('PASS actual settings revoke + save, cold Ollama fixture and missing authorization, both text+image and image-only restored');
    await settings();
    assert(!await value(q(auth(2))+'.checked'));
    assert(await value(q(vision(2))+'.checked'));
    await click(auth(2));
    await save(true);
    await verifyDraft('');
  }

  const response=await finish(await submit(prompt));
  await ui.poll('!document.querySelector(".attach-chip")');
  if (real) {
    assert.equal(calls(),0);
    assert.match(response,/蓝|藍|blue/i);
    console.log('PASS Strata Qwen4 identified the solid blue PNG in the actual client. Screen capture disabled.');
  } else {
    assert.equal(calls(),1);
    assert.equal(images(),1);
    console.log('PASS mock local Ollama request after explicit grant: one image, one call');
  }
  const thumbs='#timeline-list .msg--user canvas.msg-thumbnail';
  const thumbCount=n=>ui.poll('document.querySelectorAll("'+thumbs+'").length==='+n);
  await thumbCount(1);
  assert(await value(q(thumbs)+'.closest(".msg-bubble").textContent.includes('+JSON.stringify(prompt)+')'));
  assert.equal(await value(q(thumbs)+'.getContext("2d").getImageData(24,24,1,1).data[2]'),255);
  await addImage();
  await ui.poll('document.querySelectorAll(".attach-chip").length===1');
  await finish(await submit(''));
  await thumbCount(2);
  const last='Array.from(document.querySelectorAll("'+thumbs+'")).at(-1)';
  assert.equal(await value(last+'.closest(".msg-bubble").textContent.trim()'),'');
  assert(!await value(q('#timeline-list')+'.innerHTML.includes("base64,")'));
  assert(!await value('!!document.querySelector(".attach-chip, dialog[open]")'));
  await value(last+'.scrollIntoView({block:"center",behavior:"instant"})');
  await shot('vision-result');
  if(!real) {assert.equal(calls(),2);assert.equal(images(),2);}
  await click('#btn-refresh-timeline');
  await ui.poll(q('#timeline-list .msg-time')+'?.textContent.startsWith("turn-")');
  await thumbCount(2);
  const history=await value('window.__TAURI__.core.invoke("get_timeline",{limit:20}).then(x=>x.payload.turns.map(t=>t.file_attachments))');
  assert(history.flat().length>=2 && history.flat().every(a=>Object.keys(a).sort().join(',')==='file_name,sha256'));
  await click('#btn-clear-log');
  await thumbCount(0);
  await click('#btn-refresh-timeline');
  await ui.poll(q('#timeline-list')+'.textContent.includes("未保存原图")');
  await thumbCount(0);
  assert(!await value(q('#timeline-list')+'.textContent.includes("请查看我附带的文件或图片。")'));
  await shot('vision-history');
  console.log('PASS captioned + image-only blue thumbnail, refresh, metadata-only history, no raw image in DOM or timeline');
}
