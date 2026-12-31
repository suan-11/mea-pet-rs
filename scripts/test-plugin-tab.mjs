// Driven only by test-desktop-actions.mjs on a private desktop. No desktop
// capture, update download, vendor process, model call or real profile.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {setTimeout as wait} from 'node:timers/promises';

export async function exercisePluginTab({ui,dir,bus,until}) {
  const profile=fs.realpathSync(dir);
  assert.equal(path.dirname(profile),fs.realpathSync(os.tmpdir()));
  assert.match(path.basename(profile),/^mea-actions-[A-Za-z0-9]+$/);
  const config=JSON.parse(fs.readFileSync(path.join(profile,'config.json'),'utf8'));
  assert.equal(config.llm.direct.model,'loopback');
  assert.match(config.llm.direct.api_base,/^http:\/\/127\.0\.0\.1:\d+$/);
  const ev=s=>ui.evaluate(s);
  const q=sel=>'document.querySelector('+JSON.stringify(sel)+')';
  const click=async sel=>{
    await ui.poll(q(sel)+'?.offsetHeight > 0 && !'+q(sel)+'.disabled && !'+q(sel)+'.closest("[inert]")');
    await ev(q(sel)+'.click()');
  };
  const entered=async name=>{
    await ui.poll(q('#tab-'+name)+'?.hidden === false && '+q('.tab-btn[data-tab='+name+']')+'.ariaSelected==="true"');
    if(name==='plugins') await ui.poll('!'+q('#plugin-list')+'.hasAttribute("aria-busy") && !!'+q('#plugin-candidates .tool-section-title'));
    if(name==='tools') await ui.poll('!'+q('#local-tools')+'.hasAttribute("aria-busy") && !!'+q('#tool-library [data-tool-kind]'));
    if(name==='wizard') await ui.poll('!'+q('#cli-settings')+'.hasAttribute("aria-busy") && !!'+q('#cli-settings .tool-section-title'));
  };
  const tab=async name=>{await click('.tab-btn[data-tab='+name+']');await entered(name);};
  const text=sel=>ev(q(sel)+'.textContent');
  const focus=sel=>ui.poll('document.activeElement==='+q(sel));
  const invoke=async(cmd,args)=>{
    const res=await ev('window.__TAURI__.core.invoke('+JSON.stringify(cmd)+','+JSON.stringify(args)+')');
    assert(res.ok,res.detail);
    return res.payload;
  };
  const task=(action,params={})=>invoke('skill_task',{request:{action,...params}});
  const manage=(action,pluginId='',pkg='')=>invoke('manage_plugin',{action,pluginId,package:pkg});
  const search=async value=>ev(q('#settings-search')+'.value='+JSON.stringify(value)+';'+q('#settings-search')+'.dispatchEvent(new Event("input"))');
  const shot=async name=>{
    await wait(150);
    const {data}=await ui.command('Page.captureScreenshot',{format:'png'});
    fs.writeFileSync(path.join(profile,name+'.png'),Buffer.from(data,'base64'));
  };
  const fits=async (scope)=>{
    const overflow=await ev('Array.from(document.querySelectorAll('+JSON.stringify('.tab-bar,'+scope+','+scope+' .plugin-row,'+scope+' .tool-tile')+')).filter(n=>n.offsetWidth&&n.scrollWidth>n.clientWidth+1).map(n=>[n.id,n.className,n.scrollWidth,n.clientWidth])');
    assert.deepEqual(overflow,[]);
    assert(await ev('document.documentElement.scrollWidth<=innerWidth && document.querySelectorAll(".tab-btn[aria-selected=true]").length===1'));
  };
  const start=bus.frames.length;
  await ui.poll('!!window.__TAURI__?.core && !!'+q('#tools-tab-btn'));
  const active=await invoke('get_config',{});
  assert.equal(active.llm.direct.api_base,config.llm.direct.api_base);
  assert.equal(active.llm.direct.model,'loopback');
  assert.deepEqual((await manage('list')).plugins,[]);
  assert((await task('list')).items.every(i=>i.builtin));
  assert.deepEqual(await ev('Array.from(document.querySelectorAll(".tab-btn"),b=>b.dataset.tab)'),['chat','growth','memory','tools','tasks','plugins','wizard','doctor']);
  assert.equal(await ev(q('#tools-tab-btn')+'.textContent.trim()'),'工具');
  assert(!await ev('!!'+q('#tab-doctor #plugin-list')));
  assert(await ev('!!'+q('#tab-doctor #btn-run-doctor')+' && !!'+q('#tab-plugins #mcp-services')));
  await tab('tools');
  assert.match(await text('#tool-library'),/还没有保存的工具/);
  assert.equal(await ev('document.querySelectorAll("#tool-library .tool-tile").length'),0);
  assert.equal(await ev('document.querySelectorAll("#tool-library [data-tool-kind=builtin]").length'),5);
  assert(!await ev(q('#tool-library .tool-secondary')+'.open'));
  await shot('tools-empty');
  console.log('PASS first-level Tools and Plugins, empty profile, basic operations folded, diagnostics separate');

  const pkg=fs.readFileSync(new URL('../examples/skills/git-module-checklist.json',import.meta.url),'utf8');
  const job=await task('start',{input:'apps/meapet-demo/a.rs\napps/meapet-demo/b.rs',read_once:true,preview_once:true,
    source:{kind:'package',package:pkg,contract:'module_checklist'}});
  const result=await until('verify synthetic workflow',async()=>{
    const r=await task('status',{job_id:job.job_id});
    return r.state==='running'?null:r;
  },45000);
  assert(result.verified&&result.installable,result.message);
  assert.match(result.output,/meapet-demo · 2 个文件/);
  await task('decide',{job_id:job.job_id,seal:result.seal,decision:'install',accepted:true});
  const learned='#tool-library [data-tool-id=git-module-checklist]';
  await click('#refresh-tools');
  await ui.poll(q(learned)+'?.innerText.includes("试一试")');
  assert.equal(await ev('document.querySelectorAll("#tool-library .tool-tile").length'),1);
  assert.match(await text(learned),/变更路径/);
  await click(learned+' button');
  await entered('tasks');
  await ui.poll(q('#task-name')+'?.textContent.includes("模块回归清单") && '+q('#task-input')+'.value.length > 0');
  assert.equal((await task('list')).current,null);
  console.log('PASS real independent workflow validation, learned tool on refresh, sample prefilled and no implicit run');

  await tab('plugins');
  assert.equal(await ev('document.querySelectorAll("#plugin-candidates [data-tool-kind=candidate]").length'),7);
  const bytes=fs.readFileSync(new URL('../cli-adapters/codex.json',import.meta.url));
  const sha=createHash('sha256').update(bytes).digest('hex');
  const cli='#plugin-installed [data-plugin=codex]';
  const grant='#cli-settings [data-tool-id=codex]';
  await manage('install_cli_template','codex',sha);
  await click('#refresh-plugins');
  await entered('plugins');
  assert.match(await text(cli),/审核参数/);
  assert.equal(await ev('document.querySelectorAll("#plugin-candidates [data-tool-id=codex]").length'),0);
  await click('[data-plugin-jump="cli-settings"]');
  await entered('wizard');
  assert(await ev(q('#group-tools')+'.open'));
  assert(!await ev('!!'+q('#cli-settings [data-tool-kind=builtin], #cli-settings [data-tool-kind=candidate], #cli-settings [data-tool-kind=skill]')));
  await click(grant+' .cli-actions button');
  await entered('plugins');
  await focus(cli+' [data-review-plugin]');
  await click(cli+' [data-review-plugin]');
  assert.match(await text(cli+' .plugin-review'),new RegExp(sha));
  await click(cli+' .plugin-review button');
  await ui.poll(q(cli)+'?.innerText.includes("已启用")');
  await entered('plugins');
  await click('#check-plugins');
  await entered('plugins');
  assert.match(await text('#plugin-status'),/可更新/);
  await click('[data-plugin-jump=plugin-connectors]');
  await focus('#plugin-connectors');
  await click('[data-plugin-jump=mcp-services]');
  await focus('#mcp-services');
  await click('[data-plugin-jump=settings-display]');
  await entered('wizard');
  await focus('#settings-display');
  await click('#appearance-plugins');
  await entered('plugins');
  await focus('#install-plugin');
  await tab('wizard');
  await search('插件');
  await click('#settings-plugin-result');
  await entered('plugins');
  await tab('wizard');
  await search('MCP 服务');
  await click('#settings-mcp-result');
  await entered('plugins');
  await focus('#mcp-services');
  await tab('wizard');
  await search('模块回归');
  await click('#settings-tools-result');
  await entered('tools');
  assert.equal(await ev(q('#tool-search')+'.value'),'模块回归');
  await ev(q('#tool-search')+'.value="";'+q('#tool-search')+'.dispatchEvent(new Event("input"))');
  console.log('PASS plugin import, scoped review, local update check, appearance and MCP focus, settings search across pages');

  const theme=await ev('document.documentElement.dataset.theme');
  try {
    for(const [width,height,skin] of [[1024,720,'light'],[360,640,'dark']]){
      await ui.command('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:1,mobile:false});
      await ev('document.documentElement.dataset.theme='+JSON.stringify(skin));
      await tab('tools');
      await ui.poll(q(learned)+'?.offsetHeight>0');
      await fits('#tab-tools');
      await shot('tools-'+skin);
      await tab('plugins');
      await fits('#tab-plugins');
      await shot('plugins-'+skin);
      await click(cli+' button');
      await ui.poll(q(cli)+'?.innerText.includes("审核参数")');
      await entered('plugins');
      await click(cli+' [data-review-plugin]');
      await fits('#tab-plugins');
      await click(cli+' .plugin-review button');
      await ui.poll(q(cli)+'?.innerText.includes("已启用")');
      await entered('plugins');
    }
  } finally {
    await ev('document.documentElement.dataset.theme='+JSON.stringify(theme || 'dark'));
    await ui.command('Emulation.clearDeviceMetricsOverride');
  }
  await tab('wizard');
  await search('');
  await ev(q('#group-tools')+'.open=true');
  assert(await ev(q(grant+' [role=switch]')+'.checked'));
  await click(grant+' .cli-actions button');
  await entered('plugins');
  await focus(cli);
  assert.equal((await task('chat_tool_state')).connection,null);
  assert.equal((await task('list')).current,null);
  assert(!bus.frames.slice(start).some(f=>f.event_kind==='turn_started'));
  console.log('PASS 1024 light and 360 dark, review and re-enable, chat switch retained, no turn or CLI launch');
}
