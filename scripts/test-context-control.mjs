// Run only via test-desktop-actions.mjs in its disposable, isolated WebView.
// The offline case never talks to Strata. The opt-in case sends three fixed
// lines about an imaginary village. Never consult a real profile or desktop.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

export async function exerciseContext({ui, dir, bus, until, strata, calls}) {
  assert.match(path.basename(dir), /^mea-actions-/);
  const config = JSON.parse(fs.readFileSync(path.join(dir, 'config.json'), 'utf8'));
  assert.equal(config.llm.mode, 'direct');
  assert.notEqual(config.memory?.enabled, false);
  const entries = config.model_router.models.filter(m => m.authorized && m.uses.includes('chat'));
  assert.equal(entries.length, 1);
  const [entry] = entries;
  assert.equal(entry.billing, 'local');
  if (strata) {
    assert.equal(entry.protocol, 'openai_chat');
    assert.equal(entry.model, 'qwen4-35b-a3b-ud-iq4_xs');
    assert.match(entry.api_base, /^http:\/\/127\.0\.0\.1:8085(?:\/v1)?\/?$/);
  } else {
    assert.equal(entry.protocol, 'ollama_chat');
    assert.equal(entry.model, 'loopback');
    assert.match(entry.api_base, /^http:\/\/127\.0\.0\.1:\d+$/);
    assert.notEqual(new URL(entry.api_base).port, '11434');
  }

  const ev = text => ui.evaluate(text);
  const q = selector => 'document.querySelector(' + JSON.stringify(selector) + ')';
  const idle = '!' + q('#btn-send') + '.disabled && !' + q('#btn-cancel-turn') +
    '.classList.contains("cancel-turn-btn--active")';
  const history = async () => {
    const result = await ev('window.__TAURI__.core.invoke("get_timeline", {limit:20})');
    assert(result.ok, result.detail);
    return result.payload.turns;
  };
  const snapshot = async name => {
    const {data} = await ui.command('Page.captureScreenshot', {format:'png'});
    fs.writeFileSync(path.join(dir, name + '.png'), Buffer.from(data, 'base64'));
  };
  const submit = async text => {
    await ui.poll(idle);
    const start = bus.frames.length;
    await ev(q('#chat-input') + '.value=' + JSON.stringify(text) + ';' +
      q('#chat-input') + '.dispatchEvent(new Event("input",{bubbles:true}));' +
      q('#btn-send') + '.click()');
    return start;
  };
  const compact = async (text, expected, failed = false) => {
    const old = await history();
    const count = calls();
    const start = await submit(text);
    const outcome = await until('context action terminal state', async () => {
      const status = await ev('({idle:' + idle + ', feedback:' + q('#composer-feedback') +
        '.textContent, input:' + q('#chat-input') + '.value})');
      const frames = bus.frames.slice(start);
      assert(!frames.some(f => f.event_kind === 'turn_started'), 'context command must never become a chat');
      if (!status.idle || !status.feedback || status.feedback.startsWith('正在')) return;
      return status;
    }, strata ? 190000 : 15000);
    assert.match(outcome.feedback, expected);
    assert.equal(outcome.input, failed ? text : '');
    assert.equal(calls(), count, 'context action must not reach an anonymous model');
    assert.equal(await ev('!!document.querySelector("dialog[open]")'), false);
    assert.deepEqual(await history(), old, 'must not add, alter or delete a chat turn');
    assert(!bus.frames.slice(start).some(f => /^(turn_|bubble_)/.test(f.event_kind)));
  };
  const chat = async text => {
    const count = calls();
    const start = await submit(text);
    const ended = await until('synthetic conversation', () => bus.frames.slice(start)
      .find(f => ['turn_finished','turn_failed','turn_cancelled'].includes(f.event_kind)), strata ? 100000 : 15000);
    assert.equal(ended.event_kind, 'turn_finished', ended.payload.safe_message);
    await ui.poll(idle);
    assert.equal(await ev(q('#chat-input') + '.value'), '');
    const events = bus.frames.slice(start);
    const submitted = events.filter(f => f.event_kind === 'turn_started');
    assert.equal(submitted.length, 1);
    assert.equal(submitted[0].payload.user_text, text);
    assert.equal(calls(), count + (strata ? 0 : 1), 'one ordinary local turn, no rerouting');
    const turns = await history();
    assert(turns.some(t => t.turn_id === ended.payload.turn_id && t.user_text === text));
    const result = events.filter(f => f.event_kind === 'bubble_finalize' &&
      f.payload.turn_id === ended.payload.turn_id).map(f => f.payload.segment.display_text).join('');
    assert(result.trim(), 'the ordinary chat must receive a response');
    return result;
  };

  await ui.poll(q('.tab-btn[data-tab="chat"]') + ' && !!window.__TAURI__?.core');
  await ev(q('.tab-btn[data-tab="chat"]') + '.click()');
  await ui.poll(q('#route-open') + '?.textContent.includes("免费")');
  assert.equal((await history()).length, 0, 'only a blank isolated profile may run this test');
  await compact('/compact', /暂无需要压缩/);
  await compact('请帮我压缩一下当前对话。', /暂无需要压缩/);
  assert.equal(calls(), 0);
  console.log('PASS empty timeline, exact command and natural language handled locally without chat, tools or model');
  if (!strata) {
    await snapshot('compact-short');
    for (const ordinary of [
      '/compact 有什么用？',
      '别压缩上下文，照常聊天就好。',
      '资料在 C:/demo/compact/notes.txt 里。',
      '这个文件压缩后大概有多大？',
    ]) await chat(ordinary);
    await compact('麻烦把当前对话压缩一下吧', /本机聊天模型|没有向其他服务发送对话/, true);
    await snapshot('compact-blocked');
    console.log('PASS questions, negation, paths, file compression remain ordinary chat; untrusted loopback blocked, draft and timeline intact');
    return;
  }

  await chat('我们编一个童话。记住故事里的小镇叫青柚镇，镇口有一座桥。请只回复“记住了”。');
  await chat('故事里还来了一只小白猫。请只回复“收到”。');
  const original = await history();
  assert.equal(original.length, 2);
  await compact('麻烦把当前对话压缩一下吧', /已在本机压缩旧对话/);
  await snapshot('compact-strata');
  await compact('/compact', /暂无需要压缩/);
  assert.deepEqual(await history(), original);
  await ev(q('#btn-refresh-timeline') + '.click()');
  await ui.poll(q('#timeline-list') + '.textContent.includes("青柚镇") && ' +
    q('#timeline-list') + '.textContent.includes("小白猫")');
  console.log('PASS Strata manual compaction, duplicate skipped, two original exchanges still visible after reload');
  const answer = await chat('刚才故事里的小镇叫什么名字？只回答镇名。');
  const after = await history();
  assert.equal(after.length, 3);
  for (const turn of original) assert.deepEqual(after.find(t => t.turn_id === turn.turn_id), turn);
  assert.equal(calls(), 0);
  await snapshot('compact-followup');
  assert.match(answer, /青柚/, 'the actual local follow-up did not recall the synthetic village name');
  console.log('PASS local Strata continued once and recalled the synthetic name, no extra turns or fallback');
}
