// Only loaded by scripts/test-native-isolated.ps1 -Mode appearance.
// No screenshots. Optional SDK models are passed by explicit local path only;
// never enumerate, duplicate, export or render a captured image of those files.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {setTimeout as wait} from 'node:timers/promises';
import {crc32,deflateSync} from 'node:zlib';

const lab=path.resolve(import.meta.dirname,'../../.dev');
const same=(left,right)=>typeof left==='string' && typeof right==='string' && path.relative(left,right)==='';
const requested=process.env.MEAPET_TEST_LIVE2D_MODEL||'';
export const appearanceRounds=requested?6:3;
const files={image:'synthetic.png',portrait:'立绘 fixture.webp',damaged:'broken-appearance.png',prefs:'appearance.local.json',window:'pet_window_state.json'};
const badModels={4:'missing.model3.json',5:'broken.model3.json',6:'unreadable.model3.json'};
const commands={png:2040,model:2041,recallImage:2042,recallModel:2043,plugin:2044,standard:2011,larger:2012};
let first;
function guard(dir) {
  assert(process.argv.includes('--appearance') && same(path.dirname(dir),lab) &&
    same(fs.realpathSync.native(dir),dir) && /^mea-native-[\w-]{6}$/.test(path.basename(dir)));
}
function visible({rect,work}) {
  // Compare the actual Win32 bounds to the work area. Oversized dimensions
  // must be anchored at the work-area origin rather than slipping offscreen.
  const [x,y,w,h]=rect,[left,top,right,bottom]=work;
  assert(right>left && bottom>top && w>0 && h>0 && x>=left && y>=top &&
    x<=Math.max(left,right-w) && y<=Math.max(top,bottom-h),
    'Pet is out of its monitor work area '+JSON.stringify({rect,work}));
}

// Called only after the preceding temporary process and probe both exited.
// The only file replaced is the temporary test profile's own setting, never
// the referenced model. The failures use made-up paths under the test root.
export function prepareAppearanceRestart(dir,round) {
  guard(dir);
  if(round<4) return;
  assert(requested && first?.live && Object.hasOwn(badModels,round));
  const target=path.join(dir,files.prefs);
  assert(fs.lstatSync(target).isFile() && same(fs.realpathSync.native(target),target));
  const previous=JSON.parse(fs.readFileSync(target,'utf8'));
  assert(previous.mode==='live2d' && same(previous.sprite,path.join(dir,files.image)) &&
    same(previous.model,round===4?requested:path.join(dir,badModels[round-1])),'unexpected test restart state');
  const model=path.join(dir,badModels[round]);
  assert(!fs.existsSync(model) && !same(model,requested));
  if(round===5) fs.writeFileSync(model,'{"Version":3,"FileReferences":',{flag:'wx'});
  if(round===6) {
    // Valid JSON and local references, unusable test bytes. Reach the real
    // native loader's failure path without modifying any licensed resource.
    fs.writeFileSync(path.join(dir,'not-a-model.moc3'),'Not a Cubism model',{flag:'wx'});
    fs.writeFileSync(model,JSON.stringify({Version:3,FileReferences:{
      Moc:'not-a-model.moc3',Textures:[files.image]
    }}),{flag:'wx'});
  }
  const tmp=target+'.test-'+round;
  fs.writeFileSync(tmp,JSON.stringify({...previous,model}),{flag:'wx'});
  fs.renameSync(tmp,target);
}
function geometry() {
  // A simple gray rectangle with an ample transparent margin on every side.
  // Distinct 3:2 dimensions and an alpha-testable border distinguish it from
  // an opaque square without capturing any pixels from a screen or window.
  const w=192,h=128,stride=w*4+1;
  const raw=Buffer.alloc(stride*h);
  for(let y=18;y<h-18;y++) for(let x=24;x<w-24;x++) {
    const i=y*stride+x*4+1;
    raw[i]=raw[i+1]=raw[i+2]=(x<37||y<31)?155:95;
    raw[i+3]=255;
  }
  const head=Buffer.alloc(13);
  head.writeUInt32BE(w,0);
  head.writeUInt32BE(h,4);
  head[8]=8;
  head[9]=6;
  const chunk=(name,data)=>{
    const bytes=Buffer.concat([Buffer.from(name),data]);
    const len=Buffer.alloc(4),crc=Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    crc.writeUInt32BE(crc32(bytes));
    return Buffer.concat([len,bytes,crc]);
  };
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'),chunk('IHDR',head),
    chunk('IDAT',deflateSync(raw)),chunk('IEND',Buffer.alloc(0))]);
}
export function setupNativeAppearance({dir,cfg,childEnv}) {
  guard(dir);
  if(requested) {
    // No discovery. Explicitly supplied, licensed local test model only.
    let ok=false;
    try {
      ok=/^[A-Za-z]:\\[^:]+\.model3\.json$/i.test(requested) && requested.length<=500 &&
        fs.lstatSync(requested).isFile() && same(fs.realpathSync.native(requested),requested);
    } catch { /* keep personal paths out of diagnostic messages */ }
    assert(ok,'Expected an explicit local licensed SDK test model');
  }
  for(const key of ['HOME','USERPROFILE','APPDATA','LOCALAPPDATA','TEMP','TMP']) assert.equal(childEnv[key],dir);
  assert(!cfg.voice_input.enabled && !cfg.tts.enabled && !cfg.vision.enabled);
  cfg.memory={enabled:false};
  cfg.display={size_factor:1,scale:1};
  // Test process is never given an SDK path by the environment. It receives
  // a selection solely via the private native file picker.
  assert(!childEnv.MEAPET_TEST_LIVE2D_MODEL);
  assert(!fs.existsSync(path.join(dir,files.prefs)));
  const write=(key,bytes)=>fs.writeFileSync(path.join(dir,files[key]),bytes,{flag:'wx'});
  const bytes=geometry();
  write('image',bytes);
  // Lossless 80x120 WebP. A synthetic translucent 56x80 gray rectangle
  // surrounded by a transparent border. No reference art or external codec.
  if(!requested) write('portrait',Buffer.from('UklGRjIAAABXRUJQVlA4TCYAAAAvT8AdEA8wgAM4gFMe8FDTNhJzDI4/y2fQ97pE9H8C0EfRkn+hjQ==','base64'));
  write('damaged',bytes.subarray(0,40));
  write('window',JSON.stringify({x:144,y:112,size_factor:1,standby_click_through:false}));
}

export async function exerciseNativeAppearance({dir,probe,bus,calls,until,round}) {
  guard(dir);
  assert(Number.isInteger(round) && round>=1 && round<=appearanceRounds);
  const selected=path.join(dir,files.image);
  const stateFile=path.join(dir,files.prefs);
  const read=()=>{
    if(!fs.existsSync(stateFile)) return null;
    assert(fs.lstatSync(stateFile).isFile() && same(fs.realpathSync.native(stateFile),stateFile));
    return JSON.parse(fs.readFileSync(stateFile,'utf8'));
  };
  const state=()=>probe('appearance-state');
  const matches=(choice,mode)=>choice?.mode===mode && same(choice.sprite,selected);
  const loaded=async (label,mode,ok)=>{
    return until(label,async()=>{
      const ui=await state();
      if(ui.dialogs || ui.menu) return;
      const snap=await bus.petState();
      const rect=[...snap.window_pos,...snap.window_size];
      if(snap.render_mode!==mode || rect.some((v,i)=>v!==ui.bounds[i]) || rect[2]<=0 || rect[3]<=0) return;
      const info={rect,work:ui.work,scale:snap.size_factor,prefs:read()};
      if(ok(info)) return info;
    },mode==='live2d'?55000:18000);
  };
  const square=async factor=>{
    const data=await loaded('opaque gray fallback','sprite',s=>s.scale===factor && s.rect[2]===s.rect[3]);
    assert.deepEqual(await probe('appearance-shape'),{center:1,corner:1},'opaque plugin placeholder expected');
    return data;
  };
  const image=async factor=>{
    const data=await loaded('selected transparent sprite','sprite',s=>s.scale===factor &&
      Math.abs(2*s.rect[2]-3*s.rect[3])<=2 && matches(s.prefs,'sprite'));
    assert.deepEqual(await probe('appearance-shape'),{center:1,corner:-1},'expected HTCLIENT center and HTTRANSPARENT corner');
    return data;
  };
  const portrait=async()=>{
    const data=await loaded('selected vertical WebP','sprite',s=>s.scale===1 &&
      Math.abs(3*s.rect[2]-2*s.rect[3])<=2 && s.prefs?.mode==='sprite' &&
      same(s.prefs.sprite,path.join(dir,files.portrait)) && !s.prefs.model);
    visible(data);
    assert.deepEqual(await probe('appearance-shape'),{center:1,corner:-1});
    return data;
  };
  const live=async(factor=1.25)=>{
    // First-use driver shader compilation can exceed the normal IPC deadline.
    // Wait for the host's first-frame commit, then require a real live snapshot.
    await until('first Live2D frame committed',()=>matches(read(),'live2d'),55000);
    const data=await loaded('selected SDK model','live2d',s=>matches(s.prefs,'live2d') &&
      same(s.prefs.model,requested) && s.scale===factor);
    visible(data);
    return data;
  };
  const menu=async id=>{
    await until('closed previous menu',async()=>{
      const current=await state();
      return !current.dialogs && !current.menu;
    });
    const result=await probe('appearance-menu',id);
    assert.equal(result.id,id);
    await until('native menu selection',async()=>!(await state()).menu);
    return result;
  };
  const choose=async kind=>{
    const result=await menu(kind==='model'?commands.model:commands.png);
    await until('private file selection ready',async()=>(await state()).picker);
    await wait(600);
    await probe('appearance-pick',kind);
    await until('file dialog actually closed',async()=>!(await state()).dialogs);
    return result;
  };
  const remembered=choice=>{
    assert(same(choice?.sprite,selected),'expected saved synthetic sprite');
    if(requested) assert(same(choice?.model,requested),'explicit model choice not preserved');
    else assert(!choice?.model,'unexpected model in a clean profile');
  };
  const exerciseLive=async()=>{
    const large=await live();
    // The mode and path do not change on reselection. Require both a new
    // first-frame commit and a newly saved selection before querying IPC.
    const events=pattern=>(fs.readFileSync(path.join(dir,'test.log'),'utf8').match(pattern)||[]).length;
    const switches=()=>events(/renderer switched to live2d\b/g);
    const before=switches(),saved=fs.statSync(stateFile,{bigint:true}).ino;
    const linked=await choose('model');
    assert(linked.hasSprite && linked.hasLive2d);
    await until('second Live2D renderer and choice committed',()=>switches()>before &&
      fs.statSync(stateFile,{bigint:true}).ino!==saved && matches(read(),'live2d'),55000);
    const reselected=await live();
    assert.deepEqual(reselected.rect.slice(2),large.rect.slice(2));
    console.log('PASS same licensed model reselected through the native picker with a fresh renderer commit');

    await menu(commands.standard);
    const normal=await live(1);
    for(const i of [2,3]) assert(normal.rect[i]<large.rect[i] &&
      Math.abs(1.25*normal.rect[i]-large.rect[i])<=3,'Live2D dimensions did not scale from 125% to 100%');
    await probe('appearance-double');
    const floating=await until('focused Live2D floating input',async()=>{
      const s=await probe('appearance-float');
      if(s.visible && s.ready && s.focus) return s;
    });
    assert(floating.blank,'expected a clean quick-chat input');
    const [left,top,right,bottom]=floating.work,[x,y,r,b]=floating.box;
    assert(x>=left && y>=top && r>x && b>y && r<=right && b<=bottom,'quick chat left the work area');
    await probe('appearance-escape');
    await until('quick input hidden by Esc',async()=>!(await probe('appearance-float')).visible);
    assert.equal((await bus.turns()).length,0);
    assert.equal(calls.length,0);
    console.log('PASS Live2D double-click, focused blank editor inside work area and Esc without a send');

    await wait(600); // Allow the preceding double-click sequence to expire.
    const starts=events(/\bdrag_start\b/g),ends=events(/\bdrag_end\b/g);
    await probe('appearance-drag');
    await until('new Live2D drag events',()=>events(/\bdrag_start\b/g)>starts && events(/\bdrag_end\b/g)>ends);
    const moved=await live(1);
    assert(Math.abs(moved.rect[0]-normal.rect[0])>=12 && Math.abs(moved.rect[1]-normal.rect[1])>=8,
      'Live2D did not follow a drag');
    assert.deepEqual(moved.rect.slice(2),normal.rect.slice(2));
    await menu(commands.larger);
    const enlarged=await live();
    assert.deepEqual(enlarged.rect.slice(2),large.rect.slice(2));
    console.log('PASS Live2D true drag and 125% → 100% → 125% native menu resizing inside the monitor work area');
  };
  assert.equal(calls.length,0);
  if(round===1) {
    assert(!read(),'test requires an unconfigured appearance profile');
    const initial=await square(1);
    const before=await choose('png');
    assert(!before.hasSprite && !before.hasLive2d,'fresh profile must not claim a remembered asset');
    const base=await image(1);
    assert(!base.prefs.model);
    console.log('PASS private right-click menu, real picker, transparent PNG hit mask and native/IPC dimensions');
    const presets=await menu(commands.larger);
    assert(presets.hasSprite && !presets.hasLive2d);
    const larger=await image(1.25);
    for(const i of [2,3]) assert(Math.abs(larger.rect[i]-base.rect[i]*1.25)<=2,'wrong 125% size');
    await probe('appearance-drag');
    const dragged=await loaded('dragged position in both window and IPC','sprite',s=>
      Math.abs(s.rect[0]-larger.rect[0])>=12 && Math.abs(s.rect[1]-larger.rect[1])>=8);
    assert.deepEqual(dragged.rect.slice(2),larger.rect.slice(2));
    const log=fs.readFileSync(path.join(dir,'test.log'),'utf8');
    assert(/\bdrag_start\b/.test(log) && /\bdrag_end\b/.test(log),'expected a real pet drag');
    console.log('PASS actual 125% menu selection and drag without global cursor input');

    await until('previous bubble closed',async()=>!(await state()).bubble,15000);
    const saved=fs.readFileSync(stateFile,'utf8');
    await choose('broken');
    await until('rejected invalid PNG bubble',async()=>(await state()).bubble);
    await wait(500);
    const preserved=await image(1.25);
    assert.deepEqual(preserved.rect,dragged.rect);
    assert(fs.readFileSync(stateFile,'utf8')===saved,'failed selection changed the saved appearance');
    console.log('PASS invalid image rejected with feedback, previous geometry and saved selection intact');

    if(requested) {
      await choose('model');
      await exerciseLive();
      const linked=await menu(commands.recallImage);
      assert(linked.hasSprite && linked.hasLive2d);
      remembered((await image(1.25)).prefs);
      console.log('PASS explicit licensed SDK file via picker, renderer entered Live2D and returned to the saved PNG');
    } else {
      console.log('SKIP Live2D: no explicit licensed test model was supplied');
    }
    const final=await image(1.25);
    remembered(final.prefs);
    first={initial:initial.rect.slice(2),sprite:final.rect.slice(2)};
  } else if(round===2) {
    assert(first,'expected a genuine test restart');
    const again=await image(1.25);
    remembered(again.prefs);
    assert.deepEqual(again.rect.slice(2),first.sprite);
    if(requested) {
      const linked=await menu(commands.recallModel);
      assert(linked.hasLive2d && linked.hasSprite);
      await live();
      await menu(commands.recallImage);
      await image(1.25);
    }
    console.log('PASS cold restart retained appearance, saved asset references and 125% scale');
    await menu(commands.standard);
    await image(1);
    const choices=await menu(commands.plugin);
    assert(choices.hasSprite && choices.hasLive2d===Boolean(requested));
    const reset=await square(1);
    assert.equal(reset.prefs?.mode,'plugin');
    assert.deepEqual(reset.rect.slice(2),first.initial);
    remembered(reset.prefs);
    console.log('PASS native reset restored default gray square and kept remembered choices');
    if(requested) {
      await menu(commands.recallModel);
      first.live=(await live(1)).rect.slice(2);
    } else {
      await choose('webp');
      first.portrait=(await portrait()).rect.slice(2);
      console.log('PASS transparent vertical WebP selected through a Unicode filename with a space');
    }
  } else if(!requested && round===3) {
    assert.deepEqual((await portrait()).rect.slice(2),first.portrait);
    console.log('PASS real WebP restored at the same size and aspect after restart');
  } else if(round===3) {
    const restored=await live(1);
    remembered(restored.prefs);
    assert.deepEqual(restored.rect.slice(2),first.live);
    console.log('PASS cold restart directly restored the selected Live2D renderer, geometry and scale');
  } else {
    const saved=fs.readFileSync(stateFile,'utf8');
    const mode=round===6?'sprite_fallback':'sprite';
    const fallback=await loaded('missing or invalid model fell back to the remembered PNG',mode,s=>
      s.scale===1 && Math.abs(2*s.rect[2]-3*s.rect[3])<=2 && matches(s.prefs,'live2d') &&
      same(s.prefs.model,path.join(dir,badModels[round])));
    visible(fallback);
    assert.deepEqual(await probe('appearance-shape'),{center:1,corner:-1});
    assert(fs.readFileSync(stateFile,'utf8')===saved,'fallback modified saved references');
    const reason={4:'missing file',5:'malformed JSON',6:'native MOC load failure'}[round];
    console.log('PASS cold restart retained the transparent PNG after synthetic '+reason);
    if(round===6) {
      await menu(commands.plugin);
      const reset=await square(1);
      assert(matches(reset.prefs,'plugin') && same(reset.prefs.model,path.join(dir,badModels[round])));
      assert.deepEqual(reset.rect.slice(2),first.initial);
      console.log('PASS native default reset remains available after model failure');
    }
  }
  if(round===3) {
    await menu(2001);
    await until('right-click opened native chat',()=>probe('appearance-panel'),25000);
    const status=await bus.petState();
    assert.equal(status.render_mode,requested?'live2d':'sprite');
    console.log('PASS right-click Chat opened one native panel without WebView and preserved the '+status.render_mode+' renderer');
  }
  const cfg=fs.readFileSync(path.join(dir,'config.json'),'utf8');
  assert(!cfg.includes('synthetic.png') && !cfg.includes('broken-appearance.png') && !cfg.includes('fixture.webp') &&
    (!requested || !cfg.includes(path.basename(requested))),'private appearance leaked to regular config');
  assert.equal(calls.length,0);
  assert.equal((await bus.turns()).length,0);
}
