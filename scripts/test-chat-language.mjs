// Real panel and IPC, disposable chat profile. The audit prompt is data only.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import {createHash} from 'node:crypto';
import {setTimeout as wait} from 'node:timers/promises';

export async function exerciseLanguage({ui,dir,bus,until,round,mode,calls}){
  assert.equal(path.dirname(dir),fs.realpathSync(os.tmpdir()));
  assert(path.basename(dir).startsWith('mea-actions-'));
  const cfg=()=>JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  assert.equal(cfg().llm.direct.model,"loopback");
  const ev=s=>ui.evaluate(s);
  const q=s=>'document.querySelector('+JSON.stringify(s)+')';
  const click=sel=>ev(q(sel)+'.click()');
  const invoke=async(name,args={})=>{
    const r=await ev('window.__TAURI__.core.invoke('+JSON.stringify(name)+','+JSON.stringify(args)+')');
    assert(r.ok,r.detail);return r.payload;
  };
  const task=(action,fields={})=>invoke('skill_task',{request:{action,...fields}});
  const state=()=>task('chat_tool_state');
  const shot=async name=>{
    await wait(250);
    const image=await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(dir,name+'.png'),Buffer.from(image.data,'base64'));
  };
  await ui.poll(q('#route-open')+'?.textContent.includes("免费")');
  if(mode==='onebot-idle'){
    const idle=async()=>{
      const ob=cfg().onebot;
      assert.equal(ob.enabled,true);
      assert(['forward_ws','reverse_ws','http_api','http_post','hub'].every(k=>!ob[k].enabled));
      assert.equal((await bus.request('run_doctor')).payload.onebot.state,'idle');
    };
    if(round===2){
      await idle();
      console.log('PASS restart retained OneBot enabled and all five transports off with idle status');
      return;
    }
    await click('.tab-btn[data-tab=wizard]');
    await ui.poll(q('#cfg-feedback')+'.textContent.includes("已加载")');
    assert(!await ev(q('#cfg-onebot-enabled')+'.checked'));
    await click('#cfg-onebot-enabled');
    await click('#btn-cfg-save');
    await until('enabled idle save',async()=>{
      const s=await ev(q('#cfg-feedback')+'.textContent');
      if(/错误|失败|未启用任何通信方式/.test(s))throw Error(s);
      return s.includes('已保存');
    });
    await idle();
    console.log('PASS real panel saved OneBot master switch without enabling a channel or reporting a connection');
    return;
  }
  const send=async text=>{
    await ui.poll('!'+q('#btn-send')+'.disabled');
    const mark=bus.frames.length;
    await ev(q('#chat-input')+'.value='+JSON.stringify(text)+';'+q('#chat-form')+'.requestSubmit()');
    const t=await until('conversation finished',()=>bus.frames.slice(mark).find(f=>['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)));
    assert.equal(t.event_kind,'turn_finished',t.payload.safe_message);
    await ui.poll('!'+q('#btn-send')+'.disabled');
    return bus.frames.slice(mark).filter(f=>f.event_kind==='bubble_finalize').map(f=>f.payload.segment.display_text).join('');
  };
  const noTask=async()=>{
    const s=await state();
    for(const k of ['proposal','connection','skill_job','pending_review','consultation'])assert(s[k]==null,k);
    assert.equal(await ev('!!document.querySelector("dialog[open]")'),false);
  };
  const setup=async(id,file)=>{
    const bytes=fs.readFileSync(new URL('../cli-adapters/'+file+'.json',import.meta.url));
    const pkg=createHash('sha256').update(bytes).digest('hex');
    for(const action of ['install_cli_template','approve_cli'])await invoke('manage_plugin',{action,pluginId:id,package:pkg});
    return pkg;
  };
  const discard=async()=>task('discard_chat_proposal',{token:(await state()).proposal.token});
  await click('.tab-btn[data-tab=chat]');
  const empty=await send('你现在能用哪些工具？');
  assert(empty.includes('0 个 CLI') && empty.includes('5 个本机工具'),empty);
  const before=calls();
  await send('帮我看看这段代码哪里可能出错：fn demo() { let _ = [1][4]; }');
  assert.equal(calls(),before+1,'no suitable connector, one ordinary mock chat request');
  await noTask();
  const sha=await setup('claude-code','claude');
  const configured=await state();
  assert.deepEqual(Object.keys(configured.access),['claude-code']);
  const audit=fs.readFileSync(new URL('../crates/meapet-addons/tests/fixtures/project-audit.txt',import.meta.url),'utf8').trim().replaceAll('\r\n','\n');
  const count=calls();
  const answer=await send(audit);
  assert.match(answer,/Claude Code.*无法读取.*未发送/);
  assert(!answer.includes('/cli') && !answer.includes('JSON'));
  await noTask();
  await ui.poll('!'+q('#draft-recovery-bar')+'.hidden');
  await shot('audit-boundary');
  await click('#btn-recover-draft');
  assert.equal(await ev(q('#chat-input')+'.value'),audit);
  assert.equal(calls(),count);
  console.log('PASS full audit prompt reproduced with Claude-only registry: accurate access boundary and exact draft recovery, no proposal/model/CLI');
  const inventory=await send('你现在能用哪些工具');
  assert(inventory.includes('Claude Code'),inventory);
  for(const q of ['让 Claude Code 帮我看看 MeaPet 项目里的聊天记录怎么保存的','我想让克劳德代码看看这个项目','能帮我看看 MeaPet 项目里聊天记录是怎么保存的吗']){
    const a=await send(q);
    assert(a.includes('无法读取本机项目'),a);
    await noTask();
  }
  const body='fn sample() { /* do not call Codex or DeepSeek */ let _ = [1][7]; }';
  const inline='帮我看看这段代码哪里可能出错：'+body;
  await send(inline);
  const p=(await state()).proposal;
  assert.equal(p?.kind,'consult');
  assert.equal(p.adapter,'claude-code');
  assert.equal(p.purpose,'review');
  const field=q('#chat-tools-host [data-kind="proposal"] textarea');
  await ui.poll(field+'?.value==='+JSON.stringify(body));
  await shot('automatic-review');
  await discard();
  assert.equal(calls(),count);
  await send('帮我找个能检查这段代码的工具');
  assert.equal((await state()).proposal?.adapter,'claude-code');
  await discard();
  await setup('deepseek','deepseek');
  await send('请用 DeepSeek Harness 检查 Claude Code 的 Rust 代码：'+body);
  assert.equal((await state()).proposal?.adapter,'deepseek');
  await discard();
  await send(inline);
  const pick=(await state()).proposal;
  assert.equal(pick.kind,'choose');
  await ui.poll(q('#chat-tools-host [data-tool-id="claude-code"]')+'?.offsetWidth>0');
  await click('#chat-tools-host [data-tool-id="claude-code"]');
  await ui.poll(field+'?.value==='+JSON.stringify(body));
  await discard();
  await task('set_chat_tool_enabled',{id:'claude-code',sha256:sha,enabled:false});
  assert.match(await send('用 Claude Code 检查这段代码：'+body),/已关闭/);
  await noTask();
  assert.equal(calls(),count);
  const hist=JSON.stringify(await invoke('get_timeline',{limit:30}));
  assert(!hist.includes('do not call')&&!hist.includes('禁止编造运行结果'));
  console.log('PASS implicit code review falls back to mock chat with no connector, selects the sole enabled one, preserves inline material across selection, never substitutes a disabled one');
  for(const q of ['别找外援，你自己解释','今天过得怎么样','Claude Code 是什么？','请不要调用 DeepSeek','这个路径里的文件告诉了你什么 src/cli/demo.rs']){
    const n=calls(); await send(q); await noTask(); assert.equal(calls(),n+1,q);
  }
  console.log('PASS small talk, product discussion, explicit refusal, path and correction stay in ordinary chat');
}
