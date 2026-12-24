clip_core::messages! {
    paste_limit => "Selection exceeds the paste memory budget.", "所选内容超出粘贴内存限额";
    history_changed => "History changed. Select the clips again.", "历史已变化，请重新选择";
    integrity => "Backup or integrity check", "备份或完整性检查";
    database => "History database", "历史数据库";
    image => "Image decoding", "图像解码";
    blobs => "Blob storage", "数据块存储";
    corrupt_frame => "Corrupt Zstd frame or checksum", "Zstd 数据帧或校验和损坏";
    bad_frame => "Invalid or truncated Zstd frame", "Zstd 数据帧无效或不完整";
    codec_error => "Zstd codec failed", "Zstd 编解码失败";
    invalid_clip => "A clip needs at least one named format", "条目需要至少一个有名称的格式";
    invalid_blob => "Blob length or BLAKE3 digest mismatch", "数据块长度或 BLAKE3 摘要不匹配";
    source_read => "Could not read a source payload", "无法读取源数据";

    no_text => "Select a clip with a readable plain text format.", "请选择含可读纯文本格式的条目";
    sensitive_edit => "Sensitive content cannot be edited or saved in history.", "敏感内容无法在普通历史中编辑或保存";
    empty_text => "Enter nonempty text without NUL characters.", "文本不能为空或包含空字符";
    invalid_name => "Enter a name without NUL characters", "名称不能为空或包含空字符";
    entry_missing => "Clip or group no longer exists", "记录或分组已不存在";
    group_cycle => "A group cannot move into itself or a subgroup", "不能移入自身或子分组";
    pin_first => "Pin this clip first", "请先置顶该条目";
    alias_taken => "Alias already in use or clip no longer exists", "快捷别名已占用或条目已不存在";
    shortcut_taken => "Shortcut already in use or clip no longer exists", "快捷键已占用或条目已不存在";
    image_missing => "Image clip no longer exists", "图片条目已不存在";
    preview_limit => "Too large to preview", "载荷过大，无法预览";
    unsupported_image => "No supported image format found", "未找到支持的图片格式";
    image_size => "Image too large or dimensions invalid", "图片载荷过大或尺寸无效";

    temporary_full => "Temporary storage is full. Sensitive capture skipped.", "私密临时区已满，已跳过敏感内容";
    vault_open => "Cannot open the vault. Sensitive clips stay out of history.", "无法打开保险库，敏感内容不会写入历史";
    vault_list => "Cannot list vault entries", "无法读取保险库目录";
    vault_setup => "Capture skipped. Create or unlock the vault first.", "尚未启用加密捕获，已跳过。请先创建或解锁保险库";
    vault_locked => "Vault locked or temporary clip expired", "保险库已锁定或临时内容已过期";
    vault_auth => "Incorrect passphrase or damaged vault", "口令错误或保险库数据已损坏";
    vault_input => "Enter a passphrase and check the lock timeout", "请输入非空口令并检查锁定时间";
    vault_error => "Vault operation failed. Sensitive clips stay out of history.", "保险库操作失败，敏感内容不会转存至普通历史";

    future_schema => "History requires a newer version of DittoRs", "请使用新版 DittoRs 打开此历史库";
    sqlite_check => "SQLite integrity_check failed", "SQLite 完整性检查失败";
    foreign_key => "foreign key mismatch", "外键不匹配";
    cas => "invalid CAS references or sizes", "CAS 引用或大小无效";
    source_truncated => "backup source truncated", "备份源文件被截断";
    backup_exists => "backup destination already exists", "备份目标已存在";
    unexpected_path => "unexpected archive path", "备份包包含异常路径";
    extra_data => "unexpected data after checksum", "校验和之后含多余数据";
    non_file => "non-file member", "备份包包含非文件条目";
    invalid_path => "invalid archive path", "备份包内路径无效";
    invalid_footer => "invalid backup footer", "备份尾部无效";
    checksum => "backup checksum mismatch", "备份校验和不匹配";
    contents => "incomplete or unexpected backup contents", "备份内容不完整或包含异常条目";
    truncated => "truncated backup", "备份被截断";
    missing_footer => "missing backup footer", "缺少备份尾部";
    restore_destination => "restore destination must be empty", "恢复目标目录必须为空";
    restored_profile => "invalid restored profile", "恢复的数据目录无效";
}

#[cfg(windows)]
clip_core::messages! {
    local_app_data => "LOCALAPPDATA is unavailable", "无法获取 LOCALAPPDATA";
}
