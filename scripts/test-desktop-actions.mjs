// Windows, Node 22+. Run "node scripts/test-desktop-actions.mjs [bin-dir] [--live2d] [--speech] [--first-run] [--control] [--plugins] [--skills]".
// A loopback streaming endpoint supplies deterministic dialogue. IPC, Tauri,
// the native layered windows, in-memory event delivery and SQLite are real.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { crc32, deflateSync } from 'node:zlib';
import { once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const bin = path.resolve(process.argv[2] || path.join(import.meta.dirname, '../target/debug'));
const projectMode = process.argv.find(arg => arg.startsWith('--project-task='))?.split('=')[1];
const trayless = !!projectMode && process.argv.includes('--trayless');
const petInput=projectMode==='pet-input' ? await import('./test-pet-input.mjs') : null;
if (petInput) await petInput.assertPetInputLab();
const modelPreferences=['model-preferences','model-strata'].includes(projectMode);
const handoffTest={
  'tools-acp':{provider:'ollama',id:'deepseek'},
  'tools-acp-strata':{provider:'strata',id:'deepseek'},
  'tools-claude':{provider:'strata',id:'claude-code'}
};
const handoff=Object.hasOwn(handoffTest,projectMode)?handoffTest[projectMode]:null;
const chatDefaults = ['chat-defaults','chat-receipts','chat-local'].includes(projectMode);
if(process.argv.includes('--check-cards')) assert(handoff,'--check-cards needs an opt-in CLI handoff project');
if (projectMode) assert(petInput || modelPreferences || handoff || chatDefaults || ['generate','reuse','import','router','routing','tools','tools-edit','tools-local','tools-strata','inventory','vision','vision-strata','plugin-tab','language','mcp-services','compact','compact-strata','onebot-idle','doctor-summary','provider-settings'].includes(projectMode));
const dir = projectMode === 'reuse'
  ? fs.realpathSync(process.env.MEAPET_PROJECT_LAB)
  : fs.mkdtempSync(path.join(os.tmpdir(), 'mea-actions-'));
if (projectMode === 'reuse') {
  assert.equal(path.dirname(dir), fs.realpathSync(os.tmpdir()));
  assert(path.basename(dir).startsWith('mea-actions-') && fs.existsSync(path.join(dir,'approved-skill.json')));
}
const panel = path.join(dir, petInput?'meapet-native-panel.exe':'meapet-panel.exe');
const peerEnv = {};
if (chatDefaults && projectMode!=='chat-local') {
  const {stagePeers} = await import('./test-chat-defaults.mjs');
  Object.assign(peerEnv,stagePeers(dir));
}
const useSkills = !!projectMode || process.argv.includes('--skills');
if (useSkills) {
  // The named pipe authenticates the real sibling executable. Use an isolated
  // copy of the binaries so a random IPC client can never assert panel identity.
  for (const file of ['meapet-desktop.exe', 'meapet-skill-worker.exe', 'libgcc_s_seh-1.dll', 'libstdc++-6.dll', 'libwinpthread-1.dll', 'Live2DCubismCore.dll']) {
    const from = path.join(bin, file);
    if (file.endsWith('.exe') || fs.existsSync(from)) fs.copyFileSync(from, path.join(dir, file));
  }
}
console.log('Test directory', dir);
if (petInput) {
  fs.copyFileSync(path.join(bin,'meapet-native-panel.exe'), panel);
} else for (const file of ['meapet-panel.exe', 'WebView2Loader.dll']) {
  fs.copyFileSync(path.join(bin, file), path.join(dir, file));
}

async function until(label, get, timeout = 15000) {
  const end = Date.now() + timeout;
  do {
    const value = await get();
    if (value) return value;
    await sleep(80);
  } while (Date.now() < end);
  throw Error('Timed out: ' + label);
}

async function webview(profile) {
  const target = await until('disposable Tauri page', async () => {
    try {
      const port = Number(fs.readFileSync(path.join(profile, 'EBWebView/DevToolsActivePort'), 'utf8').split('\n')[0]);
      const pages = await (await fetch('http://127.0.0.1:' + port + '/json/list')).json();
      return pages.find(p => p.type === 'page' && /^https?:\/\/tauri.localhost\//.test(p.url));
    } catch { return null; }
  }, 30000);
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await once(socket, 'open');
  let counter = 0;
  const pending = new Map();
  socket.onmessage = e => {
    const msg = JSON.parse(e.data);
    pending.get(msg.id)?.(msg);
  };
  function command(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = ++counter;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(Error('WebView timeout: ' + method));
      }, 10000);
      pending.set(id, m => {
        clearTimeout(timer);
        pending.delete(id);
        const error = m.error?.message || m.result?.exceptionDetails?.exception?.description;
        if (error) reject(Error(error));
        else resolve(m.result);
      });
      socket.send(JSON.stringify({ id, method, params }));
    });
  }
  async function evaluate(expression) {
    return (await command('Runtime.evaluate', {
      expression, returnByValue: true, awaitPromise: true,
    })).result.value;
  }
  const poll = expression => until(expression, () => evaluate(expression));
  await poll("document.readyState === 'complete' && !!document.querySelector('#chat-input')");
  return { command, evaluate, poll, close: () => socket.close() };
}

function nativeWindows(pid) {
  const helper = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-File',
    fileURLToPath(new URL('./desktop-test-windows.ps1', import.meta.url)),
    '-DesktopPid', String(pid), '-PanelPath', panel],
    { cwd: dir, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
  const replies = createInterface({ input: helper.stdout })[Symbol.asyncIterator]();
  async function act(op = 'state') {
    helper.stdin.write(op + '\n');
    const { done, value } = await replies.next();
    assert(!done, 'Window helper exited');
    return JSON.parse(value);
  }
  return { act, close: () => helper.stdin.end() };
}

async function ipc(endpoint, child) {
  const socket = await until('pet IPC', async () => {
    assert.equal(child.exitCode, null, 'pet startup failed');
    const pipe = net.connect('\\\\.\\pipe\\meapet-ipc-' + endpoint);
    pipe.on('error', () => {});
    try { await once(pipe, 'connect'); return pipe; }
    catch { pipe.destroy(); return null; }
  }, 40000);
  const frames = [];
  let id = 0;
  const lines = createInterface({ input: socket }).on('line', line => {
    const frame = JSON.parse(line);
    frames.push(frame);
    if (frame.event_kind === 'turn_failed') console.error(frame.payload.safe_message);
  });
  async function request(cmd, params = {}) {
    const n = ++id;
    socket.write(JSON.stringify({ id: n, sent_unix_nanos: 1, cmd, ...params }) + '\n');
    const reply = await until(cmd, () => frames.find(m => m.id === n));
    assert.notEqual(reply.ok, false, reply.detail);
    return reply;
  }
  function event(kind, start = 0, timeout = 30000) {
    return until(kind, () => frames.slice(start).find(m => m.event_kind === kind)?.payload, timeout);
  }
  // A private desktop has no tray. Its endpoint may close before Windows
  // delivers the shutdown reply, so verify the owning process's exit instead.
  function shutdown() {
    lines.close();
    socket.end(JSON.stringify({id:++id, sent_unix_nanos:1, cmd:'shutdown'}) + '\n');
  }
  return { request, frames, event, shutdown, close: () => socket.destroy() };
}

const useSpeech = process.argv.includes('--speech');
let texts = ['第一段，记得保存文件。', '第二段，早点休息吧。'];
let voices;
let release;
let requestCount = 0;
let receivedImages = 0;
const routedModels = [];
const toolMock = projectMode === 'tools' ? (await import('./test-chat-tools.mjs')).mockPlanner() : null;
let lastUserInput = '';
const fixture = http.createServer(async (req, res) => {
  if (req.url === '/api/ps') return res.end(JSON.stringify({models:[{name:'loopback',context_length:32768},{name:'fixture-deep',context_length:modelPreferences?16384:32768}]}));
  if (req.url === '/api/show') return res.end(JSON.stringify({capabilities:['completion','vision'],details:{format:'gguf'},model_info:{'general.parameter_count':1000}}));
  if (req.url !== '/api/chat') { res.writeHead(404).end(); return; }
  let data = '';
  req.setEncoding('utf8');
  for await (const chunk of req) data += chunk;
  lastUserInput = JSON.parse(data).messages.at(-1).content;
  receivedImages += JSON.parse(data).messages.at(-1).images?.length ?? 0;
  routedModels.push(JSON.parse(data).model);
  requestCount++;
  if (petInput && lastUserInput.includes('PET_DRAFT_FAIL_909')) return res.writeHead(500).end('fixture failure');
  if (modelPreferences && JSON.parse(data).stream===false) return res.end(JSON.stringify({
    message:{role:'assistant',content:JSON.stringify({new_memories:[{content:'合成小镇的图书馆每周三开放，代号 MEA_PREF_310。',kind:'fact'}]})},done:true
  }));
  if (toolMock?.reply(JSON.parse(data), res)) return;
  res.writeHead(200, { 'content-type': 'application/x-ndjson' });
  function write(content, done) {
    res.write(JSON.stringify({ message: {role: 'assistant', content}, done }) + '\n');
  }
  for (const [i, line] of texts.entries()) {
    const meta = { voice_text: voices?.[i] ?? line, voice_language: 'zh-CN', mood: 'happy', tts_style: '' };
    // A local model may omit the language of a valid voice line.
    if (voices && i === 0) delete meta.voice_language;
    write('<MEAPET_SEGMENT><DISPLAY>' + line + '</DISPLAY><META>' +
      JSON.stringify(meta) + '</META></MEAPET_SEGMENT>', false);
    if (!i && release) await release.promise;
  }
  write('<MEAPET_DONE />', true);
  res.end();
});
fixture.listen(0, '127.0.0.1');
await once(fixture, 'listening');
const config = {
  schema_version: 2, ui: { first_run_hint_shown: true }, tts: { enabled: false }, live2d: { enabled: false },
  voice_input: { enabled: false, input_device_index: 0 },
  model_router: {models:[{id:'fixture',protocol:'ollama_chat',api_base:'http://127.0.0.1:'+fixture.address().port,
    model:'loopback',authorized:true,billing:'local',uses:['chat','vision'],context_window:32768}]},
  llm: { mode: 'direct', direct: {
    protocol: 'ollama_chat', api_base: 'http://127.0.0.1:' + fixture.address().port,
    model: 'loopback', timeout_seconds: 80,
  } },
};
if (projectMode==='tools-local' || handoff?.provider==='ollama') {
  // Explicit opt-in for the isolated test profile. Never reuse the chat grant.
  config.model_router.models.push({
    id:'local-author',protocol:'ollama_chat',api_base:'http://127.0.0.1:11434',
    model:'qwen3.5:4b',authorized:true,billing:'local',uses:['skill_generation'],
    allow_load:true,context_window:32768
  });
}
if (handoff?.provider==='strata') {
  config.model_router.models.push({
    id:'local-author',protocol:'openai_chat',api_base:'http://127.0.0.1:8085/v1',
    model:'qwen4-35b-a3b-ud-iq4_xs',authorized:true,billing:'local',uses:['skill_generation'],
    allow_load:false,context_window:32768
  });
}
if (['tools-strata','compact-strata','model-strata'].includes(projectMode)) {
  const qwen={protocol:'openai_chat',api_base:'http://127.0.0.1:8085/v1',model:'qwen4-35b-a3b-ud-iq4_xs'};
  config.model_router={free_mode:true,local_only:true,models:[{...qwen,id:'qwen4',authorized:true,billing:'local',uses:['chat'],context_window:32768}]};
  config.llm.direct={...qwen,timeout_seconds:30};
}
if(projectMode==='router') delete config.model_router;
if(projectMode==='routing'){
  const fast=config.model_router.models[0];
  fast.preferred=['quick'];
  config.model_router.models.push(
    {...fast,id:'deep',model:'fixture-deep',preferred:['deep','code']},
    {...fast,id:'paid',model:'blocked-paid',billing:'pay_as_you_go'},
    {...fast,id:'unknown',model:'blocked-unknown',billing:'unknown'},
    {...fast,id:'cold',model:'unloaded-local'}
  );
}
if (projectMode === 'vision' || projectMode === 'vision-strata') {
  // Only the explicit vision-strata invocation may use a real inference server.
  const local = projectMode === 'vision-strata'
    ? {protocol:'openai_chat',api_base:'http://127.0.0.1:8085/v1',model:'qwen4-35b-a3b-ud-iq4_xs'}
    : {protocol:'ollama_chat',api_base:config.llm.direct.api_base,model:'loopback'};
  const policy={billing:'local',authorized:true,uses:['chat'],context_window:32768,allow_load:false};
  config.model_router={free_mode:true,local_only:true,models:[
    {...config.model_router.models[0],...policy,id:'cold',model:'unloaded-local'},
    {...local,...policy,id:'photo'}
  ]};
  config.llm.direct={...local,timeout_seconds:100};
  config.vision={enabled:false,mode:'disabled',allow_cloud:false};
  config.memory={enabled:false};
}
if (chatDefaults) {
  config.memory={enabled:false};
  config.model_router.free_mode=true;
  if (projectMode==='chat-receipts' || projectMode==='chat-local') {
    const model='qwen4-35b-a3b-ud-iq4_xs';
    const h=await (await fetch('http://127.0.0.1:8085/health',{redirect:'error'})).json();
    assert(h.loaded && h.model===model,'needs loaded local Strata Qwen4 for synthetic data only');
    config.model_router.models.push({id:'local-author',protocol:'openai_chat',api_base:'http://127.0.0.1:8085/v1',
        model,authorized:true,billing:'local',uses:['chat','vision'],allow_load:false,context_window:32768});
  }
}
if (petInput) config.memory={enabled:false};
if (modelPreferences) config.memory={enabled:true,sleep_consolidation:{enabled:true,idle_minutes:1440,min_messages:50,max_batch_messages:100}};
if (projectMode==='provider-settings') {
  config.model_router={free_mode:true,local_only:true,providers:[],models:[]};
  config.memory={enabled:false};
}
if (projectMode==='doctor-summary') {
  config.memory={enabled:true,sleep_consolidation:{enabled:false}};
  config.onebot={enabled:true,...Object.fromEntries(['forward_ws','reverse_ws','http_api','http_post','hub'].map(key=>[key,{enabled:false}]))};
}
if (projectMode==='model-preferences') {
  const first={...config.model_router.models[0],uses:['chat']};
  config.model_router={free_mode:true,local_only:true,models:[first,
    {...first,id:'deep',model:'fixture-deep',authorized:false,uses:['chat','memory']}]};
}
fs.writeFileSync(path.join(dir, 'config.json'), JSON.stringify(config));
if (petInput) petInput.seedPetEdge(dir);
const ids = [];

const useLive2d = process.argv.includes('--live2d');
let savedViewport;
const roundEven = n => (n % 1 === 0.5 ? 2 * Math.round(n / 2) : Math.round(n));
function anchor(p, a) {
  return [p.canvas_x + roundEven(p.width * a.x), p.canvas_y + roundEven(p.height * a.y)];
}

async function checkBounds(bus, win, mask) {
  const p = (await bus.request('get_live2d_preview')).payload;
  assert.match(p.image.slice(0, 35), /^data:image\/png;base64,iVBOR/);
  const s = (await bus.request('get_state')).state;
  const [x, y, w, h] = mask.enabled
    ? [p.width * (mask.cx - mask.rw), p.height * (mask.cy - mask.rh),
       p.width * (mask.cx + mask.rw), p.height * (mask.cy + mask.rh)].map(roundEven)
    : [0, 0, p.width, p.height];
  const bounds = [p.canvas_x + x, p.canvas_y + y, w - x, h - y];
  assert.deepEqual([...s.window_pos, ...s.window_size], bounds, 'IPC vs. crop coordinates');
  assert.deepEqual((await win.act()).bounds, bounds, 'Win32 vs. crop coordinates');
  return { ...p, image: undefined, bounds };
}

function wizard(bus, ui) {
  const field = id => 'document.getElementById(' + JSON.stringify(id) + ')';
  const click = id => ui.evaluate(field(id) + '.click()');
  const getConfig = async () => (await bus.request('get_config')).payload;
  const getState = async () => (await bus.request('get_state')).state;
  const save = async () => {
    await ui.evaluate(field('cfg-feedback') + ".textContent=''");
    await click('btn-cfg-save');
    await ui.poll('/保存|失败/.test(' + field('cfg-feedback') + '.textContent) && !' +
      field('cfg-feedback') + ".textContent.startsWith('正在')");
    assert.match(await ui.evaluate(field('cfg-feedback') + '.textContent'), /已保存/);
    return getConfig();
  };
  const input = (id, value) => ui.evaluate('((el) => { el.value=' + JSON.stringify(value) +
    "; for(const type of ['input','change']) el.dispatchEvent(new Event(type,{bubbles:true})) })(" +
    field('cfg-live2d-' + id) + ')');
  return { bus, field, click, getConfig, getState, save, input };
}

async function editOptions(ui, form) {
  const { bus, field, click, getConfig, save } = form;
  const value = id => ui.evaluate(field('cfg-' + id) + '.value');
  const set = (id, v) => ui.evaluate(`((el) => {
    el.value = ${JSON.stringify(v)};
    for (const type of ['input','change']) el.dispatchEvent(new Event(type,{bubbles:true}));
  })(${field('cfg-' + id)})`);
  const disk = () => JSON.parse(fs.readFileSync(path.join(dir, 'config.json'), 'utf8'));
  await ui.poll(field('cfg-feedback') + ".textContent.includes('已加载')");
  const raw = await getConfig();
  assert(!raw.onebot.enabled && !raw.tts.enabled && !raw.vision.enabled);
  if (useSpeech) {
    const { packs } = (await bus.request('list_voice_packs')).payload;
    assert(packs.some(p => p.name === 'gpt-sovits' && p.ready));
    assert(packs.some(p => p.name === 'mea-vits' && p.ready));
    assert(!packs.some(p => ['gsv-zh', 'g2p_en', 'g2p_ja'].includes(p.name)));
    await click('btn-scan-voice-packs');
    await ui.poll(field('voice-packs-list') + ".textContent.includes('gpt-sovits (就绪)')");
    const list = await ui.evaluate(field('voice-packs-list') + '.textContent');
    assert.match(list, /mea-vits \(就绪\)/);
    assert.doesNotMatch(list, /gsv-zh/);
    console.log('PASS two packaged voices listed without internal verification or frontend graphs');
  }
  // No live services or accounts. These values exist only in the disposable profile.
  const bogus = 'test-only-' + randomUUID();
  const before = fs.readFileSync(path.join(dir, 'config.json'), 'utf8');
  for (const [id, input] of [
    ['text-color', 'not-rgb'], ['ob-fwd-initial', 99], ['ob-fwd-max', 999], ['ob-fwd-max', 3600001],
    ['ob-api-timeout', 0.49], ['ob-push-timeout', 60.5],
    ['ob-queue-limit', 0], ['ob-queue-limit', 1.5], ['ob-queue-limit', 257],
    ['ob-turn-timeout', 4.5], ['ob-turn-timeout', 3601], ['ob-rev-port', 0],
    ['agent-history', -1], ['agent-history', 101], ['agent-history', 2.5], ['agent-timeout', 0],
    ['mcp-port', -1], ['mcp-port', 65536], ['mcp-port', 1.25],
    ['tts-onnx-speed', 0.29], ['tts-onnx-speed', 3.01],
    ['tts-onnx-threads', 0], ['tts-onnx-threads', 1.5], ['tts-onnx-threads', 17],
    ['tts-onnx-speaker', -1], ['tts-onnx-speaker', 1001],
  ]) {
    const original = await value(id);
    await set(id, input);
    await click('btn-cfg-save');
    await ui.poll("document.activeElement.id === 'cfg-" + id + "' && !document.activeElement.validity.valid");
    assert.equal(fs.readFileSync(path.join(dir, 'config.json'), 'utf8'), before);
    await set(id, original);
  }
  for (const bad of ['135, 2.5', '9007199254740992', '-3', 'abc']) {
    await set('ob-allow-users', bad);
    await click('btn-cfg-save');
    await ui.poll("document.activeElement.id === 'cfg-ob-allow-users' && !document.activeElement.validity.valid");
    assert.equal(fs.readFileSync(path.join(dir, 'config.json'), 'utf8'), before);
  }
  await set('ob-allow-users', '');
  assert(!['forward_ws','reverse_ws','http_api','http_post','hub'].some(k => raw.onebot[k].enabled));
  await click('cfg-onebot-enabled');
  const idle = (await save()).onebot;
  assert.equal(idle.enabled,true);
  assert.equal(disk().onebot.enabled,true);
  assert(!['forward_ws','reverse_ws','http_api','http_post','hub'].some(k=>idle[k].enabled));
  assert.equal((await bus.request('run_doctor')).payload.onebot.state,'idle');
  await click('cfg-onebot-enabled');
  const secrets = ['vision-api-key', 'tts-api-key', 'ob-hub-token', 'ob-hub-push-token', 'direct-key', 'mcp-token', 'agent-token', 'agent-session-key'];
  for (const id of secrets) {
    assert.equal(await ui.evaluate(field('cfg-' + id) + '.type'), 'password');
    await set(id, bogus);
  }
  await set('ob-allow-users', '101，202 303');
  await set('ob-allow-group-ids', '410,420');
  await set('ob-self-ids', '999');
  await set('ob-rev-port', 29443);
  await set('ob-fwd-initial', 100);
  await set('ob-fwd-max', 1300);
  await click('cfg-ob-fwd-retry');
  await set('ob-api-timeout', 0.5);
  await set('ob-push-timeout', 0.75);
  await set('ob-queue-limit', 256);
  await set('ob-turn-timeout', 3000.5);
  assert.equal(raw.voice_input.input_device_index, 0);
  assert(!raw.voice_input.enabled && !raw.voice_input.wake_word.enabled);
  assert.match(await ui.evaluate(field('voice-device-status') + '.textContent'), /重选|重新选择|原版设备/);
  await set('theme', 'light');
  await set('text-color', '#FFFFFF');
  await set('font-scale', 150);
  await set('voice-language', 'ja');
  await set('asr-precision', 'fp32');
  await set('ob-http-post-port', 29444);
  await set('ob-hub-port', 29445);
  await set('ob-hub-push-urls', 'http://127.0.0.1:29446/a\nhttp://127.0.0.1:29447/b');
  await set('direct-temperature', '0.17');
  await set('direct-timeout', 87);
  assert.equal(await ui.evaluate(field('cfg-agent-verify') + '.checked'), true);
  assert.equal(await ui.evaluate(field('cfg-agent-verify') + '.disabled'), true);
  assert.equal(await ui.evaluate(field('cfg-agent-ws') + '.checked'), false);
  assert.equal(await ui.evaluate(field('cfg-agent-ws-warning') + '.hidden'), true);
  await click('cfg-agent-ws');
  assert.equal(await ui.evaluate(field('cfg-agent-ws-warning') + '.hidden'), false);
  await set('agent-session-id', 'disposable-panel-session');
  await set('agent-history', 0);
  await set('agent-model', 'offline-test-model');
  await set('agent-timeout', 21);
  await set('agent-ca', 'test-only-cert.pem');
  await set('tts-voice', 'test-speaker');
  await set('tts-style', '测试风格');
  await set('tts-clone-dir', 'test-recordings');
  await set('tts-onnx-speed', 1.25);
  await set('tts-onnx-threads', 3);
  await set('tts-onnx-speaker', 5);
  for (const lang of ['zh','jp','en']) {
    await set('tts-ref-' + lang, lang + '-ref.wav');
    await set('tts-ref-' + lang + '-text', 'reference-' + lang);
  }
  await click('cfg-ob-allow-private');
  await click('cfg-ob-hub-allow-send');
  await click('cfg-ob-hub-publish');
  const saved = await save();
  assert(!saved.onebot.enabled && !saved.tts.enabled && !saved.vision.enabled);
  assert(!JSON.stringify(saved).includes(bogus), 'IPC leaked test key');
  for (const id of secrets) assert.equal(await value(id), '***', id);
  assert.deepEqual(saved.onebot.allow.users, [101,202,303]);
  assert.deepEqual(saved.onebot.allow.group_ids, [410,420]);
  assert.deepEqual(saved.onebot.self_ids, [999]);
  assert.equal(saved.onebot.allow.private, !raw.onebot.allow.private);
  assert.equal(saved.onebot.hub.allow_send, !raw.onebot.hub.allow_send);
  assert.equal(saved.onebot.hub.publish_events, !raw.onebot.hub.publish_events);
  assert.equal(saved.onebot.hub.push_urls.length, 2);
  assert.equal(saved.onebot.http_post.port, 29444);
  assert.equal(saved.onebot.hub.port, 29445);
  assert.equal(saved.llm.direct.temperature, 0.17);
  assert.equal(saved.llm.direct.timeout_seconds, 87);
  assert.equal(saved.tts.voice, 'test-speaker');
  assert.equal(saved.tts.style, '测试风格');
  assert.equal(saved.tts.reference_audios.zh.text, 'reference-zh');
  assert.equal(saved.llm.mode, 'direct');
  assert.equal(saved.llm.agent.allow_insecure_ws, true);
  assert.equal(saved.llm.agent.history_turns, 0);
  assert.equal(await value('agent-session-id'), 'disposable-panel-session');
  await click('cfg-agent-ws');
  await set('agent-history', 100);
  assert.equal(saved.ui.theme, 'light');
  assert.equal(saved.ui.text_color, '#FFFFFF');
  assert.equal(saved.display.font_scale, 1.5);
  assert.equal(await ui.evaluate("getComputedStyle(document.body).color"), 'rgb(28, 28, 30)');
  assert.equal(await ui.evaluate("getComputedStyle(document.body).fontSize"), '21px');
  assert.match(await ui.evaluate(field('appearance-note') + '.textContent'), /已保留原字色/);
  for (const width of [390, 640, 920]) {
    await ui.command('Emulation.setDeviceMetricsOverride', {width, height:800, deviceScaleFactor:1, mobile:false});
    const layout = await ui.evaluate(`(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const wizard = document.getElementById('tab-wizard');
      const visible = [...wizard.querySelectorAll('input.text-input, select.select-input')].filter(el => el.clientWidth);
      return { overflow: wizard.scrollWidth - wizard.clientWidth, count: visible.length,
        clipped:visible.filter(el => el.clientHeight < parseFloat(getComputedStyle(el).fontSize) * 1.2).map(el => el.id),
        offscreen:visible.filter(el => {
          const box = el.getBoundingClientRect();
          return box.left < -1 || box.right > innerWidth + 1;
        }).map(el => el.id) };
    })()`);
    assert(layout.count > 12 && layout.overflow <= 2 && !layout.clipped.length && !layout.offscreen.length,
      JSON.stringify({width, layout}));
  }
  await ui.command('Emulation.clearDeviceMetricsOverride');
  await set('text-color', '304050');
  await set('font-scale', 125);
  assert.equal(saved.voice_input.input_device_index, 0);
  assert.equal(saved.voice_input.language, 'ja');
  assert.equal(saved.voice_input.asr.precision, 'fp32');
  // Synthetic option only. This test does not enumerate or open real microphones.
  await ui.evaluate(field('cfg-voice-device') + ".add(new Option('Mock input', 'Mock input'))");
  await set('voice-device', 'Mock input');
  await set('voice-language', 'auto');
  await set('tts-ref-zh', 'next.wav');
  await set('tts-ref-en', 'other.wav');
  await set('tts-ref-en-text', 'replacement');
  await set('vision-api-key', '$MEAPET_TEST_KEY');
  const updated = await save();
  assert.equal(updated.vision.api_key, '$MEAPET_TEST_KEY');
  assert.equal(updated.ui.text_color, '#304050');
  assert.equal(updated.display.font_scale, 1.25);
  assert.equal(await ui.evaluate("getComputedStyle(document.body).color"), 'rgb(48, 64, 80)');
  console.log('PASS large text at 3 widths, light theme, contrast fallback and custom color');
  assert.equal(updated.tts.reference_audios.zh.text, '');
  assert.equal(updated.tts.reference_audios.jp.text, 'reference-jp');
  assert.equal(updated.tts.reference_audios.en.text, 'replacement');
  const local = disk();
  for (const cfg of [saved, updated, local]) {
    assert.equal(cfg.tts.clone_dir, 'test-recordings');
    assert.equal(cfg.tts.onnx_speed, 1.25);
    assert.equal(cfg.tts.onnx_num_threads, 3);
    assert.equal(cfg.tts.onnx_speaker, 5);
    assert(!cfg.tts.voice_clone);
  }
  assert.equal(local.tts.api_key, bogus);
  assert.equal(local.llm.direct.api_key, bogus);
  assert.equal(local.onebot.hub.access_token, bogus);
  assert.equal(local.onebot.hub.push_token, bogus);
  assert.equal(local.agent_control.auth_token, bogus);
  for (const cfg of [saved, updated, local]) {
    assert.equal(cfg.llm.agent.session_id, 'disposable-panel-session');
    assert.equal(cfg.llm.agent.model, 'offline-test-model');
    assert.equal(cfg.llm.agent.timeout_seconds, 21);
    assert.equal(cfg.llm.agent.tls.verify, true);
    assert.equal(cfg.llm.agent.tls.ca_file, 'test-only-cert.pem');
  }
  assert.equal(local.onebot.reverse_ws.port, 29443);
  assert.equal(local.onebot.forward_ws.reconnect, false);
  assert.equal(local.onebot.forward_ws.reconnect_initial_ms, 100);
  assert.equal(local.onebot.forward_ws.reconnect_max_ms, 1300);
  assert.equal(local.onebot.http_api.timeout_s, 0.5);
  assert.equal(local.onebot.hub.push_timeout_s, 0.75);
  assert.equal(local.onebot.queue.max_pending, 256);
  assert.equal(local.onebot.queue.turn_timeout_s, 3000.5);
  for (const key of ['reverse_ws','http_post','hub']) assert(!local.onebot[key].allow_insecure_remote);
  assert(!local.onebot.enabled);
  assert.equal(await value('voice-device'), 'Mock input');
  assert.equal(local.voice_input.input_device_name, 'Mock input');
  assert.equal(local.voice_input.input_device_index, undefined);
  assert.equal(local.voice_input.language, 'auto');
  assert(!local.voice_input.enabled && !local.voice_input.wake_word.enabled);
  console.log('PASS legacy microphone selection, ASR and OneBot limits without activating devices or accounts');
  assert.equal(local.llm.agent.auth_token, bogus);
  assert.equal(local.llm.agent.session_key, bogus);
  assert.equal(local.llm.agent.history_turns, 100);
  assert.equal(local.llm.agent.allow_insecure_ws, false);
  console.log('PASS Agent session, history bounds, TLS defaults, CA path and masked routing key');
  assert.deepEqual(local.onebot.allow.users, [101,202,303]);
  console.log('PASS wizard, safe integer checks, API key masking, allow lists and trilingual prompts');
}

async function checkSkills(ui, bus) {
  const field = id => "document.getElementById('task-" + id + "')";
  const ready = () => ui.poll(field('editor') + ".getAttribute('aria-busy') === 'false'");
  const click = async id => {
    await ready();
    await ui.evaluate(field(id) + ".click()");
  };
  const set = async (id, value) => {
    await ready();
    await ui.evaluate(field(id) + ".value = " + JSON.stringify(value));
  };
  const expect = (id, text) => ui.poll(field(id) + ".textContent.includes(" + JSON.stringify(text) + ")");
  const manage = (action, pluginId, body = '') => ui.evaluate(
    'window.__TAURI__.core.invoke("manage_plugin", ' + JSON.stringify({ action, pluginId, package: body }) + ')');
  const when = async (label, expression) => {
    try { await until(label, () => ui.evaluate(expression), 35000); }
    catch (error) {
      console.log('Task panel', await ui.evaluate("['name','match','message','stage'].map(k=>document.getElementById('task-'+k).textContent)"));
      throw error;
    }
  };
  const before = requestCount;
  await assert.rejects(bus.request('skill_task', {request:{action:'list'}}), /本机控制面板/);
  await assert.rejects(bus.request('manage_plugin', {action:'approve_cli',plugin_id:'codex',package:'0'.repeat(64)}), /本机控制面板/);
  await ui.evaluate("document.querySelector('[data-tab=tasks]').click()");
  await when('local skills', field('library') + '.childElementCount === 5');
  await set('query', '退款对账');
  await ui.evaluate(field('search') + '.requestSubmit()');
  await expect('name', '退款余额');
  await set('input', '{"original":542,"refunds":[{"id":"r1","amount":100},{"id":"r1","amount":100}]}');
  await click('run');
  await when('running or review', field('editor') + '.hidden');
  await ui.evaluate("document.querySelector('[data-tab=chat]').click()");
  assert.equal(await ui.evaluate("document.getElementById('chat-input').value"), '尚未发送的草稿');
  await when('skill verified while chat remains active', field('result') + '?.textContent === "442"');
  await ui.evaluate("document.querySelector('[data-tab=tasks]').click()");
  await expect('mark','待确认');
  await sleep(200);
  await click('once');
  await when('single use', field('message') + '.textContent.includes("已完成")');
  const codex = fs.readFileSync(path.join(import.meta.dirname, '../cli-adapters/codex.json'), 'utf8');
  assert((await manage('install','',codex)).ok);
  await ui.evaluate("document.querySelector('[data-tab=plugins]').click()");
  const cli = "document.querySelector('[data-plugin=codex]')";
  await ui.poll(cli + '?.textContent.includes("审核参数")');
  await ui.evaluate(cli + '.querySelector("button").click()');
  await ui.poll(cli + '.querySelector(".plugin-review")?.textContent.includes("SHA-256")');
  await ui.evaluate(cli + '.querySelector(".plugin-review button").click()');
  await ui.poll(cli + '?.textContent.includes("已启用")');
  await ui.evaluate("document.querySelector('[data-tab=tasks]').click()");
  await ui.poll(field('route') + '.querySelector("option[value=\'adapter:codex\']") !== null');
  await set('query', '逐行去重并排序');
  await ui.evaluate(field('search') + '.requestSubmit()');
  await when('compound goal requires sorting', '!' + field('author') + '.hidden && ' + field('contract') + '.value === "sorted_unique"');
  await set('route', 'strata');
  await ui.evaluate(field('route') + '.dispatchEvent(new Event("change"))');
  assert.equal(await ui.evaluate(field('model') + '.value'), 'qwen4-35b-a3b-ud-iq4_xs');
  await set('input', 'synthetic-data-not-shared');
  await click('preview');
  await when('local Strata approval only', field('review') + '.textContent.includes("127.0.0.1:8085")');
  assert(!await ui.evaluate(field('review') + '.querySelectorAll("details")[2].textContent.includes("synthetic-data-not-shared")'));
  await ui.evaluate(field('review') + '.querySelector("button:last-child").click()');
  await when('return to editor', '!' + field('editor') + '.hidden');
  await set('route', 'adapter:codex');
  await ui.evaluate(field('route') + '.dispatchEvent(new Event("change"))');
  await set('input', 'm\nz\na\nm');
  await click('preview');
  await when('manual prompt', field('review') + '.querySelector("textarea") !== null');
  const doc = JSON.parse(fs.readFileSync(path.join(import.meta.dirname, '../examples/skills/sorted-unique.json'), 'utf8'));
  const reply = JSON.stringify({steps:doc.workflow.steps,tests:doc.tests});
  await ui.evaluate(field('review') + '.querySelector("textarea").value = ' + JSON.stringify(reply));
  await ui.evaluate(field('review') + '.querySelector("button").click()');
  await when('verified workflow', field('result') + '?.textContent === "a\\nm\\nz"');
  assert.equal(await ui.evaluate(field('library') + '.querySelector("[data-id=sorted-unique]")'), null);
  await click('install');
  await when('explicit installation', field('message') + '.textContent.includes("已安装")');
  await expect('name', '去重后排序');
  await set('input', 'c\nb\nc');
  await click('run');
  await when('reuse', field('result') + '?.textContent === "b\\nc"');
  assert.equal(await ui.evaluate(field('install')), null);
  await click('once');
  await when('complete', field('message') + '.textContent.includes("已完成")');
  assert.equal(requestCount, before);
  assert.equal(await ui.evaluate("document.getElementById('tab-tasks').scrollWidth > document.getElementById('tab-tasks').clientWidth + 2"),false);
  assert((await manage('remove','codex')).ok);
  console.log('PASS Tauri skill permission gate, refund ID, chat draft, CLI review, manual fixture, installation and local reuse');
}

// A flat gray test rectangle, generated in the isolated directory. Its aspect
// ratio makes the native hot switch observable without capturing the desktop.
async function checkAppearance(ui, bus) {
  const manage = (action, pluginId = '', body = '') => ui.evaluate(
    'window.__TAURI__.core.invoke("manage_plugin", ' + JSON.stringify({ action, pluginId, package: body }) + ')');
  const size = async () => (await bus.request('get_state')).state.window_size;
  const original = await size();
  assert.deepEqual(original, [128,128]);
  const u32 = n => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
  const chunk = (key, bytes) => {
    const b = Buffer.concat([Buffer.from(key), bytes]);
    return Buffer.concat([u32(bytes.length), b, u32(crc32(b))]);
  };
  const gray = Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR',Buffer.concat([u32(2),u32(1),Buffer.from([8,0,0,0,0])])),
    chunk('IDAT',deflateSync(Buffer.from([0,128,128]))),chunk('IEND',Buffer.alloc(0))]);
  const folder = path.join(dir, 'addons/appearances/my-avatar');
  fs.mkdirSync(folder, {recursive: true});
  fs.writeFileSync(path.join(folder, 'sprite.png'),gray);
  const manifest = fs.readFileSync(path.join(import.meta.dirname, '../examples/plugins/sprite.json'), 'utf8');
  const id = 'local-sprite';
  const auto = await manage('install','',manifest);
  assert(auto.payload.plugins.find(p => p.id === id).enabled);
  await until('activate personal gray 2:1 test image', async () => (await size())[1] === 64);
  await manage('disable',id);
  await until('restore square after deactivation',async () => (await size())[1] === 128);
  await manage('enable',id);
  await until('reactivate without restart',async () => (await size())[1] === 64);
  await manage('remove',id);
  await until('restore square after removal',async () => (await size())[1] === 128);
  console.log('PASS 128px gray square, auto-enable local gray rectangle, disable, re-enable and remove without restart');
}

async function checkPlugins(ui, bus) {
  const example = n => path.join(import.meta.dirname, '../examples/plugins/greeting-' + n + '.json');
  const updates = path.join(dir, 'addons', 'updates');
  fs.mkdirSync(updates, { recursive: true });
  const staged = path.join(updates, 'greeting.json');
  const status = "document.getElementById('plugin-status').textContent";
  const list = "document.getElementById('plugin-list')";
  const ready = "!document.getElementById('install-plugin').disabled";
  const shown = text => ui.poll(ready + ' && ' + list + '.textContent.includes(' + JSON.stringify(text) + ')');
  const click = async text => {
    const button = 'Array.from(' + list + '.querySelectorAll("button")).find(b => b.textContent === ' + JSON.stringify(text) + ')';
    await ui.poll(ready + ' && !!' + button);
    await ui.evaluate(button + '.click()');
  };
  await ui.evaluate("document.querySelector('[data-tab=plugins]').click()");
  await ui.poll(ready + " && " + status + ".includes('尚未安装')");
  const pkg = JSON.stringify(fs.readFileSync(example(1), 'utf8'));
  await ui.evaluate('window.__TAURI__.core.invoke("manage_plugin", { action:"install", pluginId:"", package:' + pkg + ' })');
  const check = () => ui.evaluate("document.getElementById('check-plugins').click()");
  fs.copyFileSync(example(2), staged);
  await check();
  await shown('更新到 1.1.0');
  fs.appendFileSync(staged, ' ');
  await click('更新到 1.1.0');
  await ui.poll(ready + ' && ' + status + ".includes('SHA-256')");
  await shown('1.0.0');
  fs.copyFileSync(example(2), staged);
  await ui.evaluate(list + ".querySelector('input').click()");
  await ui.poll(ready + ' && ' + list + ".querySelector('input').checked");
  await click('停用');
  await shown('已停用');
  await check();
  await click('更新到 1.1.0');
  await shown('1.1.0 · 已停用');
  assert(await ui.evaluate(list + ".querySelector('input').checked"));
  await click('启用');
  await shown('已启用');
  await click('回滚到 1.0.0');
  await shown('1.0.0 · 已启用');
  await click('卸载');
  await click('取消');
  await click('卸载');
  await click('确认卸载');
  await ui.poll(ready + " && " + status + ".includes('尚未安装')");
  assert(fs.existsSync(staged));
  console.log('PASS plugin update, changed-file rejection, preferences, rollback and confirmed removal');
  const manage = (action, pluginId, body = '') => ui.evaluate(
    'window.__TAURI__.core.invoke("manage_plugin", ' + JSON.stringify({ action, pluginId, package: body }) + ')');
  const growth = fs.readFileSync(path.join(import.meta.dirname, '../examples/plugins/growth-1.json'), 'utf8');
  assert((await manage('install', '', growth)).ok);
  await check();
  await shown('养成 · affection · 1.0.0');
  await click('在线更新');
  const form = "document.querySelector('.plugin-online')";
  assert.equal(await ui.evaluate(form + '.checkValidity()'), false);
  await ui.evaluate(form + ".querySelector('[type=url]').value = 'http://example.invalid/bad.json'");
  await ui.evaluate(form + ".querySelector('[type=text]').value = '0'.repeat(64)");
  assert.equal(await ui.evaluate(form + '.checkValidity()'), false);
  await ui.evaluate(form + ".querySelector('[type=url]').value = 'https://example.invalid/sample.json'");
  assert.equal(await ui.evaluate(form + '.checkValidity()'), true);
  await click('取消');
  const snapshot = async () => (await bus.request('get_growth')).payload;
  const score = (await snapshot()).affection;
  assert(Number.isInteger(score));
  const checkAffection = async () => {
    await assert.rejects(bus.request('care_pet', {action:'feed'}), /已移除照料操作/);
    assert.deepEqual(await snapshot(), {affection:score});
    const res = await ui.evaluate("window.__TAURI__.core.invoke('get_growth')");
    assert.equal(res.ok,true);
    assert.deepEqual(res.payload,{affection:score});
  };
  await checkAffection();
  fs.copyFileSync(path.join(import.meta.dirname, '../examples/plugins/growth-2.json'), path.join(updates, 'affection.json'));
  await check();
  await click('更新到 1.1.0');
  await shown('1.1.0 · 已启用');
  await checkAffection();
  await click('停用');
  await shown('已停用');
  await checkAffection();
  assert((await manage('remove', 'affection')).ok);
  console.log('PASS HTTPS form validation and affection-only contract across API 2 upgrade and disable');
}

async function checkControl(ui, win, form) {
  const { bus, click, field, getConfig, save } = form;
  const set = async (key, value) => ui.evaluate(`((el) => {
    el.value = ${JSON.stringify(value)};
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })(${field('cfg-mcp-' + key)})`);
  const secret = () => JSON.parse(fs.readFileSync(path.join(dir, 'config.json'), 'utf8')).agent_control.auth_token;
  const original = secret();
  assert.match(original, /^test-only-/);
  await ui.evaluate("document.getElementById('mcp-details').open=true");
  await click('cfg-mcp-enabled');
  await set('port', 0);
  await click('cfg-mcp-http');
  assert.equal(await ui.evaluate(field('cfg-mcp-warning') + '.hidden'), false);
  await click('cfg-mcp-http');
  // Fail validation before saving or binding. Keep all sockets on loopback.
  for (const [key, value, expected] of [['allowed-ip', 'invalid', 'IP'], ['cert', 'missing.pem', 'cert_file']]) {
    const prev = await ui.evaluate(field('cfg-mcp-' + key) + '.value');
    await set(key, value);
    await ui.evaluate(field('cfg-feedback') + ".textContent=''");
    await click('btn-cfg-save');
    await ui.poll(field('cfg-feedback') + ".textContent.includes('保存失败')");
    assert((await ui.evaluate(field('cfg-feedback') + '.textContent')).includes(expected));
    assert.equal((await getConfig()).agent_control.enabled, false);
    await set(key, prev);
  }
  const active = (await save()).agent_control;
  assert(active.enabled && active.listen_host === '127.0.0.1' && active.allowed_agent_ip === '127.0.0.1');
  assert.equal(active.auth_token, '***');
  const status = async () => (await bus.request('run_doctor')).payload.companion_mcp;
  const { state, endpoint } = await status();
  assert.equal(state, 'running');
  assert.match(endpoint, /^http:\/\/127\.0\.0\.1:\d+\/mcp$/);
  async function tools(token) {
    const response = await fetch(endpoint, {
      method: 'POST', headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' }),
    });
    if (response.ok) assert.equal((await response.json()).result.tools.length, 4);
    else await response.text();
    return response.status;
  }
  assert.equal(await tools(original), 200);
  const dialog = () => win.act('control-dialog');
  async function choose(action) {
    // Windows can hide the previous dialog before its worker clears BUSY.
    // Retry only an explicit rejection, never a pending or accepted request.
    const feedback = field('cfg-mcp-feedback') + '.textContent';
    await until('accepted ' + action, async () => {
      await ui.evaluate(feedback + "=''; document.querySelector('[data-mcp-action=" + action + "]').click()");
      const reply = await until('response to ' + action, () => ui.evaluate(feedback));
      if (reply.includes('请先处理已打开的本机确认窗口')) return false;
      assert.match(reply, /请在桌宠的本机窗口确认/);
      return true;
    });
    return until('local ' + action + ' confirmation', dialog);
  }
  for (const action of ['reveal', 'copy', 'rotate']) {
    await choose(action);
    await win.act('control-no');
    await until('denied ' + action, async () => !(await dialog()));
    assert(secret() === original);
  }
  const confirmation = await choose('rotate');
  await win.act('control-yes');
  await until('updated disposable token', () => secret() !== original);
  await until('rotation notice', async () => { const h = await dialog(); return h && h !== confirmation; });
  await win.act('control-done');
  await until('rotation notice closed', async () => !(await dialog()));
  const changed = secret();
  assert.equal((await status()).endpoint, endpoint);
  assert.equal(await tools(original), 401);
  assert.equal(await tools(changed), 200);
  assert(!JSON.stringify(bus.frames).includes(changed));
  assert(!JSON.stringify(await getConfig()).includes(changed));
  assert.equal(await ui.evaluate(field('cfg-mcp-token') + '.value'), '***');
  await click('cfg-mcp-enabled');
  await save();
  assert.equal((await status()).state, 'disabled');
  assert(secret() === changed, 'saving the old masked form must keep the new token');
  console.log('PASS MCP validation, local denial, token rotation, no disclosure and listener shutdown');
}

async function editViewport(bus, win, ui, form) {
  const { field, click, getState, getConfig, save, input } = form;
  await click('l2d-crop-summary');
  await ui.poll(field('l2d-crop-details') + '.open && !' + field('btn-l2d-preview-refresh') + '.disabled');
  assert(await ui.evaluate(field('l2d-preview-img') + '.hidden'), 'sprite has no preview');
  await click('cfg-live2d-enabled');
  const full = await save();
  assert(full.live2d.enabled);
  assert(!full.live2d.window_mask.enabled);
  await until('hot switch to Live2D', async () => (await getState()).render_mode === 'live2d', 25000);
  const p = await checkBounds(bus, win, full.live2d.window_mask);
  await click('btn-l2d-preview-refresh');
  await ui.poll(field('l2d-preview-img') + '.naturalWidth > 0');
  assert(await ui.evaluate('(() => {' +
    "const img = document.getElementById('l2d-preview-img'), c = document.createElement('canvas');" +
    "c.width = c.height = 80; const ctx = c.getContext('2d'); ctx.drawImage(img, 0, 0, 80, 80);" +
    'const rgba = ctx.getImageData(0,0,80,80).data; return rgba.some((v,i) => i%4===3 && v>160)' +
    ' && rgba.some((v,i) => i%4===3 && !v); })()'), 'preview must show model on transparent canvas');
  await click('btn-l2d-crop-reset');
  const mask = await save();
  assert.deepEqual(mask.live2d.window_mask, {enabled:true,cx:0.54,cy:0.4,rw:0.3,rh:0.4});
  await until('cropped height', async () => (await getState()).window_size[1] < p.height);
  const cropped = await checkBounds(bus, win, mask.live2d.window_mask);
  assert.deepEqual(anchor(cropped, mask.live2d.placement_anchor), anchor(p, mask.live2d.placement_anchor));
  console.log('PASS sprite to live model, transparent full preview, physical crop and hit bounds');

  for (const width of [390, 640, 920]) {
    await ui.command('Emulation.setDeviceMetricsOverride', {width, height:800, deviceScaleFactor:1, mobile:false});
    const layout = await ui.evaluate(`(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const details = document.querySelector('#l2d-crop-details');
      const stage = document.querySelector('#l2d-preview-stage').getBoundingClientRect();
      const img = document.querySelector('#l2d-preview-img').getBoundingClientRect();
      return { overflow: details.scrollWidth - details.clientWidth, left:stage.x, right:stage.right,
        width:stage.width, height:stage.height, image:img.width };
    })()`);
    assert(layout.overflow <= 2 && layout.left >= 0 && layout.right <= width + 1 &&
      layout.width > 100 && Math.abs(layout.image - layout.width) < 4 &&
      Math.abs(layout.width / layout.height - p.width / p.height) < 0.02, JSON.stringify({width,layout}));
  }
  await ui.command('Emulation.clearDeviceMetricsOverride');
  async function drag(id, dx, dy) {
    const q = await ui.evaluate(`(async() => {
      const el = document.getElementById('${id}');
      el.scrollIntoView({block:'center', behavior:'instant'});
      await new Promise(requestAnimationFrame);
      const b = el.getBoundingClientRect();
      const x = b.x+b.width/2, y=b.y+b.height/2;
      return { x,y,hit:document.elementFromPoint(x,y)?.id };
    })()`);
    assert.equal(q.hit, id);
    const {x,y} = q;
    for (const [type,mx,my,buttons] of [['mousePressed',x,y,1], ['mouseMoved',x+dx,y+dy,1], ['mouseReleased',x+dx,y+dy,0]]) {
      await ui.command('Input.dispatchMouseEvent', {type, x:mx, y:my, button:'left',buttons,clickCount:1});
    }
  }
  await drag('l2d-anchor-pin', -14, -24);
  assert(await ui.evaluate('Number(' + field('cfg-live2d-anchor-y') + '.value)<78'));
  assert.deepEqual((await getConfig()).live2d, mask.live2d, 'drag must not write before save');
  const moved = await save();
  const still = await checkBounds(bus, win, mask.live2d.window_mask);
  assert.deepEqual(still, cropped, 'moving pivot alone moved pet');
  const pivot = anchor(still, moved.live2d.placement_anchor);
  await drag('l2d-handle-se', -12, -17);
  await drag('l2d-crop-box', 3, 9);
  const edited = await save();
  assert(edited.live2d.window_mask.rh < mask.live2d.window_mask.rh);
  assert(edited.live2d.window_mask.cy > edited.live2d.window_mask.rh);
  await until('crop drag applied', async () => (await getState()).window_size[1] < cropped.bounds[3]);
  const shrunk = await checkBounds(bus, win, edited.live2d.window_mask);
  assert.deepEqual(anchor(shrunk, edited.live2d.placement_anchor), pivot);
  await input('scale', 125);
  await input('crop-left', 20);
  await ui.evaluate("const sizeControl = document.getElementById('cfg-display-size'); sizeControl.value='110'; sizeControl.dispatchEvent(new Event('input'))");
  const zoom = await save();
  assert.equal(zoom.display.size_factor, Math.fround(1.1));
  assert.equal(zoom.live2d.scale, 1.25);
  await until('resize applied', async () => (await getState()).window_size[1] > shrunk.bounds[3]);
  const enlarged = await checkBounds(bus, win, zoom.live2d.window_mask);
  assert(Math.abs(Math.max(enlarged.width, enlarged.height) - Math.max(p.width, p.height) * 1.375) <= 2);
  assert.deepEqual(anchor(enlarged, zoom.live2d.placement_anchor), pivot);
  await click('cfg-live2d-mask-enabled');
  const off = await save();
  await until('full canvas restored', async () => (await getState()).window_size[1] === enlarged.height);
  assert.deepEqual(anchor(await checkBounds(bus, win, off.live2d.window_mask), off.live2d.placement_anchor), pivot);
  await click('cfg-live2d-mask-enabled');
  const again = await save();
  await until('crop restored', async () => (await getState()).window_size[1] === enlarged.bounds[3]);
  assert.deepEqual(await checkBounds(bus, win, again.live2d.window_mask), enlarged);
  savedViewport = { ...enlarged, mask:again.live2d.window_mask };
  console.log('PASS 3 widths, drag pivot, resize and move crop, edit number, scale and restore');
}

// With --speech the last process also exercises chat through the actual
// native GPT-SoVITS worker. The only HTTP requests go to the fixture above.

const doc = { name: '进度.md', body: 'abcd'.repeat(2200) + '这里是文件末尾', text: '请阅读这份附件' };

function checkMetadata(turn) {
  assert.equal(turn.user_text, doc.text);
  assert.deepEqual(turn.file_attachments, [{
    file_name: doc.name, sha256: createHash('sha256').update(doc.body).digest('hex'),
  }]);
  assert(!JSON.stringify(turn).includes('这里是文件末尾'));
}

function addTestFiles(ui, entries) {
  // Use File objects in this test WebView only. No system clipboard, disk
  // picker or real documents are accessed.
  return ui.evaluate(`(() => {
    const input = document.getElementById('chat-attach-input');
    const transfer = new DataTransfer();
    for (const [name, body] of ${JSON.stringify(entries)})
      transfer.items.add(new File([body], name, {type:'text/plain'}));
    input.files = transfer.files;
    input.dispatchEvent(new Event('change', {bubbles:true}));
  })()`);
}

async function checkAttachments(bus, ui, getTimeline) {
  const add = entries => addTestFiles(ui,entries);
  const clear = () => ui.evaluate(`(() => {
    for (let i = document.querySelectorAll('.attach-chip-rm').length; i > 0; i--) document.querySelector('.attach-chip-rm').click();
  })()`);
  const count = n => ui.poll(`document.querySelectorAll('.attach-chip').length === ${n}`);
  await ui.evaluate("document.querySelector('[data-tab=chat]').click()");
  await ui.poll("!document.getElementById('composer-shell').hidden");
  const baseHeight = await ui.evaluate("document.getElementById('composer-shell').offsetHeight");
  const longName = '很长的文件名'.repeat(8) + '.csv';
  await add(Array.from({length:12}, () => [longName, 'abcd']));
  await count(12);
  const layout = await ui.evaluate(`(() => {
    const chips = document.getElementById('attachment-chips');
    const first = chips.querySelector('.attach-name');
    return [first.title, first.scrollWidth > first.clientWidth, chips.scrollWidth > chips.clientWidth,
      new Set([...chips.children].map(item => item.offsetTop)).size,
      document.getElementById('attachment-total').textContent,
      document.getElementById('composer-shell').offsetHeight > ${baseHeight},
      chips.getBoundingClientRect().bottom <= document.getElementById('chat-input').getBoundingClientRect().top];
  })()`);
  assert.deepEqual(layout, [longName, true, true, 1, '文本约 624 tokens', true, true]);
  await ui.evaluate("document.querySelector('.attach-chip-rm').click()");
  await count(11);
  await clear();
  await ui.poll(`document.getElementById('attachment-tray').hidden && document.getElementById('composer-shell').offsetHeight === ${baseHeight}`);
  console.log('PASS single row with 12 duplicate filenames, totals, overflow and remove');

  const start = bus.frames.length;
  const before = requestCount;
  // The router fixture has a larger context than the old 8K default.
  // One CJK character costs about 1.5 tokens in the host's estimate.
  const maxContext = Math.max(...config.model_router.models.map(m => m.context_window));
  await add([['超长.txt','字'.repeat(maxContext)]]);
  await count(1);
  await ui.evaluate(`document.getElementById('chat-input').value=${JSON.stringify(doc.text)};document.getElementById('chat-form').requestSubmit()`);
  await ui.poll("document.getElementById('composer-feedback').textContent.includes('超出上下文预算')");
  assert.equal(await ui.evaluate("document.getElementById('chat-input').value"), doc.text);
  await count(1);
  assert.equal(requestCount, before);
  assert(!bus.frames.slice(start).some(f => f.event_kind === 'turn_started'));
  await clear();
  await add([[doc.name, doc.body]]);
  await count(1);
  await ui.evaluate("document.getElementById('chat-form').requestSubmit()");
  const { turn_id } = await bus.event('turn_finished', start);
  ids.push(turn_id);
  assert.equal(requestCount, before + 1);
  assert(lastUserInput.includes('<<FILE: ' + doc.name + '>>\n' + doc.body + '\n<<END FILE>>'));
  const turn = (await getTimeline()).turns.at(-1);
  assert.equal(turn.turn_id, turn_id);
  checkMetadata(turn);
  await count(0);
  console.log('PASS over-budget draft preserved, all 8807 characters delivered, only metadata in timeline');
}

async function checkSpeech(bus, win, getTimeline, ui) {
  const original = (await bus.request('get_config')).payload;
  const cfg = structuredClone(original);
  Object.assign(cfg.tts, {
    enabled: true, engine: 'gpt_sovits', voice_lang: 'zh-CN', sync_with_audio: true,
    sentence_streaming: true, gsv_root: '', reference_audios: {}, voice_clone: false, gsv_timeout_seconds: 120,
    translation: { prefer_model_target_lang: false, translate_when_unsupported: false },
  });
  const save = async data => {
    const result=await ui.evaluate('window.__TAURI__.core.invoke("save_config",'+JSON.stringify({configJson:JSON.stringify(data)})+')');
    assert(result?.ok,'voice change requires a verified local panel');
    return result;
  };
  await save(cfg);
  const start = bus.frames.length;
  const growthBefore = (await bus.request('get_growth')).payload.affection;
  texts = ['已经九点半啦。你还在写代码吗？先把文件保存好，站起来喝口水，伸个懒腰。'];
  await bus.request('submit_chat', { text: '合成时取消' });
  const abandoned = (await bus.event('turn_started', start)).turn_id;
  const worker = await until('in-flight voice process', () => win.act('voice-pid'), 30000);
  await bus.request('cancel_turn');
  const cancelled = await bus.event('turn_cancelled', start, 10000);
  assert.equal(cancelled.turn_id, abandoned);
  await until('cancelled voice process exits', async () => (await win.act('voice-pid')) !== worker, 10000);
  const record = (await getTimeline()).turns.find(t => t.turn_id === abandoned);
  assert.equal(record?.status, 'cancelled');
  assert.deepEqual(record.segments, []);
  assert.equal((await bus.request('get_growth')).payload.affection, growthBefore);
  console.log('PASS cancel during inference, worker released and no chat reward');

  async function sendAndCheck(label, hasAudio) {
    const start = bus.frames.length;
    await bus.request('submit_chat', { text: label });
    const { turn_id } = await bus.event('turn_finished', start, 255000);
    const events = bus.frames.slice(start);
    const bubbles = events.filter(f => f.event_kind === 'bubble_finalize').map(f => f.payload);
    assert.deepEqual(bubbles.map(b => b.segment.display_text), texts);
    const updates = events.filter(f => f.event_kind === 'bubble_update').map(f => f.payload);
    if (voices) {
      assert.deepEqual(bubbles.map(b => b.segment.voice_text), voices);
      assert.deepEqual(updates.map(b => [b.index, b.text]), [[0, texts[0]]]);
    } else {
      assert.equal(updates.length, 0);
    }
    for (const [index, b] of bubbles.entries()) {
      assert.equal(b.turn_id, turn_id);
      assert.equal(b.segment.index, index);
      assert.equal(b.has_audio, hasAudio);
      assert(b.duration_ms > 0);
    }
    const warnings = events.filter(f => f.event_kind === 'status_update' && f.payload.state === 'tts_unavailable');
    assert.equal(warnings.length, hasAudio ? 0 : texts.length);
    assert(!JSON.stringify(warnings).includes('missing-test-model'));
    const saved = (await getTimeline()).turns.find(t => t.turn_id === turn_id);
    assert.equal(saved?.status, 'complete');
    assert.deepEqual(saved.segments.map(s => s.display_text), texts);
  }
  texts = ['你好呀，这是语音试听测试。括号里的说明只显示。', '晚安。'];
  voices = ['你好呀，这是语音试听测试。快看，快看，窗外下雪了！', '晚安。'];
  await sendAndCheck('取消后再发两段', true);
  voices = undefined;
  const stale = bus.frames.slice(start).filter(f => f.payload?.turn_id === abandoned);
  assert.equal(stale.filter(f => f.event_kind === 'turn_cancelled').length, 1);
  assert(!stale.some(f => ['bubble_finalize', 'turn_failed', 'turn_finished'].includes(f.event_kind)));
  console.log('PASS three spoken sentences in two final bubbles, correct voice text and no stale completion');
  cfg.tts.gsv_root = path.join(dir, 'missing-test-model');
  await save(cfg);
  texts = ['这段回复要保留完整的文字。'];
  await sendAndCheck('仅文字回退', false);
  await save(original);
  console.log('PASS missing model keeps text and reports a safe status');
}

async function run(round) {
  const endpoint = 'actions-' + randomUUID();
  const profile = path.join(dir, 'webview-' + round);
  const log = fs.openSync(path.join(dir, 'desktop-' + round + '.log'), 'w');
  const child = spawn(path.join(useSkills ? dir : bin, 'meapet-desktop.exe'), [
    '--no-audio', '--config', round <= 0 ? 'fresh.json' : 'config.json',
    '--db', round <= 0 ? 'fresh.db' : 'memory.db', '--ipc-endpoint', endpoint,
    '--panel-bin', panel, '--exit-after-ms', projectMode || (useSpeech && round === 2) ? '360000' : '150000',
  ], { cwd: dir, windowsHide: true, stdio: ['ignore', log, log], env: {
    ...process.env, ...peerEnv, MEA_PET_CONTROL_TOKEN: '', MEAPET_CONTROL_TOKEN: '', WEBVIEW2_USER_DATA_FOLDER: profile,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=0 --remote-debugging-address=127.0.0.1',
    NO_PROXY: 'localhost,127.0.0.1', no_proxy: 'localhost,127.0.0.1',
  } });
  fs.closeSync(log);
  const win = nativeWindows(child.pid);
  const waitFor = (label, predicate) => until(label, async () => predicate(await win.act()));
  let bus, ui;
  try {
    bus = await ipc(endpoint, child);
    await waitFor('tray and pet', w => (trayless || w.tray) && w.pet);
    if (projectMode) {
      if(petInput){
        await petInput.exercisePetInput({dir,child,win,bus,until,calls:()=>requestCount,images:()=>receivedImages,latest:()=>lastUserInput});
        bus.shutdown();
        await until('pet lab exit',()=>child.exitCode!==null);
        assert.equal(child.exitCode,0);
        await waitFor('task panel exited',w=>!w.panels);
        return;
      }
      // Private Windows desktops have no Explorer notification area.
      if (trayless) {
        assert(await win.act('double-pet'));
        await (await import('./test-pet-input.mjs')).openFromFloat({child,win,dir,until});
      }
      else await win.act('show-panel');
      await waitFor('isolated task panel', w => w.panel && w.panels === 1);
      ui = await webview(profile);
      const panelArgs={ui,dir,bus,until,round,calls:()=>requestCount};
      if (modelPreferences) {
        await (await import('./test-model-preferences.mjs')).exerciseModelPreferences({...panelArgs,strata:projectMode==='model-strata'});
      } else if (projectMode==='doctor-summary') {
        await (await import('./test-doctor-summary.mjs')).exerciseDoctor(panelArgs);
      } else if (projectMode==='provider-settings') {
        await (await import('./test-provider-settings.mjs')).exerciseProviders(panelArgs);
      } else if (projectMode==='plugin-tab') {
        await (await import('./test-plugin-tab.mjs')).exercisePluginTab(panelArgs);
      } else if (projectMode==='mcp-services') {
        await (await import('./test-mcp-services.mjs')).exerciseMcp(panelArgs);
      } else if (['compact','compact-strata'].includes(projectMode)) {
        await (await import('./test-context-control.mjs')).exerciseContext({...panelArgs,strata:projectMode==='compact-strata'});
      } else if (['language','onebot-idle'].includes(projectMode)) {
        await (await import('./test-chat-language.mjs')).exerciseLanguage({...panelArgs,mode:projectMode});
      } else if (chatDefaults) {
        const {exerciseChatDefaults} = await import('./test-chat-defaults.mjs');
        await exerciseChatDefaults({ui,dir,bus,until,round,receipts:projectMode==='chat-receipts',local:projectMode==='chat-local',calls:()=>requestCount});
      } else if (['inventory','vision','vision-strata'].includes(projectMode)) {
        const {exercisePanel} = await import('./test-panel-tools.mjs');
        await exercisePanel({ui,dir,bus,until,mode:projectMode,calls:()=>requestCount,images:()=>receivedImages});
      } else if (toolMock || projectMode==='tools-edit' || projectMode==='tools-strata' || projectMode==='tools-local' || handoff) {
        const {exerciseTools} = await import('./test-chat-tools.mjs');
        await exerciseTools({ui, dir, bin, bus, until, endpoint, mock: toolMock, localAuthor: projectMode==='tools-local',
          editAttachments:projectMode==='tools-edit'? entries=>addTestFiles(ui,entries) : null,
          handoff, checkCards:process.argv.includes('--check-cards'), calls: () => requestCount});
      } else if (['router','routing'].includes(projectMode)) {
        const {exerciseRouter} = await import('./test-model-router.mjs');
        await exerciseRouter({ui,dir,mode:projectMode,until,bus,calls:()=>requestCount,routedModels});
      } else {
        const { exerciseChecklist } = await import('./test-project-task.mjs');
        await exerciseChecklist({ ui, dir, mode: projectMode, until, pid: child.pid });
      }
      ui.close();
      ui = null;
      if (trayless) bus.shutdown();
      else { bus.close(); await win.act('exit'); }
      await until('task lab exit', () => child.exitCode !== null);
      assert.equal(child.exitCode, 0);
      await waitFor('task panel exited', w => !w.panels);
      return;
    }
    if (round <= 0) {
      const fresh = () => JSON.parse(fs.readFileSync(path.join(dir, 'fresh.json'), 'utf8'));
      await until('first hint recorded', async () => (await bus.request('get_config')).payload.ui.first_run_hint_shown);
      assert(fresh().ui.first_run_hint_shown);
      const reduced = "document.documentElement.hasAttribute('data-reduced-motion')";
      if (round === 0) {
        await waitFor('automatic first-run wizard', w => w.panel && w.panels === 1);
        ui = await webview(profile);
        await ui.poll("document.querySelector('[data-tab=wizard]').ariaSelected === 'true'");
        await ui.poll("document.getElementById('cfg-feedback').textContent.includes('已加载')");
        assert.equal(await ui.evaluate(reduced), false);
        await ui.evaluate("document.getElementById('cfg-reduced-motion').click()");
        await ui.poll(reduced);
        await ui.poll("getComputedStyle(document.getElementById('route-open')).transitionDuration === '0s'");
        await until('persist reduced motion', () => fresh().display.reduced_motion);
        await ui.evaluate("document.getElementById('cfg-theme').value='light'");
        await ui.evaluate("document.getElementById('cfg-font-scale').value=125");
        const updated = await wizard(bus, ui).save();
        assert.equal(updated.ui.theme, 'light');
        assert.equal(updated.display.font_scale, 1.25);
        console.log('PASS first run opens setup, records one hint and applies reduced motion immediately');
      } else {
        await sleep(450);
        const state = await win.act();
        assert(!state.bubble && !state.panels, 'startup must not repeat the hint or open another wizard');
        await win.act('show-panel');
        await waitFor('chat instead of wizard', w => w.panel && w.panels === 1);
        ui = await webview(profile);
        await ui.poll("document.activeElement.id === 'chat-input'");
        await ui.poll(reduced);
        await ui.poll("document.documentElement.dataset.theme === 'light' && getComputedStyle(document.body).fontSize === '17.5px'");
        console.log('PASS restart skips setup, restores theme, type size and reduced motion before visiting settings');
      }
      ui.close();
      ui = null;
      bus.close();
      await win.act('exit');
      await until('clean setup exit', () => child.exitCode !== null);
      assert.equal(child.exitCode, 0);
      await waitFor('setup panel exited', w => !w.panels);
      return;
    }
    const getTimeline = async () => (await bus.request('get_timeline', {limit: 20})).payload;
    assert.deepEqual((await getTimeline()).turns.map(t => t.turn_id), ids);
    if (round === 1) {
      await win.act('hide-pet');
      await waitFor('WM_CLOSE hides only the pet', w => !w.pet && w.tray);
      await bus.request('set_expression', {name: 'happy'});
      await sleep(250);
      assert.equal((await win.act()).pet, false);
      await win.act('toggle-pet');
      await waitFor('tray restores pet', w => w.pet);
      await until('sprite has opaque hit points', () => win.act('hit-pet'));
      for (const expected of [true, false]) {
        await win.act('toggle-standby');
        await until('standby=' + expected, async () =>
          (await bus.request('get_state')).state.standby_click_through === expected);
        await until('native click-through=' + expected, async () => (await win.act('hit-pet')) === !expected);
      }
      console.log('PASS hide, restore, standby and IPC while hidden');
      release = Promise.withResolvers();
    }
    const before = bus.frames.length;
    await bus.request('submit_chat', {text: '第' + round + '轮验收'});
    const first = await bus.event('bubble_finalize', before);
    assert.equal(first.segment.display_text, texts[0]);
    const turnId = first.turn_id;
    assert(!ids.includes(turnId));
    ids.push(turnId);
    if (round === 1) {
      assert.equal((await getTimeline()).active_turn_id, turnId);
      await waitFor('streaming native bubble', w => w.bubble);
      await win.act('reply');
      await waitFor('new panel launched despite connected IPC probe', w => w.panels === 1 && w.panel);
      ui = await webview(profile);
      await ui.poll("document.querySelector('.reply-focus-badge')?.textContent.includes('生成中')");
      console.log('PASS cold panel launch by clicking streaming reply');
      release.resolve();
      release = null;
    }
    const finished = await bus.event('turn_finished', before);
    assert.equal(finished.turn_id, turnId);
    const history = (await getTimeline()).turns;
    assert.deepEqual(history.map(t => t.turn_id), ids);
    assert.deepEqual(history.at(-1).segments.map(s => s.display_text), texts);
    if (round === 1) {
      const fullReply = "document.querySelector('.reply-focus-body')?.textContent";
      await ui.poll(fullReply + ' === ' + JSON.stringify(texts.join('\n')));
      assert.equal(await ui.evaluate("document.querySelector('.turn-card--target')?.dataset.turnId"), turnId);
      console.log('PASS full two-part reply refreshed on completion');
      const esc = "document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}))";
      await ui.evaluate("document.getElementById('chat-input').value='尚未发送的草稿';document.dispatchEvent(new CompositionEvent('compositionstart'))");
      await ui.evaluate(esc);
      await sleep(150);
      assert((await win.act()).panel, 'Escape must respect IME');
      await ui.evaluate("document.dispatchEvent(new CompositionEvent('compositionend'))");
      await sleep(90);
      await ui.evaluate(esc);
      await waitFor('Esc hides panel', w => w.panels === 1 && !w.panel);
      await win.act('show-panel');
      await waitFor('tray restores panel', w => w.panels === 1 && w.panel);
      await ui.poll("document.activeElement.id === 'chat-input'");
      assert.equal(await ui.evaluate("document.getElementById('chat-input').value"), '尚未发送的草稿');
      console.log('PASS IME, Escape, draft and tray focus');
      await ui.evaluate(esc);
      await waitFor('hidden panel before pet double click', w => !w.panel && w.panels === 1);
      await win.act('show-panel');
      await waitFor('tray restores chat', w => w.panel && w.panels === 1);
      await ui.poll("document.activeElement.id === 'chat-input'");
      assert.equal(await ui.evaluate("document.getElementById('chat-input').value"), '尚未发送的草稿');
      console.log('PASS tray action restores focused chat with draft');
      if (process.argv.includes('--plugins')) {
        await checkPlugins(ui, bus);
        if (!useLive2d) await checkAppearance(ui, bus);
      }
      if (useSkills) await checkSkills(ui, bus);
      await ui.evaluate("document.querySelector('[data-tab=wizard]').click()");
      await ui.poll("document.querySelector('[data-tab=wizard]').ariaSelected === 'true'");
      const form = wizard(bus, ui);
      await editOptions(ui, form);
      if (process.argv.includes('--control')) await checkControl(ui, win, form);
      if (useLive2d) await editViewport(bus, win, ui, form);
      const pos = bus.frames.length;
      await bus.request('submit_chat', {text:'第二次唤起'});
      const repeat = await bus.event('turn_finished', pos);
      assert(!ids.includes(repeat.turn_id));
      ids.push(repeat.turn_id);
      await waitFor('updated native bubble size', w => w.bubble && w.bubbleBounds?.[3] === 74);
      console.log('PASS Win32 bubble follows the 125% font setting after reload');
      await win.act('reply');
      await ui.poll("document.querySelector('.turn-card--target')?.dataset.turnId === " + JSON.stringify(repeat.turn_id));
      assert.equal(await ui.evaluate(fullReply), texts.join('\n'));
      assert.equal((await win.act()).panels, 1);
      console.log('PASS click finished reply from another tab without duplicating the panel');
      await checkAttachments(bus, ui, getTimeline);
      await ui.evaluate(esc);
      await waitFor('hidden panel before tray exit', w => !w.panel && w.panels === 1);
      ui.close();
      ui = null;
    } else {
      assert.deepEqual(history.map(t => t.user_text), ['第1轮验收', '第二次唤起', doc.text, '第2轮验收']);
      checkMetadata(history[2]);
      console.log('PASS restart preserved four distinct transcripts and only the attachment metadata');
      const { tts, voice_input, onebot, llm } = (await bus.request('get_config')).payload;
      assert.equal(voice_input.input_device_name, 'Mock input');
      assert.equal(voice_input.asr.precision, 'fp32');
      assert.equal(voice_input.language, 'auto');
      assert.equal(llm.agent.session_key, '***');
      assert.equal(llm.agent.session_id, 'disposable-panel-session');
      assert.equal(onebot.queue.turn_timeout_s, 3000.5);
      assert(!onebot.enabled && !voice_input.enabled);
      assert.equal(tts.clone_dir, 'test-recordings');
      assert.equal(tts.onnx_speed, 1.25);
      assert.equal(tts.onnx_num_threads, 3);
      assert.equal(tts.onnx_speaker, 5);
      assert(!tts.enabled && !tts.voice_clone);
      console.log('PASS restart preserved offline TTS parameters and opt-in state');
      if (useLive2d) {
        const {mask, ...expected} = savedViewport;
        assert.deepEqual(await checkBounds(bus, win, mask), expected, 'restored position/size/crop');
        console.log('PASS restart preserved Live2D position/scale/crop');
      }
      if (useSpeech) {
        await win.act('show-panel');
        ui=await webview(profile);
        await checkSpeech(bus, win, getTimeline, ui);
      }
    }
    // Release the probe before Win32 closes the server end of the pipe.
    bus.close();
    await win.act('exit');
    await until('tray exit', () => child.exitCode !== null);
    assert.equal(child.exitCode, 0);
    await waitFor('hidden panel exited with pet', w => !w.panels);
  } finally {
    release?.resolve();
    ui?.close();
    bus?.close();
    await win.act('close-panel').catch(() => {});
    win.close();
    if (child.exitCode === null) child.kill();
  }
}
try {
  if (process.argv.includes('--first-run')) {
    await run(0);
    await run(-1);
  }
  if (projectMode) {
    await run(projectMode === 'reuse' ? 2 : 1);
    if (['chat-defaults','onebot-idle','model-preferences','provider-settings'].includes(projectMode)) await run(2);
  } else {
    await run(1);
    await run(2);
    console.log('PASS desktop actions and panel lifecycle');
  }
} finally {
  fixture.close();
  fixture.closeAllConnections();
}
