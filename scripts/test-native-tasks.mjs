// Run via test-native-panel.mjs --tasks on its disposable desktop only.
// Real Win32 controls, IPC, SkillHost and worker. Only ordinary conversation
// reaches the toolkit's loopback fixture. The CLI is a template, never a binary.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const id='git-module-checklist';
const input='input_'+id, skill='skill_'+id;
const title='Git 模块回归清单';
const fixture=new URL('../examples/skills/git-module-checklist.json',import.meta.url);
const audit=new URL('../crates/meapet-addons/tests/fixtures/project-audit.txt',import.meta.url);

export function setupNativeTasks({dir,cfg,childEnv}) {
  const lab=fs.realpathSync.native(path.resolve(import.meta.dirname,'../../.dev'));
  assert.equal(path.relative(lab,path.dirname(fs.realpathSync.native(dir))),'');
  assert.match(path.basename(dir),/^mea-native-[\da-z]{6}$/i);
  assert.equal(childEnv.HOME,dir);
  assert.equal(childEnv.TEMP,dir);
  assert.equal(cfg.llm.direct.model,'loopback');
  assert.match(cfg.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert(cfg.model_router.local_only && cfg.model_router.free_mode);
  assert.equal(JSON.parse(fs.readFileSync(fixture,'utf8')).id,id);
  fs.copyFileSync(fixture,path.join(dir,'synthetic-skill.json'),fs.constants.COPYFILE_EXCL);
}

export async function exerciseNativeTasks({probe,view,field,body,click,snap,edit,bus,calls,until,draft,chat}) {
  const before=calls.length;
  const inspectRow=async (prefix, keys) => {
    for(const compact of [true,false]){
      await probe(compact?'narrow':'wide');
      const state=await view(prefix+' responsive row',s=>
        field(s,'nav.chat') && (field(s,'nav.chat').w<=90*s.dpi/96)===compact &&
        keys.every(k=>field(s,k)?.enabled));
      for(const k of keys) {
        const c=field(state,k);
        assert(c.x>=0 && c.w>0 && c.x+c.w<=state.width, prefix+' bounds '+k);
      }
      if(!compact) assert(field(state,keys[0]).x>state.width*0.55,'expected row actions at right');
      await snap(prefix+(compact?'-compact':'-wide'));
    }
  };
  const answerFor=name=>'- [ ] '+name+' · 1 个文件';
  const review=async (key,result)=>{
    await view('independently verified local output',s=>field(s,key)?.enabled && body(s).includes(result),25000);
  };
  const checkAnswers=async (...results)=>{
    await click('nav.chat');
    const screen=await view('verified replies in chat',s=>field(s,'composer') && results.every(r=>body(s).includes(r)));
    for(const result of results) assert.equal(body(screen).split(result).length-1,1,'duplicate verified reply');
  };
  const send=async text=>{
    await click('nav.chat');
    await draft(text.replace(/\r?\n/g,'\r\n'));
    const mark=bus.frames.length;
    await click('send');
    const done=await until('one natural-language turn',()=>bus.frames.slice(mark)
      .find(f=>['turn_finished','turn_cancelled','turn_failed'].includes(f.event_kind)));
    assert.equal(done.event_kind,'turn_finished',done.payload.safe_message);
    await view('turn finished',s=>field(s,'composer')?.label==='' && field(s,'send')?.enabled);
    const frames=bus.frames.slice(mark);
    assert.equal(frames.filter(f=>f.event_kind==='turn_started').length,1);
    assert.equal(calls.length,before,'tool routing unexpectedly requested a model');
    return frames.filter(f=>f.event_kind==='bubble_finalize').map(f=>f.payload.segment.display_text).join('');
  };
  const noProposal=async()=>{
    await click('chat.tasks');
    await view('no pending dispatch',s=>body(s).includes('目前没有进行中或待审核的任务') &&
      !field(s,'fold') && !field(s,'execute') && !field(s,'preview'));
  };
  const finish=async key=>{
    await click(key);
    await view('decision acknowledged',s=>!field(s,key) && !field(s,'decide_discard') &&
      body(s).includes('目前没有进行中或待审核的任务'));
  };

  await click('nav.tools');
  await view('empty isolated inventory',s=>field(s,'basic') && !field(s,skill) && body(s).includes('还没有保存的工具'));
  await click('nav.tasks');
  await click('skills');
  await click('skill_file');
  await until('native JSON picker',async()=>(await probe('state')).dialog);
  await probe('choose-skill');
  await until('picker returned',async()=>{
    const s=await probe('state');
    return s.ready && !s.dialog;
  });
  await edit('skill_material','crates/meapet-ingest/src/lib.rs');
  await click('skill_validate');
  const imported=answerFor('meapet-ingest');
  await review('decide_install',imported);
  await snap('native-import-review');
  await checkAnswers(imported);
  await click('chat.tasks');
  await review('decide_install',imported);
  await finish('decide_install');
  await checkAnswers(imported);
  await click('nav.tools');
  await view('installed workflow',s=>field(s,skill)?.enabled && body(s).includes(title));
  await inspectRow('native-tool-installed',[skill]);
  await click(skill);
  await click('example');
  await view('example inserted',s=>field(s,input)?.label.length>0);
  await edit(input,'apps/meapet-gui/main.rs');
  await click('run');
  const repeated=answerFor('meapet-gui');
  await review('decide_once',repeated);
  await finish('decide_once');
  await checkAnswers(imported,repeated);
  assert.equal(calls.length,before);
  console.log('PASS actual SkillHost and worker, safe local file import, review before install, installed reuse, answers retained once');

  assert.match(await send('你现在能用哪些工具？'),/6 个本机工具/);
  const source='crates/meapet-change/src/lib.rs';
  await send('帮我把这些变更整理成一份模块回归清单\n'+source);
  await click('chat.tasks');
  const ready=s=>field(s,'execute')?.enabled && body(s).includes(title) && body(s).includes(source);
  await view('automatic choice of the installed skill',ready);
  await click('fold');
  await view('hidden request still pending',s=>field(s,'fold') && !field(s,'execute'));
  await click('fold');
  await view('same material after reopening',ready);
  await click('execute');
  const routed=answerFor('meapet-change');
  await review('decide_once',routed);
  await checkAnswers(imported,repeated,routed);
  await click('chat.tasks');
  await finish('decide_once');
  await checkAnswers(imported,repeated,routed);
  const history=JSON.stringify(await bus.turns());
  for(const privateText of [source,imported,repeated,routed]) {
    assert(!history.includes(privateText),'private tool material persisted in ordinary chat');
  }
  await snap('native-skill-answer');
  console.log('PASS natural request, existing workflow selected, fold/reopen, local answer before and after decision');

  await click('nav.plugins');
  await click('inspect_claude-code');
  await click('template_claude-code');
  await view('arguments disclosed before approval',s=>field(s,'approve_claude-code') &&
    !field(s,'params_claude-code') && body(s).includes('SHA-256'));
  await click('approve_claude-code');
  await view('approved synthetic connector',s=>field(s,'permissions_claude-code') && field(s,'toggle_claude-code'));
  await click('open_claude-code');
  await view('closed management disclosure',s=>field(s,'open_claude-code')&&!field(s,'permissions_claude-code'));
  await inspectRow('native-plugin-installed',['open_claude-code','toggle_claude-code']);
  await click('open_claude-code');
  await view('connector details restored',s=>field(s,'permissions_claude-code') && field(s,'online') &&
    field(s,'params_claude-code') && !body(s).includes('SHA-256'));
  await snap('native-plugin-management');
  await click('params_claude-code');
  await view('public arguments on demand',s=>body(s).includes('SHA-256') && !field(s,'approve_claude-code'));
  await click('params_claude-code');
  await view('public arguments collapsed',s=>!body(s).includes('SHA-256'));
  console.log('PASS installed workflow and approved connector at two widths, details closed and reopened without dispatch');
  await click('permissions_claude-code');
  const enabled='switch_claude-code';
  await view('chat tool enabled by default',s=>field(s,enabled)?.checked);
  assert.match(await send(fs.readFileSync(audit,'utf8').trim()),/Claude Code.*无法读取.*未发送/);
  await noProposal();
  const code='fn demo() { /* not a request to call DeepSeek */ let _ = [1][4]; }';
  await send('帮我看看这段代码哪里可能出错：'+code);
  await click('chat.tasks');
  await view('Claude offered without launching it',s=>field(s,'preview') && body(s).includes('请外部工具查看文字') &&
    body(s).includes('Claude Code') && !field(s,'execute'));
  await snap('native-consult-proposal');
  await click('discard');
  await view('proposal discarded',s=>!field(s,'fold') && !field(s,'discard'));
  await click('nav.plugins');
  await click('permissions');
  await view('still enabled',s=>field(s,enabled)?.checked);
  await click(enabled);
  await view('chat tool disabled',s=>field(s,enabled)?.checked===false && field(s,enabled)?.enabled);
  await snap('native-claude-off');
  assert.match(await send('用 Claude Code 检查这段代码：'+code),/已关闭/);
  await noProposal();
  await click('nav.chat');
  await chat('今天过得怎么样 NATIVE_TOOL_CHAT_9');
  assert.equal(calls.length,before+1,'only ordinary conversation should invoke loopback');
  console.log('PASS synthetic Claude template, project access boundary, unsent consultation, disabled switch, one ordinary mock chat and no CLI invocation');
}
