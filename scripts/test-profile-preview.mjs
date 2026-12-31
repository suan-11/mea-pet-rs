// Windows only. No GUI, no user profile and no network.
import assert from 'node:assert/strict';
import {spawn,spawnSync} from 'node:child_process';
import {once} from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import {randomUUID} from 'node:crypto';
import {DatabaseSync} from 'node:sqlite';

assert.equal(process.platform,'win32');
const root = fs.mkdtempSync(path.join(os.tmpdir(),'mea-试用 档案-'));
console.log('Fixture',root);
const exe=path.resolve(process.argv[2] || 'target/release','meapet-desktop.exe');
const portable=path.join(root,'meapet-desktop.exe');
for (const item of ['meapet-desktop.exe','libgcc_s_seh-1.dll','libstdc++-6.dll','libwinpthread-1.dll','Live2DCubismCore.dll']) {
  if (item==='Live2DCubismCore.dll' && !fs.existsSync(path.join(path.dirname(exe),item))) continue;
  fs.copyFileSync(path.join(path.dirname(exe),item),path.join(root,item));
}
const config=path.join(root,'config.json');
const db=path.join(root,'mea_memory.db');
const direct={protocol:'openai_chat',model:'isolated-fixture',api_base:'http://127.0.0.1:1/v1'};
fs.writeFileSync(config,JSON.stringify({schema_version:2,tts:{enabled:false},voice_input:{enabled:false},
  vision:{enabled:false},onebot:{enabled:false},live2d:{enabled:false},llm:{mode:'direct',direct},
  model_router:{models:[{...direct,id:'mine',authorized:true,uses:['chat','vision'],billing:'local'}]}}));
const args=(legacy,duration)=>[
  '--headless','--no-audio','--exit-after-ms',String(duration),'--ipc-endpoint','profile-'+randomUUID(),
  ...(legacy?['--config',config,'--db',db]:['--existing-profile',root])
];
const opts={windowsHide:true,cwd:root,encoding:'utf8',timeout:16000};
for(const legacy of [true,false]) {
  const child=spawn(legacy?portable:exe,args(legacy,3600),opts);
  const exit=once(child,'close');
  let log='';
  for await(const piece of child.stderr){
    log+=piece;
    if(log.includes('headless_ready')){
      const busy=spawnSync(exe,args(false,150),opts);
      assert.equal(busy.status,1,busy.stderr);
      assert.match(busy.stderr,/正在使用中/);
      console.log('PASS refused simultaneous '+(legacy?'legacy host':'new host'));
      if (!legacy) {
        const reverse=spawnSync(portable,args(true,150),opts);
        assert(reverse.error && reverse.status===null,'old portable host must not open the profile in reverse order');
        console.log('PASS legacy executable cannot start while the new host holds this profile');
      }
      break;
    }
  }
  assert.match(log,/headless_ready/);
  assert.equal((await exit)[0],0);
  const sql=new DatabaseSync(db);
  if(legacy)sql.exec('CREATE TABLE smoke_marker(n); INSERT INTO smoke_marker VALUES (7)');
  else assert.equal(sql.prepare('SELECT n FROM smoke_marker').get().n,7);
  sql.close();
  const entry=JSON.parse(fs.readFileSync(config,'utf8')).model_router.models[0];
  assert(entry.authorized && entry.model==='isolated-fixture' && entry.uses.includes('vision'));
}
const ok = spawnSync(exe,args(false,250),opts);
assert.equal(ok.status,0,ok.stderr);
assert.equal(spawnSync(portable,args(true,250),opts).status,0,'legacy works unmodified again');
console.log('PASS existing DB and configured local model retained, lease released, both restart successfully');
