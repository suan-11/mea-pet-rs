// Only this WebView owns these previews. The host timeline persists metadata,
// never raw files or skill answers. Keep at most one timeline page in memory.
const LIMIT = 20;
const defaultPrompt = "请查看我附带的文件或图片。";
const isImageName = name => /\.(?:png|jpe?g|gif|webp|avif|bmp|tiff?|ico|heic|svg)$/i.test(name);

function placeholder(name, image, hint) {
  const label = document.createElement("span");
  label.className = "msg-file";
  label.textContent = (image ? "图片" : "附件") + " · " + name + (hint ? " · " + hint : "");
  return label;
}

async function thumbnail(bytes, type, slot, onLayout) {
  // Decode only a local raster, with no URL or source bytes in the DOM.
  if (!/^image\/(?:png|jpeg|jpg|gif|webp|avif|bmp)$/i.test(type)) return;
  let bitmap;
  try {
    const raw = Uint8Array.from(atob(bytes), ch => ch.charCodeAt(0));
    bitmap = await createImageBitmap(new Blob([raw], {type}));
    const scale = Math.min(1, 384 / bitmap.width, 288 / bitmap.height);
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    canvas.className = "msg-thumbnail";
    canvas.setAttribute("role", "img");
    canvas.setAttribute("aria-label", "已发送的图片 " + slot.name);
    canvas.title = slot.name;
    canvas.getContext("2d").drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    if (slot.released) return;
    slot.node.replaceWith(canvas);
    slot.node = canvas;
    onLayout();
  } catch {
    // Corrupt or unsupported images keep their safe filename fallback.
  } finally { bitmap?.close(); }
}

export function createChatSession(onLayout) {
  const media = new Map();
  const answers = new Map();
  const privateTurns = [];
  function forget(id, hint) {
    for (const slot of media.get(id) || []) {
      slot.released = true;
      slot.node.replaceWith(placeholder(slot.name, slot.image, hint));
      if (slot.node instanceof HTMLCanvasElement) slot.node.width = 0;
    }
    media.delete(id);
  }
  function remember(id, attachments) {
    if (!id || !attachments?.length || media.has(id)) return;
    if (media.size >= LIMIT) forget(media.keys().next().value, "仅保留文件名");
    media.set(id, attachments.map(file => {
      const name = file.file_name.trim();
      const image = Boolean(file.image);
      const slot = {name, image, node:placeholder(name, image, image ? "无预览" : "")};
      if (image) void thumbnail(file.base64_data, file.media_type, slot, onLayout);
      return slot;
    }));
  }
  function decorate(row, id, files, text, failed = false) {
    if (!files?.length) return;
    const bubble = row.querySelector(".msg-bubble");
    const gallery = document.createElement("span");
    gallery.className = "msg-media";
    const live = media.get(id);
    for (const [i,file] of files.entries()) {
      const name = file.file_name?.trim() || "附件";
      const slot = live?.[i];
      const image = file.image ?? isImageName(name);
      if (!failed && slot && slot.name === name) gallery.append(slot.node);
      else gallery.append(placeholder(name, image, failed ? "本轮未完成" : image ? "未保存原图" : ""));
    }
    bubble.prepend(gallery);
    if (text) gallery.classList.add("msg-media--captioned");
  }
  function restoreAnswers(frag) {
    // A refresh can replace the timeline while a result is being delivered.
    // Reattach each response only to the turn that actually produced it.
    const byTurn = new Map();
    for (const card of frag.children) byTurn.set(card.dataset.turnId, card);
    for (const {node, turn} of answers.values()) {
      const anchor = byTurn.get(turn);
      if (anchor) { anchor.after(node); byTurn.set(turn, node); }
    }
    for (const {node,turn} of privateTurns) {
      const anchor=byTurn.get(turn);
      if(anchor){anchor.after(node);byTurn.set(turn,node);}
      else if(!turn){frag.prepend(node);byTurn.set(turn,node);}
    }
  }
  return {
    remember, decorate, forget, restoreAnswers,
    addPrivateTurn(node, timeline) {
      const turn=Array.from(timeline.querySelectorAll("[data-turn-id]")).at(-1)?.dataset.turnId || "";
      if (privateTurns.length>=LIMIT) privateTurns.shift().node.remove();
      privateTurns.push({turn,node});
      timeline.append(node);
    },
    userText: (text, files) => files?.length && text === defaultPrompt ? "" : text ?? "",
    addAnswer(job, make) {
      if (answers.has(job.job_id)) return;
      if (answers.size >= LIMIT) answers.delete(answers.keys().next().value);
      const node = make();
      node.dataset.skillAnswer = job.job_id;
      answers.set(job.job_id, {turn: job.turn_id, node});
    },
    clear() {
      for (const id of media.keys()) forget(id);
      answers.clear();
      privateTurns.length=0;
    },
  };
}

export function skillAnswer(detail) {
  const out = detail.output;
  if (out == null || (typeof out === "string" && !out.trim()) || (Array.isArray(out) && !out.length)) {
    if (detail.skill?.contract === "module_checklist" || detail.skill?.id === "git-module-checklist") {
      return "没有匹配的模块。请每行贴一个仓库相对路径，例如 crates/meapet-core/src/lib.rs。只统计 apps、crates 或 tools 下的 meapet-* 模块，会跳过构建产物。";
    }
    return "这次运行没有返回内容。请检查输入格式和筛选条件。";
  }
  return typeof out === "string" ? out : JSON.stringify(out, null, 2);
}
