clip_core::messages! {
    preparation_failed => "Ditto preparation thread failed", "Ditto 导入准备线程失败";
    cancelled => "Import stopped. The next import will resume after the last saved batch.", "导入已停止，已提交的批次可在下次导入时继续";
    same_file => "Source file conflicts with the destination profile", "源文件与目标数据目录中的文件冲突";
    pending_wal => "Source WAL is not empty. Use an offline database snapshot after checkpointing.", "源库 WAL 非空，请使用已完成检查点写入的离线备份";
    pending_journal => "Source has a pending rollback journal. Use a clean offline database snapshot.", "源库存在待处理的回滚日志，请使用正常关闭后的离线备份";
    lookup => "Building the temporary format index", "构建临时格式索引";
    invalid_path => "Cannot encode the source path as a file URI", "无法将源路径编码为文件 URI";
    schema => "Unsupported source format", "不支持的源格式";
    payload => "Missing or invalid clipboard payload", "剪贴板数据缺失或无效";
    jsonl_version => "Expected JSONL version 1 at line", "JSONL 版本必须为整数 1，行号";
    invalid_assets => "No clips imported. Restore missing or damaged files in the matching .assets folder and retry.", "未导入条目。请补齐或修复配套 .assets 文件夹中的文件后重试。";
    file => "Migration file", "迁移文件";
    sqlite => "Source SQLite", "源库 SQLite";
    required_fields => "expected Main.lID and Data(lParentID,ooData)", "需要 Main.lID、Data.lParentID 和 Data.ooData 字段";
    format_missing => "missing clipboard format name", "缺少剪贴板格式名称";
}
