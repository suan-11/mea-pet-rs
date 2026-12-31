// Run only via test-desktop-actions --project-task=provider-settings. Two
// genuine panel/host launches share a fresh temp directory. A separate injected
// metadata fixture exercises positive discovery without contacting a real model.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const alias = '合成账号';
const firstRef = 'MEAPET_TEST_ONLY_PROVIDER_A_81F0';
const otherRef = 'MEAPET_TEST_ONLY_PROVIDER_B_81F0';

export async function exerciseProviders({ui,dir,until,round,calls}) {
  assert.equal(path.dirname(dir),fs.realpathSync(os.tmpdir()));
  assert(path.basename(dir).startsWith('mea-actions-'));
  const cfg = () => JSON.parse(fs.readFileSync(path.join(dir,'config.json'),'utf8'));
  const disk = () => cfg().model_router;
  const endpoint = cfg().llm.direct.api_base;
  assert.match(endpoint,/^http:\/\/127\.0\.0\.1:\d+$/);
  assert.equal(cfg().llm.direct.model,'loopback');
  const ev = js => ui.evaluate(js);
  const q = css => 'document.querySelector('+JSON.stringify(css)+')';
  const click = css => ev(q(css)+'.click()');
  const value = css => ev(q(css)+'.value');
  const field = async (css,input) => {
    await ev('((e,v)=>{e.value=v;for(const type of ["input","change"])e.dispatchEvent(new Event(type,{bubbles:true}))})('+
      q(css)+','+JSON.stringify(input)+')');
    assert.equal(await value(css),input);
  };
  const modal = q('#provider-capability-dialog');
  const open = () => ev(modal+'.open');
  async function addProvider(base,ref='') {
    await click('#provider-add');
    await ui.poll('!'+q('#provider-fields')+'.hidden');
    await field('#provider-name',alias);
    await field('#provider-protocol','openai_chat');
    await field('#provider-base',base);
    if (ref) await field('#provider-key-env',ref);
    return value('#provider-select');
  }
  async function choose(id) {
    await field('#provider-select',id);
    if (await ev(q('#provider-fields')+'.hidden')) await click('#provider-edit');
    assert.equal(await value('#provider-key-env'),'');
    assert.equal(await ev(q('#provider-key-env')+'.type'),'password');
  }
  async function confirmVisible() {
    await ui.poll(modal+'.open');
    assert.equal(await ev(q('#provider-confirm-title')+'.textContent.trim()'),'你还没有配置模型能力');
    assert.deepEqual(await ev('Array.from('+modal+'.querySelectorAll("button"), b=>b.textContent.trim())'),
      ['取消','自动配置','仍然保存']);
    assert(await ev('Array.from('+modal+'.querySelectorAll("button")).every(b=>!b.disabled && b.getBoundingClientRect().height>0)'));
  }
  async function begin(expectPrompt) {
    // Observe *new* saves; an old "saved" status must not pass this check.
    await ev('(()=>{const field=document.getElementById("cfg-feedback");'+
      'window.__providerResult="";window.__providerObserver?.disconnect();'+
      'const check=new MutationObserver(()=>{const note=field.textContent;'+
      'if(/已保存|保存失败/.test(note)){window.__providerResult=note;check.disconnect();}});'+
      'check.observe(field,{childList:true,subtree:true,characterData:true});'+
      'window.__providerObserver=check;document.getElementById("btn-cfg-save").click();})()');
    if (expectPrompt) await confirmVisible();
    else await waitSaved();
  }
  async function waitSaved() {
    const outcome = await until('provider settings save',()=>ev(
      modal+'.open ? "unexpected prompt" : window.__providerResult'));
    assert.match(outcome,/已保存/);
    assert.equal(await ev(q('#provider-key-env')+'.value'),'');
    const panelText=await ev(q('#model-providers')+'.outerHTML');
    assert(!panelText.includes(firstRef) && !panelText.includes(otherRef),'credential reference visible in provider UI');
  }
  async function saveAnyway() {
    await click('#provider-save-anyway');
    await waitSaved();
  }
  const empty = () => {
    assert.deepEqual(disk().models,[]);
    assert(Object.values(disk().capability_order || {}).every(order=>!order.length));
  };
  async function checkAccounts() {
    empty();
    const providers = disk().providers;
    assert.equal(providers.length,2);
    assert.notEqual(providers[0].id,providers[1].id);
    assert(providers.every(p=>p.name===alias));
    const edited=providers.find(p=>p.api_base===endpoint+'/v2');
    const other=providers.find(p=>p.api_base===endpoint+'/v1');
    assert(edited && !edited.key_env);
    assert.equal(other?.key_env,otherRef);
    const names=await ev('Array.from(document.querySelectorAll("#provider-select option"),o=>o.textContent)');
    assert.equal(new Set(names).size,2,'same-name providers must remain distinguishable');
    await choose(other.id);
    assert.equal(await value('#provider-base'),endpoint+'/v1');
  }

  await ui.poll(q('#route-open')+'?.textContent.includes("免费")');
  await click('.tab-btn[data-tab=wizard]');
  await ui.poll(q('#cfg-feedback')+'.textContent.includes("已加载")');
  await ev(q('#group-models')+'.open=true');
  await ui.poll(q('#provider-add')+'.getBoundingClientRect().height>0');
  assert.equal(await ev(q('#route-settings')+'.contains('+q('#model-providers')+')'),false);
  assert.equal(await ev(q('#route-pool')+'.childElementCount'),0);
  empty();

  if (round===1) {
    const original=disk();
    const a=await addProvider(endpoint+'/v1',firstRef);
    await click('#provider-test');
    await ui.poll(q('#provider-state')+'.dataset.state==="unavailable"');
    await begin(true);
    const picture=await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(dir,'provider-dialog.png'),Buffer.from(picture.data,'base64'));
    await click('#provider-cancel');
    assert(!await open());
    assert.equal(await value('#provider-name'),alias);
    assert.equal(await value('#provider-key-env'),firstRef);
    assert.equal(await value('#provider-base'),endpoint+'/v1');
    assert.deepEqual(disk(),original);
    console.log('PASS real panel: cancel retains name, server and unsaved reference, no disk change');
    await begin(true);
    await saveAnyway();
    empty();
    assert.equal(disk().providers[0].key_env,firstRef);
    await begin(false);
    assert.equal(disk().providers[0].key_env,firstRef);

    const b=await addProvider(endpoint+'/v1',otherRef);
    assert.notEqual(a,b);
    await begin(true);
    await click('#provider-auto');
    await ui.poll(modal+'.open && !'+q('#provider-auto')+'.disabled && '+
      q('#provider-confirm-info')+'.textContent.includes("未找到")');
    assert.equal(disk().providers.length,1);
    await saveAnyway();
    const byId=id=>disk().providers.find(p=>p.id===id);
    assert.equal(byId(a).key_env,firstRef);
    assert.equal(byId(b).key_env,otherRef);
    await choose(a);
    await field('#provider-base',endpoint+'/v2');
    assert.equal(await value('#provider-key-env'),'');
    await begin(true);
    await saveAnyway();
    await checkAccounts();
    console.log('PASS real panel: provider-only save, empty queues, no unverified auto-fill, distinct accounts, changed address clears credentials');
  } else {
    await checkAccounts();
    await begin(false);
    await checkAccounts();
    console.log('PASS real host restart: empty pool persisted, unchanged provider-only save did not prompt');
    const before=disk();
    await autoConfigurationFixture({ev,ui,field,click,confirmVisible});
    assert.deepEqual(disk(),before);
  }
  assert.equal(calls(),0,'provider settings must not start inference');
}

// Run last, in this disposable test process only. The shipped controls and
// model router operate with an injected metadata reader. The original form is
// detached, so a simulated local provider can never be submitted to Rust.
async function installMetadataFixture() {
  const {createModelRouter}=await import(new URL('model-router.js',document.baseURI).href);
  for (const id of ['config-wizard-form','provider-capability-dialog','route-dialog']) {
    const node=document.getElementById(id);
    node.replaceWith(node.cloneNode(true));
  }
  const form=document.getElementById('config-wizard-form');
  form.onsubmit=e=>e.preventDefault();
  const provider={id:'existing',name:'先前的连接',protocol:'openai_chat',api_base:'http://127.0.0.1:8085/v1',key_env:''};
  const old={
    protocol:provider.protocol,api_base:provider.api_base,key_env:'',provider_id:provider.id,
    authorized:true,uses:['vision'],disabled_capabilities:['chat'],billing:'local',preferred:[],
    context_mode:'auto',context_window:8192,quota_path:'',allow_load:false,
  };
  const source={
    providers:[provider],models:[
      {...old,id:'disabled',model:'previously-stopped',authorized:false},
      {...old,id:'image',model:'existing-image'},
    ],capability_order:{vision:['image','disabled'],chat:['disabled','image']},
    default_choice:{model:'',strategy:'balanced'},free_mode:true,local_only:true,classifier:'',
  };
  const probes=[];
  const unexpected=[];
  const call=async (command,{request:r})=>{
    if (command==='model_route') {
      if (r.action==='status') return {ok:true,payload:{...source,mode:'direct'}};
      if (r.action==='list_local_models') {
        probes.push('list');
        return {ok:true,payload:{state:'ready',models:[
          {model:'not-loaded',loaded:false},{model:'unreported',loaded:true},
          {model:'only-text',loaded:true},{model:'image-and-text',loaded:true},
        ]}};
      }
      if (r.action==='context_window') {
        probes.push(r.model);
        const known = r.model!=='unreported';
        const vision = ['existing-image','image-and-text'].includes(r.model);
        return {ok:true,payload:{
          source:known?'runtime':'estimated',reported:known?32768:null,effective:known?32768:8192,
          detection:{vision:vision?'supported':known?'unsupported':'unknown',video:'unknown',hearing:'unsupported'},
        }};
      }
    }
    unexpected.push(command+'/'+r.action);
    throw Error('Unexpected request in metadata-only fixture');
  };
  const router=createModelRouter({call});
  router.load(source);
  window.__providerLab={router,probes,unexpected,source};
}

async function autoConfigurationFixture({ev,ui,field,click,confirmVisible}) {
  await ev('('+installMetadataFixture.toString()+')()');
  await click('#provider-add');
  await field('#provider-name','仅供模拟的本机连接');
  await field('#provider-protocol','ollama_chat');
  await field('#provider-base','http://127.0.0.1:11434');
  await ev('window.__providerLab.pending=window.__providerLab.router.beforeSave();true');
  await confirmVisible();
  await click('#provider-auto');
  await ui.poll('!document.getElementById("provider-capability-dialog").open');
  assert.equal(await ev('window.__providerLab.pending'),true);
  const after=await ev('window.__providerLab.router.serialize(window.__providerLab.source)');
  const names=after.models.map(m=>m.model);
  assert.deepEqual(names,['previously-stopped','existing-image','only-text','image-and-text']);
  const [stopped,image,text,both]=after.models;
  assert.equal(stopped.authorized,false);
  assert.deepEqual(image.disabled_capabilities,['chat']);
  assert(!image.uses.includes('chat'));
  assert.equal(text.provider_id,both.provider_id);
  assert.equal(text.provider_id,after.providers[1].id);
  assert(!text.uses.includes('vision'));
  assert(both.uses.includes('vision'));
  assert.deepEqual(after.capability_order.vision,['image','disabled',both.id]);
  assert.deepEqual(after.capability_order.chat,['disabled','image',text.id,both.id]);
  for (const id of [text.id,both.id]) assert(after.capability_order.tools.includes(id));
  for (const key of ['hearing','video']) assert(!after.capability_order[key]?.length);
  assert.equal(await ev('document.querySelectorAll("#route-pool select[data-field=provider_id]").length'),4);
  assert.equal(await ev('!!document.querySelector("#route-pool [data-field=api_base], #route-pool [data-field=key_env], #route-pool [data-field=protocol]")'),false);
  const checked=await ev('window.__providerLab.probes');
  assert(checked.includes('list') && checked.includes('image-and-text') && !checked.includes('not-loaded'));
  const restored=await ev('(()=>{const s=window.__providerLab;const cfg=s.router.serialize(s.source);'+
    's.router.providersSaved();s.router.load(structuredClone(cfg));return s.router.serialize(cfg);})()');
  assert.deepEqual(restored.capability_order,after.capability_order);
  assert.deepEqual(restored.models.map(m=>[m.id,m.authorized]),after.models.map(m=>[m.id,m.authorized]));
  assert.deepEqual(await ev('window.__providerLab.unexpected'),[]);
  console.log('PASS simulated model discovery in real panel controls: auto-configure loaded text and image models, skip cold/unknown, preserve order and disabled choices on reload');
}
