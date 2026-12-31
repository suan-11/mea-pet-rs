// Only the disposable test desktop may use these simulated native peers.
// cargo build --offline --locked -p meapet-agent --example chat_handoff_fixture
// --project-task=chat-defaults is fully offline. chat-receipts explicitly adds
// an already loaded Strata model. Only fixed recipes reach that local model.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {setTimeout as wait} from 'node:timers/promises';

export function stagePeers(dir) {
  const root = path.join(dir, 'peers');
  const exe = new URL('../target/debug/examples/chat_handoff_fixture.exe', import.meta.url);
  const copy = (name,script=false) => {
    const file=path.join(root,name);
    fs.mkdirSync(path.dirname(file),{recursive:true});
    if (script) fs.writeFileSync(file,'// test entry only');
    else fs.copyFileSync(exe,file);
  };
  copy('Programs/nodejs/node_modules/@anthropic-ai/claude-code/bin/claude.exe');
  copy('Programs/DeepSeek Harness/resources/runtime/primary-runtime/dependencies/node/bin/node.exe');
  copy('Programs/DeepSeek Harness/resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js',true);
  // First-choice install root only. Verify the exact reviewed path again
  // before clicking allow. WebView2 needs the normal Windows profile paths.
  return {LOCALAPPDATA:root};
}

export async function exerciseChatDefaults({ui,dir,bus,until,round,receipts,local,calls}) {
  const ev=s=>ui.evaluate(s);
  const q=sel=>'document.querySelector('+JSON.stringify(sel)+')';
  const click=sel=>ev(q(sel)+'.click()');
  const tab=name=>click('.tab-btn[data-tab="'+name+'"]');
  const cards='#chat-tools-host';
  const card=kind=>cards+' [data-kind="'+kind+'"]';
  const prompt='#ct-handoff-consent';
  const shot=async name=>{
    await wait(200);
    const image=await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(dir,name+'.png'),Buffer.from(image.data,'base64'));
  };
  const button=(sel,label)=>'Array.from(document.querySelectorAll('+JSON.stringify(sel+' button')+')).find(b=>b.offsetHeight&&!b.disabled&&b.innerText.includes('+JSON.stringify(label)+'))';
  const press=async (sel,label)=>{
    await until('button '+label,()=>ev('!!'+button(sel,label)));
    await ev(button(sel,label)+'.click()');
  };
  const invoke=async (cmd,args)=>{
    const r=await ev('window.__TAURI__.core.invoke('+JSON.stringify(cmd)+','+JSON.stringify(args)+').catch(e=>({ok:false,detail:String(e)}))');
    assert.equal(r.ok,true,r.detail);
    return r.payload;
  };
  const task=(action,fields={})=>invoke('skill_task',{request:{action,...fields}});
  const manage=(action,pluginId,pkg='')=>invoke('manage_plugin',{action,pluginId,package:pkg});
  const state=()=>task('chat_tool_state');
  const send=async text=>{
    const start=bus.frames.length;
    await ev(q('#chat-input')+'.value='+JSON.stringify(text)+';'+q('#chat-form')+'.requestSubmit()');
    const t=await until('tool conversation',()=>bus.frames.slice(start).find(f=>['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)));
    assert.equal(t.event_kind,'turn_finished',t.payload.safe_message);
    await ui.poll('!'+q('#btn-send')+'.disabled');
    assert(!JSON.stringify(bus.frames.slice(start)).includes('meapet-regression-fixture'));
    return bus.frames.slice(start).filter(f=>f.event_kind==='bubble_finalize').map(f=>f.payload.segment.display_text).join('');
  };
  const toggle=id=>'#cli-settings [data-tool-id="'+id+'"] input[role=switch]';
  const settings=async ()=>{
    await tab('wizard');
    await ui.poll(q('#group-tools')+' && !'+q('#cli-settings')+'.hasAttribute("aria-busy") && '+q(toggle('deepseek')));
    await ev(q('#group-tools')+'.open=true;'+q(toggle('deepseek'))+'.scrollIntoView({block:"center",behavior:"instant"})');
  };
  const set=async (id,on)=>{
    assert.equal(await ev(q(toggle(id))+'.checked'),!on);
    await click(toggle(id));
    await until('chat switch saved',async()=>!!(await state()).access[id]===on);
    await ui.poll('!'+q(toggle(id))+'.disabled && '+q(toggle(id))+'.checked==='+on);
  };
  const line='用 CLI 帮我根据 Git 变更生成模块回归清单';
  const input='crates/meapet-regression-fixture/src/lib.rs\napps/meapet-panel/ui/index.html\ncrates/meapet-regression-fixture/src/helper.rs';
  const fixture=()=>JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8')).model_router.models.at(-1);
  const fold=async (kind,closed)=>{
    const selector=card(kind)+' .ct-fold';
    await click(selector);
    assert.equal(await ev(q(selector)+'.getAttribute("aria-expanded")'),String(!closed));
  };
  const noDialog=async()=>assert(!await ev('!!'+q(prompt+'[open]')));
  const closeCard=async kind=>{
    const selector=card(kind)+' .ct-close';
    assert(await ev(q(selector)+'?.offsetWidth>=20'));
    await click(selector);
    assert(!await ev('!!'+q(card(kind))));
    await noDialog();
  };
  const restore=async()=>{
    assert.equal(await ev('document.querySelectorAll(".ct-restore").length'),1);
    await click(cards+' .ct-restore');
    await noDialog();
  };
  const answer=id=>'#timeline-list [data-skill-answer="'+id+'"]';
  const expectResult=async(id,expected)=>{
    const row=answer(id);
    await ui.poll(q(row)+'?.innerText.includes('+JSON.stringify(expected)+')');
    assert.equal(await ev('document.querySelectorAll('+JSON.stringify(row)+').length'),1);
    return row;
  };
  const checkPeer=c=>{
    assert(c?.installation?.program?.path.startsWith(path.join(dir,'peers')+path.sep),'must use disposable test peer');
  };
  const ready=async()=>{
    await until('consent ready',async()=>{
      const reason=await ev(q(prompt+' [role=status]')+'?.innerText || ""');
      if (await ev(q(prompt+' button')+'?.disabled === false')) return true;
      if (await ev(q(prompt+' button:nth-child(2)')+'?.hidden===false')) throw Error(reason);
      return false;
    },30000);
  };

  await ui.poll(q('#route-open')+'?.textContent.includes("免费")');
  await tab('chat');
  if(local) {
    const m=fixture();
    const setPurpose=enabled=>invoke('model_route',{request:{action:'local_switch',model_id:m.id,
      model:m.model,protocol:m.protocol,api_base:m.api_base,usage:'skill_generation',enabled}});
    const text='帮我用本机模型生成整数翻倍技能\n170041';
    await send(text);
    const p=(await state()).proposal;
    assert.equal(p.kind,'generate');
    const preview=await task('preview_chat_proposal',{token:p.token,input:'170041'});
    await setPurpose(false);
    await assert.rejects(task('confirm_author',{seal:preview.seal,approved:true,input:'170041'}),/已关闭/);
    assert.equal((await state()).skill_job,null);
    assert.equal((await state()).pending_review.review_id,preview.review_id);
    await task('drop_author',{seal:preview.seal});
    await setPurpose(true);
    console.log('PASS switching off skill generation blocks a previously reviewed local task before any execution');
    await send(text);
    await press(card('proposal'),'本机生成并测试');
    await noDialog();
    const j=await until('single-click local job',async()=>(await state()).skill_job);
    assert.equal(j.kind,'generate');
    const r=await until('local result',async()=>{
      const out=await task('status',{job_id:j.job_id});
      return out.state==='running'?null:out;
    },155000);
    assert.equal(r.verified,true,r.message||r.report?.error);
    assert.equal(r.output,340082);
    assert.equal(r.generator,m.model);
    assert([1,2].includes(r.generation_calls));
    const bubble=await expectResult(j.job_id,'340082');
    await noDialog();
    await ev(q(bubble)+'.scrollIntoView({block:"center",behavior:"instant"})');
    await shot('local-generation');
    await press(card('skill'),'仅用一次');
    await until('decision complete',async()=>!(await state()).skill_job);
    await expectResult(j.job_id,'340082');
    assert.equal((await task('list')).items.length,5);
    assert.equal(calls(),0);
    assert.equal((await state()).connection,null);
    console.log('PASS one click in actual Tauri -> local Strata, no CLI or prompt, checks',r.report.passed,'generation calls',r.generation_calls,'answer retained');
    return;
  }
  if (round===2) {
    assert.deepEqual(Object.keys((await state()).access),['deepseek']);
    assert.match(await send('用 Claude Code 帮我生成整数翻倍技能\n17'),/聊天开关已关闭/);
    assert.equal((await state()).proposal,null);
    await settings();
    await set('claude-code',true);
    await set('deepseek',false);
    await tab('chat');

    // No product name, command, header or line break. A project question
    // requires filesystem access, but pasted code can be reviewed as text.
    const project=await send('能帮我看看 MeaPet 项目里聊天记录是怎么保存的吗？');
    assert.match(project,/无法读取本机项目/);
    assert(!/\/cli\b|JSON/.test(project));
    assert.equal((await state()).proposal,null);
    await noDialog();
    const code='fn check() { let tag = "meapet-regression-fixture"; let _ = [1][2]; }';
    await send('帮我看看这段代码哪里可能出错：'+code);
    const review=await state();
    assert.equal(review.proposal?.kind,'consult');
    assert.equal(review.proposal.purpose,'review');
    assert.equal(review.proposal.adapter,'claude-code');
    assert.equal(review.proposal.external_submitted,false);
    for(const field of ['connection','consultation','pending_review','skill_job']) assert.equal(review[field],null);
    await ui.poll(q(card('proposal')+' textarea')+'?.value==='+JSON.stringify(code));
    await noDialog();
    assert.equal(calls(),0);
    assert(!JSON.stringify(await invoke('get_timeline',{limit:20})).includes('meapet-regression-fixture'));
    await shot('natural-review');
    await task('discard_chat_proposal',{token:review.proposal.token});
    assert.equal((await state()).proposal,null);
    console.log('PASS natural project boundary and inline review: sole applicable Claude Code proposed, no external delivery, no raw material in timeline');

    await send(line+'\n'+input);
    const s=await state();
    assert.equal(s.proposal.kind,'skill');
    assert.equal(s.proposal.adapter,'claude-code');
    assert.equal(s.connection,null);
    await ui.poll(q(card('proposal'))+'?.innerText.includes("缺少可用的本机模型")');
    assert.equal(await ev(q(card('proposal')+' textarea')+'.value'),input);
    await noDialog();
    assert.equal(calls(),0);
    console.log('PASS actual restart: opt-out kept, no silent substitution, re-enable immediately, single tool selected, missing model explanation and material kept');
    return;
  }
  assert.match(await send(line+'\n'+input),/还没有接入/);
  for(const [id,file] of [['deepseek','deepseek'],['claude-code','claude'],['antigravity','antigravity']]){
    const bytes=fs.readFileSync(new URL('../cli-adapters/'+file+'.json',import.meta.url));
    const sha=createHash('sha256').update(bytes).digest('hex');
    await manage('install_cli_template',id,sha);
    if(id!=='antigravity')await manage('approve_cli',id,sha);
  }
  const initial=await state();
  assert.deepEqual(Object.keys(initial.access),['claude-code','deepseek']);
  for (const tool of Object.values(initial.access)){
    assert.equal(tool.scope,'enabled');
    assert.equal(tool.propose,true);
    assert.equal(tool.consult.length,5);
  }
  assert.deepEqual(initial.automatic,[]);
  assert.equal(initial.connection,null);
  assert.match(await send('用 Antigravity 帮我翻倍\n5'),/未启用/);
  await settings();
  assert.equal(await ev('document.querySelectorAll("#cli-settings [role=switch]").length'),2);
  assert(!/授权聊天访问|更新授权|单次授权|会话授权/.test(await ev(q('#cli-settings')+'.innerText')));
  await noDialog();
  await shot('switches');
  await tab('chat');
  console.log('PASS approved connectors default on, five consult purposes + skill, disabled connector remains disabled, no setup popup');

  if(!receipts){
    // An explicit isolated version check allows verifying simultaneous cards.
    await send('试试看连上claudecodecli');
    await press(card('proposal'),'核对本机程序');
    const pending=await until('fixture program checked',async()=>{
      const c=(await state()).connection;
      return c?.state==='confirm_cli_connection'?c:null;
    });
    checkPeer(pending);
    await noDialog();
    await press(card('connection'),'确认临时连接检查');
    await ui.poll(q(card('connection'))+'?.innerText.includes("0.0.42")');
    await fold('connection',true);
  }
  const reply=await send(line+'\n'+input);
  assert.match(reply,/Claude Code.*DeepSeek Harness/);
  const choice=await state();
  assert.equal(choice.proposal.kind,'choose');
  await ui.poll(q(card('proposal')+' [data-tool-id="claude-code"]')+'!=null');
  await noDialog();
  await shot('choices');
  await press(card('proposal'),'Claude Code');
  if(!receipts){
    await ui.poll(q(card('proposal')+' textarea')+'?.value==='+JSON.stringify(input));
    const proposal=(await state()).proposal;
    assert.equal(proposal.adapter,'claude-code');
    assert.equal(proposal.turn_id,choice.proposal.turn_id);
    assert.equal(await ev(q(card('connection')+' .ct-fold')+'.innerText'),'展开');
    const material=card('proposal')+' textarea';
    await ev(q(material)+'.value+="\\nTEST_PRIVATE";'+q(material)+'.dispatchEvent(new Event("input"))');
    await fold('proposal',true);
    await click(cards+' .ct-shelf-toggle');
    await settings();
    await tab('chat');
    await wait(1000);
    assert.equal(await ev(q(card('proposal'))+'.hidden'),true);
    await click(cards+' .ct-shelf-toggle');
    for(const kind of ['proposal','connection']) {
      assert.equal(await ev(q(card(kind)+' .ct-fold')+'.innerText'),'展开');
      await fold(kind,false);
    }
    assert.equal(await ev(q(material)+'.value'),input+'\nTEST_PRIVATE');
    await closeCard('proposal'); await closeCard('connection');
    await settings(); await tab('chat'); await wait(1000);
    assert(!await ev('!!'+q(cards+' .ct-card')));
    await shot('hidden');
    await restore();
    assert.equal(await ev(q(material)+'.value'),input+'\nTEST_PRIVATE');
    assert.equal((await state()).proposal.token,proposal.token);
    await click(card('proposal')+' details.ct-manual summary');
    await press(card('proposal'),'预览手动请求');
    const backup=card('review')+' details.ct-manual';
    await ui.poll(q(backup)+'!=null');
    await click(backup+' summary');
    const box=backup+' textarea';
    await ev(q(box)+'.value="TEST_PRIVATE";'+q(box)+'.dispatchEvent(new Event("input"))');
    const lock=(await state()).pending_review;
    await fold('review',true);
    await settings(); await tab('chat'); await wait(1000);
    await fold('review',false);
    assert.equal(await ev(q(box)+'.value'),'TEST_PRIVATE');
    assert(await ev(q(backup)+'.open'));
    await closeCard('review'); await settings(); await tab('chat');
    await wait(900);
    assert(!await ev('!!'+q(card('review'))));
    await restore();
    assert.equal(await ev(q(box)+'.value'),'TEST_PRIVATE');
    assert(await ev(q(backup)+'.open'));
    assert.equal((await state()).pending_review.review_id,lock.review_id);
    assert.equal((await state()).skill_job,null);
    await press(card('review'),'拒绝');
    await until('release',async()=>!(await state()).pending_review);
    console.log('PASS fold and close connection, proposal and review; one restore button; tabs, polling, locked input and receipt preserved, no consent or cancellation');
    await settings();
    await set('claude-code',false);
    await set('deepseek',false);
    await tab('chat');
    assert.match(await send(line+'\n'+input),/已全部关闭/);
    await settings();
    await set('deepseek',true);
    assert.equal(calls(),0);
    return;
  }

  const original=fixture();
  assert(original.authorized && original.uses.includes('chat') && original.uses.includes('vision'));
  const pool=await invoke("model_route",{request:{action:"status"}});
  assert(pool.handoff_models.some(m=>m.id===original.id));
  assert(!pool.handoff_once_models);
  for(const [id,name,transport] of [['claude-code','Claude Code','claude_print'],['deepseek','DeepSeek Harness','acp']]){
    let checked;
    if(id==='deepseek') {
      // The second case starts with an already checked, matching session.
      const sha256=(await state()).access[id].sha256;
      await task('preview_cli_connection',{id,sha256});
      const preflight=await until('passive fixture review',async()=>{
        const c=(await state()).connection;
        return c?.state==='confirm_cli_connection'?c:null;
      });
      checkPeer(preflight);
      await task('confirm_cli_connection',{job_id:preflight.job_id,seal:preflight.seal,approved:true});
      checked=await until('existing connection',async()=>{
        const c=(await state()).connection;
        return c?.state==='session_ready'?c:null;
      });
      await send('用 dsh CLI 按 Git 变更生成模块回归清单\n'+input);
      await press(card('proposal'),'交给 '+name);
    }
    await ready();
    assert(!/本次许可|尚未授权|授权技能生成/.test(await ev(q(prompt)+'.innerText')));
    await shot(id+'-consent');
    let s=await state();
    if (checked) assert.equal(s.connection.job_id,checked.job_id);
    else checkPeer(s.connection);
    assert.equal(s.pending_review.kind,'author');
    if(id==='claude-code') assert.equal(s.pending_review.turn_id,choice.proposal.turn_id);
    assert.equal(s.skill_job,null);
    assert.match(await ev(q(prompt)+'.innerText'),/只发送固定规则[\s\S]*费用未知[\s\S]*允许这次/);
    assert.match(await ev(q(prompt)+'.innerText'),/费用未知/);
    if (id==='claude-code'){
      const review=s.pending_review.review_id;
      await press(prompt,'取消');
      await ui.poll('!'+q(prompt));
      await until('preflight cancelled',async()=>(await state()).connection?.state==='cancelled');
      await wait(350);
      assert.equal((await state()).pending_review.review_id,review);
      assert.equal((await state()).skill_job,null);
      assert.equal(await ev(q(card('review')+' .ct-locked-material')+'.innerText'),input);
      await press(card('review'),'交给 '+name);
      await ready();
      checkPeer((await state()).connection);
      console.log('PASS decline retains locked material and pending review without starting vendor or model');
    }
    const before=bus.frames.length;
    await press(prompt,'允许这次');
    await ui.poll('!'+q(prompt));
    const job=await until('one handoff job',async()=>{
      const reason=await ev(q(card('review')+' .tool-error')+'?.innerText');
      if(reason)throw Error(reason);
      return (await state()).skill_job;
    },25000);
    assert.equal(job.kind,'cli_handoff');
    await ui.poll(q(card('skill')+' .ct-fold')+'!=null');
    await fold('skill',true);
    await closeCard('skill');
    await wait(1100);
    const out=await until('receipt and independent validation',async()=>{
      const r=await task('status',{job_id:job.job_id});
      return r.state==='running'?null:r;
    },155000);
    assert.equal(out.transport,transport);
    assert.equal(out.local_requests,1);
    assert.equal(out.input_sent,false);
    assert.equal(out.vendor_billing,'unknown');
    assert.equal(out.generation_calls,1);
    assert.equal(out.state,'review',out.message || out.report?.error);
    assert.equal(out.verified,true);
    assert.equal(out.report.failed,0);
    assert.equal(out.report.skipped,0);
    assert.match(out.output,/meapet-regression-fixture · 2 个文件/);
    const row=await expectResult(job.job_id,out.output);
    assert(!await ev('!!'+q(card('skill'))));
    await restore();
    assert.equal(await ev(q(card('skill')+' .ct-fold')+'.innerText'),'展开');
    await fold('skill',false);
    await noDialog();
    assert(!(await ev(q(card('skill'))+'.innerText')).includes(out.output));
    assert.equal((await state()).skill_job.job_id,job.job_id);
    assert.deepEqual(fixture(),original);
    assert(!JSON.stringify(bus.frames.slice(before)).includes('meapet-regression-fixture'));
    await ev(q(row)+'.scrollIntoView({block:"center",behavior:"instant"})');
    await shot(id+'-result');
    const install=id==='deepseek';
    assert.equal((await task('list')).items.length,5);
    await press(card('skill'),install?'确认安装':'仅用一次');
    await until('test decision',async()=>!(await state()).skill_job);
    assert.equal((await task('list')).items.length,install?6:5);
    await click('#btn-refresh-timeline');
    await ui.poll(q('#timeline-list .msg-time')+'?.textContent.startsWith("turn-")');
    await expectResult(job.job_id,out.output);
    const snapshot=await invoke('get_timeline',{limit:20});
    assert(!JSON.stringify(snapshot).includes('meapet-regression-fixture'));
    console.log('PASS',id,transport,'fixture + local Strata Qwen4, automatic receipt and',out.report.passed,'checks; answer survives close,',install?'confirmed install':'use once','and refresh');
  }
  // Keep both eligible external adapters enabled. The newly learned local
  // workflow must win even without a product name or a fixed instruction line.
  for (const [body,expected] of [[input,'meapet-regression-fixture · 2 个文件'],['README.md\nnotes.txt','没有匹配的模块']]) {
    const before=calls();
    await send((body===input?'帮我把这些变更整理成一份模块回归清单：':'按 Git 变更路径生成模块回归清单\n')+body);
    const reuse=await state();
    assert.deepEqual(Object.keys(reuse.access).sort(),['claude-code','deepseek']);
    assert.equal(reuse.proposal?.kind,'reuse');
    assert.equal(reuse.proposal.mode,'local');
    assert.equal(reuse.proposal.input_bound,true);
    assert.equal(reuse.proposal.skill.builtin,false);
    assert.equal(reuse.proposal.skill.model_calls,0);
    assert.equal(reuse.proposal.route.network,false);
    assert.equal(reuse.proposal.adapter,undefined);
    await ui.poll(q(card('proposal')+' textarea')+'?.value==='+JSON.stringify(body));
    await noDialog();
    await press(card('proposal'),'本机运行并显示结果');
    const j=await until('local result',async()=>(await state()).skill_job);
    assert.equal(j.kind,'reuse');
    await expectResult(j.job_id,expected);
    const verified=await task('status',{job_id:j.job_id});
    assert.equal(verified.verified,true);
    assert.equal(verified.skill.sha256,reuse.proposal.skill.effective_sha256);
    assert.equal(calls(),before);
    await noDialog();
    await press(card('skill'),'仅用一次');
    await until('local delivery',async()=>!(await state()).skill_job);
    await click('#btn-refresh-timeline');
    await wait(500);
    await expectResult(j.job_id,expected);
    assert(!JSON.stringify(await invoke('get_timeline',{limit:20})).includes('meapet-regression-fixture'));
    if(body===input) await shot('local-reuse');
    else await shot('empty-result');
  }
  console.log('PASS natural inline request reused the installed module workflow ahead of both tools, verified digest and answer, no model or external call, no material in timeline');

  assert.equal(calls(),0);
  assert.deepEqual((await state()).automatic,[]);
  console.log('PASS no extra selection model, raw user material not forwarded, no repeated prompt or automatic installation');
}
