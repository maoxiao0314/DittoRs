clip_core::messages! {
    ocr_size => "Invalid OCR image dimensions", "OCR 图片尺寸无效";
    configuration => "Settings", "配置";
    privacy_rules => "Invalid privacy rule. Use up to 32 non-empty rules per list, at most 256 bytes each. Check regex syntax and complexity.", "隐私规则无效。每组最多 32 条非空规则，每条最多 256 字节。请检查正则语法及复杂度。";
    invalid_config => "Check the configuration syntax and values.", "请检查配置语法和取值";
    invalid_process => "Enter an executable name without a path." , "请输入进程文件名，不要包含路径。";
    duplicate_block => "This process is already blocked.", "该进程已在忽略列表中。";
    navigation => "navigation, editing or numbered shortcuts", "导航、编辑或编号快捷键";
    global_only => "Use the Windows key only for global shortcuts.", "仅全局快捷键支持 Windows 键。";
    typing => "Use a function key, Enter or a modifier so you can still type in search.", "请使用功能键、回车或组合键，避免影响搜索输入。";
    duplicate_hotkey(name:&str) => "Remove the legacy setting before defining hotkeys.{name}.", "设置 hotkeys.{name} 前请移除旧版配置项。";
    conflict(key:crate::Hotkey,first:&str,second:&str) => "{key} conflicts between {first} and {second}.", "{key} 在“{first}”和“{second}”之间冲突。";
    duplicate_app => "Merge duplicate app_rules entries. Process names are case-insensitive.", "请合并 app_rules 中重复的进程配置，进程名不区分大小写。";
    config_line(line: usize) => "Check the syntax or value on line {line}.", "请检查第 {line} 行的语法或配置值";
    busy => "Clipboard still busy after 10 attempts", "尝试 10 次后剪贴板仍被占用";
    no_worker => "Cannot start background worker", "无法启动后台线程";
    stopped => "Clipboard service stopped", "剪贴板服务已停止";
    elevated => "Target runs as administrator. Copied to clipboard. Paste manually.", "目标为管理员窗口，已写入剪贴板，请手动粘贴";
    focus_lost => "Focus changed. Automatic paste cancelled.", "原窗口或输入焦点已变化，已停止自动粘贴";
    held => "Modifier key held. Copied to clipboard. Paste manually.", "修饰键仍按下，已写入剪贴板，请手动粘贴";
    paste_changed => "Clipboard changed. Automatic paste cancelled.", "剪贴板已变化，已停止自动粘贴";
    cancelled => "Paste cancelled.", "已取消粘贴";
    copy_changed => "Clipboard changed. Copy cancelled.", "剪贴板已变化，已取消写回";
    expired => "Private content locked or expired", "敏感内容已锁定或过期";
    copy_focus => "Focus changed. Copy cancelled.", "焦点已变化，已取消写回";
    color_format => "Use #RRGGBB for colors", "颜色必须为 #RRGGBB";
    color_value => "Invalid RGB color", "无效的 RGB 色值";
    ocr_language => "Choose auto or a language tag such as en-US for OCR.", "OCR 语言请填写 auto 或 en-US 等语言标签。";
    ocr_model => "Choose a .traineddata, .onnx or .rten file, or clear ocr_model.", "请选择 .traineddata、.onnx 或 .rten 文件，或清空 ocr_model。";
    separator => "Separator cannot contain NUL", "分隔符不能包含 NUL";
    timeout => "Temporary storage and vault timeouts must be positive", "暂存和保险库超时必须大于零";
    bound(key: crate::Hotkey, name: &str) => "{key} is already assigned to {name}. No changes made.", "{key} 已绑定到{name}，原绑定保持不变";
    pin_size => "Invalid pin size", "贴图尺寸无效";
    work_area => "Invalid popup size or monitor work area", "弹窗尺寸或显示器工作区无效";
    unavailable => "This platform does not support this operation.", "当前平台不支持此操作。";
}

#[cfg(not(target_os = "macos"))]
clip_core::messages! {
    blocked => "Windows blocked input. Copied to clipboard. Paste manually.", "系统阻止自动输入，已写入剪贴板，请手动粘贴";
    bad_hotkey => "Invalid shortcut. Try Ctrl+` or Ctrl+Alt+Space.", "快捷键无效，请尝试 Ctrl+` 或 Ctrl+Alt+Space。";
}

#[cfg(target_os = "macos")]
clip_core::messages! {
    blocked => "Copied to clipboard. Allow Accessibility access in System Settings to paste automatically.", "已复制到剪贴板。请在系统设置中允许辅助功能访问，以便自动粘贴。";
    bad_hotkey => "Invalid shortcut. Try Ctrl+` or Cmd+Option+K (⌘ ⌥ K).", "快捷键无效，请尝试 Ctrl+` 或 Cmd+Option+K（⌘ ⌥ K）。";
}

pub mod tray {
    clip_core::messages! {
        open => "Open History", "打开剪贴板历史";
        settings => "Settings...", "设置...";
        check_updates => "Check for updates", "检查更新";
        open_logs => "Open Logs Folder", "打开日志目录";
        resume => "Resume Monitoring", "恢复监听";
        pause => "Pause Monitoring", "暂停监听";
        import => "Import Ditto.db...", "导入 Ditto.db...";
        quit => "Quit DittoRs", "退出 DittoRs";
    }

    pub fn open_label() -> &'static str {
        open()
    }
    pub fn settings_label() -> &'static str {
        settings()
    }
    pub fn check_updates_label() -> &'static str {
        check_updates()
    }
    pub fn open_logs_label() -> &'static str {
        open_logs()
    }
    pub fn resume_label() -> &'static str {
        resume()
    }
    pub fn pause_label() -> &'static str {
        pause()
    }
    pub fn import_label() -> &'static str {
        import()
    }
    pub fn quit_label() -> &'static str {
        quit()
    }

    pub fn menu_labels(paused: bool) -> [&'static str; 7] {
        [
            open(),
            if paused { resume() } else { pause() },
            settings(),
            open_logs(),
            import(),
            check_updates(),
            quit(),
        ]
    }
}
