# DittoRS

当前实现到 M1。可在 WSL2 中运行无头 CLI，测试剪贴板数据模型、检索、Blob 存储和独立保险库。`clip-migrate`、`clip-win32` 和 `clip-app` 仍为占位。

## 运行

从仓库根目录执行。CLI 默认使用当前目录下的 `.dittors/`，可在子命令前加 `--data-dir <目录>` 切换。压测会追加合成数据，每批最多 500 条，保留既有记录。需要独立样本时选一个新的空目录。

```bash
cargo run --release -p clip-cli -- bench --count 10000
cargo run --release -p clip-cli -- search 中文 --limit 3
cargo run --release -p clip-cli -- search 'app:code ocr:报错 file:.rs pin:true'
cargo run --release -p clip-cli -- stats
cargo run --release -p clip-cli -- gc
```

搜索条件按 AND 组合，含空格的词或值可用双引号包围，如 `group:"SQL Lab"`。支持 `type:img`、`app:`、`group:`、`pin:true` / `pin:false`、`ocr:`、`file:`。普通词同时匹配正文预览、OCR、路径、备注、快捷文本和来源应用。

每个索引词按 Unicode 字符数选择路径。至少 3 个字符使用 FTS5 trigram，1–2 个字符使用转义后的 LIKE。分组名通过 groups 表匹配。`plan` 显示实际使用的查询条件，`returned` 是本页条数。压测的每次检索包括解析、执行 SQL 和读取最多 20 条结果，目标为单次低于 15 ms。

## 存储边界

- `history.db` 存放明文元数据和 FTS5 索引。格式原始字节按 BLAKE3 去重，压缩到 `blobs/aa/bb/<hash>.zst`。每个历史条目独立保存，多个条目可以引用同一文件。
- `stats` 中的字节数按唯一 Blob 汇总。`gc` 清理零引用记录和遗留的无主 Blob，输出删除的文件数。
- 凭据识别与 `clip_store::vault::Vault` 是独立 API。调用方应在写入普通历史前分流敏感内容。Vault 将密文存入 `vault.db`，解锁有效期固定，读取回调结束后擦除临时明文。

## 验证

使用 WSL2 的稳定 Rust 1.100.1+、MSVC 目标、cargo-xwin 和 LLVM 工具。项目为 MSVC 指定了 `llvm-rc-23`，在其他 LLVM 安装上可用环境变量 `RC_x86_64_pc_windows_msvc` 指定资源编译器。

```bash
cargo fmt --all -- --check
cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli
cargo xwin check --workspace --target x86_64-pc-windows-msvc
cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```
