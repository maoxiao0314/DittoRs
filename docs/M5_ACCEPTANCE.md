# M5 快捷键与逐项验收

## 隔离启动

在 WSL2 Bash 的仓库根目录执行。以下命令在 Windows 临时目录生成全新的历史库和一份 **501 条合成记录** 的离线备份。Windows 剪贴板仍由桌面应用共享，试粘贴前请保存需要保留的剪贴板内容。测试期间在空白记事本或空白工作簿中操作。

```bash
temp=$(wslpath -u "$(powershell.exe -NoProfile -Command '[Console]::Write($env:TEMP)')")
sample=$(mktemp -d "$temp/dittors-m5.XXXXXXXX")
python3 - "$sample/Ditto.db" <<'PY'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.executescript("""
CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, bIsGroup INTEGER,
                  lParentID INTEGER, QuickPasteText TEXT);
CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
                  strClipBoardFormat TEXT, ooData BLOB);
INSERT INTO Main VALUES(1, '测试', 1, -1, NULL), (2, '子组', 1, 1, NULL);
""")
for i in range(501):
    text = f"合成记录 {i:03}"
    db.execute("INSERT INTO Main VALUES(?,?,0,2,?)", (i+3, text, f"样本{i}"))
    db.execute("INSERT INTO Data VALUES(?,?,'CF_UNICODETEXT',?)",
               (i+1, i+3, (text + "\0").encode("utf-16le")))
db.commit()
db.close()
PY
sha256sum "$sample/Ditto.db" > "$sample/before.sha256"
wslpath -w "$sample"
DITTORS_DATA_DIR="$sample/app" WSLENV="DITTORS_DATA_DIR/p${WSLENV:+:$WSLENV}" \
  ./target/x86_64-pc-windows-msvc/release/clip-app.exe &
```

默认热键为 Ctrl 加反引号。若已有常驻实例占用热键，从测试实例的托盘菜单打开主窗口，在刚打印的目录下修改 `app\config.toml` 中的 `hotkey` 并保存。以下快捷键在弹窗内使用，F6 保存的组合键则在全系统生效。

## 快捷键

| 操作 | 键位 |
|---|---|
| 打开分组树，按方向键选择并用 Enter 切换 | Ctrl+G |
| 按树形展开顺序直达前九个组 | Ctrl+Alt+1…9 |
| 上级组、上一次访问的组 | Alt+↑、Alt+← |
| 新建子组、重命名当前组 | Ctrl+F7、F2 |
| 移动当前组、确认删除当前组 | Ctrl+Shift+M、Ctrl+Delete 后按 Enter |
| 移动选中条目到组或根目录 | Ctrl+M |
| 切换置顶、组内置顶上移或下移 | Ctrl+T、Ctrl+Shift+↑ / ↓ |
| 切换永不自动清理 | Ctrl+D |
| 按点选顺序增删、连续选择 | Ctrl+单击或 Ctrl+Space、Shift+单击或 Shift+↑ / ↓ |
| 按选定顺序合并、逆序合并 | Enter、Ctrl+Shift+Enter |
| 强制单条原样粘贴、纯文本、仅写回 | Alt+Enter、Shift+Enter、Ctrl+Enter |
| 操作菜单、特殊粘贴子菜单 | 右键或 Shift+F10、Ctrl+Shift+V |
| 设置别名、定位别名、设置单条全局热键 | F4、Alt+Q、F6 |
| 选择 Ditto.db 离线备份 | Ctrl+O 或托盘“导入 Ditto.db” |
| 取消编辑、关闭菜单或隐藏主窗口 | Esc |

## 验收步骤

1. **后台导入**。按 Ctrl+O 选择上述 `Ditto.db`。观察进度提示，打开主窗口仍可输入搜索。预期导入 2 个组和 501 条记录，跳过 0 条。再从托盘导入同一文件，预期新增 0 条、已有 501 条。执行 `sha256sum -c "$sample/before.sha256"`，预期 `OK`。在“全部”输入 `合成` 检查短中文检索。
2. **分组树**。进入“测试 › 子组”，按 Ctrl+F7 新建两层，F2 重命名最深一组。点面包屑或用 Alt+↑ 回退，Alt+← 返回，按 Ctrl+Alt+1 直达第一组。用 Ctrl+Shift+M 把父组移到子组下，确认收到拒绝提示，随后移到根目录。Ctrl+M 移入两条记录，再删除该组，确认子组与条目均上移一级。创建同名组时按编号区分。
3. **Sticky 和保留标记**。在同一组内对两条记录按 Ctrl+T，最近置顶的排第一。对其中一条按 Ctrl+Shift+↓，检查两项互换，另一分组顺序不变。按 Ctrl+D，重启测试实例后确认标记仍在。再次按 Ctrl+D 或 Ctrl+T 取消相应标记。`dont_auto_delete` 是历史保留标记，Blob GC 只清理无引用的数据。
4. **多选与顺序**。Ctrl 依次点击第 3、1、2 行，观察行首序号，Enter 应按 3、1、2 的顺序逐行粘贴。再次按相同内容选择，Ctrl+Shift+Enter 应逆序。将 `separator` 改成 `" | "` 并保存，重新选取确认分隔符变化。用 Shift 从第 1 行选至第 100 行验证跨页选择，再从下往上选择验证方向。Ctrl+Enter 只更新剪贴板。纯文件列表可合并，同一批次中文件路径编码须一致。混合图片、文件和文本等无法合并的组合会提示并停止写回。
5. **特殊粘贴**。右键选“特殊粘贴”，也可用 Ctrl+Shift+V 后按下表数字。使用表中各自的样本，确认转换作用在完整正文。选择损坏的 JSON 时应显示错误并保留原剪贴板。对单条图片或文件按 Shift+Enter 仍应粘贴原格式。
6. **快捷文本**。F4 录入 `地址`，Alt+Q 会预填 `/q `，继续输入 `地址` 后回车粘贴。也可直接输入 `/q 地址` 或 `\q 地址`。精确匹配受当前组限制，普通搜索也能匹配别名。为另一条记录设置同一别名应失败，原别名仍可用。清空 F4 输入并保存可解绑。
7. **独立热键**。用 F6 输入一个空闲的 `Ctrl+Alt+F10` 并保存。回到记事本，触发一次只应粘贴一次。将该条改为主热键，或给另一条分配同一组合键，确认提示冲突且原绑定仍可用。重启后验证原绑定，最后清空 F6 输入并保存。导入的 Ditto 数值型局部快捷键保留在数据库中，不会自动注册为全局热键。
8. **私有格式**。在配置顶部将 `custom_formats` 设置为 `["Biff12", "XML Spreadsheet", "Office Drawing Shape Format"]`，保存后再从 Excel 复制带格式的单元格。另复制一条普通文本，然后对先前的 Excel 记录按 Alt+Enter，在空白工作簿确认格式可用。也可 Ctrl+Enter 后在 Windows PowerShell 的 STA 会话运行下方命令查看实际格式名。捕获仍受白名单、隐私标志和体积限制，原样写回按存储优先级恢复所有保存的二进制格式。
9. **热重载与回滚**。修改已有顶层 `theme` 为 `"light"` 或 `"dark"`，主热键改成空闲组合，在文件末尾增加下方按进程配置。保存后确认主题立即切换、新键可呼出且旧键被释放。对空白 pwsh 窗口测试延迟和按键，勿执行粘贴的内容。改为无效主题或与单条记录冲突的主热键，预期整次更新被拒绝，上一套配置仍生效。修复配置并保存，确认恢复重载。
10. **退出与清理**。通过测试实例的托盘退出，再次核对合成备份哈希。只需清理本节新建的 `$sample` 目录。默认实例的数据位于 `%LOCALAPPDATA%\DittoRS`。

| 子菜单数字 | 变换 | 样本与预期 |
|---|---|---|
| 1 | 纯文本 | 带加粗的文字粘贴后只有正文 |
| 2 | 去首尾空白 | `  hi  ` → `hi` |
| 3 | 合并换行 | 两行 `one` 和 `two` → `one two` |
| 4 / 5 | 全大写 / 全小写 | `Ab` → `AB` / `ab` |
| 6 / 7 | URL 编码 / 解码 | `a b` ↔ `a%20b` |
| 8 | 格式化 JSON | `{"a":1}` → 多行缩进 |
| 9 | Markdown 转纯文本 | `**标题**` → `标题` |

```powershell
Add-Type -AssemblyName System.Windows.Forms
[Windows.Forms.Clipboard]::GetDataObject().GetFormats($false)
```

```toml
[app_rules."pwsh.exe"]
keys = "Shift+Insert"
delay_ms = 250
```
