// Windows, Node 22+. Run only from the private MeaSuite desktop launcher.
// node scripts/test-native-panel.mjs target/release [--smoke|--extended|--strata|--mcp|--tasks|--appearance|--flow]
// No WebView, global input, registered profile, real external agent or remote model.
import assert from 'node:assert/strict';
import {execFileSync,spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as wait} from 'node:timers/promises';
import {crc32,deflateSync} from 'node:zlib';

const lab=path.resolve(import.meta.dirname,'../../.dev');
const bin=path.resolve(process.argv[2]||path.resolve(import.meta.dirname,'../target/release'));
const same=(a,b)=>path.relative(a,b)==='';
const modes=process.argv.slice(3).filter(a=>a!=='--trayless');
assert(modes.length<=1 && modes.every(a=>['--smoke','--extended','--strata','--mcp','--tasks','--appearance','--flow'].includes(a)));
const mode=modes[0]?.slice(2)||'full';
const smoke=mode==='smoke',strata=mode==='strata';
assert.equal(process.platform,'win32','Windows only');
assert(same(lab,fs.realpathSync.native(lab)) && process.env.TEMP && same(process.env.TEMP,lab),'Set TEMP to the project .dev');
assert(same(bin,fs.realpathSync.native(bin)) && same(bin,path.resolve(import.meta.dirname,'../target/release')),
  'Expected the release artifacts of this workspace');
const ps=path.join(process.env.SystemRoot,'System32/WindowsPowerShell/v1.0/powershell.exe');
const args=['-NoProfile','-NonInteractive','-File',path.join(import.meta.dirname,'test-native-panel.ps1')];
const psOptions={cwd:lab,windowsHide:true,env:{...process.env,TEMP:lab,TMP:lab}};
// Fail closed before creating a server, test profile, screenshot or application.
const desktop=execFileSync(ps,args,{...psOptions,timeout:20000,encoding:'utf8',stdio:['ignore','pipe','inherit']}).trim();
assert.match(desktop,/^MeaSuite[0-9a-f]{32}$/i);
const dir=fs.mkdtempSync(path.join(lab,'mea-native-'));
assert(same(dir,fs.realpathSync.native(dir)) && same(path.dirname(dir),lab));
for(const folder of ['Desktop','Documents','Pictures','Downloads','AppData/Local/Temp','AppData/Roaming','AppData/LocalLow'])
  fs.mkdirSync(path.join(dir,folder),{recursive:true});
console.log('Isolated native panel',dir);
for(const filename of ['meapet-desktop.exe','meapet-native-panel.exe','meapet-skill-worker.exe',
  'Live2DCubismCore.dll',
  'libgcc_s_seh-1.dll','libstdc++-6.dll','libwinpthread-1.dll']) {
  const source=path.join(bin,filename);
  if(filename.endsWith('.dll') && !fs.existsSync(source)) continue;
  assert(same(fs.realpathSync.native(source),source) && fs.lstatSync(source).isFile());
  fs.copyFileSync(source,path.join(dir,filename),fs.constants.COPYFILE_EXCL);
}
const fresh=(name,data)=>fs.writeFileSync(path.join(dir,name),data,{flag:'wx'});
function image() {
  const chunk=(name,data)=>{
    const len=Buffer.alloc(4),crc=Buffer.alloc(4),bytes=Buffer.concat([Buffer.from(name),data]);
    len.writeUInt32BE(data.length);
    crc.writeUInt32BE(crc32(bytes));
    return Buffer.concat([len,bytes,crc]);
  };
  const header=Buffer.alloc(13),rgb=Buffer.alloc(32*97);
  header.writeUInt32BE(32); header.writeUInt32BE(32,4); header[8]=8; header[9]=2;
  for(let y=0;y<32;y++) for(let x=0;x<32;x++) rgb[97*y+3*x+(x<16?1:3)]=255;
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'),chunk('IHDR',header),
    chunk('IDAT',deflateSync(rgb)),chunk('IEND',Buffer.alloc(0))]);
}
const png=image();
if(mode!=='appearance') fresh('synthetic.png',png);
let endpoint;
const calls=[];
let mockError;
const reply='收到，合成回声';
const flow=mode==='flow'?await import('./test-native-flow.mjs'):null;
const fixture=http.createServer(async(req,res)=>{
  try {
    assert.equal(req.socket.remoteAddress,'127.0.0.1');
    if(req.url==='/api/ps') return res.end(JSON.stringify({models:[{name:'loopback',context_length:32768}]}));
    if(req.url==='/api/show') return res.end(JSON.stringify({capabilities:['completion','vision'],details:{format:'gguf'},model_info:{'general.parameter_count':1000}}));
    if(req.url!=='/api/chat'||req.method!=='POST') return res.writeHead(404).end();
    let body='';
    req.setEncoding('utf8');
    for await(const part of req) { body+=part; assert(body.length<1024*1024); }
    const {model,messages,stream}=JSON.parse(body);
    assert.equal(model,'loopback');
    assert.notEqual(stream,false);
    const {content,images=[]}=messages.at(-1);
    calls.push({content,images});
    if(content.includes('NATIVE_FAIL_8')) return res.writeHead(500).end('mock failure');
    const answer=flow?.responseFor(content)||reply;
    const meta={voice_text:answer,voice_language:'zh-CN',mood:'happy',tts_style:''};
    res.writeHead(200,{'Content-Type':'application/x-ndjson'});
    if(flow && flow.delayed(content)) {
      res.flushHeaders();
      await flow.waitForReading();
    }
    res.write(JSON.stringify({message:{role:'assistant',content:'<MEAPET_SEGMENT><DISPLAY>'+answer+
      '</DISPLAY><META>'+JSON.stringify(meta)+'</META></MEAPET_SEGMENT>'},done:false})+'\n');
    res.end(JSON.stringify({message:{role:'assistant',content:'<MEAPET_DONE />'},done:true})+'\n');
  } catch(e) {
    mockError=e;
    res.writeHead(500).end();
  }
});
async function profile() {
  const port=fixture.address()?.port;
  if(!strata) assert(port && ![8085,11434].includes(port),'Unexpected privileged port');
  const api={protocol:'ollama_chat',api_base:port?'http://127.0.0.1:'+port:'',model:'loopback'};
  const first={...api,id:'fixture',authorized:true,billing:'local',uses:['chat','vision'],context_window:32768,allow_load:false};
  const cfg={
    schema_version:2,ui:{first_run_hint_shown:true},tts:{enabled:false},live2d:{enabled:false},
    voice_input:{enabled:false},vision:{enabled:false,mode:'disabled',allow_cloud:false},
    memory:{enabled:true,embedding:{enabled:false},sleep_consolidation:{enabled:false}},
    llm:{mode:'direct',direct:{...api,timeout_seconds:15}},
    model_router:{free_mode:true,local_only:true,models:[first,{...first,id:'spare',model:'offline-fixture',authorized:false}]},
  };
  // The layout exercise explicitly verifies nine retained turns. Leave the
  // application's five-turn default intact in all other fixtures.
  if(mode==='flow') cfg.ui.timeline_turns=20;
  const cleanup=await setup?.({cfg,dir,childEnv,strata});
  if(strata) {
    assert.equal(cfg.model_router.models.length,1);
    assert.equal(cfg.llm.direct.api_base,'http://127.0.0.1:8085/v1');
    assert(!cfg.llm.direct.api_key && !cfg.model_router.models[0].key_env);
  } else {
    assert.equal(cfg.llm.direct.api_base,api.api_base);
    assert(cfg.model_router.models.every(m=>m.api_base===api.api_base && !m.key_env));
  }
  fresh('config.json',JSON.stringify(cfg));
  return cleanup;
}
const childEnv={};
for(const k of ['SystemRoot','SystemDrive','WINDIR','ComSpec','PROCESSOR_ARCHITECTURE','NUMBER_OF_PROCESSORS','PATHEXT'])
  if(process.env[k]) childEnv[k]=process.env[k];
Object.assign(childEnv,{
  PATH:[dir,path.join(process.env.SystemRoot,'System32'),process.env.SystemRoot].join(';'),
  HOME:dir,USERPROFILE:dir,APPDATA:dir,LOCALAPPDATA:dir,TEMP:dir,TMP:dir,
  NO_PROXY:'localhost,127.0.0.1',RUST_BACKTRACE:'0',
});
let child,probe,bus,last;
async function until(label,read,timeout=12000) {
  const deadline=Date.now()+timeout;
  do {
    if(mockError) throw mockError;
    assert(child?.exitCode===null && child.signalCode===null,'Temporary desktop process exited');
    const value=await read();
    if(value) return value;
    await wait(90);
  } while(Date.now()<deadline);
  throw Error('Timeout: '+label);
}
async function commands() {
  assert(child.pid && same(child.spawnfile,path.join(dir,'meapet-desktop.exe')));
  const helper=spawn(ps,[...args,'-DesktopPid',String(child.pid),'-NodePid',String(process.pid),'-DesktopName',desktop,'-Mode',mode],
    {...psOptions,cwd:dir,stdio:['pipe','pipe','inherit']});
  const stream=createInterface({input:helper.stdout,crlfDelay:Infinity})[Symbol.asyncIterator]();
  const finished=once(helper,'exit');
  helper.stdin.on('error',()=>{});
  async function receive() {
    let timer;
    try {
      const line=await Promise.race([stream.next(),new Promise((_,reject)=>{
        timer=setTimeout(()=>reject(Error('Private Win32 probe timed out')),20000);
      })]);
      assert(!line.done,'Private Win32 probe stopped');
      return JSON.parse(line.value);
    } finally { clearTimeout(timer); }
  }
  const act=async(op,value='',key='')=>{
    if(!['stopped','orphan'].includes(op)) assert.equal(child.exitCode,null);
    if(op==='choose'||op==='choose-skill'||op==='export-synthetic') {
      await until('ready native file picker',async()=>{
        const state=await act('modal');
        const d=state.dialogs?.[0];
        return state.count===1 && d?.kind==='file' && d.enabled && d.ok && d.cancel && !d.submitted;
      });
      // The shell may restore the default filename just after WM_INITDIALOG.
      await wait(600);
    }
    helper.stdin.write(JSON.stringify({op,value,key})+'\n');
    return receive();
  };
  act.close=async()=>{
    helper.stdin.end();
    let timer;
    try {
      const [code]=await Promise.race([finished,new Promise((_,reject)=>{
        timer=setTimeout(()=>reject(Error('Win32 probe did not exit')),5000);
      })]);
      assert.equal(code,0,'Win32 probe ended unexpectedly');
    } finally {clearTimeout(timer); if(helper.exitCode===null) helper.kill();}
  };
  try { assert((await receive()).ready); return act; }
  catch(e){await act.close().catch(()=>{}); throw e;}
}
async function connect() {
  const socket=await until('private test IPC',async()=>{
    const s=net.connect('\\\\.\\pipe\\meapet-ipc-'+endpoint);
    s.on('error',()=>{});
    try {await once(s,'connect');return s;} catch{s.destroy();return null;}
  },35000);
  const frames=[];
  const lines=createInterface({input:socket}).on('line',line=>frames.push(JSON.parse(line)));
  let seq=0;
  function send(cmd,params={}) {
    socket.write(JSON.stringify({id:++seq,sent_unix_nanos:1,cmd,...params})+'\n');
    return seq;
  }
  return {
    frames,
    async petState() {
      assert.equal(mode,'appearance');
      const id=send('get_state');
      const r=await until('pet snapshot',()=>frames.find(f=>f.id===id));
      assert(r.state?.render_mode && r.state?.window_size,'missing renderer state');
      return r.state;
    },
    async request(cmd,params={}) {
      assert(['get_timeline','get_config','get_memory_overview','get_growth','list_memories','list_plugins'].includes(cmd) ||
        (cmd==='skill_task' && ['list','status','chat_state','chat_tool_state','chat_tool_audit'].includes(params.request?.action)),
        'test bus is read-only');
      assert(!('cmd' in params) && !('id' in params));
      const id=send(cmd,params);
      const r=await until(cmd,()=>frames.find(f=>f.id===id));
      assert.equal(r.ok,true,r.detail);
      return r.payload;
    },
    async turns() {
      const id=send('get_timeline',{limit:20});
      const r=await until('timeline reply',()=>frames.find(f=>f.id===id));
      assert.equal(r.ok,true,r.detail);
      return r.payload.turns;
    },
    shutdown() {
      lines.close();
      if(!socket.destroyed) {send('shutdown');socket.end();}
    }
  };
}

const field=(s,key)=>s.controls?.find(c=>c.key===key);
const body=s=>s.controls?.filter(c=>!c.key.startsWith('nav.')).map(c=>c.label).join('\n')||'';
const nav=['chat','growth','memory','tools','tasks','plugins','settings','doctor'];
async function view(name,predicate,timeout) {
  return until(name,async()=>{
    const s=await probe('state');
    if(!s.ready) return;
    assert(!s.dialog,'Unexpected modal prompt at '+name);
    last=s;
    return predicate(s)?s:null;
  },timeout);
}
async function click(key) {
  await view('active '+key,s=>field(s,key)?.enabled);
  await probe('click',key);
  await wait(100);
}
async function edit(key,text) {
  await view('editable '+key,s=>field(s,key)?.enabled);
  await probe('edit',text,key);
  await view('draft changed '+key,s=>field(s,key)?.label.replaceAll('\r\n','\n')===text.replaceAll('\r\n','\n'));
  await wait(70);
}
async function select(key,index) {
  await view('selector '+key,s=>field(s,key)?.enabled);
  await probe('select',index,key);
  await wait(120);
}
async function snap(name) {
  await wait(160);
  const shot=await probe('capture',name);
  assert(shot.width>250 && shot.height>250 && shot.colors>4);
  console.log('PNG',name,shot.width+'x'+shot.height,'mean',Math.round(shot.brightness));
  return shot;
}
async function tree() {
  const info=await probe('tree');
  assert(info.pid>0 && info.pid===last.panelPid);
  assert.deepEqual(info.children.filter(n=>n==='meapet-native-panel.exe'),['meapet-native-panel.exe']);
  assert(!info.children.includes('meapet-panel.exe'));
  assert(!info.children.some(n=>/webview|chrome|cef|msedge|electron/i.test(n)));
}
const editor=s=>field(s,'composer');
async function draft(text) {
  await view('composer ready',s=>editor(s)?.enabled);
  await probe('draft',text);
  return view('draft in native EDIT',s=>editor(s)?.label===text);
}
async function chat(text,withImage=false,rejected=false) {
  await draft(text);
  if(withImage) {
    await click('attach');
    await until('native file picker',async()=>(await probe('state')).dialog);
    await probe('choose');
    await until('file selection returned',async()=>{
      const s=await probe('state');
      return s.ready&&!s.dialog;
    });
    await view('attachment chip',s=>editor(s)?.label===text && /synthetic\.png|已附|已选.*图|1 张图片/.test(body(s)));
    const preview=await snap(rejected?'chat-retry-input':'chat-attachment');
    assert(preview.red>=4 && preview.blue>=4,'red/blue synthetic thumbnail missing from draft');
  }
  const offset=bus.frames.length, before=calls.length;
  await click('send');
  const terminal=await until('turn finished',()=>bus.frames.slice(offset).find(f=>
    ['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)),25000);
  assert.equal(terminal.event_kind,rejected?'turn_failed':'turn_finished',terminal.payload.safe_message);
  assert.equal(bus.frames.slice(offset).filter(f=>f.event_kind==='turn_started').length,1);
  assert.equal(calls.length,before+1,'exactly one model call');
  const call=calls.at(-1);
  assert(call.content.includes(text));
  assert.equal(call.images.length,withImage?1:0);
  if(withImage) assert(Buffer.from(call.images[0],'base64').equals(png),'wrong synthetic image');
  if(rejected) {
    await view('failed image draft restored',s=>editor(s)?.label===text && field(s,'detach.0') &&
      field(s,'send')?.label==='重试' && /保留/.test(field(s,'nav.feedback')?.label));
    await snap('chat-failure-retained');
    console.log('PASS simulated loopback failure retained native draft, image and retry action');
    return;
  }
  const turn=(await bus.turns()).find(t=>t.turn_id===terminal.payload.turn_id);
  assert.equal(turn?.user_text,text);
  if(withImage) {
    assert.deepEqual(turn.file_attachments.map(f=>f.file_name),['synthetic.png']);
    assert(!JSON.stringify(turn).includes('iVBOR'),'timeline stored image bytes');
  }
  await view('visible user and assistant response',s=>editor(s)?.label==='' &&
    body(s).includes(text) && body(s).split(reply).length-1>=before+1 && !field(s,'detach.0'));
  console.log('PASS',withImage?'Win32 image picker, real PNG delivery and metadata-only history':'native edit, verified panel, streaming chat and timeline');
}
async function localTool() {
  const offset=bus.frames.length, before=calls.length;
  const history=await bus.turns();
  await draft('帮我把这段文字转大写：native_answer_308');
  await click('send');
  await view('natural in-process text tool response',s=>editor(s)?.label==='' && body(s).includes('NATIVE_ANSWER_308'));
  assert(!bus.frames.slice(offset).some(f=>f.event_kind==='turn_started'));
  assert.equal(calls.length,before);
  assert.deepEqual(await bus.turns(),history,'local tool output persisted in regular chat');
  await snap('local-tool-reply');
  console.log('PASS natural built-in uppercase request without a model, external tool or saved chat');
}
async function priorities() {
  const names=['文字','视觉','听力','工具调用','视频理解'];
  const first=(s,id)=>field(s,'model.use.'+id)?.label.startsWith('1. ');
  const select=async index=>{
    await probe('category',index);
    return view('model priority '+names[index],s=>field(s,'model.kind')?.label===names[index] &&
      body(s).includes('通道尚未接入')===[2,4].includes(index));
  };
  await select(1);
  await click('model.up.spare');
  await view('move spare within vision only',s=>first(s,'spare'));
  for(const index of [0,2,3,4,1]) {
    const state=await select(index);
    assert(first(state,index===1?'spare':'fixture'),'category order leaked into '+names[index]);
    assert(field(state,'model.use.spare').label.includes('未启用'));
  }
  await snap('model-vision-priority');
  await click('model.up.fixture');
  await view('restored vision priority',s=>first(s,'fixture'));
  await select(0);
  console.log('PASS native five-way capability selector, independent ordering and disabled model preference');
}
async function pages() {
  await click('nav.tools');
  const empty=s=>field(s,'basic')?.label==='展开基础能力 · 5' && /还没有保存的工具/.test(body(s)) &&
    !s.controls.some(c=>c.key.startsWith('skill_')) && !/退款余额|逐行去重|整数求和|清理首尾空白|文本转大写/.test(body(s));
  await view('basic tools start folded on a clean profile',empty);
  await snap('tools-empty');
  await click('basic');
  await view('built-in tools',s=>s.controls.filter(c=>c.key.startsWith('skill_')).length===5);
  await snap('tools');
  await click('basic');
  await view('basic tools folded again',empty);
  await click('nav.plugins');
  const plugins=await view('plugin inventory',s=>field(s,'install') && /已安装/.test(body(s)) && field(s,'inspect_claude-code'));
  assert(field(plugins,'inspect_antigravity') && !field(plugins,'inspect_gemini') && !/Gemini CLI/i.test(body(plugins)));
  await snap('plugins');
  await click('nav.theme');
  await probe('narrow');
  // SetWindowPos can be observed before the child control positions settle.
  // Confirm the compact navigation has landed, then independently assert
  // bounds for each action (including the ones below the fold).
  const narrow=s=>s.width<=400*s.dpi/96 && field(s,'nav.chat')?.w<=90*s.dpi/96;
  const checkWidths=(state,keys)=>{
    for(const key of keys) {
      const c=field(state,key);
      assert(c && c.w>0 && c.x>=0 && c.x+c.w<=state.width,
        'narrow control clipped '+key+' x='+c?.x+' w='+c?.w+' available='+state.width);
    }
  };
  checkWidths(await view('narrow plugins',s=>narrow(s) && field(s,'install')),['all','connectors','appearance','mcp','permissions','pet','install']);
  await snap('plugins-narrow');
  await click('nav.tools');
  checkWidths(await view('narrow tools',s=>narrow(s) && empty(s)),['manage','plugins','refresh','basic']);
  await snap('tools-narrow');
  await probe('wide');
  await view('restored tools',s=>s.width>=900*s.dpi/96 && field(s,'nav.chat')?.w>90*s.dpi/96 && empty(s));
  await click('nav.theme');
  console.log('PASS basic tools hidden by default, explicit disclosure only, empty tools and plugins readable at narrow width');
  await click('nav.chat');
  await view('in-memory tool answer retained across pages',s=>body(s).includes('NATIVE_ANSWER_308'));
  await click('chat.models');
  await click('route.manage');
  await view('model priority list',s=>field(s,'model.kind') && /loopback/.test(body(s)) && /未启用/.test(body(s)));
  await snap('model-list');
  await priorities();
  await click('model.pick.fixture');
  await view('model preferences',s=>['chat','vision','hearing','tools','video'].every(k=>field(s,'model.cap.'+k)));
  await snap('model-info');
  await click('nav.back');
  await view('return to chat',s=>editor(s));
  if(field(last,'route.manage')) await click('chat.models');
  await click('nav.memory');
  await view('two turns in memory',s=>field(s,'consolidate') && /待整理对话\s*4\s*条/.test(body(s)));
  await snap('memory');
  await click('nav.tasks');
  await view('task page',s=>/暂无|还没有|任务记录|当前没有|待处理|没有.*任务/.test(body(s)));
  await snap('tasks');
  await click('nav.settings');
  await view('seven settings pages',s=>['models','tools','pet','audio','privacy','messages','checks'].every(k=>field(s,'group_'+k)));
  await snap('settings');
  await click('nav.doctor');
  await view('diagnostics',s=>field(s,'retry') && field(s,'expand'));
  await snap('diagnostics');
  console.log('PASS native tools, empty learned skills, connector catalog, model controls, memory, tasks, settings and diagnostics');
}
async function exercise(round) {
  await until('isolated pet',()=>probe('pet'));
  if(mode==='appearance') return extension({dir,probe,bus,calls,round,until});
  await probe('double');
  await until('floating input',()=>probe('float'));
  if(smoke) {
    await probe('handoff','/compact');
    await until('quick editor kept the pending operation',()=>probe('waiting'));
    assert.equal(calls.length,0);
  }
  await probe('panel');
  await view('native chat and navigation',s=>editor(s) && field(s,'send') &&
    field(s,'nav.connection')?.label==='IPC 已连接' && nav.every(k=>field(s,'nav.'+k)),25000);
  await tree();
  if(round===1) assert.equal((await bus.turns()).length,0);
  if(smoke) {
    await view('transferred quick editor material',s=>editor(s)?.label==='/compact');
    assert.equal(calls.length,0);
    console.log('PASS quick editor kept an unsent management request and transferred it to the authenticated panel');
  }
  console.log('PASS pet double-click, floating input, native panel, no WebView child or modules');
  if(extension) {
    await extension({dir,probe,view,field,body,click,snap,edit,select,bus,calls,until,draft,round,strata,chat});
    await tree();
    assert(!mockError);
    return;
  }
  await chat('今天过得怎么样 NATIVE_HELLO_2');
  const baseline=await snap('chat-default');
  await click('nav.theme');
  const alternate=await snap('chat-alternate');
  assert(Math.abs(baseline.brightness-alternate.brightness)>30,'theme did not change client colors');
  const darkFirst=baseline.brightness<alternate.brightness;
  console.log('PASS separate dark and light themes, default',darkFirst?'dark':'light');
  const held='草稿保留 NATIVE_KEEP_3';
  await draft(held);
  await click('nav.growth');
  await view('actual affection',s=>/好感度\s*\d+\s*\/\s*100/.test(body(s)));
  await snap('growth');
  await click('nav.chat');
  await view('retained draft after navigation',s=>editor(s)?.label===held);
  await probe('narrow');
  const compact=await view('narrow layout',s=>s.width<=400*s.dpi/96 && field(s,'nav.chat')?.w<=90*s.dpi/96 &&
    editor(s)?.label===held && field(s,'send'));
  for(const key of ['composer','send','attach',...nav.map(k=>'nav.'+k)]) {
    const c=field(compact,key);
    assert(c && c.w>0 && c.h>0 && c.x>=0 && c.x+c.w<=compact.width && c.y>=0 && c.y+c.h<=compact.height,'clipped '+key);
  }
  const narrow=await snap('chat-narrow');
  assert(narrow.width<baseline.width);
  await probe('wide');
  await view('restored width',s=>s.width>=900*s.dpi/96 && field(s,'nav.chat')?.w>90*s.dpi/96 && editor(s)?.label===held);
  await click('nav.theme');
  console.log('PASS narrow native controls, navigation and draft preservation');
  if(!smoke) {
    await chat('这张图用了哪些颜色 NATIVE_IMAGE_7',true);
    const sent=await snap('chat-image-reply');
    assert(sent.red>=4 && sent.blue>=4,'sent image bubble did not render the RGB fixture');
    await localTool();
    await pages();
    await click('nav.chat');
    await chat('本轮失败保留图片 NATIVE_FAIL_8',true,true);
  }
  await tree();
  assert.equal(calls.length,smoke?1:3,'unexpected model invocation');
  assert(!mockError);
  const cfg=JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  assert(!cfg.tts.enabled && !cfg.voice_input.enabled && !cfg.vision.enabled && !cfg.model_router.models[1].authorized);
  console.log('PASS no unexpected inference, grant or browser runtime');
}
async function start(round) {
  endpoint='native-'+randomUUID();
  child=probe=bus=last=undefined;
  const logName=mode==='appearance' && round>2?'appearance-'+round+'.log':round===1?'test.log':'restart.log';
  const log=fs.openSync(path.join(dir,logName),'wx');
  try {
    // Round one prepares a portable synthetic profile. Round two exercises
    // the real upgrade shortcut arguments on that profile, never a user path.
    const portable=mode==='extended';
    const data=portable && round===2 ? ['--existing-profile',dir] :
      ['--config','config.json','--db',portable?'mea_memory.db':'memory.db'];
    child=spawn(path.join(dir,'meapet-desktop.exe'),['--no-audio',...data,
      '--ipc-endpoint',endpoint,...(smoke?[]:['--panel-bin',path.join(dir,'meapet-native-panel.exe')]),'--exit-after-ms',strata?'900000':'180000'],
      {cwd:dir,windowsHide:true,env:childEnv,stdio:['ignore',log,log]});
    await once(child,'spawn');
  } finally {fs.closeSync(log);}
  bus=await connect();
  probe=await commands();
  await exercise(round);
  if(mode==='extended' && round===2) {
    assert(fs.existsSync(path.join(dir,'.meapet-profile.lock')));
    assert(!fs.existsSync(path.join(dir,'memory.db')));
    console.log('PASS real existing-profile startup and native panel reopened the synthetic portable database');
  }
}
let setup,extension,cleanup,appearance,failed=false;
try {
  if(mode==='extended'||strata) {
    ({setupNativeExtended:setup,exerciseNativeExtended:extension}=await import('./test-native-extended.mjs'));
  } else if(mode==='mcp') {
    ({setupNativeMcp:setup,exerciseNativeMcp:extension}=await import('./test-native-mcp.mjs'));
  } else if(mode==='tasks') {
    ({setupNativeTasks:setup,exerciseNativeTasks:extension}=await import('./test-native-tasks.mjs'));
  } else if(mode==='flow') {
    extension=flow.exerciseNativeFlow;
  } else if(mode==='appearance') {
    appearance=await import('./test-native-appearance.mjs');
    ({setupNativeAppearance:setup,exerciseNativeAppearance:extension}=appearance);
  }
  if(!smoke && mode!=='full') assert.equal(typeof extension,'function');
  if(!strata) {
    fixture.listen(0,'127.0.0.1');
    await once(fixture,'listening');
  }
  cleanup=await profile();
  await start(1);
  const rounds=appearance?.appearanceRounds??(mode==='extended'?2:1);
  for(let round=2;round<=rounds;round++) {
    // Retained handles, not a PID search: both processes must exit before
    // the same temporary configuration can be read by a second instance.
    bus.shutdown();
    assert.equal(await probe('stopped'),true,'previous panel or desktop still has this test profile open');
    await probe.close();
    probe=undefined;
    assert.equal(child.exitCode,0);
    appearance?.prepareAppearanceRestart(dir,round);
    await start(round);
  }
} catch(e) {
  failed=true;
  if(last) console.error('Last native controls:',last.controls.map(c=>c.key).filter(Boolean).join(', '));
  if(mode!=='appearance' && probe && child?.exitCode===null && child.signalCode===null) {
    const info=await probe('modal').catch(()=>null);
    if(info?.count) console.error('Test panel modal flags',JSON.stringify(info));
  }
  throw e;
} finally {
  try {
    if(child?.pid && child.exitCode===null && child.signalCode===null) {
      const exit=once(child,'exit');
      bus?.shutdown();
      let timer;
      try {
        const ended=await Promise.race([exit,new Promise(resolve=>{timer=setTimeout(()=>resolve(null),8000);})]);
        if(!ended && child.exitCode===null && child.signalCode===null) {
          if(child.kill()) await Promise.race([exit,new Promise(resolve=>{timer=setTimeout(resolve,4000);})]);
          if(!failed) throw Error('Desktop missed graceful shutdown');
        }
        else if(ended && !failed) assert.equal(ended[0],0,'unexpected desktop exit');
      } finally {clearTimeout(timer);}
    }
    if(failed && probe && child?.pid && (child.exitCode!==null || child.signalCode!==null) && last?.panelPid &&
      same(path.dirname(dir),lab) && same(fs.realpathSync.native(dir),dir) &&
      /^mea-native-[A-Za-z0-9_-]{6}$/.test(path.basename(dir))) {
      const removed=await probe('orphan',last.panelPid).catch(()=>false);
      if(removed) console.log('Closed the orphaned modal panel of this failed test only');
    }
  } finally {
    try {
      await probe?.close();
    } catch(e) {
      if(!failed) throw e;
      console.error('Probe cleanup failed after the test failure');
    } finally {
      if(fixture.listening) {
        fixture.closeAllConnections();
        fixture.close();
      }
      if(typeof cleanup==='function') await cleanup();
    }
  }
}
