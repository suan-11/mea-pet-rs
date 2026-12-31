// Session management is a local panel action, never a chat or tool prompt.
export function requestsCompaction(text) {
  const s = text.trim();
  if (s === "/compact") return true;
  if (!s || s.length > 96 || /[\n\r]/.test(s)) return false;
  const q = s.replace(/[\t 　]/g, "").replace(/[。！!？?]+$/, "");
  const verb = "(?:压缩|精简|压一压|压一(?:下|压)|压缩一遍)";
  const scope = "(?:(?:这次|这段|当前|本次|本轮|之前|前面|上面|刚才|现在|这份|我们的|这个)(?:的)?)?(?:上下文|聊天上下文|对话上下文|对话|会话|聊天记录|聊天内容|对话记录|对话历史|会话历史)";
  const head = "(?:[Mm]ea[，,]?)?(?:请|麻烦|劳驾|能不能|能否|可以)?(?:你)?(?:帮我|替我|给我|帮忙)?(?:现在|先|直接)?";
  const act = verb + "(?:一下|下|一下子|一次|一遍)?";
  return new RegExp("^"+head+"(?:"+act+"(?:我们的)?"+scope+"|(?:把|将)?"+scope+"(?:再)?"+act+")(?:一下|下|一次)?(?:吧|啦|嘛|好吗|可以吗)?$").test(q)
    || /^(?:please )?(?:compact|compress) (?:the |this |our )?(?:current |previous )?(?:chat|conversation|context)(?: history)?(?: please)?[.!]?$/i.test(s);
}

export function createContextControl({call, report, busy}) {
  let active = false;
  let id = "";
  let stop = false;
  async function request(action) {
    const {ok, payload, detail} = await call("model_route", {request:action === "compact" ? {action} : {action,job_id:id}});
    if (!ok || !payload?.state) throw Error(detail || "暂时无法读取本机压缩状态。");
    return payload;
  }
  return {
    get active() {return active;},
    cancel() {
      if (!active) return;
      stop=true;
      report("正在取消压缩，原对话仍会保留。", false);
    },
    async run() {
      if (active) return;
      active=true;
      busy(true);
      report("正在本机压缩较早的对话，原记录会保留…",false);
      try {
        let reply=await request("compact");
        id=reply.job_id;
        while (reply.state === "running") {
          if (!id) throw Error("压缩任务没有返回有效编号。");
          await new Promise(resolve=>setTimeout(resolve,350));
          const cancel=stop;
          stop=false;
          reply=await request(cancel ? "cancel_compact" : "compact_status");
        }
        report(reply.message || "压缩任务已结束。",reply.state === "failed");
        return reply.state;
      } catch (error) {
        report(String(error?.message || error || "未能启动本机压缩，原对话已保留。"), true);
        return "failed";
      } finally {
        active=false;
        stop=false;
        id="";
        busy(false);
      }
    },
  };
}
