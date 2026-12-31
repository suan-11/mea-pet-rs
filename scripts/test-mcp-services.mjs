// Run only from --project-task=mcp-services in test-desktop-actions.mjs.
// Temporary Tauri profile, no provider credentials or long-lived MCP servers.
import assert from 'node:assert/strict';
import {once} from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';

const question='帮我查一下杭州今天的天气';
const failureDetail='PRIVATE_TEST_ERROR_3817';
const injected='<button data-fixture-action="run">只是一段文字</button>';

// A real, stateful local peer. The two services deliberately share a tool name.
// Their sessions, request counts, transport and synthetic results are distinct.
export async function weatherPeer(name, sse) {
  const peer={
    name, mode:'normal', hello:0, lists:0, calls:[], cancels:0, deleted:0, errors:[],
    output:'【合成天气 · '+name+'】杭州，晴，测试温度 17 ℃。'+injected
  };
  const sessions=new Map();
  const server=http.createServer(async(req,res)=>{
    try {
      assert.equal(req.socket.remoteAddress,'127.0.0.1');
      assert.equal(req.url,'/mcp');
      assert(!req.headers.authorization && !req.headers.cookie);
      const sid=req.headers['mcp-session-id'];
      if (req.method==='DELETE') {
        assert(sessions.delete(sid),'session closed twice');
        peer.deleted++;
        return res.writeHead(204).end();
      }
      assert.equal(req.method,'POST');
      assert.match(req.headers.accept,/application\/json/);
      assert.match(req.headers.accept,/text\/event-stream/);
      req.setEncoding('utf8');
      let body='';
      for await (const part of req) {
        body+=part;
        assert(body.length<65536);
      }
      const {jsonrpc,id,method,params}=JSON.parse(body);
      assert.equal(jsonrpc,'2.0');
      const respond=result=>{
        const msg=JSON.stringify({jsonrpc:'2.0',id,result});
        if(sse){
          res.writeHead(200,{'content-type':'text/event-stream; charset=utf-8'});
          res.write(': unit test'+'\r\n\r\n');
          return res.end('event: message\r\ndata: '+msg+'\r\n\r\n');
        }
        res.writeHead(200,{'content-type':'application/json'});
        res.end(msg);
      };
      if (method==='initialize') {
        assert(!sid && params.protocolVersion && params.clientInfo);
        peer.hello++;
        if (peer.mode==='offline') return res.writeHead(503).end(failureDetail);
        const session='fixture-'+peer.hello;
        sessions.set(session,{ready:false});
        res.setHeader('mcp-session-id',session);
        return respond({protocolVersion:'2025-06-18',capabilities:{tools:{}},
          serverInfo:{name:sse?'white-fixture':'green-fixture',version:'1'}});
      }
      const session=sessions.get(sid);
      assert(session,'missing or stale session');
      assert.equal(req.headers['mcp-protocol-version'],'2025-06-18');
      if(method==='notifications/initialized'){
        assert.equal(id,undefined);
        session.ready=true;
        return res.writeHead(202).end();
      }
      assert(session.ready);
      if (method==='tools/list') {
        peer.lists++;
        session.listed=true;
        return respond({tools:[{
          name:'get_weather',description:'查询指定城市的天气',
          inputSchema:{type:'object',required:['city'],additionalProperties:false,
            properties:{city:{type:'string',description:'城市'}}}
        }]});
      }
      if (method==='notifications/cancelled') {
        assert.equal(params.requestId,session.callId);
        peer.cancels++;
        return res.writeHead(202).end();
      }
      assert.equal(method,'tools/call');
      assert(session.listed);
      assert.equal(session.callId,undefined);
      session.callId=id;
      peer.calls.push(params);
      assert.deepEqual(params,{name:'get_weather',arguments:{city:'杭州'}});
      if(peer.mode==='slow') return; // Wait for the separate cancellation notification.
      if(peer.mode==='fail') return respond({isError:true,content:[{type:'text',text:failureDetail}]});
      return respond({content:[{type:'text',text:peer.output}]});
    } catch (err) {
      peer.errors.push(err);
      if(!res.headersSent) res.writeHead(400);
      res.end();
    }
  });
  server.listen(0,'127.0.0.1');
  await once(server,'listening');
  peer.url='http://127.0.0.1:'+server.address().port+'/mcp';
  peer.close=async()=>{
    const closed=once(server,'close');
    server.close();
    server.closeAllConnections();
    await closed;
  };
  return peer;
}

export async function exerciseMcp({ui,dir,bus,until,calls}) {
  assert(process.argv.includes('--project-task=mcp-services'));
  const root=fs.realpathSync(dir);
  assert.equal(path.dirname(root),fs.realpathSync(os.tmpdir()));
  assert.match(path.basename(root),/^mea-actions-[A-Za-z0-9]+$/);
  const config=JSON.parse(fs.readFileSync(path.join(root,'config.json'),'utf8'));
  assert.match(config.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert.equal(config.llm.direct.model,'loopback');
  const ev=s=>ui.evaluate(s);
  const q=sel=>'document.querySelector('+JSON.stringify(sel)+')';
  const all=sel=>'Array.from(document.querySelectorAll('+JSON.stringify(sel)+'))';
  const writable=sel=>ui.poll(q(sel)+'?.offsetHeight > 0 && !'+q(sel)+'.disabled');
  const click=async sel=>{
    await writable(sel);
    await ev(q(sel)+'.click()');
  };
  const fill=(sel,content)=>ev('(()=>{const el='+q(sel)+';el.value='+JSON.stringify(content)+';'+
    'for(const name of ["input","change"])el.dispatchEvent(new Event(name,{bubbles:true}));})()');
  const tab=name=>click('.tab-btn[data-tab="'+name+'"]');
  const center=sel=>ev(q(sel)+'.scrollIntoView({block:"center",behavior:"instant"})');
  const shot=async name=>{
    await delay(200);
    const png=await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(root,'mcp-'+name+'.png'),Buffer.from(png.data,'base64'));
  };
  const read=async(command,args)=>{
    const r=await ev('window.__TAURI__.core.invoke('+JSON.stringify(command)+','+JSON.stringify(args)+')');
    assert.equal(r.ok,true,r.detail);
    return r.payload;
  };
  const list=async()=>(await read('skill_task',{request:{action:'mcp_list'}})).services;
  const preflight=(text,route=null)=>read('skill_task',{request:{action:'match_chat',text,route}});
  const row=id=>'#mcp-services [data-service-id="'+id+'"]';
  const dialog='dialog#mcp-consent[open]';
  const city=dialog+' [data-field="city"]';
  const result='[data-private-answer]';
  const status=()=>ev(all('#composer-feedback,[data-private-answer],#mcp-services [role=status],#mcp-services [role=alert]')
    +'.filter(el=>el.offsetHeight).map(el=>el.innerText).join("\\n")');
  const openPlugins=async()=>{
    await tab('plugins');
    await writable('#mcp-name');
    await center('#mcp-services');
  };
  const add=async peer=>{
    await fill('#mcp-name',peer.name);
    await fill('#mcp-url',peer.url);
    await click('#mcp-add');
    const service=await until('available '+peer.name,async()=>{
      const s=(await list()).find(r=>r.url===peer.url);
      if (s?.error) throw new Error(s.error);
      return s?.tools.length===1 && s;
    });
    assert.equal(service.name,peer.name);
    assert.equal(service.enabled,true);
    assert.equal(service.tools[0].name,'get_weather');
    peer.id=service.id;
    peer.toggle=row(service.id)+' input[role=switch]';
    await ui.poll(q(peer.toggle)+'?.checked');
    await ui.poll(q(row(peer.id))+'.innerText.includes('+JSON.stringify(peer.name)+')');
    assert.equal(peer.hello,1);
    assert.equal(peer.lists,1);
    assert.equal(peer.calls.length,0);
  };
  const send=async(text=question)=>{
    await writable('#btn-send');
    await fill('#chat-input',text);
    await ev(q('#chat-form')+'.requestSubmit()');
  };
  const consent=async()=>{
    await ui.poll('!!'+q(dialog));
    await ui.poll(q(city)+'?.value==="杭州"');
    await writable('#mcp-confirm');
  };
  const idle=async()=>{
    await ui.poll('!'+q(dialog));
    await writable('#btn-send');
  };
  const resultFor=peer=>all(result)+'.filter(n=>n.offsetHeight && n.innerText.includes('+JSON.stringify(peer.output)+'))';
  const resultCount=fragment=>ev(all(result)+'.filter(n=>n.innerText.includes('+JSON.stringify(fragment)+')).length');
  const successful=async(peer,total)=>{
    await click('#mcp-confirm');
    await until('one confirmed '+peer.name+' request',()=>peer.calls.length===total);
    await ui.poll(resultFor(peer)+'.length===1');
    await idle();
    assert.equal(peer.calls.length,total);
    assert.equal(await ev('!!'+q('[data-fixture-action]')),false,'MCP output must not become HTML');
    assert.equal(await ev(resultFor(peer)+'[0].textContent.includes('+JSON.stringify(injected)+')'),true);
  };

  await ui.poll(q('#route-open')+'?.textContent.includes("免费")');
  assert.deepEqual(await list(),[],'requires an empty isolated MCP registry');
  assert.equal(calls(),0);
  const start=bus.frames.length;
  const peers=[];
  try {
    const a=await weatherPeer('青禾',false);
    peers.push(a);
    const b=await weatherPeer('白露',true);
    peers.push(b);
    await openPlugins();
    await add(a);
    const restricted=await preflight(question,{local_only:true});
    assert.equal(restricted.kind,'notice');
    assert.match(restricted.message,/本机/);
    for(const phrase of ['不要帮我查杭州天气','“帮我查一下杭州今天的天气”','代码里写着\n帮我查一下杭州今天的天气']){
      assert.notEqual((await preflight(phrase)).kind,'mcp');
    }
    assert.equal(a.hello,1,'privacy and intent checks must remain local');
    await tab('chat');
    await send();
    await consent();
    assert.match(await ev(q(dialog)+'.innerText'),/青禾/);
    assert.equal(a.hello,1);
    assert.equal(a.calls.length,0);
    await shot('consent');
    await click('#mcp-decline');
    await idle();
    assert.equal(a.calls.length,0);
    assert.equal(a.hello,1,'declining must not contact the server');
    await send();
    await consent();
    await successful(a,1);
    await ev(resultFor(a)+'[0].scrollIntoView({block:"center",behavior:"instant"})');
    await shot('result');
    console.log('PASS real localhost MCP initialization, list, natural weather request and city field; decline sends nothing; single approved JSON reply is text only');

    await openPlugins();
    await add(b);
    assert.equal((await list()).length,2);
    await center('#mcp-services');
    await shot('list');
    await tab('chat');
    await send();
    const pick=dialog+' select#mcp-target';
    await writable(pick);
    assert.equal(await ev(q('#mcp-confirm')+'?.disabled'),true,'ambiguous tool must require a choice');
    const options=await ev('Array.from('+q(pick)+'.options,o=>({name:o.textContent,value:o.value}))');
    const second=options.find(o=>o.name.includes(b.name));
    assert(options.some(o=>o.name.includes(a.name)) && second && /^\d+$/.test(second.value));
    assert.equal(a.calls.length,1);
    assert.equal(b.calls.length,0);
    await shot('choice');
    await fill(pick,second.value);
    await consent();
    assert.equal(b.calls.length,0,'selecting a service is not consent');
    await successful(b,1);
    assert.equal(a.calls.length,1);
    console.log('PASS identical tool names require explicit service selection; only the chosen POST SSE peer received the city');

    await openPlugins();
    await click(b.toggle);
    await until('disabled white peer',async()=>(await list()).some(s=>s.id===b.id&&!s.enabled));
    await ui.poll('!!'+q(b.toggle)+' && !'+q(b.toggle)+'.checked');
    await tab('chat');
    await send('请用白露帮我查一下杭州今天的天气');
    await until('disabled service explanation',async()=>/停用|已关闭|不可用/.test(await status()));
    await idle();
    assert.equal(a.calls.length,1);
    assert.equal(b.calls.length,1);
    assert.equal(calls(),0,'an explicit disabled peer cannot fall through to chat');
    a.mode='slow';
    await send();
    await consent();
    assert.match(await ev(q(dialog)+'.innerText'),/青禾/);
    await click('#mcp-confirm');
    await until('in-flight weather call',()=>a.calls.length===2);
    await click('#btn-cancel-turn');
    // Resubmit immediately. A previous status poll may still be sleeping or
    // in flight, and must not reject or clear the new request.
    a.mode='fail';
    await send();
    await consent();
    await until('notifications/cancelled at the right session',()=>a.cancels===1);
    assert.equal(await resultCount('已停止等待'),1);
    assert.equal(a.calls.length,2,'opening a new confirmation cannot launch a tool');
    assert.equal(b.calls.length,1);
    console.log('PASS disabled peer is unavailable by name; in-flight cancel settles once and the immediate next request can be confirmed');

    await click('#mcp-confirm');
    await until('failure reported without exposing the server response',async()=>
      a.calls.length===3 && /工具报告执行失败|工具.*失败|MCP.*失败/.test(await status()));
    await idle();
    assert.equal(await resultCount('已停止等待'),1,'late polling repeated the cancellation');
    assert.equal(await resultCount('该工具报告执行失败'),1,'the new request must settle exactly once');
    assert.equal(await ev(q('#btn-cancel-turn')+'.classList.contains("cancel-turn-btn--active")'),false);
    assert(!String(await status()).includes(failureDetail));
    await openPlugins();
    a.mode='offline';
    await click(row(a.id)+' [data-refresh]');
    await until('explicit refresh marks offline peer',async()=>(await list()).some(s=>s.id===a.id && s.error && !s.tools.length));
    await ui.poll('/不可用|失败|拒绝|检查|异常|未连接/.test('+q(row(a.id))+'.innerText)');
    await center(row(a.id));
    await shot('error');
    await tab('chat');
    const timeline=JSON.stringify(await read('get_timeline',{limit:20}));
    const events=JSON.stringify(bus.frames.slice(start));
    const saved=fs.readFileSync(path.join(root,'mcp-services.json'),'utf8');
    for(const text of [timeline,events,saved]){
      for(const secret of ['杭州',failureDetail,'data-fixture-action','合成天气 · ','fixture-1']){
        assert(!text.includes(secret),'MCP material/output leaked to history, events or configuration');
      }
    }
    for(const peer of peers){
      if(peer.errors.length)throw peer.errors[0];
      assert.equal(peer.deleted,peer.lists,'all active test sessions must be closed');
    }
    assert.equal(a.calls.length,3);
    assert.equal(b.calls.length,1);
    assert.equal(calls(),0);
    console.log('PASS tool errors and offline service surfaced; no model calls, retries, raw material or output in conversation history, broadcasts or config');
  } finally {
    await Promise.all(peers.map(p=>p.close()));
  }
}
