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
