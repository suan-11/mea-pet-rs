// Pure JS regression for diagnostic copy, sanitisation, actions and overlapping requests.
// Uses only synthetic data and the checked-in markup. No Tauri process, accounts or network.
import {strict as assert} from "node:assert";
import {readFileSync} from "node:fs";
import {doctorView, refreshDoctor} from "../apps/meapet-panel/ui/doctor.js";
const secret = "C:/private/path/SECRET-ABC-123.json ERR_666 at service.js:58";
const payload = {
 overall_ready: false, summary:{chat:"configured", memory:"ready"},
 backend:{state:"missing_api_key", endpoint:secret}, config:{path:secret}, memory:{path:secret},
 tts:{enabled:false,active_engine:"mimo",mimo:{state:"missing_api_key",reason:secret}},
 voice:{enabled:false,asr:{state:"load_failed",reason:secret}},
 vision:{state:"disabled"},watcher:{enabled:false},
 onebot:{state:"idle"},companion_mcp:{state:"disabled"}
};
const base = doctorView(payload);
assert.equal(base.title,"聊天已配置");
assert.deepEqual(base.optional.map(item=>item.state), ["disabled","disabled","disabled","disabled","idle","disabled"]);
assert.deepEqual(base.trouble,[]);
assert.ok(!JSON.stringify(base).includes("SECRET"));
assert.equal(doctorView({overall_ready:true}).core[0].state, "unknown");
const bad = doctorView({...payload,summary:{chat:secret,memory:"__proto__"},onebot:{state:secret},companion_mcp:{state:"failed",reason:secret}});
assert.ok(!JSON.stringify(bad).includes("SECRET"));
assert.ok(bad.core.every(item=>item.state==="unknown"));
assert.deepEqual(bad.trouble,["远程控制"]);
for (const chat of ["ready", "configured", "disabled", "missing", "connecting", "failed", "unknown"]) {
 for(const memory of ["ready", "configured", "disabled", "missing", "connecting", "failed", "unknown"]) {
  const v=doctorView({...payload,summary:{chat,memory}});
  assert.ok(v.title && v.impact && v.core.every(item=> item.label && item.detail && item.action));
  assert.deepEqual(v.core.map(item=>item.state),[chat,memory]);
 }
}
const active = doctorView({...payload, audio:{status:{state:"ready",device_name:secret}},
 tts:{...payload.tts,enabled:true,active_engine:"gpt_sovits",gpt_sovits:{state:"configured",model_dir:secret}},
 voice:{enabled:true,input_devices:{count:1},asr:{state:"ready"},mode:"toggle",vad:{state:"load_failed"}},
 vision:{state:"ready"},watcher:{enabled:true},onebot:{state:"running"},companion_mcp:{state:"skipped_for_agent_link"}});
assert.deepEqual(active.optional.map(item=>item.state), ["configured","configured","configured","configured","running","shared"]);
assert.deepEqual(active.trouble,[]);
const degraded = doctorView({...payload, tts:{...payload.tts,enabled:true}, 
 voice:{enabled:true,input_devices:{count:1},asr:{state:"ready"},mode:"hands_free",vad:{state:"load_failed"}},
 vision:{state:"blocked"},watcher:{enabled:true},onebot:{state:"invalid_config",issues:[secret]},companion_mcp:{state:"failed",reason:secret}});
assert.equal(degraded.trouble.length,6);
assert.equal(degraded.title,base.title);
assert.ok(!JSON.stringify(degraded).includes("SECRET"));
const html=readFileSync(new URL("../apps/meapet-panel/ui/index.html",import.meta.url),"utf8");
const doctorMarkup=html.split('id="tab-doctor"')[1].split('</section>')[0];
assert.doesNotMatch(doctorMarkup, /<pre|doctor-json-output|原始诊断|ready .* missing/);
const element=tag=>({tag,dataset:{},children:[],textContent:"",append(...els){this.children.push(...els)},replaceChildren(...els){this.children=els},addEventListener(name,cb){this[name]=cb}});
const nodes=Object.fromEntries([...doctorMarkup.matchAll(/<(\w+)\b[^>]* id="([^"]+)"/g)].map(m=>[m[2],element(m[1])]));
globalThis.document={getElementById:id=>nodes[id],createElement:element};
const actions=[];
const open=(...args)=>actions.push(args);
const ok=async()=>({ok:true,detail:secret,payload});
const fail=async()=>{ throw new Error(secret) };
await refreshDoctor(ok,open);
assert.equal(nodes["doctor-summary"].dataset.state,"checked");
assert.equal(nodes["doctor-options"].children.length,6);
assert.equal(nodes["doctor-core"].children.length,2);
const rows = [...nodes["doctor-core"].children,...nodes["doctor-options"].children];
rows.forEach(row=>row.children[1].click());
assert.deepEqual(actions.map(([target])=>target),["chat","memory","audio","audio","privacy","privacy","messages","tools"]);
for (const [target,field] of actions) if(field) assert.ok(html.includes('id="'+field+'"'),field);
for (const fn of [fail, async()=>({ok:false,detail:secret}), async()=>({ok:true,payload:secret})]) {
 await refreshDoctor(fn,open);
 assert.equal(nodes["doctor-summary"].dataset.state,"unavailable");
 assert.equal(nodes["doctor-core"].children.length,0);
 assert.equal(nodes["doctor-optional"].hidden,true);
 assert.equal(nodes["btn-run-doctor"].disabled,false);
 assert.equal(nodes["btn-run-doctor"].textContent,"重试");
 assert.ok(!JSON.stringify(nodes).includes("SECRET"));
}
let finish;
const stale=refreshDoctor(()=>new Promise(resolve=>{finish=resolve}),open);
assert.equal(nodes["btn-run-doctor"].disabled,true);
await refreshDoctor(ok,open);
finish({ok:true,payload:{summary:{chat:"failed"}}});
await stale;
assert.equal(nodes["doctor-title"].textContent,"聊天已配置");
await refreshDoctor(async()=>({ok:true,payload:{...payload,summary:{chat:"missing",memory:"disabled"}}}),open);
nodes["doctor-core"].children[0].children[1].click();
assert.equal(actions.at(-1)[0],"models");
assert.equal(nodes["btn-run-doctor"].disabled,false);
assert.ok(!JSON.stringify(nodes).includes("SECRET"));
console.log("PASS 49 core pairs, inactive/active/degraded optional states, untrusted fields, 9 actions, retry, stale reads.");

