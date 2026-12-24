use clip_core::policy::{RuleResult, SensitiveKind};

clip_core::messages! {
    builtin => "Protection rules", "保护规则";
    markers => "Respect system privacy flags", "遵守系统隐私标记";
    marker_help => "Skip marked copies before reading them. Turning this off can save passwords from password managers.", "读取正文前跳过带隐私标记的内容。关闭后可能将密码管理器复制的密码写入历史。";
    private_keys => "Private keys and certificates", "私钥与证书";
    key_help => "PEM blocks such as BEGIN PRIVATE KEY and BEGIN CERTIFICATE.", "匹配 BEGIN PRIVATE KEY、BEGIN CERTIFICATE 等 PEM 块。";
    api_keys => "API keys", "API 密钥";
    api_help => "Recognized prefixes include sk-, ghp_, AKIA and xoxb-.", "检测 sk-、ghp_、AKIA、xoxb- 等已知前缀。";
    passwords => "Passwords and connection strings", "密码赋值与连接串";
    password_help => "Assignments such as PGPASSWORD=… or URLs with a password.", "检测 PGPASSWORD=… 等配置赋值或含密码的网址。";
    tokens => "Authorization tokens", "授权令牌";
    token_help => "Bearer credentials and JWTs starting with eyJ.", "检测 Bearer 凭据与以 eyJ 开头的 JWT。";
    entropy => "High-entropy strings", "高熵随机密钥";
    entropy_help => "Random-looking tokens of 32+ characters. This may also catch hashes or API keys.", "检测至少 32 个字符的随机串，也可能命中哈希值或 API 密钥。";
    notify => "Show a category-only notice when skipped", "跳过时仅提示命中类别";
    custom => "Custom rules and exceptions", "自定义规则与白名单";
    protect => "Protect", "保护";
    allow => "Allow", "白名单";
    keyword => "Keyword", "关键词";
    regex => "Regex", "正则表达式";
    duplicate => "This rule already exists.", "此规则已存在";
    custom_help => "Matches are case-sensitive. An exception allows the entire matching text, never another format or a system flag. Rules are saved in plain text. Avoid real secrets.", "区分大小写。白名单放行整段命中文本，不覆盖其他格式或系统标记。规则以明文保存，请勿填写真实密钥。";
    tester => "Test saved rules", "测试已保存的规则";
    tester_help => "Try sample text here. Checks run in memory only. Clipboard privacy flags are separate.", "输入模拟文本，仅在内存中检测。系统剪贴板标记另行判断。";
    clear => "No text rule matched", "未命中文本规则";
    testing => "Checking…", "检测中…";
    protected(label:&str) => "Protected · {label}", "触发保护 · {label}";
    allowed(label:&str) => "Allowed by exception · {label}", "白名单放行 · {label}";
    skipped(label:&str) => "Skipped by privacy rule · {label}", "已按隐私规则跳过 · {label}";
    unavailable => "Detector unavailable", "检测器不可用";
}

pub fn category(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "privacy_marker" => markers(),
        "private_keys" => private_keys(),
        "api_keys" => api_keys(),
        "passwords" => passwords(),
        "tokens" => tokens(),
        "high_entropy" => entropy(),
        "keywords" => keyword(),
        "regex" => regex(),
        "detector_unavailable" => unavailable(),
        _ => return None,
    })
}

pub fn result(hit: RuleResult) -> String {
    use SensitiveKind::*;
    let label = |kind: SensitiveKind| {
        let rule = category(kind.category()).unwrap_or_else(unavailable);
        match kind {
            Keyword(i) | Regex(i) => format!("{rule} #{i}"),
            Aws => "AWS".into(),
            GitHub => "GitHub".into(),
            OpenAi => "OpenAI".into(),
            Slack => "Slack".into(),
            Bearer => "Bearer".into(),
            Jwt => "JWT".into(),
            _ => rule.to_owned(),
        }
    };
    match hit {
        RuleResult::Clear => clear().into(),
        RuleResult::Protected(kind) => protected(&label(kind)),
        RuleResult::Allowed(kind) => allowed(&label(kind)),
    }
}
