// Invoked only by test-native-panel.mjs --mcp on its private Windows desktop.
// Real owner UI and Streamable HTTP. All peers and all material are synthetic.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {setTimeout as wait} from 'node:timers/promises';
import {weatherPeer} from './test-mcp-services.mjs';

const question='帮我查一下杭州今天的天气';
const registry='mcp-services.json';
const lab=path.resolve(import.meta.dirname,'../../.dev');
const same=(a,b)=>path.relative(a,b)==='';
let prepared;

function isolated(dir) {
  assert.equal(process.platform,'win32');
  assert(process.argv.includes('--mcp'));
  assert(same(process.argv[1],path.join(import.meta.dirname,'test-native-panel.mjs')));
  assert(same(lab,fs.realpathSync.native(lab)) && same(process.env.TEMP,lab));
  assert(same(dir,fs.realpathSync.native(dir)) && same(path.dirname(dir),lab));
  assert.match(path.basename(dir),/^mea-native-[A-Za-z0-9_-]{6}$/);
  assert(!fs.existsSync(path.join(dir,registry)),'MCP requires a fresh disposable profile');
}

export function setupNativeMcp({dir,cfg,childEnv}) {
  isolated(dir);
  for (const key of ['USERPROFILE','HOME','APPDATA','LOCALAPPDATA','TMP','TEMP']) assert(same(childEnv[key],dir));
  assert.equal(cfg.llm.mode,'direct');
  assert.equal(cfg.llm.direct.model,'loopback');
  assert.match(cfg.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert.equal(cfg.model_router.free_mode,true);
  assert.equal(cfg.model_router.local_only,true);
  assert(cfg.model_router.models.every(m=>m.billing==='local' && m.api_base===cfg.llm.direct.api_base));
  assert(!cfg.vision.enabled && !cfg.vision.allow_cloud && !cfg.voice_input.enabled && !cfg.tts.enabled);
  // The normal test fixture forbids all external tools, including loopback MCP.
  // Opt in solely for this new profile before its first launch.
  cfg.model_router.local_only=false;
  prepared=dir;
}

export async function exerciseNativeMcp({dir,view,field,body,click,snap,edit,select,bus,calls,until,draft}) {
  isolated(dir);
  assert.equal(dir,prepared);
  const saved=name=>{
    const file=path.join(dir,name);
    assert(same(file,fs.realpathSync.native(file)) && fs.lstatSync(file).isFile());
    return fs.readFileSync(file,'utf8');
  };
  const config=JSON.parse(saved('config.json'));
  assert.equal(config.model_router.local_only,false);
  assert.equal(config.model_router.free_mode,true);
  assert.equal(config.llm.direct.model,'loopback');
  const services=()=>JSON.parse(saved(registry));
  const text=s=>field(s,'composer')?.label;
  const status=s=>field(s,'nav.feedback')?.label||'';
  const idle=s=>field(s,'send')?.enabled && !field(s,'mcp:approve') && !field(s,'mcp:cancel');
  const count=(s,part)=>body(s).split(part).length-1;
  const peers=[];
  const healthy=()=>{
    assert.equal(calls.length,0,'MCP request fell through to a chat model');
    for(const p of peers) if(p.errors.length) throw p.errors[0];
  };
  const observe=(name,predicate)=>view('MCP '+name,s=>{healthy();return predicate(s);});
  const waitFor=(name,test)=>until('MCP '+name,()=>{healthy();return test();});
  const open=async()=>{
    await click('nav.plugins');
    await click('mcp');
    return observe('cached service list',s=>field(s,'mcp:add')?.enabled && field(s,'mcp:name') && field(s,'mcp:url'));
  };
  const chat=async()=>{
    await click('nav.chat');
    return observe('chat ready',s=>idle(s) && field(s,'composer')?.enabled);
  };
  const add=async p=>{
    await edit('mcp:name',p.name);
    await edit('mcp:url',p.url);
    await click('mcp:add');
    await waitFor('tool discovery',()=>p.lists===1 && p.deleted===1);
    const s=await observe('service listed',s=>field(s,'mcp:add') && body(s).includes(p.url) && body(s).includes(p.name));
    const item=services().find(x=>x.url===p.url);
    assert(item?.enabled && item.name===p.name);
    assert.match(item.id,/^[0-9a-f]{32}$/);
    assert.deepEqual(item.tools.map(t=>t.name),['get_weather']);
    p.id=item.id;
    assert(field(s,'mcp:on:'+p.id)?.checked && field(s,'mcp:tools:'+p.id));
    assert.equal(p.hello,1);
    assert.equal(p.calls.length,0);
    await click('mcp:tools:'+p.id);
    await observe('tool name and scope',s=>body(s).includes('get_weather') && body(s).includes('查询指定城市的天气'));
  };
  const send=async (q=question)=>{await draft(q);await click('send');};
  const consent=async (p,i=0,expectedDraft=question)=>{
    const s=await observe('single-use consent for '+p.name,s=>field(s,'mcp:approve')?.enabled &&
      field(s,'mcp:arg:'+i+':0')?.label==='杭州' && body(s).includes(p.url));
    assert(body(s).includes(p.name+' · get_weather') && body(s).includes('费用'));
    assert(field(s,'mcp:cancel')?.enabled && !field(s,'send'));
    assert.equal(text(s),expectedDraft);
    return s;
  };
  const approve=async p=>{
    const expected=p.calls.length+1;
    await click('mcp:approve');
    const s=await observe('one returned answer from '+p.name,s=>
      idle(s) && text(s)==='' && count(s,p.output)===1);
    assert.equal(p.calls.length,expected);
    assert.deepEqual(p.calls.at(-1),{name:'get_weather',arguments:{city:'杭州'}});
    assert(body(s).includes('data-fixture-action') && !s.controls.some(c=>
      c.kind==='button' && c.label.includes('只是一段文字')),'tool output must stay plain text');
  };

  await observe('fresh empty chat',s=>idle(s) && text(s)==='');
  assert.deepEqual(await bus.turns(),[]);
  const offset=bus.frames.length;
  try {
    const a=await weatherPeer('青禾',false);
    peers.push(a);
    const b=await weatherPeer('白露',true);
    peers.push(b);

    assert(body(await open()).includes('还没有添加'));
    await add(a);
    await chat();
    await send();
    await consent(a);
    await snap('mcp-consent');
    await click('mcp:cancel');
    await observe('decline preserves the draft',s=>idle(s) && text(s)===question);
    assert.equal(a.hello,1);
    assert.equal(a.calls.length,0);
    await click('send'); // use exactly the preserved draft
    await consent(a);
    assert.equal(a.hello,1);
    assert.equal(a.calls.length,0);
    await approve(a);
    await snap('mcp-result');
    console.log('PASS native MCP discovery, automatic city extraction, decline with draft intact, one JSON call and a private text result');

    await open();
    await add(b);
    assert.equal(services().length,2);
    await snap('mcp-list');
    await chat();
    await send();
    const choice=await observe('same tool names require a choice',s=>field(s,'mcp:target')?.enabled);
    assert(!field(choice,'mcp:approve') && !field(choice,'send'));
    await snap('mcp-choice');
    await select('mcp:target',2); // placeholder, first service, second service
    await consent(b,1);
    assert.equal(a.calls.length,1);
    assert.equal(b.calls.length,0);
    assert.equal(b.hello,1);
    await approve(b);
    assert.equal(a.calls.length,1);
    console.log('PASS ambiguous tools require a recipient, selection sends nothing and only the selected SSE service runs');

    await open();
    await click('mcp:on:'+b.id);
    await observe('disabled service',s=>field(s,'mcp:on:'+b.id)?.checked===false &&
      !field(s,'mcp:tools:'+b.id) && body(s).includes('已停用'));
    assert.equal(services().find(v=>v.id===b.id)?.enabled,false);
    await chat();
    const named='请用白露帮我查一下杭州今天的天气';
    await send(named);
    await observe('a named disabled service cannot be silently replaced',s=>
      idle(s) && text(s)===named && /停用|已关闭|不可用/.test(status(s)));
    assert.equal(a.calls.length,1);
    assert.equal(b.calls.length,1);

    // Q6. Keep the original unnamed and ambiguous cases independent above.
    // A disabled service loses its cached tool schemas. Use the same natural
    // sentence naming one fresh peer throughout this cycle so a still-enabled
    // weather peer can never legitimately substitute for the requested one.
    // The only tools/call must follow the last explicit approval. Re-enabling
    // is allowed one discovery session, but no action, chat turn or model call.
    const c=await weatherPeer('霜叶',false);
    peers.push(c);
    const q6='请用霜叶帮我查一下杭州今天的天气';
    await open();
    await add(c);
    const on='mcp:on:'+c.id,tools='mcp:tools:'+c.id;
    const row=()=>services().find(p=>p.id===c.id);
    const expectTraffic=async(discoveries,executions)=>{
      await waitFor('Q6 sessions closed',()=>peers.every(p=>p.deleted===p.lists));
      await wait(400); // Include deferred panel work and accidental retries.
      healthy();
      assert.deepEqual(peers.map(p=>[p.hello,p.lists,p.deleted,p.calls.length,p.cancels]),[
        [2,2,2,1,0],[2,2,2,1,0],[discoveries,discoveries,discoveries,executions,0]
      ],'Q6 unexpected request, replay, alternate recipient, cancellation or leak');
      assert.deepEqual(await bus.turns(),[]);
      assert(!bus.frames.slice(offset).some(f=>f.event_kind==='turn_started'));
    };
    const staged=async()=>{
      const s=await consent(c,0,q6);
      assert(!field(s,'mcp:target'),'an explicitly named service must not be ambiguous');
      assert.equal(count(s,c.output),0,'answer appeared without approval');
    };
    const disable=async()=>{
      await open();
      await click(on);
      await observe('Q6 same receiver disabled',s=>field(s,on)?.checked===false &&
        !field(s,tools) && body(s).includes('已停用'));
      assert.equal(row()?.enabled,false);
      assert.deepEqual(row()?.tools,[]);
    };
    await chat();
    await send(q6);
    await staged();
    await snap('q6-request');
    await click('mcp:cancel');
    await observe('Q6 decline keeps exact draft',s=>idle(s) && text(s)===q6 && !field(s,'mcp:target'));
    await snap('q6-declined');
    await expectTraffic(1,0);

    await disable();
    assert.equal(text(await chat()),q6,'declined draft lost on plugin settings roundtrip');
    await click('send');
    await observe('Q6 disabled receiver never falls through',s=>idle(s) && text(s)===q6 &&
      !field(s,'mcp:target') && /停用|已关闭|不可用/.test(status(s)) && count(s,c.output)===0);
    await snap('q6-disabled');
    await expectTraffic(1,0);

    await open();
    await click(on);
    await observe('Q6 same receiver rediscovered',s=>field(s,on)?.checked===true && field(s,tools)?.enabled);
    assert.equal(services().length,3);
    assert.equal(row()?.enabled,true);
    assert.equal(row()?.url,c.url);
    assert.equal(row()?.name,c.name);
    assert.deepEqual(row().tools.map(t=>t.name),['get_weather']);
    await expectTraffic(2,0);
    assert.equal(text(await chat()),q6,'disabled draft lost on re-enable');
    await click('send');
    await staged();
    await expectTraffic(2,0);
    await approve(c);
    await expectTraffic(3,1);
    assert.deepEqual(c.calls,[{name:'get_weather',arguments:{city:'杭州'}}]);
    await observe('Q6 exactly one private result',s=>idle(s) && text(s)==='' && count(s,c.output)===1);
    await snap('q6-approved');
    fs.writeFileSync(path.join(dir,'q6.json'),JSON.stringify({request:q6,
      disabledAndDeclined:0,sessions:c.lists,approvedCalls:c.calls,answer:c.output,modelCalls:calls.length},null,2),{flag:'wx'});
    await disable(); // Leave only the original peer active for the slow-call test.
    await chat();
    await expectTraffic(3,1);
    console.log('PASS Q6 same named request: declined 0, disabled 0, re-enabled 0, approved 1, no alternate peer/model');

    a.mode='slow';
    await send();
    await consent(a);
    await click('mcp:approve');
    await waitFor('request in flight',()=>a.calls.length===2);
    await click('mcp:cancel');
    await observe('running task released',s=>idle(s) && count(s,'已停止等待')===1 && text(s)===question);
    a.mode='fail';
    await click('send');
    await consent(a);
    await waitFor('cancellation notification',()=>a.cancels===1);
    assert.equal(a.calls.length,2);
    await click('mcp:approve');
    const failed=await observe('service failure',s=>idle(s) && count(s,'工具执行失败')===1 && text(s)===question);
    assert.equal(count(failed,'已停止等待'),1);
    assert(!body(failed).includes('PRIVATE_TEST_ERROR_3817'));
    console.log('PASS disabled target preserves the draft, cancel releases only its own job, immediate resubmission reports one clean failure');

    await open();
    a.mode='offline';
    await click('mcp:refresh:'+a.id);
    const offline=await observe('offline service',s=>field(s,'mcp:refresh:'+a.id) &&
      !field(s,'mcp:tools:'+a.id) && /连接失败|服务暂不可用|拒绝了请求/.test(body(s)));
    assert(!body(offline).includes('PRIVATE_TEST_ERROR_3817'));
    assert.equal(services().find(v=>v.id===a.id).tools.length,0);
    await snap('mcp-error');
    await chat();
    assert.deepEqual(await bus.turns(),[],'private results must not enter chat history');
    const events=bus.frames.slice(offset);
    assert(!events.some(f=>f.event_kind==='turn_started'));
    for(const value of [JSON.stringify(events),saved(registry),saved('config.json'),saved('test.log')]){
      for(const secret of ['杭州','PRIVATE_TEST_ERROR_3817','合成天气 · ','data-fixture-action','fixture-1']){
        assert(!value.includes(secret),'private MCP data leaked to history, events, log or config');
      }
    }
    await waitFor('sessions released',()=>peers.every(p=>p.deleted===p.lists));
    assert.deepEqual(peers.map(p=>[p.hello,p.lists,p.calls.length,p.cancels]),[[5,4,3,1],[2,2,1,0],[3,3,1,0]]);
    healthy();
    console.log('PASS offline status, no retries, no model calls, private results excluded from timeline and logs, all MCP sessions closed');
  } finally {
    await Promise.all(peers.map(p=>p.close()));
  }
}
