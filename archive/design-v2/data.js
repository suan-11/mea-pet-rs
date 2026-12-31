/* MeaPet v2 · 离线数据层（与正式产品界面分离；预设场景仅由外部评审台 index.html 按需注入） */
(function () {
  "use strict";

  var BILLING = {
    local: "本地运行",
    free: "免费",
    free_quota: "有限免费额度",
    subscription: "订阅内",
    pay_as_you_go: "按量计费",
    unknown: "费用未确认"
  };

  var STRATEGIES = {
    fast: "轻量",
    balanced: "均衡",
    deep: "深思",
    custom: "自定义"
  };

  var PURPOSES = {
    chat: "对话",
    vision: "识图",
    memory: "记忆整理",
    classifier: "分类",
    embedding: "检索向量",
    agent: "外部代理",
    tts: "播报",
    asr: "听写"
  };

  var TOOL_STATES = {
    not_found: { label: "未找到", tone: "muted" },
    discovered: { label: "已发现", tone: "info" },
    connected: { label: "已连接", tone: "info" },
    auth_required: { label: "需登录", tone: "warn" },
    session_failed: { label: "连接失败", tone: "danger" },
    executable: { label: "可执行", tone: "ok" }
  };

  var DEFAULT_MODELS = [
    {
      id: "qwen35",
      name: "qwen3.5:4b",
      provider: "Ollama 本地",
      protocol: "ollama_chat",
      api_base: "http://127.0.0.1:11434",
      billing: "local",
      authorized: true,
      loaded: true,
      uses: ["chat", "vision", "memory", "classifier"],
      context_window: 32768,
      allow_load: false,
      privacy: "仅在本机处理"
    },
    {
      id: "qwen4-local",
      name: "qwen4-35b-a3b-iq4",
      provider: "Ollama 本地",
      protocol: "ollama_chat",
      api_base: "http://127.0.0.1:11434",
      billing: "local",
      authorized: true,
      loaded: false,
      uses: ["chat", "memory"],
      context_window: 65536,
      allow_load: true,
      privacy: "仅在本机处理，按需加载占用较多内存"
    },
    {
      id: "cloud-quota",
      name: "cloud-mini-free",
      provider: "云端服务",
      protocol: "openai_chat",
      api_base: "https://example.invalid/v1",
      billing: "free_quota",
      authorized: true,
      loaded: false,
      quota_verifiable: false,
      uses: ["chat"],
      context_window: 16384,
      allow_load: false,
      privacy: "云端处理；额度无法核验，免费模式下自动跳过"
    },
    {
      id: "cloud-pro",
      name: "cloud-reasoning-pro",
      provider: "云端服务",
      protocol: "openai_responses",
      api_base: "https://example.invalid/v1",
      billing: "pay_as_you_go",
      authorized: false,
      loaded: false,
      uses: ["chat", "vision"],
      context_window: 128000,
      allow_load: false,
      privacy: "云端按量计费；免费或仅本地模式下禁用"
    }
  ];

  var DEFAULT_CONNECTORS = [
    {
      id: "claude-code",
      name: "Claude Code",
      status: "executable",
      billing: "unknown",
      note: "已完成连接并可按次授权调用。",
      next: "每次发起任务前都会向你确认具体内容与范围。"
    },
    {
      id: "workbuddy",
      name: "WorkBuddy",
      status: "auth_required",
      billing: "unknown",
      note: "已连接，但当前未登录。",
      next: "请在原工具中完成登录后再重新检测。"
    },
    {
      id: "antigravity",
      name: "Antigravity",
      status: "auth_required",
      billing: "unknown",
      note: "已发现并握手，需要登录授权。",
      next: "登录完成后返回这里重新检测。"
    },
    {
      id: "hermes",
      name: "Hermes",
      status: "session_failed",
      billing: "unknown",
      note: "握手正常，建立会话时返回内部错误。",
      next: "请检查安装路径、版本与本地目录权限。"
    },
    {
      id: "deepseek-harness",
      name: "DeepSeek Harness",
      status: "connected",
      billing: "unknown",
      note: "已发现并完成握手，尚未建立工作会话。",
      next: "可在高级设置中核对适配器参数。"
    }
  ];

  var DEFAULT_GRANTS = [
    {
      id: "g-1",
      scope: "按工具",
      action: "检查状态",
      target: "Claude Code",
      expiry: "直至撤销"
    }
  ];

  var DEFAULT_PLUGINS = [
    {
      id: "daily-greeting",
      name: "日常问候",
      kind: "互动",
      version: "1.1.0",
      update: "1.2.0",
      rollback: "1.0.0",
      enabled: true,
      note: "轻量问候语与回应风格，纯本地运行。"
    },
    {
      id: "gray-cube",
      name: "默认灰色方块",
      kind: "形象",
      version: "内置",
      update: null,
      rollback: null,
      enabled: true,
      note: "简洁的中性灰色占位方块。"
    },
    {
      id: "cli-bridge",
      name: "外部工具适配器",
      kind: "工具",
      version: "0.3.1",
      update: null,
      rollback: "0.3.0",
      enabled: false,
      note: "启用前需核对命令行参数与访问范围。"
    }
  ];

  var DEFAULT_DIAGNOSTICS = [
    { name: "桌面连接", status: "ready", detail: "桌宠窗口运行正常" },
    { name: "本地对话模型", status: "ready", detail: "qwen3.5:4b 已就绪" },
    { name: "本地语音资源", status: "missing", detail: "尚未配置或扫描语音包" },
    { name: "Hermes 会话", status: "failed", detail: "建立会话时返回内部错误" }
  ];

  var DEFAULT_GROWTH = {
    affection: 42,
    tier_name: "熟悉",
    tier_index: 3,
    mood_line: "今天过得怎么样？有想聊的事，随时告诉我。",
    next_hint: "再多聊一会儿，就会成为朋友",
    progress: 55,
    companionship: "我们已一起度过 12 天，连续陪伴 5 天。",
    state_note: "精神不错，刚刚休息好，心情也很安稳。",
    tiers: ["陌生", "初识", "熟悉", "朋友", "要好", "亲密", "挚友"]
  };

  var DEFAULT_MEMORY = {
    profile: [
      { key: "tone", label: "交流习惯", value: "喜欢简洁自然的中文，不喜欢繁琐的技术提示。", locked: true },
      { key: "privacy", label: "隐私偏好", value: "涉及文件修改或可能产生费用前，先问清楚再执行。", locked: true }
    ],
    stream: [
      { id: "m1", kind: "偏好", date: "今天", content: "默认保持免费模式开启。", pinned: true },
      { id: "m2", kind: "日常", date: "昨天", content: "晚上一般喜欢把界面切到深色，看着更舒服。", pinned: false },
      { id: "m3", kind: "想法", date: "12月26日", content: "希望桌面助手安静一些，需要帮忙的时候再展开细节。", pinned: false }
    ],
    diary: [
      { date: "12月28日", title: "把房间收拾干净了", mood: "轻松", content: "今天收起了多余的按钮和文字，留出好多空白，感觉说话都轻松了不少。" }
    ],
    lorebook: [
      { title: "安静陪伴", keywords: "专注,安静", content: "处于专注时段时减少主动打扰，只轻声回应。" }
    ],
    foresight: [
      { content: "周末记得提醒整理桌面下载文件夹。", due: "本周六" }
    ]
  };

  /* 仅由外部评审台 index.html 通过情景参数注入，app.html 默认启动保持纯净空态 */
  var REVIEW_SCENARIOS = {
    conversation: [
      { role: "user", time: "21:14", text: "今天有点累，感觉桌面上东西太多了。" },
      { role: "mea", time: "21:14", text: "那就先把不急的事放一放吧。" },
      { role: "mea", time: "21:14", text: "我可以帮你把待办理成三件小事，或者就陪你安静发会儿呆。" },
      { role: "user", time: "21:15", text: "帮我理成三件小事就好。" },
      { role: "user", time: "21:15", text: "晚上实在不想动脑子了。" },
      { role: "mea", time: "21:15", text: "好呀，今晚就做这三件：\n\n1. 把今天必须要回的一条消息回掉。\n2. 喝一杯温水，离开屏幕站起来伸个懒腰。\n3. 关掉暂时不用的窗口，剩下的留给明天。\n\n做完哪一件都可以和我说一声。" }
    ],
    bubbles: [
      { role: "user", time: "11:08", text: "早呀，帮我泡杯虚拟咖啡。" },
      { role: "mea", time: "11:08", text: "好，刚手冲好的，先晾两分钟再喝。" },
      { role: "mea", time: "11:08", text: "顺便给你留了一块不占地方的小空间。" },
      { role: "user", time: "11:09", text: "连续发两条气泡看起来怎么样？" },
      { role: "user", time: "11:09", text: "是不是清爽多了。" },
      { role: "mea", time: "11:09", text: "嗯，同一组会收紧间距、柔化内角，只留最外侧的小尾角。悬停时旁边才会轻轻浮出时间和复制按钮。" },
      { role: "mea", time: "11:09", thinking: true, text: "" }
    ],
    tool_auth: {
      messages: [
        { role: "user", text: "能帮我看看桌面上那个笔记目录里，这周新建了哪些文件吗？" }
      ],
      proposal: {
        tool: "Claude Code",
        status: "executable",
        text: "这个问题我可以请本机的 Claude Code 帮忙处理，仅列出这周新建的文件名，不改动任何内容。",
        action: "只读查看目录文件列表",
        payload: "列出最近 7 天新建的文件名称与修改时间",
        cwd: "~/Notes（示例目录）",
        scope: "仅读取文件名与时间，不读取正文，不写入",
        network_cost: "需确认外部调用费用 · 当前免费模式可随时拒绝",
        expiry: "仅本次，5 分钟内有效",
        risk: "涉及访问本机目录并可能调用外部服务，请确认范围后再允许。"
      }
    },
    tool_login: {
      messages: [
        { role: "user", text: "帮我用 WorkBuddy 整理一下本周的会议纪要。" }
      ],
      proposal: {
        tool: "WorkBuddy",
        status: "auth_required",
        text: "本机已经发现 WorkBuddy，但当前还没有登录，暂时不能发起请求。",
        action: "发起文档整理任务",
        payload: "（尚未发送任何内容）",
        cwd: "未指定",
        scope: "未授权",
        network_cost: "登录后按你的账号额度计算",
        expiry: "需先完成登录",
        risk: "当前未登录，不允许直接执行。请在原工具中登录后重新检测。"
      }
    },
    tool_free_block: {
      messages: [
        { role: "user", text: "请调用云端按量模型帮我做一份长文精炼。" }
      ],
      proposal: {
        tool: "cloud-reasoning-pro",
        status: "free_blocked",
        text: "这项操作会使用按量计费的云端服务，但当前开启了免费模式。",
        action: "发送文本至云端模型",
        payload: "长文摘要请求（尚未发送）",
        cwd: "无本机目录访问",
        scope: "仅当次文本内容",
        network_cost: "按量计费（免费模式上限 ¥0.00）",
        expiry: "已拦截",
        risk: "单次允许不能覆盖全局免费模式限制。如需使用，请在设置中调整费用限制。"
      }
    },
    running_tasks: [
      { id: "t-1", title: "整理本周笔记目录", status: "running", progress: 62, stage: "正在读取文件时间…" },
      { id: "t-2", title: "汇总昨天的对话要点", status: "done", progress: 100, stage: "已完成" }
    ],
    skill_offer: {
      messages: [
        { role: "user", text: "每次整理笔记目录都要说一遍，真麻烦。" },
        { role: "mea", text: "刚刚的整理步骤已经跑通并核对过了。以后你想整理目录时，我可以直接照这个方式帮你做。" }
      ],
      offer: {
        name: "整理最近新建文件",
        summary: "按最近 7 天筛选目录中的新文件并生成简洁清单，不修改原文件。",
        checks: "已完成 3 项结果核对，未发现额外权限需求。",
        permissions: "仅在每次调用时读取你指定的目录名列表。"
      }
    }
  };

  window.MEAPET_V2 = {
    BILLING: BILLING,
    STRATEGIES: STRATEGIES,
    PURPOSES: PURPOSES,
    TOOL_STATES: TOOL_STATES,
    DEFAULT_MODELS: DEFAULT_MODELS,
    DEFAULT_CONNECTORS: DEFAULT_CONNECTORS,
    DEFAULT_GRANTS: DEFAULT_GRANTS,
    DEFAULT_PLUGINS: DEFAULT_PLUGINS,
    DEFAULT_DIAGNOSTICS: DEFAULT_DIAGNOSTICS,
    DEFAULT_GROWTH: DEFAULT_GROWTH,
    DEFAULT_MEMORY: DEFAULT_MEMORY,
    REVIEW_SCENARIOS: REVIEW_SCENARIOS
  };
})();
