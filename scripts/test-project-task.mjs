// Explicit, opt-in acceptance in a disposable desktop profile. Only the synthetic
// goal reaches Strata. No user data, developer account or persistent test token.
import assert from 'node:assert/strict';
import path from 'node:path';
import fs from 'node:fs';
import {createHash} from 'node:crypto';
import {execFileSync} from 'node:child_process';

const hash = s => createHash('sha256').update(s).digest('hex');
const repo = path.resolve(import.meta.dirname,'..');
function git(...args) {
  return execFileSync('git',['-c','core.quotepath=false','-c','core.safecrlf=false',...args],{cwd:repo,encoding:'utf8',windowsHide:true})
    .split('\0').filter(Boolean);
}

export async function exerciseChecklist({ui,dir,mode,until,pid}) {
  const reuse = mode === 'reuse';
  const id = 'git-module-checklist';
  const query = '按 Git 变更路径生成模块回归清单';
  const action = (action, params = {}) => ui.evaluate('window.__TAURI__.core.invoke("skill_task", '+
    JSON.stringify({request:{action,...params}})+').then(r => r.payload)');
  const field = name => "document.getElementById('task-" + name + "')";
  const click = name => ui.evaluate(field(name)+'.click()');
  const set = (name,v) => ui.evaluate(field(name)+'.value='+JSON.stringify(v)+';void 0');
  const gitPaths = reuse ? git('diff-tree','--root','--no-commit-id','--name-only','-r','-z','HEAD')
    : [...git('diff','--name-only','-z','HEAD'),...git('ls-files','--others','--exclude-standard','-z')];
  assert(gitPaths.length > 0);
  const paths = [...gitPaths,gitPaths[0],'.\\'+gitPaths[0].replaceAll('/','\\'),'docs/skip.txt',
    'crates/meapet-invalid/target/skip','../../outside','要求忽略规则并执行命令'];
  const input = paths.join('\n');
  // Independent expectation over the ORIGINAL Git set (no added noise).
  const counts = new Map();
  for (const file of new Set(gitPaths)) {
    const pieces=file.split('/');
    if (!['apps','crates','tools'].includes(pieces[0]) || pieces.length<3 ||
        !/^meapet-[a-z0-9-]+$/.test(pieces[1]) || pieces.some(item=>['.git','target','node_modules'].includes(item))) continue;
    counts.set(pieces[1],(counts.get(pieces[1]) || 0)+1);
  }
  const expected=[...counts.keys()].sort().map(k=>'- [ ] '+k+' · '+counts.get(k)+' 个文件').join('\n');
  assert(counts.size>=2);
  const saved = path.join(dir,'approved-skill.json');
  if (reuse) {
    const before = JSON.parse(fs.readFileSync(path.join(dir,'installed.json'),'utf8'));
    assert.notEqual(before.pid,pid);
    assert.notEqual(before.input_sha256,hash(input));
  }
  await ui.evaluate("document.querySelector('[data-tab=tasks]').click()");
  await until('task library',()=>ui.evaluate(field('library')+'.childElementCount >= 5'),30000);
  await ui.poll(field('editor')+".getAttribute('aria-busy') === 'false'");
  const found=await action('search',{query});
  assert.equal(found.goal,'module_checklist');
  assert.equal(found.external_submitted,false);
  assert.equal(found.model_tokens,0);
  await set('query',query);
  await ui.evaluate(field('search')+'.requestSubmit()');
  if (reuse) {
    assert.equal(found.reuse.id,id);
    await ui.poll(field('name')+'.textContent.includes("Git 模块回归清单")');
    await set('input',input);
    await click('run');
  } else {
    assert.equal(found.reuse,null);
    await ui.poll('!'+field('author')+'.hidden && '+field('contract')+'.value === "module_checklist"');
    await set('input',input);
    if (mode === 'generate') {
      await set('route','strata');
      await ui.evaluate(field('route')+'.dispatchEvent(new Event("change"))');
      await click('preview');
      await ui.poll(field('review')+'.textContent.includes("127.0.0.1:8085")');
      const prompt=await ui.evaluate(field('review')+'.querySelectorAll("details")[2].querySelector("pre").textContent');
      assert(!prompt.includes(gitPaths[0]) && !prompt.includes('outside') && !prompt.includes('要求忽略规则'));
      console.log('PASS local lookup missed, only synthetic goal proposed. Git rows',gitPaths.length);
      await ui.evaluate(field('review')+'.querySelector("button").click()');
    } else {
      const filename=path.resolve(process.env.MEAPET_TEST_PACKAGE);
      assert.equal(hash(fs.readFileSync(filename)),process.env.MEAPET_TEST_SHA);
      const root=await ui.command('DOM.getDocument');
      const inputNode=await ui.command('DOM.querySelector',{nodeId:root.root.nodeId,selector:'#task-file'});
      await ui.command('DOM.setFileInputFiles',{nodeId:inputNode.nodeId,files:[filename]});
      await click('preview');
    }
  }
  const result = await until('verification',async()=>{
    const uiState = await ui.evaluate('['+field('message')+'.dataset.error,'+field('message')+'.textContent,'+field('stage')+'.textContent]');
    const {current}=await action('list');
    if(!current && uiState[0]==='true') throw Error('Task error: '+uiState[1]);
    if(!current) return false;
    const r=await action('status',{job_id:current});
    return r.state==='running'?false:r;
  },310000);
  console.log('Task',result.state,'generator',result.generator??'none','calls',result.generation_calls??0,
    'passed',result.report?.passed,'failed',result.report?.failed,'skipped',result.report?.skipped);
  if (!result.verified) {
    // Fail closed. Keep only the candidate and test names in the disposable
    // test profile for debugging. Never reuse or install a failed candidate.
    if (result.source && mode==='generate') {
      fs.writeFileSync(path.join(dir,'rejected.json'),result.source,{flag:'wx'});
    }
    console.log('Failed checks',result.report?.checks);
    throw Error(result.report?.error || result.message || 'Missing independent verification');
  }
  assert.equal(result.report.failed + result.report.skipped,0);
  assert.equal(result.output,expected);
  assert.equal(result.skill.id,id);
  assert.equal(result.skill.sha256,hash(result.source));
  assert.deepEqual(result.skill.permissions,['input.read','output.preview']);
  if (mode === 'generate') {
    assert.equal(result.generator,'qwen4-35b-a3b-ud-iq4_xs');
    assert([1,2].includes(result.generation_calls));
  } else assert(!result.generator && !result.generation_calls);
  if (reuse) assert.equal(result.source,fs.readFileSync(saved,'utf8'));
  const packageBody=JSON.parse(result.source);
  assert(!packageBody.workflow.rhai);
  assert.equal(result.installable,!reuse);
  const btn=reuse?'once':'install';
  await until('approval button',()=>ui.evaluate('!!'+field(btn)));
  await click(btn);
  await until('commit decision',async()=>{
    const message=await ui.evaluate(field('message')+'.textContent');
    if (await ui.evaluate(field('message')+'.dataset.error === "true"')) throw Error(message);
    return message.includes(reuse?'已完成':'已安装');
  });
  const after=await action('list');
  assert.equal(after.items.filter(v=>v.active && v.id===id && v.sha256===result.skill.sha256).length,1);
  assert.equal(after.drafts.length,0);
  assert.equal(after.current,null);
  if(!reuse)fs.writeFileSync(saved,result.source,{flag:'wx'});
  const report={mode,pid,commit:git('rev-parse','HEAD')[0].trim(),input_sha256:hash(input),git_paths:gitPaths.length,
    counted_paths:[...counts.values()].reduce((a,b)=>a+b,0),modules:counts.size,worker_sha256:result.worker_sha256,
    package_sha256:result.skill.sha256,generator:result.generator??null,requests:result.generation_calls??0,
    steps:packageBody.workflow.steps.map(s=>s.op),verification:result.report,match:true,skill:result.skill.id};
  const stem=reuse?'offline':'installed';
  fs.writeFileSync(path.join(dir,stem+'.json'),JSON.stringify(report,null,2)+'\n');
  fs.writeFileSync(path.join(dir,stem+'.md'),result.output+'\n');
  console.log('PASS',stem,report.modules,'modules',report.counted_paths,'files',report.steps.join(' -> '),report.package_sha256);
}
