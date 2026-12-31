pub(crate) mod popup;
pub(crate) mod privacy_rules;
pub(crate) mod settings;

pub(crate) mod about {
    clip_core::messages! {
        tab => "About", "关于";
        title => "About and updates", "关于与更新";
        build => "Build", "当前版本";
        backend => "Platform", "平台与后端";
        license => "License", "许可证";
        updates => "Updates", "版本更新";
        notes => "What’s new", "更新日志";
        hide_notes => "Hide changes", "收起日志";
        no_notes => "No release notes provided.", "该版本未提供更新日志。";
        check => "Check for updates", "检查更新";
        portable => "Portable update: quit DittoRs, keep data/ and replace the program files from the new archive.", "便携升级：退出 DittoRs，保留 data/ 目录，用新版压缩包替换程序文件。";
        retry_check => "Retry check", "重试检查";
        checking => "Checking for updates…", "正在检查更新…";
        automatic => "Check once a day", "每天自动检查一次";
        network => "Off by default. Checks contact GitHub for the latest release. No clipboard content, settings or device details are sent.", "默认关闭。检查时仅向 GitHub 查询最新版本，不发送剪贴板内容、设置或设备信息。";
        available => "New version available", "发现新版本";
        current => "You’re up to date", "已是最新版本";
        failed => "Couldn’t check for updates. Check your connection and system curl.", "检查更新失败，请检查网络和系统 curl";
    }
    #[cfg(windows)]
    clip_core::messages! {
        install => "Update and restart", "更新并重启";
        downloading => "Downloading and verifying…", "正在下载并校验…";
        update_busy => "Finish editing, pasting or transferring data and close pinned images before updating.", "请先结束编辑、粘贴队列和数据传输，并关闭贴图再更新。";
        update_failed => "Couldn’t prepare the update. Retry or download it from the release page.", "下载、校验或启动更新失败，请重试或从发布页下载。";
        installer_failed => "The installer could not update DittoRs", "Windows 安装程序未能更新 DittoRs";
    }
    clip_core::messages! {
        release => "View release", "查看发布页";
        dismiss => "Dismiss", "关闭";
        diagnostics => "Copy diagnostics", "复制诊断信息";
        diagnosing => "Checking storage…", "正在检查存储…";
        sanitized => "Includes version, OS, display scale, clipboard backend and storage status only.", "仅包含版本、系统、显示缩放、剪贴板后端及存储状态。";
        command_copied(manager: &str) => "Copied the {manager} upgrade command", "已复制 {manager} 更新命令";
        command => "Copy an upgrade command", "复制升级命令";
        welcome => "Your first clipboard entry", "开始使用 DittoRs";
        guide => "Copy something, then open history with", "复制任意内容后，按以下快捷键查看历史";
        skip => "Skip", "跳过";
        manage_keys => "Edit shortcuts", "修改快捷键";
        saved => "Settings saved", "设置已保存";
        pasted_plain => "Pasted as plain text", "已粘贴为纯文本";
        paused => "Clipboard monitoring paused", "已暂停剪贴板监听";
        resumed => "Clipboard monitoring resumed", "已恢复剪贴板监听";
    }
}

pub(crate) mod editor {
    clip_core::messages! {
        edit_ocr => "Edit OCR", "更正识别文字";
        index_only => "Save updates the searchable text without changing the image.", "保存只更新可搜索的文字，不会修改原图。";
        edit_text => "Edit text", "编辑文本";
        select_text => "Select one text clip.", "请选择一条文本记录";
        text_only => "Saving replaces all formats with plain text. Save as new to keep the original.", "保存会将原条目替换为纯文本。如需保留原有格式，请另存为新条目。";
        discard => "Discard changes", "放弃修改";
        confirm => "Discard your changes? Press Esc again to discard, or keep editing.", "放弃未保存的修改？再次按 Esc 放弃，或继续编辑。";
        save_as => "Save as new", "另存为新条目";
        unavailable => "Could not reach the history writer. Restart DittoRs.", "无法连接历史写入线程，请重启 DittoRs。";
        saving => "Saving…", "正在保存…";
        saved => "Text saved", "文本已保存";
        save_image => "Save image as…", "图片另存为…";
        image_saved => "Image saved", "图片已保存";
        export_failed => "Could not save the image. Choose a writable PNG or WebP file.", "图片保存失败，请选择可写入的 PNG 或 WebP 文件。";
    }
}

pub(crate) mod private {
    clip_core::messages! {
        password => "Master password", "主口令";
        enter_password => "Enter your master password.", "请输入主口令";
        unlock_first => "Unlock the vault with your master password first.", "请先输入主口令解锁";
        temporary(id: u64) => "Temporary  #{id}", "临时  #{id}";
        vault(id: i64) => "Vault  #{id}", "保险库  #{id}";
        expired => "This clip expired.", "内容已过期";
        empty => "No private clips", "暂无敏感内容";
        memory => "This clip stays in memory until it expires.", "仅保留在内存中，到期后自动清除。";
        prompt => "Enter your master password to view or copy vault clips.", "保险库已锁定。输入主口令后可查看和复制。";
        select => "Select a clip and press Enter to view it.", "选择一条记录，按 Enter 查看。";
        title => "Privacy and vault", "隐私与保险库";
        unlocked => "Unlocked", "已解锁";
        locked => "Locked", "已锁定";
        short_lock => "Lock", "锁定";
        short_copy => "Copy", "复制";
        short_hide => "Hide", "隐藏";
        short_show => "Show", "查看";
        lock => "Lock  Ctrl+L", "锁定  Ctrl+L";
        close => "Close  Esc", "关闭  Esc";
        unlock => "Unlock", "解锁";
        create => "Create vault", "创建保险库";
        hide => "Hide  Enter", "隐藏  Enter";
        show => "Show  Enter", "查看  Enter";
        copy => "Copy  Ctrl+Enter", "复制  Ctrl+Enter";
        verifying => "Checking master password…", "正在验证主口令…";
        warning => "Keep your master password safe. It cannot be recovered. Vault capture starts after setup.", "请牢记主口令。丢失后无法恢复，创建前不会保存保险库条目。";
    }
}

use clip_core::model::{ClipLabel, FormatKind};
use std::fmt::Display;

pub fn kind(kind: FormatKind) -> &'static str {
    match kind {
        FormatKind::Text => popup::type_text(),
        FormatKind::Html => "HTML",
        FormatKind::Rtf => "RTF",
        FormatKind::Image => popup::type_image(),
        FormatKind::Files => popup::type_files(),
        FormatKind::Custom => popup::type_custom(),
    }
}

pub fn label(label: &ClipLabel) -> String {
    match label {
        ClipLabel::Text(text) => text.clone(),
        ClipLabel::Files { first, count } => match file_count(*count) {
            Some(suffix) => format!("{first} {suffix}"),
            None => first.clone(),
        },
        ClipLabel::Kind(k) => kind(*k).into(),
        ClipLabel::Image(w, h) => format!("{} · {w} × {h}", popup::type_image()),
    }
}

pub fn file_count(count: usize) -> Option<String> {
    match count {
        0 | 1 => None,
        2 => Some(pair_of_files().to_owned()),
        _ => Some(more_files(count)),
    }
}

clip_core::messages! {
    pair_of_files => "(+1 file)", "等 2 个文件";
    more_files(total: usize) => "({total} files)", "等 {total} 个文件";
    busy => "History queue is full. Command declined.", "历史任务队列已满，未接纳本次操作";
    capture_limit => "Clipboard item skipped. It exceeds the capture limit.", "剪贴板内容超出捕获上限，已跳过";
    capture_burst => "Rapid clipboard changes may overwrite items. Use file import for batches.", "剪贴板连续写入过快，部分内容可能被覆盖。批量数据建议从文件导入";
    capture_gap => "Capture backlog. Some clipboard changes were skipped.", "捕获积压，部分剪贴板变化已跳过";
    secret_gap => "Private queue full. Sensitive capture skipped.", "私密队列已满，已跳过敏感内容";
    dependency_failed => "Earlier history change failed. Paste cancelled.", "先前的历史操作失败，粘贴已取消";
    popup_title => "DittoRs QuickPaste", "DittoRs 快速粘贴";
    capsule_title => "Open DittoRs history", "打开 DittoRs 历史";
    search => "Search clipboard history", "搜索剪贴板历史";
    short_search => "Search", "搜索";
    keep => "Keep", "保留";
    now => "Just now", "刚刚";
    minutes(n: i64) => "{n}m ago", "{n} 分钟前";
    hours(n: i64) => "{n}h ago", "{n} 小时前";
    days(n: i64) => "{n}d ago", "{n} 天前";
    search_stopped => "History search stopped. Restart DittoRs.", "历史查询线程已退出，请重启 DittoRs";
    pending_refresh => "History changed. It will refresh when you finish.", "历史已变化，当前操作结束后刷新";
    changed => "History changed. Select the clips again.", "历史已变化，请重新选择";
    select_image => "Select an image first.", "请先选择图片条目";
    select_queue => "Select clips to add to the queue.", "请先选择要加入队列的条目";
    select_group => "Open the group you want to manage.", "请先进入要管理的分组";
    select_item => "Select a group or clip first.", "请先选择相应的分组或条目";

    data_busy => "A data operation is already in progress.", "已有数据任务正在运行";
    archive_failed(error: impl Display) => "Backup or restore failed. {error}", "备份或恢复失败，{error}";
    imported(added: u64, skipped: u64) => "Import complete · Added {added} · Skipped {skipped}", "导入完成 · 新增 {added} 条 · 跳过 {skipped} 条";
    offline_only => "Close the source application and wait for it to finish writing before importing.", "请先退出来源应用，待写入完成后再导入离线数据库。";
    import_failed(error: impl Display) => "Import failed. {error}", "导入失败，{error}";
    import_busy => "An import is already running.", "已有导入正在运行";
    importing => "Importing", "导入中";
    import_done => "Import complete", "导入完成";
    progress(phase: &str, scanned: u64, added: u64, existing: u64, groups: u64, skipped: u64) =>
        "{phase} · Scanned {scanned} · Added {added} · Existing {existing} · Groups {groups} · Skipped {skipped}",
        "{phase} · 已扫描 {scanned} · 新增 {added} · 已有 {existing} · {groups} 组 · 跳过 {skipped}";
    savings(raw: String, stored: String, dedup: f64, compressed: f64) =>
        "\nRaw {raw} · Stored {stored} · Deduplication {dedup:.1}% · Blob compression {compressed:.1}%",
        "\n原始 {raw} · 存储 {stored} · 去重 {dedup:.1}% · 独立载荷压缩节省 {compressed:.1}%";
    inline_summary(stored: String) => "Shared UTF-8 preview · {stored}", "复用 UTF-8 摘要 · {stored}";

    no_window => "GPUI window unavailable", "无法访问 GPUI 窗口";
    fatal(error: impl Display) => "DittoRs cannot continue.\n{error:#}", "DittoRs 无法继续运行\n{error:#}";
    reloaded => "Settings reloaded", "配置已重载";
    watch_failed(error: impl Display) => "Cannot watch config.toml. {error}", "配置监听失败，{error}";
    save_failed(error: impl Display) => "Settings were not saved. {error}", "设置未保存，{error}";
    reload_failed(error: impl Display) => "Settings were not applied. {error}", "配置未生效，{error}";
    binding_failed(id: i64, error: impl Display) => "Could not enable the shortcut for clip #{id}. {error}", "条目 {id} 的快捷键未启用，{error}";
    drag_failed(error: impl Display) => "Cannot drag this clip. {error}", "无法拖出剪贴板记录，{error}";
    focus_changed => "Focus changed. Automatic paste cancelled.", "焦点已改变，已停止自动粘贴";
    copied => "Copied to clipboard", "已复制到剪贴板";
    queued_failed(reason: &str) => "{reason} Kept at the front of the queue.", "{reason}，已保留队首";
    no_history => "Clipboard history is empty.", "剪贴板历史为空";
    queue_empty => "The paste queue is empty.", "粘贴队列为空";
    queue_stale => "The clip changed or was deleted. Removed its old copies from the queue. Nothing was pasted.", "条目已修改或删除，已从队列移除旧版本。本次未粘贴。";
    queue_progress(done: usize, total: usize) => "Paste queue   {done}/{total}", "顺序粘贴   {done}/{total}";
    enqueued(added: usize, total: usize) => "Added {added} · In queue {total}", "已加入 {added} 条 · 队列共 {total} 条";
    queue_cleared => "Paste queue cleared", "已清空队列";
    queue_title(count: usize) => "Paste queue · {count}", "粘贴队列 · {count} 条";
    queue_hint => "Right-click selected clips to add them to the queue.", "选中历史条目，右键加入队列";
    queue_keys => "↑ ↓ Select    Ctrl+↑ ↓ Reorder    Delete Clear", "↑ ↓ 选择    Ctrl+↑ ↓ 调序    Delete 清空";

    pin_title => "DittoRs pinned image", "DittoRs 贴图";
    paste_manually => "Copied. Paste in the destination app.", "已复制，请在目标应用中粘贴。";
    pin_hint_no_ocr => "Right-click to copy · Esc to close", "右键复制原图 · Esc 关闭";
    pin_hint => "Right-click to copy · O for OCR text · Esc to close", "右键复制原图 · O 复制识别文字 · Esc 关闭";
    offline_ocr => "Recognizing text offline…", "正在离线识别图片…";
    no_text => "OCR found no text.", "OCR 未识别到文字";
    indexed => "OCR complete. Search index updated.", "OCR 已完成，搜索索引已更新";
    ocr_failed(error: impl Display) => "OCR failed. {error}", "OCR 未完成，{error}";
    ocr_incomplete => "A language engine failed. Kept the previous text.", "部分语言识别失败，已保留原有文字";
    media_stopped => "Image previews stopped. Restart DittoRs.", "图片和预览服务已停止，请重启 DittoRs";
    ocr_stopped => "OCR stopped. Restart DittoRs.", "OCR 服务已停止，请重启 DittoRs";
    preview_failed(error: impl Display) => "Could not load preview. {error}", "无法加载预览，{error}";
    unavailable => "Preview unavailable", "预览不可用";
    loading => "Loading…", "正在加载…";
    retry => "Retry", "重新加载";
    collapse => "Hide preview", "收起预览";
    unknown => "Unknown", "未知";
    source => "Source", "来源";
    source_missing => "App unavailable", "未获取到来源应用";
    source_imported => "Imported without app info", "导入记录未提供来源应用";
    created => "Created", "创建";
    last_used => "Last used", "最近使用";
    window => "Window", "窗口";
    formats(n: usize) => "Formats · {n}", "{n} 种格式";
    image_failed(error: impl Display) => "Image unavailable · {error}", "图片不可用 · {error}";
    paths => "File paths", "文件路径";
    color => "Color", "颜色";
    custom => "Custom format", "自定义格式";
    zoom(percent: f32) => "{percent:.0}% · Ctrl + wheel", "{percent:.0}% · Ctrl + 滚轮";
    fit => "Fit", "适应";
    recognize => "Run OCR", "重新识别";
    copy_ocr => "Copy text", "复制 OCR";
    recognized => "Recognized text", "识别文字";
}
