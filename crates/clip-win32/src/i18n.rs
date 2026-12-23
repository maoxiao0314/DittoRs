clip_core::messages! {
    open => "Open", "打开";
    resume => "Resume monitoring", "恢复监听";
    pause => "Pause monitoring", "暂停监听";
    import => "Import Ditto.db…", "导入 Ditto.db…";
    quit => "Quit", "退出";

    configuration => "Settings", "配置";
    invalid_config => "Check the syntax and values in config.toml.", "请检查 config.toml 的语法和配置值";
    config_line(line: usize) => "Check the syntax or value on line {line} of config.toml.", "请检查 config.toml 第 {line} 行的语法或配置值";
    busy => "Clipboard still busy after 10 attempts", "尝试 10 次后剪贴板仍被占用";
    no_worker => "Cannot start background worker", "无法启动后台线程";
    stopped => "Clipboard service stopped", "剪贴板服务已停止";
    elevated => "Target runs as administrator. Copied to clipboard. Paste manually.", "目标为管理员窗口，已写入剪贴板，请手动粘贴";
    focus_lost => "Focus changed. Automatic paste cancelled.", "原窗口或输入焦点已变化，已停止自动粘贴";
    held => "Modifier key held. Copied to clipboard. Paste manually.", "修饰键仍按下，已写入剪贴板，请手动粘贴";
    blocked => "Windows blocked input. Copied to clipboard. Paste manually.", "系统阻止自动输入，已写入剪贴板，请手动粘贴";
    paste_changed => "Clipboard changed. Automatic paste cancelled.", "剪贴板已变化，已停止自动粘贴";
    copy_changed => "Clipboard changed. Copy cancelled.", "剪贴板已变化，已取消写回";
    expired => "Private content locked or expired", "敏感内容已锁定或过期";
    copy_focus => "Focus changed. Copy cancelled.", "焦点已变化，已取消写回";
    privacy_markers => "Cannot check clipboard privacy markers", "无法检查剪贴板隐私标记";
    format_id => "Clipboard format ID mismatch", "剪贴板格式 ID 不匹配";
    unsupported => "Unsupported clipboard format", "不支持该剪贴板格式";
    empty => "Empty clipboard payload", "剪贴板内容为空";
    duplicate => "Duplicate clipboard format", "剪贴板格式重复";
    missing => "Missing clipboard owner or formats", "缺少剪贴板所有者或格式";

    files_disabled => "File lists are disabled", "已禁用文件列表格式";
    files_empty => "No files dropped", "拖入的文件列表为空";
    files_absolute => "Dropped files need absolute paths", "文件拖入需要完整路径";
    files_limit => "Dropped file list exceeds the capture limit", "拖入的文件列表超过捕获体积限制";
    files_invalid => "Invalid characters in file path", "文件路径包含无效字符";
    drag_empty => "No formats available for dragging", "没有可拖出的格式";
    no_ocr => "No offline Windows OCR language pack available", "Windows 没有可用的离线 OCR 语言包";
    ocr_size => "Invalid OCR image dimensions", "OCR 图片尺寸无效";

    color_format => "Use #RRGGBB for colors", "颜色必须为 #RRGGBB";
    color_value => "Invalid RGB color", "无效的 RGB 色值";
    separator => "Separator cannot contain NUL", "分隔符不能包含 NUL";
    same_hotkey => "Use different shortcuts for the popup and paste queue", "队列快捷键不能与主热键相同";
    timeout => "Temporary storage and vault timeouts must be positive", "暂存和保险库超时必须大于零";
    shortcut_limit => "Global shortcut limit reached", "全局热键数量已达上限";
    popup => "the popup", "主窗口";
    queue => "the paste queue", "粘贴队列";
    item(id: i64) => "item #{id}", "条目 #{id}";
    bound(key: crate::Hotkey, name: &str) => "{key} is already assigned to {name}. No changes made.", "{key} 已绑定到{name}，原绑定保持不变";
    bad_hotkey(value: &str) => "Invalid shortcut {value:?}. Try Ctrl+` or Ctrl+Alt+Space.", "快捷键 {value:?} 无效，请尝试 Ctrl+` 或 Ctrl+Alt+Space。";
    win_v => "Windows 11 24H2 reserves Win+V for clipboard history. Disable history in Settings → System → Clipboard or use Ctrl+` or Ctrl+Alt+Space.", "Win+V 已被 Windows 11 24H2 剪贴板历史占用。可在设置 → 系统 → 剪贴板关闭历史，若系统仍保留该组合，请改用 Ctrl+` 或 Ctrl+Alt+Space。";
    registration(key: crate::Hotkey) => "Cannot register {key}. Check other apps’ shortcuts or edit config.toml.", "{key} 注册失败，请检查其他程序的全局快捷键或修改 config.toml。";
    queue_disabled(error: crate::Error) => "Queue shortcut disabled. Check queue_hotkey. {error}", "粘贴队列热键未启用，请检查 queue_hotkey。{error}";

    popup_invalid => "Invalid popup", "弹窗无效";
    popup_owner => "Popup belongs to another process", "弹窗属于其他进程";
    popup_closed => "Popup has been closed", "弹窗已关闭";
    pin_size => "Invalid pin size", "贴图尺寸无效";
    no_foreground => "No foreground window", "没有前台窗口";
    work_area => "Invalid popup size or monitor work area", "弹窗尺寸或显示器工作区无效";
    integrity_sid => "Invalid integrity SID", "完整性级别 SID 无效";
    integrity_rid => "Missing integrity RID", "缺少完整性级别 RID";
    console => "Console handler already registered", "已注册控制台处理程序";
    startup_absolute => "Startup path must be absolute", "启动路径必须为绝对路径";
    startup_invalid => "Invalid characters in startup path", "启动路径含无效字符";
    startup_length => "Startup command exceeds the 260-character Windows Run limit", "启动命令超过 Windows Run 项的 260 字符限制";
    startup_owner => "Another DittoRs instance owns the startup entry. Disable startup there first.", "DittoRs 启动项指向其他路径，请先在原实例取消自启";
    restore_id => "Invalid restore process ID", "恢复进程标识无效";
    restore_timeout => "Previous instance did not exit in time. Restore cancelled.", "等待原进程退出超时，已取消恢复";
}
