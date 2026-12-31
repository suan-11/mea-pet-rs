/* MeaPet 桌面面板离线原型 · 合成数据（仅用于 design/ 评审，不连接任何真实服务或磁盘） */
(function () {
  "use strict";

  var GIT_SAMPLE_LINES = [
    "apps/meapet-panel/ui/index.html",
    "crates/meapet-core/src/lib.rs",
    "apps/meapet-panel/ui/index.html"
  ].join("\n");

  function computeModuleChecklist(rawText) {
    var lines = String(rawText || "")
      .split(/\r?\n/)
      .map(function (s) { return s.trim(); })
      .filter(Boolean);
    var unique = [];
    var seen = Object.create(null);
    for (var i = 0; i < lines.length; i += 1) {
      if (!seen[lines[i]]) {
        seen[lines[i]] = true;
        unique.push(lines[i]);
      }
    }
    unique.sort();
    var groups = Object.create(null);
    for (var j = 0; j < unique.length; j += 1) {
      var p = unique[j].replace(/\\/g, "/");
      var parts = p.split("/");
      var mod = parts.length >= 2 ? parts[0] + "/" + parts[1] : "(root)";
      if (!groups[mod]) groups[mod] = [];
      groups[mod].push(p);
    }
    var modules = Object.keys(groups).sort().map(function (name) {
      return {
        module: name,
        count: groups[name].length,
        files: groups[name],
        checklist: name.indexOf("meapet-core") !== -1
          ? "回归核心路由策略、输入校验与单元测试"
          : name.indexOf("meapet-panel") !== -1
            ? "回归 640×840 / 460×580 布局、中文输入法与键盘焦点"
            : "检查模块受影响边界与对应测试"
      };
    });
    return {
      raw_lines: lines.length,
      unique_files: unique.length,
      duplicates_removed: lines.length - unique.length,
      modules: modules
    };
  }

  var BILLING_LABELS = {
    local: "本地推理",
    free: "永久免费",
    free_quota: "有限免费额度",
    subscription: "订阅内",
    pay_as_you_go: "按量计费",
    unknown: "计费未知"
  };

  var STRATEGY_LABELS = {
    fast: "极速",
    balanced: "均衡",
    deep: "深度思考",
    custom: "自定义"
  };

  var SCENE_LABELS = {
    quick: "日常",
    role: "角色与情感",
    deep: "推理",
    code: "编程",
    vision: "识图",
    memory: "摘要"
  };

  var PURPOSE_LABELS = {
    chat: "对话",
    vision: "视觉",
    memory: "记忆整理",
    classifier: "分类",
    embedding: "记忆向量",
    agent: "外部 Agent",
    tts: "语音合成",
    asr: "语音识别",
    search: "触摸联想",
    translation: "翻译"
  };

  var INITIAL_MODELS = [
    {
      id: "qwen35",
      model: "qwen3.5:4b-instruct-q4_K_M",
      protocol: "ollama_chat",
      api_base: "http://127.0.0.1:11434",
      billing: "local",
      authorized: true,
      registered: true,
      loaded: true,
      used_this_turn: true,
      uses: ["chat", "vision", "memory", "classifier"],
      preferred: ["quick", "role", "memory"],
      context_window: 32768,
      key_env: "",
      quota_path: "",
      quota_verifiable: null,
      allow_load: false,
      privacy_note: "数据仅在本机推理，不离开当前设备。"
    },
    {
      id: "qwen4-local",
      model: "qwen4-35b-a3b-ud-iq4_xs-local-long-name-wrap-check",
      protocol: "ollama_chat",
      api_base: "http://127.0.0.1:11434",
      billing: "local",
      authorized: true,
      registered: true,
      loaded: false,
      used_this_turn: false,
      uses: ["chat", "memory"],
      preferred: ["deep", "code"],
      context_window: 65536,
      key_env: "",
      quota_path: "",
      quota_verifiable: null,
      allow_load: true,
      privacy_note: "数据仅在本机推理；按需加载时会占用较高内存。"
    },
    {
      id: "cloud-quota",
      model: "demo-cloud-free-tier-model-v2",
      protocol: "openai_chat",
      api_base: "https://example.invalid/v1",
      billing: "free_quota",
      authorized: true,
      registered: true,
      loaded: false,
      used_this_turn: false,
      uses: ["chat"],
      preferred: ["quick"],
      context_window: 16384,
      key_env: "$DEMO_QUOTA_KEY",
      quota_path: "/v1/quota/receipt",
      quota_verifiable: false,
      allow_load: false,
      privacy_note: "云端服务；当前额度不可核验，免费模式自动跳过。"
    },
    {
      id: "cloud-paid",
      model: "demo-metered-pro-reasoning-2026",
      protocol: "openai_responses",
      api_base: "https://example.invalid/v1",
      billing: "pay_as_you_go",
      authorized: false,
      registered: true,
      loaded: false,
      used_this_turn: false,
      uses: ["chat", "vision"],
      preferred: ["deep", "code"],
      context_window: 128000,
      key_env: "$DEMO_PAID_KEY",
      quota_path: "",
      quota_verifiable: null,
      allow_load: false,
      privacy_note: "云端按量计费；免费模式与仅本地模式均禁用，禁止静默切换。"
    }
  ];

  // CLI 八态字典（严格区分：未检测 / 未找到 / 已发现 / 已连接(握手通过) / 需登录 / 建会话失败 / 能执行(可发起请求) / 已收到回复）
  var CLI_STATUS_META = {
    untested: { label: "未检测", tone: "neutral", step: "点击手动检测" },
    not_found: { label: "未找到", tone: "error", step: "检查安装路径或适配器" },
    discovered: { label: "已发现", tone: "info", step: "可授权连接以握手" },
    connected: { label: "已连接（握手通过）", tone: "info", step: "尚未建会话，待检查认证" },
    auth_required: { label: "需登录", tone: "warning", step: "在原工具完成登录后重测" },
    session_failed: { label: "建会话失败", tone: "error", step: "查看错误摘要与检查路径" },
    executable: { label: "能执行（可发起请求）", tone: "success", step: "仅模拟回包已通过，按次授权" },
    replied: { label: "已收到回复", tone: "success", step: "回环演示已返回待核对数据" }
  };

  var INITIAL_CONNECTORS = [
    {
      id: "deepseek-harness",
      name: "DeepSeek Harness（回环模拟）",
      status: "executable",
      installed: "已安装（模拟）",
      billing: "unknown",
      cost_note: "仅回环模拟验证，不代表真实模型可用或免费",
      detail: "握手和会话通过，回环模拟服务返回预期文本。",
      next_step: "原型演练中可模拟提议与验收；正式环境需宿主实测。",
      command: "meapet-harness-loopback (synthetic)",
      detected_at: "隔离探测 · 2026-12-28",
      prototype: true
    },
    {
      id: "workbuddy-cli",
      name: "WorkBuddy CLI",
      status: "auth_required",
      installed: "已安装（隔离探测）",
      billing: "unknown",
      cost_note: "认证后费用取决于账号订阅或额度，免费模式默认拦截",
      detail: "握手通过，建会话要求认证。",
      next_step: "在 WorkBuddy 终端完成登录后，再返回此处手动检测。",
      command: "workbuddy --acp (synthetic)",
      detected_at: "隔离探测 · 2026-12-28",
      prototype: true
    },
    {
      id: "antigravity-cli",
      name: "Antigravity CLI",
      status: "auth_required",
      installed: "已安装（隔离探测）",
      billing: "unknown",
      cost_note: "不推断日常账号登录状态，费用未核实时保持拦截",
      detail: "隔离环境握手通过，建会话要求认证。",
      next_step: "检查隔离环境登录状态；不要在面板中粘贴凭据。",
      command: "agy --adapter (synthetic)",
      detected_at: "隔离探测 · 2026-12-28",
      prototype: true
    },
    {
      id: "hermes-cli",
      name: "Hermes CLI",
      status: "session_failed",
      installed: "已安装（隔离探测）",
      billing: "unknown",
      cost_note: "会话创建失败，尚未发起任务，不会产生调用费用",
      detail: "握手通过，创建会话返回内部错误（Internal error）。",
      next_step: "请检查适配器路径、版本兼容与隔离运行目录权限。",
      command: "hermes acp (synthetic)",
      detected_at: "隔离探测 · 2026-12-28",
      prototype: true
    },
    {
      id: "local-git-diff",
      name: "Local Git Diff CLI",
      status: "discovered",
      installed: "已发现",
      billing: "local",
      cost_note: "仅本机只读命令，¥0.00",
      detail: "检测到可执行文件，尚未授权连接或读取任何仓库。",
      next_step: "需先授权连接以验证握手；读取目录需单独按次确认。",
      command: "git diff --name-only (synthetic)",
      detected_at: "尚未握手",
      prototype: true
    },
    {
      id: "codex-adapter",
      name: "Codex Adapter",
      status: "connected",
      installed: "已安装（模拟）",
      billing: "unknown",
      cost_note: "未知计费，免费模式下无法绕过费用上限",
      detail: "协议握手通过，尚未创建工作会话。",
      next_step: "等待宿主接入会话管理后才可发起任务。",
      command: "codex-adapter (synthetic)",
      detected_at: "模拟握手通过",
      prototype: true
    },
    {
      id: "custom-cli-a",
      name: "Custom CLI A",
      status: "untested",
      installed: "未检测",
      billing: "unknown",
      cost_note: "未检测，加载页面时绝不自动探测",
      detail: "尚未执行检测。",
      next_step: "需要时点击「手动检测」检查路径与协议。",
      command: "custom-cli-a (synthetic)",
      detected_at: "尚未检测",
      prototype: true
    },
    {
      id: "custom-cli-b",
      name: "Custom CLI B",
      status: "not_found",
      installed: "未找到",
      billing: "unknown",
      cost_note: "未找到程序，无调用费用",
      detail: "未在允许路径中发现可执行文件。",
      next_step: "确认已安装并注册适配器后再重新检测。",
      command: "custom-cli-b (synthetic)",
      detected_at: "手动检测 · 未找到",
      prototype: true
    }
  ];

  var INITIAL_GRANTS = [
    {
      id: "grant-1",
      scope_type: "按插件",
      action_kind: "读取工具状态",
      target: "deepseek-harness（回环模拟）",
      note: "仅允许检查握手与状态，不含聊天记录、附件或凭据",
      expiry: "直至撤销",
      revocable: true
    },
    {
      id: "grant-2",
      scope_type: "按次",
      action_kind: "发送任务",
      target: "git-module-checklist（粘贴文本）",
      note: "仅限当次粘贴的三行路径，执行后自动失效",
      expiry: "5 分钟 / 用完失效",
      revocable: true
    },
    {
      id: "grant-3",
      scope_type: "按目录",
      action_kind: "写入文件",
      target: "（示例导出目录 · 未绑定真实路径）",
      note: "单次导出 1 份 JSON 时申请，不持有常驻写权限",
      expiry: "每次导出单独确认",
      revocable: true
    }
  ];

  var INITIAL_SKILLS = [
    {
      id: "git-module-checklist",
      name: "Git 变更模块回归清单",
      version: "v1.2.0",
      builtin: false,
      active: true,
      rollback: "v1.1.0",
      contract: "module_checklist",
      input: "text",
      description: "将粘贴的 Git 变更路径去重、按模块排序并输出回归检查要点（仅本机确定性处理，无需调用模型）。",
      example: GIT_SAMPLE_LINES,
      suggest_archive: false,
      permissions: ["读取当次粘贴文本", "预览输出"],
      keywords: ["git", "变更", "回归", "清单", "模块", "diff", "checklist"]
    },
    {
      id: "refund-balance",
      name: "退款余额",
      version: "内置",
      builtin: true,
      active: true,
      rollback: null,
      contract: "refund_balance",
      input: "ledger",
      description: "同一笔原单按退款编号去重，金额使用整数最小货币单位。",
      example: JSON.stringify({ original: 13000, refunds: [{ id: "R1", amount: 1500 }, { id: "R1", amount: 1500 }] }, null, 2),
      suggest_archive: false,
      permissions: ["读取当次 JSON 输入", "预览输出"],
      keywords: ["退款", "对账", "余额", "refund"]
    },
    {
      id: "dedup-lines",
      name: "逐行去重",
      version: "内置",
      builtin: true,
      active: true,
      rollback: null,
      contract: "sorted_unique",
      input: "text",
      description: "忽略空白并按字典序去重排序文本行，全程本地运行。",
      example: "香蕉\n苹果\n香蕉\n橙子",
      suggest_archive: true,
      permissions: ["读取当次文本输入", "预览输出"],
      keywords: ["去重", "排序", "文本", "dedup"]
    }
  ];

  var INITIAL_DRAFTS = [
    {
      sig: "draft-git-v1",
      name: "Git 变更清单（待验收草稿）",
      contract: "module_checklist",
      input: "text",
      description: "7 天后过期，草稿不会直接运行，需重新验收后才能使用或安装。",
      example: GIT_SAMPLE_LINES,
      expires_label: "6 天 23 小时后过期"
    }
  ];

  var INITIAL_PLUGINS = [
    {
      id: "daily-care",
      name: "日常问候与关怀",
      api: "API 1 · 互动",
      kind: "interaction",
      version: "1.1.0",
      update_available: "1.2.0",
      rollback: "1.0.0",
      enabled: true,
      archived: false,
      note: "可与其它互动插件并用，纯本地文本。",
      permissions: ["桌面气泡展示（无联网、无磁盘读写）"]
    },
    {
      id: "gray-cube-default",
      name: "中性灰色方块占位",
      api: "API 2 · 形象",
      kind: "appearance",
      version: "builtin",
      update_available: null,
      rollback: null,
      enabled: true,
      archived: false,
      note: "当前默认形象，不加载任何人物、立绘或 Live2D 资源。",
      permissions: ["仅控制占位方块尺寸与透明度"]
    },
    {
      id: "deepseek-harness-adapter",
      name: "DeepSeek Harness 适配器",
      api: "API 3 · CLI 适配器",
      kind: "cli",
      version: "0.3.1",
      update_available: "0.4.0",
      rollback: "0.3.0",
      enabled: false,
      archived: false,
      note: "CLI 适配器需审核参数后启用；当前聊天工具挂载点待接入。",
      permissions: ["仅允许显式回环探测", "命令白名单：--version / acp"],
      cli_audit: {
        binary: "meapet-harness-loopback (synthetic)",
        args: ["--mode", "loopback-sim"],
        network: "仅 127.0.0.1 回环模拟",
        write_scope: "无"
      }
    }
  ];

  var GROWTH_DATA = {
    date: "2026-12-28",
    affection: 38,
    tier_index: 3,
    tier_name: "熟人",
    tier_desc: "最近常来聊天呢，今天也想继续和你一起整理小任务。",
    next_tier: "朋友",
    next_need: 12,
    range_label: "30 / 50",
    stage_percent: 40,
    companion_days: 12,
    streak_days: 5,
    daily_gain: 6,
    daily_cap: 15,
    satiety: 76,
    energy: 82,
    happiness: 74,
    chats_today: 8,
    pets_today: 3,
    tiers: [
      { idx: 1, name: "陌生人", min: 0 },
      { idx: 2, name: "认识", min: 10 },
      { idx: 3, name: "熟人", min: 30 },
      { idx: 4, name: "朋友", min: 50 },
      { idx: 5, name: "好朋友", min: 70 },
      { idx: 6, name: "亲密", min: 85 },
      { idx: 7, name: "挚友", min: 95 }
    ]
  };

  var MEMORY_DATA = {
    profile: [
      { key: "owner_style", label: "沟通偏好", value: "偏好简洁中文、操作前先看清费用与隐私边界。", locked: true },
      { key: "workspace_role", label: "常用协作", value: "常把 Git 变更整理成模块回归清单。", locked: false }
    ],
    stream: [
      { id: "m1", kind: "preference", importance: 4, pinned: true, content: "默认保持免费模式开启，额外 API 费用上限 ¥0.00。", tags: ["费用", "默认"] },
      { id: "m2", kind: "fact", importance: 3, pinned: false, content: "本地优先使用 qwen3.5:4b-instruct-q4_K_M 进行日常回复。", tags: ["模型", "本地"] },
      { id: "m3", kind: "episode", importance: 2, pinned: false, content: "演示记录：对比过 640×840 与 460×580 两种桌面窗口尺寸。", tags: ["原型"] }
    ],
    diary: [
      { date: "2026-12-28", mood: "平静", title: "把界面收拾清爽的一天", content: "今天把杂乱的按钮和边框收起来了，以后看模型、费用和权限都清楚得多。（合成示例）" }
    ],
    lorebook: [
      { title: "MeaPet 原型约定", keywords: "灰色方块,占位", priority: 8, content: "设计阶段仅使用中性灰色方块占位，不引入角色立绘或 Live2D。" }
    ],
    foresight: [
      { content: "等确认第一轮原型后，再按小补丁迁回 apps/meapet-panel/ui/。", due: "待确认", closed: false }
    ]
  };

  var DOCTOR_REPORT = {
    mode: "synthetic-preview",
    checked_at: "2026-12-28 23:20（合成示例）",
    checks: [
      { name: "面板 IPC 通道", status: "ready", detail: "仅表示桌宠窗口在线，不代表外部模型或 CLI 可用" },
      { name: "本地模型 Ollama", status: "ready", detail: "模拟检测到已加载 qwen3.5:4b-instruct-q4_K_M" },
      { name: "TTS 本地语音包", status: "missing", detail: "尚未手动扫描语音包目录（不会在打开时自动扫描）" },
      { name: "聊天工具挂载点", status: "missing", detail: "原型 · 待接入（宿主未暴露聊天内调用 CLI 接口）" },
      { name: "Hermes CLI 会话", status: "failed", detail: "握手通过，建会话返回内部错误（隔离探测合成记录）" }
    ]
  };

  window.MEAPET_MOCK = {
    GIT_SAMPLE_LINES: GIT_SAMPLE_LINES,
    computeModuleChecklist: computeModuleChecklist,
    BILLING_LABELS: BILLING_LABELS,
    STRATEGY_LABELS: STRATEGY_LABELS,
    SCENE_LABELS: SCENE_LABELS,
    PURPOSE_LABELS: PURPOSE_LABELS,
    CLI_STATUS_META: CLI_STATUS_META,
    INITIAL_MODELS: INITIAL_MODELS,
    INITIAL_CONNECTORS: INITIAL_CONNECTORS,
    INITIAL_GRANTS: INITIAL_GRANTS,
    INITIAL_SKILLS: INITIAL_SKILLS,
    INITIAL_DRAFTS: INITIAL_DRAFTS,
    INITIAL_PLUGINS: INITIAL_PLUGINS,
    GROWTH_DATA: GROWTH_DATA,
    MEMORY_DATA: MEMORY_DATA,
    DOCTOR_REPORT: DOCTOR_REPORT
  };
})();
