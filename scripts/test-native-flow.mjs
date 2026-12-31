// Executed only by the private desktop fixture in test-native-panel.mjs.
// Location, pid, process ancestry and the exact temporary profile are also
// checked by the PowerShell/C# probe. No real model, external tool or account.
import assert from 'node:assert/strict';
import {setTimeout as wait} from 'node:timers/promises';
const walk='周末想沿河散步，帮我安排一个两小时的小计划。';
const answer=[
  '## 周六的河边散步',
  '下午四点出门，沿着树荫走到石桥。留出 **半小时** 休息，不用赶路。',
  '',
  '1. 先走四十分钟，看看桥边的花。',
  '2. 在河边坐一会儿，再从小路慢慢走回来。',
  '',
  '如果开始下雨，就把后半程换成附近的书店。'
].join('\n');
const codeQuestion='把刚才的路程换算成分钟，给我一个简单的 Rust 示例。';
const codeAnswer=['可以把 **去程和回程** 相加，休息时间单独计算。','',
    '```rust','let walking = 40 + 50;','let total = walking + 30;','```',
    '这里的 `total` 是 120 分钟，正好两个小时。'].join('\n');
let done;
export const delayed=text=>text.includes(walk);
export const responseFor=text=>delayed(text)?answer:text.includes(codeQuestion)?codeAnswer:null;
export function waitForReading(){
  return new Promise(resolve=>{
    const timer=setTimeout(resolve,35000);
    done=()=>{clearTimeout(timer);resolve();};
  });
}

export async function exerciseNativeFlow({probe,view,field,body,click,snap,edit,bus,calls,until,draft,chat}) {
  const composer=s=>field(s,'composer');
  const exercise=name=>probe('exercise',name);
  const pos=()=>probe('position','read');
  const ready=ms=>wait(ms||180);
  const pick=async value=>{
    const before=await pos();
    await probe('position',value);
    await until('scroll '+value,async()=>await pos()!==before);
    // Wait for the end of the animated travel, not its first visible step.
    if(value==='up'||value==='down') {
      const positions=[before];
      let stable=0;
      for(let i=0;i<32 && stable<5;i++){
        const now=await pos(),last=positions.at(-1);
        assert(value==='up'?now<=last:now>=last,'wheel changed direction while settling');
        if(last===now)stable++;else{positions.push(now);stable=0;}
        await wait(19);
      }
      assert.equal(stable,5,'wheel failed to settle');
      console.log('wheel positions',positions.join(' '));
    }
    return pos();
  };
  const width=async compact=>{
    await probe(compact?'narrow':'wide');
    await view('width transition',s=>(s.width<450*s.dpi/96)===compact);
    await ready();
  };
  const rect=(s,key)=>{const {x,y,w,h}=field(s,key);return [x,y,w,h];};
  // Start at the same client size that the wide/narrow round trip restores.
  await width(false);
  const empty=await view('native empty greeting',s=>field(s,'chat.greeting')&&field(s,'send'));
  const sendRect=rect(empty,'send');
  await snap('chat-welcome');
  await draft('保留这段原生输入选区和一份合成草稿');
  await exercise('focus');
  await click('nav.theme');
  const theme=await exercise('selection');
  assert.deepEqual([theme.start,theme.end],[2,7]);
  await click('nav.tools');
  await click('nav.chat');
  const selection=await exercise('selection');
  assert.deepEqual([selection.start,selection.end,selection.focused],[2,7,true]);
  await probe('draft',Array.from({length:45},(_,i)=>'第 '+(i+1)+' 行合成示例').join('\n'));
  await ready();
  const editor=await exercise('editor');
  assert.equal(editor.lines,45);
  await snap('flow-composer');
  console.log('PASS retained selection, 45-line native editor, drag, track paging, wheel and keyboard');

  await click('nav.memory');
  await view('profile',s=>field(s,'new') && field(s,'view'));
  await click('new');
  await edit('name','测试习惯');
  await edit('content','周五整理开发记录，核对未完成事项。');
  await click('save');
  const hasRecord=s=>field(s,'delete.0') && body(s).includes('测试习惯');
  await view('synthetic profile',hasRecord);
  const first=await snap('flow-memory');
  const dark=first.brightness<128;
  for(const theme of dark?['dark','light']:['light','dark']){
    if((theme==='dark')!==dark) await click('nav.theme');
    await click('delete.0');
    await until('native confirmation',async()=>(await probe('state')).dialog);
    await ready();
    await probe('prompt',theme); // takes only the fixture dialog and sends WM_CLOSE
    await until('closed confirmation',async()=>!(await probe('state')).dialog);
    await view('dialog close did not approve deletion',hasRecord);
  }
  const combo=await exercise('combo');
  assert.deepEqual([combo.initial,combo.tentative,combo.afterEsc,combo.selected],[0,1,0,1]);
  console.log('PASS native modal close denied twice, themed list opened, Esc cancelled, then explicit selection');
  assert.equal(calls.length,0);

  await click('nav.chat');
  for(let n=1;n<=9;n++)await chat('长对话示例，第'+n+'次。'+'阳台上的小花今天开了，下午可以去散步。'.repeat(8));
  await ready();
  const duringSelection='选字时保持这份输入';
  await draft(duringSelection);
  const chosen=await exercise('bubble');
  assert.deepEqual([chosen.focused,chosen.start,chosen.end,chosen.lines],[true,0,'收到，合成回声'.length,1],
    'the full final CJK character must remain visible and selectable');
  await snap('flow-selected-response');
  assert((await exercise('bubble-escape')).focused);
  await view('unchanged composer after text selection',s=>composer(s)?.label===duringSelection);
  console.log('PASS real read-only bubble selection and Esc return to untouched draft, no clipboard access');
  await exercise('track');
  await pick('up');
  const old=await pick('up');
  const heldPosition=await pos();
  assert.equal(heldPosition,old);
  await width(true);
  const narrowPos=await pos();
  await width(false);
  const wideAgain=await pos();
  assert(Math.abs(wideAgain-old)<=1,'wrapping the transcript twice lost the original source line');
  console.log('PASS reflow reading position, wide to narrow to wide',old,narrowPos,wideAgain);
  await click('nav.tools');
  await click('nav.chat');
  await ready(400);
  assert.equal(await pos(),old,'chat lost its reading position');
  console.log('read before/after switching pages',old,await pos());
  assert(!field(await probe('state'),'nav.jump_latest'),'unchanged history marked as new');
  await click('nav.theme');
  assert.equal(await pos(),old,'theme moved history');
  await pick('end');
  const single=await view('single-line composer',s=>composer(s)?.label===duringSelection);
  assert.deepEqual(rect(single,'send'),sendRect);
  await probe('draft','第一行\n');
  await ready();
  const two=await probe('state');
  console.log('composer geometry',rect(single,'composer'),rect(two,'composer'),'second-line length',composer(two)?.label?.length,rect(two,'send'),await exercise('selection'));
  await snap('chat-second-line');
  await view('empty second line expands the composer',s=>composer(s)?.h>composer(single).h &&
      composer(s).label.replaceAll('\r\n','\n')==='第一行\n' && field(s,'send').y===sendRect[1]);
  await draft(walk);
  await exercise('focus');
  await exercise('send-once');
  try {
    const waiting=await view('waiting one turn',s=>calls.length===10 && field(s,'cancel') && composer(s)?.label==='' && field(s,'chat.progress'));
    assert.equal(waiting.controls.some(c=>c.label==='工具辅助'),false);
    assert.deepEqual(rect(waiting,'cancel'),sendRect);
    await draft('等她回复时，我还可以先写下一句。');
    await exercise('page-up');
    const oldPos=await pos();
    await click('attach');
    // choose polls the owned dialog's controls. A full State snapshot here
    // races shell initialization and can block on unrelated WM_GETTEXT calls.
    await probe('choose');
    await until('private picker returned to chat',async()=> {
      const s=await probe('state');
      return s.ready && !s.dialog;
    });
    const withFile=await view('next draft image while reply pending',s=>field(s,'detach.0') && field(s,'cancel'));
    assert.deepEqual(rect(withFile,'cancel'),sendRect);
    assert.equal(await pos(),oldPos,'attaching the next image changed reading position');
    assert.equal(calls.at(-1).images.length,0);
    await snap('chat-next-image');
    await click('view.detach.0');
    const preview=await view('thumbnail clicked, not removed',s=>field(s,'chat.preview.close') && field(s,'detach.0'));
    assert.equal(composer(preview).label,composer(withFile).label);
    assert.deepEqual(rect(preview,'cancel'),sendRect);
    await snap('chat-preview');
    await probe('preview-escape');
    await view('return to unsent thumbnail',s=>!field(s,'chat.preview.close') && field(s,'detach.0'));
    assert((await exercise('selection')).focused);
    assert.equal(calls.length,10);
    console.log('PASS preview and Esc preserved attachment, composer focus and pending reply');
    const before=await view('return available',s=>field(s,'nav.jump_latest')?.label==='回到最新');
    const y=await pos();
    await snap('chat-reply-pending');
    const mark=bus.frames.length;
    await probe('double');
    await until('floating editor above the active turn',()=>probe('float'));
    await probe('hold-next');
    await until('second draft retained with the busy reason',()=>probe('held'));
    assert.equal(calls.length,10);
    await probe('hide-held');
    await click('nav.tools');
    await view('read another page while busy',s=>field(s,'manage'));
    done();
    await until('first turn completed in background',()=>bus.frames.slice(mark).some(f=>f.event_kind==='turn_finished'));
    await ready(300);
    assert(!bus.frames.slice(mark).some(f=>['turn_cancelled','turn_started'].includes(f.event_kind)));
    await click('nav.chat');
    const after=await view('new reply waits while reading',s=>field(s,'nav.jump_latest')?.label==='有新消息' &&
       body(s).includes('周六的河边散步') && field(s,'send'));
    assert.equal(await pos(),y,'incoming answer moved the history');
    assert.deepEqual(rect(after,'composer'),rect(before,'composer'));
    assert.deepEqual(rect(after,'send'),sendRect);
    assert.equal(composer(after).label,composer(before).label);
    assert(field(after,'detach.0') && calls.length===10,'reply consumed next attachment');
    console.log('PASS floating chat kept a second draft without cancelling or replaying, hidden reply marked unread');
    await click('detach.0');
    await view('unsent image removed',s=>!field(s,'detach.0') && composer(s)?.label===composer(before).label);
    assert.equal(await pos(),y);
    console.log('PASS picking and removing the next attachment while reading never sent it');
    await snap('chat-unread');
    await click('nav.jump_latest');
    await view('back at the end',s=>!field(s,'nav.jump_latest'));
    assert((await pos())>y);
    console.log('PASS pending, new message and return kept the send button, draft and reading position',y,sendRect);
  } finally {done?.();}
  await draft('');
  await snap('chat-structured');
  await exercise('hover');
  try {await snap('chat-hover');}
  finally {await exercise('cancel-copy');}
  const marked=await exercise('rich');
  assert(marked.focused && marked.start<marked.end);
  await snap('chat-rich-selected');
  assert((await exercise('rich-escape')).focused);
  await draft(codeQuestion);
  await click('send');
  await view('code and following paragraph',s=>body(s).includes('let total') && field(s,'send') && composer(s)?.label==='');
  await snap('chat-code');
  assert.equal(calls.length,11);
  console.log('PASS native multiline selection, source text intact, copy press cancelled, two replies with no clipboard access');
  const held='调整大小时保留这份草稿';
  await draft(held);
  const resize=await probe('size-loop');
  assert(resize.sameComposer && resize.sameNav && resize.distinctEditorWidths>2);
  await view('input after resize',s=>composer(s)?.label===held);
  console.log('PASS 60 synthetic width requests, same native editor and navigation; distinct sampled widths',resize.distinctEditorWidths);
  await width(true);
  await exercise('track');
  await snap('flow-narrow');
  await click('nav.plugins');
  const plugins=s=>field(s,'inspect_claude-code') && field(s,'inspect_antigravity');
  const inventory=await view('connector list',plugins);
  const categoryRects=s=>['all','connectors','appearance'].map(k=>{
    const {x,y,w,h}=field(s,k);
    return [x,y,w,h];
  });
  const fixed=categoryRects(inventory);
  assert(fixed[0][2]>=Math.floor(76*inventory.dpi/96),'reserve room for the active four-character caption');
  for(const key of ['appearance','connectors','all']){
    await click(key);
    const s=await view('selected '+key,m=>field(m,'all') &&
      (key==='appearance'?!field(m,'inspect_claude-code'):plugins(m)));
    assert.deepEqual(categoryRects(s),fixed,'filter changed the position of a neighboring button');
    await snap('flow-filter-'+key);
  }
  console.log('PASS narrow plugin filters keep legible widths and fixed positions',JSON.stringify(fixed));
  await exercise('track');
  const pluginY=await pick('up');
  await click('nav.chat');
  await click('nav.plugins');
  await view('return to plugins',plugins);
  await ready(400);
  assert.equal(await pos(),pluginY,'inventory reload moved the list');
  console.log('PASS scrollbars at both widths, stable chat and plug-in reading positions');

  await click('nav.settings');
  await view('settings',s=>field(s,'save')&&field(s,'reload')&&field(s,'discard'));
  await width(false);
  for(const key of ['tools','pet','audio','privacy','messages','checks','models']){
    await click('group_'+key);
    const state=await view('settings '+key,s=>field(s,'advanced')&&field(s,'save'));
    assert(field(state,'group_'+key).x<field(state,'advanced').x);
    const page=state.controls.find(c=>c.kind==='meapetnativeflow');
    const sections=state.controls.filter(c=>c.key.startsWith('group_'));
    assert.equal(sections.length,7);
    for(const tab of sections) {
      assert(tab.x+tab.w+Math.round(10*state.dpi/96)<page.x,'scrolling pane covers '+tab.key);
    }
    assert(field(state,'save').y>=page.y+page.h,'floating footer overlaps the form');
    if(key==='tools') await snap('flow-settings-columns');
  }
  await click('models');
  await view('model selector',s=>field(s,'model.kind'));
  await width(true);
  await click('nav.back');
  await view('compact settings back',s=>field(s,'save')&&field(s,'group_models'));
  await click('nav.chat');
  await view('draft after subpages',s=>composer(s)?.label===held);
  assert.equal(calls.length,11);
  assert.equal((await bus.turns()).length,11);
  console.log('PASS all seven settings sections, fixed actions, compact Back, exactly eleven synthetic conversations');
}
