// Imported by test-desktop-actions.mjs. Never run on the interactive desktop.
// The probe accepts no window handle, executable path, keystroke script or arbitrary file.
import assert from 'node:assert/strict';
import {ChildProcess, execFileSync, spawn} from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as wait} from 'node:timers/promises';
import {crc32, deflateSync} from 'node:zlib';

const root=path.resolve(import.meta.dirname,'../../.dev');
const probeScript=path.join(import.meta.dirname,'test-pet-input.ps1');
const args=['-NoProfile','-NonInteractive','-File',probeScript];
const same=(a,b)=>path.relative(a,b)==='';
let lab,seeded;
function interpreter() {
  assert.equal(process.platform,'win32');
  assert(process.argv.includes('--trayless'),'Private desktop only');
  assert(process.env.TEMP && same(root,process.env.TEMP),'Set TEMP to the project .dev directory');
  assert(same(root,fs.realpathSync.native(root)),'Refusing redirected test root');
  return path.join(process.env.SystemRoot,'System32/WindowsPowerShell/v1.0/powershell.exe');
}
function helperOptions(cwd) {
  return {cwd,windowsHide:true,env:{...process.env,TMP:root,TEMP:root}};
}
function temporary(dir) {
  assert(same(path.dirname(dir),root) && /^mea-actions-[A-Za-z0-9_-]{6}$/.test(path.basename(dir)));
  assert(same(dir,fs.realpathSync.native(dir)) && !fs.lstatSync(dir).isSymbolicLink());
}
function verifyChild(dir,child) {
  temporary(dir);
  assert(child instanceof ChildProcess && child.pid>0 && child.exitCode===null && child.signalCode===null);
  const exe=path.join(dir,'meapet-desktop.exe');
  assert(same(exe,child.spawnfile) && same(exe,fs.realpathSync.native(exe)));
  const arg=k=>child.spawnargs[child.spawnargs.indexOf(k)+1];
  assert.equal(arg('--config'),'config.json');
  assert.equal(arg('--db'),'memory.db');
  assert(same(arg('--panel-bin'),path.join(dir,'meapet-native-panel.exe')));
  assert.match(arg('--ipc-endpoint'),/^actions-[0-9a-f-]{36}$/i);
}
function privateDesktop() {
  const result=execFileSync(interpreter(),args,{...helperOptions(root),
    encoding:'utf8',stdio:['ignore','pipe','inherit'],timeout:20000});
  const info=JSON.parse(result.trim());
  assert.match(info.desktop,/^MeaSuite[0-9a-f]{32}$/i);
  assert.equal(info.work?.length,4);
  assert(info.work.every(Number.isInteger));
  return info;
}
// Call before the fixture server, config, desktop or panel is started.
export async function assertPetInputLab() {
  assert(process.argv.includes('--project-task=pet-input'));
  assert(process.argv.slice(3).every(a=>a==='--trayless'||a==='--project-task=pet-input'));
  lab=privateDesktop();
}

export function seedPetEdge(dir) {
  assert(lab && !seeded,'Missing private desktop preflight');
  temporary(dir);
  const [x,y]=lab.work;
  fs.writeFileSync(path.join(dir,'pet_window_state.json'),
    JSON.stringify({x,y,size_factor:1,standby_click_through:false}),{flag:'wx'});
  seeded=dir;
}

async function withProbe({dir,child},run) {
  verifyChild(dir,child);
  const info=lab || privateDesktop();
  const ps=spawn(interpreter(),[...args,'-DesktopPid',String(child.pid),'-DesktopName',info.desktop],
    {...helperOptions(dir),stdio:['pipe','pipe','inherit']});
  const lines=createInterface({input:ps.stdout,crlfDelay:Infinity})[Symbol.asyncIterator]();
  const done=new Promise((resolve,reject)=>{
    ps.once('exit',resolve);
    ps.once('error',reject);
  });
  ps.stdin.on('error',()=>{}); // A rejected helper closes both ends.
  async function reply() {
    let timer;
    try {
      const line=await Promise.race([lines.next(),new Promise((_,reject)=>{
        timer=setTimeout(()=>reject(Error('Private pet probe did not answer')),15000);
      })]);
      assert(!line.done,'Private pet probe refused the operation');
      return JSON.parse(line.value);
    } finally {clearTimeout(timer);}
  }
  try {
    assert.equal((await reply()).ready,true);
    await run(async (op='state',value='')=>{
      assert.equal(child.exitCode,null);
      assert.equal(child.signalCode,null);
      ps.stdin.write(JSON.stringify({op,value})+'\n');
      return reply();
    });
  } finally {
    ps.stdin.end();
    assert.equal(await done,0,'Private pet probe exited abnormally');
  }
}

// For older builds double-pet still opens the panel directly. Newer builds
// expose the same full panel behind the floating chat's panel button.
export async function openFromFloat({child,win,dir,until}) {
  verifyChild(dir,child);
  if ((await win.act()).panel) return;
  await withProbe({dir,child},async probe=>{
    const mode=await until('floating input or legacy panel',async()=>{
      if ((await win.act()).panel) return 'panel';
      return (await probe()).ready?'float':null;
    });
    if (mode==='float') await probe('panel');
  });
}

function syntheticPng() {
  const chunk=(tag,bytes)=>{
    const data=Buffer.concat([Buffer.from(tag,'ascii'),bytes]);
    const size=Buffer.alloc(4),check=Buffer.alloc(4);
    size.writeUInt32BE(bytes.length);
    check.writeUInt32BE(crc32(data));
    return Buffer.concat([size,data,check]);
  };
  const header=Buffer.alloc(13);
  header.writeUInt32BE(32,0);
  header.writeUInt32BE(32,4);
  header[8]=8;
  header[9]=2;
  const rgb=Buffer.alloc(32*97);
  for(let y=0;y<32;y++) for(let x=0;x<32;x++) rgb[y*97+3*x+3]=255;
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'),chunk('IHDR',header),
    chunk('IDAT',deflateSync(rgb)),chunk('IEND',Buffer.alloc(0))]);
}

export async function exercisePetInput({dir,child,win,bus,until,calls,images,latest}) {
  assert(lab && seeded===dir,'Missing fresh private fixture');
  verifyChild(dir,child);
  const cfg=JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  assert.equal(cfg.llm.mode,'direct');
  assert.equal(cfg.model_router.models.length,1);
  const [only]=cfg.model_router.models;
  assert.equal(only.model,'loopback');
  assert.equal(only.api_base,cfg.llm.direct.api_base);
  assert.match(only.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert.equal(cfg.voice_input.enabled,false);
  assert.equal(cfg.tts.enabled,false);
  assert.equal(cfg.memory.enabled,false);
  await withProbe({dir,child},async probe=>{
    const browse=async(label,test)=>until(label,async()=>{
      const s=await probe();
      return test(s)?s:null;
    });
    const floating=async()=>{
      assert.equal((await win.act()).panels,0,'Quick chat should not start the panel');
      assert(await win.act('double-pet'),'Pet hit testing rejected both clicks');
      const s=await browse('floating input focused',v=>v.visible && v.ready && v.focus);
      assert.equal((await win.act()).panels,0);
      return s;
    };
    const hidden=()=>browse('floating input hidden',s=>!s.visible);
    const text=async value=>{
      await probe('set',value);
      await browse('test draft accepted',s=>s.text===value);
    };
    const submit=async(value,op='enter')=>{
      const start=bus.frames.length,before=calls();
      await probe(op);
      const finished=await bus.event('turn_finished',start);
      const events=bus.frames.slice(start);
      const started=events.filter(f=>f.event_kind==='turn_started');
      assert.equal(started.length,1);
      assert.equal(started[0].payload.turn_id,finished.turn_id);
      assert.equal(started[0].payload.user_text,value);
      assert.equal(calls(),before+1);
      assert(latest().includes(value));
      const reply=events.filter(f=>f.event_kind==='bubble_finalize'&&f.payload.turn_id===finished.turn_id);
      assert.equal(reply.map(f=>f.payload.segment.display_text).join(''),'第一段，记得保存文件。第二段，早点休息吧。');
      await until('actual pet bubble visible',async()=>(await win.act()).bubble,3500);
      await hidden();
      assert.equal((await win.act()).panels,0);
      return finished.turn_id;
    };
    const first=await floating();
    const [x,y,r,b]=first.box;
    const [left,top,right,bottom]=first.work;
    assert(Math.abs(first.pet[0]-left)<=4 && Math.abs(first.pet[1]-top)<=4,'Seeded pet must sit at upper left');
    assert(r>x && b>y && x>=left && y>=top && r<=right && b<=bottom,'Float must stay in work area');
    console.log('PASS private desktop double-click opened a focused native editor without panel, corner bounds',first.box,first.work);

    const sample='小窗中文测试 PET_808';
    const begin=bus.frames.length;
    await text(sample);
    await probe('ime-on');
    await probe('enter');
    await wait(400);
    assert.equal((await probe()).text,sample);
    assert.equal(calls(),0);
    await probe('ime-off');
    await probe('escape');
    await hidden();
    assert(!bus.frames.slice(begin).some(f=>f.event_kind==='turn_started'));
    assert.equal((await floating()).text,sample);
    const id=await submit(sample);
    const recorded=(await bus.request('get_timeline',{limit:10})).payload.turns.find(t=>t.turn_id===id);
    assert.equal(recorded?.user_text,sample);
    console.log('PASS simulated IME composition Enter suppressed, Escape kept draft, Enter submitted exactly once, real bubble and history');

    const after=await floating();
    assert.equal(after.text,'');
    const failure='PET_DRAFT_FAIL_909';
    const start=bus.frames.length;
    await text(failure);
    await probe('send');
    await bus.event('turn_failed',start);
    await browse('failed draft restored',s=>s.visible && s.ready && s.text===failure);
    assert.equal((await win.act()).panels,0);
    console.log('PASS fixture HTTP failure restored the submitted draft in the floating editor');

    if(after.photo) {
      await text('小窗合成图片 PET_PHOTO_809');
      const file='pet-fixture.png';
      fs.writeFileSync(path.join(dir,file),syntheticPng(),{flag:'wx'});
      const choose=async()=>{
        await probe('photo');
        await browse('private pet image picker',s=>s.picker);
        await probe('choose-photo');
        await browse('test PNG attached',s=>!s.picker && s.removable);
      };
      await choose();
      await probe('remove');
      await browse('attachment removed',s=>!s.removable);
      await choose();
      const count=images();
      const imageId=await submit('小窗合成图片 PET_PHOTO_809','send');
      assert.equal(images(),count+1);
      const sent=(await bus.request('get_timeline',{limit:10})).payload.turns.find(t=>t.turn_id===imageId);
      assert.deepEqual(sent?.file_attachments?.map(f=>f.file_name),[file]);
      assert(!JSON.stringify(sent).includes('iVBOR'));
      console.log('PASS synthetic PNG picked, removed, reattached and submitted to loopback; metadata only in timeline');
    } else {
      console.log('SKIP image picker absent in this build');
      await probe('escape');
      await hidden();
    }

    await probe('menu');
    await browse('native pet menu',s=>s.menu);
    await probe('dismiss-menu');
    await browse('native pet menu dismissed',s=>!s.menu);
    await floating();
    await probe('panel');
    await until('original full panel',async()=>{
      const s=await win.act();
      return s.panel && s.panels===1;
    },30000);
    console.log('PASS native right-click menu opened and dismissed; quick-chat panel button opened a single original panel');
  });
}
