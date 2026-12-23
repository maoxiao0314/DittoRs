# 首屏交付与导入隔离实验

对应[下一版技术方案](INTERACTION_ARCHITECTURE.zh-CN.md)。两个程序均使用 `e162607` 的生产存储接口。运行时仅向临时源码副本添加示例，产品构建不会包含这些示例。

## 复现方法

在包含这份文档及基线提交的仓库根目录执行以下命令。需要 Linux 或 WSL2、Python 3.12、Rust 1.100.1 及已缓存的锁定依赖。临时目录需容纳 10 万个合成附件、数据库与构建产物。若要复现本次内存文件系统条件，先确认临时目录位于空间充足的 tmpfs。一般磁盘上的绝对时间可能不同。

```bash
python3 - <<'PY'
import io
import re
import subprocess
import tarfile
import tempfile
from pathlib import Path

doc = Path("docs/INTERACTION_EXPERIMENTS.zh-CN.md").read_text(encoding="utf-8")
programs = re.findall(r"^```rust\n(.*?)^```$", doc, re.M | re.S)
assert len(programs) == 2
with tempfile.TemporaryDirectory(prefix="dittors-query-") as tmp:
    work = Path(tmp) / "src"
    work.mkdir()
    archive = subprocess.check_output(["git", "archive", "--format=tar", "e162607"])
    with tarfile.open(fileobj=io.BytesIO(archive)) as repo:
        repo.extractall(work, filter="data")
    cargo = ["cargo", "run", "--locked", "--offline", "--release", "-p"]
    subprocess.run(cargo + ["clip-cli", "--", "--data-dir", "../fixture",
                            "bench", "--count", "100000"], cwd=work, check=True)
    for name, code in zip(["first_page", "committed_read"], programs, strict=True):
        path = work / "crates" / "clip-store" / "examples" / (name + ".rs")
        path.write_text(code, encoding="utf-8")
        subprocess.run(cargo + ["clip-store", "--example", name], cwd=work, check=True)
PY
```

## 当次输出

2026-12-23，Intel Core i7-14700HX，WSL2，临时目录使用 tmpfs，Rust 1.100.1 Release。两种首屏策略使用同一个读取连接，查询已预先解析。每个查询交替执行 32 对，逐对核对全部首批字段及总数，舍弃第一对，取其余 31 对的中位数。字段比较与样本构造在计时外。计时精度为微秒。基准生成器会嵌入生成时间，数字查询的命中数可能随运行改变。

`current_us` 是现行同快照读取行与必要计数的耗时。`first_us` 是新协议下首批可取的耗时。`complete_us` 从相同起点量到新协议完成必要计数。后两列不能相加。这里没有运行窗口、高亮、消息调度和 Windows 输入。

```text
query	rows	current_us	first_us	complete_us
""	100000	98	90	102
"中文"	25000	21062	384	21180
"剪贴板"	25000	3320	2715	3331
"app:code 中文"	25000	14825	4216	14841
"type:code"	25000	32312	438	32455
"9999"	19	126	128	128
"xyz_missing"	0	47	47	47
"type:img 剪贴板"	0	9957	10004	10004
7 boundary sizes checked, stale count and stale range rejected
Committed CAS bytes readable, pending inline item hidden until commit
```

随后从上方命令重新生成独立源码和档案。复跑的 `中文` 查询从 20.968 ms 提前至 0.368 ms，完整结果为 20.995 ms。`type:code` 从 31.749 ms 提前至 0.417 ms，完整结果为 31.741 ms。八组结果比较、七种边界、过期计数和范围拒绝、未提交对象隔离检查再次通过。两次运行的空结果耗时差异方向不一，不能据此宣称改善。

## 实验一 · 比较整页与分段读取

首批 97 行中最多交付 96 行，对应 `history::PAGE`。表中以 `rows` 表示最终命中总数。最后用另一份小档案验证边界和跨提交的过期读取。实验只能证明同一连接上原有修订校验可以复用。新协议中的键盘操作、计数抢占和界面恢复仍需单独测试。

```rust
use clip_core::{model::ClipItem, query::Query};
use clip_store::{Reader, Scope, Store, StoreError};
use std::{error::Error, time::Instant};

fn sample(
    db: &Reader,
    query: &Query,
    split: bool,
) -> clip_store::Result<(u128, u128, String, usize)> {
    let mut revision = None;
    let scope = &Scope::default();
    let start = Instant::now();
    let (mut rows, count) = db.snapshot(&mut revision, || {
        let rows = db.history_in(query, scope, 0, 96 + usize::from(split))?;
        let count = match (split, rows.len()) {
            (false, 96) => Some(db.count_in(query, scope)?),
            (true, 97) => None,
            _ => Some(rows.len()),
        };
        Ok((rows, count))
    })?;
    rows.truncate(96);
    let first = start.elapsed().as_micros();
    let count = match count {
        Some(n) => n,
        None => db.snapshot(&mut revision, || db.count_in(query, scope))?,
    };
    let complete = start.elapsed().as_micros();
    Ok((first, complete, format!("{rows:?}"), count))
}

fn main() -> Result<(), Box<dyn Error>> {
    let store = Store::open("../fixture")?;
    let db = store.reader()?;
    assert_eq!(db.stats()?.clips, 100_000);
    println!("query\trows\tcurrent_us\tfirst_us\tcomplete_us");
    for text in [
        "",
        "中文",
        "剪贴板",
        "app:code 中文",
        "type:code",
        "9999",
        "xyz_missing",
        "type:img 剪贴板",
    ] {
        let q = Query::parse(text)?;
        let mut times = [vec![], vec![], vec![]];
        let mut count = 0;
        for i in 0..32 {
            let mut a = sample(&db, &q, i % 2 == 1)?;
            let mut b = sample(&db, &q, i % 2 == 0)?;
            if i % 2 == 1 {
                std::mem::swap(&mut a, &mut b);
            }
            assert_eq!((&a.2, a.3), (&b.2, b.3));
            count = b.3;
            if i != 0 {
                for (col, n) in times.iter_mut().zip([a.0, b.0, b.1]) {
                    col.push(n);
                }
            }
        }
        let [base, first, all] = times.map(|mut xs| {
            xs.sort_unstable();
            xs[15]
        });
        println!("{text:?}\t{count}\t{base}\t{first}\t{all}");
    }
    let dir = tempfile::tempdir()?;
    let mut w = Store::open(dir.path())?;
    let r = w.reader()?;
    let q = Query::default();
    let scope = Scope::default();
    for n in [0, 1, 95, 96, 97, 192, 193] {
        let items: Vec<_> = (r.stats()?.clips..n)
            .map(|i| ClipItem::text(&i.to_string()))
            .collect();
        if !items.is_empty() {
            w.insert_batch(&items)?;
        }
        let x = sample(&r, &q, false)?;
        let y = sample(&r, &q, true)?;
        assert_eq!((x.2, x.3), (y.2, y.3));
        assert_eq!(y.3, n as usize);
    }
    let mut revision = None;
    let first = r.snapshot(&mut revision, || r.history_in(&q, &scope, 0, 97))?;
    w.insert_batch(&[ClipItem::text("concurrent")])?;
    assert_eq!(first.len(), 97);
    assert!(matches!(
        r.snapshot(&mut revision, || r.count_in(&q, &scope)),
        Err(StoreError::HistoryChanged)
    ));
    assert!(matches!(
        r.snapshot(&mut revision, || r.ids_in(&q, &scope, 96, 2)),
        Err(StoreError::HistoryChanged)
    ));
    println!("7 boundary sizes checked, stale count and stale range rejected");
    Ok(())
}
```

## 实验二 · 在导入事务中读取已提交内容

第二个 Store 在事务之前打开。持有写事务时，用它读取原有 CAS 格式，再检查待提交内联记录的可见性。场景不依赖延时或线程调度。它未覆盖同一记录的编辑冲突、跨多项的快照、GC 竞争和真实剪贴板写入。产品方案需要收窄为只读接口。

```rust
use clip_core::model::ClipItem;
use clip_store::{Store, import::SourceRow};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let mut writer = Store::open(dir.path())?;
    let selected = ClipItem::text("previously committed");
    let id = writer.insert_batch(std::slice::from_ref(&selected))?[0];
    // Experimental stand-in for a dedicated reader. Only call load_for_paste.
    let peer = Store::open(dir.path())?;
    let reader = peer.reader()?;
    let next = ClipItem::text("pending import");
    let batch = writer.import_batch("synthetic")?;
    batch.item(
        SourceRow {
            id: 1,
            parent: None,
            metadata: "{}".into(),
            large_fields: vec![],
        },
        next.clone(),
    )?;
    assert_eq!(reader.stats()?.clips, 1);
    assert!(peer.load_for_paste(id, true)?.formats == selected.formats);
    assert!(peer.load_for_paste(id + 1, false).is_err());
    batch.commit()?;
    assert_eq!(reader.stats()?.clips, 2);
    assert!(peer.load_for_paste(id + 1, false)?.formats == next.formats);
    println!("Committed CAS bytes readable, pending inline item hidden until commit");
    Ok(())
}
```
