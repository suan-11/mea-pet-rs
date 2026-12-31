//! Only static labels cross the IPC worker boundary for known save failures.
//! Prefixes match the V4 host's validate_onebot_config and ConfigV2::save.
const RULES: &[(&str, &str)] = &[
    ("OneBot 私聊与群聊开关同时关闭", "私聊和群聊都已关闭。只接收时把「接收后怎么处理」改为「仅转发」，并关闭「启用消息中转」。"),
    ("onebot.forward_ws.url", "正向「WebSocket 地址」无效。只接收反向连接时，请关闭「连接 WebSocket 服务」。"),
    ("onebot.http_api.api_base", "「消息服务地址」需要完整的 HTTP 或 HTTPS 地址。不用时关闭「通过 HTTP 发送消息」。"),
    ("已启用 http_post 接收事件", "「接收 HTTP 推送」缺少回复通道。只用反向连接时请关闭 HTTP 推送。"),
    ("onebot.reverse_ws.host", "「监听地址」只填本机 IP 或 localhost，端口和路径分开填。"),
    ("onebot.reverse_ws.path", "「连接路径」请填固定路径，例如 /ws，不要包含网址、查询参数或通配符。"),
    ("onebot.reverse_ws 监听非回环", "旧配置未允许跨设备连接。请在「监听地址」重新填入本机网卡 IP 或 0.0.0.0，并设置反向连接令牌。"),
    ("onebot.reverse_ws 开启", "反向连接允许远程访问，必须填写「反向连接令牌」。"),
    ("onebot.http_post 监听非回环", "HTTP 推送的「接收地址」不是本机回环地址。本机接收请填 127.0.0.1。"),
    ("onebot.http_post 开启", "HTTP 推送允许远程访问，必须填写「接收令牌」。"),
    ("onebot.hub 监听非回环", "「中转监听地址」不是本机回环地址。本机中转请填 127.0.0.1。"),
    ("onebot.hub 开启", "中转允许远程访问，必须填写「中转服务令牌」。"),
    ("onebot.reverse_ws.access_token", "「反向连接令牌」引用的环境变量未设置。请在本机补全令牌。"),
    ("onebot.forward_ws.access_token", "正向「连接令牌」引用的环境变量未设置。请补全或关闭正向连接。"),
    ("onebot.http_api.access_token", "「消息服务令牌」引用的环境变量未设置。请补全或关闭 HTTP 发送。"),
    ("onebot.http_post.access_token", "「接收令牌」引用的环境变量未设置。请补全或关闭 HTTP 推送。"),
    ("onebot.hub.access_token", "「中转服务令牌」引用的环境变量未设置。请补全或关闭消息中转。"),
    ("onebot.hub.push_token", "中转推送令牌引用的环境变量未设置。请补全或关闭消息中转。"),
    ("onebot.hub.push_urls", "中转推送网址无效。请检查旧中转配置，不使用时关闭「启用消息中转」。"),
    ("OneBot 接收端点路由冲突（http_post", "HTTP 推送和反向连接共用了同一地址、端口和路径。请改用不同路径或关闭 HTTP 推送。"),
    ("OneBot 接收端点路由冲突（hub.", "中转与其他接收入口地址冲突。请更换「中转端口」，不用时关闭「启用消息中转」。"),
];

const STORAGE: &[(&str, &str)] = &[
    (
        "failed to create config dir",
        "无法创建设置目录，请检查档案目录的写入权限。",
    ),
    (
        "failed to open temp config",
        "无法创建临时设置文件，请检查档案目录的写入权限。",
    ),
    (
        "failed to write temp config",
        "无法写入设置，请检查磁盘空间和档案目录的写入权限。",
    ),
    (
        "failed to atomically replace config",
        "无法替换旧设置文件，请检查文件是否只读或被其他程序占用。",
    ),
    (
        "failed to serialize ConfigV2",
        "桌宠无法生成设置文件，请检查面板与桌宠版本是否一致。",
    ),
    (
        "配置 JSON 格式错误",
        "桌宠无法读取这份设置，请确认面板和桌宠来自同一版本。",
    ),
];

pub(crate) fn classify(raw: &str) -> Option<String> {
    let raw = raw.trim();
    // A filesystem error may contain arbitrary path fragments. Classify it
    // as one unit before splitting the host's joined validation issues.
    if let Some((key, _)) = STORAGE.iter().find(|(prefix, _)| raw.starts_with(prefix)) {
        return Some((*key).to_owned());
    }
    let mut keys = Vec::new();
    for issue in raw.split('。') {
        if let Some((key, _)) = RULES
            .iter()
            .find(|(prefix, _)| issue.trim().starts_with(prefix))
        {
            if !keys.contains(key) {
                keys.push(*key);
            }
        }
    }
    (!keys.is_empty()).then(|| keys.join("\n"))
}

pub(super) fn explain(keys: &str) -> Option<(bool, String)> {
    if let Some((_, hint)) = STORAGE.iter().find(|(key, _)| *key == keys) {
        return Some((false, format!("未保存，输入已保留。{hint}")));
    }
    let hints: Vec<_> = keys
        .lines()
        .filter_map(|key| {
            RULES
                .iter()
                .find(|(prefix, _)| *prefix == key)
                .map(|(_, hint)| *hint)
        })
        .collect();
    (!hints.is_empty()).then(|| (true, format!("未保存，输入已保留。{}", hints.join(" "))))
}
