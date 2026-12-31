## 未发布（v1.1.1 之后，main）

**`for…in` 去掉三处二次复杂度，`Object.keys`/`values`/`entries`/`JSON.stringify`/`Object.freeze`/
`getOwnPropertyDescriptors`/spread 的逐键枚举改走属性表快照，属性表的**插入/删除**改走
键索引，`overflow_array.rs` 的计时测试不再靠 1 ms 时钟碰运气。** 没有公开 API 增量
（promised 仍 4197、C ABI 仍 223 个导出、internal 仍 1243），新增的 `JsObject` 助手、
`PropertySnapshot` 与 `PropIndex` 都是私有或 `pub(crate)`。

- **`for…in` 的键列表从属性表挪进数组**（`crates/quickjs-pure/src/interp.rs`）：
  `for_in_record` 过去把键存成自己的属性 `"0"`、`"1"`…，`for_in_advance` 每步
  `own_property(&index.to_string())` 取下一项，而按名查属性表是线性扫描 → 每步
  O(键数)。现在键在 `"__keys"` 数组里按索引 O(1) 取。
- **重查"这个键还在不在、还可不可枚举"不再整表扫**：来自目标自身 `props` 表的键在
  `for_in_record` 里记下槽位（`"__slots"`），目标 `props_epoch` 没变时由新增的
  `JsObject::enumerability_at_slot` O(1) 回答；epoch 变了、或键来自元素/溢出表/原型，
  仍回退完整查。`visited` 由 `Vec::contains` 改 `HashSet`。
- **稀疏数组的稠密前缀扫描按 `array_allocated()` 截断**：`a[3] = 1;
  a.length = 4294967295; for (const k in a)` 曾走四十亿个空槽（release 7.95 s），
  现在 0 ms、1 个键。
- 顺带两处：`own` 的枚举性一次读表取完（`JsObject::own_string_key_enumerability`）；
  Proxy `ownKeys` 里的 symbol 不再进入 `for…in` 的键列表（`for…in` 只枚举字符串键）；
  键按 WTF-8 比较，含孤立代理项的键不再被有损转换撞成 U+FFFD。
- 实测（release `qjs`，`Date.now()`）：普通对象 `for…in` 8000/16000/32000 个字符串键
  **92 / 317 / 1525 ms（改前）→ 5 / 10 / 21 ms（三次采样 5–6 / 10–11 / 21–22）**；
  溢出数组（索引 `16777216 + i`）**7 / 14 / 30 ms**（改前 8k 即 2 s 量级）。
- **测试**：`crates/quickjs-pure/tests/overflow_array.rs` 的计时测试改成
  min-of-reps（3 次取最小）、N=4000/16000、保留 8× 增长界，并把 `for…in` 也计时；
  新增 `for_in_over_a_huge_sparse_length_enumerates_only_the_dense_prefix` 与
  `for_in_visits_every_overflow_key_and_then_string_keys` → 共 **12 个测试**。
  原来单次 `Date.now()` 读数的测试在 macOS CI 上会因 1 ms 分辨率与并行 job 争抢而假红。
- **逐键枚举改走属性表快照**（`crates/quickjs-pure/src/object.rs` 的 `PropertySnapshot`，
  `interp.rs` 的 `object_own_property_snapshot` / `object_snapshot_own_property` /
  `object_snapshot_get_property`）：`[[OwnPropertyKeys]]` 之后逐键 `[[GetOwnProperty]]`
  的遍历（`Object.keys`/`values`/`entries`、`Object.assign`、对象 spread、`JSON.stringify`、
  `Object.freeze`/`seal`/`isFrozen`/`isSealed`、`Object.getOwnPropertyDescriptors`、
  `Object.defineProperties`、`Object.groupBy` 的 `zipKeyed`、`Promise.allSettled` 的
  keyed 形式、import attributes）每键都是 `props` 的线性扫描。快照对 `props` 做**一次**
  哈希建索引，记下每个键的槽位与当时的 `props_epoch`；epoch 未变时取描述符是槽位读，
  非 `props` 键（数组元素、溢出索引、`length`、类型化数组索引）直接取对应存储；epoch
  变了（删除/重定义/改属性）或对象不是普通对象（Proxy、host class、映射 `arguments`、
  module namespace）时逐键回退到 `object_get_own_property`，所以 getter 中途删除/改成
  不可枚举的键仍然照规范被观察到。`property_entries` 的"数组元素 / 溢出条目被 `props`
  影子"测试也从每元素一次 `props` 扫描改成一次 HashSet。**没有公开 API 增量**
  （新助手都是 `pub(crate)`，promised 4197 / internal 1243 不变）。
  注意 `Object.freeze`/`seal` 走的仍是快照，但它们每键都要 `define_own_property` 改属性
  表，epoch 随之变化，后面的键全部回退——它们**没有变快**（见下面"仍未修"）。
- **属性表插入/删除改走键索引**（`crates/quickjs-pure/src/object.rs` 的私有 `PropIndex`，
  `ObjectData::prop_index`）：`props` 是 `Vec`（定义顺序是规范要求的），按名找已有键只能
  线性扫——而**每次插入**都要先问"这个键已经在表里了吗"，`delete`/`defineProperty`/`write`
  同样。于是 `o["k"+i] = i` 建 N 个键、`Object.assign`/spread 的目标端、`Object.freeze`
  都是 O(N²)。索引在表达到 **32** 个属性时才建立（小对象不付这份内存），是两张由
  `props` 自身 `Rc` 克隆出来的 `HashMap`（字符串键按 WTF-8 哈希、symbol 按 identity），
  只在表长与索引项数一致时被信任，命中时还拿 `props[slot].0 == key` 复核；`with_mut`
  进出各清一次（别人直接改表的唯一入口）。删除时**原地重排槽号**而不是丢索引（`delete`
  后紧跟插入的 cache 形态否则每次都要重建）；`retain` 与数组截断也只丢索引。索引的
  模型字节数计入 `-d` 的 `properties` 行（`JsObject::prop_index_bytes`，`pub(crate)`）。
  顺带一处：`props_slots_at`（`Object.keys` 快照的槽位表）不再每次自带一份 HashMap，
  直接查表索引。
- 实测（release `qjs`，8k/16k/32k 个字符串键，min-of-reps 3 次）：
  `Object.keys` 73 / 260 / 1306 → **1 / 2 / 4 ms**；`Object.values` 143 / 518 / 2595 →
  **0 / 1 / 3 ms**；`Object.entries` 145 / 525 / 2555 → **2 / 3 / 8 ms**；
  `JSON.stringify` 146 / 529 / 2598 → **2 / 5 / 10 ms**；
  `Object.getOwnPropertyDescriptors` 82 / 300 / 1694 → **4 / 8 / 18 ms**（本轮之前量的
  那组；描述符对象本身是新建的小对象，不进索引）；**插入侧**：赋值 `o["k"+i] = i`
  324 / 1208 / 6686 → **7 / 13 / 26 ms**，
  `Object.assign({}, o)` 241 / 875 / 4916 → **4 / 8 / 18 ms**，spread → **2 / 5 / 11 ms**，
  `Object.freeze` 380 / 1433 / 7888 → **2 / 4 / 9 ms**，`delete` 全部 N 个键 → **86 / 392 /
  2121 ms**（`Vec::remove` 的位移本身是 O(N²)，未改），delete+re-add 一轮 → **159 / 832 /
  4134 ms**。
- 测试：新增 `crates/quickjs-pure/tests/object_enumeration.rs`（现 10 个测试）：计时（N=4000
  vs 16000、4× 工作量 ≤ 8× 界，clock 地板 4 ms；插入侧同样计时）、getter 中途把后面的键改成
  不可枚举、getter 中途 delete 后面的键、getter 中途新增键不扩展本次遍历、Proxy 陷阱顺序与
  symbol 键、100 个键的 `freeze`/`seal`/`isFrozen`/`isSealed`、`getOwnPropertyDescriptors` 与
  单键 `getOwnPropertyDescriptor` 一致（含溢出索引与 `length`）；新增的 3 条覆盖插入侧：
  插入/复制/freeze/描述符的 N=4000→16000 增长界、**跨过 32 键阈值**的 insert/delete/re-add
  200 轮与 symbol/不可配置键、以及大对象上 getter 中途 delete 键仍被观察到。
- **仍未修（同类形状）**：`delete` 全部 N 个键仍是 O(N²)（`Vec::remove` 的位移，2121 ms @
  32k），`Object.getOwnPropertyDescriptors` 的余下成本是每键新建一个描述符对象再插进结果
  对象（描述符对象本身是小对象，不进索引）。两者都另议。
- **`scripts/execute-size.txt` 用 rustc 1.101.0 重录**（CI stable 与本机默认工具链都已是
  1.101.0）：`execute_instruction` 44181 → **44120**、`execute_bytecode` 10406 → **10314**、
  `execute_fused` 2766 → **2743**、`execute` 471 不变（三项各小 0.1–0.9%，是工具链漂移、
  不是增长）；重录后 `scripts/execute-size.py` 逐项 +0.00%。
- `test262` 相关 area 逐用例不变：`language/statements/for-in` 119/119、
  `built-ins/Object` 3413/3413、`built-ins/Proxy` 274/274、
  `language/expressions/object` 1186/1186。

## v1.1.1 — 2026-12-30

**1.1.1：test262 pin 换到 `3bdf15a6`，基线重录，并修掉新 pin 暴露的 29 条失败。**

**patch，不是 minor**：本版**没有公开 API 增量**（promised 仍 4197，C ABI 仍 223 个导出；
新增的 13 项都是 `#[doc(hidden)]` 的内部助手，internal 1230 → **1243**），C ABI 与已承诺
签名一项未动；改的是行为对齐规范与文档，按
[`docs/compatibility.md`](docs/compatibility.md)「行为修正不算破坏」处理，与 1.0.2 同性质。

**test262 pin 从 `380d42b7` 换到 `3bdf15a6`，整套基线重录。** 换 pin 本身没有引擎改动、
跳过判据一条没动：那部分的数字变化全部来自上游测试集。

- 默认构建 `test/built-ins` **18497/18506**（9 FAIL、5502 SKIP、24008 总）、`test/language`
  **23893/23895**（2 FAIL、92 SKIP、23987 总）；换 pin 前是 18406/18406 与 23740/23740，
  逐用例对旧基线 **+0 / −0**（0 回退，无文件删除；built-ins 多 112 条、language 多 155 条）。
- 11 条可运行失败全在 pin 带来的新文件里，参考实现 `oracle/quickjs-master/qjs` 同一条上
  同样失败：8 条 `RegExp/buffer-boundaries`（新提案 `regexp-buffer-boundaries`，runner
  还没有该 feature 标签故记 FAIL 而非 SKIP）、1 条
  `Array/prototype/sort/precise-length-1-no-access.js`、2 条
  `language/statements/continue/labeled-continue-label-set{,-nested}.js`（新规范 label set）。
- 不进基线的那几块同次重测：默认 `test/staging` **1348/1384**（parity gap 0，逐用例与旧 pin
  相同）；`QJS_EXPERIMENTAL=1` 下 `test/built-ins` **23108/23142**（34 FAIL、866 skip，其中
  `built-ins/Temporal` 4603/4628）、`test/staging` **1350/1387**、`test/intl402`
  **3402/3425**（23 FAIL、11 skip；`intl402/Temporal` 2063/2071）。
- 重录：`docs/test262-baseline.txt.gz` / `docs/test262-language-baseline.txt.gz` 首行
  `# test262 3bdf15a6e2`，用 `mtime=0` 的 gzip 重压；`docs/test262-status.md`（新增 §4.73、
  §2 / §2.1 / 跳过表按新 checkout 重写）、`docs/capability-report.md` 与五个 crate README
  重新生成（百分比从一位小数改成两位，否则 18497/18506 会被印成 100.0%）、
  `scripts/gen-capability-report.py` 与 `scripts/verify-claims.py` 随之按两位小数校验。
  README、`docs/compatibility.md`、`docs/p5-plan.md`、`docs/s4-test262-repin-trial.md`、
  `docs/requirements.md` 与 `handoff.md` 的数字一并更新。
- 随后修掉 pin 带来的 **15 条 `intl402` 失败**：`Intl.NumberFormat` /
  `Intl.DateTimeFormat` 的 `get format` 把绑定函数缓存在实例里（`[[BoundFormat]]`）；
  `Temporal` 的 IXDTF 字符串路径拒绝 `[u-ca=islamic]` 标注；`ZonedDateTime.prototype.equals`
  对 `EST5EDT`/`CST6CDT`/`MST7MDT`/`PST8PDT` 四个 split legacy zone 按名字比较；
  `Intl.PluralRules` 与 `Intl.NumberFormat` 接受 BigInt 与字符串的**精确十进制**
  `ToIntlMathematicalValue`（含 `2^1024` 中点溢出）。`intl402` **3416/3425**（`intl402/Temporal`
  **2071/2071**），余 9 条是 ICU4X 缺的 CLDR 数据；默认两个主套件与 `built-ins/Temporal`
  不受影响。promised 仍 4197，internal 1230 → **1243**（13 个 `#[doc(hidden)]` 跨 crate 助手）。
  记录见 [`docs/test262-status.md`](docs/test262-status.md) §4.74。
- 又修掉 pin 带来的 **14 条 `built-ins/Temporal` 失败**（`built-ins/Temporal` 4603/4628 →
  **4617/4628**；实验模式 `built-ins` 23108/23142 → **23122/23142**）：`PlainTime` 的
  「与 MonthDay/YearMonth 歧义」判定按日期文法复核（`"1200"`/`"120000"`/`"2020-0101"` 是
  合法时刻而非歧义串，9 条）；`Duration.from` 拒绝超 `i64::MAX` 的分量（`2^64−1` 曾绕成
  `-1` 天）与重复/乱序设计符（`P1M2M`，2 条）；`from`/`withPlainTime` 属性袋缺必需字段先抛
  `TypeError` 再谈范围（3 条）。余 **11** 条是字符串里非法 IANA 标注 `[Bad/IANA/00]` 未拒，
  参考实现同一条上同样失败，不动。记录见 §4.75。
- 逐条分类与完整记录见 [`docs/test262-status.md`](docs/test262-status.md) §4.73 / §4.74 / §4.75。
- `./scripts/check.sh` exit 0；`verify-claims` 47/47；`api-surface.py --check` 4197 promised +
  1243 internal；`check-versions` workspace 1.1.1 且 8 个内部依赖一致。
- 发布：发布提交 `bf70c2d`，annotated tag `v1.1.1`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.1)；
  七个 crate 的 `1.1.1` 均未 yank，干净安装冒烟与 metadata 来源校验通过，验证记录见
  [`handoff.md`](handoff.md) §0 与 §2。
- 发布后更正（2026-12-30，不重发 crate）：推送 v1.1.1 后 CI 七个 job 红，根因是 CI 的
  clippy 跟着 `dtolnay/rust-toolchain@stable` 解析到 1.101.0、`clippy::items-after-test-module`
  在 `-D warnings` 下命中 `crates/quickjs-host/src/fds.rs` 与
  `crates/quickjs-intl/src/temporal/duration.rs` 的 mid-file 测试模块（本地 MSRV 1.100.1 的
  `check.sh` exit 0）。`main` 上提交 `a8eaf23` 只把两个文件的 `#[cfg(test)] mod …` 移到文件
  末尾，无行为/API 改动；已在 crates.io 的 1.1.1 包内容与行为不变，故不另发 1.1.2。
  验证：`RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` exit 0、四个 clippy 组合 exit 0。
  记录与教训见 [`handoff.md`](handoff.md) §6.3。

## v1.1.0 — 2026-12-29

**1.1.0：P5 收尾——`Gc::try_new`、大索引数组溢出存储、两个工程门禁与 7 条 test262 真失败修复。**

**minor**：这是 1.0 之后第一个带公开 API 增量的版本。1.0 的兼容承诺只禁止在没有 major 的
情况下删除、改名或收紧已承诺项；本版**只新增** `Gc::try_new` 与 `GcAllocError`（按
[`docs/api-proposal-gc-try-new.md`](docs/api-proposal-gc-try-new.md) 单独批准的提案），
已承诺的 4194 项签名、语义与 C ABI 的 223 个导出一项未动，所以按兼容规则取 minor。
test262 pin 仍是 `380d42b7`，两个主套件与 `staging`/`intl402` 的逐用例结果不变。

### 改了什么

- **S1.4 `Gc::try_new`**（按 [`docs/api-proposal-gc-try-new.md`](docs/api-proposal-gc-try-new.md)
  批准落地）：`js_gc::Gc::try_new(heap, value) -> Result<Gc<T>, GcAllocError>` 与
  `#[non_exhaustive] enum GcAllocError { BoxAllocation, HeapRegistry }`；`Heap::register` 改
  `try_register`（`try_reserve` 先于任何状态写入）；`Gc::new` 签名不变，委托后 abort。
  `quickjs-pure` 加隐藏 `#[doc(hidden)]` 的 `try_*` 构造点，引擎里的对象盒构造改走它们，
  失败为可 catch 的 `InternalError: out of memory`（`alloc_failure` 新增对象盒拒绝用例）。
  **promised API 4194 → 4197**（`Gc::try_new`、`GcAllocError` + 两个 variant），internal
  1180 → 1230（隐藏 `try_*`）；`docs/api-surface.txt` 重录，SHA-256
  `2ead051333b1e3d087488d379d393186c1159a2d163110de8153291b653a6476`。C1 的残余 abort 边界
  （total helper、`Drop for Gc`/`Heap::collect` 的 C11）仍写在 `docs/s1-allocation-inventory.md`。
- **S2 大索引数组**：`>= ARRAY_ELEMENT_LIMIT` 的数组索引改存
  `ObjectData.overflow: BTreeMap<u32, Property>`，按 `OVERFLOW_ENTRY_BYTES` 计入 heap 与 `-d`；
  新增 `crates/quickjs-pure/tests/overflow_array.rs`（10 个测试）。N=16000 高索引写入
  1816 ms → 23 ms；`--memory-limit 4M` 下 20 万次写入抛出可 catch 的
  `InternalError: out of memory`。
- **S3 门禁**：`scripts/check.sh` 的 clippy 段跑 `intl`/`temporal`/`intl,temporal` 三个
  附加组合（加默认共四个），CI 新增 `clippy-features` 矩阵 job；`scripts/execute-size.py` +
  `scripts/execute-size.txt` 把 release 二进制里 `Interp::{execute, execute_bytecode,
  execute_fused, execute_instruction}` 的符号字节数（rustc 1.100.1：471 / 10406 / 2766 /
  44181）做成 +2% 硬门禁，超限 exit 1 并打印旧值/新值/如何重录。
- **S4 真失败修复**：`String.prototype.substr` 的 `length` 改 `ToIntegerOrInfinity` 并夹取
  （修 `''.substr(0, {valueOf(){throw}})` 不转换与 `'abc'.substr(1, Infinity)` 的 panic）；
  `Reflect.set` 对不可扩展数组答 `false`（`set_property_with_key_receiver_aware` 改
  `JsResult<bool>`）；`Object|Map.groupBy` 的回调/`ToPropertyKey` 抛错走
  `IfAbruptCloseIterator`；`Iterator.prototype.drop` 不读被丢弃结果的 `value`。新增
  `crates/quickjs-pure/tests/s4_fixes.rs`（4 个测试）。
- 版本与内部依赖 pin 从 1.0.2 升到 1.1.0；五个 crate README 的安装示例同步。

### 验收

- 默认 `test/built-ins` **18406/18406**、`test/language` **23740/23740**，逐用例对
  `docs/test262-baseline.txt.gz` / `docs/test262-language-baseline.txt.gz` 差分 **+0/−0**
  （pin 未动，重新取 `380d42b7` 的 tarball 跑出同一结果）。
- 隔离 checkout `3bdf15a6`（不换 pin）：`built-ins` 18490/18506 → **18497/18506**（9 FAIL
  全是“两边都失败”）、`language` 23893/23895（2 FAIL 仍为两边都失败），逐用例只有那 7 条
  `FAIL → PASS`。
- `./scripts/check.sh` exit 0（含新 `execute-size.py` 门禁）；`verify-claims` 47/47；
  `api-surface.py --check` 4197 promised + 1230 internal。
- 发布：发布提交 `907effd`，annotated tag `v1.1.0`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.0)；
  七个 crate 的 `1.1.0` 均未 yank，干净安装冒烟与 metadata 来源校验通过，验证记录见
  [`handoff.md`](handoff.md) §0 与 §2。

## v1.0.2 — 2026-12-25

**1.0.2：P5 S1.3 的分配失败边界 patch。** 把脚本长度/元素个数/参数个数可放大的系统性
分配从“分配器失败直接 abort 宿主”改为“脚本可 catch 的 `InternalError: out of memory`”。
S1.1–S1.2 的清单、测试注入器与 S1.3 C2–C10 的逐类修复都在本版发布包内；公开 API（4194
promised 不变）、C ABI（223 个导出不变）、test262 数字不变。**patch**。

### 为什么

1.0 的公开承诺里没有“所有分配都变成 JS 异常”，但 1.0 之后用户授权了 P5 S1：先把 JS
可达的分配点列成清单（`docs/s1-allocation-inventory.md`），再用测试专用注入器证明每条
失败路径真的能变成可 catch 的 `InternalError`（`crates/quickjs-pure/tests/alloc_failure.rs`），
按类把脚本能一次放大的分配改成可失败。C1 `Gc::new`（对象图）与 C11/C12（GC 内部临时量、
未逐点审计的 raw 分配）**仍是明确的保留 abort 边界**；本文不写“绝对不会 OOM”。

### 改了什么

- **S1.1 清单 + S1.2 注入器**：`docs/s1-allocation-inventory.md` 按 C1–C12 记录每个分配的
  脚本可控性、失败行为与 heap 记账；`alloc_failure` 用测试二进制私有的分配器在子进程里
  注入失败（生产库不链接、无运行期开关、无新 `unsafe`）。
- **S1.3 C2–C10 按类修复**（各提交已在 `main`，细节见 `docs/s1-allocation-inventory.md`）：
  C2 稠密数组元素、C3 对象属性表、C4 `Map`/`Set` entries、C5 字符串载荷与字符串 builtin、
  C6 词法/解析（`ParseFail`/`PResult`）、C7 编译（`quickjs-compile/src/alloc.rs`）、
  C8 RegExp 模式编译与 captures、C9 `Array`/`Iterator`/`TypedArray` 批量临时数组、
  C10 调用帧/操作数栈/参数表/`...rest`。
- 公开入口的签名与历史 abort 兼容行为保持不变；新增的 fallible 入口都是内部路径或
  `#[doc(hidden)]`，所以 promised API 仍是 **4194**，内部项从 1125 增至 **1180**。
  `docs/api-surface.txt` 未改，没有放宽任何 skip 判据或分母。
- 版本与内部依赖 pin 从 1.0.1 升到 1.0.2；五个 crate README 的安装示例同步。

### 验收

- S1 整批验收（2026-12-25）：默认 `test/built-ins` **18406/18406**、`test/language`
  **23740/23740**，逐用例对 `docs/test262-baseline.txt.gz` /
  `docs/test262-language-baseline.txt.gz` 差分 **+0/−0**；`test/staging`
  **1348/1384**（parity gap 0，38 ours ahead、36 both-fail 不变）；feature 全开 +
  `--experimental` 时 `built-ins` **23040/23040**、`staging` **1350/1387**（37 fail：
  36 wrong + 1 hang）、`intl402` **3386/3394**（8 条已知 CLDR 数据缺口），均无新增差异。
- bench：① 14/14 至少 0.10×（最慢 `call:recursion` 0.14×，最快
  `dispatch:empty-loop` 0.81×）；③ 仍 **exit 4**，`array:push` 0.16× / 记录 0.20、
  `call:recursion` 0.14× / 记录 0.20 两条低于记录值，按豁免规则仅作诊断，不写成通过。
- `./scripts/check.sh` exit 0；`verify-claims` 47/47、`api-surface` 4194 promised +
  1180 internal；`alloc_failure` 共 26 个测试通过。
- 1.0.2 的 tag、GitHub release、七个 crate 的 1.0.2 tarball 与干净安装验证由发布流程执行，
  结果记录在 `handoff.md`。

## v1.0.1 — 2026-12-23

**1.0.1：文档修正 patch。** 1.0 的公开 API、C ABI、引擎语义与 test262 数字均不变；本版
只把 1.0.0 之后在 `main` 上的文档更正装进发布包，修正 crate README 的 1.0 状态表述，
以及 1.0.0 验收记录中被写错的 bench 表述。**patch**。

### 为什么

1.0.0 的发布包（以及 crates.io 上 1.0.0 页面）里，四个 crate README 的 Status 仍写着
“Pre-1.0”，而 API 已在 2026-12-23 冻结；同一批发布文档还把 bench ① 写成
“14/14 至少 0.15×”，最终验收的最慢项实际是 0.14×。已发布的 tag 与 crate 版本不可修改，
所以用 1.0.1 携带 `main` 上的更正。失败记录（③ exit 4）与既有豁免不变，不写成“无回退”。

### 改了什么

- 版本与内部依赖 pin 从 1.0.0 升到 1.0.1；五个 crate README 的安装示例同步。
- crate README 的 1.0 状态与非包内文档整理为 2026-12-23 的冻结事实；1.0.1 包内 README
  不再把“Pre-1.0”写成当前状态。
- 1.0.0 的 CHANGELOG/README 中 bench ① 改为 14/14 至少 0.10×、最慢
  `property:polymorphic` 0.14×；③ 的 exit 4 与两条低于记录值的失败保留。**没有引擎源码、
  公开 API、C ABI 或 test262 skip 改动。**

### 验收

- `./scripts/check.sh` exit 0；`verify-claims` 47/47、`api-surface` 4194 promised +
  1125 internal、`check-versions` workspace 1.0.1 且内部 pin 一致。
- 1.0.1 发布包内 `crates/quickjs-pure/README.md` 的 Status 为
  `**1.0 API frozen 2026-12-23.**`，不再是 `**Pre-1.0.**`；七个 crate 的 1.0.1 tarball、
  tag、GitHub release 与干净安装验证由发布流程执行，结果记录在 `handoff.md`。

## v1.0.0 — 2026-12-23

**1.0.0：API 冻结后的第一个稳定版。** 公开承诺是
[`docs/api-surface.txt`](docs/api-surface.txt) 的 **4194 个 promised items**（另有 1125 个
内部项）：没有删除、改名或收紧任何一项，相对 1.0 候选也没有公开 API 变化；C ABI 的 223 个
`extern "C"` 导出不变。**major**。

1.0 的五项关闭条件在 2026-12-23 收口：API surface 已命名、测量、门禁并冻结；NFR-2 ③
**正式豁免为 1.0 门禁**（决定不等于通过，它仍未通过）；`Date.prototype.toTemporalInstant`
已实现；`decorators` 与 `tail-call-optimization` 明确不承诺；发布链由本版执行，tag、
GitHub release、七个 crate 与干净安装的验证已于 2026-12-23 完成，条件 5 当日关闭。

### 改了什么

- 新增 `Date.prototype.toTemporalInstant`：只在 `temporal` feature 编译并启用
  `--experimental` 时安装；非对象/非 Date 接收者抛 `TypeError`，无效 Date 抛 `RangeError`，
  按 `epochNanoseconds` 精确转换并返回 `Temporal.Instant`。helper 是 `pub(crate)`，不新增
  Rust 公开 API；8 个专用 test262 用例通过。
- API 冻结文档与门禁：`docs/api-surface.txt` 保持 **4194 promised / 1125 internal**，
  SHA-256 `b7028bf1091abe7ea5bd18208090774b736b20665dcc4171284a38bff2c5e2b4`。
- 版本与内部依赖 pin 升到 `1.0.0`，crate README 的安装示例同步；新增 P5 提案，S0 为
  1.0.0 发布门。除 `Date.prototype.toTemporalInstant` 外没有引擎语义改动，没有放宽任何
  skip 判据或分母。

### 验收

- `./scripts/check.sh` exit 0；`./scripts/api-surface.py --check` 为 4194 promised +
  1125 internal；`./scripts/verify-claims.py` 47 个 README 数字全对；`git diff --check`
  通过。
- test262 钉在 `380d42b73e`，逐用例结果保留：默认构建 `test/built-ins` **18406/18406**、
  `test/language` **23740/23740**、`test/staging` **1348/1384**；feature 全开 +
  `--experimental` 时 `test/built-ins` **23040/23040**、`test/staging` **1350/1387**
  （37 fail：36 wrong + 1 hang；100 skip）、`test/intl402` **3386/3394**（8 条已知
  ICU4X 2.4 CLDR 数据缺口），两种口径的 staging parity gap 都是 0。
- `BENCH_REPEAT=3 ./scripts/bench.sh --assert` 的 ① 通过：14/14 至少 0.10×；最慢
  `property:polymorphic` **0.14×**（v0.29.18 记录的 0.15× 在本次运行未复现），
  `0.25×` 仍为 3/14。**③ 仍未通过（exit 4）**：本机最终候选上
  `dispatch:empty-loop` 0.76×（记录 0.92×）、`string:concat` 0.55×（记录 0.76×）低于
  记录值，NFR-2 ② 已放弃。③ 已豁免为 1.0 门禁、仅作诊断；失败记录保留，不写成“无回退”。
- 发布链：annotated tag `v1.0.0`、GitHub release、`quickjs-gc` / `quickjs-parse` /
  `quickjs-regexp` / `quickjs-compile` / `quickjs-intl` / `quickjs-pure` /
  `quickjs-capi` 七个 1.0.0 crate 与干净安装冒烟的验证记录见 `handoff.md`。
- 发布后更正（2026-12-23）：`v1.0.0` tag 与最初的 GitHub release notes 把 ① 写成
  “14/14 至少 0.15×”；最终验收日志的最慢项是 0.14×，该表述不实。tag 不移动；
  GitHub release notes 与本文已更正，失败记录保持。

## v0.29.19 — 2026-12-23

**P4 S2：11 条低于 0.25× 的用例完成可复现成本测量，判定 no-go，S3 未授权。** 每条用例给出
同机同次构建上的指令、周期、IPC、分配/释放、records、墙钟和 profile 自耗，并按共享成本桶
汇总。`dispatch:arith`、`property:polymorphic`、`array:indexed` 即使清空全部可归因的非
dispatch 桶，上界仍只有 0.181 / 0.238 / 0.211；其余单桶候选要清掉 57%–81% 的桶，且没有
可校准的共享机制。**没有引擎改动**，`0.25×` 仍为 3/14，14/14 ≥0.15 不变。**patch**。

### 为什么

P4 的固定清单要求先把 11 条低于 0.25× 的用例量化成共享成本桶，再决定是否进入 S3；
只有至少一个共享桶能解释多条用例的差额、且候选机制有可校准模型，才判 go。此前已经否决
换分派/取指形状、槽位池、帧缓存和 `unsafe` 操作数栈；S2 不能把这些路线改名重来。测量结果
显示剩余差额要么绝对到不了 0.25×（三条全清也不够），要么落在需要清掉大半桶、却没有
可定位机制的局部成本上，因此按判据判 no-go。

### 改了什么

- 新增可重放入口：`scripts/s2-cost.py`（每用例 `perf stat` + 进程基线 + 3 次中位数）、
  `scripts/s2-mcount.c`（LD_PRELOAD 统计 libc 分配/释放）、`scripts/s2-buckets.py`
  （自耗/行级 profile 的符号与行号启发式分桶），以及两份插桩补丁
  `scripts/s2-records.patch`、`scripts/s2-oracle-alloc.patch`。
- 新增测量数据 `docs/s2-cost.tsv`（11 条用例的表头 + 22 行记录：每条用例的 ours 与
  `n=0` 基线）和 `docs/s2-buckets.tsv`（11 条用例的 10 个桶）。
- 将 `docs/p4-plan.md` 的 S2 节补成最终记录：环境、n=0 基线、两种分配口径、records 的
  确定性计数、bench/cost 的 n 差异、profile 采样频率与行级/inclusive 限制、逐 case 墙钟
  与投影、桶定义、为什么 no-go、以及可重放的补丁与构建步骤；S3 标为未授权。
- 更新 `docs/requirements.md` 的 NFR-2 状态、`README.md`、`handoff.md` 与版本号/内部依赖
  pin 到 `0.29.19`。**没有引擎源码改动**，没有新增 `unsafe`。

### 验收

`./scripts/check.sh` exit 0；`verify-claims` 的 47 个公开数字全部与测量的值一致，
`gen-capability-report`、`gen-builtin-bytecode`、`api-surface`、`check-versions` 和提交
信息扫描也通过。`test262`（`380d42b73e`）：`built-ins` **18406/18406**、`language`
**23740/23740**、`intl402` **3386/3394**（8 条已知 CLDR 失败）、`staging`
**1348/1384**（1 条 hang、35 条 wrong answers）；四个套件的逐用例 outcome 与 v0.29.18
完全相同，`staging` 的 parity gap 仍为 **0**。S2 数据 `docs/s2-cost.tsv` 为表头 + 22 条
记录、`docs/s2-buckets.tsv` 为表头 + 11 行，两份补丁的 `patch --dry-run` 均通过。

本机 `BENCH_REPEAT=3 ./scripts/bench.sh --assert` 多次 **exit 4**；最后一次完整运行中
`dispatch:empty-loop` **0.75×**（记录 0.92×）、`call:recursion` **0.16×**（记录 0.20×）、
`string:concat` **0.60×**（记录 0.76×）低于各自的 15% 容差下限，其余 11 条通过；
14/14 仍 ≥0.15×，0.25× 仍为 3/14。将 v0.29.18 的 tag 用同样的 `cargo build --release`
在本机重建后，`dispatch:empty-loop` 同样是 **0.76×**，与本版一致；本版没有引擎源码改动。
这些记录基线在当前机器状态/链接布局下不可复现，本轮 **不声称 ③ 无回退**。

## v0.29.18 — 2026-12-23

**P4 S1：收掉 `global:write` 的 0.15× 差额，NFR-2 的 0.15× 阶段完成。** v0.29.17 的 14 个
基准用例里只剩 `global:write` 低于 0.15×（0.14×）；本批按 profile 改掉全局写路径上的
每次分配和重复查找，实测 **0.20×**，14/14 达到 0.15×。没有改语义，没有引入 `unsafe`，
没有重走已否决的槽位池/分派形状/帧缓存路线。`./scripts/check.sh` exit 0；两个主套件、
`test/staging` 逐用例 +0 / −0，`intl402` 无变化（[`docs/p4-plan.md`](docs/p4-plan.md)）。
**patch**。

### 为什么

NFR-2 ① 的 0.10× 地板已经 14/14 达标，但 ④ 的 0.15× 阶段还差 `global:write` 一条。
`perf record`（5,000,000 次迭代）把这条用例的成本指出来：`global_binding` 自耗 6.62%、
inclusive 10.88%，其下是每次写入都克隆一个 `String` 以及 malloc/free；`String::clone`
单独占 1.57% 自耗。读路径 `get_plain_global` 早已借用代码对象里固定不变的全局名，写路径
`put_global` 还在走 `global_binding`，两边不对称。

### 改了什么

- `put_global` 改为先克隆 `Gc` 代码对象、借用其中 `ClosureVar::name`，不再为每次全局写
  构造 `String`；词法标志只对真正命中 `realm.globals` 的名字查 `lexical_consts`。
- 在 `!lexical && scopes_are_plain()` 时先走纯净全局写缓存（与读路径
  `get_plain_global` 对齐）：没有 `with`、直接 `eval` 绑定、eval 作用域或可见 eval 局部
  变量时，原来那些检查不可能命中。缓存未命中仍回落到完整路径，因此语义不变。
- 没有改变分派形状、参数/槽位池或帧缓存；没有新增 `unsafe`。
- 更新 `docs/p4-plan.md` 的 S1 测量/改动/验收记录、`docs/requirements.md` 的 NFR-2 当前
  状态、README、handoff；版本号与内部依赖 pin 升到 `0.29.18`。

### 验收

`BENCH_REPEAT=3 ./scripts/bench.sh --assert`：`global:write` 428 → 330 ms、参考 66 ms，
**0.14× → 0.20×**；14/14 达到 0.15×（最慢 `property:polymorphic` 0.15×），③ 无回退。

```
built-ins:  +0 fixed / -0 regressed   (18406/18406)
language:   +0 fixed / -0 regressed   (23740/23740)
staging:    +0 fixed / -0 regressed   (1348/1384; parity gap 0, both fail 36)
intl402:    3386/3394, same 8 CLDR data-gap failures
```

## v0.29.17 — 2026-12-22

**P3 S3：执行期与资源压力 fuzz，P3 完成。** 默认 `cargo test` 新增确定性 `runtime_fuzz`
（30 个压力片段 + 96 个种子变异 case，内存、栈与 interrupt 预算）；修复递归生成器/async
的原生栈溢出、GC 深链的递归释放、ArrayBuffer/TypedArray 长度与记账、bjson 反序列化
OOM。新增可选 `scripts/fuzz-execute.py`，本轮 1,000 个 test262 变异 case 0 finding。
`./scripts/check.sh` exit 0；两个主套件、`test/staging` 与 `intl402` 逐用例 +0 / −0，
`test/staging` 对参考实现的 parity gap 仍为 0（[`docs/p3-plan.md`](docs/p3-plan.md)）。**patch**。

### 为什么

P3 前两批只闭合了 Rust 宿主回调、解析器和 C ABI 的 panic 边界；脚本仍可以靠深层 JS
递归、递归生成器/async、超长 ArrayBuffer 或内存压力把宿主带到 abort/SIGABRT，而没有
一个默认门禁测试持续施加这些压力。NFR-5 要求 `--stack-size` 防爆栈与资源失败可恢复，
NFR-10 要求仓库内有可在 `cargo test` 中运行的 fuzz 目标；只修 panic 边界不足以满足。

S3 因此把压力分成两层：默认门禁里跑秒级的确定性执行 smoke，另提供依赖 test262 语料、
逐例子进程执行的可选 fuzz。压力测试实际抓到并修掉了三条 abort 链：生成器/async 的
原生栈递归、GC 释放无限对象链时的递归、以及 ArrayBuffer 长度/记账绕过内存限制的路径。

### 改了什么

- 新增 `crates/quickjs-pure/tests/runtime_fuzz.rs`：30 个受控片段覆盖深层 JS 递归、
  递归生成器/`async`、超大数组/对象、字符串重复、ArrayBuffer/TypedArray 边界与
  `transfer`、OOM、死循环和普通脚本异常；固定种子再做 96 个字符变异 case。每个 case
  新建 Runtime，`set_memory_limit(4 MiB)`、`set_stack_size(64 KiB)`，并用
  `Interp::interrupt` 每 200 次轮询打断；`catch_unwind` 只用于发现宿主 panic，之后先
  GC 再执行 `1 + 1` 验证 context 仍可用。另有 4 条定向测试分别覆盖栈预算、内存压力、
  interrupt 不粘住下一条脚本、普通脚本异常不是宿主失败。
- 生成器/async 的原生层递归：`Interp` 构造时记录宿主栈基址，`step_generator` 在真正
  取帧前比较当前栈指针，超过 `stack_limit` 抛出可 catch 的
  `InternalError: stack overflow`。CLI 在 `ulimit -s 2048` 下跑递归生成器/async 不再
  abort。
- GC 深链释放：`Heap` 增加 `pending_releases` 队列，最后一个强引用不再沿 `drop` 递归
  释放，而由 `defer_release` 迭代排空；weak handle 的延迟释放语义保留。回归链
  100,001 个节点，drop 后 `live_count=0`、`allocated_bytes=0`。
- ArrayBuffer/TypedArray：纯 Rust 内建、`quickjs-host` 与 C API 的存储统一走
  `set_array_buffer_accounted`；长度和 `maxByteLength` 超过 `i32::MAX` 抛 `RangeError`，
  分配前做内存预检；`transfer` 先建新对象再 detach，失败保留源 buffer。bjson
  反序列化复制前 `reserve` 并使用 `try_reserve_exact`，OOM 转
  `InternalError: out of memory`；`JS_NewArrayBufferCopy` 等 C 分配入口失败后 context
  仍能继续求值。
- 新增 `scripts/fuzz-execute.py`（不进 `check.sh`）：从 test262 `language`/`built-ins`
  取小于 8 KiB 的源码做种子变异，逐例跑
  `qjs --memory-limit 16M --stack-size 64k`；脚本异常不算 finding，信号、abort、Rust
  panic 或宿主超时才记 finding，并把 `case.js`、`finding.txt`、`reproduce.sh` 保存到
  `target/fuzz-execute-findings/`。
- `crates/quickjs-capi/tests/bjson.rs` 增加大 buffer 反序列化的内存上限回归；
  `symbols.rs` 增加 C 分配入口长度/内存失败后可恢复的回归；
  `crates/quickjs-cli/tests/limits.rs` 增至 14 条，补 ArrayBuffer 与递归生成器/async
  的 CLI 限制测试。
- 更新 `docs/p3-plan.md` 的 S3 实现与明确未声称、`docs/requirements.md` 的 NFR-5/NFR-10
  进度、`docs/m15-plan.md` 风险表、README；版本号与内部依赖 pin 升到 `0.29.17`。

### 验收

`./scripts/check.sh` exit 0。

```
cargo test -p quickjs-pure --test runtime_fuzz            5 passed
cargo test -p quickjs-gc                                 26 passed
  cycles 12, deterministic 10, trace 4
cargo test -p quickjs-cli --test limits                  14 passed
cargo test -p quickjs-capi --test bjson                  10 passed
cargo test -p quickjs-capi --test symbols                31 passed
```

可选执行 fuzz（`scripts/fuzz-execute.py`）：

```
1,000 cases, seed 20260707, 8 jobs, 16M/64k   0 findings, exit 0
   50 cases, seed 1,        4 jobs, 16M/64k   0 findings, exit 0
```

保存路径用合成的超时引擎单独验证（`case.js`/`finding.txt`/`reproduce.sh` 均写出）；
本轮 1,000 个样本没有产生真实引擎 finding。CLI 没有 instruction-budget 选项，因此脚本
的超时是宿主观察；确定性的 `Interp::interrupt` 预算由 `runtime_fuzz` 覆盖。

`test262`（同一 checkout `380d42b73e`；`intl402` 用 `QJS_EXPERIMENTAL=1` 与
`--features intl,temporal`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1348/1384    (+0 / −0); 36 both-fail, parity gap 0
intl402          3386/3394   (+0 / −0)
```

与参考实现的对齐没有新增缺口：`test/staging` 的 parity gap 仍为 0，38 条我们通过而参考
失败、36 条两边都失败；本轮只增加资源压力回归，不改 JS 语义。

### 明确未声称

fuzz 是抽样，不证明任意脚本永不 abort。`catch_unwind` 不捕获 abort/SIGSEGV；栈溢出由
解析深度、JS 帧预算和原生栈预算在到达前拒绝。原生栈预算依赖宿主线程实际可用栈，默认
门禁在 Linux x64 测试线程上验证。超时 finding 只是宿主观察，需在确定性 interrupt 预算
下复现才能归为引擎问题。没有提高既有上限，也没有用 `#[ignore]` 隐藏压力测试。

## v0.29.16 — 2026-12-22

**P3 S2：C ABI 全部 223 个 `extern "C"` 导出加统一 `catch_unwind` 边界，按返回形状返回约定 fallback。** panic 不再越过 C ABI 栈帧；有 context 的入口记 pending `InternalError`，无 context 的入口返回 NULL / 安全失败值，默认 panic hook 仍输出诊断。`cargo test` 里可确定性触发各返回形状的注入 panic 并验证引擎随后仍可用；`./scripts/check.sh` exit 0，`test/built-ins`、`test/language`、`test/staging` 与 `intl402` 逐用例 +0 / −0。执行期与资源压力 fuzz 仍在 S3，**不是 NFR-5 全达标**（[`docs/p3-plan.md`](docs/p3-plan.md)）。**patch**。

### 为什么

C ABI 是嵌入宿主与引擎之间的 FFI 边界。Rust panic 一旦从 `extern "C"` 函数 unwind 出去就是未定义行为，C 调用方既接不到 `JS_EXCEPTION`，也拿不到一个可以继续调用的 runtime。S1 只闭合了 Rust 宿主 `HostFn` 和解析器的 panic 路径；`docs/m15-plan.md` 早先已把「每个 `extern "C"` 入口 `catch_unwind`」写进风险对策，但 C ABI 层此前仍是逐个函数裸奔。

### 改了什么

- 新增私有模块 `crates/quickjs-capi/src/ffi.rs`。`guard(context, fallback, body)` 以 `catch_unwind(AssertUnwindSafe(...))` 包住导出函数体，成功后原样返回，捕获 panic 时先报告再返回该调用约定的 fallback。223 个 `#[unsafe(no_mangle)]` 导出全部接入（17 个 safe、206 个 unsafe）；签名、符号名和 ABI 不变。
- `report_panic` 在 `ctx` 非空且没有 pending exception 时写入 `InternalError: native API call panicked`；已有 pending exception 不覆盖。报告逻辑自身再包一层 `catch_unwind`。默认 panic hook 不替换，panic 位置与栈照常诊断，边界不静默吞掉。`JS_FreeContext` 因对象可能已在销毁中而传空 context；`JS_ExecutePendingJob` 入口没有 `JsContext` 参数（`pctx` 是输出指针）同样传空。
- 按返回形状取 fallback：`JsValue` → `JS_EXCEPTION`；`c_int` → `-1`；`Bool` → `0`；指针 → NULL；`()` 无返回；`Atom`/`ClassId`/`usize`/`i64` → `0`。六个与通用值不同的约定单独处理：`JS_GetStripInfo`/`JS_IsRegisteredClass` → `0`、`JS_IsException`/`JS_HasException` → `1`、`JS_PromiseState` → `2`（REJECTED）、`JS_AtomicsPollWaiters` → `0`。
- 新增 16 条 `ffi.rs` 单元测试，用仅 `#[cfg(test)]` 的 thread-local 开关在下一次导出调用时注入 panic：逐类检查 fallback、pending `InternalError`、清除异常后同一 context 仍能 `JS_Eval`、已有 pending 异常不被覆盖，以及 `JS_GetStripInfo` 的前值保留。另有一条源码清单回归断言导出总数为 223 且每个函数体都以 `crate::ffi::guard(` 开头。
- 更新 `docs/p3-plan.md` 的 S2 实现、fallback 清单与明确未声称；`docs/m15-plan.md` 风险项、`docs/requirements.md` 的 NFR-5 进度同步到 S2 实际状态。版本号与 8 个内部依赖 pin 升到 `0.29.16`。

### 验收

`./scripts/check.sh` exit 0。

```
cargo test -p quickjs-capi --lib                                     30 passed
  ffi boundary tests (return shapes + pending preservation)           16 passed
```

注入 panic 时 stderr 的 `panicked at` 来自默认 panic hook，测试断言 fallback 与随后可继续调用引擎，测试本身通过。

`test262`（同一 checkout `380d42b73e`；`intl402` 用 `QJS_EXPERIMENTAL=1`）逐用例与 v0.29.15 完全相同：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1348/1384    (+0 / −0); 36 both-fail, parity gap 0
intl402          3386/3394   (+0 / −0)
```

### 明确未声称

`catch_unwind` 只捕获 unwind，不捕获 abort、SIGSEGV 或栈溢出；这些仍由 S3 的资源预算与执行期 fuzz 处理。panic 若发生在导出已经部分修改对象之后，barrier 不保证对象事务性一致，只保证不跨 C ABI unwind，并在有 context 时记录失败。NFR-5 的三个部分中，执行期 fuzz / OOM / `--stack-size` 对抗性压力尚未系统化，因此本版不宣称 NFR-5 全达标。

## v0.29.15 — 2026-12-22

**P3 S1：Rust 宿主回调的 panic 转成可 catch 的 `InternalError`；解析器加确定性 mutation smoke fuzz，并修掉 `[` 深嵌套绕过深度限制导致的栈溢出。** Rust 宿主 `HostFn` 的 panic 不再越过引擎边界；解析器对 10,000 层括号/一元/幂/赋值递归链统一返回语法错误；`./scripts/check.sh` exit 0。`test/built-ins`、`test/language`、`test/staging` 逐用例 +0 / −0，`intl402` 无变化。这是 P3 的第一批，**不是 NFR-5 全达标**：C ABI 的 `extern "C"` 边界在 S2，执行期 fuzz 在 S3（[`docs/p3-plan.md`](docs/p3-plan.md)）。**patch**。

### 为什么

解析器是外部脚本进入引擎的第一道边界，但 `parse_expression` 的深度记账挡不住所有递归路径：数组字面量经 `parse_assignment` 递归，`[` 嵌套可以一直往下走，释放态下 100,000 层会以 SIGABRT 结束进程。普通语法错误可以化为 `SyntaxError`，栈溢出却连 JavaScript 的 `try` 都接不住。宿主侧同理：Rust 宿主回调的 panic 之前会越过 `HostFn` 调用边界，脚本只能看到宿主崩溃，而不是一个可处理的错误。

NFR-5 把这两类 panic 边界列为验收项，NFR-10 要求仓库内有 fuzz 目标；`docs/m15-plan.md` 的风险表早就承诺 C ABI 每个 `extern "C"` 入口要 `catch_unwind`，但代码里此前没有统一实现。P3 因此先把**已经能闭合的 Rust 宿主与解析器边界**修好并留下会在默认门禁里跑的回归，C ABI 与执行期压力另列批次。

### 改了什么

- `NativeCall::Host` 的 `HostFn` 调用包进 `catch_unwind(AssertUnwindSafe(...))`，panic 转为 `InternalError: host function panicked`；恢复 `active_new_target`、弹出 `native_frames`、还原 `current_native` 的路径不变。只捕获宿主闭包，不捕获引擎内建的 `NativeCall::Native`，避免把引擎 bug 伪装成脚本可 catch 的错误。回归测试 `a_host_panic_is_a_catchable_internal_error` 同时覆盖普通调用与 constructor，并在 catch 之后继续使用同一 context。
- 解析器深度记账从 `parse_expression` 移到 `parse_assignment`；一元和二元运算只在真正递归解析操作数时记一层。这样括号嵌套仍按层数计，右结合的 `**`、深一元链、深赋值链也受同一 guard 约束。旧限制下 `[` 100,000 层在释放态触发栈溢出，修复后 `(`、`[`、`{` 均返回普通语法错误。
- 新增 `crates/quickjs-parse/tests/panic_fuzz.rs`：固定种子 xorshift64*，18 个语法角种子做字符级变异，对五个公开解析入口各跑 2,000 次（每次测试共 10,000 次解析），要求只返回接受或拒绝、绝不 unwind；同文件构造 10,000 层结构嵌套及一元/幂/赋值链。默认 `cargo test` 即可运行。
- 新增 `scripts/fuzz-compile.py`：用 test262 的真实 `language`/`built-ins` 源做可复现的字符变异，逐例跑 `qjs --dump-bytecode`，把崩溃信号、Rust panic 与超时记为 finding。它依赖 test262 checkout 和大量子进程，刻意不进 `check.sh`；默认门禁使用上面的进程内 smoke fuzz。
- 新增 `docs/p3-plan.md`，固定 S1–S3 的范围与完成判据；同步更新 `docs/requirements.md` 的 NFR-5/NFR-10 进度、README 的 P3 链接。版本号与发布 crate 的说明、内部依赖 pin 升到 `0.29.15`。

### 验收

`./scripts/check.sh` exit 0。

```
cargo test -p quickjs-pure --test host a_host_panic_is_a_catchable_internal_error  1 passed
cargo test -p quickjs-parse --test panic_fuzz                                     2 passed
scripts/fuzz-compile.py --cases 200 --jobs 2 --seed 1                             0 findings
```

回归测试中 stderr 的 `panicked at` 是 panic hook 打印的宿主栈，测试断言成功；引擎把它转成了 `InternalError`。

`test262`（同一 checkout `380d42b73e`；`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1348/1384    (+0 / −0); 36 both-fail, parity gap 0
intl402          3386/3394   (+0 / −0)
```

### 明确未声称

S1 只闭合了 Rust `HostFn` 与解析器这两条路径。NFR-5 的 C ABI `catch_unwind` 边界尚未实现，执行期 fuzz / OOM / `--stack-size` 的对抗性压力尚未系统化；这两项分别属于 S2、S3，不能因为本版发布就宣称 NFR-5 全达标。

## v0.29.14 — 2026-12-22

**P2 C7 完成：修掉 `test/staging` 最后 4 条 parity gap，`staging` 1344 → 1348/1384（+4 / −0），parity gap 4 → 0；P2 清零，C7 31/31。** 解构赋值里的 `super.x` 目标、Annex B 块级函数在参数与 `with` 环境里的绑定/复制、2^21 个空块的 `eval` 全部通过；`test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 无变化；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C7 的最后 4 条卡在两个根因上：一是编译器对 Annex B 块级函数「何时创建外层 `var`、往哪里复制、同名参数何时抑制复制」的判断不完整，`with` 与参数作用域里的查找因此看不到声明点应生成的绑定，解构里的 `super` 赋值目标也没有按 `put_super_value` 所需顺序准备引用；二是 2^21 个连续空块会让每个块都注册一次词法作用域、再在编译时逐个进入，块表线性查重把编译变成平方级，最终在 `eval` 里挂住。

### 改了什么

- Annex B：在 hoist 之前预扫描块的词法名，让后文的 `let`/`const` 也能抑制块函数的 Annex B `var`，并区分块自己的函数绑定；`hoist_target` 优先取当前块内的绑定，不再先命中同名参数而把参数覆盖、把块绑定留空；块函数声明处执行复制，`with` 环境保留声明点的外层绑定，参数同名时按 B.3.3.1 抑制外层 `var`。修掉 `block-scoped-functions-annex-b-parameter.js` 与 `block-scoped-functions-annex-b-with.js`。
- `super` 解构目标：解构赋值目标是 `super.x` 时用 `super_base()` 生成 receiver/prototype/key，并把源值提到引用之上后读取，传给 `put_super_value` 的五个值保持参考顺序。修掉 `order-super.js`。
- 空块与 AST 体量：`FnState` 增加 `block_keys: HashSet<u64>`，词法作用域注册从线性查重改为常数时间；编译器对空 `Block` 的 hoist/compile 直接返回；解析器从第 1025 个连续纯空块起丢弃（前 1024 个保留，避免改变小脚本的 AST 形状）；`StmtKind::For`/`ForIn`/`ForOf`/`Try` 的大字段改用 `Box`，降低每条语句的 AST 内存。修掉 `regress-610026.js`：2^21 个空块的 `eval` 在 512 MB / 10 s 的 test262 限制内完成。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.14`。

### 验收

`./scripts/check.sh` exit 0。

`test/staging`（完整复跑；`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/staging    1344 → 1348/1384  (+4 / −0); reference 1310/1383
                4 → 0 parity gaps, 38 ours ahead, 36 both fail
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
intl402          3386/3394    (+0 / −0)
```

C7 至此 31/31，P2 完成；剩余的 36 条 ours fail 全部是参考实现也失败的 both-fail。
直接复跑 `regress-610026.js`：1/1 PASS，5.67 s，峰值 RSS 65.7 MB。

## v0.29.13 — 2026-12-22

**P2 C7：修掉 `test/staging` 剩余 30 条 parity gap 中的 26 条语法/早期错误、函数/生成器/async/eval/词法环境用例；`staging` 1318 → 1344/1384（+26 / −0），parity gap 30 → 4。** C7 的 31 条累计修掉 27 条（C6 的 1 条 TypedArray 加本轮 26 条），余 4 条。`test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C7 是 `docs/p2-plan.md` 的第七批，也是 P2 的最后一批长尾：多数用例各自落在解析器接受/拒绝的边角、函数与动态构造器的名字和原型、生成器/async 的解析顺序、以及 `eval` 直接/间接判定与 `with` 作用域顺序上。旧实现把这些边界交给零散的编译期假设或运行期近似，结果不是错误地接受/拒绝源码，就是让 `eval` 看到了调用者不该看到的环境。26 条分属这些根因，本批逐簇修复。

### 改了什么

- 解析器语法与早期错误：`for await` 的畸形头部、`**` 左侧未加括号的一元表达式、私有名 `in` 的优先级、属性名简写必须来自标识符、setter 的 rest 参数、严格模式里程序级的八进制转义与指令序言、函数名推导对保留字的检查，以及函数体词法重声明沿用参考引擎对顶层简单/默认/rest 标识符参数的收集口径（解构内部绑定不参与）；`super?.x` 被拒绝，而 `super()?.x` 继续作为结果上的可选链。同步修掉 `test/language` 的 `super()?.a` 与 `#x in` 优先级回归。
- 函数、生成器与动态构造器：`%GeneratorFunction%`、`%AsyncFunction%`、`%AsyncGeneratorFunction%` 在解析源码之后才读取 `newTarget.prototype`，解析失败不再触发 getter；三个构造器继承 `Function`；`new Function` 风格入口按各自身的 `%…Function.prototype%` 取构造原型。`Function.prototype.bind` 的结果继承目标的 `[[GetPrototypeOf]]`，绑定自 Function 子类实例或原型已置 `null` 的函数时不再强制回到 `Function.prototype`。
- `eval` 与作用域：记住 realm 初始的 `%eval%`，只有运行期调用的确是它时才按直接 eval 处理；绑定包装后的 `eval` 因此是间接调用，`eval` 原生回调也不会继承调用者环境。`EvalSite` 记录完整起止位置，文本上位于其后的间接调用不会被误认为直接调用，链中间的 `eval(...).method()` 调用指令也保留在 site 范围内；eval 创建的函数带自己的源码文本供 `Function.prototype.toString` 使用。`with` 的查找顺序拆成「调用者正在执行的 with」在调用者绑定之前、「仅围住函数定义的 with」在调用者绑定之后，直接 eval 同时通过 `global-env-rec-with` 与闭包内的 `eval-02`。
- 可选链与引用：方法可选调用在压入参数前补齐短路守卫，`(a?.b)?.()` 不再调用占位 `undefined`，`(a?.b)()` 仍按规范抛出；复合赋值只在真正发生 NamedEvaluation 时写函数名，短路分支不再替左值命名。`for (var x = init in obj)` 的 Annex B 初始化器在迭代前执行一次。
- 函数对象边角：原生函数的 `caller` / `arguments` 走 `%ThrowTypeError%`，不再泄漏内部访问器。字节码格式因 `EvalSite` 扩展 **12 → 13**，随附的内建字节码已由生成器重建。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.13`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1318 → 1344/1384  (+26 / −0); reference 1310/1383
                30 → 4 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C7 仍剩 4 条，均未在本轮处理：`sm/destructuring/order-super.js`（解构里 `super` 形式尚未被编译器支持）、`sm/lexical-environment/block-scoped-functions-annex-b-parameter.js` 与 `sm/lexical-environment/block-scoped-functions-annex-b-with.js`（Annex B 块级函数绑定与复制）、`sm/regress/regress-610026.js`（2^21 层嵌套块的 eval 挂起）。C7 未完成，P2 不标记完成。

## v0.29.12 — 2026-12-22

**P2 C6：修掉 `test/staging` 的 13 条迭代器关闭、Iterator helpers、TypedArray 与显式资源管理 parity gap；同时修掉 C7 清单里同根的 `sm/extensions/TypedArray-set-object-funky-length-detaches.js`，`staging` 1304 → 1318/1384（+14 / −0），parity gap 44 → 30。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C6 是 `docs/p2-plan.md` 的第六批：迭代器在构造失败、`Iterator.from` 代理包装、helper 接收者品牌校验与 `IteratorClose` 错误覆盖上的顺序不对；TypedArray 的构造器身份、字符串来源、detached buffer 与 BigInt 错误类型各自跑到了规范步骤之前或之后；显式资源管理在类静态块里没有复用 `using` 的语句区，且 `await using` 会把同步 `Symbol.dispose` 的返回值也当成待等待的 promise。13 条分属这些根因。`sm/extensions/TypedArray-set-object-funky-length-detaches.js` 与 TypedArray `set` 的 detached 检查顺序同根，随本批一并修掉。

### 改了什么

- Iterator helper 的 `next` / `return` 在改动任何 helper 状态前先校验 `_kind` 内部槽，生成器等外来迭代器得到 `TypeError`，不再被误写成 helper。`Iterator.from` 先执行 `GetIteratorFlattenable`，再按 `IteratorHasPrototype` 从对象的原型开始走链，代理的 `[[GetPrototypeOf]]` 因此按规范可见且只走一次。Map 构造器只在处理条目或调用 `set` 抛出时关闭迭代器；`IteratorStep` 自身的错误不再触发关闭，`Array.from` 等其他关闭点在保留原异常时吞掉取 `return` 或调用它所抛的错误。
- TypedArray 构造器的元素类型改从内部槽读取，不再暴露 `_element` 属性；`from` 的字符串来源、`set` 在偏移量转换之后再做的 detached / 越界检查、BigInt 写入 detached buffer 的错误类型都与规范步骤对齐，`set` 的源对象长度 getter 途中 detach 目标也不影响后续循环。
- 类静态块改用语句区编译，`using` / `await using` 的释放机制在静态块内生效；`await using` 只有在方法来自 `Symbol.asyncDispose` 时才等待返回值，回退到同步 `Symbol.dispose` 时以资源为 `this` 调用并丢弃结果，即使它返回 promise 也不等待。`AsyncDisposableStack.disposeAsync()` 走同一路径。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.12`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1304 → 1318/1384  (+14 / −0); reference 1310/1383
                44 → 30 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C6 清单 13 条全部 PASS；C7 清单中的 `sm/extensions/TypedArray-set-object-funky-length-detaches.js` 也一并 PASS。下一个批次是 C7 剩余的 30 条。

## v0.29.11 — 2026-12-22

**P2 C5：修掉 `test/staging` 的 4 条 Set 集合方法 parity gap，`staging` 1300 → 1304/1384（+4 / −0），parity gap 48 → 44。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C5 是 `docs/p2-plan.md` 的第五批：4 条失败都在 `union` / `intersection` / `isSubsetOf` / `symmetricDifference` 的实时数据与可观察顺序。规范要求这些方法在迭代 receiver 或取得 other 的 `keys` 迭代器之后，每次用户回调之前重新观察集合内容；旧实现先把 receiver 的键复制成快照，或在复制 receiver 之后才取得 other 的 keys 迭代器。于是 `has`/`next` getter 删除、重加或清空元素时，结果看到了过时的快照：迭代器遗漏追加的键、重复保留已删除后重加的键，`union` / `symmetricDifference` 在 `next` getter 改完 receiver 后仍以修改前的副本起算。

### 改了什么

- 新增 `receiver_keys_until`：按实时 `[[SetData]]` 槽位逐项遍历，每次回调前重新读取集合内容；删除留下的 tombstone 被跳过，追加或删除后重加的键会按新槽位再次出现。`intersection` 的 receiver 分支和 `isSubsetOf` 都改用它，不再遍历旧快照。
- `intersection` 在 `has` 返回 true 后再次确认键仍在 receiver 中，并用 `contains_key` 去重，避免“删除后重加”的键在结果中出现两次；`isSubsetOf` 在 `has` 返回 false 时立即停止并返回 false。
- 拆开“取得 keys 迭代器”和“逐项走迭代器”：`set_record_keys_iter` 负责调用 `other.keys()` 并执行 `iterator_from_method`（包括可观察的 `next` 读取），`record_keys_iter_until` 负责后续遍历并支持提前停止后 `IteratorClose`。`union` / `symmetricDifference` 先取得迭代器，再复制 receiver 作为结果初值，与规范顺序一致。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.11`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1300 → 1304/1384  (+4 / −0); reference 1310/1383
                48 → 44 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C5 清单的 4 条为 `sm/Set/intersection.js`、`sm/Set/is-subset-of.js`、`sm/Set/symmetric-difference.js`、`sm/Set/union.js`。`sm/Set` 目录现在 7/7 runnable pass。下一个批次是 C6（迭代器关闭、Iterator helpers、TypedArray、显式资源管理）。

## v0.29.10 — 2026-12-21

**P2 C4：修掉 `test/staging` 的 8 条 RegExp 构造顺序、`lastIndex` 重编译、替换 trace 与 Unicode 转义 parity gap，`staging` 1292 → 1300/1384（+8 / −0），parity gap 56 → 48。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C4 是 `docs/p2-plan.md` 的第四批：8 条失败都在可观察的 RegExp 边界。构造器本应先快照模式与标志、再读取 `new.target.prototype`、最后才对 source/flags 做 `ToString`；旧实现一边读属性一边转换，且在已有内部槽的 RegExp 上错误地重新 Get `source`/`flags`。`exec`/`replace` 在读取 `lastIndex` 之后没有重新取内部 matcher，`replace` 的替换 trace 顺序和空匹配处理也与规范不一致。Unicode 一侧则把原始孤立代理项和 `\uD83D` 这类转义混为一谈：字面量源码经 `eval` 的 `&str` 边界后，原始低代理被改写成 `\uDC38`，于是与前面的转义高代理配成了一个合法的代理对。

### 改了什么

- `RegExp` 构造器先执行一次 `IsRegExp(pattern)`。pattern 已有 `[[RegExpMatcher]]` 时直接快照内部 source/flags，不再 Get 被覆盖的 `source`/`flags`；其他 `IsRegExp` 对象在 `RegExpAlloc` 之前只 Get 原始值，`ToString` 留到 `RegExpInitialize`。`RegExpAlloc` 因此会在 flags 的 `toString` 之前读取 `new.target.prototype`。修 `sm/RegExp/constructor-ordering.js`、`sm/RegExp/constructor-ordering-2.js`。
- `exec` 在读取并把 `lastIndex` 转成数字之后重新取对象的 RegExp 内部数据，观察 `valueOf` 中发生的重编译。修 `sm/RegExp/match-local-tolength-recompilation.js`。
- `Symbol.replace` 按规范顺序执行 `lastIndex` 读取、匹配和替换，空匹配按 `AdvanceStringIndex` 推进；命名捕获在替换前一次取好，不再在每次替换时重新读取。修 `sm/RegExp/replace-local-tolength-recompilation.js`、`sm/RegExp/replace-trace.js`。
- 正则 parser 接受 `\u{...}` 形式的代理项码点，并允许严格模式字符类里的 `-` 转义；`compile_text` 在 `u`/`v` 模式下把孤立代理项写成 braced escape，避免其与相邻转义意外配对。修 `sm/RegExp/unicode-braced.js`、`sm/RegExp/unicode-disallow-extended.js`。
- `eval` 的源文本转换新增正则字面量感知：先用一个等宽占位符跑 parser 取得 `u`/`v` 字面量的字节范围，范围外的孤立代理项仍写成 `\uXXXX`，范围内的写成 `\u{XXXX}`。这保留了“原始代理项不能配对、相邻两个转义可以配对”的区别。修 `sm/RegExp/unicode-class-raw.js`、`sm/RegExp/unicode-raw.js`。
- 为取得上述字面量范围，`quickjs-parse` 新增公开函数 `regex_literal_spans`；`docs/api-surface.txt` 同步到新的 API 快照。
- `RegExp` 构造器改用 `new_native_ctor` 注册，以保留 `new.target`。版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.10`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1292 → 1300/1384  (+8 / −0); reference 1310/1383
                56 → 48 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C4 清单的 8 条为 `sm/RegExp/constructor-ordering.js`、`match-local-tolength-recompilation.js`、`replace-local-tolength-recompilation.js`、`replace-trace.js`、`unicode-braced.js`、`unicode-disallow-extended.js`、`unicode-class-raw.js`、`unicode-raw.js`。`constructor-ordering-2.js` 是同一根因的追加用例，也一并修复；`sm/RegExp` 目录现在 87/87 runnable pass。下一个批次是 C5（Set，4 条）。

## v0.29.9 — 2026-12-21

**P2 C3：修掉 `test/staging` 的 6 条 BigInt、Date、String 数值/文本边界 parity gap，`staging` 1286 → 1292/1384（+6 / −0），parity gap 62 → 56。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C3 是 `docs/p2-plan.md` 的第三批，6 条失败分别卡在 BigInt 到 Number 的舍入、超大位宽的 `asIntN`/`asUintN`、BigInt 属性键、非 ISO 日期的带符号年份、替换模板的巨型展开，以及大小写映射的 Unicode 边界。它们共享的根因是「先按本地便利写法算，再补规范检查」：舍入按平台、分配先于长度校验、逐码点映射先于上下文规则。

### 改了什么

- `BigInt` 转 `f64` 改成完整的 round-to-nearest-even：取最高 53 位、guard/sticky 决定进位，处理进位到 `2^53` 的指数变化和溢出到 `Infinity`。修 `BigInt/Number-conversion-rounding.js`。
- `BigInt.asIntN` / `asUintN` 在宽度超过 `MAX_BITS` 时走无分配路径：已经能精确表示的值原样返回，其余抛可捕获的 `RangeError("BigInt is too large")`，不再让分配器 abort。修 `BigInt/large-bit-length.js`。
- 属性键起始集合加入 `TokenKind::BigInt`，并把 BigInt 字面量转为十进制属性名；`{ get 5n() {} }` / `{ set 6n(v) {} }` 可以解析和执行。修 `BigInt/property-name.js`。
- 非 ISO 日期解析只有在已经看见时间之后才把前导 `+`/`-` 当作时区偏移；`+001997-3-8 11:19:20` 的年份不再被当成偏移吞掉。修 `Date/non-iso.js`。
- 替换模板新增无分配的 `substitution_len` 预测量：`RegExp` 与 `String.prototype.replace/replaceAll` 在分配前按 `JS_STRING_LEN_MAX` 抛 `RangeError("invalid string length")`；`replace-math.js` 的 `2**36` 展开不再 abort。
- 大小写映射按整段合法 scalar 交给 Rust 的 `String::to_uppercase` / `to_lowercase`，保留 `Final_Sigma` 等上下文规则；孤立代理项原样输出，并对 Unicode 18 工具链与测试目标 Unicode 17 之间的 8 个码点保持 identity。修 `String/string-upper-lower-mapping.js`，且不破坏 `Final_Sigma_U180E.js`、`special_casing_conditional.js`。
- 编译器的 atom 去重从线性扫描改为 `HashMap` 索引；该测试创建 65,536 条映射时的初始化从约 27 秒降到 0.28 秒，编译阶段不再随 atom 数量平方增长。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.9`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1286 → 1292/1384  (+6 / −0); reference 1310/1383
                62 → 56 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C3 的 6 条为 `sm/BigInt/Number-conversion-rounding.js`、`sm/BigInt/large-bit-length.js`、`sm/BigInt/property-name.js`、`sm/Date/non-iso.js`、`sm/String/replace-math.js`、`sm/String/string-upper-lower-mapping.js`。下一个批次是 C4（RegExp，8 条）。

## v0.29.8 — 2026-12-21

**P2 C2：修掉 `test/staging` 的 7 条 Object/Proxy/Reflect 属性不变式与 receiver parity gap，`staging` 1279 → 1286/1384（+7 / −0），parity gap 69 → 62。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394 逐用例 +0 / −0；`./scripts/check.sh` exit 0。**patch**。

### 为什么

C2 是 `docs/p2-plan.md` 固定的第二批：7 条失败都落在对象内部方法、Proxy trap 的撤销与不变式、Reflect 的 array-like 参数表，以及非严格不可解析赋值的 receiver 语义上。它们不是新的语言特性，而是旧实现绕开了规范中可观察的内部步骤。

### 改了什么

- 非严格代码向不可解析引用赋值时，改为对全局对象执行带 `Throw=false` 的 `Set`，不再直接定义自有数据属性；原型 setter 和全局 proxy 因此能观察到这次写入。修 `sm/Proxy/global-receiver.js`、`sm/object/proto-property-change-writability-set.js`。
- `Object.prototype.propertyIsEnumerable` 按规范先做 `ToPropertyKey(V)`，再做 `ToObject(this)`。修 `sm/object/propertyIsEnumerable.js`。
- Proxy 没有 `defineProperty` trap 时，对 trap 查找前捕获的 target 直接执行 `[[DefineOwnProperty]]`，不重新读取代理槽；代理在 side effect 中被撤销也不再误抛。修 `sm/Proxy/revoke-as-side-effect.js`。
- 新增 `Interp::get_function_realm`：解包 proxy（已撤销则抛 `TypeError`）与 bound function；`GetPrototypeFromConstructor` 的原型回退和 Promise 构造函数的原型回退都经过它。修 `sm/Proxy/revoked-get-function-realm-typeerror.js`。
- `Reflect.apply` / `Reflect.construct` 的 array-like 长度改用可观察的 `ToNumber`；`argumentsList` 为原始值时抛 `TypeError`。修 `sm/Reflect/argumentsList.js`。
- 补全 Proxy 在 target 属性不可配置时的不变式检查：`getOwnPropertyDescriptor` 检查 `enumerable`，`defineProperty` 检查枚举性、data/accessor 类型以及 getter/setter 同一性。修 `sm/regress/regress-1383630.js`。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.8`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1279 → 1286/1384  (+7 / −0); reference 1310/1383
                69 → 62 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C2 的 7 条为 `sm/Proxy/global-receiver.js`、`sm/Proxy/revoke-as-side-effect.js`、
`sm/Proxy/revoked-get-function-realm-typeerror.js`、`sm/Reflect/argumentsList.js`、
`sm/object/propertyIsEnumerable.js`、`sm/object/proto-property-change-writability-set.js`、
`sm/regress/regress-1383630.js`。下一个批次是 C3（BigInt/Date/String，6 条）。

## v0.29.7 — 2026-12-21

**P2 C1：把 `test/staging` 的 9 条内建转换、数值格式与描述符 parity gap 修掉，`staging` 1270 → 1279/1384（+9 / −0），parity gap 78 → 69；并首次把 P2 的 C1–C7 定义与 78 条归属写进 [`docs/p2-plan.md`](docs/p2-plan.md)。** `test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 +0 / −0，`intl402` 3386/3394；`./scripts/check.sh` exit 0。**patch**。

### 为什么

`handoff.md` 与 `docs/m17-plan.md` 从 v0.29.4 起引用「P2 的 C1–C7 批次」，但仓库里没有定义；本轮按 78 条 parity gap 的实际失败签名聚类，固定为 C1–C7（9/7/6/8/4/13/31），并先做根因全在转换与描述符上的 C1。9 条各自都是旧代码没走规范要求的转换或属性描述符，不是一条共同缺陷。

### 改了什么

- 新增 `docs/p2-plan.md`：P2 的范围、完成判据、7 批主题与 **78 条 gap 的逐条归属**、C1 的根因与复跑证据；`docs/m17-plan.md` 指向它。
- `parseInt` / `parseFloat`：`ToString` 改为严格形式（Symbol 抛 `TypeError`），空白改用 ECMAScript `StrWhiteSpace`（含 U+FEFF、不含 NEL）。修 `sm/Number/parseInt-01.js` 与 `sm/global/parseInt-01.js`。
- `Number.prototype.toExponential`：省略 digits 且值为零时输出 `0e+0`，不再泄漏 `-0` 的符号。修 `sm/Number/toExponential-values.js`。
- `Symbol.for`：缺省键走 `ToString(undefined)`（`"undefined"`），不是空串。修 `sm/Symbol/for.js`。
- `Array.prototype.join`：分隔符与元素用严格 `ToString`，Symbol 抛 `TypeError`。覆盖 `sm/Symbol/conversions.js` 的数组转换路径。
- `Promise.prototype.constructor`：改为 writable、不可枚举。修 `sm/Promise/methods-non-enumerable.js`。
- `JSON.stringify`：按规范 `SerializeJSONProperty`，只有 Number/String 包装对象走 `ToNumber`/`ToString`，Boolean/BigInt 读内部槽；删除对包装器 `valueOf` 改写后的旧容错路径。修 `sm/JSON/stringify-boxed-primitives.js`。
- `ToPrimitive`：删除 `hint == default` 对 Date 的特判；默认 hint 交给 `Date.prototype[@@toPrimitive]`，删掉该方法后按普通 `valueOf`/`toString`。修 `sm/object/toPrimitive.js`。
- `Math.atanh`：`|x| >= 0.5` 用 `0.5*ln((1+x)/(1-x))`，避开 `f64::atanh` 在边界附近数百 ULP 的误差。修 `sm/Math/atanh-approx.js`。
- 版本号与 7 个发布 crate 的说明、内部依赖 pin 升到 `0.29.7`。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406  (+0 / −0)
test/language   23740/23740  (+0 / −0)
test/staging    1279/1384    (+9 / −0); reference 1310/1383
                69 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

C1 的 9 条为 `sm/JSON/stringify-boxed-primitives.js`、`sm/Math/atanh-approx.js`、
`sm/Number/parseInt-01.js`、`sm/Number/toExponential-values.js`、
`sm/Promise/methods-non-enumerable.js`、`sm/Symbol/conversions.js`、`sm/Symbol/for.js`、
`sm/global/parseInt-01.js`、`sm/object/toPrimitive.js`。下一个批次是 C2
（Object/Proxy/Reflect 描述符与 receiver，7 条）。

## v0.29.6 — 2026-12-21

**P1 M17 平帧落地：帧的参数、局部槽和操作数栈迁到一条共享值栈，`Frame` 224 → 160 字节，普通调用不再分配三个 `Vec`；`call:recursion` 0.11× → 0.20×；NFR-2 ② 离散度按要求放弃，④ 仍差 `global:write` 一条。**
`test/built-ins` 18406/18406、`test/language` 23740/23740 逐用例 −0；`test/staging` 1270/1384（78 条 parity gap 不变）；`intl402` 3386/3394、逐用例 −0。`BENCH_REPEAT=3 ./scripts/bench.sh --assert`：① 14/14 达标、③ 无回归；② 已放弃（最慢 `global:write` 0.14×、最快 `dispatch:empty-loop` 0.92× 仍作诊断）；④ 只差 `global:write` 一条（0.14 < 0.15）。`./scripts/check.sh` exit 0。**patch**。

### 为什么

`docs/m17-plan.md`（v0.29.5）把有证据的唯一性能候选收窄到平帧：每次调用不再为参数、局部槽和操作数栈各分配并释放一个 `Vec`，帧只存共享值栈上的偏移。模型预测每次调用 −46.4 ns、`call:recursion` 0.17–0.22×；本轮把它实现并测量，目标是 ④ 的 0.15× 阶段，而不是 ②。

### 改了什么

- `Interp` 增加共享的 `Interp::values`；`Frame` 用 `values_base`/`operand_base` 描述参数、局部槽、操作数栈三段连续区间，普通调用/返回改为追加与截断，不再分配三个 `Vec`；帧缩到 **160 字节**。
- 调用快路保留 dead slot（`discard_below`），参数不搬；sloppy `this` 改为 lazy，仅真正读取 `this` 时替换并写回。
- 生成器/async 的挂起帧改用 `DetachedFrame { frame, slots }`，挂起时把槽位从共享栈 `split_off`，恢复时压回并重建偏移；GC trace 覆盖挂起槽位。
- `Callable::Bytecode` 从 `{ code, env }` 两个 `Gc` 改成单个 `Gc<BytecodeFunction>`；帧、函数对象与 trace 都只持有一个根。
- 新增 `Fused::LtArgImmJump`（`get_arg x; push k; lt; if_false target`），只融合未捕获的、编号 < 0x10000 的参数槽；整数走快路，字符串/`NaN`/对象/抛异常的 `valueOf` 与慢路一致。
- 回收池只保留“实参多于声明参数”的 overflow 拷贝，旧参数/局部槽/操作数栈缓冲池删除；同步清理 `Frame`、`take_values`、`unwind_to` 等过时注释，并修正 `pc`/`at` 的字段说明。
- 新增 `a_fused_argument_base_case_respects_the_comparison`，覆盖整数、字符串、`NaN`、`undefined`、`null`、对象 `valueOf`、抛异常与捕获参数不融合。
- 按 2026-12-21 的决定放弃 NFR-2 ②（离散度）：`scripts/bench.sh` 不再把它当验收判据，只把最慢/最快比值作为诊断打印；需求、M12/M17 计划与 README 同步。

### 验收

`./scripts/check.sh` exit 0。

`test262`（`intl402` 用 `QJS_EXPERIMENTAL=1`）：

```
test/built-ins  18406/18406
test/language   23740/23740
test/staging    1270/1384 (ours); 1310/1383 (reference); 78 parity gaps, 38 ours ahead, 36 both fail
intl402          3386/3394    (+0 / −0)
```

`BENCH_REPEAT=3 ./scripts/bench.sh`（release 树，ms）：

```
case                    iters   ours(ms) ref(ms) ratio
dispatch:empty-loop  20000000     182     169   0.92
dispatch:arith        5000000     800     130   0.16
property:monomorphic  5000000     415      81   0.19
property:polymorphic  5000000     730     113   0.15
property:method-call  2000000     444      72   0.16
global:read           5000000     285      63   0.22
global:write          5000000     432      62   0.14
array:indexed         5000000     414      69   0.16
array:push            2000000     335      64   0.19
array:map              200000     670     121   0.18
call:recursion            108     350      73   0.20
call:loop             2000000     230      51   0.22
string:concat         1200000     108      83   0.76
object:allocate       1000000     302     106   0.35
```

① 每用例 ≥0.10× 14/14 达标；② 已放弃（最慢 0.14、最快 0.92 仅作诊断）；③ 无回退；④ `call:recursion` 0.20× 与 `property:method-call` 0.16× 已过 0.15×，`global:write` 0.14× 未过。

## v0.29.5 — 2026-12-21

**P1 计划：新增 `docs/m17-plan.md`，把平帧（flat frame）的布局、不变量、生成器挂起帧方案和实施顺序固定下来；并记录两个已否定的局部优化实验。**
本轮只落计划文档，引擎未动：`test/staging` 1270/1384、`built-ins` 18406/18406、`language` 23740/23740、`intl402` 3386/3394、上游差分 91/97 沿用 v0.29.2 实测。`scripts/check.sh` exit 0。**patch**。

### 为什么

2026-12-21 调整 NFR-2 ① 地板后，剩下的性能目标是 ② 离散度与 ④ 的 0.15× 阶段；`docs/spikes/README.md` 已把唯一有证据的候选收窄到平帧（模型 −46.4 ns/call，投影 `call:recursion` 0.17–0.22×）。在动 18k 行解释器之前，需要把共享值栈、帧区间、GC trace、异常展开、生成器挂起帧和热路径迁移写成可执行的步骤。

同一天还做了两个局部实验并回退：

- `RECYCLE_SLOTS` 8 → 64：`call:recursion` 548 → 547 ms，无收益；
- `pop_n` 的 args 也进缓冲池：566–569 ms，比基线慢。

### 改了什么

- `docs/m17-plan.md`：目标状态、七条不变量、`DetachedFrame` 挂起/恢复方案、
  M17.1/M17.2/M17.3 实施顺序与验收口径；明确平帧够 ④ 不够 ②。
- `handoff.md`：§3.3 与 §10 指向 M17 计划。

### 验收

`./scripts/check.sh` exit 0；引擎未动，全部 test262 数字沿用 v0.29.2 实测。

## v0.29.4 — 2026-12-21

**P0：新增 `scripts/staging-parity.py`，把 `test/staging` 的失败按参考实现分成「参考通过、我们失败」「我们领先」「两边都失败」三类。**
当前分类：**78 条 parity gap、38 条我们领先、36 条两边都失败**（另外 1 条运行集差异）；并固定发布树 `BENCH_REPEAT=3` 的采样口径。引擎未动，`test/staging` 1270/1384、`built-ins` 18406/18406、`language` 23740/23740、`intl402` 3386/3394、上游差分 91/97 沿用 v0.29.2 实测。`scripts/check.sh` exit 0。**patch**。

### 为什么

staging 的 114 条失败不能直接按目录或总数排优先级：其中只有 78 条是参考实现能通过而我们
失败的真正 parity gap；38 条是我们比参考实现更完整；36 条两边都失败（多数是比钉住的
QuickJS 参考实现更新的测试或参考自身差异）。这个分类每次手工跑两遍 `test/staging` 再做
集合差分，容易忘、也容易把 both fail 当成回归。

### 改了什么

- `scripts/staging-parity.py`：对同一套 `test/staging` 分别跑我们的
  `target/release/qjs` 和 `oracle/quickjs-master/qjs`，把两份 outcomes 写到
  `target/staging-parity/`，按 parity gap / ours ahead / both fail 分类并打印 gap 清单。
- `handoff.md`：§3.3 写明清零顺序（先 78 条 parity gap；both fail 不优先）；§8 增加
  `staging-parity.py` 与 `BENCH_REPEAT=3` 的发布树采样命令；§10 记 P0 已完成。
- 版本号升到 0.29.4（workspace、内部依赖 pin 与发布 crate README）。

### 验收

`./scripts/staging-parity.py --list 5` 输出：

```
ours       1270/1384 runnable pass (91.8%), 114 fail, 103 skip
reference  1310/1383 runnable pass (94.7%), 73 fail, 104 skip

parity gaps (reference PASS, ours not PASS): 78
ours ahead (ours PASS, reference not PASS):  38
both fail:                                   36
```

`./scripts/check.sh` exit 0。引擎未动，test262 各套件与上游差分沿用 v0.29.2 实测。

## v0.29.3 — 2026-12-21

**NFR-2 ① 的验收地板按要求从 0.15× 调到 0.10×；v0.29.2 在 Linux（指纹 D）上的基准重测结果补进文档：14/14 达标，② 离散度仍失败。**
`./scripts/bench.sh --assert` exit 0；14 个用例实测 **0.11×–0.88×**（`call:recursion` 0.11、`property:method-call` 0.13、`global:write` 0.13、`dispatch:empty-loop` 0.88）。本轮未动引擎，`built-ins` 18406/18406、`language` 23740/23740、`intl402` 3386/3394、`staging` 1270/1384、上游差分 91/97 沿用 v0.29.2 实测。`scripts/check.sh` exit 0。**patch**。

### 为什么

`test/staging` 收口之后，NFR-2 的剩余缺口是性能：`call:recursion` 0.10–0.12×、
`property:method-call` 0.13–0.14×、`global:write` 0.12–0.13× 都在 0.15× 地板下，而
`dispatch:empty-loop` 已到 0.90×。按用户 2026-12-21 的决定，① 的验收地板改为 **0.10×**
（② 离散度与 ③ 回归判据不变，④ 阶段目标仍是 0.15× → 0.25× → 0.5×），并要求把该次
基准测试的结果补进文档。

### 改了什么

- `scripts/bench.sh`：`FLOOR_HUNDREDTHS` 默认值 15 → 10，头部注释与两行汇总跟着改成
  `0.10x floor`；`--assert` 末尾的提示按实际未过的规则打印（现在只剩 ② 时打 `NFR-2 2 not
  met yet`，不再笼统写 `1/2`）。
- `docs/requirements.md`：NFR-2 行改为 14 个用例、① ≥ 0.10×，并写入 2026-12-21 v0.29.2
  实测状态；「NFR-2 的已知缺口」的判据说明、①/②/③/④ 表与"已知缺口意味着什么"段落更新。
- `docs/m12-plan.md`：顶部状态与 §0 结论更新；新增**指纹 D 续 8**（v0.29.2，Linux，
  `BENCH_SCALE=1 BENCH_REPEAT=1`）的 14 行实测表、`--assert` 三条判据输出与第二次运行的抖动。
- `handoff.md` 与 `README.md`：当前 NFR-2 状态改为 ① 达标（0.10× 地板）、② 仍未达标。
- `Cargo.toml` / `Cargo.lock` / 发布 crate 的 README 版本串：0.29.3。

### 验收

`./scripts/bench.sh --assert` 第一次运行（写入指纹 D 续 8）：

```
every case is at or above the 0.10x floor (NFR-2 1)
spread: slowest call:recursion at 0.11x, fastest dispatch:empty-loop at 0.88x (NFR-2 2)
the slowest case is under half the fastest — the spread rule fails (NFR-2 2)
no case fell below its recorded value (NFR-2 3)
```

第二次运行同样是 ① 14/14、③ 通过、② 失败（最慢 `call:recursion`/`global:write` 0.13 对
最快 `dispatch:empty-loop` 0.79）。`scripts/check.sh` exit 0。

## v0.29.2 — 2026-12-21

**三处 staging 失败各自追到一个真缺陷：`nip_catch` 在 `undefined` 上提前收手、`for-in` 没做 `ToObject`、写原始值属性时把装箱对象当成了 receiver。**
`test/staging` **1266 → 1270/1384（+4 / −0）**；`built-ins` **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh` exit 0。**patch**。

### 症状

```js
for (var k in "ab") {}            // 参考产出 "0"、"1"，改前零次迭代

for (var x of it) {
  try {} finally { return 7; }     // 参考调用 it 的 return()，改前关错了对象
}

(function () { "use strict"; (10).x = 1; })();   // 参考抛 TypeError，改前成功
```

前两条各对应一个会停在 `undefined` 上的 `nip_catch` 扫描与一个没做 `ToObject` 的
`ForInStart`；第三条是 `PutValue` 的 receiver 给错了。三条的 `staging` 用例分别是
`sm/statements/for-inof-finally`、
`sm/statements/for-inof-name-iteration-expression-contains-index-string`、
`sm/strict/primitive-assignment`、`sm/Symbol/as-base-value`。

### 真因与改法

1. **`NipCatch` 只该认 `CatchOffset`。** 从 `for-of` 里 `return` 出去时，finally 的 epilogue
   会经 `gosub` 交一个占位的 `undefined`，它就在 `catch_offset` 标记上面。旧代码遇到
   `Value::Undefined` 也 `break`，标记和它下面的 `iter next` 对因此留在栈上；随后的
   `rot3r; undefined; iterator_close` 关闭了循环的 `next` 方法而不是迭代器，迭代器的
   `return()` 不会被调用。改成只认 `Value::CatchOffset`，并给「编译器没生成 handler」的
   情况一个 `InternalError`，不让它悄悄吃空帧栈。

2. **`for-in` 第 5 步是 `ToObject(exprValue)`。** 字符串的下标属性在装箱后的 wrapper 上，
   旧代码把原始字符串直接交给 `for_in_record`，于是 `for (var k in "ab")` 零次迭代。
   改成先 `object_from` 再建记录；`null`/`undefined` 按第 3 步直接返回空循环。

3. **`PutValue` 的 receiver 是引用里的原始 `[[Base]]`，不是装箱对象。** §6.2.5.6 step 6.a.iii
   把 `GetThisValue(V)` 交给 `[[Set]]`；旧代码把临时装箱对象当 receiver，于是原始值原型上
   一个可写数据属性会被 `OrdinarySetWithOwnDescriptor` 当成「receiver 上新建属性」而成功，
   `"use strict"; (10).x = 1` 本该抛 `TypeError` 却报告成功。改法是在原始值基上走带显式
   receiver 的 `set_property_with_key_receiver`，把返回的 `false` 按严格模式转成 `TypeError`；
   对象基保持原路径，因为 proxy 与 host class 的拒绝要带它们自己的 `read-only` 诊断。

### 回归测试

`for_in_converts_a_primitive_string_to_object`、
`returning_from_a_finally_closes_the_for_of_iterator`、
`assigning_to_a_primitive_uses_the_primitive_as_receiver`（`crates/quickjs-pure/tests/builtins.rs`）。
第二个用例里的 `for-of` 迭代器 `return()` 必须被调用一次；第三个用例同时钉住严格模式抛
`TypeError` 与 sloppy 模式下 setter 收到的 `this` 是原始值。

# 更新日志

本项目的版本号只表达**可用性边界**，不表达与上游 QuickJS 的功能对等度。

## v0.29.1 — 2026-12-19

**`instanceof` 的链式查找从 `O.[[GetPrototypeOf]]()` 开始，不再从 `O` 本身开始——于是
`A.prototype instanceof A` 是 `false` 了。** `test/staging` **1265 → 1266/1384（+1 / −0）**；
`built-ins` **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分
**91/97** 全部不变。`scripts/check.sh` exit 0。**patch**。

### 症状

```js
function A(){} class B{}
A.prototype instanceof A          // 参考 false，改前 true
B.prototype instanceof B          // 参考 false，改前 true
Function.prototype instanceof Function   // 参考 false，改前 true
Date.prototype instanceof Date    // 参考 false，改前 true
```

### 真因：起点少走了一步

§10.3.1 `OrdinaryHasInstance(C, O)` 的第 6 步第一句是 `Let p be ? O.[[GetPrototypeOf]]()`，
然后才是「沿 `p` 的链找 `C.prototype`」。旧代码把 `current` 初始化成 `Some(target)`，
等于把 `O` 自己也算进了「`O` 的原型链」——于是**程序里唯一必须答 `false` 的那个对象**（它
本身就是正在找的 `C.prototype`）答成了 `true`。

改成 `self.object_prototype_of(target)?`。这不只是「起点差一格」：`[[GetPrototypeOf]]` 是会
走代理 trap 与异质对象钩子的那道门，所以从它开始也意味着链上第一个节点就按规范取。

### 为什么现在才发现

`test/language/expressions/instanceof` 的 43 条一条都不问「`C.prototype` 自己算不算」——
它们问的是原型链命中、`Symbol.hasInstance`、非对象 `prototype` 抛不抛。这条只在
`staging/sm/Date/prototype-is-not-a-date.js`（Mozilla bug 861219）里被写下来。

回归测试：`a_prototype_is_not_an_instance_of_its_own_constructor`（3 例，含一条「普通实例
仍是实例」的反向断言，钉住改的是起点而不是循环）。

## v0.29.0 — 2026-12-19

**`eval` 现在按调用点的*词法*位置决定它能不能写 `new.target` / `super.x` / `super()`，
而不是去翻运行时栈；顺带修掉「`eval` 出错时泄漏调用者环境」和「字段初始化器里的 `eval`
看不到自己那个类名」。** `test/staging` **1252 → 1265/1384（+13 / −0）**；`built-ins`
**18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97**
全部不变。`scripts/check.sh` exit 0。**minor**。

### 症状：能力问题问错了地方

```js
class C { m() { return () => eval("super.x"); } }   // 合法：箭头继承方法的 [[HomeObject]]
let f = new C().m();
f();                                                // 改前 ReferenceError / SyntaxError
```

旧代码用两条运行时线索回答「这个 eval 能写什么」：

* `in_method` 取**最内层有 `[[HomeObject]]` 的帧**（`enclosing_home_object()`）；
* `new_target_allowed` 取最内层非箭头帧的 `is_script_body`。

两条都是**动态**答案，而规范要的是**词法**答案（§19.2.1 的 eval 提前错误规则问的是
「调用点所在的函数」，不是「此刻栈上有谁」）。差别在三种形状上可见：箭头把三项能力从
它被写下的函数借走，而那个函数早已返回；逃出定义函数的闭包同理；反过来，`with`、回调、
从方法内部调用的 getter 会在栈上放一个毫不相干的帧。上例里 `m()` 已经返回，栈上再也
找不到它，于是 `super.x` 被判非法。

### 改法：把答案记在编译出来的函数上

1. `Function` 新增三个字段——`new_target_allowed`、`super_allowed`、`super_call_allowed`
   （`bytecode.rs`）——按 `FnState` 的规则在**编译期**填：箭头三项全继承，普通函数只拿
   `new.target`，方法由 `method_pending` 标出（AST 没有 `is_method`），派生类构造函数由
   `class_ctor_pending` 给 `super()`，字段初始化器 / 静态块只给 `super.x`。
2. 运行时 `eval` 只读**最内层帧**的那份拷贝（`Interp::eval_caller_function`）——那一帧就是
   `eval(...)` 被调用的地方，箭头读到的是它继承来的答案，正好是词法答案。
3. 同一组答案通过 `js_compile::EvalCapabilities` 交给编译器，落到 eval **自己**的
   `Function` 上，于是 `eval('eval("new.target")')` 的**内层** eval 也继承得到
   （`staging/sm/class/newTargetEval`）。

`serialize.rs` 里这三项单独占一个字节（原来的 flags 字节已满），字节码格式版本
**11 → 12**。

### 顺带修掉的四处

* **`eval` 出错时会泄漏调用者环境。** `run_eval_script` 先装好调用者的
  `eval_scope` / `eval_bindings` / `eval_caller`，然后「声明实例化 + 执行」整段用 `?`
  提前返回，于是恢复调用者的那几行被跳过。残留的死调用者环境会被**下一个** eval 找到：
  一个严格 eval 还把自己的 scope 留在栈上，之后一段 sloppy 的 `eval("var v = 1")` 就声明
  进了死 eval 的 scope 而不是它自己的调用者。拆出 `run_eval_body`，恢复改成无条件执行。
* **`delete super[expr]` 先求值再抛。** §13.5.1.2 的第 1 步是 `Let exprValue be ?
  Evaluation of UnaryExpression`，第 3 步才 `ReferenceError`；旧代码直接抛，副作用丢了
  （`staging/sm/class/superPropDelete`）。
* **字段初始化器里的 `eval("new.target")` 被误判为 `SyntaxError`。** §19.2.1.1 的
  「eval inside initializer」说余下规则按「outside a constructor, inside a method, **and
  inside a function**」适用，所以只有「outside functions」那条禁止 `NewTarget`，而它管不到
  这里；答案是 `undefined`（`statements/class/static-init-expr-new-target`）。这一条是在
  本轮工作中**自己引入又自己修掉**的回归——第一版把字段初始化器的标志设成 `false`，一次
  打红十二条 `class/elements/*direct-eval-err-contains-newtarget`。
* **字段初始化器里的 `eval` 找不到类自己的名字。** `{ class C { static tag = "A" } } {
  class C { static tag = "B"; f = () => eval("C") } }` 改前答 `A`，参考答 `B`
  （`staging/sm/class/fields-{instance,static}-class-name-binding-eval`）。两层原因叠在一起：
  编译期 `Compiler::forward_eval_captures` 认为最外层帧（脚本 / eval 体）的绑定都是全局的，
  于是 `owner_level == 0` 直接跳过——但脚本体里**块内的** `class`/`let`/`const` 是那一帧的
  普通局部，跳过它等于让这个 binding 根本不进转发链；运行时的兜底又只能按名字在调用者帧里
  扫，两个同名块级绑定它分不出前后，取到了外层那个。修法是把 `owner_level == 0` 的跳过去掉：
  真正的全局绑定居于 `closure_vars` 而不是 `vars`，下面的名字比对会自己把它们滤掉，所以放宽
  之后只有「最外层帧的局部」这一类新进入转发链。

### 还没做到的（如实记下）

`staging/sm/class/strictExecution.js` 仍然失败：**类体里的计算属性名 / 基类表达式**里的
赋值应当抛 `TypeError`（类总是严格模式，§15.7.1），而运行时属性写入的严格性读的是
`frame().code.code.strict`——也就是**外层函数**的那一份，不是逐条指令的。`class_definition`
里新加的 `state().strict = true` 只改善编译期判定，不改变运行时的赋值行为。修它要么新增
两个 opcode（`PutFieldStrict` / `PutArrayElStrict`），要么把这两个表达式编译进一个合成的
严格箭头函数；两者都侵入性较大，**上游参考实现同样失败**（Node 通过），所以这轮没有做。
`staging/sm/class/superPropOrdering.js` 同理：`super[ruin()]` 把基对象改成 `null` 之后
应当抛 `TypeError`，本引擎没抛。

## v0.28.7 — 2026-12-18

**`ToPropertyDescriptor` 现在按规范走 `HasProperty` + `Get`，模式里计算属性名之后的属性也不再读到
`undefined`。** `test/staging` **1248 → 1252/1384（+4 / −0）**；`built-ins` **18406/18406**、
`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。
`scripts/check.sh` exit 0。**patch**。

### 症状与真因（一）：描述符只做了 `Get`，没做 `HasProperty`

```js
Object.defineProperty({}, "x", proxyThing);
// 参考的可观察序列：
// has enumerable, get enumerable, has configurable, get configurable,
// has value, get value, has writable, get writable, has get, has set
// 改前：直接 get value, get writable, …（少了每个 has，顺序也不同）
```

§6.2.6.5 每一条都是 `If HasProperty(Obj, "value"), then set desc.[[Value]] to
Get(Obj, "value")`。两半都在脚本可见的 proxy 上可观察，而旧代码只跑了 `Get`；起点也从 `get`
开始而不是 `value`。改成先按规范顺序（`value`, `writable`, `enumerable`, `configurable`,
`get`, `set`）逐个 `HasProperty` + `Get`，并把结果存下来——顺带修掉「同一个字段被读两遍」，
那会让计数翻倍。

### 症状与真因（二）：trap 收到的描述符多带一个 `get`，顺序也不对

```js
Object.defineProperty(new Proxy({}, {defineProperty(t,k,d){ print(Object.getOwnPropertyNames(d)) }}),
                      "foo", {configurable: true, set: function(){}});
// 参考 ["set","configurable"]，改前 ["get","set","configurable"]
```

`descriptor_from_property` 对 accessor 无条件写 `get` 和 `set` 两个字段。可一个部分描述符只
命名它自己的那几项，`Object.getOwnPropertyNames` 又是按插入序报的。改成按 `descriptor_fields`
只写被命名的那些；accessor 的判定也从「有没有值」改成「是否命名了 `get`/`set`」——否则
`{set: f}` 会被当成数据属性。

### 症状与真因（三）：模式里计算属性名之后的属性读到 `undefined`

```js
let {[k]: v, b} = {a:1, b:2}          // 参考 b=2，改前 b=undefined
let {[k]: v, b: b2} = {a:1, b:2}      // 改前 TypeError: cannot read property 'b' of undefined
```

解构对象时源要被读两次：一次读、一次留给下一个属性。`nested`（`let`/`const`，或嵌套模式）是
「上面那个 `dup` 可以省掉」的情形，前提是读取指令自己保留一份源。字面量键那一支用
`get_field2` 做到了，**计算键那一支用 `get_array_el`，把源吃掉了**。所以只要模式里出现
`[表达式]: x`，它后面的属性就全部读自 `undefined`
（`staging/sm/object/values-entries-lazy-props.js` 的 `for (let {object, [method]: expected} of …)`）。

### 改法

1. 新增 `descriptor_field`：`HasProperty` 为假答 `None`，为真答 `Some(Get(…))`；
   `define_property_on` 按 `enumerable, configurable, value, writable, get, set` 取一次并全程复用
   （规范顺序，且每个名字恰好一问）。
2. `descriptor_from_property` 对 accessor 只写被命名的 `get`/`set`；accessor 判定改用
   `descriptor_fields.has_get() || has_set()`。
3. 对象模式的 `PropName::Computed` 分支在 `nested` 时改用 `get_array_el2`。

回归测试两条：`a_descriptor_is_walked_the_way_to_property_descriptor_says`（4 例）、
`a_property_after_a_computed_key_in_a_pattern_reads_from_the_right_source`（4 例）。

## v0.28.6 — 2026-12-18

**`RegExp.prototype.source` 现在会把 `/…/` 里放不下的字符转义成能重新解析的形式。**
`test/staging` **1245 → 1248/1384（+3 / −0）**；`built-ins` **18406/18406**、`language`
**23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh`
exit 0。**patch**。

### 症状与真因

```js
new RegExp("\u2028").source            // 参考（与改前）" " —— 一个真的 U+2028
eval("/" + new RegExp("\u2028").source + "/")   // 所以这一行解析失败
/[/]/.source                            // 参考（与改前）"[\\/]" —— 多了一个反斜杠
```

§22.2.6.13 的 `EncodeCompileTimeString` 要求 `source` 能重新拼回 `/` + source + `/`。
三处都不满足：

* U+2028/U+2029 是 `LineTerminator`，原样放进去，拼出来的字面量在行终止符处断掉。
  参考也是这样，所以这是**两边共有的**缺陷，`staging/sm/RegExp/source.js`、`toString.js`
  直接两行都断言 `"\\u2028\\u2029"`。
* 字符类里的 `/` **不需要**转义（`[/]` 原样重解析正确），而我们无条件加反斜杠，于是
  `[/]` 的 source 变成 `[\\/]`。
* 已经在模式里的反斜杠**就是**那个转义：`RegExp("\\\n")` 的模式文本是 `\` + 换行，
  末尾那个反斜杠已经转义了换行，答案应当是 `\n` 而不是 `\\n`。

### 改法

`escaped_source` 从「逐字符无条件套规则」改成**状态机**：记住上一个字符是不是反斜杠
（是则本字符原样输出，只把行终止符换成它的转义字母），以及是否在字符类里（`[` 进、`]` 出，
类里的 `/` 不转义）。U+2028/U+2029 在两种情况下都输出 `\uXXXX`。

回归测试一条：`regexp_source_escapes_what_a_literal_could_not_carry`（4 例）。

## v0.28.5 — 2026-12-18

**`super.x` 现在可以当解构/`for-of` 的赋值目标。** `test/staging` **1243 → 1245/1384
（+2 / −0）**；`built-ins` **18406/18406**、`language` **23740/23740**、`intl402`
**3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh` exit 0。**patch**。

### 症状与真因

```js
class A { set x(v){ this.got = v } }
class B extends A {
  m(){ [super.x] = [5] }        // 改前 SyntaxError: this expression form is not supported
  n(){ for (super.x of [5]) {} } // 改前 TypeError: value is not an object
}
```

`super.x = v` 走的是 `assign_super`（`put_super_value`：基是 home object 的原型，
receiver 是 `this`），但**模式目标**那条路径只认 `put_field`/`put_array_el`。
`prepare_member_target`/`store_member_value` 是给 `[o.p] = it` 用的「先把引用准备好、
再取下一个值」的形状，它没有 `super` 分支；`destructure` 的 `PatternKind::Member` 分支同样
没有。

第二处更隐蔽：`for (super.x of …)` 的值**已经在栈上**（`for_of_next` 压的），而
`put_super_value` 要的是 `receiver proto key value`，于是需要把最底下那个值转到顶上——
这正好是 `rot4l` 的语义。**`Rot4l`/`Rot5l` 在 opcode 表里声明了却从来没有解释器分支**，
参考的 `OP_rot4l` 就在 `quickjs.c` 里，我们这边是个空洞。

### 改法

1. `destructure` 的 `PatternKind::Member` 分支加 `super` 分支：`super_base()` 压
   `recv proto`、压 key、`rot4l`（`val recv proto key` → `recv proto key val`）、
   `put_super_value`。用 `rot4l` 不是 `insert4`：模式元素的值被自己的 store 消费掉、
   不保留，而且栈上只有四个值，`insert4` 会读到下面那个。
2. `prepare_member_target` 的 `super` 分支多压一个 key（`put_super_value` 的 key 是栈值
   而不是操作数），返回 3 而不是 1/2 —— 调用方用它算 `for_of_next` 的「挡在前面几个值」。
3. `store_member_value` 对上 `put_super_value`。
4. 实现 `Rot4l`（`x a b c -> a b c x`）与 `Rot5l`（`x a b c d -> a b c d x`）。它们此前
   只有声明，走到那里是内部错误而不是错误答案。

回归测试一条：`super_is_a_valid_destructuring_and_for_of_target`（4 例）。

## v0.28.4 — 2026-12-18

**`with` 里声明的函数丢了那个对象，直接 `eval` 拿到的是假的 `arguments`，外加
`Function.prototype` 上的四处偏差。** `test/staging` **1217 → 1243/1384（+26 / −0）**；
`built-ins` **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分
**91/97** 全部不变。`scripts/check.sh` exit 0。**patch**：字节码格式仍是 11、promised 仍是
4173、没有任何 `pub` 面变化。

### 症状与真因（一）：`with` 里声明的函数丢了那个对象

```js
var o = { x: 7 };
with (o) { function h(){ return x } }
h()                                   // 参考 7，改前 ReferenceError: 'x' is not defined
```

`with` 的对象存在一个隐藏局部里，块内的名字引用编译成「先问这个对象」。但**函数声明**的体
是**延后**编译的：hoisting 先声明完一个作用域里所有名字，再回头编译那些函数体（这样
`function f(){ return t } var t` 里的 `t` 才解析成外围的 `var` 而不是全局）。延后到那时，
记录当前 `with` 局部名的列表已经被弹掉了，函数体于是把 `x` 解析成全局名字。
函数**表达式**不受影响（它在声明处就地编译），所以
`with (o) { var k = function(){ return x } }` 一直是对的——这个不对称正是线索。

补上之后读取对了，但 `return g()` 这类**尾调用**仍不对：`expr_if_tail_call` 把裸标识符直接
编成 `tail_call`，而这个指令不带 receiver，于是 `this` 是 `undefined`（sloppy 下换成全局
对象）。参考在这里给的是 `o`——`with (o) { function h(){ return g() } }` 里的 `g` 是 `o.g`，
按 §13.3.6.1 的 `WithBaseObject` 就是方法调用。

### 症状与真因（二）：`eval("arguments")` 拿到的是一个新建的数组

```js
function f(a){ return eval("arguments") === arguments }        // 参考 true，改前 false
function f(a){ "use strict"; eval("arguments[0] = 17"); return arguments[0] }
                                                               // 参考 17，改前 42
```

给 eval 造 `arguments` 时是 `Value::Object(self.new_array(passed))` —— 照实参重新拼一个数组。
于是三件事一起错：`===` 不成立、`Object.prototype.toString.call` 给出 `[object Array]` 而不是
`[object Arguments]`、以及对它的写入只改到副本（严格模式下 `arguments` 本来就不映射参数，
所以 `arguments[0] = 17` 必须让调用者那个对象真的变）。

正确做法是让 eval 看到**调用环境里那个 `arguments` 绑定**：有它时取它的值，没有时
（顶层 eval）这个名字就真的不在作用域里——参考抛 `'arguments' is not defined`，改前安静地
返回 `[]`。配套的一步在编译器：含直接 `eval` 的函数即使源码没写 `arguments` 也要建这个绑定，
否则 eval 无从读取。例外是 `no_arguments_binding` 的场景（类字段初始化器、静态块）：那里的
eval 只要**含有** `arguments` 就是 `SyntaxError`，§19.2.1.1 第 3 步要的正是「没有这个绑定」。

### 症状与真因（三）：前插指令让位置表错位

改（二）时撞上的一个更老的问题：`prepend_binding` / `prepend_initialiser` 往 `insns` 头部
插入指令，也把 `labels` 整体平移了，**唯独没有动 `insn_pos`**。这两张表是下标对齐的，于是
插入点之后每条指令记录的位置都错了一格。

位置表不是装饰——`run_eval_script` 正是拿**当前指令的位置**去匹配 `eval_sites` 来判断「这次
eval 是不是直接的」，错位让直接 eval 认成了间接的，`function f(v){ eval("v") }` 就报
`'v' is not defined`。这条修好前，改（二）一上线就让 `test/language` 从 23740 掉到 23709
（31 条 eval 用例），症状看起来像「eval 看不到调用者」，其实是同一个后果。

### 症状与真因（四）：`Function.prototype` 上的四处偏差

```js
String(function unbound(){}.bind(null))
// 参考（以及改前）"function bound unbound() {\n    [native code]\n}"
// 但这不是 NativeFunction 语法：那个产生式最多一个 IdentifierName
f.apply(null, {length: {valueOf(){ called = true; return 17 }}})
// 参考 17 且 called 为真，改前 0 个实参、valueOf 从没跑
Reflect.construct(Function, ["@error"], throwingTarget)
// 参考 SyntaxError 且不读 new.target.prototype，改前读了
function f(a){ eval("arguments").length }   // 与（二）同源，见上
```

* 绑定函数的 `name` 是 `"bound " + target.name`，照抄进 `toString` 就成了两个标识符。
  §20.2.3.5 只要求「具有 NativeFunction 的语法」，而那个标识符是**可选**的，所以省略
  （V8 的写法）。不是跟着某个引擎抄：`tc39/test262/harness/nativeFunctionMatcher.js` 会拒收
  `function bound fn()`，`staging/sm/Function/function-bind.js` 就用它断言。
* `apply` 自己内联了一份 `CreateListFromArrayLike`，读 `length` 用的是 `Value::to_number` ——
  那个函数对**对象**直接答 `NaN`（不走 `ToPrimitive`），于是长度成了 0、`valueOf` 从没跑。
  改走共享的 `array_like_to_args`，顺带把后者自己也修了（同一处用 `to_number`，
  `Reflect.apply` 与展开语法都走它）。
* `Function` 构造器用的是 `new_native_constructor`，也就是让 `new` **先建实例再跑实现**。
  §20.2.1.1 是先解析参数与体、第 7 步才 `GetPrototypeFromConstructor`，所以那条
  `target.prototype` getter 一次都不该被读到。换成 `new_native_ctor`。

### 改法

1. `with` 的隐藏局部换成**由语句偏移决定**的名字（`with_local_name(offset)`），hoisting 与
   发射因此一定算出同一个名字；hoisting 阶段先声明它并把名字压进当前 `with` 列表，
   `deferred_funcs` 的每一项改成 `(owner, func, with_names)`，编译函数体时把快照装回去。
   `pin_with_binding` 的临时局部仍走序号，但拼成 `<pinN>`，与 `<with…>` 不冲突。
2. `expr_if_tail_call` 在裸标识符被 `with` 覆盖时返回 `Ok(false)`，把调用交回普通路径
   （`with_reference` 会给它 `WithBaseObject` 作 receiver）。
3. `run_eval_script` 从 `eval_bindings` 里找调用帧的 `arguments` 绑定取值；
   `eval_binding_value` 拆出 `read_eval_binding(&EvalBinding)` 供它复用。
4. `provide_arguments` 在 `has_direct_eval && !no_arguments_binding` 时也建绑定。
5. 三处 `insns.insert` 都同步 `insn_pos.splice(0..0, …)`。
6. `to_string` 对绑定函数省略名字；`Function` 构造器改用 `new_native_ctor`；
   `apply` 改走 `array_like_to_args`，后者用 `to_js_number` 读 `length`。

回归测试四条：`a_direct_eval_reads_the_callers_own_arguments_object`（4 例）、
`a_bound_function_prints_a_native_function_syntax_string`（2 例）、
`apply_runs_to_primitive_on_an_object_length`（1 例）、
`the_function_constructor_parses_before_it_reads_new_target_prototype`（1 例）。

## v0.28.3 — 2026-12-17

**数组元素的「可写」与「可配置」拆成两个标志，外加 `Array.from`/`concat` 的读序。**
`test/staging` **1217 → 1229/1384（+12 / −0）**；`built-ins` **18406/18406**、`language`
**23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh`
exit 0。**patch**：字节码格式仍是 11、promised 仍是 4173。

### 症状与真因（一）：seal 把元素变成了只读

```js
Object.seal([3,1,2]).sort()        // 参考 [1,2,3]，改前 TypeError: '0' is read-only
Object.seal([1,2,3])[0] = 9        // 参考 9，改前 1
Object.seal([1,2,3]).length = 5    // 参考 5，改前 3
```

`ObjectData` 只有一个 `elements_writable`，`SetIntegrityLevel` 对 **Sealed 和 Frozen 都**
清它。可 §7.3.3 里两者差的正是这一步：`Sealed` 只关 `[[Configurable]]`，`Frozen` 才连
`[[Writable]]` 一起关。一个标志表达不了两件事，于是 seal 之后数组不能排序、不能填充、
不能增长——共 4 条 `sm/Array`、3 条 `sm/strict` 用例是这一个原因。

### 症状与真因（二）：`element_is_locked` 要求「既不可写又不可配置」

```js
var a=[20,10,30]; Object.defineProperty(a,0,{writable:false}); a.sort()
// 参考 TypeError，改前 [10,20,30] —— 还把描述符悄悄改回了 writable:true
```

§10.1.9.2 第 2 步只看 `[[Writable]]`。要求两个都关，于是一个 `{writable:false}` 元素被
普通 store 覆盖了，`sort` 的写回把它改回可写。

### 症状与真因（三）：收缩 `length` 用的是**最低**的阻挡下标

```js
var d=[1,2,3];
Object.defineProperty(d,1,{configurable:false}); Object.defineProperty(d,2,{configurable:false});
d.length=0                          // 参考 len=3，改前 len=2
```

`ArraySetLength`（§10.4.2.4）从 `oldLen-1` **往下**走，所以停下来的第一个是**最高**那个
删不掉的元素，新长度是它 +1。`interp.rs` 里那条 `[[Set]]` 用的是 `first_undeletable_at_or_above`
（最小值），而 `builtins/object.rs` 的 `defineProperty` 路径早就在用正确的
`last_undeletable_at_or_above` —— 两条路径同一个规范步骤，只有一条写对。

### 症状与真因（四）：表里的值和向量里的值会分叉

```js
var c=[1,2,3]; Object.defineProperty(c,0,{value:10,enumerable:false});
c[0]=99; c[0]                                   // 99
Object.getOwnPropertyDescriptor(c,0).value      // 参考 99，改前 10
```

`defineProperty` 给某个下标加了属性之后，值搬进属性表、向量里那一格被清成 `Hole`，此后
**表遮蔽向量**。而 `array_set` 只写向量，于是「读」和「取描述符」给出两个答案。
`sort` 走同一个 `array_store`，同样分叉（`sm/Array/sort_holes` 的另一半）。

**顺带**：`delete a[i]` 先 `delete_key` 再查「能不能删」，非可配置元素因此被删掉了表项
却报失败——属性还在、描述符没了。

### 症状与真因（五）：`Array.from` / `concat` 先把源读完再做可观察的事

四条各自独立的顺序错误：

* `Array.from` 的数组式分支先读 `length`、再读全部元素、**最后**才 `Construct(C, len)`。
  §23.1.2.1 第 6.b 步是「读 `length` → 构造 → 逐个读元素」，所以一个记录日志的源看到的是
  `lC0`，改前给 `l0C`（`sm/Array/from_errors`）。
* `Array.from` 把 `@@iterator` 读了两遍（`has_iterator` + `get_iterator`）。proxy 上这是
  可观察的，`sm/Array/from_proxy` 要求恰好一条 `get Symbol.iterator`。
* `Array.from` 把超长 `length` **截到**工程上界（2^26）而不是抛 `RangeError`——
  `Array.from({length: Infinity})` 于是安静地返回 2^26 个元素（`sm/Array/to-length`）。
* `concat` 把 spreadable 的元素攒进 `Vec` 再写，于是「写第 0 个」触发的 species 陷阱删掉源
  的第 1 个元素**看不见**；而 `Hole` 又让目标下标不前进，`length:6` 只给 3 格。
* `Array.prototype[0]` 上的 setter 收不到 `shift` 从洞里搬出来的值——`write_element` 的
  快路径直接写向量，绕过了原型链（§10.1.9.2 第 1.d 步只在「没有 own 属性」时才走链）。
* `fill` 的工程上界在循环**之前**判，于是
  `fill.call({length: Infinity, set 0(v){throw 'invoked'}}, 1)` 抛 `RangeError` 而不是
  用户那个 `"invoked"`。
* 字符串作为数组式对象时按**码点**读，应当按**码元**（§10.4.3 `StringGet`）：
  `Array.from("𝄞")` 在 `@@iterator` 被删掉之后应是两个孤立代理项。

### 改法

1. `ObjectData` 新增 `elements_configurable`（默认 `true`），`pub(crate)` 而非 `pub`：
   它是内部机制，加进承诺面等于给一个没人调用的函数发承诺。`SetIntegrityLevel` 里
   `Sealed` 只清它，`Frozen` 再清 `elements_writable` 与 `length_writable`。
   `element_is_undeletable`、`first_/last_undeletable_at_or_above`、`own_keys_unlocked`
   的可配置那一轴改读新标志，可写那一轴仍读旧的。
2. `element_is_locked` → `!elements_writable() || (有表项 && !is_accessor && !writable)`。
3. `[[Set]]` 的 `length` 截断改用 `last_undeletable_at_or_above`，截到 `blocked + 1`。
4. `array_set` 成为唯一写元素的收口：写完向量后，若 `element_descriptors` 为真则把值同步进
   同一个下标的可写数据表项。热路径只多一次 `bool` 判断（下标字符串只在有表项时才造）。
5. seal/freeze 之后「删不掉」改成只对**存在**的元素成立：`element_is_undeletable` 先查
   `element_is_present`（洞不是 own 属性，删它永远成功），
   `last_undeletable_at_or_above` 改走新的 `last_present_at_or_above`。
   `Object.seal(new Array(3))` 因此可以 `delete a[1]`、可以 `a.length = 2`。
6. `Array.from`：`iterator_method` 只读一次并交给 `get_iterator_from_method`；数组式分支
   按「读 `length` → 构造 → 逐个读」重写（新的 `from_construct` / `from_element`）；
   `ToLength` 之后先按 `ArrayCreate` 的上界抛 `RangeError`，再按工程上界抛。
   字符串分支按码元切。
7. `concat`：`spread_into_concat` 改成边读边写，`HasProperty` 为假时目标下标**照样前进**，
   最后补一次 `Set(A, "length", n)`。`set_result_length` 遇到 proxy/宿主类走通用 `Set`。
8. `write_element` 拆成 `write_element` + `write_element_with`：原型链上有没有索引属性是
   **按对象**的答案，`fill` 在循环外算一次传进来——放进循环里 `new Array(1<<24).fill(0)`
   从 285 ms 变成 4300 ms。
9. `Array.prototype.toLocaleString` 读元素方法时用 `GetV`（primitive 作 receiver），
   `["test"].toLocaleString()` 才在 `String.prototype.toLocaleString` 的 getter 里看到
   `typeof this === "string"`。

回归测试四条：`a_sealed_array_is_still_writable_but_no_longer_resizable`（10 例）、
`a_non_writable_element_refuses_a_store_even_when_configurable`（2 例）、
`an_element_with_its_own_descriptor_stays_in_step_with_the_vector`（2 例）、
`a_shrinking_length_stops_at_the_highest_element_it_cannot_delete`（2 例），以及
`from_and_concat_read_their_source_in_the_specified_order`（5 例）、
`a_store_into_a_hole_reaches_a_setter_on_the_prototype_chain`（2 例）、
`a_fill_work_bound_does_not_preempt_the_first_setter`（1 例）。

## v0.28.2 — 2026-12-17

**`eval` 自己声明的 `var` 现在对它造出来的闭包可见：eval 的作用域从「名字→值」改成「名字→cell」。**
`test/staging` **1206 → 1217/1384（+11 / −0）**；`built-ins` **18406/18406**、`language`
**23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh`
exit 0。**patch**：字节码格式仍是 11、promised 仍是 4173、没有任何 `pub` 面变化。

### 症状与真因

```js
var g = 1;
(function(){ var c = eval("var g = 5; (function(){ return g })"); return [c(), g] })()
// 参考 [5,5]；改前 [null,null]
```

一个 `eval` 造的闭包**完全看不到** eval 自己声明的 `var`。这张表有两份，本来是为同一件事：

* eval 运行期间，它自己的 `var` 存在 `Interp::eval_scope` 里，那是
  `Vec<BTreeMap<String, Value>>` —— **值**的映射；
* 闭包逃出 eval 之后，靠 `ClosureEnv::eval_scope` 回查，那是 `EvalScope { names: Vec<(String, Gc<Cell>)> }`
  —— **cell** 的映射。

编译期把 `var g = 5` 的声明和初始化拆成两步（`declare_var_global` 建 cell，`init_global` 再写值），
而闭包只认第二张表，所以读到的永远是「查不到」。`test/staging` 里
`sm/eval/exhaustive-*-direct-*-*` 那组穷举用例一次性暴露了 11 条。

### 改法

`EvalScope` 变成**唯一**的那张表：`names` 从 `Vec` 变成 `RefCell<Vec>`（eval 在运行中要往里
**声明**，而它已经是一个 `Gc` 共享值），并新增 `parent: Option<Gc<EvalScope>>` 构成链。
`Interp::eval_scope` 的类型随之从 `Vec<BTreeMap<String, Value>>` 变成 `Vec<Gc<EvalScope>>`。

链的两端分别是什么：

* 外层是**调用者**的绑定——`eval_cells_for` 算出来的那张表，也就是原来
  `active_eval_scope` 的内容，现在作为 `parent` 挂在 eval 自己那一层外面；
* 再往外交给闭包自己继承的 `ClosureEnv::eval_scope`，这样嵌套 eval 的内层闭包仍能
  看到外层 eval 的 `var`（`eval("var a; eval('var b; (() => a + b)')")`）。

因此**取一次句柄就能走到整条链**，这正是闭包需要的。新增的 `EvalScope::get_own` /
`contains_own` / `insert` 与走链的 `get` 分开，因为解释器的 `eval_scope` 是一个栈、它自己
会沿栈走；让 `get` 再走 `parent` 会把名字解析到外面一层去。

顺带修的两处：`init_global` 不再判断 `global_knows`——严格 eval 的 `var` **总是**它自己的绑定
（`var g = 1; eval("'use strict'; var g = 5")` 必须让全局 `g` 保持 1）；`global_reference`
里那条「名字在 eval 作用域里」的分支现在直接返回 `RefTarget::Cell`，不再返回按
(栈深, 名字) 寻址的 `RefTarget::EvalScope`——读写引用三条路径（`get_global`、`put_global`、
`global_reference`）从此指向同一个 cell。

回归测试是新加的 `a_closure_sees_the_vars_its_eval_declared`（六个用例：sloppy eval 落在
调用者的变量环境、strict 调用者下 `var v` 不写外层、cell 共享所以 `++n` 连续三次是 1/2/3、
strict eval 里的函数声明照常提升、嵌套 eval 的 `o + p`、以及 sloppy eval 不往全局泄漏）。

## v0.28.1 — 2026-12-17

**`eval` 造出来的闭包写捕获变量时不再在 `globalThis` 上另造一个：引用和读现在查同一张表。**
`test/staging` **1205 → 1206/1384（+1 / −0）**；`built-ins` **18406/18406**、`language`
**23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 全部不变。`scripts/check.sh`
exit 0。**patch**：字节码格式仍是 11、promised 仍是 4173、没有任何 `pub` 面变化。

### 症状与真因

v0.28.0 把 `eval` 的绑定沿闭包链转发之后，**读**已经落在正确的 cell 上，**写**还没有：

```js
function t(){ var x = 4; var f = eval("function act(){ eval('') ; x = 9 } act") }
t()
t()()        // 参考 9；改前 `x` 仍是 4，且 globalThis.x === 9
```

`x = 9` 是一条**赋值**，走的是 `resolve_binding` 而不是 `get_global`。这条名字在含 `eval`
的函数里编译期只能定成「全局」（`make_var_ref`），于是落到 `global_reference`。那个函数按
§9.1.1.4 的顺序查了三处——本帧 `eval` 声明的局部、`EvalBinding` 转发来的 cell、eval 自己的
`eval_scope` 栈——**但漏了闭包自带的 `ClosureEnv::eval_scope`**，也就是 v0.28.0 之前就存在
的那张「这个闭包从创建它的 eval 那里继承到的绑定」表。`get_global`/`put_global` 都查它，
只有引用构造不查，于是同一个名字**读出闭包的 cell、写进全局对象**。

`staging/sm/eval/exhaustive-fun-normalcaller-direct-normalcode.js` 就是拿这个组合穷举的：
普通调用者 + 直接 eval + 普通代码，四种组合里只有这一种能同时读到、写到同一个绑定。

### 改法

`global_reference` 在 `eval_scope` 栈之后、词法全局之前补一段：查
`self.frame().env.eval_scope`，命中就返回那个 cell 的 `RefTarget::Cell`。位置放在词法全局
之前是因为它比全局近；放在 `eval_scope` 栈之后是因为**正在跑**的 eval 自己声明的 `var`
仍然更近（严格 eval 的 `var` 私有性靠这一条）。`read_only: false` 与 `get_global` 里那条
分支一致——那张表里没有 `const` 的信息，转发来的只读性由 `EvalBinding::read_only` 单独带。

回归测试钉在 `eval_in_a_closure_that_escaped_its_declaring_frame` 后面：`var` + 嵌套
`eval(String())` 强制走通用路径、`'use strict'` 下同一形状（改前是 `ReferenceError`）、
`let` 加一层箭头（引用要再过一跳闭包项）、以及一个**哪儿都不存在**的名字仍然按 §9.1.1.4.6
在全局对象上创建。

## v0.28.0 — 2026-12-17

**逃出定义函数的闭包终于能用 `eval` 读到它捕获的变量：`eval` 的绑定改成沿闭包链转发。**
`test/staging` **1200/1384 → 1205/1384（86.7% → 87.1%）**，逐用例 **+5 / −0**；
上游差分套件 **90/97 → 91/97**（`test_builtin.js` 的 `test_eval` 从 GAP 变 PASS）；
`built-ins` **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394** 全部不变。
`scripts/check.sh` exit 0。

**为什么是 minor**：字节码格式版本 **10 → 11**，已发布的 blob 读不了（`serialize::VERSION`
是有意让它**响亮失败**的），另外 `quickjs-compile` 的 `pub` 面多了四个项
（`EvalVisible::captured`、`EvalVisible::read_only`、两个关联常量），promised 4169 → **4173**。

### 症状与真因

v0.27.1 记为「已定位未修」的那一条：

```js
function outer(){ let x = 1; return function(){ return eval("x") } }
outer()()   // 参考 1，改前 ReferenceError
```

`EvalSite` 把每个可见名字记成 `(owner, is_arg, index)`，`owner` 是**往外数几帧**。这条
算术在调用链活着时是对的，而闭包逃出定义函数之后**恰好就是它错的地方**：闭包保住了自己
帧的 `env`（那些 cell），保不住调用者的帧。于是「按帧号往下走」走到一个早就弹掉的帧。

### 改法：像**写出来的引用**那样转发

不在运行时猜，在编译期把这条名字**转发进**含 `eval` 的那个函数的闭包表，走的正是普通
自由变量引用走的那条路（`resolve_slot` → `ensure_closure`）：

1. `forward_eval_captures()` 在 `materialize_eval_sites()` 之后、`capture_everything_for_eval()`
   之前跑。晚于前者是因为它要看**最终的** site 表（在外层函数体里写在闭包后面的 `let`
   也得可见），早于后者是因为转发要先把槽位标成 `is_captured`。
2. 两趟：先**只读**地收集 `Wanted{name, owner_level, index, is_arg, is_const, is_lexical, read_only}`
   （借用 `&self.stack[owner_level]`，并**校验** `args/vars[index].name` 真的等于 `binding.name`，
   不相等就跳过），再统一改。
3. 第二趟在声明帧标 `is_captured`，然后从 `owner_level + 1` 到 `current` 逐层
   `ensure_closure`：第一跳用 `Arg`/`Local`（直接指声明槽），之后每跳用 `Ref`（指上一层
   的闭包项）——一个函数只能摸到它父亲那一帧。
4. 最后把 site 里的绑定改成 `captured = true, owner = 0, index = <闭包下标>`。运行时读
   `frame.env.cells[index]`，它的寿命是**闭包的**，不是声明帧的。

跳过四种情况：已经是 `captured` 的；`owner == 0`（本函数自己声明的，`capture_everything_for_eval`
已经全放进 cell 了）；`owner_level == 0`（脚本体的绑定是全局）；`owner_level == current`。
同名只转发一条（同一个函数的不同 site 对外层帧的解析结果一样）。

### 运行时的三个新分支

`EvalSlot::Captured` 在四处要分开处理，每一处都踩过一次：

* `run_eval_script` 的 site 循环：只有当 `closure_vars[index].name` 真的等于 `binding.name`
  时才 push，否则**回落到按名字扫帧**。合成函数（类字段初始化器、静态块）的**运行时**父链
  与编译期静态父链不是同一条，硬信下标会读到属于别人的 cell。
* `eval_cells_for`：转发来的绑定本来就是这个帧闭包的 cell，克隆一份塞进 eval 的作用域后
  `continue`，不再去查 `arg_cell`/`loc_cell`。
* `eval_binding_value` / `set_eval_binding`：直接读 `env.cells[index]`。
* `eval_binding_cell`：**这里出过一次真错**（第一版写的是 `owner.cells[index]`，那是
  `arg_cell`/`loc_cell` 指向的那张**帧内槽位表**，转发绑定永远不在里面），症状是**读**对
  **写**错——`function w(){ var a = 4; function h(b){ eval(b) } h("a = 3"); return a }`
  返回 `4`，严格模式下更糟：直接 `ReferenceError`。现在这条路径走 `env.cells` 并在整个
  函数入口前返回。
* `declare_eval_local`：跳过 `Captured`，否则 eval 自己的 `var` 会盖掉转发进来的外层 cell。

只读语义得跟着走：运行时看不到声明帧的变量表了，于是 `EvalVisible::read_only` 把**两种**
拒绝写成两个常量——`READ_ONLY_CONST`（`const`，任何模式都 `TypeError`）与
`READ_ONLY_FUNCTION_NAME`（命名函数表达式的自名，只有严格模式抛，sloppy 静默丢弃，
§15.2.5 的 `SetMutableBinding` 带 `S = false`）。后者在 `eval_binding_cell` 里从**闭包项**的
`is_const` 推出（那是声明函数的 strictness），不是从 eval 调用者的。

### 顺带修掉：命名函数表达式的自名对**嵌套**的 `eval` 不可见

```js
var f = function n(){ return function(){ return eval("typeof n") } }
f()()   // 参考 "function"，改前 undefined
```

自名本来不是声明出来的绑定：`resolve_slot` 在**第一次查不到**时才创建它，所以写出来的
`typeof n` 能拿到（那次查找就创建了），而 `eval("typeof n")` 从字符串来、一次查找都没有。
`var a = function n(){ var n; ... }` 的 `undefined` 也是靠这个「懒惰创建」才对上参考的
（函数体自己的 `var n` 是更近的绑定，§15.2.1 里自名在包装环境里）。

`resolve_eval_site` 现在**先**给每个**外层**函数补上自名绑定（函数作用域里已有同名
非词法声明就跳过，那才是真正遮住自名的那个），此后它就跟别的变量一样被收进 site 表，
`provide_self_name` 看到「已经懒惰创建」也照旧发那段 prologue 去初始化它。只用在外层：
最内层还没跑 `provide_self_name`，那个调用在函数体有直接 `eval` 时本来就会声明。

于是 `eval_in_a_closure_that_escaped_its_declaring_frame` 里那条原本要去掉的 strict 断言
（`'use strict'; return function(){ try { eval("n = 1") } ... }` 要 `TypeError`）**留了下来**
并且通过。

### 覆盖

新单测 `eval_in_a_closure_that_escaped_its_declaring_frame`（`quickjs-pure/tests/builtins.rs`）
钉住：`let`/参数/`const` 逃逸、两级一起转发、**活 cell**（`n++` 被兄弟闭包看见）、转发
`const` 抛 `TypeError`、sloppy 自名静默丢弃、strict 自名 `TypeError`、本帧绑定遮蔽外层、
以及最后加的**写**路径（`var` 与 `let` 各一条——就是上面 `eval_binding_cell` 那次错）。
另外人工与 node 对过六种形状：嵌套箭头、两层同时写、生成器里 yield 出去的闭包、类方法里
eval 外层变量、参数两级、以及内层同名遮蔽。

`test/staging` 的 **+5** 全是 `sm/expressions/destructuring-array-default-*`（Mozilla 的
`non262-expressions-shell.js` 把每个表达式位置套一遍 `eval`），也就是说这一簇还剩四条
别的形状，仍在 §4.72b 里挂着。

## v0.27.1 — 2026-12-17

**第一次跑 `test/staging`：跑器漏读了一半的测试元数据，外加两个真 bug。**
`test/staging` 之前**从来没被全量跑过**（`docs/test262-status.md` §3.3 里挂着「仍然没量」）。
第一遍 **1091/1385（78.8%）**；修完 **1200/1384（86.7%）**，逐用例 **+109 / −0**。
`built-ins` **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394** 全部不变
（`intl402` 的 8 条失败仍是 ICU4X 缺 CLDR 数据，与版本无关）。

### 三个根因

1. **跑器只认流式 YAML 序列**（`crates/quickjs-conformance`，+107 例）。
   `Test::parse` 把 `flags:`/`features:`/`includes:` 当「值在键那一行」的流式序列读，
   于是**块式**写法（`flags:` 换行 + `  - noStrict`）读成空列表——**静默地**。
   `noStrict` 没生效，26 条带 `with` 的用例按严格模式跑，`with` 变成 `SyntaxError`，
   跑器把它记成**引擎失败**。`test/staging` 1487 个文件里 **360** 个用块式；主套件里 17 个
   （全是 `features:`，只在 feature 真不支持时才出错，所以主套件数字没被污染）。
   改法是 `sequence(value, &mut lines)`：值在键那一行就流式，空就往下读**缩进的** `- item`。
   一个单元测试钉住四种形状（流式 / 块式 / 空块后面跟着 `description: |` / 标量值）。

2. **`RegExp.prototype.toString` 和 `test` 不是 generic 的**（`quickjs-pure`）。
   规范里 `toString`（§22.2.6.9）是 `ToString(Get(R, "source"))` + `ToString(Get(R, "flags"))`，
   `test`（§22.2.6.8）走 `RegExpExec`——两者都只要求接收者是个对象。我们给两个都加了
   「必须有 `[[RegExpMatcher]]`」的检查，于是
   `RegExp.prototype.toString.call({source:"foo",flags:"bar"})` 抛 `TypeError`（应为 `"/foo/bar"`）、
   `RegExp.prototype.toString()` 抛（应为 `"/(?:)/"`，那个对象的 getter 本来就答得出）、
   `RegExp.prototype.test.call({exec(){return function(){}}}, "")` 抛（应为 `true`）。

3. **`eval` 里的 `new.target` 泄给了 eval 声明的函数**（`quickjs-pure`）。
   `eval_new_target` 是「当前 eval 的调用者的 new.target」，但它**没有记这是哪一帧的**，
   所以 eval 里声明的一切（函数、类）都读到了它——`super()` 于是用 `undefined` 当 new target
   去构造父类，抛 `TypeError: class constructors must be invoked with 'new'`：
   ```js
   class C{}; eval("class D extends C { constructor(){ super(); } } new D();")
   ```
   改成 `Option<(frame_index, Value)>`，只在「eval 自己的那一帧」上生效（`frame + 1 ==
   frames.len()`），再深一层就有自己的 `new.target` 了。

### 还没修的（已定位，写进 §4.72）

`eval` 解析名字靠扫**活着的帧**，所以一个逃出定义函数的闭包用 `eval("x")` 读不到它捕获的
`x`：`function outer(){ let x=1; return function(){ return eval("x") } } outer()()` 我们抛
`ReferenceError`，参考给 `1`。这要动编译器——`ClosureEnv` 已经有一份按名字的 `eval_scope`，
但那是为**在 eval 里创建**的闭包准备的，不是为「普通闭包 + 后来才 eval」准备的。
`test/staging` 里 9 条 `destructuring-*` 和一批 `sm/eval` 卡在这里。

## v0.27.0 — 2026-12-16

**NFR-2：把每迭代 208 条指令按桶数清，槽位是否被捕获搬到编译期——每条记录 52.11 → 41.61 条指令。**
`dispatch:empty-loop` 0.68 → **0.90×**（对参考 1.07× 的指令数），两个主套件
**18406/18406**、**23740/23740**，逐用例 **+0 / −0**；`scripts/check.sh` exit 0。
`docs/api-surface.txt` 的**承诺面不变**（4169 promised），internal 1111 → **1112**：
多了一个本就在 `#[doc(hidden)]` 的 `quickjs::insn` 里的 `predecode_with_capture`。

### 量法：静态 trace 数指令数，`perf stat` 对总数

`perf annotate` 的**样本**有 skid（分支指令被抬高：`0x314896 jne` 3.31% 而真值约 1/200 =
0.5%），不能回答「一条指令跑了几次」。用带 `-C debuginfo=1` 的 release 构建采
`cpu_core/instructions/`，拿 `perf annotate --stdio -l` 的行，再按 `docs/spikes/empty-loop.js`
的回路**静态走一遍**（`LtLocArgJump` 不跳、`Goto` 走 `je` 进已检查入口所以没有循环尾），
每条指令记一次：**208 条/迭代 = 52.0 条/记录**，对 `perf stat` 的 52.11 差 0.2%（循环外的
固定成本），所以分桶可以当真。改前分桶：

| 桶 | 指令/迭代 | 指令/记录 |
|---|---|---|
| 取指 + 主分派 + 二级 group 分派 | 58 | 14.5 |
| 循环界检查 + pc 推进 | 12 | 3.0 |
| 帧解析（`frames.last()`、`imul $0xe0`、`frame.code` 有效性） | 33 | 8.25 |
| **槽位解析与边界检查（捕获表 + `locals`/`args` 边界）** | **47** | **11.75** |
| 值 tag 解码 | 8 | 2.0 |
| 立即数解码 | 2 | 0.5 |
| 真正的工作 | 48 | 12.0 |

### 改法：融合记录只覆盖**未捕获**的槽位

`loc_cell`/`arg_cell` 里「这个槽位住不住在 `RefCell` 里」是**编译期就定了的答案**，改前却是
每迭代问三遍：`loc_cell.get(slot)` 的边界检查 + 装载 + `-1` 比较，每个被碰槽位 5 条指令，
合计 22.6% 的指令。而融合记录「按引用读写、零引用计数」的语义**只对未捕获槽位成立**，所以
把答案搬到预解码里（`crates/quickjs-pure/src/{insn,interp}.rs`）：

1. `predecode_with_capture(code, loc_cell, arg_cell)`（`predecode` 保留为「全部 plain」的入口，
   只有测试用；引擎只在 `CompiledCode::new` 里调前者）。
2. `fuse`/`fused_at` 的八个模式每个都加 `plain_slot(...)`：局部槽位查 `loc_cell`、参数槽位查
   `arg_cell`，**表项必须是 `-1`** 才融合；表里没有这一项也不算 plain（损坏的字节码因此仍然
   走未融合的普通指令）。
3. 臂体不再查表：`Frame::loc_ref`/`arg_ref` → `plain_loc`/`plain_loc_mut`/`plain_arg`，直接
   `locals.get(slot)`；四条臂里「捕获槽位就回落 `read_loc` 克隆读」的分支整个删掉（现在
   `None` 只剩「越界 = 损坏的字节码」，答案与改前的回落路径一致）。契约由 `debug_assert!` 守着
   ——debug 构建每次读都重核表项是 `-1`，两个主套件与 `cargo test` 都在该断言下跑过。

**代价**：被闭包捕获的循环变量不再融合，回到「一条记录一次分派」。它改前走的就是 `read_loc`
的克隆读（按引用读一个 `RefCell` 里的值**就是**一次克隆），所以不是回归。三条新单元测试钉住
契约：捕获的计数器不融合、同一个循环无闭包时三个都融合、以及
`every_fused_record_names_only_plain_slots`（六种循环形状逐条断言每条融合记录的每个槽位都是
`-1`）。

### 改后：166 条/迭代 = 41.5 条/记录

槽位检查 47 → **31**（捕获表三项全没了）、帧解析 33 → **23**（`frame.code` 的有效性检查消失）、
真正的工作 48 → **35**（CSE 消掉重复的栈暂存）、分派 58 → **50**、tag 解码 8 → 12、
循环尾 12 → 15（jump table 基址重装移进尾部）；**合计 −42 条/迭代 = −10.5 条/记录**。

`perf stat`（`taskset -c 2`、3 次取中位数、减 `-e '1+1'` 启动、8000 万条记录）：

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| 真引擎 v0.26.0 | **52.11** | **11.03** | **4.69** | **2.96** |
| 模型 `engine` | 42.36 | 8.68 | 4.88 | 2.30 |
| 参考实现 | 38.86 | 7.97 | 4.88 | 2.11 |
| **真引擎 v0.27.0** | **41.61** | **8.68** | **4.80** | **2.29** |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.26.0 | 1.34× | 0.97× | 1.39× | 1.38× |
| **v0.27.0** | **1.07×** | **0.98×** | **1.09×** | **1.09×** |

绝对值 `3.329G / 0.694G / 0.1835 s`（参考 `3.109G / 0.637G / 0.1684 s`）；
`perf report`（`cpu_core/instructions/`）**99.87%** 落在 `<Interp>::execute` 一个符号里。
**这一轮的收益全部是指令数**：每迭代 166 对参考的 155（1.07×），周期与墙钟跟着同比例下来
（1.39× → 1.09×）；IPC 对参考 0.98×（4.80 对 4.88），已经持平。

**一处必须写下来的坑：版本号本身会改布局。** 同一份源码、同一个 rustc，把 `Cargo.toml` 的
`version` 从 `"0.26.0"` 改成 `"0.27.0"`（发布必须改）：`perf stat` 的**指令数一条不变**
（3.339G），**周期从 630M 变成 702M、墙钟 0.1678 → 0.1876 s（−12%）**。cargo 把包的版本算进
crate metadata 的哈希，符号哈希跟着变、链接后的布局跟着变（`<Interp>::execute` 的入口地址
从 `0x312cf0` 变成 `0x312f20`，一个 `mod 64` 为 48、一个为 32），热循环的取指对齐就换了。
两个版本各建了两次（不同 `CARGO_TARGET_DIR`）都复现。**所以本条目记的数字全是发布树
（`version = "0.27.0"`）的**——改版本号前那棵树上量到的 5.35 IPC / 0.1641 s / bench 1.01–1.04×
是布局的运气，不能当基线记（记了 `--assert` 就会在发布树上红）。

### 基线与判据

- `bench.sh --assert`（`BENCH_REPEAT=3`，发布树）：`dispatch:empty-loop` **0.68 → 0.90×**
  （191 ms 对参考 170 ms；整轮 0.89，随后单独重跑四次 0.89 / 0.90 / 0.88 / 0.87），记录值
  0.68 → **0.90**，是**唯一**抬记录值的一行（`global:read` 0.21、`array:indexed` 0.17、
  `call:loop` 0.16、`object:allocate` 0.31 都在噪声里且路径一行没动，`string:concat` 0.84 与
  `call:recursion` 0.10 照旧不抬）。
- **判据一条没下调**：0.15× 地板照旧，仍有 **3 条**地板下（`call:recursion` 0.10、
  `property:method-call` 0.14、`global:write` 0.12，记录值 0.14）；② 的门槛随最快那条从
  0.34 抬到 **0.45**（最慢仍是 0.10）——② 是相对判据，只能靠抬最慢那条来关。

### 下一步

**平帧**（一条共享值栈 + `{pc, base}` 帧）：剩下的 166 条里分派 + 循环尾 65 条（39%，续 4
的四条假设已证它不是杠杆）、**帧解析 23 条（13.9%）**「每臂一次 `frames.last()` + `imul
$0xe0`」、槽位边界 31 条（18.7%，要 `get_unchecked`，§26 量过依据不足）、真正的工作 35 条。
`call:recursion` 0.10–0.12× 还是 ① 唯一没过地板的用例，平帧是它唯一量过的候选（模型里
−46.4 ns/call → 0.17–0.22×）。数字与全部过程在 `docs/m12-plan.md` 指纹 D 续 6 / 续 7、
`docs/nfr-6-discussion.md` §29。

## v0.26.0 — 2026-12-16

**NFR-2：把「每条记录 2.3×」在 Linux 上拆成指令数与 IPC，并修掉那两半的病根。**
`dispatch:empty-loop` **0.37 → 0.68×**；每条记录 81.15 → **52.11** 条指令、22.15 → **11.03** 个
周期、IPC 3.65 → **4.69**（参考 38.86 / 7.96 / 4.85）；两个主套件 **18406/18406**、
**23740/23740**，逐用例 **+0 / −0**；`scripts/check.sh` exit 0。`docs/api-surface.txt` 不变
（4169 promised / 1111 internal，只动了 `interp.rs` 的臂体）。

### 量法：`perf stat -e instructions,cycles`（`taskset -c 2`，3 次取中位数，减启动开销）

同一条循环 `docs/spikes/empty-loop.js`（`n = 20000000`，每迭代 4 条融合记录 = 8000 万条记录）。
三个 runner：真引擎、参考实现、以及 `docs/spikes/b-dispatch-cost.rs` 的**单跑 engine 版**
（`/tmp/spike-b-engine`，原版 best-of-N + `black_box` 是给 ns/记录 用的）。启动开销用同一份
二进制跑 `-e '1+1'` 量（`qjs` 10.5M 指令 / 8.4M 周期、参考 5.3M / 5.1M、模型 3.0M / 3.6M）。

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| 真引擎 v0.25.0 | **81.15** | **22.15** | **3.65** | **5.94** |
| 模型 `engine` | 42.36 | 8.68 | 4.86 | 2.32 |
| 参考实现 | 38.86 | 7.96 | 4.85 | 2.14 |
| **真引擎 v0.26.0** | **52.11** | **11.03** | **4.69** | **2.96** |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.25.0 | 2.09× | 0.75× | 2.78× | 2.77× |
| **v0.26.0** | **1.34×** | **0.97×** | **1.39×** | **1.38×** |

绝对值 `6.502G / 1.780G / 0.4755 s` → **`4.180G / 0.891G / 0.2367 s`**（指令 −36%、周期 −50%）。

**「2.3×」是两半的乘积，都在臂体里，不在分派形状上。** 改前的 `perf report` 自耗
（`taskset -c 2 perf record -q -F 4000 -e cpu_core/cycles/` 或 `cpu_core/instructions/`）：
`<Interp>::execute` 55.0% 周期 / 55.4% 指令、`put_loc` **20.3% / 26.4%**、`read_loc`
**10.9% / 1.9%**、`read_arg` 4.4% / 16.1%、`to_number` **8.9% / 0.18%**。`read_loc` 与
`to_number` 合计 **19.8% 的周期、2.0% 的指令**——不是「做的事多」，是每迭代两次**出圈调用**
的代价落在分支/取指上（`read_loc` 每条指令的周期成本是 `execute` 的 5.9 倍、`to_number`
是 50 倍）；`put_loc` 是另一半（两次借用、两次 `loc_cell` 查表、一次克隆，自己也是出圈调用）。
改后 `perf report` 的 99.8% 落在 `<Interp>::execute` 一个符号里。

### 改法（`crates/quickjs-pure/src/interp.rs`，只有三个融合臂）

1. **`Frame::loc_ref` / `arg_ref`：按引用读槽位。** `LtLocArgJump`（`i < n`）与 `LtLocImmJump`
   （立即数上界）**只比较**，未捕获的槽位就是一次数组读、零引用计数；**捕获变量**（槽位在
   `RefCell` 里）仍走 `read_loc` 的克隆读。改前 `read_loc` 每迭代付一次 `Value::clone`
   （tag 上的跳转表）加一次 drop。
2. **`AddImmLoc` 就地读改写**（`*target = …`），与 `PostIncLoc` 同形：不再 `get_loc` +
   `put_loc`。`checked_add` 溢出仍落到 `Float`（与慢路径一致），捕获槽位仍回落到慢路径。
3. **`Frame::numbers_lt`：四种数字组合直接比**（`Int/Int`、`Int/Float`、`Float/Int`、
   `Float/Float`），替代两次 `to_number()`。`i32 → f64` 无损所以等价；`NaN` 仍让 `<` 为假
   （`if_false` 的语义是「`<` 不成立就退出」，不是 `>=`）；不是数字就返回 `None`，由慢路径
   按真实顺序处理。

**第 3 条是量的结果**：只做前两条时独立脚本 4.08G 指令、bench `dispatch:empty-loop` 287 ms；
加上第 3 条是 4.18G / 253 ms。混合组合才是常态——上界来自 `scriptArgs`、`JSON.parse` 或除法
是 `Float` 而计数器是 `Int`，只认 `Int/Int` 会把这种循环每一次迭代都送回慢路径。

### 基线与判据

- `bench.sh --assert`（`BENCH_REPEAT=3`）：`dispatch:empty-loop` **249 ms 对参考 171 ms = 0.68×**，
  记录值 0.38 → **0.68**；另按「旧记录与今日实测取较高者」抬头 5 条（`global:read` 0.18 → 0.20，
  `dispatch:arith`/`property:monomorphic` 0.16 → 0.17、`property:polymorphic` 0.14 → 0.15、
  `call:loop` 0.15 → 0.16）。**`string:concat` 的 0.73 与 `call:recursion` 的 0.12 不抬记录值**
  （参考侧抖动 / 只有 108 次迭代），按实测下限记的口径不变。
- **判据一条没下调**：0.15× 地板照旧，本机仍有 **3 条**在地板下（`call:recursion` 0.10–0.12、
  `property:method-call` 0.13–0.14、`global:write` 0.12–0.13），② 仍不过（最慢/最快 = 0.10/0.68，
  而且 ② 是相对判据：最快那条抬到 0.68，门槛跟着抬到 0.34）。
- **布局不确定性写进文档**：同一天同一份代码，`dispatch:empty-loop` 的比值在 0.66–0.68、独立
  脚本的指令数在 4.08G–4.18G 之间摆；记录值按当天最好的一次记。

### 下一步

剩下的差是**纯指令数**：1.34×、每 4 条记录 208 条对参考 155 条（IPC 已经补平：4.69 对 4.86）。
要么数清那 53 条多出来的指令（`frames.last()` 两次、`loc_cell.get` 的边界检查、`Value` 16
字节装载——还没数），要么做有证据的那一块：**平帧**（模型里 −46.4 ns/call，投影
`call:recursion` 0.17–0.22×）。数字与全部过程在 `docs/m12-plan.md` 指纹 D 续 4 / 续 5、
`docs/nfr-6-discussion.md` §28、`docs/spikes/README.md`。

## v0.25.0 — 2026-12-16

**M14 F 期：`Intl.Locale-info` 的七个 `getX` 落地，`intl402` 3310 → 3386/3394（99.8%）。**

`intl402` 逐用例差分 **+76 / −0**：`Locale-info` 的七个方法 **67 → 64 过**（余 3），
零散的 17 条修掉 **12**（余 5）。两个主套件 **18406/18406**、**23740/23740**，逐用例
**+0 / −0**（`test/built-ins` 与 `test/language` 的基线一个用例都没动）；`scripts/check.sh`
exit 0。`docs/api-surface.txt` 4157 → **4169** promised / 1111 internal。

### `Intl.Locale-info`：七个 `getX`（64/67）

`getCalendars`、`getCollations`、`getHourCycles`、`getNumberingSystems`、`getTextInfo`、
`getTimeZones`、`getWeekInfo`——都是**方法**（不是 getter，`prop-desc.js` 逐条断言
`{writable: true, enumerable: false, configurable: true}`），查表在
`quickjs_intl::intl::locale_info`，对象/数组的壳在 `quickjs-pure`。

- **`getWeekInfo`**：`icu::calendar::week::WeekInformation`，`firstDay` 直接用 ICU4X 的
  `Weekday` 编号（周一 1 … 周日 7，与 ECMA-402 同号），`weekend` 收到的是按周排序的结果、
  再按数值排一次（`output-object-keys.js` 要求升序）。`-u-fw-` 由 `WeekPreferences` 带进来，
  所以 `firstDay-by-id.js` 的七种 `fw` 都对。
- **`getTextInfo`**：`icu::locale::LocaleDirectionality`（`locale/script_direction/v1`）。
  脚本取自脚本子标签，没有就 Add Likely Subtags（`pa-PK` → `pa-Arab-PK` → `rtl`）；
  未知/未注册/私用脚本（`Zzzz`、`Zyyy`、`Zinh`、`Brai`、`Aaaa`、`Qaaq`、`True`）答
  `undefined`，键仍在（`output-object-keys.js` 断言 `Reflect.ownKeys` 恰好是 `['direction']`）。
- **`getHourCycles`**：`-u-hc-` 优先，否则读 `locale_hour_cycle`（与
  `DateTimeFormat` 的 `resolvedOptions().hourCycle` 同一个函数）。**区域按 ECMA-402 的
  五级优先级取**（`rg` > 区域子标签 > `sd` 的区 > likely subtags > `001`），因为
  `region-priority.js` 逐级比对、每一级都要答出不同的值；`001` 用 `und-001` 的模式
  （CLDR 的世界条目是 24 小时制；直接问 `hi-001` 会拿到 `hi` 的 12 小时制——ICU4X 的时间
  模式按**语言**回退，区域插不上话）。
- **`getNumberingSystems`**：`-u-nu-` 优先（`-u-nu-true` 与裸 `-u-nu` 都是 `[""]`），
  否则 `decimal/symbols/v1` 给的那个默认系统，小写（`output-array.js` 断言恰好一个元素，
  `unsupported-defaults-to-latn.js` 把 `und`/`tlh`/`qfz` 钉在 `["latn"]`）。
- **`getCalendars`**：`calendar/preferred/v1` 的**首选项**——ICU4X 2.4 只运这一个值，
  所以答案是一元列表。
- **`getCollations`**：`-u-co-` 优先（无效值与空值也照答，`preferred-from-unicode-extension
  *.js` 走的就是这两条路），否则「这个 build 的 `Collator` 为该语言真能解出的那些」，
  一个都没有时回 CLDR 的根（`["emoji","eor"]`，`und-language.js` 要求的就是这两个）。
- **`getTimeZones`**：永远是 `undefined`。CLDR 的 `supplemental/timezoneData`（区域→时区）
  ICU4X 2.4 不导出——`icu_time` 有区**名**与**偏移**，都按时区键、从不按区域——自己生成
  就是 `docs/m14-plan.md` §6 那条「不生成 CLDR 子集」。方法本身在（`branding.js`/`name.js`
  过），`output-array*.js` 因此还红着。

**顺带修掉一个真缺陷**：`LocaleId` 的结构化路径（ICU4X 解析不了的那些标识符，如
`abcdefgh-u-co-phonebk`）**从不填 `keywords`**，于是 `loc.collation`/`loc.numberingSystem`
答 `""`，而标签上明明写着 `phonebk`。两个 `language-subtag-with-more-than-three-letters.js`
考的就是这一条。

### 零散 17 条修掉 12

- **`Array`/`TypedArray.prototype.toLocaleString` 转发参数（3）**：`Invoke(element,
  "toLocaleString", « locales, options »)` 是 ECMA-402 的形状，基础规范是无参。所以转发
  **只在 `Intl` 已安装时**（`Realm::intl_enabled`）做——`built-ins/Array/prototype/
  toLocaleString/invoke-element-tolocalestring.js` 在 `typeof Intl !== "object"` 时要求
  **零个参数**，两个套件对同一个方法有两个答案，靠的正是这一句。
- **`String.prototype.localeCompare` 走 `Intl.Collator`（3）**：之前是 NFC + 码元比，
  与 `Collator` 的排序不同（`returns-same-results-as-Collator.js` 用两把尺子排同一个
  列表），异常面也不同（`throws-same-exceptions-as-Collator.js` 逐条比对）。现在复用
  `Intl.Collator` 的选项读取与 `CollatorKey`。含未配对代理项的串（没有 UTF-8 拼写）
  退回码元序，但仍先按 `Collator` 的规则校验参数。
- **`Date.prototype.toLocale*String` 的非有限时间值（1）**：`Invalid Date` 要在读
  options/locales **之前**（§21.4.4.38 步骤 2）返回，之前是先建格式器再抛
  `RangeError`。`Intl.DateTimeFormat.prototype.format` 仍然抛——两者本来就不一样。
- **`Intl.supportedValuesOf` 的两条交叉校验（2）**：`AVAILABLE_COLLATIONS` 不再是第二张
  表，而是直接引用 `collator::AVAILABLE_COLLATION_TYPES`；`dict`/`phonetic`/`searchjl`
  三个在 ICU4X 2.4 的 collator 数据里**任何 locale 都没有**（60 个 locale 探过），
  从两者里一起去掉。`DisplayNames` 的 `currency` 分支改成「只有 `AVAILABLE_CURRENCIES`
  里的代码有名字」，`fallback: "none"` 时其余的答 `undefined`——
  `currencies-accepted-by-DisplayNames.js` 两个方向都要一致。
- **`-t-` 扩展的规范（2）**：补上 BCP 47 的 `transformed_extensions` 语法校验
  （`tlang` 是 `unicode_language_id`，无 extlang、至多一个脚本/区域、variant 形状），
  以及 CLDR `bcp47/transform.xml` 里那条 ICU4X 不运的别名 `m0-names` → `m0-prprname`。
- **重复单例子标签（1）**：`de-DE-u-kn-true-U-kn-true` 之前原样接受（ICU4X 的解析器对此
  很宽），现在按大小写无关地拒绝。

### 内存上限：循环与分配失败

`--memory-limit` 过去只在一个地方问过（`Array.prototype.fill`）——**按元素个数循环的
builtin 都不问**，因为 builtin 的 Rust 循环永远不回解释器，每条指令一次的检查看不到它。
这一版给 `Array` 的 `push`/`unshift`/`slice`/`join`/`map`/`filter`/`some`/`every`/
`find*`/`reverse`/`copyWithin`/`sort`、`TypedArray` 的 `fill`/`set`/`sort`/`map`/
`copyWithin`/`join`/`toLocaleString`、以及 `String.prototype.{repeat,padStart,padEnd}`
补上检查；单笔的大分配（`repeat`、`pad`、`join` 的成品串、`sort` 的元素表）改为先
`Interp::reserve()` 再分配。

分配**失败**这条路上，`Vec::with_capacity`/`Vec::push`/`str::repeat` 在拿不到内存时是
`handle_alloc_error`（进程 abort）。新增 `Interp::try_vec_with_capacity` 与
`Interp::try_push`：先问 `--memory-limit`，再走 `try_reserve`，两者都答
`InternalError: out of memory`（可 catch）。`Array`/`TypedArray` 的 join 与 `sort` 的
容量**不按 `length` 预留**——参考实现是一根渐长的缓冲，`a.length = 2e6; a.join()` 在
`--memory-limit 4M` 下是能让过的（结果是 2 MB 的串），预留 2e6 个 `String` 反而会拒。
`crates/quickjs-cli/tests/limits.rs` 十个用例（与参考逐字节对比）全过。

### 还红着的 8 条

| 数量 | 位置 | 真因 |
|---|---|---|
| 3 | `NumberFormat.prototype.formatRange{,ToParts}` | 要 CLDR 的**数字区间模式**（区间分隔符 `–`/` - `、约等 `~{0}`、前后缀折叠）——ICU4X 2.4 没有 NumberRangeFormatter，也没有这份数据 |
| 2 | `DateTimeFormat.prototype.formatRange{,ToParts}/temporal-objects-resolved-time-zone.js` | ICU4X 的时间区间模式在「只差小时」时丢掉 `second`（`1:30 AM – 2:30 PM` 而不是 `1:30:45 AM – 2:30:45 AM`，Node/V8 给的是后者） |
| 1 | `Locale/prototype/getCalendars/region-priority.js` | 要 CLDR `calendarPreferenceData` 的**多项列表**：`fa-IN` 与 `fa-JP` 在 ICU4X 只有首选项、都是一元 `["gregory"]`，五级优先级无法逐级区分 |
| 2 | `Locale/prototype/getTimeZones/output-array{,-sorted}.js` | 要 CLDR/IANA 的**区域→时区**表，ICU4X 2.4 没有 |

### 数字

`test/intl402` **3386/3394（99.8%）**，逐用例 **+76 / −0**（`intl402/Locale` 121 → 186/189、
`intl402/Intl` 66/66、`intl402/String/prototype/localeCompare` 10/10、
`intl402/Array` 2/2、`intl402/TypedArray` 1/1、`intl402/Date` 12/12）。
`test/built-ins` **18406/18406**、`test/language` **23740/23740**，逐用例 **+0 / −0**。
`docs/api-surface.txt` **4169** promised（+12：`Locale-info` 的六个公开函数与
`intl::locale_compare`）／1111 internal。

## v0.24.0 — 2026-12-15

**M14 E 期收口：`Segmenter` / `DisplayNames` / `DurationFormat` 一次落地。**

`intl402` 逐用例差分 **+239 / −0**（3071 → **3310/3394**，97.5%）：
`intl402/Segmenter` **77/77**、`intl402/DisplayNames` **56/56**、
`intl402/DurationFormat` **110/110**。`DurationFormat` 到位之后 M13 的最后一条也兑现了
——`Temporal.Duration.prototype.toLocaleString` 走它——于是 **`intl402/Temporal`
2051/2051**、`test/built-ins/Temporal` 4626/4626，两个 Temporal 套件合起来
**6677/6677**，与 test262 的用例总数相等（参考实现 6664）。两个主套件
`test/built-ins` **18406/18406**、`test/language` **23740/23740**，逐用例差分 +0 / −0；
`scripts/check.sh` exit 0。

### `Intl.Segmenter`（§18，77/77）

`quickjs_intl::intl::segmenter` 把 ICU4X 的字节偏移换成 **UTF-16 码元偏移**（一个 astral
字符 ICU4X 走 4 字节、JS 走 2 个码元），并给出 `isWordLike`（ICU4X 的 `WordType::is_word_like`）。

- `%SegmentsPrototype%` 与 `%SegmentIteratorPrototype%` 每 realm 一份；
  `containing` 与 `@@iterator` **互相独立**（`next-mix-with-containing.js`、
  `nested-next.js` 考的就是这个）——两者都从字符串重算，没有共享游标。
- 字符串按原始 `Wtf8` 的**码元**切片：`" \ud800"` 的 segment 仍是它自己。交给 ICU4X 的是
  一份 U+FFFD 替换过的副本，一个未配对代理项换一个 U+FFFD，长度恰好一对一，所以偏移不用重算。
- `"xyz"` 这样的**合式但无数据的语言**要跳过（`locales-valid.js`：`["xyz","ar"]` 解出
  `"ar"`）。新增 `quickjs_intl::intl::locale::has_language_data`：maximize 之后同时有
  script 和 region 的才是真语言；`und`/`zxx` 直接排除。

### `Intl.DisplayNames`（§12，56/56）

语言/区域/文字走 `icu::experimental::displaynames`，另收 `calendar` / `dateTimeField`
（`Intl.DisplayNames-v2`）。分量在**校验**：`of()` 按各自类型的生产式判 `RangeError`
（区域 `2alpha|3digit`、文字 4 alpha、货币 3 alpha、calendar 是 locale type 的
`3-8alphanum` 连招、`dateTimeField` 是十二个具名值），且 `language` 分支**不收扩展**
（`en-u-hebrew` 要抛，`Intl.Locale` 却收——两者不是同一个语法）。

`fallback: "none"` 由我们实现：ICU4X 的 `of()` 源码里写着 `TODO: Respect
options.fallback`。`currency`/`calendar`/`dateTimeField` 三类 ICU4X 2.4 没有显示名数据
（`CurrencyDisplaynameV1` 是数词格式用的复数串，不是单数名；日历与字段名根本没有），
按 `fallback: "code"` 回原码——与 `NumberFormat` 的 `currencyDisplay: "name"` 同一处
已知缺口。ICU4X 的 `Locale` 解析不了 5–8 字母的语言（`zzzzzzzz`），那种代码回原码。

### `Intl.DurationFormat`（110/110）

按 §1.1.14 的 `PartitionDurationFormatPattern` 实现——它**不是查 CLDR 的 duration 模式**，
而是每单位拼一个 `NumberFormat` 选项袋（`style: "unit"` + `unitDisplay` + `roundingMode:
"trunc"` + 小数位），用 `":"` 串起数值时间单位，最后交给 `Intl.ListFormat(type: "unit",
style: <digital 时用 short>)`。test262 的参考实现（`testIntl.js` 的
`partitionDurationFormatPattern`）也是这么算的，两边因此必然同构。

- **`xxxDisplay` 的默认是 `"auto"`，只两处例外**（都是对着 V8 实测出来的）：numeric 的
  时钟单位永远显示；调用方**显式**给了 long/short/narrow 的那个单位显示
  （`mixed-non-numeric-styles-es.js` 的 `0 d`，以及 `{style:"short", days:"short"}` 仍是
  `always`）。`{milliseconds: "numeric"}` 显式却仍是 `auto`。
- **`ToDurationRecord`** 收三种形状：`Temporal.Duration`（读内部槽，**不调 getter**，
  `taint-temporal-duration-prototype.js` 把每个 getter 都换成 thrower）、ISO 字符串、
  属性袋；没有可识别字段的袋子是 `TypeError` 而不是零时长（`{}`、`{years: undefined}`、
  `{year: 1}`）。`IsValidDurationRecord` 两条界：日期域 < 2^32、整条 < 2^53 **秒**，
  后一条在整数纳秒里算（`duration-out-of-range-3.js` 从一纳秒外走过来）。
- 组合小数（seconds + milliseconds + microseconds 合成一个数）用整数纳秒算成**精确十进制
  串**再交给 `NumberFormat` 的精确路径，`f64` 会把 `444.055006` 变成 `444.055005999`。

### 顺带修掉的三个真缺陷

- **字符串相等把两个不同的串判等**：`Value::strict_equals` / `loose_equals` 比的是
  `as_str()`，而含未配对代理项的串 `as_str()` 是 `None`，于是 `None == None` 为真——
  `"\ud800" === "\udc00"` 答 `true`，`"\ud800" === "\ud800 "` 也 `true`。改成比 WTF-8
  字节（规范编码下即码元相等）。`Segmenter` 的 `containing` 断言就是被它绊倒的。
- **`NumberFormat.formatToParts` 对字符串参数丢精度**：`format` 早就为字符串（与 BigInt）
  参数留了精确十进制路径，`formatToParts` 没有，于是 `formatToParts("0.000001")` 答
  `0.000000999` 而 `format` 答 `0.000001`。新增 `format_parts_from_decimal`，两者共用
  同一段 `format_integer_digits`。
- **单位名没有复数**：`NumberFormat(style: "unit").format(1)` 恒取 `other` 类，答
  `"1 days"`。新增 `unit::plural_for` 走 CLDR 复数规则（`RawPluralOperands`），
  `1 day` 从此正确；`DurationFormat` 每个单位都过 `NumberFormat`，所以这是它 110 条的前置。

`docs/api-surface.txt` 4097 → **4157** promised（+60：三个新模块与六个 `Realm` 槽位），
`docs/compatibility.md` 的承诺面表跟上。余 84 条 `intl402`：`Locale-info` 的七个 `getX`
**67**（要 CLDR 的周/时区/文字数据，M14 A 期遗留）、其余 17。

## v0.23.0 — 2026-12-15

**M13 收口：`Temporal` 全量落地，`test/built-ins/Temporal` 4626/4626。**

`test/intl402/Temporal` **2050/2051**，两个套件合起来 **6676/6677**——**比参考的
6664/6677 多 12 条**：参考实现自己不过的那 13 条（`docs/m13-plan.md` §2.1）我们全部通过，
自己只差 `Duration.prototype.toLocaleString/returns-same-results-as-DurationFormat.js`
一条，它要 `Intl.DurationFormat`，属 [`docs/m14-plan.md`](docs/m14-plan.md) E 期，不在 M13 的范围里。
两个既有套件 `test/built-ins` **18406/18406**、`test/language` **23740/23740**，逐用例差分
**+0 / −0**；`scripts/check.sh` 全绿。

| 期 | 做完时的 `test/built-ins/Temporal` | 这一期的差分 |
|---|---|---|
| A（命名空间 + `Now` + `Instant`） | 1097/4626 | +537（门禁 537/538，99.8%） |
| B + C 前段（五个 `Plain*`、`Duration` 构造/`from`/`compare`/字段） | 3565/4626 | — |
| **D**（`ZonedDateTime` 全量） | 4375/4626 | **+811 / −1** |
| **C 收尾**（`Duration` 545/545、`relativeTo` 属性袋） | 4624/4626 | **+249 / −0** |
| **E**（`toLocaleString` 接 Intl） | **4626/4626** | +2；`intl402/Temporal` 1304 → **2050/2051**（+746） |

整个 `intl402`：991/3394 → **3071/3394**。逐期记录（读序、坑、每个缺陷的修法）见
[`docs/m13-plan.md`](docs/m13-plan.md) §11。

### 期 F：13 条参考缺陷全过 + C ABI 的 `JS_AddIntrinsicTemporal` 开关

- **13 条参考缺陷逐条复跑确认**：按 harness 规则跑参考 `qjs --experimental`，6677 条里
  13 条 error。完整名单（含全路径）记在 `docs/m13-plan.md` §11.4——其中
  `timezone-case-insensitive` 与 `etc-timezone` 各有两条同名用例，之前只写了短名。
  **这 13 条在我们的实现里全过**：`temporal_rs` 的 tzdb 是全量 IANA、时区 id 走规范化，
  两条 `lone-options-accepted` 是 E 期的 `toLocaleString` 顺带兑现的。
- **`JS_AddIntrinsicIntl` / `JS_AddIntrinsicTemporal` 不再恒答 −1。** 参考是两段开关
  （编译期 `CONFIG_TEMPORAL_INTL=y` + 运行期 `--experimental`），这两个函数是「把这个
  命名空间在本 context 上打开」，不是「这个引擎有没有」——之前把它们记成「在位但拒绝」
  是**把构建配置当成了能力缺口**。
  - `quickjs-capi` 新增 `intl` / `temporal` 两个 feature（转给 engine），默认关；
  - 编进来了答 `0` 并把该命名空间在这个 context 上打开，没编进来答 `−1`；已经 eval 过的
    context 答 `−1`——realm 建好之后无法追装，与参考同；
  - 引擎侧把 `Context` 的单个 `experimental` 拆成 `intl`/`temporal` 两个开关
    （`set_intl`/`set_temporal`/`is_intl_enabled`/`is_temporal_enabled`，
    `Interp::with_namespaces(heap, intl, temporal)`），`--experimental` 仍两个一起开；
  - 顺带修好 `--features temporal` **单开编不过**：`plain.rs` 里三个 Intl 专用的条目
    （`RangeFormattable`/`range_formattable`/`plain_millis`/`temporal_kind`）缺 `intl` gate；
  - `symbols.rs` 两行从「在位但拒绝」改成「行为一致」，223 个符号的分布
    **194/17/12 → 196/17/10**，README、`docs/capability-report.md` 与
    `crates/quickjs-capi/README.md` 一起跟上；新增
    `the_feature_intrinsics_switch_the_namespace_on` 覆盖开/关/追装三种情形；
  - `api-surface` 3941 → **4097 promised**（`quickjs-intl` 的 `temporal::zoned` 与
    `ZonedDateTime` 的公开面），1111 internal。

### 期 E：`toLocaleString` 接上 Intl（`intl402/Temporal` 1304 → 2050/2051）

- `Instant` 等于 `Date.prototype.toLocaleString`（`ToDateTimeOptions` + `FormatDateTime`）。
- `ZonedDateTime` 用实例自己的时区；`timeZone` 选项是 `TypeError`（`HasProperty`，所以
  `{timeZone: undefined}` 也抛）；`timeZoneName` 属**默认值**（`"short"`）而不是附加。
- 五个 `Plain*` 走各自的 `TemporalKind` 记录（Date/Time/DateTime/YearMonth/MonthDay），
  没有交集的请求是 `TypeError`；未覆盖时 `to_date_time_options` 的默认值按类型区分。
- 日历不匹配（值自己的日历既不是 `iso8601` 又和格式器不同）→ `RangeError`；
  YearMonth/MonthDay **没有 `iso8601` 豁免**。
- `toLocaleString` 的 `dateStyle`/`timeStyle` 组合按类型互斥，而 `format()` 仍按老样子收窄。
- 同批修掉的 Intl 欠账：`DTF.format(instant)` 的默认**含时间**、`formatRange` 把
  `ZonedDateTime`/`Instant` 当 Temporal（`IsTemporalObject` 是**七种**类型）、`h24` 的午夜
  改写成 `24`、`Intl.supportedValuesOf("timeZone")` 去掉四个 tzdb **link**
  （`CST6CDT`/`EST5EDT`/`MST7MDT`/`PST8PDT`——CLDR 当独立 zone、`temporal_rs` 当 link，
  `ZonedDateTime.equals` 因此把 `America/Chicago` 与 `CST6CDT` 判成同一个）。
- 其它：`ToTemporalCalendarIdentifier` 拒绝 `"islamic"`；`chinese`/`dangi` 没有 era；
  `ZonedDateTime.with` 的 `offset` 选项默认 `"prefer"`；
  `PlainYearMonth`/`PlainMonthDay.toPlainDate` 按**日历字段**合并。

### 期 D：`Temporal.ZonedDateTime` 全量绑定（+811 / −1）

905/906，唯一剩下的 `toLocaleString` 属 E 期。**那条 −1 也是它**——它此前被
`Object.prototype.toLocaleString` 顺带答对，装上真的方法就必须做完。

`quickjs-intl` 新增 `temporal::zoned`（628 行：构造、解析、`from_partial`、`with`、`round`、
`until`/`since`、`startOfDay`、`getTimeZoneTransition`、`toString`、`toInstant`/`toPlain*`、
全部访问器，以及解析与解释拆开的 `ParsedZoned`），绑定层 `builtins/temporal/zoned.rs`
**1312 行**（构造、`from`/`compare`、28 个访问器、20 个方法）。

三个槽：`epochNanoseconds`（BigInt，也是字牌）、`timeZoneId`（**参数怎么拼就存什么**）、
`calendarId`，外加九个本地 ISO 字段的缓存数组。`year` 是**日历年**，所以日历访问器一律走
重建的值，ISO 槽只喂 `toPlainDate` 与 `Intl.DateTimeFormat`。被测试钉死的读序：
`from(bag)` 是 calendar → 字段（`offset` 在它自己的读位上就解析，`timeZone` 只读不解析）
→ options；`from(string)` 是先解析、读 options、再解释；`toString` 的六个选项按字母序，
`smallestUnit` 的单位组校验在 `timeZoneName` 读完**之后**；`round` 参数必填、字符串是
`smallestUnit` 简写；`getTimeZoneTransition` 的 `undefined` 是 `TypeError`。
`offset` 字段 `ToPrimitive` 后**要求是字符串**（数字/布尔/null/BigInt/Symbol 是 `TypeError`）。

### 期 C 收尾：`Duration` 545/545、`to_string` 选项、`relativeTo` 属性袋

- `Duration`（249 失败 → 0）：`round`/`with`/`toString` 选项（字母序、参数必填、字符串是
  `smallestUnit` 简写、`with` 里未定义的字段不覆盖）、`total` 的字符串简写与「先
  `relativeTo` 后 `unit`」、`compare` 的 `options`；`Duration.from`/`add`/`subtract` 的
  十个字段全部 `ToIntegerIfIntegral`（只有 `Instant.prototype.add`/`subtract` 保留
  「日期字段只 `Get` 不转换」那条）；`new_duration` 用 `new_ctor_instance`（`subclass.js`）。
- **`ToRelativeTemporalObject` 重写（71 → 0 条 `relativeTo` 失败）**：三种对象走槽位、不调
  getter；属性袋在 `calendar` 之后按字母序读字段，`timeZone` 可选、`constrain`、`offset`
  要与 zone 一致；字符串里**带方括号 zone 的才是 zoned**。
- `Duration.prototype.toLocaleString` 此时回 `toString()`，是 E 期唯一那条遗留失败。

### 期 A/B/C：`Temporal` 落地（`built-ins/Temporal` 1097 → 3565）

接到 [`temporal_rs`](https://crates.io/crates/temporal_rs) 上（Boa 与 V8 都在用），自己做
绑定层：`quickjs-intl` 做算术（语义、错误类别、选项类型），`quickjs-pure` 做脚本能观察到的
一切（参数转换、读序、描述符）。A 期 537/538 = 99.8%（`Instant` 466/467、`Now` 66/66、
root 与 `toStringTag` 5/5）；B 期是六个类型的构造/`from`/`compare`/字段访问，C 期是
`add`/`subtract`/`until`/`since`/`with`/`round` 的矩阵，做完时五个 `Plain*` 目录
2614/2637、`Duration` 545/545。同批修掉 B 期的 `iso_fields()` 误用日历 getter
（`2050-01-01[u-ca=buddhist]` 的 ISO 槽位存成 2593，纪元偏移被加第二遍），
`Plain*.toLocaleString` 接上 `Intl.DateTimeFormat`，以及 `Intl.DateTimeFormat` 按 Temporal
类型收窄格式记录（`GetDateTimeFormat`/`AdjustDateTimeStyleFormat`）与 `formatRange` 的
Temporal 语义。计划的四期划分与实测分布（C 期才是大头：约 2400 条 vs B 期 909 条）见
[`docs/m13-plan.md`](docs/m13-plan.md) §10.6。

### 账目对齐：M13 A 期之后的数字重记

**没有代码改动**：这一笔只改文档，把 C/D 期与 A 期的数字按实测重记，并把 64 条
`Intl.DateTimeFormat` 失败的去向写死。

- **`intl402` 的分母从 1272 变成 3394**：M14 收口时 `Temporal` 还按 feature 跳过（2051 条），
  M13 A 期接上 `temporal` 编译期 feature 之后它们立即进入可运行集。通过数 958 → **991**，
  失败 314 → 2403，**百分比从 75% 掉到 29% 而引擎没变差**——这是「解锁跳过条目」第三次
  以同样方式改变聚合指标（前两次是 `flag:async` 与 `explicit-resource-management`）。
  所以两个套件的数字按 area 报，不报总百分比（`docs/test262-status.md` §2.1）。
- **C 期余下的 64 条 `DateTimeFormat` 失败逐条核实为 Temporal 用例**：头部全部带
  `features: [Temporal]`，包括三条名字里没有 "temporal" 的（`dangi-calendar-dates`、
  两条 `to-datetime-formattable-with-different-arg-kinds`）。它们测的是 `FormatDateTime`
  的 `IsTemporalObject`/`SameTemporalType` 分支，**记在 M13 的 B/D 期**，不在 M14 凑数
  （`docs/m14-plan.md` §5.6）。
- **D 期复验仍是 275/275**：`Collator` 64/64、`PluralRules` 52/52、`ListFormat` 80/80、
  `RelativeTimeFormat` 79/79，四个 area 都是 100%。
- **M13 A 期 537/538 = 99.8%**（门禁 95%）：root 3/3、`Now` 66/66、`toStringTag` 2/2、
  `Instant` 466/467。唯一失败是 `Instant/prototype/toLocaleString/return-string.js`，
  属 E 期。**`toZonedDateTimeISO` 的 19 条反而全过**，与开工时的预判相反——只做参数校验
  就够了（`docs/m13-plan.md` §10.6）。
- **失败的分布修正了 B/C 两期的相对大小**：实测 3528 条里 C 期约 2400 条、B 期 909 条，
  与计划里「B ~2000、C ~1800」方向相反——每个 `prototype` 方法的
  `roundingmode-*`/`smallestunit-*`/`relativeto-*` 矩阵才是大头。
- 两个主套件 `test/built-ins` **18406/18406**、`test/language` **23740/23740**，
  `scripts/test262-diff.py` 逐用例差分 **+0 / −0**；`scripts/check.sh` 全绿，
  `scripts/verify-claims.py` 30 个数字全部对得上。

### 交接文档与门禁：macOS 上 `check.sh` 第一次能绿

**没有引擎代码改动。** 一台从没编过 `intl` 的 macOS 机器上跑 `scripts/check.sh` 会红两次，
两次都是**环境在冒充 bug**；另外 `handoff.md` 停在 v0.17.48、`docs/compatibility.md` 还写着
`Intl`/`Temporal` "不在承诺里"。

- **`check-no-engine-deps.sh` 的 `*-sys` 断言按目标平台判**（native + linux + windows + apple，
  与宿主相同的 triple 只算一次）：`cc`/`bindgen`/`libc` 在哪个目标出现都仍然违规；`*-sys`
  跨**多于一个**目标跟随引擎才算违规，只在一个目标出现的**打印成 note 不失败**。
  实测 `core-foundation-sys ← iana-time-zone ← temporal_rs` 只在 apple 目标出现，linux 与
  windows 目标的闭包里没有任何 C 味道的依赖——同一棵树在 Linux 上绿、macOS 上红。
  判据的这处收窄写进 `docs/requirements.md` NFR-7 ② 与 `docs/m14-plan.md` §4.2，
  **收窄的是判据，不是把检查关掉**。已反证：把 `-p quickjs-host` 喂给同一条判定，`libc`
  立刻失败；`linux-raw-sys` / `windows-sys` 只报 note。
- **`verify-claims.py` 不再把环境错误报成计数器损坏。** `bytecode_counts()` 回
  `(counts, why)`，"cargo 没跑起来"（冷缓存 + `--offline`，引 cargo 自己的 `error:` 行并提示
  `cargo fetch`）与"跑了但计数文件没写"分开；此前后者那句
  `the counting in disasm_diff.rs is broken` 会把读者送进一个没问题的文件。
- **`verify-claims.py` 新增 17 个数字的断言（30 → 47）**：`docs/compatibility.md` 的承诺面表
  读回 `docs/api-surface.txt`——每 crate 的 promised/internal、合计、以及
  `#[non_exhaustive]` 的枚举数；表里少一行也算失败。加它是因为那张表**已经漂了三版**：
  还停在 v0.18.0 的 2768/1109 与六个 crate，而现在 **3941 promised / 1109 internal**、七个
  （`quickjs-intl` 整行缺失），`quickjs-pure` 那行 1524 → **1590**，
  `#[non_exhaustive]` 32 → **37**。
- **`docs/compatibility.md`**：`Intl` 与 `Temporal` 两条"不承诺"改成"**默认构建下**不承诺"，
  写清两个开关（编译期 feature + 运行期 `--experimental`）与现在的实测数字
  （`built-ins/Temporal` 2614/2637）；1.0 crate 表补上 `quickjs-intl`。
- **`docs/requirements.md`**：里程碑表里 `~~M13~~`/`~~M14~~` 两行还挂着「❌ 不做：4624 条用例，
  与"能嵌入使用"无关」，而 FR-9 从 v0.2 起就写着"已确认纳入范围"、两期都已做完大半。
  改成"2026-11-28 记过不做，已撤销"并指向计划；M15 那行的「编号跳过 M13/M14：那两位是已取消的」
  同步改成"当时已取消、后来重新排期"（README 早已是后一种说法，只有这份文档没跟上）。
- **`handoff.md`** 从 v0.17.48 补到 v0.22.0 + M13 A/B/C：头部（当前机器是 macOS、`main` 比
  `v0.22.0` 多 8 个提交未发版）、§1 目标口径（`test/language` 收口后改成按 M13/M14 分期门禁）、
  §2 数字与 v0.17.44 → `main` 的里程碑表、§3.1 已知缺口（`Temporal` 不再是缺口、
  `decorator` 20 条、跳过条数按 feature 不按路径）、§5.1 开箱动作（test262 空壳怎么现形、
  `rev-parse` 才是判据）、§6.5g 上面这两条 macOS 红灯、§7 文件索引（`m13-plan`/`m14-plan`/
  `api-surface.txt`/`crates/quickjs-intl`）、§9 与 §10/§11（当前 47 个数字、待办与已知遗留）。
- `check.sh` 在这台 macOS 上 **exit 0**（`m15-capi.sh` 四个模式仍 SKIPPED——它要 ELF，
  在 ubuntu CI 里真跑）。

## v0.22.0 — 2026-12-12

**M14 期 C 与 D：`Intl` 六个构造器全部落地，`Intl` 这一层到此收口。**

期 C —— **`Intl.DateTimeFormat` 从占位变成可用。** `intl402/DateTimeFormat`
138/180 → **179/180**（65 条 Temporal 用例依 M13 跳过，1 条要 `$262.createRealm`）；
`intl402/Intl/supportedValuesOf` 0/25 → **21/25**，余下 4 条要 `Collator`/`DisplayNames`/
`RelativeTimeFormat`。整个 `intl402` 通过数 464 → **664**。

期 D —— **`Collator` / `PluralRules` / `ListFormat` / `RelativeTimeFormat` 一次到位，
且四个 area 都是 100%**：`intl402/Collator` **64/64**、`PluralRules` 49/52 → **52/52**、
`ListFormat` 1/80 → **80/80**、`RelativeTimeFormat` 0/79 → **79/79**，新增 275 条。
同批把 `intl402` 里另外几条既有失败也修掉（`PluralRules` 的三条 `resolvedOptions`、
`NumberFormat` 的 `compactDisplay` 键序），`NumberFormat` 246/250 → **247/250**，
`Intl/supportedValuesOf` 21/25 → **22/25**。收尾时整个 `intl402` 通过数 664 → **958**，
两个主套件 `test/built-ins` **18406/18406**、`test/language` **23740/23740** 无回归。

### 五处「ICU4X 不做、规范要求」的改写

每一个都是实测出来的差，不是风格偏好，且**全部在 parts 层**做，`format` 与
`formatToParts` 因此不会给出不同的答案：

| 位置 | ICU4X 的回答 | ECMA-402 要的 |
|---|---|---|
| 弹性日段（`dayPeriod: "long"`） | `AM`/`PM`（`B` 骨架退化成 `a`） | `in the morning` / `noon` / `at night` |
| `de` `{weekday:"short", month:"long"}` | `Samstag`（整骨架被拉成列宽） | `Sa.` |
| `dateStyle: "short"` 的 `en-US` | `5/1/1886` | `5/1/86` |
| `rangeToParts` 的 `source` | 整侧都算该侧 | 两端相同的字段是 `shared` |
| `U+202F` | CLDR 44 在 `AM` 前写窄不换行空格 | 规范测试写 `U+0020` |

前两项读 `DayPeriodNamesV1`/`WeekdayNamesV1` 的**宽度属性**（3/4/5）；`en` 的弹性日段
ICU4X **没有规则数据**（`de`/`ja` 有），所以只有 `en` 用内置表——和 `digits.rs` 里
`SIMPLE_DIGITS` 同一个先例，理由写在 `names.rs` 的头注释里。

### `rangeToParts` 的 `shared` 不是「值相等」

§11.5.8 把两个时刻**逐字段**比较，相同的字段只输出一次、`source: "shared"`。ICU4X 的
`DateRangeFormatter` 做同样的选择，但把每一侧的所有 part 都标成该侧。于是
`Jan 3 – 5, 2019` 里的 `Jan` 与 `, 2019` 都成了 `startRange`/`endRange`。

判定「这是最大差模式还是回退模式」用的是**整串文本**：回退模式两侧各自打印完整的
`formatToParts`，最大差模式只打印不同的字段。判错的代价是 `1/3/2019 – 1/5/2019`
（回退：`month` 明明相同却必须报 `startRange`）与 `Jan 3 – 5, 2019`（最大差：`month`
必须报 `shared`）互斥——只有整串相等这一个判别式能分开它们。

农历还要一步：`en-u-ca-chinese` 的 range 骨架是公历 `M/d/y`，ICU4X 因此给 `year`，
而单时刻骨架给 `relatedYear`。part **类型**属于历法而非模式，所以按单时刻那一侧改回。

### `TimeZoneSpec` 与大小写

`resolvedOptions().timeZone` 报**规范化**后的写法而不是主标识符（`Asia/Calcutta` 保持
原样，`Etc/UTC`/`GMT` 也保持），但格式化必须用 ICU4X 的 CLDR 身份，否则两个别名会打印出
不同的时区名。`Intl.supportedValuesOf("timeZone")` 走 `IanaParserExtended` 的迭代，
要去掉 `Etc/GMT`——它是 UTC 的另一种拼法，`CanonicalizeTimeZoneName` 会把它折成 `UTC`，
而规范测试对**每一个**返回值跑 `isCanonicalizedStructurallyValidTimeZoneName`。

### `Intl.supportedValuesOf`

六个键里三个能真读数据（历法、数字系统、时区），三个必须写表（货币、单位、collation）：
ICU4X 的货币/单位 provider 按**模式**和**量纲类别**索引，不是按标识符，「哪些有数据」
迭代不出来。表在 `intl/available.rs`，注释写明了每张表的出处与它为什么是表。

### 期 D 的五处「ICU4X 不做、规范要求」的改写

| 位置 | ICU4X 的回答 | ECMA-402 要的 |
|---|---|---|
| 复数规则求值 | 按 UTS 35 顺序试类别，`c` 无符号 | 按 CLDR 字母序；`fr` 的 `e != 0..5` 要带符号的指数 |
| `resolvedOptions` 的数字槽 | 把默认 `minimumSignificantDigits` 也报出来 | 默认必须是 `undefined`，只放 `[[RoundingType]]` 那一对 |
| `ListFormat` 的 `options` | `ToObject` | `GetOptionsObject`：`new Intl.ListFormat([], true)` 必须是 `TypeError` |
| `RelativeTimeFormat` 的 `options` | `GetOptionsObject` | 仍是 `ToObject`（§17.1.1）：包装原始值并沿原型链找 `style`/`numeric` |
| `RelativeTimeFormat` 的数 | `DecimalFormatter` 保留全部数字、忽略 `-u-nu-arab` | 过 `[[NumberFormat]]`：默认 0..3 位小数 + 该 locale 的编号系统 |

第一条是本版唯一一处**自己求值**：`plural_data.rs` 由 `tools/gen_plural_data.py` 生成，
`plural.rs` 按 CLDR 的字母序试类别。不这么做的话 `5E-1` 在 `fr` 下会答 `one` 而不是
`many`——ICU4X 用无符号的 `c` 表示指数，写不出 `e != 0..5`。

第三条与第四条是两个相邻构造器**故意不同**的选项门，各自的测试都写成对另一种取法的
反例。最后一条还捎带上 `-0`：`numeric:"auto"` 下 ℝ(-0) 就是 0，所以
`format(-0, "second")` 是 `"now"`——先按 `rounded_digits` 定位数，再回填符号。

### `formatToParts` 的切分：两处都在 parts 层做

`ListFormat` 的 `FormattedList` 会给未使用的模式槽写空 literal，零宽片段必须丢弃
（否则 `["foo","bar"]` 出 5 个片段）；`RelativeTimeFormat` 的 decimal 片段内先外后序，
按「先到先得」逐字节归类即得 ECMA-402 的 `integer`/`group`/`decimal`/`fraction` 分区。

### `intl402` 余下的 314 条是哪五处

| 缺口 | 条数 |
|---|---|
| `Intl.DurationFormat`（proposal，不在任何一期计划里） | 104 |
| `Intl.Segmenter`（分词要 CLDR 的段边界数据） | 77 |
| `Intl.Locale` 的七个 `getX`（`Locale-info`，要 CLDR 周/时区/文字数据） | 67 |
| `Intl.DisplayNames`（要 CLDR 的语言/地区/货币显示名） | 52 |
| 其余（`formatRange` 的真算法 4、`$262.createRealm` 11、`localeCompare` 3 等） | 14 |

这五处都不在 `m14-plan.md` 的 C/D 期范围里，也不是 `Intl` 六个构造器的残缺：四个构造器
（`NumberFormat`/`DateTimeFormat`/`Collator`/`PluralRules`）只剩 `formatRange` 这一类
明确的算法缺口，`ListFormat`/`RelativeTimeFormat` 100%。

## v0.21.0 — 2026-12-11

**`NumberFormat` 从占位变成可用。** `intl402/NumberFormat` 2/250 → **246/250**，
`intl402/Number` 5/7 → **7/7**，`intl402/BigInt` 6/11 → **11/11**。

整个 `test/intl402`（`QJS_EXPERIMENTAL=1`，`--features intl`）通过数 412 → **464**，
失败 860 → 808，`Temporal` 的 2133 条照旧跳过；`test/built-ins` **18406/18406**、
`test/language` **23740/23740** 无回归。

### 一把尺子：`Dec`

`quickjs-intl/src/intl/number/format.rs` 的 `Dec` 是精确十进制：`from_f64` 展开一个 double
的**精确**二进制值，`from_decimal_str` 直读数字串。整条舍入管线（`to_raw_fixed`、
`to_raw_precision`、`round_increment`、`significant_to_fixed`）都在它上面，没有一步经过
浮点。这让同一个数值在三条入口上给出同一个答案：

| 入口 | 取数 | 为什么必须这样 |
|---|---|---|
| `format(number)` | `f64` 的精确展开 | `12344501000000000000000000000000000` 作为 double 是 `…487815444678311936`，`Number/…/returns-same-results-as-NumberFormat.js` 就此比对 |
| `format(bigint)` / `BigInt.toLocaleString` | BigInt 的十进制串 | 超过 2^53 仍须精确，`90071992547409910n` 不能是 `…904` |
| `format(string)` | 数字串直读 | `ToIntlMathematicalValue` 把 String 解析成数学值，`"123.44501"` 就是 `123.44501` |

第三条一次拿下 13 条：`format-fraction-digits*.js` 全套输入都是字符串。

### 三处 `CLDR` 数据，不是三处硬编码

- **percent**：`%` 贴不贴数字、用哪种空格都由 CLDR 的 percent pattern 决定。`de` 是
  `"50\u{00A0}%"`，`ar` 还带 bidi 标记。新增 `number/percent.rs` 读 `DecimalPercentV1`。
- **currencySign: "accounting"**：读 accounting pattern。`en` 是 `($987.00)`；**`de` 没有
  accounting pattern**，UTS #35 要求回退到标准负数形式，于是是 `-987,00 €`。硬编码括号会让
  `signDisplay-currency-de-DE.js` 全红。
- **compact notation**：除数和后缀都是数据（`en` 是 `988M`，`de` 是 `988 Mio.`，`ja` 是
  `9.9万`），委托给 ICU4X 的 `CompactDecimalFormatter`。为此在 `Cargo.toml` 开了 `unstable`
  ——它拉入 `icu_experimental`，但**没有任何 C 依赖**（`cc`/`bindgen`/`libc`/`*-sys` 全部
  缺席），NFR-7 不受影响。

### `style: "unit"`

`unit` 选项与 `unitDisplay` 接上 `icu` 的 measure 数据：名字是 CLDR 的，不是拼的
(`en` 的 `"km/h"` / `"kilometers per hour"`，`zh-TW` 的 `"公里/小時"`，`de` 的
`"km pro Stunde"`)。复合单位用 CLDR 自己的 `per` 模式组装（`"{0}/{1}"` short、
`"{0} per {1}"` long、`zh-TW` 的 `"每{1} {0}"`），**分子取所请求宽度、分母取同一宽度**，
两边都带 `unitPattern-count-*` 的复数形。44 个 sanctioned 简单单位与 `-per-` 组合全部覆盖。

`IsWellFormedUnitIdentifier` 按规范的 sanctioned 表做**成员判定**而不是语法判定：
`icu` 的解析器接受 `"acre-foot"`，规范不 sanction 它，`units-invalid.js` 要求 `RangeError`。

### 单位名的宽度选择：三个 marker，两种「同名即降级」

`icu` 的 measure 数据分成 `Core`/`Extended`/`Outlier` **三个 CLDR marker**，每个 marker 各有
`short`/`narrow`/`long`，而它们的「同名」意味着完全不同的东西：

| 宽度 | 规则 | 为什么 |
|---|---|---|
| `short` | 第一个有该单位的 marker，`Core` 优先 | `Core` 是 locale 自己的偏好，`en` 要 `"fl oz"` 而不是 `Extended` 的 `"fl oz US"` |
| `narrow` | 优先与数字**紧贴**（无分隔符）的那个 | narrow 数据不写空格（`"@@N@@km"`），还带空格的是 short 名换了身衣服 |
| `long` | 拒绝与 short **拼写相同**的那个 | `en` 的 `long-kilometer` `Core` 条目就是 short 的 `"km"`，真名在 `Extended` 的 `"kilometers"` |

第三条修掉了上一版记在这里的「残余偏差」：`en-US long` 从 `"km per hour"` 变成
`"kilometers per hour"`，`unit-de-DE`/`unit-en-US` 那批逐字符断言就此对上。`Extended` 优先
对 length 之外同样成立（`de` 的 `"Kilometer"`、`ja` 的 `"キロメートル"` 都在 `Extended`）。

### 复合单位的两侧、速度前缀、分母覆盖

CLDR 的 `per` 模式可以**两头都放文字**：`ja` 长写 `"時速 987 キロメートル"`、`zh-TW`
`"每小時 987 公里"`，所以 affix 模型是一个 `prefix` 加一个 `suffix`，不是「文本 + 位置标志」。
负极值时符号落在**前缀之后**（`"時速 -987 キロメートル"`），而货币符号仍在最外面
（`"-$3.00"`）——`apply_sign` 因此按 parts 找插入点，`formatToParts` 与 `format` 拼回来永远一致。

两处是 CLDR 的**显式复合条目**，不是通用拼装能推出来的，按 icu4x 没编进表的粒度列成小表：

- 速度单位：`ja`/`ko` 长写用 `時速`/`秒速`（`"시속 987킬로미터"`）而不是通用的 `"…毎…"`；
- `ko` 的分母：`duration-hour` 的 narrow 名是 `"시간"`，但 CLDR 的 `speed-kilometer-per-hour`
  写 `"{0}km/h"`，所以 `hour → "h"`、`second → "s"`（`unit-ko-KR.js` 逐字符钉住）。

`bit`/`kilobyte` 这类数字单位在随包数据里没有 measure 分类，按 §15.5.1 回退到 **unit
identifier 本身**——`format/units.js` 对每个 sanctioned 单位断言的就是「输出与纯数字不同」。

`percent` 是另一处特殊：CLDR 把它放在 `percentPatterns`（当符号用），长写单词没有随包数据。
short/narrow 用 CLDR 的 `%` 与它自己的空格（`de` 是 `"50\u{00A0}%"`），long 目前只有
`en`/`de`/`ja` 三个词条（`formatToParts/percent-en-US.js` 要 `unit: "percent"`），其余 locale
回退到符号——见文末「已知缺口」。

### `roundingIncrement` 的格点

`roundingIncrement` 之前只在不越格时生效：值的小数位超过 `maximumFractionDigits` 时
(`1.025` 对上 `max: 1`)，舍入整个退回普通小数舍入，增量被忽略。现在按增量自己的格点
取整——把值和增量按同一 `10^k` 放大，再走同一个 quotient/remainder 判定。
`format-rounding-increment-*.js` 六条转绿（`1.25`@2 → `1.2`，`1.035`@2 → `1.04`）。

### 选项校验

`Intl.NumberFormat` 之前对一批非法输入静默通过，现在按 §15.5.1 抛：

- `{style: "currency"}` 缺 `currency` → `TypeError`；`currency: "ßP"` 不是
  `IsWellFormedCurrencyCode`（三个 ASCII 字母）→ `TypeError`；
- `roundingIncrement` 必须是 `1..=5000` 的整数、整除 `10^maximumFractionDigits`、
  且只能与 `roundingPriority: "auto"` 加分数位舍入搭配（与有效位舍入搭配是 `TypeError`）；
- `SetNumberFormatUnitOptions` 的读取顺序是**可观察的**：`currency` 先于 `unit` 读并校验，
  所以 `{style: "unit", currency: "test"}` 是 `RangeError`（币种格式非法），
  而 `{style: "currency", unit: "test"}` 是 `TypeError`（没给币种）；
- 数字类选项越界（`maximumSignificantDigits: 0`、`maximumFractionDigits: 99`、
  `minimumIntegerDigits: 22`）→ `RangeError`；`null` 经 `ToNumber` 变 `0`，同样是 `RangeError`；
- `useGrouping` 的完整语义：三个字符串回显、`true`→`"always"`、`false`/`0`/`""`/`null`→`false`、
  小写 `"true"`/`"false"`→`"auto"`、其余字符串→`RangeError`。

`throws-same-exceptions-as-NumberFormat.js` 要求 `toLocaleString` 与构造器抛**同类**异常，
所以 `Number`/`BigInt` 的 `toLocaleString` 现在共用同一条选项读取路径。

### 其它

- `signDisplay` 五种模式逐条对上；`minimumIntegerDigits` 的补零发生在分组**之前**
  （`705` 最少 5 位是 `"00,705"`）；`formatToParts` 的 `currency`/`compact`/
  `exponentSeparator`/`exponentMinusSign`/`exponentInteger` 是独立 part 类型。
- `±Infinity`/`NaN` 也走格式化器（带 affix、按 locale 本地化）。
- `resolvedOptions().useGrouping` 不再回显原值，货币本位小数位读已解析的 `digits`。

### `formatToParts` 的三处分段

parts 不是 `format` 的字符串再切一刀，它有自己的构成规则，三处只有对照 CLDR 才看得出来：

- **compact 后缀前的空白是 `literal`**：`en` 是 `988`+`" "`+`988 million` 的 `compact` 部分，
  `de` 是 `"988\u{00A0}Mio."`（不换行空格）。按 `char::is_whitespace` 找边界，两种空格都算；
  上一版只认 `' '`，`notation-compact-de-DE.js` 因此多出一个含空格的 `compact` part。
- **单位的前缀是独立 `unit` part**：`"時速 -987 キロメートル"` 分成
  `unit(時速)`/`literal`/`minusSign`/`integer`/`literal`/`unit(キロメートル)`。
- **符号按 slot 插入而不是永远第 0 个**：见上面复合单位那节。

### 遗留构造器：`Intl` 的 `[[FallbackSymbol]]`

`Intl.NumberFormat.call(obj)` 在 ES6 之前的 API 上是「就地重新初始化一个实例」。
Annex 的 `ChainNumberFormat` 把新实例挂在 `%Intl%.[[FallbackSymbol]]` 上再返回**接收者本身**，
`UnwrapNumberFormat` 在 `format`/`resolvedOptions` 里沿这一个符号往下走一层：

- 符号是**普通符号**，描述 `"IntlLegacyConstructedSymbol"`，`Object.getOwnPropertySymbols`
  能看见它、`property.js` 会读它的 `description`——所以不能用引擎的隐藏槽符号；
- 属性是 `{writable: false, enumerable: false, configurable: false}`，重复 chain 抛 `TypeError`；
- unwrap 是一次真的 `Get`，proxy 接收者因此会**经过自己的 `get` 陷阱**
  （`intl-legacy-constructed-symbol-on-unwrap.js` 断言陷阱看到的键就是这个符号）。

三条 `NumberFormat/intl-legacy-*` 全绿。`Interp` 为此多了两件小东西：`Realm` 上的
`intl_fallback_symbol`（惰性创建）与 `has_prototype_in_chain`（`ChainNumberFormat` 的
`? OrdinaryHasInstance(%Intl.NumberFormat%, this)`，`[[GetPrototypeOf]]` 逐步走，proxy 走自己那条链）。

### 已知缺口：`formatRange`、`Collator`、`Locale-info`

`NumberFormat` 余下 4 条，都不是「某个 locale 的拼写没对上」：

| 用例 | 要什么 |
|---|---|
| `formatRange/en-US`、`formatRange/pt-PT`、`formatRangeToParts/en-US` | `formatRange` 本体还在占位：要按 CLDR 的 `rangePatterns` 合并两端的 affix（`$3 – $5` 的 `$` 只写一次，`~$3` 用 `approximately`，`+$2.90–3.10` 只留一个 `+`），`formatToParts` 还要 `source: "startRange"/"endRange"/"shared"` |
| `this-value-ignored` | 要 `Intl.Collator`：它遍历全部 Intl 构造器，`Collator` 不在就是 `TypeError` |

`intl402/Locale/prototype/getNumberingSystems/unsupported-defaults-to-latn.js` 现在**新进失败**，
但那是被遮住的：它开头用 `supportedLocalesOf` 筛掉「被错误声明为支持」的 locale（`und`/`tlh`/
`qfz`）；`supportedLocalesOf` 之前不筛，整段循环 `continue`，于是它假绿。筛对之后它走到
`getNumberingSystems`（`Intl.Locale-info`，属后续数据期），抛 `TypeError`。这一条算 **Locale
的账，不是 NumberFormat 的回归**，也正因为 `supportedLocalesOf` 对了，`Intl/getCanonicalLocales`
的两条也跟着转绿。

### 顺带修掉两处二次复杂度

`test/built-ins` 的两条 `TypedArray/copyWithin/*-detached.js` 一直在 10 s deadline 附近抖动
（两次连跑得到 18404 和 18403）。不是 flake，是**真的超时**：

1. `new TypedArray(数组)` 走 `@@iterator`，逐个元素跑 JS 迭代器协议，≈0.5 µs/元素。
   `testTypedArray.js` 每个用例建 108 个 10000 元素源，于是单条用例 8 s、两条（严格 +
   非严格各一遍）16 s。现在，当 `@@iterator` 仍是内建 `Array.prototype.values` **且**
   `%ArrayIteratorPrototype%.next` 未被改动时，dense 数组直接取元素——两个条件都必须查，
   因为 `ctors/object-arg/iterated-array-with-modified-array-iterator` 正是只改 `next`。
2. 普通对象的属性表是 `Vec`，每次查找线性扫描。`makeArrayLike` 造的
   `{length: 10000, 0: …}` 逐索引 `get_property` 是 O(n²)，一次 6 s。新增
   `JsObject::indexed_data_snapshot`，一次遍历取出全部整数键；访问器或缺失的索引返回
   `None`，回退到逐索引 `get_property`（getter 必须真的被调用）。

结果：`test/built-ins` **18406/18406**、`test/language` **23740/23740**，两条超时用例
变成正常通过。

## v0.20.1 — 2026-12-09

**A 期清单里漏掉的两项补上，外加两个真 bug。** 无新增格式化器，`intl402` 的其余失败项
仍全部指向 `NumberFormat`/`DateTimeFormat`/`Collator`（B/C/D 期）。

### 两个 bug

1. **`BigInt.prototype.toLocaleString` 把第一个参数当成 `radix`。** 它直接复用了
   `to_string`，于是 `(123n).toLocaleString("de-DE")` 抛
   `RangeError: radix must be between 2 and 36`。`toLocaleString` 的参数是
   `locales`/`options`，即便在没有 `Intl` 的构建里也**不是** radix——`Number` 侧早就是对的，
   `BigInt` 侧一直是错的。
2. **`toLocaleLowerCase`/`toLocaleUpperCase` 被当成 locale 无关。** 它们被别名到
   `toLowerCase`/`toUpperCase`，注释还说「§22.1.3.24 要求按 locale 无关映射」——那一条是
   **`toLowerCase` 的**。`toLocale*` 走 `DefaultCaseConversion`，要读 `SpecialCasing.txt` 的
   **条件映射**，按语言键控：
   - `tr`/`az`：`I`→`ı`（U+0131）、`İ`→`i`，且 `I` 后的组合点被**删掉**；
   - `lt`：小写 `I`/`J`/`Į` 时在后面**插入**组合点（U+0307）；
   - 还有希腊语词尾 sigma 的上下文规则。

   三条 `special_casing_{Turkish,Azeri,Lithuanian}.js` 就是因为这个全红。

### 新增 `quickjs-intl/src/intl/casemap.rs`

薄适配层，不是第二张 SpecialCasing 表——ICU4X 的 `CaseMapper::lowercase(src, langid)` 文档
写明「context and language sensitive」，条件映射它全有。三个单测逐条对上 test262 那三个文件
的断言，另有一个「无语言 == 无条件映射」的不变量测试。

`icu::casemap` 的数据本来就被 `icu` 元 crate 拉着（`compiled_data` 全量编译），所以**体积
零增长**，不需要重新算 §5 的预算。

### 实测变化

| 套件 | 之前 | 现在 |
|---|---|---|
| `intl402/String` | 8/19 | **16/19** |
| `intl402/BigInt` | 6/11 | 6/11（余 5 条都要 `NumberFormat` 的分组） |
| `test/built-ins` | 18406/18406 | 18406/18406 |
| `test/language` | 23740/23740 | 23740/23740 |

`intl402/String` 余下 3 条全部是 `localeCompare` 要真 `Intl.Collator`；`Date`/`Number`/
`FallbackSymbol`/`Array` 的余项同理。A 期能做的都做完了。

## v0.20.0 — 2026-12-09

**M14 期 A：`Intl` 与 `Intl.Locale` 真正可用。** `qjs --experimental` 下
`typeof Intl === "object"`，`Intl.getCanonicalLocales` 与 `new Intl.Locale(...)` 的完整访问器
面、`maximize`/`minimize`、选项解析全部落地。

### 实测（`QJS_EXPERIMENTAL=1`，`--features intl`）

| 目录 | 通过 | 说明 |
|---|---|---|
| `intl402/Locale` | **121/189** | 余下 68 条全是 `Intl.Locale-info` 的七个 `getX` 方法，需要 CLDR 周/时区/文字数据，属后续数据期 |
| `intl402/Intl/getCanonicalLocales` | **34/38** | 余 4 条是 `-t-` transformed-ext 与 Proxy `has` 细节 |
| `intl402/Intl`（含 `supportedValuesOf`） | 36/66 | `supportedValuesOf` 的 25 条需要真实 CLDR 列表，未做 |
| `test/built-ins` | **18406/18406** | 无回归 |
| `test/language` | **23740/23740** | 无回归 |

零条用例是「改了期望值让它过」——所有断言都按 test262 原文修正实现。

### 落地的行为

- `Intl` 命名空间对象：`Symbol.toStringTag` 为 `"Intl"`、`getCanonicalLocales`、
  `supportedLocalesOf`（结构化回答，见下）、`Locale`。
- `Intl.Locale` 构造器：必须 `new`（`Intl.Locale("en")` 抛 `TypeError`）、`tag` 必须是
  String 或 Object、接受另一个 `Intl.Locale`（读其内部槽）、`OrdinaryCreateFromConstructor`
  取 `new.target.prototype`（`class X extends Intl.Locale` 可用）。
- 全部选项：`language`/`script`/`region`/`variants`/`calendar`/`collation`/`hourCycle`/
  `caseFirst`/`numeric`/`numberingSystem`/`firstDayOfWeek`，读取顺序按
  `constructor-getter-order.js`（`numeric` 在 `numberingSystem` **之前**）。
- 全部访问器 + `toString`/`maximize`/`minimize`（后两者返回**新的 `Intl.Locale`**，不是字符串）。

### 三处只有实测才会发现的坑

1. **`numeric` 用 `ToString` 判真值，不是 `ToBoolean`。** `{numeric: "false"}` 是 **true**
   （非空字符串），`{numeric: 0.5}` 是 true，只有 `false`/`null`/`0`/缺省是 false。
2. **`maximize("und")` 在 ICU4X 里不变。** `und-AT` → `de-Latn-AT`、`und-Thai` → `th-Thai-TH`
   都对，但裸 `und` 与未列区域（`und-150`、`und-AQ`）会原样返回；ECMA-402 要求 `und` 恒被替换，
   因此只对**残留的** `und` 用 `en` 重试（顺序反了会把 ICU4X 已答对的那些弄坏）。
3. **`LocaleExpander::new_common()` 的数据不够。** `jbo` → `jbo-Latn-001`、`aae` → `aae-Latn-IT`
   都需要 `new_extended()`；这也是 canonicalizer 用的同一份数据，两边因此不会打架。

### `quickjs-intl` 的两处修正

- 删掉了 `LocaleError::Unsupported`。它原本用来表达「`und` 良构但不可规范化」，而这条规则
  **不存在**：`unicode-ext-canonicalize-*.js` 全部以 `und` 起头（`und-u-ca-ethiopic-amete-alem`
  必须规范成 `und-u-ca-ethioaa`）。这个臆造的变体让 8 个文件变成 `RangeError`。
- `maximize`/`minimize` 改用 `LocaleExpander::new_extended()`；`keywords()` 返回解析器给的
  快照而不是重切字符串——手工按 `-` 切开会把多子标签值 `ca-islamic-civil` 切坏成
  `islamic` + 误认 `civil` 为下一个键。

### `supportedLocalesOf` 的判据

回答「结构上可支持」，不是「本构建恰好带了数据」。理由：调用方拿这个答案挑 locale，
返回空表会让它降级到一个本可工作的路径——那同样是假的安全，只是方向相反。期 B–E 里若某个
格式化器确实服务不了某 locale，再收窄。

### 接线

- `quickjs-cli` 新增 `intl`/`temporal` feature（转给 `quickjs-pure`）。此前
  `--features quickjs-pure/intl` 看着该 work 却静默无效，因为 `--features` 只认被选中包的 feature。
- `--experimental` 现在**在 `Context` 创建后立刻**读取，早于任何会物化解释器的调用
  （`mount_std_and_os` 就会）。晚一步的话 realm 已经建好、`Intl` 已经缺席。
- test262 runner 支持 `QJS_EXPERIMENTAL=1`，默认不传，好让 `built-ins`/`language` 继续测
  与默认构建相同的二进制。

## v0.19.0 — 2026-12-09

**M14 期 0：`Intl` 进入范围，先落的是地基而不是功能。四个改动，零条 test262 变化。**

这一版没有新增任何 ECMA-402 行为——`typeof Intl` 在两个构建里都还是 `undefined`。它落的是
`docs/m14-plan.md` 的期 0：让后面五个期有地方落、有断言守、有开关可开。版本号从 0.18 到
0.19 是因为 **MSRV 变了**（1.85 → 1.100），那是一个面向使用者的边界。

### 更正：参考实现是有 `Intl` 的

README 与 `requirements.md` 里「`Intl` 不做」这条结论，理由写的是「C 版默认构建里
`Intl`/`Temporal` 也是 `undefined`」。**这句话没跑过**：`Makefile:47` 是
`CONFIG_TEMPORAL_INTL=y`，`intl/` 目录 51515 行 C，`--experimental` 只是运行期开关。

```
$ oracle/quickjs-master/qjs -e 'print(typeof Intl)'
undefined
$ oracle/quickjs-master/qjs --experimental -e 'print(new Intl.NumberFormat("de-DE").format(1234.5))'
1.234,5
```

于是「差距」一直存在而且被算错了：`test/intl402` 的 3405 条（Intl 本体 1354、Temporal 2051）
从来没进过基线——本地 checkout 是 sparse 的，只拉了 `test/built-ins` 与 `test/language`。
改判依据与两个上限（Intl ≥1343、Temporal 6675）逐年逐条列在
[`docs/m14-plan.md`](docs/m14-plan.md) 与 [`docs/m13-plan.md`](docs/m13-plan.md)。

### 1. `MSRV 1.85 → 1.100`

**两步，两个不同的理由。**

第一步是**下限**：`icu` 2.4 与 `temporal_rs` 都是 edition 2024 / rustc ≥ 1.88，所以 M14
一进范围，1.85 就守不住了。第二步是**项目口径**：按作者其它项目统一抬到 **1.100**，只维护
一个 MSRV。第二步高于依赖要求，是选择不是约束——代价写进 NFR-12：低于 1.100 的工具链不再
能构建。`Cargo.toml` 的 `rust-version`、NFR-12、CHANGELOG 三处一致。

CI 里加了 `msrv` job（ubuntu + windows），用 `toolchain: "1.100"` **钉死**而不是 `@stable`：
`@stable` 是个会动的标签，而它恰好等于 MSRV 这件事只在抬 MSRV 当天成立。没有这个 job，
NFR-12 就是想验证却没有验证的那类承诺。

**连带的、不显眼但必须做的事**：clippy 的**判断基准随 `rust-version` 上移**，于是新稳定
语法的 lint 会让既有代码变成错误——这不是噪声，是抬 MSRV 的真实成本：

| lint | 数量 | 处理 |
|---|---|---|
| `collapsible_if`（`if let … && …` 在 1.88 稳定） | 30 处 | 机械合并，逐个看过 diff；`cargo clippy --fix` 之后 `cargo fmt` |
| `chunks_exact_to_as_chunks`（`as_chunks` 在 1.88 稳定） | 1 处 | `base64::encode` 换 `as_chunks::<3>()`，三个下标顺带静态可证不越界 |
| `nonnull_unchecked_on_box_ptr`（`Box::into_non_null` 在 1.89 稳定） | 1 处 | **去掉一个 `unsafe` 块**：`NonNull::new_unchecked(Box::into_raw(..))` 的非空断言从 `// SAFETY:` 注释变成编译器的保证，`quickjs-gc` 在 NFR-6 白名单上，少一个块是净收益 |
| `manual_pattern_char_comparison` | 1 处 | 新代码，`find(['-','_'])` |

全部语义不变；`cargo test --workspace` 938 条与改前相同。

### 2. 新 crate `quickjs-intl`（骨架 + 两个真实操作，**依赖默认关**）

```
crates/quickjs-intl   --features intl      → icu 2.4 (ICU4X, compiled_data)
                      --features temporal  → temporal_rs 0.2
                      (无 feature)         → 空 rlib，空依赖树
```

这是全工作区**唯一**允许引第三方非宿主代码的地方，因此两条约束都写在
`scripts/check-no-engine-deps.sh` 里而不只是注释里。

`intl` 与 `temporal` 是**独立**的 feature，不是一个大开关：`built-ins/Temporal` 的 4626 条
只要 `temporal`，而 `intl402/Temporal` 里 `toLocaleString` 那批要两者同时开。
`temporal_rs` 内部依赖同一版 6 个 `icu_*`，两者同 crate 声明时 `Cargo.lock` 里
`icu_calendar` 只有一份，不重复编译。

**两个 crate 是分层，不是二选一**：`temporal_rs` 管语义（历法换算、时区、舍入、差值），
`icu` 管 locale 数据与格式化。实测体积 `baseline 332 KB → icu 全量 2.89 MB → 再加
temporal_rs 3.30 MB`，重叠只省 41,784 字节——所以接了 Intl 之后 Temporal 的边际成本仍是
**+458 KB**。`Temporal` 的 `toLocaleString` 就是两者的接缝。细节在
[`docs/m14-plan.md`](docs/m14-plan.md) §6.5。

模块里先落的是**两个真实操作**，不是空壳。空壳看着无害，但对任何 locale 都答
`"1,234.5"` 的桩，通过的用例会比它应得的多，而失败的会被它挡住：

* **`intl::locale` — `CanonicalizeUnicodeLocaleId`。** ECMA-402 每个入口的第一步
  （`Intl.getCanonicalLocales`、`resolvedOptions().locale`、`Locale.prototype.toString`、
  `supportedLocalesOf`），所以它是一处而不是五处。ICU4X 做 BCP 47 解析与大小写规范化
  （`de-de`→`de-DE`、`zh-hant-tw`→`zh-Hant-TW`），但它有两件事**故意不管**，而两件都是
  ECMA-402 而非 BCP 47 的要求：`language == "und"` 必须抛（ICU4X 照收照还），祖父标签
  如 `i-klingon` 的规范形是 `tlh` 而我们不需要那张表——ICU4X 直接拒绝，答案等价。
  错误因此是**枚举**而不是 `()`：`Intl.getCanonicalLocales` 对两种都抛 `RangeError`，
  但 `new Intl.NumberFormat(locale)` 要区分「良构但不支持」（回落）与「畸形」（抛）。
* **`temporal::instant` — `Instant`。** `Temporal` 里唯一纯 UTC 算术的类型，所以是
  `temporal_rs` 能独立接线的最小一块，也是 M13 A 期 533 条的地基。常量 `MAX_EPOCH_MILLISECONDS`
  是 `8.64e15`（±10^8 天，与 `Date` 同界，所以 `Date.prototype.toTemporalInstant` 不会失败）；
  `epochMilliseconds` 按规范**截断**而不是四舍五入；`toString` 恒 UTC 带 `Z`，小数秒按
  `precision: "auto"` 只在非零时出现。越界是 `Err` 不是 panic（NFR-5）。

两者都**不是** JS 可见面：构造函数、原型、参数强制转换是绑定层，需要引擎的 `Value`，
在依赖边界的另一侧。这也是为什么 `quickjs-pure` 里目前没有一个 `use quickjs_intl::…`
——cargo 的 `unused_dependencies` 因此会响，而它响得对。抑制用的是
`[lints.cargo] unused_dependencies = "allow"`，带一句写死的移除条件（A 期加上第一处
`use quickjs_intl::…` 时就删掉这张表），而不是删依赖：feature 接线本身值得先被评审。

### 3. NFR-7 改判据：从「引擎零依赖」到三条可分别验证的规则

「引擎 crate 零第三方依赖」在 ECMA-402 进入范围后不再成立——`Intl` 要 CLDR 数据，
`Temporal` 要 tzdata，参考实现自己也是 vendor 1.13 MB 生成数据。与其删掉需求，换成三条：

| | 规则 | 怎么验 |
|---|---|---|
| ① | 核心四 crate（`gc`/`parse`/`compile`/`regexp`）闭包仍为空 | `cargo tree` |
| ② | **引擎侧传递闭包里不得出现** `cc`/`bindgen`/`*-sys`/`libc` | 对 `quickjs-pure` 的**每种 feature 组合**各查一遍 |
| ③ | 可选 feature 默认关：`quickjs-intl` 无 feature 时闭包为空 | `cargo tree` |

②**比原规则更强**，不是放宽：原规则只看顶层 `Cargo.toml`，一个自己拉 `libc` 的 `-sys`
在闭包里是隐形的。**做过反证**：把 `quickjs-intl` 的 `default` 改成 `["intl"]`，脚本以
exit 1 失败并指出是哪条规则。

### 4. `--experimental` 从死代码接线

这个选项**被解析、被写进 `--help`、被存进 `Opts`，然后没有任何人读它**——和
`-T`（v0.17.45 前）、`--no-unhandled-rejection`（v0.17.47 前）是同一种错法。

现在它经 `Context::set_experimental` 到达引擎。被拆成两个问题：
**「编译进来了吗」**（`quickjs_pure::intl_support`，编译期已知）与**「打开了吗」**
（运行期开关）。这正是参考实现的形状：`CONFIG_TEMPORAL_INTL=y` 把代码编进去，
`--experimental` 才让它可见。合成一个 `cfg!` 会让 `--experimental` 看起来什么也没做。

无 feature 的构建里它是**空操作而不是错误**，与 `CONFIG_TEMPORAL_INTL=n` 的参考构建一致。

`crates/quickjs-cli/tests/experimental.rs` 8 条用例：开关被接受、`--help` 那行还在、两个
namespace 默认 `undefined`、带开关也仍 `undefined`（期 0 没有可装的东西，这条会随 A 期翻转）、
与参考在不带开关时逐字一致、开关不改变普通脚本行为、重复传两次结果不变、`-x` 不被当作它。

### test262：一行没变

`test/built-ins` **18406/18406**（100.0%），5490 unsupported，与 v0.18.1 相同。这是对的：
期 0 不暴露任何新行为。`cargo test --workspace` 938 条全绿，`scripts/check.sh` exit 0。

### 还没做

`Intl` / `Temporal` 的**任何** JS 可见面。A–F 期见
[`docs/m14-plan.md`](docs/m14-plan.md) §5。`JS_AddIntrinsicIntl` / `JS_AddIntrinsicTemporal`
仍答 `-1`（那是 M14 F 期与 M13 的事，`crates/quickjs-capi/tests/symbols.rs` 里那两行断言
继续有效）。

## v0.18.1 — 2026-12-09

**不可变 `ArrayBuffer` 提案整族实现：`test/built-ins` 18351 → 18406，`test/language` 不动。**

跳过表里那一行 `feature:immutable-arraybuffer` 一直挡着 55 条用例，而它挡着的是**两件事**：
三个属性不存在（`ArrayBuffer.prototype.immutable`、`sliceToImmutable`、`transferToImmutable`），
以及 `IsImmutableBuffer` 的九处拒绝全不存在。一行 feature 让 55 条既不算通过也不算失败，
读起来像"一个我们不做提案"——和 `uint8array-base64`、`await-dictionary` 是同一种错法。

### 三个属性

`BufferStorage` 多一个 `immutable` 标志（以及 `BufferStorage::immutable(bytes)`，它把
`max_byte_length` 钉成 `None`：不可变的 buffer 是构造上定长的，不是碰巧）。
`transferToImmutable` 走的是已有的 `ArrayBufferCopyAndDetach`，只是第三个参数是
`~immutable~` 而不是 `preserveResizability` —— 这就是 `TransferMode` 为什么是枚举而不是
布尔。`sliceToImmutable` 则**故意不是** `buffer_slice` 加一个 flag：它没有
`SpeciesConstructor`，而且长度要读**两次**（转换前定界、转换后再读一次，缩小了就
`RangeError`）。

### 九个拒绝点：位置就是语义

难的从来不是加拒绝，是**每个拒绝相对 `ToIndex`/`ToNumber` 的位置**，而这个位置可观察：

| 路径 | 拒绝在 | 用例怎么看见 |
|---|---|---|
| `DataView.prototype.set*` | `ToIndex(offset)` **之前** | 参数读取日志必须是 `[]` |
| `resize(newLength)` | `ToIndex(newLength)` **之前** | 同上 |
| `transfer`/`transferToImmutable` | 转换**之后** | `valueOf` 里 detach 源仍然要跑 |
| `sliceToImmutable` | 转换**之前**（先查槽） | 日志 `[]` |
| `TypedArray.prototype.set`/`fill`/`copyWithin`/`sort` | 参数转换之前 | `valueOf` 不跑 |
| `setFromBase64`/`setFromHex` | 参数读取之前 | 空串与非空串两条都要求 |

`resize` 那条最窄：检查放在 `ToIndex` 后面，`this-is-immutable-arraybuffer-object` 报
`Actual [newLength.valueOf]`；放到前面，`coerced-new-length-detach` 又要求**已 detach** 的
buffer 也先跑 `valueOf`——两条在同一个函数里，所以那里有且只有一个检查在前。

`[[Set]]` 上还要区分两件事：detach 的 buffer 上 `ta[0]=v` 是 no-op，immutable 的上面必须是
**失败**（strict 抛、`Reflect.set` 答 `false`、sloppy 什么都不做）。`typed_array_set` 早就会
返回 `Some(Err(_))`，但 `Reflect.set` 走的**分派**分支提前 `Ok(true)` 了，于是
`immutable-buffer-key-is-canonical-prototype-chain-strict` 见不到异常——两处都要加。

`[[DefineOwnProperty]]` 这一处修得最有意思：immutable 上索引自身的描述符是
`{value, writable: false, enumerable: true, configurable: false}`，§10.4.5.1 让 `Desc` 对它做
`ValidateAndApplyPropertyDescriptor`，所以 `{}` 和 `{writable: false}` 都是成功的空操作。
实现先把 `define_property_on` 合并好的**完整**描述符交下去，合并补上了 `writable`，`{}` 就
变成了自相矛盾的完整描述符而答 `false`。修法是复用代理那条已有通道——`descriptor_fields`
记的就是"`Desc` 命名了哪些字段"，代理需要它因为 §10.5.4 的不变量这么写，typed array 需要它
因为 §10.4.5.1 引用的是同一个 `Desc`。

### 顺带修出的四条，都不是本提案的

1. **`%TypedArray%.from` 的 array-like 路径把元素读在了构造之前。** §23.2.1.2.1 是
   `ToObject` → `LengthOfArrayLike` → **构造** → 循环里逐个 `Get`。实现先把所有元素读进
   `Vec` 再构造，日志里 `get source[0]` 就排在 `construct(1)` 前面。
2. **`@@iterator` 被读两次。** `has_iterator` 读一次，`collect_iterable` 里的 `get_iterator`
   又读一次。`GetMethod` 的结果必须传下去（`Interp::iterator_method` + `collect_with_method`
   + `get_iterator_from_method`）。
3. **两份空白集。** `String.prototype.trim` 有一份写得很细的（`U+0085`/`U+FEFF` 两个方向的
   差异都记着），`ToNumber` 用的却是 `str::trim`（Unicode `White_Space`）。于是
   `transferToImmutable("\ufeff 1 ")` 的 `U+FEFF` 没被裁掉，字面量检查失败答 `NaN`，
   `ToIntegerOrInfinity(NaN)` 就是 `0`。现在只有一份，在 `value::is_js_whitespace`。
4. **C ABI 的两个函数是占位。** `JS_IsImmutableArrayBuffer` 恒答 `0`、`JS_SetImmutableArrayBuffer`
   恒答 `-1`，注释理由是"本引擎没有这个扩展"。扩展现在有了，那个理由就变成了**谎**：调用方
   看到 `0` 会以为可写，写进去才被拒。现在按头文件的三态契约答（`-1` = 不是 ArrayBuffer）、
   冻结后答 `1`、解冻答 `-1`（提案里没有解冻），并且清掉 `max_byte_length` 让两个槽一致。

### 删掉一个 feature 会露出它挡着的其他 feature

`test/language/import/import-bytes/*` 那 5 条同时带 `immutable-arraybuffer` 与 `import-bytes`，
此前被前者挡住。它们要的是 `CreateBytesModule`，是另一个提案，所以现在按自己的名字进跳过表。
**一个 feature 挡住的用例，只有在删掉它的时候才知道自己还挡着什么。**

### 数字

| 套件 | 之前 | 之后 |
|---|---|---|
| `test/built-ins` | 18351/18351（100%） | **18406/18406（100%）** |
| `test/language` | 23740/23740（100%） | **23740/23740（100%）** |

逐用例 **+55 / −0**；`built-ins` 的引擎侧跳过从 5257 降到 5202。`cargo test --workspace`
全绿，`./scripts/check.sh` 退码 0（`api-surface` 新增 9 项承诺、无撤回）。
内置表面 **802/802**，记录缺口 **0**：`ArrayBuffer.prototype.immutable`、
`sliceToImmutable`、`transferToImmutable` 和 Annex B 的 `RegExp.prototype.compile` 全部从
`KNOWN` 表里消失。

> 同一版里补上的还有 Annex B 的 **`RegExp.prototype.compile(pattern, flags)`**：它把
> 已有的正则对象**原地**重新指向另一个模式和标志（`[[OriginalSource]]`/`[[OriginalFlags]]`
> 重新初始化、`lastIndex` 归零），失败时不留半改状态。test262 里它**一条用例都没有**，
> 所以数字上看不出来——但参考实现有它，而它是"把一个已存在的正则对象换掉"的唯一手段。

## v0.18.0 — 2026-12-09

**发布面第一次被量出来，并且被闸门守住：1323 这个数字一直是错的，漏掉的正是 `quickjs-pure`。**

`docs/compatibility.md` 从写下来那天起就写着"六个 1.0 crate 共 1323 个 pub 项、75 个 pub
enum"。这一版数了一遍，发现 1323 恰好是**另外五个**之和 —— `quickjs-pure`（几乎所有人真正
嵌入的那个 crate）整个不在里面。

原因是 `quickjs-pure` 与 `quickjs-capi` 都声明 `[lib] name = "quickjs"`（C ABI 要
`libquickjs.so`），`cargo rustdoc` 两次都写 `target/doc/quickjs.json`，后一次把前一次盖掉。
一个没有东西去算它的数字，一次就错，而且错法正好指向最该被数到的那个 crate。这和
`docs/compatibility.md` 里那个漂了八版的 93.1% 是同一个病。

### 三件事，按这个顺序

1. **闸门先做**（`scripts/api-surface.py` + `docs/api-surface.txt` + `check.sh` 里的
   `--check`）。按**包名**逐 crate 导出 rustdoc JSON（每次立刻搬走文件，文件名不再参与识
   别），从 crate 根沿 `use` 走 re-export —— 记的是"调用者真能写出的路径"，不是一个模块里
   的 `pub` 关键字。双向都拦：实测往 `quickjs-gc` 加一个 `pub fn` 会立刻 stale，撤掉后逐字
   节还原。
2. **承诺面策展出来**：2915 reachable → **2768 promised / 1109 internal**。机制用
   `#[doc(hidden)]` 收回承诺（**不用 `pub(crate)`**：这些类型出现在承诺必须保留的签名里，
   降私有会把那些方法一起逼成私有，那才是真 break），需要被调用者命名的类型先
   re-export 到 crate 根 —— `pub use` 不继承 `doc(hidden)`，这正是 facade 需要的性质。
3. **32 个 enum 加 `#[non_exhaustive]`，14 个故意不加**。判据是"调用者拿到没见过的变体能
   不能做事"：变体是**报告**（`TokenKind`、`Opcode`、`Error`…）就加，是**指令**（`Turn` 是
   宿主事件循环契约、`Signal`/`EvalError` 变成不同异常、`CFunctionEnum` 的判别值就是 C
   ABI、`OpFormat`/`Atom` 被字节码解码器穷尽匹配）就不加。把属性一次铺满 43 个定义后，编
   译器报了 6 处穷尽匹配，每一处都是"新变体到这里该不该被处理？"——答案都是"该"，于是这
   6 处所在的 enum 全部退回不加。**判据是编译器逼出来的，不是我定的。**

| crate | promised | internal |
|---|---|---|
| `quickjs-pure` | 1524 | 67 |
| `quickjs-compile` | 579 | 336 |
| `quickjs-capi` | 282 | 373 |
| `quickjs-parse` | 240 | 333 |
| `quickjs-regexp` | 98 | 0 |
| `quickjs-gc` | 45 | 0 |

`js_parse::ast`（311 项）进 internal 是个明确的判断：把它算进 semver，等于承诺 ECMAScript
不再增加语法。`quickjs-capi` 的承诺是 C ABI 而不是 Rust 模块，所以 `cdefs`（调用者编译器把
偏移量编进自己目标文件）与 `jsvalue`（8 字节 NaN box，`quickjs.h` 的 `static inline` 在调用
者翻译单元里解码）留作承诺、另外十六个实现模块收回。

### 破坏性变更（0.x minor 允许）

- `quickjs::insn`、`quickjs::normalize`、`js_compile::opcode`、`js_compile::compiler`、
  `js_parse::ast`、`js_parse::parser`、`quickjs-capi` 的十六个实现模块：仍 `pub`、仍可
  `use`，但不再承诺。
- 32 个 enum 现在要求下游 `match` 带 `_`。这是 `#[non_exhaustive]` 的定义。

其余不变：`test/language` **23740/23740**、`test/built-ins` **18351/18351**；
`cargo test --workspace` 全绿；`./scripts/check.sh` 退码 0。

## v0.17.49 — 2026-12-09

**建 realm 的开销：realm 里那两段 JS 改成 build 时预编译，`qjs -e '1+1'` 从 32.8M 条指令降到 8.0M。**

上一版记下的发现是：`qjs -e '1+1'` 要 32.8M 条指令，参考 3.2M；可 `qjs -q`（不建 realm）我们
反而更快（2.3M 对 3.2M）。也就是说差距全在**建 realm**，而其中最大的一块是：两个内建是**用
JavaScript 写的**（`Array.fromAsync`、async-from-sync 包装器，各一两百行），每次建 realm 都
现跑一遍词法、解析、编译。一个只算 `1+1` 的进程在跑词法器。

### 改法

源码搬到 `crates/quickjs-pure/src/builtins/from_async.js` 与 `async_from_sync.js`，
`scripts/gen-builtin-bytecode.py` 用 `quickjs-aot` 的 `compile_script_source`（也就是 `qjsc`
自己那条路，不另写一份编译器）把它们编成 `js_compile::serialize` 的字节码，写进签入的
`builtins/builtin_bytecode.rs`。启动时只 `deserialize` 并执行，走新加的
`Interp::eval_builtin_bytecode`。

参考实现也是这么干的（`repl.c: $(QJSC) repl.js`）：**JavaScript 内建在 build 时编译一次**。

- `scripts/check.sh` 新增 `gen-builtin-bytecode.py --check`。字节码格式带版本号，编译器一改签入
  的 blob 就过期；过期的 blob 在运行时是响亮的 `InternalError`，这条检查把它提前成 build 错误。
- 行为不变：`name`/`length`、`Function.prototype.toString` 的 `[native code]` 形式、栈里的
  `<builtin>` 帧、两个 `await` 点与 `IfAbruptCloseAsyncIterator` 的次序，全部照旧
  （`tests/builtins.rs` 那组用例钉的就是这些）。两个套件仍是 23740/23740 与 18351/18351。

| `qjs -e '1+1'`（`taskset -c 2 perf stat`） | 改前 | 改后 | 参考 |
|---|---|---|---|
| 指令数 | 32.8M | **8.0M** | 3.2M |
| 墙钟（200 次取最小） | 6.5 ms | **1.47 ms** | 0.76 ms |
| `malloc` 次数 | 42 000 | **9 663** | 62 |

### 顺手否掉一条：属性缓存按需分配没有收益

profile 里 `Interp::new` 的 `resize_with`（4096 项、328 KB）占启动的 11% 样本，看起来是"白
写"。改成第一次未命中再分配，三组对照下来**反而多 1% 指令**、墙钟在噪声内——因为任何读属性的
程序第一次未命中就会把表填满（`property:monomorphic` 的命中率实测 **100.0%**），省下的写只
发生在"一个属性都不读"的程序上，而代价是快路每次多一个判断。已回退，教训写在
`docs/m12-plan.md` 指纹 D 续 3：**1.4 ms 进程里"11% 的 profile"只有几十微秒，占比会把一切
放成可操作的样子**。

## v0.17.48 — 2026-12-08

**NFR-9 的最后一项：`qjs --dump-bytecode`；它当天就抓到一条真 bug。**

`quickjs-compile::disassemble` 从 M2 起就在（`crates/quickjs-compile/tests/disasm_diff.rs` 拿它
和 `-DDUMP_BYTECODE=1` 的参考编译器逐字节比），但只有 Rust 测试用得到它：想看一眼某个脚本编译
成什么，得写一个 `#[test]`。handoff 里记着那个临时 example 工具被写了又删、删了又写两次。

### 开关

```
qjs --dump-bytecode file.js     # 或 -e '…'，或 -I pre.js file.js
```

- **不执行**：编译完就打印。`-I` 的文件先打印（与求值顺序一致），然后 `-e` 或主文件。
- **语法模式与运行时一致**：`-m`/`--script` 强制，否则按 `is_module_source` 自动判定。模块的
  dump 以 `mode: strict` 开头、以 `return_async` 结尾，一眼能看出用的是哪套文法。
- **在 `Runtime::new` 之前**：dump 是关于编译器的问题，不需要堆、不需要 realm。所以
  `--dump-bytecode --memory-limit 1` 照样能 dump——引擎本身是被调试对象时，这条很关键。
- **不进 `--help`**：那段文本与参考逐字节一致（`tests/conformance.rs`），而参考没有这个开关。
  与 `--module-name` 同一个规矩，文档在 `docs/compatibility.md`。
- `quickjs::disassemble_source(source, name, as_module, strict)` 是引擎侧的入口，host 也能用。

### 它抓到的 bug

**进入 `catch` 块时，隐藏的完成值槽要重置为 `undefined`。** 参考编译器在那里多两条指令
（`undefined; put_loc0 <ret>`，`set_eval_ret_undefined`），我们只在 `try` 块上有、`catch` 块上
没有。于是：

```js
eval("try { 1; throw 2 } catch (e) { }")   // 参考: undefined   我们(v0.17.47): 1
```

`try` 块抛之前留下的完成值泄漏到了整个语句上。**test262 的两个套件都是 100% 却没有覆盖它**，
逐用例差分也不会发现——只有把我们的反汇编和参考的摆在一起看才看得见。修好后这个用例进了
`disasm_diff.rs`（连同 5 条顶层 `try/catch` 形态），`crates/quickjs-pure/tests/run.rs` 里另有
一组完成值断言。

已知的两处**故意**不一致（都不是错误答案，写在 `docs/compatibility.md` 末尾）：方法的 `this`
我们走 `push_this` 而参考物化成局部变量；顶层 `finally` 保存完成值的隐藏局部我们叫
`<finally.ret>`、参考叫 `<ret>`。

### 数字

`test/language` **23740/23740**、`test/built-ins` **18351/18351**，两个套件的逐用例
`--outcomes` 在修 bug 前后**完全一致**（编译器改的是完成值，不是通过/失败）。`check.sh`
退码 0。

## v0.17.47 — 2026-12-10

**`object:allocate` 剩下的 13% 找到了：不是"读太慢"，是"读从不命中"。**
上一版把症状缩到"造一个三字段字面量再读一个字段，比 v0.14.2 慢 39 ms/百万"。这一版量出
真因：属性内联缓存的槽是 `(接收者地址, 名字, site)` 混出来的，而**字面量每轮都是新对象**，
地址每轮都不一样——于是每次读都未命中，都走完整条原型链，再记一条下一个地址永远不会再用的
记录。`object:allocate` 的 62% 花在这条路上。

### 一个 entry，两种候选

`FieldCache` 现在同时装两样东西：

| 候选 | 含义 | 校验它需要什么 |
|---|---|---|
| `own` | "这张表在这个下标上有这个名字的**普通数据属性**" | 只要表：`props[index]` 存在、键相同、不是访问器。**不需要**接收者身份，也**不需要**表长——别处的属性动不了这一个 |
| `inherited` | "这个名字来自**这个**接收者的原型链" | 身份 + 每一环的表长（照旧） |

第一句之所以能不谈接收者，是因为它对**任何**这样布局的对象都成立：`{a,b,c}` 和 `{a,x,y}`
的 `a` 都在下标 0，同一个候选对两者都对。这正是字面量密集的代码的形状。

两种候选放同一个 entry，因为它们是同一个 **site**：`o.x` 的 `o` 有时自己带 `x`、有时继承
`x`，不该互相驱逐。中间试过"两种各占一个槽"，功能正确但每次读要探两个槽，
`array:push` 169 → 185 ms/百万；这一条留在代码注释里，免得下一个人再试一遍。

结果：`object:allocate` **0.16× → 0.30×**（342 ms，v0.14.2 是 556 ms，**不再是回归**），
`property:monomorphic` 0.15× → 0.16×，`array:map` 0.16× → 0.17×，
`fresh 字面量 + 读一个字段` 从 354 降到 241 ms/百万。

### 三个坑

**（1）淘汰旧候选，判据是"是不是这个接收者"，不是"有没有候选"。** 第一版见旧候选存在就
留着（理由写得很像对的："两个候选都会被校验，留着只可能把未命中变成命中"）。它在
`for (k…) { var a = []; for (…) a.push(1) }` 上塌了：每轮换一个数组，候选永远指向**上一轮**
的数组，于是既命中不了、也永远不重记——6M 次 push 走 6M 次链，指令数 **+35%**。
单数组的 `array:push` 完全正常，所以这个 bug 只能靠"多轮新建接收者"的探针抓到。

**（2）`Interp::execute` 是巨型 `match`，往里塞代码会拖慢别的用例。** `fast_field_get`
内联时 `array:push` 185 ms、`global:write` 508 ms；`#[inline(never)]` 后 174 / 490 ——
而 `global:write` **一次属性读都不做**。指令数不变、周期数变，是前端/布局而不是逻辑。
结论不是"加个属性"，而是"这个循环体的大小本身就是预算"。

**（3）1 ms 的时钟量 17 ms 的用例，一次 tick 就是 6%。** `string:concat` 因此在
0.50–0.68 之间摆动，`--assert` 的 ③ 报过它 REGRESSED。`bench.sh` 现在把**同一个 run 重复
到较快那台也过 50 ms**再把时间相加；不是加大迭代数——`string:concat` 迭代数 ×16 会变成
10 MB 字符串的内存测试，读数是 0.93，那是另一种测法，而且是偏袒我们的那种。

### 数字

`test/language` **23740/23740**、`test/built-ins` **18351/18351**，两个套件都没变；逐用例
`--outcomes` 差分也一致。`bench.sh --assert` 的 ③（不得低于本机记录值）**绿**；①（0.15×
地板）与 ②（离散度）仍是已记录的缺口，判据不下调——`array:push` 今天 0.18 而记录值是 0.20，
那是上一轮就记下的缺口，本轮**没有**下调记录值去凑绿。本机基线表（`docs/m12-plan.md`
指纹 D 续）已按新口径重记。

## v0.17.46 — 2026-12-10

**NFR-2 的闸门一直在报警，而报警是真的。** `array:push` 比 v0.14.2 慢 **2.0 倍**、
`object:allocate` 慢 **1.5 倍**，两处都是 v0.17.x 的"修正确性"顺手放进热路径的开销。
这一版把它们修回去：`array:push` 0.09× → **0.18×**、`object:allocate` 0.12× → **0.16×**
（对参考实现的比值，v0.14.2 当时是 0.20 / 0.19）。

起因是给本机重记基线：`bench.sh --assert` 在这台机器上把这两个用例报成 REGRESSED，而
`docs/m12-plan.md` 自己的注释说"另一台机器的记录值不能沿用"。先验证到底是不是机器差异——
用 v0.14.2 的二进制在同一台机器、同一个脚本上跑，`array:push` 161 ms 对 314 ms。
**不是机器，是回归**，而且它从 v0.17.1 就在了。

### 三处快路，都是"保留通用路径，给可证明等价的情形开一条"

**（1）`has_indexed_own_property` 记忆化**（v0.17.1 引入，`array:push` 2 倍回归的主项）。
§10.4.4.3 的 `Set` 写一个洞之前先查原型链，而 `push` 写的下标永远是洞，于是**每次 push
都扫两遍原型对象的整张属性表**，每个键还要 `array_index()` 解析一次。原型对象几乎不变，
所以答案按每对象的 epoch 记忆化：表的三种改动（插入、删除、缩短数组时丢稀疏下标）各推一次。
写错这一条的后果是"静默答错"（`Array.prototype[0]` 的 setter 不触发），所以 debug 构建每次
命中都重扫一遍比对，`cargo test` 因此同时验证两条路。

**（2）对象字面量走 `CreateDataProperty` 快路**（v0.17.0 引入，`object:allocate` 1.5 倍
回归的主项）。类字段的语义（冻结/代理接收者必须报错）被搬进了和对象字面量共用的
`define_field`，于是每个字段多了一次 `[[GetOwnProperty]]` 和一次完整
`[[DefineOwnProperty]]`。可扩展的普通对象 + 键不存在时，那套东西全可以跳过；判别放在运行时，
因为类字段的接收者是 `this`，可能是代理或冻结对象。

**（3）`push` 的收尾 `Set(O, "length", len)` 在快路成立时跳过**。`array_set` 已经维护了
`length`，那次 store 只是把已在那里的值再写一遍——而它每次调用要造一个 `PropertyKey`。
唯一不能跳过的是 `length` 只读的情形：那时这次 store 正是必须失败的那一步
（`push/set-length-array-length-is-non-writable`）。

顺带：`Property` 从 64 字节压回 56（`DescriptorFields` 六个 `bool` 收进一个
`NonZeroU8`，`Option<DescriptorFields>` 因此只占一字节）。**这一条没有测出收益**，留着是因为
它本来就是纯浪费；结论写在这里是为了下一个读到它的人不去猜。

### 基线：按机器选表

`bench.sh` 原来只认一个 `<!-- nfr2-baseline -->` 标记，取最后一个。项目在这台机器上开发，
而表是另一台（标着 "AMD EPYC"）的——两边 12 个用例吻合在 5% 以内，所以那是个写错的标签，
不是第二台机器。现在标记可以带机器键（`uname -s`-`uname -m`），本机的表优先，
没有本机的表就回退并在屏幕上说明用的是哪一张。

**记录值取「旧记录」与「今天实测」中较高者**：③ 的判据是"不得低于本机曾经达到过的最好成绩"，
一次重测不能把曾经达到的高度抹掉。`object:allocate` 今天 0.16 仍低于记录 0.19，表里看得见。

### 还没解释完的 13%

`object:allocate` 仍比 v0.14.2 慢 13%。已排除：`Property` 尺寸（压完没变）、`ObjectData`
尺寸（记忆化从 24 字节压到 8 字节没变）、`RefCell` 借用次数（合并成一次没变）、属性读
（`o.a` 在稳定对象上反而快了 5%）。症状很具体：造一个三字段字面量再读一个字段，比 v0.14.2
慢 39 ms/百万；只造不读慢 10 ms。记在 `m12-plan.md` 指纹 D 末尾。

`test/language` **23740/23740**、`test/built-ins` **18351/18351** 不变；`cargo test` 77 个
套件全绿；`bench.sh --assert` 的 ③ 转绿（①② 仍是已记录的缺口）。

## v0.17.45 — 2026-12-10

**`-T`/`--trace` 从「接受但静默不做」变成真的分配跟踪。**

这个选项从 CLI 存在第一天起就被解析、存进 `Options`、再也没被读过：`qjs -T` 什么都不打印，
退出码 0。这个文件里别处已经写过「静默的 no-op 比明确拒绝更糟」，而它是最后一个——现在接完。

### 三个部件

**`quickjs-gc`：`Heap::set_trace`。** 默认关闭，`register` 与 `release_payload` 各上报一条
`AllocEvent`（`Allocate { address, bytes }` / `Free { address, bytes }`）。关掉时成本是一次
`Cell` 级读取。回调在 `Gc::new` 与 drop 路径里跑，所以它：

* **不能从同一个堆再分配** —— 内部用 `try_borrow_mut`，重入的事件被丢掉而不是 panic。
  把一个诊断工具变成崩溃，是这里最不能犯的错；
* **不能死锁** —— 同上，没有 `RefCell::borrow_mut`，也就没有「已经在借用中」的 panic。

两条都有测试（`crates/quickjs-gc/tests/trace.rs::a_callback_that_allocates_neither_deadlocks_nor_crashes`）。

**两个计数各自成立，而且方向相反**，这一点值得写下来，因为它看起来像 bug：

| 不变量 | 内容 | 测试 |
|---|---|---|
| 按**地址** | 每个 `Allocate` 恰好对应一次同地址的 `Free`，不能反序、不能重复 | `every_allocation_is_freed_once` |
| 按**字节** | **不对账**：`Free` 报的是释放那一刻的载荷，而 `Allocate` 报的是出生时的大小，中间 `a.push(x)` 长过的部分只在去程出现 | `growth_in_place_is_taken_back_at_release` |

要让字节严格对称，就得把每一次 `adjust_payload` 也上报——那是「每 push 一个元素一条事件」，
一条关于变更而不是关于分配的轨迹。非对称是对的取舍，`AllocEvent` 的文档里写明了。

**CLI：格式和次序。** 打印成参考的形状 `A <size> -> H<offset>.<size>` / `F H<offset>.<size>`
（`%+06lld` 六位带符号偏移，基准是本次轨迹见到的第一个地址），并且**在 `Runtime::new` 之后、
`Context::new` 之前**装上——那是 `qjs.c` 装 `trace_mf` 的位置，所以建 realm 的那一大批分配
也在轨迹里。装在 `Context::new` 之后会漏掉短程序里最大的一组分配，而那正是要看 `-T` 的人
想找的东西。

次序是这一版唯一不那么显然的地方：轨迹为了速度走 64 KiB 缓冲，而 `print` 是逐行 flush 的
（引擎需要这样：定时器回调的输出必须当场出现）。两个各管各的缓冲，结果是**所有轨迹行都排在
所有 `print` 之后**——一条读不出「这一段在干什么」的轨迹。解法不是让轨迹变成无缓冲（每次分配
一次 syscall），而是让脚本输出在打断轨迹时先把轨迹冲出去：
`InterleavedSink` 在每次 `write`/`flush` 前调用 `trace.flush()`。代价是一行输出一次 syscall，
换来的是轨迹按程序顺序读。

### 顺带

* `quickjs::AllocEvent` / `AllocTrace` 从 `quickjs-gc` 重新导出，宿主不必依赖 `gc` crate。
* 测试里**没有 `unsafe`**：给回调一个能重入的堆用 `Rc<Heap>`，而不是裸指针——`scripts/check-unsafe.sh`
  会拒，而且拒得对（这个 crate 的 `unsafe` 预算花在 GC 上）。
* `test/language` 23740/23740、`test/built-ins` 18351/18351 不变；`cargo test` 77 个套件全绿。

## v0.17.44 — 2026-12-09

**`test/language` 到 100%。** 剩余 64 条全部落地：59 条修好，5 条作为引擎能力缺口
（不是行为错误）记入跳过表。`test/language` **23681 → 23740（100%）**，失败 **64 → 0**，
**回归 0**（逐用例比过：老基线里 PASS 的没有一条变成非 PASS）。`test/built-ins` 仍
**18351/18351、0 失败**。

这一版的主线是「谁在什么时候知道自己是谁」：函数的 `[[HomeObject]]`、模块的
`import.meta`、`with` 的绑定、`eval` 的环境、异步生成器的 await 次序。

### 一个函数一个槽、一个模块一个 `import.meta`

`import.meta` 原来读 `special_object 6`，也就是**当前正在跑的模块**——于是
`export function getMeta(){ return import.meta }` 被别的模块调用时，返回的是**调用者**的
`import.meta`（`expressions/import.meta/distinct-for-each-module`）。现在它是模块体上的一个
隐藏绑定 `*import.meta*`（宿主机建 record 时填好），函数通过闭包读到**自己模块**的那一个。
一个陷阱：这个绑定必须声明在**模块体**（`stack[0]`）上，不能声明在出现该表达式的那层
函数里——方法是独立编译的 `CompiledFunction`，在那里声明会得到一份宿主永远不填的
闭包变量。

### 生成器的 `prototype` 不会被 `MakeMethod` 拿走

`{ *m(){} }.m.prototype` 必须是 `{writable:true, enumerable:false, configurable:false}`，
原型是 `%GeneratorPrototype%`。`set_home_object` 里那句「函数成为方法 → 删掉 `prototype`
并清 `[[Construct]]`」对普通方法成立，对**生成器方法**不成立：§27.3.3 给每个生成器函数
一个 `prototype`，`MakeMethod` 并不收回（`method-definition/generator-prototype-prop`）。

### `/^/` 的 `source`、`for await` 的 tick、`symbol.a = 1`

三处小但都可见：

* `it.return(v)` 已经由 body 里的 `await` 等过一次，`AsyncGeneratorAwaitReturn` 又等一次
  就读了两次 `then`；而普通值那一路还把返回值丢成了 `undefined`
  （`{yield,yield-star}-return-then-getter-ticks`、`AsyncGeneratorPrototype/return/return-
  suspendedStart`）。`Await` 本身是 `PromiseResolve(%Promise%, v)`：读 `constructor` 一次
  （`for-await-of/ticks-…-constructor-lookup`），`for_await_of_next` 不再顺手多包一层 promise。
* `%AsyncFromSyncIteratorPrototype%` 的续体用 `wrapper.then(…)` 挂回调，于是多读了
  `wrapper.constructor` 一次；改用 `PerformPromiseThen`（一个只在预置脚本运行期间存在的
  `$performThen`，随后从全局删掉）后读次数对上了（`ticks-with-sync-iter-…`）。
* `sym.a = 1` 在符号原语的**原型上**有 setter 时必须走它（proxy 的 `set` 陷阱要跑到），
  而没有落脚点的写入才是 `TypeError`／静默无操作。原来的「符号基底一律拒写」把前半截
  跳过了（`types/reference/put-value-prop-base-primitive` 对 `Symbol/auto-boxing-strict`
  的另一半）。判据改成「存完之后这个临时包装对象到底有没有多出这个自有属性」。

### `with` 的四件事

1. `with (o) { f() }` 调用时的 `this` 是 `o`——§13.3.6.1 的 `WithBaseObject`。读函数再
   `call` 丢掉接收者，真机上表现为 `this === globalThis`（非严格模式会把 undefined 换成
   全局对象，所以看起来「只是」`this` 不对）。
2. `{k: v = d}` 这样的**绑定**在 `with` 里：§8.6.1 `SingleNameBinding` 第 2–4 步先解析
   `v` 的引用、再 `GetV`、最后才求初始值。原来的顺序是 `GetV` → 初始化 → 补 guard，
   于是 `has` 探针跑在最后（`…-target-evaluation-order-with-bindings`）。做法是把 guard
   结果存进一个隐藏局部（`pin_with_binding`／`store_pinned_binding`），属性名要
   `ToPropertyKey` 完才解析目标——这三步的先后就是那条用例逐条断言的日志。
3. 对象表达式在**外层** `with` 里求值（`with (a) { with (b) {} }` 的 `b` 是 `a.b`），
   且每个 `with` 一个隐藏槽——按嵌套深度命名会让两个兄弟 `with` 共用一格，先建好的
   闭包看着后一个对象。
4. 编译器自己的局部（`<…>` 形状，源码写不出来）不再被 guard：一个永远为假、每次都白跑
   一次 `HasProperty` 的探针；对 store 更糟——它会在日志里留下一条假的 `binding::<with2>`。

### 脚本/模块/代码单元层面的四条早期错误

* **函数名的 `await`/`yield`**：**表达式**一律不许（`(async function await(){})`、
  `(async function* await(){})`、`(function* yield(){})`），**声明**只在外层代码保留该词时
  不许——`async function await(){}` 在脚本顶层合法，`function* yield(){}` 在 sloppy 下合法。
  参考实现两边都这样，一次改错就是三条回归。
* **`for (async of …)`** 是早期错误（`[lookahead ∉ {let, async of}]`），`for await (async of …)`
  不是（那条产生式只排除 `let`），`for (\u0061sync of …)` 也不是（限制盯的是**记号文本**）。
* **`using` 的 lookahead**：`for (using of of [0,1,2])` 里的 `using` 是**普通标识符**
  （`of[2]`），`for (using of = null;;)` 里的 `using` 是声明关键字；`await using of of []`
  又是声明（提案把限制只写在 `using` 那一条产生式上）。
* **`#x in ShiftExpression`**：`#f in {} << 0` 必须解析成 `#f in ({} << 0)`，于是右边是
  数字 `0`，`TypeError`。原来只解析了一元表达式，`<< 0` 落在外层二元运算里，答 `0`。
* **`new tag\`x\`` 是 `new (tag\`x\`)`**：`MemberExpression : MemberExpression TemplateLiteral`
  比 `new` 结合得紧，所以先跑 tag 再用它返回的构造函数。
* **`import from from "m"`**：`from` 是普通标识符，`import from from "m"` 导入的是名为
  `from` 的默认绑定。
* **`export default function(){}`** 是 `HoistableDeclaration`，函数对象在模块**实例化**时
  就建好，`import f from "./self.js"; f()` 在自己的导出语句之前就能调用。
* **`__proto__` 的重复**只对 `ObjectLiteral` 报错；`({__proto__: a, __proto__: b} = x)` 是
  `ObjectAssignmentPattern`，允许重复。

### 赋值：`PutValue` 之前的一步

§13.15.3 先求值**左边**，再求值右边，最后 `PutValue`。三处都栽在这一步：

* 严格模式下写一个未声明的名字，`ReferenceError` 必须在右边求值**之前**抛出——
  `"use strict"; undeclared = (this.undeclared = 5)` 不能成功，也不能留下全局
  （`identifier-resolution/assign-to-global-undefined`）。
* 右边可能**删掉**左边那个绑定：`x = (delete global.x, 2)` 在严格代码里要抛
  `ReferenceError`（`assignment-operator-calls-putvalue-lref--rval--1`）。
* 右边可能是 `x ??= 1` 这种带固定的引用的复合赋值——**跳过存**和**真的存**两条路的栈
  不能共用一个 `nip`，共用会吃掉对象字面量的值（`{ [x ??= 1]: 2 }` 编译成 `undefined`）。

`let x` 的死区也一样：`f = () => x = 1` 在初始化之前调用必须是 `ReferenceError`，
而固定引用走的路径绕过了槽位的检查（`statements/let/*-closure-set-before-initialization`）。

### `eval` 与参数列表的三处

* 严格 `eval` 自己的 `var` 环境是普通 map 而不是引用格，固定引用指向它需要新的
  `RefTarget::EvalScope`；`ref` 还要带 `read_only`，否则 `"use strict"; (function
  myfunc(){ myfunc = 1 })()` 不抛 `TypeError`。
* `typeof (x)` 里的括号不改变语义：`(x)` 仍是标识符引用，所以未声明时是 `"undefined"`。
* 参数列表里的 `eval` 建的那份 `LocalVars` 只属于那个函数；箭头继承外层的那一份。读的时候
  要按「自己 → 继承 → 外层帧」的顺序走，只取一份会漏掉另一半。

### 模块图：`LoadRequestedModules` 与 `Link` 是两趟

`instn-star-iee-*-cycle-same-name` 要求「a 有两条 star，一条绕回 a 自己」时用另一条提供的
绑定。原来一次性的深度优先把链接和递归交织在一起，环里先被链接的模块只看得到一半的依赖。
拆成「先把整张图载入，再链接」之后，`ResolveExport` 的 `resolveSet`（按 `(模块, 导出名)`
去重）才真的生效，环返回 `null` 而不是链接错误。

同一处还有三件：`export *` 不能提供 `default`（`"default"` 的解析是 `SyntaxError`，链接期
抛）；命名空间对象**先发布再填充**（`export * as ns from "./self.js"` 让命名空间包含它
自己，晚发布就无限递归到栈溢出）；`Object.freeze(ns)` 必须抛 `TypeError`——命名空间的
`[[DefineOwnProperty]]` 要比较请求里**点名**的每个字段，`SetIntegrityLevel` 送来的正是
`{[[Configurable]]: false}`。

### 文档化的缺口：5 条，都在跳过表里

* **`literals/regexp/S7.8.5_A{1.1,1.4,2.1,2.4}_T2`（4 条）**：整个 `eval` 源码在引擎里是
  `&str`，孤立代理项只能写成 `\uXXXX` 转义。别的构造都无差别，只有正则字面量的 `.source`
  报告「照写的样子」，于是 `eval("/" + String.fromCharCode(0xD800) + "/").source` 答
  `"\uD800"` 而不是那个代理项本身。这 4 条扫全部 65536 个码元专门查这件事，没有部分修法；
  记作 `feature:lone-surrogate-in-source-text`，和 `Temporal` 一样是「引擎没有这个能力」。
* **`module-code/source-phase-import/import-source.js`（1 条）**：`import source x from "m"`
  是提案语法，参考实现同样在同一个记号上拒绝，没有 oracle。它在异步路径里失败（进程退出码
  是 0，`$DONE` 之前就报错），所以判定挪到了 `judge` 里同一条规则：**正向**用例 + 我们的
  解析器拒绝 ⇒ unsupported。负向用例仍在跑，不会因此丢掉真实的通过。

> 这两个数字都要自己复核，不能只看百分比：`test/language` 的分母因此从 23745 变成
> 23740。**分母变小而通过率变高，本身不是证据**——逐用例差分才是，这一版的差值是
> `+59 / −0`，另外 5 条从 FAIL 移到 SKIP，理由写在上面的两条里。

## v0.17.43 — 2026-12-08

**求值次序与位置：十一个根因，五十五个用例。**
`test/language` **23626 → 23681（99.7%）**，失败 **119 → 64**，回归 0。
`test/built-ins` 仍 **18351/18351、0 失败**。逐用例 **+55 / −0**。

这一版的主线是同一句话的两个方向：**某件事该在什么时候发生**（求值次序、TDZ、环境记录
在哪一步建立），以及**一个名字该在哪里解析**（`with` 的对象、`#name` 的类作用域、
`yield`/`await` 的语法上下文）。每条都不是新功能，而是把已经写了一半的规则补成规范里的
那一条。

### 构造函数也有 `[[HomeObject]]`，而且是原型

`super.x` 在方法里早就对了，在构造函数里却是 `value is not an object`：`define_class` 给
构造函数显式写了 `set_home_object(None)`。§15.7.14 把 `constructor` 元素按 `DefineMethod`
求值在 **`proto`** 上，所以构造函数的 home object 就是类的原型，`super.x` 从
`C.prototype` 的 `[[Prototype]]`（即 `B.prototype`）开始找。

修好之后顺手带出两条 `import defer`：`super[key] = v` 的接收者若是延迟命名空间，规范要求
`[[Set]]` 走到它、从而触发求值——而 base 为 `null` 时 `ToObject` 先抛，`[[Set]]` 根本没
发生。`trigger-exported-string-super-property-set-exported` 与其孪生因此从绿变红，再由这条
修正变回绿。四个用例：`statements/class/super/in-constructor`、
`class-body-method-definition-super-property`、`expressions/new.target/value-via-super-property`、
`module-code/namespace/internals/super-set-to-tdz-binding-with-accessor`。

一条不对称必须记住：**构造函数不是方法**。`set_home_object` 会清掉 `[[Construct]]` 与
`prototype`（那正是"函数变成方法"的时刻），用它给构造函数打标记会让 `new C` 变成
`TypeError` —— 一改就是 2229 条。所以新增了 `set_constructor_home_object`，只写字段。

### 私有名在**类体求值之前**就位

```js
class C { [self.#f] = 'Test262'; #f = 'foo'; }
```

`#f` 由**后面**的元素声明，但计算键在求值时就要解析它：§15.7.14 第 8 步把
`PrivateBoundIdentifiers` 全部 `InitializeBinding` 完才轮到元素。逐元素创建符号时，早于它
的计算键读到的是死区（`ReferenceError: cannot access '#f' before initialization`），而规范
要的是 `self` 上没有这个字段的 `TypeError`。

`private_symbol` 只在类体**有计算键**时整体提前——没有计算键的类，参考实现就是按成员顺序
创建的，逐字节的 disasm 差分盯着这一条（`disasm_diff` 的
`private_member_shapes_match_the_reference`）。

### 解构赋值：目标引用先于取值

§13.15.5.6 的第 1 步是求值目标（`lref`），第 2 步才是 `GetV`。我们的 `destructure_object`
把顺序反了，于是三件事同时错：源 getter 在目标抛错之前就跑掉了
（`privatefieldset-evaluation-order-1`），目标的 `targetKey` 该在**最后** `PutValue` 时才
`ToString`（`keyed-destructuring-property-reference-target-evaluation-order` 的两条，含
`with` 版）。目标是成员表达式时，引用先压栈、源用 `dup` 与 `rot3l`/`rot3r`/`swap2` 转上去，
四种（名字/计算 × 名字/计算）形状在注释里逐行写明。

### 参数列表里的 `eval` 有自己的变量环境

15 条 `scope-param-*-var-open` 是同一件事：非简单参数列表里出现直接 `eval` 时，§10.2.1.3
第 31 步要在**任何默认值求值之前**建一个声明式环境记录（`var` 声明落在参数作用域**外面**），
因为在参数里创建的闭包会**捕获**它——包括在 `eval` **之前**创建的那个。原来 `LocalVars` 是
`eval` 自己懒创建的，于是先创建的闭包捕到了空，读的是全局。

箭头函数不在此列：它没有自己的变量环境（`eval("var c = 1")` 在 A 的参数里、`eval("c")` 在
同一次调用的箭头默认值里），给它建记录反而把外层那份**挡住**了——参考实现自带的
`tests/test_language.js` 抓到这一条。

### 重名参数只有最后一个有名字

`function f(x, x) { arguments[0] = 9; return x }` 答 2：§10.4.4.2 的 `mappedNames` 是**倒着**
走的，重名的绑定属于最后一次出现，`arguments[1]` 才是被映射的那个。前一个槽保留位置、丢掉
名字，运行时按 `ANONYMOUS_BINDING` 判断哪些位置不映射。形参叫 `arguments` 时
（`function f(arguments){}`）不再创建隐式绑定——否则它自己的序言 `put` 解析到形参槽，把实参
覆盖成实参对象。

### `with`：对象表达式在外层 `with` 里求值，每个 `with` 一个槽

`with (a) { with (b) {} }` 里的 `b` 是**通过 `a` 解析**的（`with (__obj) { with (__obj) {} }`
的内层对象是 `__obj.__obj`）。求值对象表达式前把 `with_names` 清空，等于关掉了外层守卫。
同一处还有第二个错：`<with>` 这个隐藏槽按**嵌套深度**命名，两个**兄弟** `with` 于是共用一
个槽，先创建的闭包看着后一个对象 —— `S13.2.2_A19_T{4,6,8}` 与 `S13_A15_T{1,3}`。

### `for-in`/`for-of` 的两件事

* 头的表达式跑在**自己的 TDZ 环境**里，那个环境**永不初始化**（第一次迭代另给绑定），所以
  在头里创建的闭包永远读死区。做法是头求值之后、第一次绑定之前，对每个循环绑定发一次
  `CloseLoc`——和每次迭代末尾是同一个指令。六条 `scope-{head,body}-lex-*`。
* `for-in` 的键是**快照**，但 `EnumerateObjectProperties` 是在**走到那个键时**再问一次对象：
  `for (var k in o) { delete o.b }` 不该访问 `b`（`S12.6.4_A7_T2`）。记录里带上目标对象，
  每次前进时重新 `lookup_key` + `enumerable`。
* `for (async of [1])` 是早期错误（`[lookahead ∉ { let, async of }]`），但 `for await (async of
  …)` 不是（那条产生式只排除 `let`），`for (\u0061sync of …)` 也不是（限制盯的是**记号文本**，
  转义写出来长于五个字符）。

### 生成器对象在参数绑定**之后**创建

§14.4.10 `EvaluateBody` 先 `FunctionDeclarationInstantiation`，再
`OrdinaryCreateFromConstructor`。原来是先建对象、再跑参数，于是
`function* g(a = (g.prototype = null)) {}` 生成的对象原型还是旧的（四条
`generator-created-after-decl-inst`）。顺带：参数抛错时不再留下半个生成器。

### 函数名的 `yield`/`await` 语境，按声明/表达式分开

* 函数**表达式**的名字在新的函数里读：`function* g(){ (function yield(){}) }` 与
  `class C { static { (function * await(await){}) } }` 合法（6 条 `static-init-await-binding`
  与 `yield-as-function-expression-binding-identifier`）。
* 函数**声明**的名字是外层代码的绑定，所以 `async function f(){ function await(){} }` 和
  `class C { static { function await(){} } }` 仍是 `SyntaxError`——这两条是回归测试（
  `await-BindingIdentifier-nested`、`static-init-await-binding-invalid`），第一次改就把它们
  弄红了。声明版的 `function* yield(){}`（sloppy）合法，参考实现拒绝的是**表达式**那一半。

### 其余三条

* **`subclass-Function`**：`Function` 构造函数少了 `GetPrototypeFromConstructor`——
  `class Sub extends Function {}; new Sub()` 造出来的函数原型是 `%Function.prototype%`，
  `sub instanceof Sub` 为 `false`。
* **派生构造函数里的箭头**：`() => this` 在 `class B extends A` 的构造函数里是
  `ReferenceError: 'this' is not defined`。派生构造函数的 `this` 是**词法**绑定（死区到
  `super()`），而序言里那句 `push_this; put_loc this` 带着 block `0`，解析不到 body block 里的
  绑定，于是被编译成**全局写**。有词法 `this` 时不再补序言（闭包读的就是那个槽）。
* **`__proto__` 的重复只对 `ObjectLiteral` 报错**：`({__proto__: a, __proto__: b} = x)` 是
  `ObjectAssignmentPattern`，允许重复。计数记下来、由 `expr_to_pattern` 决定，与
  `cover_inits` 同一套做法。

## v0.17.42 — 2026-12-07

**作用域与声明：六个根因，二十八个用例。**
`test/language` **23604 → 23626（99.5%）**，失败 **141 → 119**，回归 0。
`test/built-ins` 仍 **18351/18351、0 失败**。逐用例 **+28 / −0**。

### 严格模式下，块里的函数声明是块级绑定

`FunctionDeclarationInstantiation` 分三种情形，实现里只认了一种。原来是**无条件**
`declare_var`——函数作用域的一个 `var`——于是：

```js
"use strict";
(function(){ { function f(){} } f })();   // 规范：ReferenceError，我们：能读到 f
```

§14.1.2 的规则是「块内 + 严格 ⇒ 块级词法绑定」，Annex B.3.3.1 的 `var` 提升**只对
sloppy 生效**。`function-code/{block,switch-*}-decl-onlystrict` 与
`global-code/{block,switch-*}-decl-strict` 六条断言的就是这个，其中两处在声明**之前**
读一次、**之后**再读一次，两次都必须是 `ReferenceError`。

改对之后立刻冒出第二个错：`{ function f(){} f() }` 在自己的块里读不到。原因是块入口的
`emit_scope_enter` 先 `Fclosure`+`PutLoc` 写入函数，随后 `block_vars_reversed` 又对每个
**词法**绑定发 `SetLocUninitialized`，把它盖成死区标记。函数声明虽然是词法的，但它
**由块入口初始化**，这正是 `VarKind::FunctionDecl`/`is_hoisted_declaration()` 早就在表达
的意思——只是没有调用点用它。

### B.3.3 的 `var` 提升只管**普通**函数

同一处还漏了一半：

```js
switch (0) { default: function* x() {} }
x;   // sloppy 下也是 ReferenceError
```

Annex B.3.3.1 替换的是 `FunctionDeclaration` 这一条产生式，生成器与 `async` 函数走
`HoistableDeclaration` 的另外两条，都不在其中。解析器早就在 `plain_fn_names` 里记着这个
区别（B.3.3.4 的重复允许也只管普通函数），编译器这里没有跟着分。
`statements/switch/scope-lex-{generator,async-generator,async-function}` 三条。

### `if` 的单一语句位置不许带标签的函数声明

§14.6.1 有一条早期错误：`if (E) Statement` 在 `IsLabelledFunction(Statement)` 为真时是
`SyntaxError`。裸的 `if (x) function f(){}` 是 Annex B 放行的例外，但
`if (x) label: function f(){}` 不是——B.3.3 只替换 `FunctionDeclaration`，带标签的那个
到达 `if` 时是 `LabelledStatement`，不在替换范围内。

`parse_single_statement` 早就有这个检查（`with({}) label: function f(){}` 用它），
`parse_if` 却直接调 `parse_statement`，于是三类 `labelled-fn-stmt-*` 全部被接受。

### 间接 eval 的环境记录就是全局环境记录

`eval-code/indirect/global-env-rec*` 五条测同一件事，而实现里三处都以为是「调用者的」：

| 快照 | 原来 | 现在 |
|---|---|---|
| 调用者的帧绑定 | 无条件扫整个 `frames` 栈 | 只有直接 eval 才扫 |
| `with` 对象 | 无条件记录 | 只有直接 eval 才记录 |
| 外层直接 eval 的 `eval_scope` | 仍然叠在栈上 | 间接 eval 期间整个拿开 |

```js
function inner(){ var g = "local"; return (0, eval)("g"); }
inner();   // 规范："global"，我们："local"
```

第三条最隐蔽：`eval_scope` 是一个**跨 eval 的栈**，所以「不 push」不够，得把外层已有的
那几层暂时拿开再放回。作对之后 `eval("var o='str2'; (0, eval)('o')")` 才答全局的 `o`。
第一版把它放在 `push` 之后，于是 strict 的间接 eval 连自己的变量都看不见，
`var-env-var-strict` 立刻回归——**顺序在这里就是语义**。

### 脚本级 `let` 撞上已存在的 `var` 是 `SyntaxError`，且全有或全无

§16.1.7 step 5：建词法绑定之前，`HasVarDeclaration(name)` 与 `HasLexicalDeclaration(name)`
都必须为假。解析器管得了同一个脚本内（`let x; let x`），管不了**跨脚本**：

```js
var x;                              // 脚本 A
std.evalScript("var y; let x;");    // 脚本 B —— SyntaxError
y;                                  // ReferenceError：B 里一个绑定都不许留下
```

`realm.declared` 原本只被 `declare_global` 自己填充（即词法名），从不记录 `var`——所以
`var` 那一侧永远是空的。补上之后还有第二个问题：检查是**逐名**做的，先检查的先建绑定，
于是被拒的脚本留下了 `y`。改成两趟：先把所有词法名查一遍，全过了再建。

`eval-"var g"` 与脚本的 `var g` 必须分开——前者是 configurable 的，`HasVarDeclaration`
不认它，`var g; eval("let g")` 合法。

### `hoist_target` 按名字找槽，不看作用域

这是 handoff §6.5b(3) 那条教训的**第五次**出现，也是本轮的回归来源：

```js
for (let c of a) { function Coll(){} ... }
for (let c of b) { function Coll(){} ... }   // 第二个 Coll 不是函数
```

`hoist_target` 用 `vars.iter().position(|v| v.name == name)` 找槽，于是两个兄弟循环的
同名声明指向**同一个** slot，第二个的 `Fclosure` 覆盖了第一个的。之前之所以没暴露，是
因为块内函数一律是 `var`（一个函数一个槽）；一旦严格模式把它变成块级绑定，两个块就该有
两个槽——而按名字找的代码看不出来。

**"按名字找绑定"这个动作，在任何地方都要带上作用域条件。** 同一个文件里
`resolve_slot`（v0.17.40）、`declare_var`（v0.17.40）、`hoist_target`（本轮）已经各栽
过一次。

## v0.17.41 — 2026-12-07

**二元运算的求值次序，以及两条「同一规则写了两遍」。**
`test/language` **23589 → 23604（99.4%）**，失败 **156 → 141**，回归 0。
`test/built-ins` **18350 → 18351（100%）**，`Array` 到 **3067/3067**。
逐用例 **+16 / −0**。

### 非 `+` 的算术：只要两次 `ToNumeric`

§13.15.3 是两句——`ToNumeric(lhs)`、然后 `ToNumeric(rhs)`。实现里先对**两边**跑了一遍
`ToPrimitive` 再各自 `ToNumber`，中间那两行是多余的第 0、1 步，而多余的步骤可观察：

```js
Symbol("1") - { valueOf() { trace += "4"; throw new Error("rhs"); } }
// 规范：ToNumeric(lhs) 先抛 TypeError，trace 停在 "123"
// 我们：右侧 valueOf 先跑了，trace 是 "1234"，抛的还是右侧那个错
```

注意这不是"多跑了一次"，是**答错了哪一个异常**。改成 `numeric_operand`（`ToPrimitive`
带 number 提示，并**保留 bigint**——否则 `Object(5n) & Object(3n)` 会走 `ToNumber` 报错）
之后，一处修复覆盖 11 个目录的 `order-of-evaluation`。

### `**` 和 `Math.pow` 是同一条 IEEE 754 `pow` 规则，只修了一处

`Math.pow` 早就处理了 IEEE 754-2019 与 C `powf` 的两处分歧（`1 ** NaN` 与
`(-1) ** ±Infinity` 都是 `NaN`，`powf` 答 `1`），但 `**` 运算符走的是自己的 `a.powf(b)`：

```
(-1) ** Infinity   →  我们 1，参考 NaN
```

§21.3.2.26 原文写的就是"the result of `base ** exponent`"，所以抽 `js_pow` 给两处共用。

### bigint 的 `<<`/`>>`：负数是反方向，不是错误

`BigInt::leftShift(x, y)` 第 1 步是「若 `y < 0`，返回 `x / 2^-y` 向下取整」，
`signedRightShift(x, y)` 被**定义成** `leftShift(x, -y)`：

```js
5n >> -1n    // 10n，不是 RangeError
-5n << -1n   // -3n，向下取整而不是 -2n
```

实现里对负移位量直接抛 `RangeError: BigInt shift count must be non-negative`——规范里
没有这条规则。bigint 移位**唯一的界是分配**：补上参考实现的 `MAX_BITS`（`2^20` 位）之后，
`1n << (2n ** 40n)` 从「让 `Vec` 申请 137 GB 并 abort」变成 `RangeError: BigInt is too
large to allocate`。

### `ARRAY_ELEMENT_LIMIT` 原来比它保护的进程还大

`Array/S15.4_A1.1_T10` 要 `2^25` 个元素，而 `ARRAY_ELEMENT_LIMIT` 是 `2^26` **元素** ×
16 字节 = **1 GiB**，runner 给每个引擎进程的地址空间却是 **512 MiB**。守卫的界比进程上限
还大，所以它永远来不及返回 `false`，进程先 "memory allocation of 536870912 bytes failed"。

降到 `2^24`（256 MiB，上限的一半）后那条用例通过。**但第一版改成了 `2^22`，把
`m15-capi.sh --embed` 里一条本该 1.2 秒 OOM 的用例变成了卡死**——这是同一个错的第二次，
值得记：越界的写入变成**属性表**条目（不计入堆，内存上限看不见），而 `fill` 是纯 Rust
循环、从不返回解释器（每指令的 `check_memory` 一次也没跑）。给 `fill` 的循环补上
`check_memory_limit()` 之后，现在 7 毫秒就答 `out of memory`。

这条一直以「macOS 恒比 Linux 多 1 条」的形式记在文档里当**环境差异**。它不是——是两个 bug
互相掩盖：macOS 的 `ulimit -v` 静默失效，让那条用例一直 PASS，于是没人问「一个合法程序
为什么会耗尽 512 MiB」。**"某台机器上少一条"这种解释，本身就是一条待查的缺陷。**

### 顺带

`fill` 的循环现在每轮查一次内存上限。这是那句"builtin 的 Rust 循环不是解释器，所以检查点
管不到它"的第一次落地——凡是按元素个数循环的 builtin 都有同一个缺口。

## v0.17.40 — 2026-12-06

**块级 `let` 不再被外层看见，类名对 heritage 可见。**
`test/language` **23578 → 23589（99.3%）**，失败 **167 → 156**，回归 0。
`test/built-ins` 仍 **18351/18351、0 失败**。

### 外层作用域的查找少了一个作用域判断

`resolve_slot`（`crates/quickjs-compile/src/compiler.rs`）在走出当前函数去找绑定时有四段
分支：参数作用域、实参、`block_chain` 上的词法绑定、以及一条"按名字扫整个 `vars`"的兜底。
最后那条**没有筛作用域**——只要名字对上就用。于是任何一个块里的 `let` 都成了外层可见：

```js
var x = "outside";
var p = function () { return x; };
{ let x = "inside"; }
p();   // 答 "inside"
```

`var` 撞上它时返回的就是块里那个 slot。这一条覆盖 `scope-lex-*` 一族里的
`statements/{block,for,for-of,switch,try}`、`block-scope/leave` 等 10 条。改成只接受
函数作用域（`FUNCTION_SCOPE` 哨兵）或创建点那一条链上的块。

### 类 heritage 在 classEnv **内**求值

§15.7.14 步骤 2–5：类绑定先在 `classEnv` 里建好，再把词法环境切到 `classEnv`，**之后**才
求值 `ClassHeritage`。实现里反了——为了"heritage 看不到类名"，把 `current_block` 退回父块。
规范的做法是留在类作用域里：此时绑定还在死区，直接读仍是 `ReferenceError`，但在 heritage
里**创建**的函数闭包会捕获它，类初始化后就能读到。

`statements/class/scope-name-lex-open-heritage` 断言的正是这个：`probeHeritage()` 返回类本身、
`setHeritage` 抛 `TypeError`（绑定不可变）、外层 `C` 不受影响。上一版这两条能过，只是因为我
们的外层查找不分作用域、恰好够到了类绑定——修了作用域判断它们就红了，把 heritage 摆正
之后又绿回来（这也是本轮唯一一次"先红后绿"）。

### 顺带

`declare_var` 的"已声明"判断只看**函数作用域**。原来块级 `let n` 也被算作已声明，于是
`function n() { let n = 1 }` 的自名绑根本没有 slot，初始化 prologue 顺着闭包表一路走到全局，
把函数写进了全局 `n`——`expressions/call/scope-lex-open` 那一簇的病根。

## v0.17.39 — 2026-12-06

**顶层 `await` 的模块求值改成真的异步了。**
`test/language` **23566 → 23578（99.3%）**，失败 **179 → 167**，回归 0。
`module-code/top-level-await` 到 **251/251（100%）**，`import/import-defer` 到
**103/103（100%）**，`expressions/dynamic-import` 到 **1004/1005**。`test/built-ins` 仍
**18351/18351、0 失败**。

上一版把 `import defer` 做到了 99/103，剩下 4 条都卡在同一件事上：本引擎把每个模块体
**同步跑完**（`await_module_promise` 抽干任务队列），所以一个模块挂起时没有可观察的
`~evaluating-async~`。这次把 §16.2.1.5.3.1 整个搬了过来。

### `InnerModuleEvaluation` 有它自己的 DFS 栈

`ModuleStatus` 多了 `EvaluatingAsync`，`ModuleRecord` 多了 `[[AsyncEvaluation]]`、
`[[AsyncEvaluationOrder]]`、`[[PendingAsyncDependencies]]`、`[[AsyncParentModules]]`、
`[[CycleRoot]]`、`[[DFSIndex]]`/`[[DFSAncestorIndex]]`、`[[TopLevelCapability]]`。
同步模块照旧当场跑完；有顶层 `await` 的模块只**启动**它的 body，把 settle 处理挂上去，
自己停在 `EvaluatingAsync`，由 `AsyncModuleExecutionFulfilled` 在稍后接手。

之前那条"把模块跑完再返回"的路只剩一个调用者：`evaluate_module_and_wait`，也就是宿主
（`qjs -m file.js` 不能返回 promise）。图里的东西全部由 promise 驱动。

### 顺序是可观察的，所以 `[[AsyncEvaluationOrder]]` 不能省

`AsyncModuleExecutionFulfilled` 收集所有因它而就绪的祖先，**按 order 升序**执行。
`fulfillment-order` 断言的正是这个顺序；`gather_available_ancestors` 递归时只穿过没有
顶层 `await` 的模块（有 TLA 的还没跑 body，不可能替别人就绪）。

### `IsModuleSCCEvaluated`：问的是 cycle root，不是自己

`GatherAsynchronousTransitiveDependencies` 与 `ReadyForSyncExecution` 的停止条件在
import-defer 提案里换成了它：

```
1. If module.[[CycleRoot]] is not EMPTY, return module.[[CycleRoot]].[[Status]] is EVALUATED
2. Return module.[[Status]] is EVALUATED
```

差别在环里可见。`async-cycle-dependency-of-deferred-module` 里 `B` 的 body 已经跑完
（`evaluated`），但它和 `A` 同属一个环、`A` 还在 `await`，所以 `B` 所在的 SCC 没完成 ——
延迟命名空间必须等 `A`。拿模块自己的状态当答案，`Middle` 就会在 `A` 挂起时提前执行。
同一处还有一个曾经的错误：停止条件不该跳过 `~evaluating-async~`（旧措辞只列
`~evaluating~` 和 `~evaluated~`），否则 `middle → d → b → a-tla` 这条链一个都没收集到。

### `EvaluateSync` 是另一个入口

`EnsureDeferredNamespaceEvaluation` 走的是它，不是 `Evaluate`。差别在于它**不看**
`[[PendingAsyncDependencies]]`：`ReadyForSyncExecution` 已经保证整条链上没有东西真的在等
（一个 `evaluated` 模块会短路整条遍历，哪怕它的 cycle root 还停着），再把它算成待等依赖
就会让一个本该立刻跑完的模块挂起。`nsD.z` 读的是 `d`，而 `d` 只依赖已完成的 `b`。

### `[[TopLevelCapability]]` 挂在 cycle root 上

一个模块的完成 promise 是**每个环一份**、只建一次。第二次 `import()` 同一个仍在等
的模块会挂到同一个 promise 上，因此不可能比第一次更早观察到完成
（`dynamic-import-of-waiting-module`）。动态 import 自己也不再同步完成：它把
`FinishDynamicImport` 的两个处理挂到模块的 capability 上。

### 顺带：`eval` 创建的绑定可以删

`eval-code/direct/var-env-{var,func}-init-local-new-delete`。§19.2.1.3 建这些绑定时是
`CreateMutableBinding(name, **true**)`，所以 `delete x` 成功、之后 `x` 是
`ReferenceError`。`LocalVars` 的条目上多一个 `deletable`，`delete` 移除条目，读取落空后
自然走到全局、再落空就是 `ReferenceError`。编译器那头原来对 `GlobalDecl` 直接发
`push_false`（"声明的绑定删不掉"），那对脚本顶层的 `var` 成立，对 eval 的不成立。

## v0.17.38 — 2026-12-06

**`import defer`：命名空间可以推迟求值。**
`test/language` **23323 → 23566（99.2%）**，失败 **176 → 179** —— 失败变多是分母变大的
副作用：`import/import-defer`、`expressions/dynamic-import` 里 246 条提案用例不再被跳过，
其中 **242 条现在真的通过**（跳过数 333 → 87）。`test/built-ins` 仍 **18351/18351、0 失败**。

`import/import-defer` 到 **99/103**，`expressions/dynamic-import` 到 **1003/1005**（两条
失败都是旧的）。

### 相位属于请求，不属于绑定

§16.2.1.5 的 `[[RequestedModules]]` 按 `[[Specifier]]` **和** `[[Phase]]` 去重，所以
`import * as a from "m"` 旁边再写一条 `import defer * as b from "m"` 是**两个**请求、一个
模块记录、两个命名空间对象。`ModuleRequest` 与 `ImportEntry` 都多了 `phase`，静态语法只
认 `import defer * as ns from "m"` 这一种形状——`defer` 在别处仍是普通标识符，所以
`import defer from "m"` 是"导入一个叫 `defer` 的默认绑定"，`import defer x from "m"` 与
`import defer { … } from "m"` 是语法错误。

两个命名空间对象是**两个对象**：`Object.prototype.toString.call` 分别是 `"Module"` 和
`"Deferred Module"`，`import.defer()` 和 `import defer *` 拿到的是同一个（记录上有缓存）。

### 读延迟命名空间会先跑模块

§10.4.6 的 `[[Get]]`／`[[GetOwnProperty]]`／`[[HasProperty]]`／`[[DefineOwnProperty]]`／
`[[Delete]]`／`[[OwnPropertyKeys]]` 全部经过 `GetModuleExportsList`，而它的第一步就是
`EnsureDeferredNamespaceEvaluation`。`[[Set]]`、`[[GetPrototypeOf]]`、`[[IsExtensible]]`、
`[[PreventExtensions]]`、`[[SetPrototypeOf]]` **不**触发。
`IsSymbolLikeNamespaceKey` 里有两条例外：任何 `@@…` 键都不触发（否则
`Object.prototype.toString.call(ns)` 会跑一个模块），以及 `"then"`（否则 promise 把命名
空间当 thenable 检查时会跑一个模块）。

顺带三处必须逐个补的入口：`super[key]` 的读与写走 `lookup_key` 直查属性表（`OrdinaryGet`
从 `startObject` 开始对**每一环**问 `[[GetOwnProperty]]`，`OrdinarySetWithOwnDescriptor` 在
存储前问**接收者**的），`key in Object.create(ns)` 走的是 `has_own_or_inherited` 的原型链
循环，`Object.defineProperty` 在 `builtins/object.rs` 里就直接分派到命名空间那条路了。

### `~evaluating~` 与 `~evaluated~` 得是两个状态

`ReadyForSyncExecution` 对 `~evaluating~`／`~evaluating-async~` 答 `false`，所以
`ModuleStatus` 多了 `Evaluating`——原来求值一开始就标 `Evaluated`，后者一启动就把崩溃
短路和"正在求值"混成同一个值。真实的效果是 `import defer * as self from "自己"` 在自
己的求值过程中读自己是 `TypeError`（`errors/get-self-while-evaluating`）。

模块体抛错后，异常被记在记录上，状态按 §16.2.1.5.3.1 算 **`evaluated`**。原来的实现把
状态退回 `Linked`，于是第二次读会重跑模块体、抛出**相等但不同一**的对象，而
`errors/module-throws/trigger-evaluation` 比的是 `===`。

### 延迟请求的异步传递依赖照样跑

`GatherAsynchronousTransitiveDependencies`：`import defer * as ns from "./x.js"` 不跑
`./x.js`，但 `./x.js` 传递依赖里的**顶层 await 模块**会跑——异步模块的先后由到达它的图
决定，不能因为某个导入者先读了命名空间就换顺序。动态 `import.defer()` 没有导入者替它做
这一步，所以它自己做完再 resolve。

### 还差的

剩 4 条要真正的 `[[AsyncEvaluation]]` 排序（`flattening-order`、
`async-cycle-dependency-of-deferred-module`、两个 `get-*-while-evaluating-async`）：本引擎
把每个模块体**同步**跑完（`await_module_promise` 抽干任务队列），所以一个模块体挂起时
没有可观察的 `~evaluating-async~`，状态也只在整轮抽干后翻成 `evaluated`。这和
`module-code/top-level-await` 那 5 条失败是同一个缺口。

`dynamic-import` 顺手把 `import.source()` 的语法也收下了（静态的 `import source x from`
仍然拒绝并继续跳过）：源码文本模块的 `GetModuleSource` 按 §16.2.1.7.2 一律抛
`SyntaxError`，36 条 `catch/*import-source*` 因此通过。

## v0.17.37 — 2026-12-06

**直接 `eval` 的变量环境。**
`test/language` **23289 → 23323（99.3%）**，失败 **210 → 176**；`test/built-ins` 仍
**18351/18351、0 失败**。`eval-code/direct` 265 → **280/286**，`eval-code/indirect`
44 → **51/60**。

### `eval` 的 `let` 有自己的环境

§19.2.1.3 给每次求值建一个**新的**声明式环境，所以 `eval("let x = 3")` 之后 `x` 不该存在。
我们把 eval 体当普通脚本编译，顶层 `let` 就进了 realm 的全局词法表。现在解析器路径上多一个
`Compiler::eval_body`，把顶层的 `let`/`const`/`class` 编成 eval 帧自己的局部——`var` 不动，
那些归调用者的变量环境，由运行时负责。

`$262.evalScript` **不是** eval：test262 的 `global-code/script-decl-lex*` 要它建全局词法
绑定，而 `(0, eval)` 建不了。所以跑测试的宿主改成 `std.evalScript`（`--std`），那条路径
显式标成非 eval 体。

### `var` 撞上调用者的词法绑定是 `SyntaxError`

`let x; eval("var x")` → `SyntaxError`；但**间接** eval 不算，因为它的 `varEnv` 就是全局
环境，§19.2.1.3 那条"从 thisLex 走到 varEnv"的循环没有东西可走
（`eval-code/indirect/var-env-lower-lex-non-strict`）。这里有个陷阱：`eval_caller` 是
`Option<Option<usize>>`，外层 `Some` 只表示"字段被写过"，问 `is_some()` 永远为真——得
`flatten()`。

顺带：闭包表里每条 `GlobalDecl` 既可能是声明也可能只是**提及**，只有声明才该参与冲突检查
（否则 `for (let a …) eval("() => a")` 会被当成声明了 `a`）；`arguments` 也不算词法绑定。

### 严格 eval 的 `var` 是它自己的

`put_global`/`get_global` 里 `eval_scope` 现在排在调用者绑定**之前**：严格 eval 声明的名字
必须压过调用者的同名变量，且读和写要一致。`eval_scope` 也从单个 `Option` 变成**栈**，
因为 eval 会嵌套——`eval("var o='str2'; eval('o')")` 内层得看见外层。

### `eval("function NaN(){}")` 是 `TypeError`

`var` 走 `CanDeclareGlobalVar`（存在即通过），函数声明走 `CanDeclareGlobalFunction`（既有
属性不可配置时还要求它是可写可枚举的数据属性）。`ClosureVar` 因此多了 `is_function_decl`。

### `new.target` 在直接 eval 里

顶层 `eval("new.target")` 是 `SyntaxError`——§19.2.1.1 问的是**调用者的函数**，而脚本体不是
函数。箭头里也一样，要看的是最近的非箭头帧。`Function` 因此多了 `is_script_body`。

### 还差的

`var-env-*-new-delete`（eval 声明的绑定可删、删掉后闭包读取要 `ReferenceError`）、
`parse-failure-5`、`var-env-func-init-global-update-configurable`。

## v0.17.36 — 2026-12-06

**左值只解析一次：`x *= (eval("var x = 2"), 4)`。**
`test/language` **23276 → 23289（99.1%）**，失败 **223 → 210**；`test/built-ins` 仍
**18351/18351、0 失败**。`expressions/compound-assignment` 444 → **455/455（100%）**。

### 规范说 `lref` 只解析一次

§13.15.3：`lref` 在第 1 步求值，`lval` 第 2 步读出来，右值第 3–4 步，`PutValue(lref, r)` 第 7 步。
所以两边用的是**同一个**引用。可我们的字节码是 `get_var_ref x; <右值>; mul; set_var_ref x`——
解析了两次，而 `eval("var x = 2")` 在中间给调用者的变量环境**加了一个同名新绑定**，于是读的是
外层那个、写的是新的那个：

```js
function f(){ var x = 3; return (function(){ x *= (eval("var x = 2;"), 4); return x })() }
// 规范：内层 2（新绑定）、外层 12（老绑定）  我们原来：12 / 3
```

**参考实现也答错**，所以这一簇不能拿 oracle 对答案。

### Reference 是一个值

`ObjectKind::Reference(RefTarget)`：`Cell(Gc<Cell>)` 或 `Property { base, name }`（`base`
是 `undefined` 就是 §6.2.5.5 的不可解析引用）。字节码形状与参考一致，只是它的
`[obj, atom]` 两槽在我们这里是一个对象：

```
make_*_ref        [ref]              ; 现在就把绑定钉住
get_ref_value     [ref, v]           ; 不消耗 ref，像 get_field2
<右值> <运算符>
insert2           [v, ref, v]
put_ref_value     [v]
```

`make_var_ref` 走名字（全局对象 / 直接 eval 造出来的同名局部），`make_var_ref_ref` 走
闭包表里的 cell——**但那里也要先问 `eval_created_local`**，因为更早的一次 `eval("var x = 9")`
已经把它影子掉了，那种情况下读写都该落在新的那个上。`make_loc_ref`/`make_arg_ref` 找不到
cell 会把局部变量强制捕获（参考的 `capture_var`）。

### 只在需要时才这么做

`FnState::eval_can_declare` 由解析器填（`Function::has_direct_eval`，「本函数体内出现过
`eval(`」），因为编译器**必须先知道**才能决定要不要在右值之前钉住。没有 eval 的函数里
赋值一个字节都没变——所以这不是拿全局性能换正确性。

顺带修正了 `get_ref_value`/`put_ref_value`/`make_*_ref` 在操作码表里的栈效应：参考的
两槽引用（`pops 2, pushes 3`）在我们单槽形式上不成立，而 `compute_stack_size` 是拿它算
操作数栈容量的。

### 还差的

`with (scope) { x = (scope.x = 2, 1) }`（`assignment/S11.13.1_A6_T3`）同样要"先解析"，
但触发条件不是 eval 而是**右值自己创建了那个属性**，所以得在 `with` 里无条件钉住，还要
把"命中哪个 with 对象"也存下来。1 条测试，`with` 那套机制已经够微妙，暂时留着。

## v0.17.35 — 2026-12-06

**逻辑赋值也算 `NamedEvaluation`，模块命名空间的死区要抛。**
`test/language` **23260 → 23276（99.1%）**，失败 **239 → 223**；`test/built-ins` 仍
**18351/18351、0 失败**。`expressions/logical-assignment` **81/81（100%）**，
`module-code/namespace` 10 → 3。

### `x ||= function(){}` 里那个函数叫 `x`

`||=`/`&&=`/`??=` 的右值是 `NamedEvaluation` 的目标，和普通赋值一样。普通 `=` 那条路一直
是对的，逻辑赋值那条忘了 `set_name`，于是六个 `lgcl-*-namedevaluation-{function,arrow-
function,class-expression}` 全都得到空名字。

### 命名空间里未初始化的绑定

`export let x` 在模块求值完成前是可观察的——循环依赖、或者导入方在求值期间就碰了
`import * as ns`。此时读 `ns.x` 必须是 `ReferenceError`，我们答 `undefined`
（`namespace/internals/get-str-found-uninit` 及七个同类）。

绑定访问器是 `Callable::ModuleBinding`，那里现在检查 `Uninitialized`。`for…in` 还要单独
补一句：它走的是原始属性表，不经过 `[[GetOwnProperty]]`，所以从不触发那个 getter
（`enumerate-binding-uninit`）。

## v0.17.34 — 2026-12-06

**`finally` 正常结束时它的值不算数，而 `EvalError(1)` 得叫 EvalError。**
`test/language` **23253 → 23260（99.0%）**，失败 **246 → 239**；`test/built-ins` 仍
**18351/18351、0 失败**。`statements/try` 13 → 6。

### `finally` 的完成值

```js
eval('4; try { } finally { 5; }')          // undefined，不是 5
eval('9; try { 10; } finally { }')         // 10
eval('try { 39 } finally { 42; break; }')  // 42 —— 突然结束才带值
eval('try { 39 } finally { break; }')      // undefined
```

§14.15.3 step 7：完成正常的 finalizer 被丢弃，语句答的是 `try` 块那个值。突然结束
（`break`/`return`/`throw`）才顶替，而那时带的是 finalizer 自己算出来的值。

所以 finalizer 入口把 `<ret>` 存到旁边并**清空**，正常走到结尾时再恢复——`break` 在那
之前就跳走了，`42; break;` 的 42 因此留了下来；而裸 `break;` 留下的是空，正好是
`UpdateEmpty(F, undefined)` 要填的那个空。

### `current_callee` 看的是**最内层**那个

`Error` 的构造器从被调函数的 `_class` 槽读类名，而 native 没有自己的帧（记在
`current_native` 里），于是 `frames.last()` 给出的是**字节码调用者**——`EvalError(1)`
（不带 `new`）因此造出一个名字叫 `"Error"` 的实例。

但这个槽只在 native 是**最内层**时才对：`Iterator.prototype.take` 会去调脚本写的
`next`，那时 native 仍被记录着，而用户代码里的 `super()` 会拿到 native 的原型。所以
还要核对 `native_frames` 里记的帧深度等于当前深度——这一版最初的改法漏了这一步，
47 条 built-ins 立刻变红。

## v0.17.33 — 2026-12-06

**`using` 一条声明可以有好几个资源，而它们都必须被释放。**
`test/language` **23228 → 23253（99.0%）**，失败 **271 → 246**；`test/built-ins` 仍
**18351/18351、0 失败**。`statements/using` 74 → **79/80**，`statements/await-using`
87 → **97/98**。

### 一条 `using` 里的多个资源

```js
{ using a = x, b = y; }   // 释放顺序 b, a
for (using p = x, q = thrower();;) { }
```

原来只认第一个声明符：`b` 从不释放，而 `for` 头里第二个初始化器抛出时第一个也不会释放
（`initializer-disposed-if-subsequent-initializer-throws-in-forstatement-head`）。现在每个
声明符各自套一层区域——内层先结束，正好是 §9.5.5 的逆序——`for` 头也一样（那里资源活到
**整条语句**结束，不是一次迭代）。

### `await using` 真的等那个 promise

`using_dispose_async` 原来"调用一下、丢掉返回值"，注释还写着"本运行时没有 `Promise`"——
早就有了。于是 `async [Symbol.asyncDispose]() { throw e }` 的 rejection 没人接，既没进错误
状态也没进 `SuppressedError`。现在它压 promise，由编译器在释放子程序里 `await`：

```
using_dispose_init
catch L; using_dispose_async slot; await; drop; drop; goto M
L: using_dispose_merge
M: using_dispose_end
```

一个失败原样抛，两个失败合成 `SuppressedError`（§27.1.3.3 `DisposeResources` 5–6）。
这也让"块结束后的语句在另一个 microtask 里求值"成立
（`await-using-implies-await-if-evaluated`）。

### `using` 绑定不可赋值

和 `const` 一样，赋值是运行时 `TypeError`。`declare_using` 建的 `VarDef` 没设 `is_const`，
所以 `for (...) { x = ... }` 静默写进去了（`using-invalid-assignment-*-for`）。

### `for (using x in y)` 是非法的

for-in 没有释放点——循环就是资源的生命周期而它从不结束。参考也是这个名字的报错。

### `for (using …)` 的头判定反了

`ForDeclaration : using ForBinding`，所以判据和 `let` 一样：关键字后面跟着一个绑定。
原来问的是"绑定**之后**是不是 `of`/`in`"——恰好是规范 lookahead 限制**禁止**的那个形状，
于是每个经典 `for` 头都变成 `SyntaxError`。改成看前面那一刻，还要真的核对 `await` 后面
那个词是 `using`：只按词数跳过的话，`for (await new Promise(…); …)` 会把 `new` 当成
`using`、`Promise` 当成绑定名（`top-level-await/syntax/for-await-expr-new-expr`）。

### 模块顶层的 `using` 可以导出

`export { resource }` 原来报 `exported variable 'resource' does not exist`——那段代码里写着
"参考把它从 `add_global_var` 里排除了"。**参考确实也拒绝**，但 test262 说可以：顶层
`using` 是模块作用域的词法绑定，§16.2.3.1 只要求本地名可解析，没有任何条款排除它。这里
规范的答案更新，按规范来。释放点在模块求值结束时，也顺带对上了。

## v0.17.32 — 2026-12-06

**模板对象要有身份，属性定义要真的"定义"。**
`test/language` **23215 → 23228（98.8%）**，失败 **284 → 271**；`test/built-ins` 仍
**18351/18351、0 失败**。`expressions/object` 20 → 10，`expressions/tagged-template` 16 →
23（共 24），`expressions/template-literal` **57/57（100%）**。

### 模板对象按调用点缓存，并且真的冻结

```js
function run(){ tag`head${a}tail` }
run(); run();   // 两次必须拿到同一个对象
```

§13.2.8.1 把它放在 realm 的 `[[TemplateMap]]` 里、按 **parse node** 索引。运行时没有
parse node，而且这个引擎每次建闭包都会新建一个 `CompiledCode`，所以代码对象也不能当键
（`factory()()` 的两次调用会得到两个对象）。做法是编译期给每个站点发一个**进程内唯一**的
编号，写进 `Constant::Template`：同一个函数体的所有闭包共享它，每次 `eval` 编译新单元就
换新的——正好是 `cache-eval-inner-function` 要的「同一 eval 内相同、不同 eval 之间不同」。

顺带真的 `SetIntegrityLevel(frozen)`：原来只 `set_extensible(false)`，下标仍然可写可配置，
而 `template-object` 用 `verifyProperty` 逐条查。

### `define_array_el` 走的是 `[[Set]]`，不是 `CreateDataProperty`

计算键的对象字面量和类字段都用这个操作码，而它落到 `write_field_key`——普通赋值的路径。
于是 `{ ['__proto__']: v }` 沿原型链找到 `Object.prototype` 的 `__proto__` 访问器，**把原型
改了**，还不留下自有属性（`computed-__proto__`、`__proto__-duplicate-computed`）。

抽出一个 `define_field`（`CreateDataPropertyOrThrow`），两个操作码共用。它还要挡一件
`object_define_own_property` 挡不住的事：那个函数只校验**局部描述符**（内部调用传的是整份
`Property`，属性位不代表"描述符说了什么"），所以不可配置既有属性会被直接覆盖。补上后
`class C { static ['prototype'] = 1 }` 才按规范抛 `TypeError`。

### `{ __proto__: undefined }` 不改原型

§13.2.5.1 step 6：值不是对象也不是 `null` 时**什么都不做**。我们把原始值当成了"没有原型"，
结果 `{ __proto__: 1 }` 得到了 `null` 原型（`__proto__-value-non-object`）。

### `{* foo}` / `{async foo}` / `{get foo}` 是早期错误

修饰符吃掉了却没有 `( … ) { … }`，那就是压根不是属性定义。原来当成普通简写解析，然后运行
时报"名字未定义"，而规范要的是解析期 `SyntaxError`（`prop-def-invalid-{star,async}-prefix`）。

### BigInt 可以做属性名

§12.9.7 允许 `BigIntLiteral` 作 `PropertyName`，键是它的**十进制数值**：`{ 0x10n: 1 }` 的键是
`"16"`。走 `f64` 会把 `999999999999999999n` 舍入——而那正是测试挑的值——所以在十进制字符
串上做乘法。另外模板里的 `\01` 之类**不再**被标记成 legacy octal：`NotEscapeSequence` 不是
`OctalEscapeSequence`，带标签的模板写在严格模式里也合法。

## v0.17.31 — 2026-12-06

**class 的早期错误和 `this` 的初始状态。**
`test/language` **23192 → 23215（98.8%）**，失败 **307 → 284**；`test/built-ins` 仍
**18351/18351、0 失败**。`statements/class` 20 → 10，`expressions/class` 13 → 2。

### 派生构造函数返回 `undefined` 时得到的是**那个** `this`

```js
class D extends B { constructor(){ super(); return; } }
new D().prop   // 期望 1
```

`construct` 拿到的 `undefined` 被换成了它**自己**在调用 body 之前造的那个占位对象，而
`super()` 造的那个才是真正的实例。等 `undefined` 回来时帧已经没了，所以这件事只能在
编译期做：派生构造函数的每个 `return` 现在都落到 `this` 这个（词法）局部上——

* `return;` → `get_loc this; return`；
* `return <expr>` → `dup; is_undefined; if_false; drop; get_loc this; return`，因为只有
  运行到才知道值是不是 `undefined`（其它原始值是 `TypeError`，对象直接顶替 `this`）。

顺带解决的：`constructor(){ return; }` 还没 `super()` 时必须报 `ReferenceError`——读那个
局部本来就抛，只要让消息说 `this is not initialized`（参考的措辞，和 `let` 的
`cannot access 'x' before initialization` 不同）。

尾调用在这条路上要关掉：它在返回值上直接换帧，`this` 的替换就没机会跑了。

### `super()` 写在箭头里也要拒绝第二次

`PutInitChecked` 落到 var-ref 上时映射的是普通 `PutVarRef`，于是
`(() => super())()` 能重复初始化 `this`（`fields-run-once-on-double-super`）。
`put_var_ref_check_init` 这个操作码在表里早就有、实现里没有——补上，消息用参考的
`this is not initialized`（它走的是 `get_var_ref_checkthis` 那条路）。

### 匿名函数装进字段要拿到字段名

`static #f = () => 1` 的箭头函数名是 `"#f"`，`static f = function(){}` 是 `"f"`——字段
初始化器是 `NamedEvaluation` 的目标，我们一个都没命名。三种键各走各的指令：字面量用
`set_name`，私有名用 `#` 加上去，计算键用 `set_name_computed`。

### 类名必须在静态字段跑之前就定好

```js
var E = class { static f = this.name };   // f 求值时 E 还不叫 E
```

参考的做法是 `OP_set_class_name`——一个**编译期**标记，没有任何运行时效果，它把前面那条
`define_class` 指令的名字操作数补上。这也是为什么静态字段能看见正确的 `this.name`：名字
在 `define_class` 执行时就定了，而静态初始化器在那之后才跑。

### `super()` 的早期错误：`class C { static ['prototype']() {} }`

构造函数的 `prototype` 不可写也不可配置，而 `DefineMethod` 是
`CreateDataPropertyOrThrow`：对这样的既有属性定义必然失败，于是 `TypeError`。我们的
`define_key` 无条件覆盖。加一个会失败的 `create_data_property_key`，方法定义的两条路径
在失败时抛参考的 `property is not configurable`。

### `new.target` 在箭头里是外层的，不是自己的

`new.target` 之前复用 `in_function` 这个「能不能写 `return`」的标记，于是
`(0, eval)("() => new.target")` 能解析——而间接 eval 里根本没有外层函数可问，是
`SyntaxError`。拆出 `FnCtx::new_target_allowed`，箭头从外层继承它（不是设成 true）。

## v0.17.30 — 2026-12-06

**`.source` 多转义了一层，`toString` 干脆没转义，孤代理在 `.source` 里变成了 U+FFFD。**
`test/language` **23184 → 23192（98.7%）**，失败 **315 → 307**；`test/built-ins` 仍
**18351/18351、0 失败**。`literals/regexp` 从 4 类错收敛到 1 类。

### `EscapeRegExpPattern` 不能对每个 `/` 都加反斜杠

`source` 存的是**原文**。`new RegExp("\\/")` 的原文已经是 `\/`，那条 `/` 本来就被转义了，
再加一层就变成 `\\/`——`literals/regexp/S7.8.5_A1.4_T2` 断言 `eval("/" + "\\" + "/" +
"/").source === "\\/"`，我们答 `\\\\/`。只记一个「上一个字符是不是反斜杠」即可。

### `toString` 用的是内部槽，不是 `source` getter

§22.2.6.9 step 4 是 `ToString(Get(R, "source"))`。直接用槽就绕过了转义：

```js
String(new RegExp("/"))    // 我们 "///"  参考 "/\//"
String(new RegExp("a/b"))  // 我们 "/a/b/" 参考 "/a\/b/"
```

两者都重新解析成别的东西。抽成 `escaped_source` 共用一个实现，同时删掉 `print.rs` 里
第二份手写的转义（那份把 `\` 双写，和这一份对不上）。

### `print` 里的正则打印成 `{  }`

`print` 走的是 `interp::Printer`，不是 `print.rs` 的 `Printer`——两份打印器，前者没有
RegExp 分支。`print(/\//)` 原样输出 `{  }`，因为「没有可枚举属性」。补上后与参考逐字一致
（`/\//`、`/a\/b/`、数组里的 `[ /\// ]` 都对）。

### 孤代理：`String` 装不下，就一路换成 `Wtf8`

`RegExpData.source` 原本是 `String`，于是 `new RegExp("\ud800").source` 是 3 个 U+FFFD、
`length` 是 3 而不是 1。改成 `Wtf8` 后 `.source` 正确。顺带两处同源的丢失：

* `compile_text` 把孤代理拼成 `\uD800` 再交给引擎——引擎读 `char`，装不下，而
  `\uD800` 匹配的就是同一个码元，所以这不是改写语义；
* `String(obj)` 走 `to_string_strict` 返回 `String`，会把 toString 刚给对的孤代理再弄丢。
  改用 `checked_to_wtf8`。

### 组名和 lookbehind 的早期错误

* `(?<a\uD83D\uDF12>.)` 被读成叫 `a` 的组，转义被**静默丢掉**。`read_name_at` 现在
  遇到解不出的名字就整个作废，不是截断；空名的消息统一成参考的 `invalid group name`
  （原来还分了 `expecting group name` / `expecting '>'` 两种）。
* `(?<=a)*` 在**任何** flag 下都是 `SyntaxError`。Annex B 只把 `QuantifiableAssertion`
  放宽到 look**ahead**；零宽且**向后**的断言重复没有可给的含义。

### 还剩的 4 条：`eval` 里的孤代理

`S7.8.5_A*_T2` 用 `eval("/" + "\ud800" + "/")`。词法器读 `&str`，装不下孤代理，所以
eval 的源文本先按 `to_source_text()` 把孤代理拼成 `\uD800` 再交给解析器：**匹配行为已经
对了**（`test(孤代理)` 为 true），但 `.source` 报的是拼出来的 `\uD800` 而不是原来那个码元。
要连拼写也对，得让词法器读 WTF-8，那是另一件事。

## v0.17.29 — 2026-12-06

**模板的转义规则两个方向都反了，指令序言被第一个非 ASCII 字面量截断。**
`test/language` **23153/23499（98.5%）→ 23184/23499（98.7%）**，失败 **346 → 315**；
`test/built-ins` 仍是 **18351/18351、0 失败**。
`literals/string` 59/73 → **73/73（100%）**，`expressions/template-literal` 56/57。

### 无标签模板必须报错，带标签必须接受

§12.9.6.1 的 `TemplateCharacters` 含有 `NotEscapeSequence`，它的 `TV` 是**空**、`TRV` 是
原文——所以 `tag\`\01\`` 合法且 `cooked` 为 `undefined`。无标签时这条产生式不存在，
同样的文本是 `SyntaxError`。

词法器早就在做对的事（非法转义时记 `cooked: None`，因为它在扫描时不知道后面有没有
标签），但 `parse_template` 从不看那个 `None`。加一个 `tagged` 参数：

* 无标签 + `cooked == None` → `SyntaxError`（11 条 `invalid-*-escape-sequence-*`）；
* 带标签 → 照旧 `undefined`。

注意 oracle 在带标签那条上是**错的**（它对 `tag\`\01\`` 报 `malformed escape sequence`），
所以这一簇不能靠 diff oracle 验证。

### 字符串里的裸 U+2028 / U+2029 是合法的

`json-superset` 提案早已并入：§12.9.4 现在说「所有码点都可以字面出现在字符串字面量里，
除了收尾引号、U+005C、U+000D 和 U+000A」。我们用的是 `is_line_terminator`，把 U+2028
和 U+2029 也拒了（`line-separator`、`paragraph-separator` 及各 `-eval` 变体，8 条）。
改成只拒 `\n`/`\r`。

同一条规则在模板里的另一半**方向相反**：`TRV` 只把 `<CR>` 和 `<CR><LF>` 归一化成 `<LF>`，
U+2028 要原样保留——我们把它也折成了 `\n`，于是 `String.raw` 和 `raw[0]` 都答错
（`tv-line-terminator-sequence`）。

### 指令序言被第一个含反斜杠的字面量截断

```js
function f() { "\1"; "use strict"; }
// 期望 SyntaxError：Annex B 让八进制转义在整个 body 范围内非法
```

`directive_value` 见到含 `\` 的字面量就返回 `None`，而 `None` 的含义是**序言结束**——
于是后面的 `"use strict"` 不再被当作指令，body 一直按 sloppy 解析，那个非法转义也从未被
报出（9 条 `legacy-*-strict-explicit-pragma`）。

按规范，`"\1"` **是**一条指令（`StringLiteral` 本身合法），只是不可能等于 `use strict`：
`UseStrictDirective` 要求 SV **恰好**是 `"use strict"`，所以 `"\u0020use strict"` 只是
普通指令。返回值改成原文，比较自然失败，序言照常延续。

序言一旦延续，还要能回溯到**已经扫过**的转义。`had_legacy_octal()` 只描述当前 token，
对 `enter_strict` 那种「问题就在手边」的情形够用，但函数体不行——转义可能隔了好几个
token。词法器因此多一个 `legacy_octal_seen` 计数（`reset_legacy_octal_count` 由每个函数体
开头调用），序言结束时一次问清：`strict_seen && count > 0` 即早期错误。

这和参数名的处理是同构的，代码里早就写着「`"use strict"` retroactively makes the
parameter list strict」——同一件事，只是参数名的回溯做了，字面量的没有。

## v0.17.28 — 2026-12-06

**模块序言缺了四条早期错误，BigInt 的比较全都走了浮点。**
`test/language` **23121/23499（98.4%）→ 23153/23499（98.5%）**，失败 **378 → 346**；
`test/built-ins` 仍是 **18351/18351、0 失败**。`module-code` 557/596 → 568/596。

### 模块序言的四条早期错误

* **重复导出从未检查。**`ExportEntries` 的 `[[ExportName]]` 必须唯一（§16.2.3.1），
  但两条 clause 可以隔很远，所以这是一趟全 body 的扫描，`exported_names` 一条条累积：
  `export { x }; export { x }`、`export { x as z }; export { y as z }`、
  `export default x; export { y as default }`、`export { x as z }; export * as z from "m"`——
  五种拼法全都要报。
  **`export * from "m"` 不贡献任何名字，而且不需要特判**：它的 `ExportEntry` 是
  `[[ModuleRequest]]: none`，§16.2.1.1 让 `[[ExportName]]` 从 `null` 开始，只有
  `BoundNames` 调用才填。所以 `export { x } from "m"; export * from "m"` 合法，而
  `export * as z` 是另一个产生式、确实贡献 `z`。
* **`import { x as eval }` 被接受。**`ImportedBinding` 是 `BindingIdentifier`，模块代码
  永远严格，所以 `eval`/`arguments` 是早期错误。这里只调了 `declare_lexical`（查重），
  name 检查一条没有——裸形式 `import { eval }` 于是拖到解析期之后，报
  `Could not find export 'eval'`：一个**链接期**错误出现在要求解析期错误的地方。
* **`export default function F(){}` 的 `F` 不是绑定。**这条产生式按**表达式**解析，
  于是具名函数的 `F` 既没进模块作用域也没参与查重，`class F{}; export default function F(){}`
  静默通过。它是**词法**绑定而不是提升的函数声明：§16.2.3.1 只把
  `export HoistableDeclaration` 放进 `VarDeclaredNames`，这条不是那个产生式。
* **`export { "foo" as "bar" }` 没有 `from` 也被接受。**§16.2.3.1 让
  `ReferencedBindings of ExportClause` 含任何 `StringLiteral` 成为早期错误——本地位置上的
  字符串根本没有可指的绑定。带 `from` 的同一个写法仍然合法。

另外 `parse_module_name` 走了 `expect_ident`，而 `ModuleExportName` 是 **IdentifierName**：
任何保留字都合法，名字位置的检查一条都不适用。于是 `export { _await as await }` 和
`import { if as if_ }` 全被拒（`instn-named-id-name`）。

### BigInt 的比较：三处都错在「先变成浮点」

* **BigInt × String 该走 `StringToBigInt`。**§7.2.13 第 3.d-3.e 步是
  `let ny = StringToBigInt(py)`，不是 `ToNumber`。
  `"9007199254740993" > 9007199254740992n` 为真，正是因为在整数域里比较；
  先把字符串折成 double 就两者相等了。而 `StringToBigInt("0.")` 是 `undefined`
  （语法是 `StringIntegerLiteral`，没有小数点和指数），所以 `1n > "0."` 是 `false`。
* **BigInt × Number 该精确比较。**f64 是 `m * 2^e`（`m` 是 53 位整数），把 bigint 按同一个
  2 的幂缩放之后就是整数比较，任何宽度都成立。原来超过 `i128` 就把 **bigint 转成 f64**
  ——四舍五入到最近的双精度。而
  `0xfffffffffffff7ff…n < Number.MAX_VALUE`（256 个十六进制位）恰好由 2^971 处的**一位**
  决定，舍入正好把它抹掉。
* **BigInt × Symbol 该抛。**`3n < Symbol()` 是 `TypeError`，我们答 `false`——`Value::to_number`
  是全函数（`Number(x)` 也要用它），所以检查提到一个具名的小助手 `to_number_operand` 里。

### 字符串比较是码元序，不是码点序

`"\uDC00" > "\uD800"` 为真，因为 0xDC00 > 0xD800。原来用
`to_string_lossy().cmp(...)`——**恰好**在孤立代理处把两边都换成 U+FFFD，于是判等。
换成逐 UTF-16 码元比较（`JsString` 的码元缓存让第一次访问之后全是 O(1)，不分配）。
两者的差别只在「代理对遇上 U+E000 以上的 BMP 字符」时显现：码元序里 astral 字符的首个
码元是 0xD800–0xDBFF，小于 0xE000–0xFFFF。

## v0.17.27 — 2026-12-06

**间接 `eval` 继承了调用者的严格模式。** `test/language` **23105/23499（98.3%）→
23121/23499（98.4%）**，失败 **394 → 378**；`test/built-ins` 仍是 **18351/18351、0 失败**。

§19.2.1.1 第 4 步：eval 代码变严格的条件是「调用者是严格代码**且这是直接 eval**」。
两个条件，我们只判了一个：

```js
"use strict";
var s = eval;
s('var eval;');   // 间接 eval → sloppy → 合法
eval('var eval;'); // 直接 eval → strict → SyntaxError
```

`compile_global_script` 里那句 `let strict = self.current_strict()` 无条件继承，于是间接
形式也被当成严格代码，`var eval`/`var arguments`/`eval = 42` 全被拒
（`statements/variable/12.2.1-{9,10,20,21}-s` 四条，加 `eval-code/indirect` 里的几条）。

区别的判据本来就在手边：`eval_site_at_cursor()` 返回 `Some` 才是直接调用——紧邻的注释
已经在用它区分 `(0, eval)('super.x')` 与 `eval('super.x')`，只是没用在严格性上。
改成 `site.is_some() && self.current_strict()`。

源码自带 `"use strict"` 的路径不受影响：指令序言由解析器自己读，那正是脚本变严格的方式。

## v0.17.26 — 2026-12-06

**`ToNumeric` 做成了 `ToNumber`，算术运算的 `ToPrimitive` 顺序反了。**
`test/language` **23087/23499（98.2%）→ 23105/23499（98.3%）**，失败 **412 → 394**；
`test/built-ins` 仍是 **18351/18351、0 失败**。

### 一元 `-` 和 `~` 对装箱 bigint 失效

`-x` 与 `~x` 定义在 **Numeric** 上，不是 Number 上——§13.5.5/§13.5.6 里是
`Numeric::unaryMinus` 与 `Numeric::bitwiseNOT`，bigint 精确地答。

`Neg`/`Not` 先匹配 `Value::BigInt`，所以 `~5n` 一直是好的；落到 `numeric()`（即
`ToNumber`）的**装箱**形式则被折成浮点：

```js
~Object(5n)   // TypeError: cannot convert bigint to number
-Object(5n)   // 同上
```

新增 `to_numeric()`：先 `ToPrimitive(number)`，再按结果分支。`Neg`、`Not`、
`advance_numeric`（`++`/`--`）共用。`+Object(5n)` 仍然抛——一元 `+` 是 `ToNumber`，
规范就是这么定的，两条路径因此必须分开。

### 二元算术：先求右操作数的 `ToPrimitive`

§13.15.3 第 1–3 步是 `lprim = ToPrimitive(lval)`、`rprim = ToPrimitive(rval)`，
**然后**才判是否同型。原来的代码反着来：

```rust
let right = self.numeric(raw_right)?;   // 先右
let left  = self.numeric(raw_left)?;
```

后果可观察：`{valueOf(){log.push("a")}} & {valueOf(){log.push("b")}}` 的日志是 `b,a`；
左操作数 `valueOf` 抛异常时右操作数先被求值，于是「左侧的副作用没发生」
（`S11.10.1_A2.3_T1`、`order-of-evaluation`）。

### 二元算术：按**原始值**判断 bigint 分支

同一个地方还有第二个错。原来用 `matches!(raw_left, Value::BigInt(_))` 挑 bigint 分支
——看的是栈上的**原始值**。`Object(5n) & Object(3n)` 两边都还是对象，于是走 `ToNumber`
路径抛「cannot convert bigint to number」，而 `Object(5n) & 3n`（有一边已经是 bigint）
反而正常。改成先 `ToPrimitive` 两个，再按原始值判型。

两处都修好后，`expressions/{bitwise-and,or,xor}` 各 30/30、`left-shift` 45/45、
`right-shift` 37/37。

## v0.17.25 — 2026-12-06

**`instanceof` 绕过了它自己的协议，提案测试被算成了失败。**
`test/language` **23071/23745（97.2%）→ 23087/23499（98.2%）**，失败 **674 → 412**；
`test/built-ins` 仍是 **18351/18351、0 失败**。

分母变小了 246：250 条 `import-defer`/`source-phase` 提案用例从 FAIL 改判为 unsupported。
这不是把红的涂成灰的——下面第 2 节说明为什么只有一部分能这样改，以及为什么另外 242 条
必须继续跑。

### `instanceof` 直接调了 `OrdinaryHasInstance`

`Instanceof` 指令调的是 `instance_of`，也就是 §10.3.6.2 的 `OrdinaryHasInstance`。可是
§13.10.2 的 `InstanceofOperator(O, C)` 在它前面还有三步：

1. `C` 不是对象 → `TypeError`；
2. 取 `C[Symbol.hasInstance]`，有就调它；
4. `C` 是对象但不可调用 → `TypeError`。

少了第 1 步和第 2 步，`true instanceof true`、`1 instanceof Math` 都静默返回 `false`
而不是抛；`f[Symbol.hasInstance] = ...` 这种定制完全被忽略。9 条 `expressions/instanceof`
归零。

要注意两个函数的分工，别把两者合并：`ordinary_instance_of` 的 step 2 是「不可调用就返回
`false`」（`Function.prototype[Symbol.hasInstance]` 走它，`f.call(null, x)` 那条路径依赖
这个宽容），`instance_of_operator` 才抛。改错方向会把 40 条变成红。

### 提案测试：只有「解析不进去」才算不支持

`import-defer` 与 `source-phase-imports` 两个语法提案都不支持（`qjs` 2026-06-04 也不支持，
所以没有 oracle）。它们此前被算成 248 条**失败**，把 97.2% 压在那里。

但直接按 feature 跳过是错的，而且错得可测：这两个标签下共 ~490 条用例，其中 **242 条是
负例**——要求这段语法被拒绝，而一个根本不认识它的解析器恰好满足全部 242 条；按 feature
一刀切会删掉 242 条**正在通过**的用例。这正是源码里那条注释当年拒绝跳过的理由。

正确的分界线在源码里判不出来，要等运行结果：**正例 + 我们真的没解析进去 = 不支持**。
把判定从 `unsupported_reason`（运行前）挪到 `judge`（拿到 stderr 之后），条件是
「非负例，且输出里有一条以 `SyntaxError:` 开头的行」。这样一来：

* 248 条正例的解析失败 → unsupported；
* 242 条负例照跑，继续通过；
* 4 条**能解析**的正例照跑——它们是普通 ES（`import defer from "x"` 是名为 `defer` 的
  *默认导入*，特性标签来自 fixture），其中 2 条通过、2 条失败。失败的那 2 条保留为失败：
  能解析而挂在运行时，那是真 bug 的形状，不该被这条规则吸收。

验过通过数没有下降（23087 → 23087，不是 −2）。

### 三条语法早期错误

* **`for-of` 的右侧是 `AssignmentExpression`，`for-in` 的是 `Expression`。**两者不同是
  可观察的：`for (x in {a:1}, {})` 合法（`,` 属于序列表达式），`for (x of [], [])` 是 `)`
  处的 `SyntaxError`。我们两个都用完整 `Expression`，于是三条 `for-of/head-*-no-expr` 全红；
  改的时候顺手把 `for-in` 一起收紧，`for-in/head-expr-expr` 立刻反过来红——所以按 `is_of`
  分支。
* **Annex B 只延伸普通函数声明。**`if (1) function f(){}` 合法，`if (1) function* g(){}`
  不合法——`B.3.2` 把 `IfStatement` 延伸到 `FunctionDeclaration`，而 `GeneratorDeclaration`
  是另一个产生式；`label: function* g(){}` 同理（`LabelledItem : FunctionDeclaration`
  也没有生成器形式）。四条 `statements/if/*gen*` 归零。

## v0.17.24 — 2026-12-06

**一个只会看一半的检查，报了一整年的绿。** 源码与测试**没有变化**：`test/language`
仍是 **23071/23745（97.2%）**，`test/built-ins` 仍是 **18351/18351、0 失败**。
这一版修的是发布链。

### `crates/*/Cargo.toml` 里根本没有 pin

`[workspace.dependencies]` 里的五个精确版本 pin 是「每次发布必须一起改」的那五个，
而 `scripts/check-versions.py` 只 glob `crates/*/Cargo.toml` —— 那里写着的是

```toml
quickjs-compile.workspace = true
```

**没有 `path = `，所以一条也扫不到**。它每次只查到 `quickjs-capi` 里那两条改名的依赖
（`engine`、`js-gc`），然后打印「every internal dependency names the workspace version」。
五个 pin 停在 `0.17.19`，而 workspace 版本是 `0.17.23`，检查器说没问题。

这比没有检查更坏：脚本自己的文档引用了 `Cargo.toml` 里那段「漏改的后果」的注释，
然后没有检查注释说的那张表。

### 后果：v0.17.23 发不出去

`cargo publish` 把 path 去掉只留版本，于是 `quickjs-pure` 的 tarball 去 crates.io 解析
`quickjs-compile = "0.17.19"`——**能解析**，因为 0.17.19 真的在 registry 上。然后拿那个
旧 crate 编译本版源码：

```
error[E0432]: unresolved import `js_compile::Opcode::WithHasVar`
  --> src/interp.rs:11507:13
```

`WithHasVar` 是 0.17.21 才加的。`publish.sh` 的 `dependency_not_published` 豁免也救不了
——它判的是「依赖尚未发布」，而 0.17.19 **已发布**。所以失败信息读起来像 `quickjs-pure`
自己的源码编译错误，搜索起点在错的文件里。

### 修了什么

* 根 `Cargo.toml` 的五个 pin 跟着 `workspace.package.version` 一起改到 0.17.24。
* `check-versions.py` 现在**先扫根 manifest**：`[workspace.dependencies]` 里每个
  `path = …` 项（含 `package = "…"` 改名的）都要带本版版本号，且五个内部 crate 一个都不能缺
  （删掉一条条目原本也是隐形的）。顺带验了它会报错：把 `quickjs-compile` 改回 0.17.19，
  立刻 FAIL 并 exit 1。

### 版本号为什么跳过 0.17.20–0.17.22 的 crates.io

那三个 commit 的 `[workspace.dependencies]` 同样停在 0.17.19，其中 **0.17.21 与 0.17.22
必然发不出去**：它们的 `quickjs-pure` 源码用了 0.17.21/22 才加的 `WithHasVar`、
`with_get_var`、`with_put_var`，拿 0.17.19 的依赖编译是必然失败。要发就得改写那三个已
推送的 commit 或移动它们的 tag。

选择是**不改写已发布的 tag 和 GitHub release**：v0.17.20/21/22 保留为 GitHub-only 的
源码历史（tag 指向真实提交，可检出、可本地构建、`check.sh` 全绿），crates.io 从
0.17.19 直接到 **0.17.24**——这一版含前三版的全部内容。宁可让 registry 上的版本号有
缺口，也不要让 tag 和它实际发布的字节对不上。

### 顺带：`release.sh` 在 macOS 的 bash 3.2 下跑不起来

```bash
run git tag -a "$tag" -m "release: $tag（${headline:-$tag}）"
#                            ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ unbound variable
```

bash 3.2 把紧跟 `$tag` 的 `（` 的 UTF-8 续字节（`\xef\xbc\x88`）当成变量名的一部分，
于是 `set -u` 下报 `tag\xef\xbc\x88: unbound variable`。只在「tag 尚不存在」的那条分支上
触发，也就是**每个版本第一次发布**时必炸。改成 `${tag}（…）`，花括号把名字断开。

## v0.17.23 — 2026-12-06

**常量折叠删掉了别人要跳进去的那条指令。** `test/language` **23034 → 23071（97.2%）**，
逐用例 **+37 / −0**；`test/built-ins` 仍是 **18351/18351、0 失败**。

### `if (a && false)` 会走错分支

一个真正的语义错误，不是覆盖率问题：

```js
var d = {};
if (d && d.configurable && false) print("then"); else print("else");
// 我们打 "then"
```

`&&` 的链在末尾产出一个标签，最后那个操作数紧贴在语句自己的条件跳转前面。
`fold_constant_conditions` 看到「常量 + 条件跳转」就**把两条都删掉**，可那个常量前面
正有一个标签指着它 —— 于是标签的槽位空了，而空槽位会解析到**下一条还存在**的指令，
也就是跳转的另一侧。链结束处的标签成了「跳到 then」。

修法是给折叠加一道守卫：`is_label_at(label_at, index + 1)` 时不折。这是保守方向
（少做一个优化），不会生成错误的码。

**它为什么一直没被发现：** 受影响的分支必须有标签指向、且条件里带常量 `false`。真实代码
里 `descriptor && descriptor.configurable && false` 这种写法几乎不存在，但 test262 的
生成器恰好这么写——`forbidden-ext/b2` 那一族 32 条（class 方法、生成器、async 方法、
对象方法、箭头函数的每一种组合）全都带着它，全红。

### `class extends` 要 `IsConstructor`，不是 `IsCallable`

§15.7.14 第 9 步在**读 `superclass.prototype` 之前**就拒绝没有 `[[Construct]]` 的父类。
箭头函数和生成器都可调用但不可构造，所以 `class A extends (() => {})` 必须是 `TypeError`，
而且那个被 `defineProperty` 挂上去的 `prototype` getter **一次都不能跑**
（`subclass/superclass-arrow-function` 就是靠 getter 里 `throw` 来验证的）。
原先用 `is_callable()`，于是先读了 `prototype`，getter 抛出的 `Test262Error` 盖住了
本该有的 `TypeError`。

### 一次误诊，记在这里

最初看到 32 条 `forbidden-ext` 的失败信息里写着
`If this test defined an own "caller" property on the inner function, then it should be
accessible…`，就判断成了 `arguments`/`caller` 的映射语义问题，甚至准备去查
`Function.prototype.caller`。实际那条 `assert` 在一个 `if (descriptor && descriptor.configurable
&& false)` 里 —— **它根本不该被执行**。报错信息描述的是「如果分支跑了会怎样」，
而分支本身跑错了。

记下来的理由：这 32 条的失败信息全都指向一个**不存在**的功能缺口，而真正的成因
（折叠删标签目标）在另一个文件里、和 `caller` 毫无关系。失败信息是观察到的现象，
不是诊断。

### 仍然不对的

`statements/class` / `expressions/class` 还剩约 20 条，没有共同成因：静态初始化器的
`this` TDZ、私有字段在计算属性名里的可见性、直接 `eval` 里的 `new.target` /
私有名、`getter`/`setter` 单元素访问器应为不可配置的报错。

## v0.17.22 — 2026-12-05

**`GetBindingValue` 的第二次 `HasProperty`。** `test/language` **23024 → 23034**，
逐用例 **+10 / −0**；`test/built-ins` 仍是 18351/18351。`statements/with` **181/181（100%）**。

### 同一个问题要问两遍

§9.1.1.2 里 `HasBinding`、`GetBindingValue`、`SetMutableBinding` 是**三个**操作，
各自独立地问 `[[HasProperty]]`。所以 `with (proxy) { Object() }` 的陷阱顺序是
`has, get Symbol.unscopables, has, get` —— 两个 `has`。v0.17.21 只做了第一个，
读和写直接用 `get_array_el`/`put_field`，少了一个。

补上的是 `with_get_var`/`with_put_var` 两个指令（`opcode.rs` 里早已声明 113/114，
运行时一行没有）。**格式改了**：参考的 `atom_label_u8` 把「找不到就跳到外层」的标签和
`is_with` 标志烘进指令里，而这里的守卫已经是独立指令，所以只需要「第二次 `HasProperty`
+ 取/存」这半截 —— `atom` 5 字节即可。`n_pop`/`n_push` 也一并修正（声明是错的，
而栈深正是从这张表算的）。

栈序按 `put_field`（`obj value`）而不是参考的 `value obj`：这样 `perm3`/`insert2`
的重排序列能和 `o.x++` 的成员表达式路径共用。

### 解析必须先于右值

```js
with (env) { (function(){ "use strict"; NaN = (delete env.NaN, 0); })(); }
// 期望 ReferenceError
```

§13.15.2 的顺序是 `ResolveBinding` → 求右值 → `PutValue`。那个 `has` 发生在**右值之前**，
右值删掉属性正是为了让写回时失败。原来的顺序是「求右值，然后守卫」，守卫看到的是删除之后
的状态，落到外层，抛的是 `TypeError`。

新增 `with_assign`/`with_update`，替掉 v0.17.21 那个「编译成 with 对象成员」的临时办法 ——
成员表达式的接收者确实先求值了，但**守卫**不是成员表达式的一部分。现在守卫（`has` +
`unscopables`）在右值之前、`with_put_var` 里的第二次 `has` 在右值之后，正好是规范的两步。
顺带删掉「只在 sloppy 下走拆分」的妥协：`with_put_var` 做全了 `SetMutableBinding` 的
第二次 `has`，两种模式现在都对，**−0**。

### 一处白跑

隐藏局部 `<with>` 原来只豁免「自己那一个」名字的守卫，读外层 `with` 的隐藏局部时会被
**别的** with 对象守卫一遍（问 `o` 有没有叫 `<with>` 的属性，永远 `false`，白跑一趟
而且陷阱可数）。现在 `with_names` 里的名字一律不进守卫链。

## v0.17.21 — 2026-12-05

**`with` 里的引用：一次求值，不是两次。** `test/language` **22822 → 23024（97.0%）**，
逐用例 **+202 / −0**；`test/built-ins` 仍是 **18351/18351、0 失败**。
`statements/with` 122 → 174，`compound-assignment` 389 → 433，`assignmenttargettype` **324/324**。

### `HasBinding` 不是 `HasProperty`

§9.1.1.2.1 有两步：`HasProperty`，**然后**看对象的 `Symbol.unscopables` 有没有列出这个名字。
所以 `globalThis[Symbol.unscopables] = { v: true }` 之后 `with (globalThis) { v }` 读到的是
**外层**的 `v`。漏掉第二步，`unscopables-with*` 一族 32 条全红（散在 function /
arrow-function / generator / async-function 每个目录一份）。新指令 `with_has_var`
把两步合起来，读、写、`delete` 三处共用。

### `delete p` 删的是 with 对象的属性

`with (o) { delete p }` 里 `p` 是一个 Reference，base 是 `o`，所以删的是 `o.p`——即使
全局有个 `p`。原来直接编译成 `delete_var p`，删掉的是全局的，于是 `S12.10_A1.*` 里每条
`del = delete p3` 之后所有 `p3` 都成了 `ReferenceError`（29 条）。

### 位置决定遮蔽

```js
function f(){ with (o) { var v = 1 } }   // 写 o.v —— with 在 f 体内，比 f 的环境更近
with (o) { function g(){ var v = 1 } }   // 写 g 的局部 v —— with 在 g 之外
```

两条都对。「是不是本函数的局部变量」不能单独决定要不要守卫：得看这个 `with` 是
**本函数开的**还是**创建本函数时就已经开着的**。`FnState::inherited_with_names` 记住后者。
混为一谈时必然有一族红 —— 之前正是如此。

### 读改写必须把对象求值一次

`x += 1`、`x++`、`x ||= v` 是「读同一个引用，再写回同一个引用」。两个独立的守卫在
**读会改变答案**时就错了：

```js
var scope = { get x(){ delete this.x; return 2 } };
with (scope) { x++; }    // scope.x 应为 3
```

写守卫重新问了一次 `has`，此时属性已被删掉，于是落到外层，`scope.x` 永远是 `undefined`。
做法不是实现参考那套 `with_make_ref` 引用对象（指令都抄过来了，运行时一行没有），而是
把名字编译成 with 对象的**成员**：`get_field2`/`put_field` 本来就把接收者求值一次。
**只在 sloppy 下走这条路**——`put_field` 是 `[[Set]]`，而 `SetMutableBinding` 要先问
`HasProperty`、strict 下属性没了就抛 `ReferenceError`；少了这一问，strict 的
`with (o) { x |= 4 }` 会把被删的属性重新造出来（15 条，原本因为旧路径恰好抛错而通过）。
下一版用 `with_put_var` 补全了这一步，妥协随之删掉。

### 四条语法早期错误

单语句位置的 `function` 声明（穿透标签；`async function` 连 Annex B 的例外都没有）、
`var` 反过来是 `Statement` 而不是 `Declaration`（`if (1) var x = 1` 合法）、
`ExpressionStatement` 的 `[lookahead ∉ { let [ }]`、以及 `with (e) s` 的完成值是
`UpdateEmpty(s, undefined)`——空 body 也产出 `undefined`，不继承上一条语句的值。

### 顺带

strict 下 `eval++` 与 `eval = 1` 是同一条早期错误（§13.4/§13.15 都过 `AssignmentTargetType`）；
`({}) = 1` 不是解构目标而 `({} = 1)` 是；strict 形参名报 "argument"；`eval => 1` 也过参数检查。

## v0.17.20 — 2026-12-05

**十一条各自独立的规则。** `test/language` **22629 → 22822（96.1%）**，逐用例 **+193 / −0**；
`test/built-ins` 仍是 **18351/18351、0 失败**。

### 标识符用真的 UCD 表

`is_alphabetic()` 是对 `ID_Start` 的粗略近似：它把 `Other_Alphabetic` 里那些不是
`Alphabetic` 的字符算进去了，又把 `ID_Continue` 独有的组合符漏掉了。新增
`scripts/gen-unicode-id-tables.py` 读 `DerivedCoreProperties.txt`，生成
`crates/quickjs-parse/src/unicode_id_tables.rs`（1509 段）。`identifiers` 目录 268/268。

### `Number::toString` 需要一个能被编译器看见的位置

数值属性键必须走规范的数字转字符串，`get 0.0000001(){}` 绑定的是 `"1e-7"`。
这个函数原来在 `quickjs-pure`，编译器看不到它，于是自己用 `format!("{}")` 兜底 ——
对 `1e-7` 给出 `"0.0000001"`。搬到新的 `crates/quickjs-compile/src/number.rs`，
由 pure 重新导出。

### `(y)++` 不是「非变量」

§13.4 把操作数当 `LeftHandSideExpression` 求值，括号不改变它是一个 Reference。
原来直接读 `argument.kind`，于是所有带括号的目标都报「increment of a non-variable」——
语言里没有这个错误。

### `GetArrayEl` 的 §7.1.1 顺序

`ToPropertyKey` 必须在 nullish 检查**之后**：`o[Symbol.toPrimitive 抛异常]` 在 `o` 为
null 时应该先抛 `TypeError`。`GetArrayEl`/`GetArrayEl2`/`GetArrayEl3` 都改了；
`PutArrayEl` 刻意不动（参考实现是那个顺序）。

### 严格模式的五道早期错误

箭头函数体、函数名在**体**里才发现严格时的补查、单标识符箭头形参、
async 箭头形参列表是 async 上下文。

### async 协程帧的 `callee`

`special_object 2`（函数自名绑定）取的是帧里的 `callee`，协程帧没设。现在设了。

### 可挂起的体里没有尾调用

`function* g(){ return f(yield) }` 的 `return` 不是返回给调用者，而是 `return_async`。
尾调用会把帧换掉、把被调用者的结果直接交给恢复者，于是 `it.next(42)` 得到
`{done:true, value:undefined}`。参考实现在这里发 `call1` + `return_async`，
对可挂起的体根本没有尾调用形式。照做。

### 符号键方法的 `.name`

`[sym](){}` 的 `name` 是 `"[desc]"`，无描述的符号是 `""`。

### 类字段走 `object_define_own_property`

字段初始化器是在**自己的**属性上定义，冻结对象要抛 `TypeError`，Proxy 的
`defineProperty` 陷阱要跑。原来直接 `define`，两件事都漏了。改成走内部方法并用 `?`
传播 —— `unwrap_or(false)` 会把「定义失败」当成「定义成功」。

### `eval("var a")` 与参数作用域

§19.2.1.1 第 8 步：直接 eval 的 `var` 与形参同名是 `SyntaxError`。

### `static constructor;`

类里不能有叫 `constructor` 的字段。顺带修了测试运行器：`"use strict";` 要插在 hashbang
**之后**，否则 `#!` 开头的用例全线语法错。

## v0.17.19 — 2026-12-05

**迭代器关闭的四条规则，和 TDZ 写入的缺失。** `test/language` **22537 → 22629（95.3%）**，
逐用例 **+92 / −0**；`test/built-ins` 仍是 **18351/18351、0 失败**。

四个 `dstr` 目录全部清零：`expressions/assignment/dstr` 30 → 0、
`statements/for-of/dstr` 25 → 0、`statements/for-in/dstr` 4 → 0、
`expressions/object/dstr` 3 → 0。

### 迭代器关闭：一个错误的 `continue` 牵扯出五处

起点是 19 条「模式中途异常时要关闭迭代器」。挖下去发现 `Interp::catch_here` ——
异常展开时扫栈找 catch 标记 —— **跳过了 `CatchOffset(0)`**，而那是枚举器标记，
不是空标记：

```rust
if let Value::CatchOffset(offset) = top {
    if offset == 0 { continue; }   // 参考实现是 JS_IteratorClose(…, TRUE) 再继续
```

后果远大于解构：**任何函数体抛异常退出的 `for of` 都不会关闭迭代器**。
`for (const x of xs) { throw new Error }` 从来没调用过 `return()`，而我们一个测试都没发现。
改为按参考实现展开：关掉迭代器，继续往外走。

沿着这条线又找到四处：

* **`next()` 抛出时不该关闭。**`[ , ] = iterable` 要求 `returnCount === 0`。参考实现的做法是
  在 `js_for_of_next` 返回 −1 前把迭代器槽位写成 `undefined` —— 关闭路径看到 `undefined`
  自然跳过。照做。
* **`next` 不可调用是 `IteratorNext` 的错，不是 `GetIterator` 的。**我们把它提前到
  `for_of_start`，于是 `[...{}[yield]] = it` 在挂起之前就抛 `TypeError`；而它在
  `yield` 处停下、由 `it.return()` 去关闭的路径根本走不到。移回 step。
* **`for await` 的标记要在 step 前禁用、await 后恢复。**否则 Promise 拒绝会被关两次：
  `AsyncFromSyncIterator` 自己关一次，循环的标记再关一次（`for-await-next-rejected-promise-close`
  数到 `returnCount === 2`）。
* **成员目标要在取值之前求引用。**`[ {}[thrower()] ] = iterable` 的 `nextCount` 必须是 0 ——
  引用先算、且算它时异常仍要关闭迭代器（因为那一步记录还活着）。数组模式与 rest 都改成
  先算引用（`prepare_member_target` / `store_member_value`）。
* **模式本身是一个「打开的迭代器」。**`function* g(){ [ {} = yield ] = it }` 被 `return()`
  恢复时要关闭它。为此 `destructure_array` 注册一个 `has_iterator` 的跳转目标，
  `emit_unwind_for_return` 的 `nip_catch` 正好能露出它留下的 `iter next` 对。

### TDZ：写入从来没检查过

`x = 1; let x` 不抛异常。`PutLocCheck` 检查的是**要存进去的值**是否 `Uninitialized` ——
那个值永远不是；应该检查**槽位当前的内容**。闭合变量（`PutVarRefCheck`）与词法全局
（`put_global`）三条路径全缺同一件事。读一直是好的，所以只有写入漏了。
顺手带上 `statements/let/*-set-before-initialization` 三条。

### 对象展开丢掉全部符号键

`CopyDataProperties` 里有一行 `if as_key.is_symbol() { continue; }`，注释写「展开只复制字符串键」。
§7.3.25 第 4 步走的是 `[[OwnPropertyKeys]]`，符号键也在内。所有 `{...o}` 与所有对象 rest
元素都在静默丢符号键。同时对象 rest 的排除表原本被压成字符串，于是
`{[sym]: a, ...rest}` 排不掉 `sym` —— 现在整条链用 `PropertyKey`，符号按身份比较。

### 解析器的四道早期错误

`[...x,]`、`[...x = 1]`、`{...rest,}`、`{rest = 1}`、严格模式 `{ eval = 0 } = {}`。
前两个形态作为**字面量**合法，所以不能在书写处报错；记录在一张按 span 索引的旁表里
（和已有的 `cover_inits` 同一手法），等字面量真的被当作模式时再报。

### 仍然不对的两处（已记录，未修）

* `{[k]: o.p} = src` 的求值顺序：目标是成员时，规范要求**先算目标引用再读源属性**，我们相反。
  要改得在已经通过 900 条的模式路径里做栈重排，风险高于收益（2 条用例）。
* `({__proto__: a, __proto__: b} = {})` 应合法（重复 `__proto__` 只约束字面量）。修它需要
  把这条检查也推迟到「确定不是模式」之后，而推迟点覆盖不全反而会把现在正确的报错放过去（1 条用例）。

## v0.17.18 — 2026-12-05

**私有名的词法作用域，与解构的运行时排除表。** `test/language` **22434 → 22537（94.9%）**，
逐用例 **+103 / −0**；`test/built-ins` 仍是 **18351/18351、0 失败**。

### 私有名：`statements/class/elements` 60 → 14

直接 eval 看不见类的私有名，是因为**私有名是词法作用域的**（§15.10.2
`AllPrivateIdentifiersValid`），而 eval 的源文本是另一个编译单元 —— 名字来自**调用点**所在的
类。名字现在随 `EvalSite` 一起走：编译期在调用点快照 `private_scopes`，运行期读回来传给
解析器（早期错误）和编译器（用哪种绑定），读 `#m` 则编译成一次普通的名字查找，最终经既有的
eval 作用域机制落到调用者的槽位。

顺手挖出三个更广的 bug：

* **私有名的前向引用被拒。** `class D { f() { return this.#m() } #m() {} }` 在参考实现里合法 ——
  私有名在整个类体内不分先后都可见。一遍解析做不到，于是把未解析的名字**挂起**，类体结束时
  再判定；内层类体合法地引用外层类的私有名，所以未解析项要向外**冒泡**，直到最外层才报错。
* **`enclosing_function()` 排除了脚本帧。** eval 体按脚本编译，于是 eval 里的箭头读
  `new.target` 被编成了*全局*查找 —— `eval("() => new.target")` 抛 `ReferenceError` 而不是
  返回调用者的值。
* **间接 eval 什么都不继承。** `(0, eval)('super.x')`、`(0, eval)('new.target')`、
  `(0, eval)('arguments')` 都该是 `SyntaxError`（没有调用者可言），而
  `var arguments = 1; class C { x = (0, eval)('arguments;') }` 该取到**全局**的 `1`。
  调用点是否存在就是直接/间接的分界 —— 只有裸 `eval(...)` 会被记录成站点。类字段初始化器与
  static 块没有自己的 `arguments`，这一点也一并随站点传下去，且能穿过嵌套箭头。

### 解构：`dstr` 系列 83 → 65

`let { [k]: a, ...rest } = o` 之前被编译器直接拒绝：rest 的排除表原来是编译期拼出的字面量
原子数组，而计算键的值只有运行时才知道。现在有计算键且存在 rest 时，排除表变成隐藏局部数组，
每个键在遍历模式时写进去（字面键按名字、计算键按表达式产出的值），`CopyDataProperties` 直接
读它。三种形态的输出与参考实现逐字节一致。

余下 65 条里 19 条是同一件事：**模式中途异常时的迭代器关闭**。`[...{}[thrower()]] = iterable`
要求 `returnCount == 1` —— 元素目标求值抛出后仍要关闭迭代器，而现在的 `IteratorClose` 只出现在
正常路径的末尾。这需要给模式本身建立 catch 区并登记成可展开的迭代器目标，是下一轮的工作面。

## v0.17.17 — 2026-12-05

**两个结构性缺口：`import()` 与直接 eval。** `test/language` **22099 → 22434（94.5%）**，
逐用例 **+335 / −0**；`test/built-ins` 仍是 **18351/18351、0 失败**。

### `import()`：300 条失败 → 2 条（余下是 import-text 提案与循环错误传播）

失败的根因不是「`import()` 没实现」，而是七个各自独立的问题：

* **`new import('').p` 该是分析期 SyntaxError。** `ImportCall` 是 *CallExpression*，
  `new` 只能接 *MemberExpression*，所以整条成员链都要查，不只看根。带括号则相反：
  `new (import(''))` 合法（括号是 PrimaryExpression），运行期抛 TypeError。原来的
  `unparen()` 检查两头都错。
* **`import(x,)` 与 `import(x, options)`。** 语法有两种形态且都允许尾逗号；我们只接受一个
  参数。第二参数现在留在 AST 里并被**求值**（侧效应可观察），随后按 §13.3.10.1 第 9–10 步
  校验：非对象 → TypeError；读 `with`；`with` 非对象 → TypeError；枚举其键并逐个读值，
  非字符串 → TypeError。每一条都是**拒绝 promise**而非抛出。
* **`ToString(specifier)` 抛出必须拒绝 promise**（第 6–7 步 `IfAbruptRejectPromise`）。
  同步抛出会让整个脚本死掉，`.catch` 永远跑不到，40 余条 `specifier-tostring-abrupt-rejects`
  因此全红。
* **歧义导出。** `ResolveExport` 原来对 `export *` 取第一个成功项；规范要求同名多次解析
  返回 **ambiguous**。现在按 §16.2.1.6.3 比较 `(模块, 绑定名)`：两条路径到同一绑定不算歧义，
  到不同绑定才算。顺带补齐了规范的两处细节 —— `import * as ns; export { ns }` 与
  `export { x } from` 都解析到**目标模块**的绑定，命名空间则**略过**歧义名而不是无法加载。
* **命名空间对象的形状**：`[[Prototype]]` 是 `null`（于是 `ns instanceof Object` 为 false），
  描述符是**数据**描述符 `{writable: true, enumerable: true, configurable: false}`（绑定内部
  仍以访问器存储），`[[Set]]` 恒为 `false`，`[[DefineOwnProperty]]` 只接受「描述已存在属性」
  的定义。
* **`delete` 非引用返回 `true`**（§13.5.1.2）——之前返回 `false`，导致
  `delete void typeof +-~! 0 && b` 这一半短路成 `false`，`import()` 去找名为 "false" 的模块。
  括号保留引用，所以 `delete (x)` 必须先 unparen 再分类。
* **`export default class Foo {}`**：既绑定 `Foo` 又写入隐藏的 `*default*`。原来记录了一个
  指向重复绑定的出口且类本体从未求值，`imported.default` 是 `undefined`。匿名 default 导出
  另需 `SetFunctionName("default")`。

还有一处**宿主能力**：`qjs --module-name NAME file.js`（不在 `--help` 里，因为帮助文本与参考
逐字节相同）。test262 的 runner 要把测试写成带前缀的副本放到夹具旁边；没有这个选项，
一个 import 自己的模块会加载第二份记录，自引用读到的活绑定是那份从未变过的副本。
`import.meta` 的原型也改成 `null`，`eval` 里的相对 specifier 现在按**最近的真实文件**解析
（伪文件名 `<input>` 不是路径）。

### 直接 eval：161 条 → 21 条

137 条是同一个缺失的早期错误：**`var arguments` 在函数的形参作用域里**（§19.2.1.3 把 var
实例化进调用者的变量环境，而 §10.2.1.3 给带形参表达式的函数一个**独立**的形参环境，
两者只在 `arguments` 上相撞）。箭头函数没有自己的 `arguments` 因此不受限，除非某个形参就叫
`arguments`。十种形态逐条与参考实现比对一致。

顺带修掉三个真 bug：

* **`typeof` 绕过 TDZ。** `GetUndef` 对所有槽位都用不检查的读，于是 `typeof x; let x;` 打印
  `"undefined"`；`typeof` 是**读取**操作，只有「无法解析的名字」才被豁免。
* **`let arguments` 让隐式 arguments 对象漏到全局。** 函数体自己声明了词法 `arguments` 时
  不该再提供隐式的那个；提供了之后，它的序言赋值会越过遮蔽的 `let` 落到**全局对象**上。
  （`var arguments` 则相反：那个 var *就是*绑定，隐式对象在入口被初始化进去。）
* **不可扩展全局对象上的 `var`** 必须抛 TypeError（`CanDeclareGlobalVar` 为假）。

## v0.17.16 — 2026-12-05

**发布面诚实化：crates.io 的六份 README 改成生成，`quickjs-capi` 补上 `quickjs.h`，兼容目标钉到提交。**
没有引擎行为变化；test262 数字不变。这一版改的是**页面上写了什么**，因为 1.0 是一个关于页面的承诺。

### 六份 crate README 的数字不再手抄

`quickjs-pure` 的「目前不支持」一栏列了 14 项 —— `class`、生成器、`async`、解构、展开、
`Date`、`RegExp`、`Symbol`、`Map`/`Set`、`Promise`、`Proxy`、`BigInt`、`TypedArray`、`ArrayBuffer`
—— 逐项实测**全部已经能用**，那一栏落后了十五个 minor。`quickjs-compile` 还写着「classes'
absence aside」并承诺「M5 扩展」，`quickjs-regexp` 还写着「后行断言在编译期拒绝」。

低估和高估一样是错的，而且更难发现：没人会为「少写了功能」提 issue。所以数字不再是人写的散文：
`scripts/gen-capability-report.py` 从**已入库的测量**生成，`scripts/check.sh` 在生成结果与磁盘不符时
失败。四条数据源分别是 `docs/test262-baseline.txt.gz`、`docs/test262-language-baseline.txt.gz`、
`scripts/builtin-surface.txt`、`crates/quickjs-capi/tests/symbols.rs`。

顺带修掉两处同源的漂移：README 里的 `quickjs-x = "0.5"` 依赖片段（一直没跟上 workspace 版本，
现在由生成器从 `Cargo.toml` 写入），以及 223 个符号的计数（现在从判定表里数，`194 / 17 / 12`）。

### 口径：两个 test262 套件分开报，从不相加

`test/language` 有 24115 个文件，**一个都没跑过**，而发布页写着「全量 test262 99.99%」。
实测 `test/built-ins` 是 100%（18351/18351），`test/language` 是 **93.1%（22099/23745）**。
两个数字现在都在页面上，`scripts/verify-claims.py` 逐列对账（28 项），相加会让强的一半替弱的一半
背书 —— 这正是上一版做过的事。

新增 `docs/test262-language-baseline.txt.gz`，并把 `docs/test262-status.md` 的第 2 节改成两列表。

### `quickjs-capi` 终于带上了 `quickjs.h`

之前用 `cargo package --list` 看，包里**没有头文件**，而 `tests/c/embed.c` 的 `#include "quickjs.h"`
是从 `oracle/` 拿的。装了 crate 的 C 宿主拿到一个 `.so` 却没有东西可编译。

现在 `crates/quickjs-capi/include/quickjs.h` 随包发布：参考实现的原文件，保留其 MIT 声明，前置一段
来源说明。`tests/header.rs` 断言 `#ifndef QUICKJS_H` 之后的内容与参考逐字节相同 ——
「同一个头文件」从声明变成测量。新增 `scripts/m15-capi.sh --header`：只用手上的 `include/` 编译并运行
一个 C 宿主，是这个脚本里唯一不需要 oracle 的模式（因此在没有参考构建的机器上也跑，`check.sh` 里就有它）。

### 兼容目标钉到提交

`scripts/setup-oracle.sh` 原来拉 `refs/heads/master`，于是「兼容 QuickJS」等于「兼容那台机器上次跑
setup 当天的 master」。新增 `scripts/oracle-pin.txt`（提交 `3d5e064`、`VERSION 2026-06-04`），
脚本拉该提交并在解包后校验 `VERSION`，不符就失败。顺带修掉解包：提交归档的顶层目录名是
`quickjs-<sha>` 而不是 `quickjs-master`，且 macOS 的 `/tmp` 是符号链接、`find` 不跟随它 ——
顶层名现在从归档本身读出。

### 新增 `docs/compatibility.md`

1.0 的答案写在文件里而不是靠暗示：六个已发布的 crate 是承诺对象，四个（`quickjs-host`/`aot`/`cli`/
`conformance`）不是；Rust API 的 semver 规则与「行为变化不算破坏性变更」（这个 crate 的存在意义就是
跟规范对齐）；C ABI 的 `JSValue` 8 字节 NaN-boxing 为什么**不能**改（`JS_FreeValue` 在调用方展开）；
明确不承诺 `Intl`/`Temporal`/`Atomics`/`SharedArrayBuffer`/`ShadowRealm`、字节码格式、panic-freedom。

**现在还不是 1.0**，理由也写在那里：引擎不是瓶颈，`pub` 面还在动。

## v0.17.15 — 2026-12-05

**批次 T：后行断言的反向匹配、`Canonicalize` 的 case folding 表、`localeCompare` 的 NFC。**
全量 test262 **18346 → 18351（99.99%）**，逐用例 **+5 / −0**。`RegExp` 1854/1854、
`String` 1218/1218 全部 100%，全库只剩 1 条（test262 自身矛盾，见 `docs/test262-status.md` §4.69）。

### 后行断言按 §22.2.2.1 的 direction 反向匹配

`(?<=(b+))c` 该留 `"bbbbbb"` 而不是 `"b"` —— 方向决定贪婪读法，不是候选起点的排序。
`node`/`seq`/`repeat` 现在都带 direction 参数，后行断言体用 `-1` 跑：字符看 `position - 1`、
`seq` 从右往左连接（于是 `(?<=\1(\w+))c` 的反向引用能引用右侧先填好的组）、`repeat` 沿方向
数连续字符。随之删掉 `lookbehind_starts` 整个函数、`in_lookbehind` 这个 `Cell` 以及它的
「先写先赢」和「repeat 不重置内部捕获」两处特例 —— 一个方向参数替掉三处补丁。

### `Canonicalize` 查表，不查 Rust 的 `to_lowercase`

`/\u0390/iu.test("\u1fd3")` 该为真。`to_lowercase` 是 lowercase 映射而不是 case folding：
`İ` 会展开成两个码位，`U+1FD3` 则不动。新增 `scripts/gen-case-folding.py` 从 UCD 的
`CaseFolding.txt` 生成 1533 条简单折叠表（只取 `C`/`S`；`F` 会让 `/ß/iu` 匹配 `"ss"`，`T` 是
土耳其语变体），二分查找、查不到原样返回。

### `localeCompare` 只做规范对它的唯一硬性要求

§22.1.3.10 把排序留给实现，但规定规范等价的字符串必须相等 —— 后者可测。于是两边各做一次
NFC 再按码元比较，复用引擎已有的 `normalize_tables.rs`，不需要区域数据。

### 顺带

`%TypedArray%.prototype.sort` 现在按 §23.2.3.29 在每次 `ToNumber` 之后显式检查
`IsDetachedBuffer`（先前是第二次 `transfer()` 偶然抛错），行为与 V8 一致。

## v0.17.14 — 2026-12-05

**批次 S：Iterator 的 zip 状态机、Promise 的一次性解析函数、`%AsyncFromSyncIteratorPrototype%`。**
全量 test262 **18293 → 18346（99.97%）**，逐用例 **+53 / −0**，剩余 6 条。
Iterator 683/683、Promise 731/731、AsyncFromSyncIteratorPrototype 38/38、
AsyncDisposableStack 103/103、TypedArray 1438/1438、AsyncFunction 全部 100%。

### `Iterator.zip` 是状态机，不是三个标志

每个源三态：open / closed / **exhausted**（已结束，但 `longest` 在这个位置继续产出 padding）。
`strict` 在位置 0 结束时去步进其余源判断长度，在别的位置直接判长度不一致——两条路径都先把
还开着的源逆序关掉；抛错的源自己不关（它的完成已经是 abrupt）；`exhausted` 的源不再参与关闭。
`padding` 是**先收集完所有源之后**才取的，取到 `count` 个就关掉它。

### `%AsyncFromSyncIteratorPrototype%` 之前不存在

`GetIterator(obj, async)` 回退到 `@@iterator` 时要包一层。少了它，`for await` 和 async
生成器的 `yield*` 就少了 `PromiseResolve(%Promise%, value)`（读 `value.constructor` 的那一步，
被毒化的包装对象本应拒绝）和「拒绝时先 `IteratorClose` 同步迭代器」。包装器用 JavaScript
写，因为它需要的状态机正是引擎自己的 async 函数在跑的机器。

### `[[AlreadyResolved]]` 属于解析函数对，不属于 promise

`resolve(thenable)` 之后 promise 仍是 `Pending`，但同一对函数的 `reject` 必须已经无效——
拿 promise 状态当判据会把「已 resolve 的 executor 再抛错」变成反向拒绝。记录由
`NewPromiseResolveThenableJob` 重开：作业发的是新的一对函数。

### 顺带

`DisposeResources` 的 `needsAwait`（栈上有 null 资源也要在末尾补一次 `Await(undefined)`）；
`AsyncDisposableStack` 的种类判断要遍历原型链；`toReversed` 用 `TypedArrayCreateSameType`
不读 `@@species`；`%TypedArray%.prototype.toString` 就是 `Array.prototype.toString` 本身；
`RegExp` 的 Annex B `InvalidBracedQuantifier`、任意精度量词、类内否定转义、`lastIndex`
的无条件读、`$&` 用 `ToString(result[0])`、字面量 flags 在解析期校验。

## v0.17.13 — 2026-12-05

**批次 R：把「转换」和「观察顺序」放回规范的位置。** 全量 test262
**18235 → 18293（99.3% → 99.7%）**，逐用例 **+58 / −0**，剩余 59 条。
Number / JSON / Reflect / Error 一族 / Array / Symbol / Math 全部 100%。

这一批七簇看着不相干，其实是同一个形状的七次重复：**规范里有一个「能跑脚本的转换」，
我们走了一条不跑脚本的捷径** —— `to_js_string` 而不是 `ToString`、读内部槽而不是
`ToPrimitive`、读元素向量而不是 `HasProperty`+`Get`。于是该抛的不抛、`valueOf` 不跑、
顺序不对。

### `toFixed`/`toExponential`/`toPrecision` 在精确十进制上舍入

三个转换共用一条规则：对 double 的**精确十进制展开**按四舍五入（远离零）保留指定位数。
在 `f64` 上算到 16 位以后就是错的 —— `(123.456).toExponential(17)` 是
`1.23456000000000003e+2`，因为那个 double 其实是 `123.456000000000003069…`。Rust 的浮点
格式化对任意精度都是精确展开（内部退化成大整数），所以取 780 位（double 最坏 767 位）就是
精确值加零，再在十进制字符串上舍入。顺带修了三处顺序：`ToIntegerOrInfinity` 在非有限值
检查之前（`NaN.toExponential(Symbol())` 是 `TypeError`）、`toPrecision` 的非有限值在范围
检查之前（`(Infinity).toPrecision(1000)` 是 `"Infinity"`）、`toFixed` 在 `10^21` 以上改用
`ToString`。

### `Math.sumPrecise` 就是定点大整数

每个有限 double 都是 `mantissa × 2^e` 且 `e >= -1074`，所以整个和也能用「`2^-1074` 为单位」
的整数表示：一个 `BigInt` 就精确够了，最后一次舍入（半偶数，次正规按当时的可用位数舍入，
否则会舍两次）。这不是性能选择而是正确性选择 —— 三项展开只带 ~159 位，`1e308` 和 `1e-1`
一碰就得放弃；纯 `f64` 的 Shewchuk 展开虽然精确，却会**中间溢出**：

```js
Math.sumPrecise([1e308, 1e308, 0.1, 0.1, 1e30, 0.1, -1e30, -1e308, -1e308])  // 0.30000000000000004
```

顺带得到 `-0` 的正负规则（空表与 `[-0,-0]` 是 `-0`，`[-0,0]` 是 `0`）。

### `flat`/`flatMap` 惰性、`sort` 写回走继承访问器

`FlattenIntoArray` 是 `HasProperty` 后 `Get`，可展开的元素**先递归**再碰下一个下标，
`length` 也先于 `constructor` 读（`flat/proxy-access-count` 用 proxy 记录十条 get）。结果
不再显式写 `length`：`CreateDataPropertyOrThrow` 自己会撑大真数组，而 `Symbol.species`
自定义构造器的对象不该多出一个 `length`。`sort` 的写回在**继承来的**下标上也走 `[[Set]]`，
于是 `Object.prototype[2]` 的 setter 会跑（`precise-prototype-accessors`）。
`reduceRight` 的下标不再 materialise 成 `Vec`（`length` 近 `2^53` 时那是 72PB 的分配）。

### 错误类：`message` 的 `ToString`、`cause` 的 `HasProperty`、以及次序

`new Error(Symbol())` 必须是 `TypeError`；`InstallErrorCause` 用 `HasProperty`（`in`）判
存在，所以 proxy 的 `has` 陷阱会跑、其 abrupt 会传播，而它**排在 `message` 之后**。
`AggregateError` 的 `ToString(message)` 在 `IteratorToList(errors)` 之前，`SuppressedError`
的 `message` 最先定义且三个属性都不可枚举。

### `Reflect` 的两条

非对象 `target` 在 `isExtensible`/`setPrototypeOf`/`preventExtensions` 上是 `TypeError`；
`[[SetPrototypeOf]]` 的环路返回 **`false`**（§10.1.2.1 step 5.a），由
`Object.setPrototypeOf` 转成 `TypeError`。C API 的 `JS_SetPrototype` 因此要自己把 `false`
转成 `TypeError` —— 它是**抛异常**那种形式，否则调用方只拿到一个没有异常说明的 `-1`。

### JSON：`toJSON` 也查 BigInt，`context.source` 属于「那个被解析的值」

`GetV(1n, "toJSON")` 走 `BigInt.prototype` 且 `this` 是原语；BigInt 包装对象按 step 4.d 拆成
原语后 step 5 报 `TypeError`。`IsArray` 对已撤销 proxy 抛错（replacer 数组、`concat`、
`flat` 三处同源）。`reviver` 的第三个参数只有在键上**仍是解析时那个值**时才带 `source` ——
前置修改过的键没有（`reviver-forward-modifies-object`）。

### `Symbol` 与 runner 的两个

宽松模式下给原语的属性赋值是静默无操作（`sym.a = 1` 不抛）；关系比较末尾的 `ToNumeric`
拒绝符号（`Object(Symbol()) <= ""` 是 `TypeError`）。`globalThis` 不可枚举；
`NewTarget.prototype` 取不到时走 `GetFunctionRealm`（撤销的 proxy 是 `TypeError`）；runner
的 frontmatter 也按 `\r` 分列 —— 全套里唯一用 CR 行终止符的用例因此看不到自己的 `includes`。

## v0.17.12 — 2026-12-05

**模块 BigInt / Number / Math。** 全量 test262 **18212 → 18235（99.3%）**，逐用例 **+23 / −0**；
BigInt 76/76。

### `ToIndex` 与 `ToIntegerOrInfinity` 又一次

`BigInt.asIntN/asUintN` 的 `bits` 走 `ToIndex`（Symbol → `TypeError`、包装对象要跑 `valueOf`）；
`BigInt.prototype.toString` 的 `radix` 走 `ToIntegerOrInfinity`（Symbol/BigInt 是 `TypeError`
而不是 `RangeError`）。

### `Math.pow` 跟着 `**` 走

ES2016 起 `**` 是 IEEE 754-2019 的取幂：`1 ** NaN`、`(-1) ** ±Infinity` 都是 `NaN`，而 C 的
`powf` 答 `1`。`Math.max`/`min` 则要把**每个**参数都 `ToNumber`（NaN 不短路）。

### `Math.round` 不是 `floor(x + 0.5)`

规范是「最接近的整数，正好一半时取大者」。两者在边界上差一个单位：`0.5 - 2^-54` 该进位，而
`(0.5-2^-54) + 0.5` 不可表示、变成 1。负数舍入到零要给 `-0`。`Math.sumPrecise` 走
`GetIterator`，生成器与覆写 `@@iterator` 的数组都算。

## v0.17.11 — 2026-12-05

**模块 Map/Set 与两个 Stack：接口是分开的。** 全量 test262 **18169 → 18212（99.2%）**，
逐用例 **+43 / −0**；Map/Set/WeakMap/WeakSet 与 DisposableStack 全部 100%。

### `new Map(iterable)` 走的是 `set`，不是快照

`Get(map, "set")` 读一次、不可调用是 `TypeError`、每个条目 `Call(set, map, «k, v»)`（子类覆盖
会跑、抛错会传播）、途中 abrupt 要 `IteratorClose`、条目不是对象也是 `TypeError`。

### 两个 Stack 共享一个内部槽，接口却是分开的

`DisposableStack` 与 `AsyncDisposableStack` 共用内部槽，于是「用 A 的方法操作 B」看不出区别。
判据是**被调方法属于哪个接口**——函数对象上一个隐藏槽。顺带：`Symbol.dispose` **就是**
`dispose`；已处置的 stack 上 `defer`/`adopt`/`use`/`move` 是 `ReferenceError`；`move()` 要把旧
stack 标记为已处置；`disposeAsync` 的坏接收者是拒绝的 promise；两个构造器不带 `new` 抛。

## v0.17.10 — 2026-12-05

**模块 Array：`ArraySetLength` 的两次转换。** 全量 test262 **18160 → 18169（99.0%）**，
逐用例 **+9 / −0**；Array 15 → 6 条失败。

§10.4.2.4 步骤 3–5 是 `ToUint32(Desc.[[Value]])`、`ToNumber(Desc.[[Value]])`、再比较——**两次**
`ToNumber`。`valueOf` 第一次跑完可以把 `length` 设成不可写，于是第二次之后的可写性检查失败：
`array.length = length` 成为「被拒绝的写入」（严格模式 `TypeError`、`Reflect.set` 答 `false`）。
只转换一次时这类用例静默成功。顺带修了包装对象：`new Boolean(false)` 曾回退成
`ToNumber("false")` = `NaN`。

另外：`Array.of.call(C, …)` 末尾的 `Set(A, "length", …)` 要能被看到、被拒绝；
`Array.isArray` 对已撤销的代理要 `TypeError`；`flat(depth)` 的 depth 走
`ToIntegerOrInfinity`。

## v0.17.9 — 2026-12-05

**模块 RegExp（二）：`u` 模式没有 Annex B 的自由。** 全量 test262 **18150 → 18160（98.9%）**，
逐用例 **+10 / −0**；RegExp 28 → 18 条失败。

`u`/`v` 文法去掉了 Annex B 的每一条宽松读法，而词法层此前一律按宽松读：`\A` 之类的
IdentityEscape 只允许 `SyntaxCharacter` 与 `/`；`\c` 必须是 `c ControlLetter`；`\1` 在组数不足
时没有 DecimalEscape 这回事；`\0` 只在后面不是数字时是 NUL；断言不可被量词修饰
（`QuantifiableAssertion` 只在 Annex B 里）。

另外 `RegExp(re)`（函数调用、无 flags、`@@match` 为真、`constructor` 是内在 `%RegExp%`）要返回
`re` **自己**而不是副本。

## v0.17.8 — 2026-12-05

**模块 TypedArray + DataView：先转换，再查范围。** 全量 test262 **18101 → 18150（98.9%）**，
逐用例 **+49 / −0**；DataView 509/509、TypedArrayConstructors 658/658，TypedArray 21 → 4。

### `SetViewValue` 的步骤顺序

`setXxx(offset, value)` 的 `ToNumber(value)`/`ToBigInt(value)` 在范围检查**之前**：偏移越界时
中毒的 `valueOf` 仍要被调到，而它把 buffer 分离掉时分离的 `TypeError` 要赢过范围 `RangeError`。

### `ToIndex`，不是 `ToLength`

构造器与 `from` 的 array-like 分支用 `ToIndex`：`{length: Symbol()}` 是 `TypeError`、
`{length: 2**53}` 是 `RangeError`；`ToLength` 把两者都变 0 并造出空视图。顺带修了
`new Uint8Array(Symbol())`、分离 buffer 作参数、以及 offset/length 转换后要复查分离。

### 三个「转换要先跑」的同类

`subarray` 分离后两个 `valueOf` 仍要被调到；`lastIndexOf(s, undefined)` 按
`ToIntegerOrInfinity` 变 0（只有没传才是从末尾）；`includes` 对无效索引读作 `undefined`。

### 其余

`sort` 的默认比较是 `SortCompare`（`NaN` 最后、`-0` 在 `+0` 前、比较器返回值走 `ToNumber`）；
`reduce(fn, undefined)` 的初始值是「传了」；`join` 的 separator 走 `ToString`。

## v0.17.7 — 2026-12-05

**模块 Promise：共享的还是每个一个。** 全量 test262 **18081 → 18101（98.6%）**，
逐用例 **+20 / −0**；Promise 目录 23 → 3 条失败。

### 组合器里「共享」与「每元素」的分界

`all` 传每元素的 `onFulfilled` + **共享** `reject`；`any` 是镜像；`allSettled` 两侧都每元素；
`race` 两侧都共享。测试拿函数身份直接比，所以「两侧都造新函数」是错的。

### `then` 的 getter 抛错要拒绝，不是抛给调用方

`NewPromiseResolveThenableJob` 第 3 步 abrupt 时 `RejectPromise`（`*-poisoned-then` 五条）。
对称的：自解析是「拒绝」而不是抛出——`Promise Resolve Functions` 做 `RejectPromise` 并返回
`undefined`；而 `Promise.resolve(C, x)` 里的 `Call(resolve, …)` 仍要 `?`（用户 resolve 抛错
要传播）。

### 其余

`Promise.withResolvers` 用 `this` 作构造器；`Promise(...)` 不带 `new` 抛；`Promise.try` 的兑现
路径走 `PromiseResolve(C, result)`，于是 `Promise.try(() => p) === p`。

## v0.17.6 — 2026-12-05

**模块 String：`ToNumber` 而不是 `to_number`。** 全量 test262 **18042 → 18081（98.5%）**，
逐用例 **+39 / −0**；String 目录 33 → 1 条失败。

### 「总函数」冒充 `ToNumber`

参数转换用了不跑用户代码的 `Value::to_number`，于是「抛错的 `valueOf` 该让调用失败」与
「`Symbol` 该是 `TypeError`」全丢：`substring(0, new Boolean(2))` 得空串、
`slice`/`lastIndexOf` 吞掉 `valueOf` 的异常、`fromCharCode(Infinity)` 饱和成 65535
（`ToUint16` 该给 0）、`fromCodePoint(Symbol())` 报 `RangeError`。同一规则的第四种表现：
`Symbol.prototype[@@toPrimitive]` 返回描述字符串而非 Symbol，导致
`String(Object(Symbol()))` 该抛却成功。

### 其余

`startsWith`/`endsWith`/`includes` 开头要 `IsRegExp`（会读 `@@match`）；`repeat` 的 count 走
`ToIntegerOrInfinity`；`String.raw` 的 length 走 `ToLength` 且按码元拼装；模板的 `raw` 要
规范化行终止符（CRLF/CR → LF）；`[]` 在非 `u` 模式下是空字符类；`\k` 只有在模式声明过命名组
时才是命名引用；`String(Symbol())` 给描述字符串而 `new String(Symbol())` 抛。

## v0.17.5 — 2026-12-05

**模块 Iterator：`IteratorClose` 的三件事。** 全量 test262 **18023 → 18042（98.3%）**，
逐用例 **+19 / −0**；Iterator 目录 41 → 22 条失败。

### 关闭要抛，但不许吞掉原来那个错

`close()` 对「`return` 不可调用」「`return` 结果不是对象」「`return` 自己抛」一律当成功，
前两类规范要求 `TypeError`。多迭代器关闭（`zip` 的 `return()`）还要求**继续关完**并让
**第一个**异常赢。

### `zip`/`zipKeyed` 的 `return()` 什么都不关

它们的源在 `_list` 里，而 `close_helper` 只看 `_source`/`_inner`，于是 `it.return()` 一个都
不关。补上「逆序关全部」。

### `reduce`/`join` 少了 `IfAbruptCloseIterator`

回调与元素 `ToString` 抛错时源要关；`join` 的分隔符转换要在 `GetIteratorDirect` **之前**，
所以那时只能关 `return`、不能再读 `next`。

### 其余

`Iterator.concat(...)` 当场读每个参数的 `@@iterator`（抛错 getter 与不可调用方法都在这里炸）
但不调用它；`Iterator.prototype[@@toStringTag]` 是访问器；`flatMap` 回调返回字符串原始值是
`TypeError`；`reduce` 无初始值时索引从 1 开始。

## v0.17.4 — 2026-12-05

**模块 Function：`toString` 的源码区间。** 全量 test262 **17971 → 18023（98.2%）**，
逐用例 **+52 / −0**，Function 目录 494/496。

### 严格函数的 `caller`/`arguments`

判据是函数体自己的模式，不是「是不是构造器」：`function f(){"use strict";}` 在 sloppy 顶层
也是严格的，读 `f.caller` 要落到 `Function.prototype` 的 `%ThrowTypeError%` 并抛错。为此
`JsObject::function_is_strict` 从编译好的代码里读。

### `"use strict"` 追溯式地让参数表严格

参数表在读到函数体之前就解析完了，那时还没有 `"use strict"`。拿到 `strict_seen` 后要重查
参数名：`function(eval){"use strict"}` 与 `Function("eval", …)` 都是 SyntaxError。

### `Function.prototype.toString` 的源码区间

* 方法的文本**不含 `static`**（规范的方法文法含 `async`/`*`/`get`/`set`，唯独不含 static）；
* **类是构造函数对象本身**，`A.toString()` 报整个类定义——新增 `Function::source_span`
  承载「报告用区间」，行表仍用方法自己的 `span`；
* **动态函数报拼出来的文本**：`prefix + " anonymous(" + params + "\n) {\n" + body + "\n}"`。
  两个换行不是装饰——参数或体以 `//` 结尾时不换行会把 `)`/`}` 注释掉。

### 其余

`Function(p, body)` 参数先 `ToString` 且会跑用户代码；`Function().name` 的 `configurable`
是 `true`；`GetIteratorDirect` 的 `next` 不可调用立刻 `TypeError`；派生构造函数返回非
`undefined` 的原始值是 `TypeError`（`return;` 合法）。

## v0.17.3 — 2026-12-05

**模块 Object：`ToObject` 到处都在。** 全量 test262 **17910 → 17971（97.9%）**，
逐用例 **+61 / −0**，Object 目录 3351 → 3409（100%）。

### 静态方法忘了 `ToObject`

`Object.keys`/`getOwnPropertyNames`/`getOwnPropertyDescriptor`/`getOwnPropertySymbols`/
`values`/`entries`/`getPrototypeOf` 都对原始值走了手写快捷分支：`Object.keys(null)` 不抛错、
`Object.getPrototypeOf(0)` 答 `Object.prototype`（应 `Number.prototype`）、
`Object.getOwnPropertyDescriptor("foo", 0)` 直接拒绝。统一走 `object_from` 后七个一起通。

### `EnumerableOwnProperties` 的键列表是快照，可枚举性逐个问

旧代码先筛出可枚举键再取值，于是代理陷阱顺序不是交错的 `ownKeys, gOPD:a, get:a, …`，而让
**后面**的键变不可枚举的 getter 也失效。

### `defineProperty`

* `{get: undefined, set: undefined}` 是**访问器**：「有 [[Get]]」是存在性判断；
* `arguments` 的映射索引：写回参数的值（步骤 4.a）**在**断开映射（4.d）**之前**；
* 稀疏索引的 define 也要 `length = index + 1`，与属性形状无关；
* `ArraySetLength` 拒绝截断时**仍**应用 `[[Writable]]: false`。

### 其余

数组的 `length` 在 `[[OwnPropertyKeys]]` 里排在所有后加字符串键之前（`["length", "a"]`）；
`for…in` 跳过洞（洞表示该索引有记录描述符）；`Object.assign` 复制符号键；`Object.freeze` 对
可调整大小 buffer 上的视图一律 `TypeError`（长度零也一样）；`getOwnPropertyDescriptors` 结果
是普通对象；`GetIteratorDirect` 的 `next` 不可调用要立刻 `TypeError`；
`new (class O extends Object {})({a:1})` 忽略参数。

## v0.17.2 — 2026-12-05

**按模块推进 RegExp，挖出两个与正则无关的通用 bug。**

全量 test262 **17872 → 17910（97.6%）**，逐用例 **+38 / −0**。

### 括号里的模板字面量让解析失败

`arrow_follows_paren`（判断 `( … )` 是不是箭头参数表的纯 token 走查）不认识模板字面量：
`` `${…}` `` 的 head chunk 是一个 token，紧随其后的 `}` 被当成闭括号把层级减一，走查还会把
模板剩余文本当代码词法分析。于是**任何**含 `${…}` 的模板只要出现在括号里就报
`unexpected end of string`（`(function(){ let s = \`${1}\`; })()`）。`harness/deepEqual.js`
整份文件因此无法解析，连带 `match-indices` 一批用例。

### `f(x = 1)` 在函数里报 `undefined is not a function`

`discard_value`（「语句的值丢掉」）被 `assign` 无条件消费，但它只适用于「语句本身就是那个
赋值」。语句是 `f(x = 1)` 时标志是给调用的，嵌套赋值却吃掉了它——赋值不留值，`call` 少一个
实参、把被调用者当参数吃掉。改成在 `expr()` 入口取走、存进 `Compiler::discard_root`。

### 命名组

* `\k<name>` 此前完全没实现（`\k` 成了字面量 `k`）。它可前向引用，所以名字要在解析前扫一遍。
* 组名里的 `\u` 转义现在**先解码再校验** `ID_Start`/`ID_Continue`；此前转义一律放行，
  `(?<\u{1f98a}>)`（狐狸 emoji）被当成合法名字。
* `exec` 结果的 `groups`/`indices.groups` 改用 `CreateDataProperty`（`Set` 会调到
  `Array.prototype.groups` 上的 setter）。
* `$<name>` 的取值按**模板**里的名字走 `Get`，所以能读到继承的属性、能作用于原始值
  （`groups: "123"`），`groups: null` 则是立刻 `TypeError`。

### 后行断言按反向匹配对齐

起点方向（贪婪无上界的体从最远试起，其余从最近）、起点选择的原子性、体内捕获「先写先得」且
不重置内层捕获——三者合起来复现规范的反向匹配，新增 `Matcher::in_lookbehind`。

## v0.17.1 — 2026-12-05

**数组方法的「不物化」：`length` 是索引空间，不是缓冲区。**

全量 test262 **17844 → 17872（97.4%）**，逐用例 **+28 / −0**。

`LengthOfArrayLike` 把 `length` 钳到 `2^53 - 1`，而从这一头到那一头什么都没有——合法的
数组型对象可以是「长度九千万亿、只放了三个元素」。旧实现把 `length` 当成要分配的元素个数
（`receiver_copy`/`padded_elements`），这些用例统一死在 `RangeError: array-like length is
too large to copy`。规范里没有「先物化」这一步：`slice` 只碰 `start..end`，`splice` 的移位
循环只跑 `|actualDeleteCount − itemCount|` 次，`reverse` 从两端各走一步。

| 位置 | 错在哪 | 用例 |
|---|---|---|
| `slice` | 校验了**接收者**的 `length`，而 §23.1.3.28 只造 `end − start` 长的数组 | `length-exceeding-integer-limit` |
| `reverse` | `middle = ⌊len/2⌋`；长度为 1 时循环一次都不该跑 | `array-has-one-entry` |
| `splice` | 尾部删除区间少了 `+itemCount` | `S15.4.4.12_A1.1_T2` |
| `splice` | `length` 用 `as i32` 写回，`2^53−1` 变成 `-1` | `clamps-length-to-integer-limit` |

### `HasProperty` 曾有第二份实现

`Interp::has_property_key` 是 `has_own_or_inherited` 的手抄副本，用 `[[GetOwnProperty]]`
走链——对代理来说那跑的是 `getOwnPropertyDescriptor` 陷阱而不是 `has` 陷阱。删掉副本后
数组方法看到的代理行为与 `in` 一致。

### 元素快路径必须问一句「原型上有没有下标」

`Set` 在洞上的第一步是查原型链，所以 `Array.prototype[0]` 的 setter 必须被调用。新增
`prototype_chain_has_indexed_property`，`push`/`reverse` 每次调用扫一遍。

### `Array.prototype.toString` 不是 `join`

不可调用的 `join` 要退回**内在的** `%Object.prototype.toString%`（不是那个属性，有测试
先 `delete` 它）。

### 其余

`join` 的 `len` 在 `ToString(separator)` 之前读；`@@iterator` 的描述符不可枚举；`reduce`
的「有初始值」是 `argCount > 1`；`toSpliced` 无参数时不删、两级上界（`2^53−1` 是
`TypeError`，`2^32−1` 是 `RangeError`）、拷贝用 `Get`；`create_data_property_or_throw`
对代理不预查 `gOPD`。

## v0.17.0 — 2026-12-05

**「活」的集合与迭代器，以及「槽」不是「属性」。**

全量 test262 **17761 → 17844（97.2%）**，逐用例 **+83 / −0**。

### 属性不是内部槽

`Map`/`Set`/数组迭代器把状态放在 `_source`/`_index`/`_kind` 三个普通属性上。规范要求
不可见：`iterator.next.call({})` 与 `Object.create(iterator).next()` 都必须是 `TypeError`。
普通属性前者读不到、后者却能读到，两个方向都不对。改用 `internal_get`（只查自有槽）。

### 迭代器和 `forEach` 必须是「活」的

`%MapIteratorPrototype%.next` 每一步都重读 `[[MapData]]`，所以 `set.add(3)` 在 `next()`
之后可见。我们快照成数组再遍历，加进去的元素永远看不到。

要「活」就绕不开删除语义：**删除是把槽置空，不是把后面往前挪**。`retain` 会压紧列表，
正在跑的下标就会跳过一个元素。`Collection` 的 `entries` 因此变成
`Vec<Option<(Value, Value)>>`，`delete` 置 `None`，`set`/`add` 追加而非重建。

### 计数参数的四个边界

`take`/`drop` 跑 `ToNumber`，`chunks`/`windows`/`includes` 不跑；上界分别是
`2^53 - 1` 和 `ToUint32` 的 `2^32 - 1`。漏掉的是后两条。校验失败时的 `IteratorClose`
如果自己抛错，**原错误要赢**。`windows` 的 `undersized` 之前完全没实现，现在认
`"only-full"`/`"allow-partial"`。`take` 的关闭时机也错了一格：`take(1)` 的第一 `next`
就调了 `return`，规范是在**下一次** `next` 才关。

### `Promise.prototype.finally` 走 `Invoke(then)`，不是内部捷径

用 `PerformPromiseThen` 代替 `Invoke(promise, "then", «valueThunk»)`，于是回调返回一个
换过 `then` 的 thenable 时那个 `then` 从未被调用。同时：只挂兑现处理器（返回会拒绝的
promise 必须让整条 `finally` 拒绝）、`onFinally` 不可调用时直接传它本身、
给 thenable 的 resolve/reject 的 `length` 是 1 而非 0。

### `ArrayBuffer.prototype.slice` 的 species

原来直接造内在 buffer，`SpeciesConstructor` 的六条用例「通过得毫无意义」。现在按
§25.1.5.3 走 `SpeciesConstructor` + `Construct`，并补三个 `TypeError`（不是
`ArrayBuffer`、同一个 buffer、太短）。默认构造器必须是**内在** `%ArrayBuffer%`。
顺带：`ArrayBuffer()` 不带 `new` 是 `TypeError`。

### 五个小的

* `isPrototypeOf` 走静态原型槽，代理的 `getPrototypeOf` 陷阱看不到；且步骤 1 在
  `ToObject(this)` 之前，`isPrototypeOf.call(null, 10)` 是 `false`。
* `__defineGetter__`/`__defineSetter__` 的 `[[Enumerable]]` 恒为 `true`，拒绝要抛
  `TypeError`——后者暴露了「传整份 `Property` 会跳过 `ValidateAndApplyPropertyDescriptor`」。
* `__lookupGetter__`/`__lookupSetter__` 碰到自有数据属性就答 `undefined` 并停下。
* `hasOwnProperty` 是 `ToPropertyKey` 在 `ToObject` 之前。
* `Boolean.prototype` 没有 `toLocaleString`（我们有，且绕过了被覆盖的 `toString`）。

## v0.16.9 — 2026-12-05

**「内部槽」和「脚本可见的操作」是两回事。**

全量 test262 **17591 → 17761（96.8%）**，逐用例 **+170 / −0**。

### 同一个错误形状在八处重复

规范说要调用一个**能跑脚本的操作**，我们直接读了**内部槽**：

```
LengthOfArrayLike(x)          →  x.array_length().unwrap_or(0)
IsArray(x)                    →  x 恰好是 ObjectKind::Array
ToObject(this)                →  this 已经是对象才继续
[[GetPrototypeOf]]()          →  x.proto()
ToNumber(wrapper)             →  wrapper 的 _value 槽
[[Delete]] / CreateDataProperty  →  返回 false 就当没发生
```

读内部槽更快，而且在**普通对象上答案一模一样** —— 差别只在**代理**（内部槽是空的）、
**用户 getter**（不跑）和**包装对象**（`valueOf` 被换掉了）。受影响的：
`JSON.parse` 的 reviver 数组长度、`JSON.stringify` 的 replacer 数组 / 数组值 / `space`
包装对象、`set`/`get __proto__`、`Object.prototype.valueOf`、`isNaN`/`isFinite`、
`parseInt`/`parseFloat`。

### `Object.prototype.toString`：两个半句的顺序就是全部

规范**先算 `builtinTag`（步骤 4–14）再读 `Get(O, @@toStringTag)`（步骤 15）**，
且 tag 只有是字符串时才生效。于是 `Boolean.prototype[@@toStringTag]="test262"`
让 `toString.call(true)` 答 `[object test262]`；非字符串 tag 退回 `builtinTag` 且查找
停在第一个命中的属性处；`IsArray` 跑在还活着的代理上
（`proxy-revoked-during-get-call` 在 get 陷阱里撤销代理，仍要求 `[object Array]`）。
`builtinTag` 只认规范列的槽，`Map`/`Set`/`Promise`/生成器是从 `@@toStringTag` 来的。

### 迭代器原型：三个下位原型是三个对象

Map/Set/String 的迭代器复用了数组迭代器的机器，而那个函数把 tag 写死成
`"Array Iterator"` —— 每个迭代器共享同一个原型，`new Map().keys()` 报
`[object Array Iterator]`。顺带修了 `[...str]` 按码点而非码元切分。

### `Wtf8` 一路到底

`encodeURIComponent("\ud800")` 是 `URIError`，`decodeURIComponent("\ud800")` 原样返回 ——
两条都要求未配对的代理项活到需要拒绝/保留它的那一刻，中途过一遍 Rust `String` 会把它
折成 U+FFFD。`decodeURI` 还要原样保留转义的大小写（`"%3b"` 不变 `"%3B"`）。

### 三个小的

* `Date.prototype[@@toPrimitive]` 是**符号键**的，而 `define_method` 拿字符串键 ——
  整个 18 例目录卡在 `typeof d[Symbol.toPrimitive] === "undefined"`。
* `new.target` **会漏**：`construct` 把值停在 `pending_new_target` 等 `push_frame` 取走，
  但原生函数没有栈帧，值就留在那儿 —— 原生构造函数里再调普通原生函数，后者看到的是
  外层 `new` 的 target。加 `active_new_target`。
* `%TypedArray%.prototype[@@toStringTag]` 是取值器、`name` 是
  `get [Symbol.toStringTag]`、对非对象答 `undefined` 而不抛错。

## v0.16.8 — 2026-12-05

**生成器的原型链少一层，`%AsyncIteratorPrototype%` 根本不存在。**

`GeneratorPrototype` 14→0、`GeneratorFunction` 5→0、`AsyncGeneratorPrototype` 23→0、
`AsyncGeneratorFunction` 6→0、`AsyncIteratorPrototype` 13→0。全量 test262
**17530 → 17591（95.8%）**，逐用例 **+61 / −0**。

### 正确的链是四层

test262 取 `%AsyncIteratorPrototype%` 的标准写法是
`Object.getPrototypeOf(Object.getPrototypeOf(generator.prototype))` —— 两个
`getPrototypeOf` 就说明**每个生成器函数有自己的 `prototype` 对象**，实例的 `[[Prototype]]`
是它（`OrdinaryCreateFromConstructor`），`%GeneratorPrototype%` 是它的原型。我们缺的正是
这一层，异步那侧还缺整个 `%AsyncIteratorPrototype%`（`@@asyncIterator` 被塞进了
`%AsyncGeneratorPrototype%`）。反方向也错了一次：`%AsyncGeneratorFunction.prototype%` 的
`[[Prototype]]` 是 `%Function.prototype%`，我们插了一层 `%AsyncFunction.prototype%` ——
一个 `async function*` **不是** async function。

### 三个「我以为」和一个「spec 说没有」

* `%GeneratorFunction.prototype%.prototype` 是 `%GeneratorPrototype%`，不是「每个函数一个的
  那个对象」；
* per-function `prototype` **没有** `constructor` —— §27.3.3.1 是 `OrdinaryObjectCreate` +
  `DefinePropertyOrThrow`，**没有** `MakeConstructor`；
* `%GeneratorPrototype%.constructor` 是 `%GeneratorFunction.prototype%` 而不是
  `%GeneratorFunction%`；
* `%GeneratorPrototype%` 没有自有 `@@iterator`，它从 `%IteratorPrototype%` 继承。

`with_attributes`（把 `configurable` 绑在 `writable` 上）这一批又错了两次：
`…Function.prototype.constructor` 和动态构造函数的 `name`。

### 异步生成器的方法 `reject` 而不是 `throw`

`this` 校验失败时规范走 `IfAbruptRejectPromise`。顺带发现同步与异步生成器共用
`ObjectKind::Generator` 而判别不出彼此 —— `%AsyncGeneratorPrototype%.next.call(syncGen)`
会去跑同步生成器的函数体。加 `is_async` 字段。

### 拆开的状态机把请求队列弄丢了

`resume_generator_detailed` 在函数体执行期间把整个 `GeneratorState` 换成一个占位符，
于是体里再调 `next()` 既不排队（`async_busy` 是 `false`）、排了也会在函数体返回时被整块
覆盖 —— promise 永不 settle。修法：占位符带上 `async_busy`，返回后把占位符上的 `requests`
折回真实状态。

### `PromiseResolve(%Promise%, v)` 会读 `constructor`

`AsyncGeneratorAwaitReturn` 用的是 `PromiseResolve`，它在 `IsPromise(v)` 时先
`Get(v, "constructor")`。三条 `return-*-broken-promise` 用例把 `constructor` 换成抛异常的
getter 来验证这一点；其中 `return-suspendedYield-broken-promise-try-catch` 还要求那个错误
**抛进函数体**（被 `try { yield } catch` 接住），因为求值发生在恢复函数体之前。

### `yield`/`await` 不许出现在形参表里

`new GeneratorFunction("x = yield", "")` 与 `(function*(x = yield){})` 都必须 SyntaxError
（§15.5.1 / §15.8.1）。解析形参时 `in_generator`/`in_async` 已置位，所以表达式**解析成功**，
早期错误一次都没报。加 `in_formal_parameters` 标志，在 `parse_formal_parameters` 里保存/恢复。

## v0.16.7 — 2026-12-05

**代理的「穿透」：`target.[[X]]` 是内部方法，不是属性表。**

`Proxy` 目录 **230/274 → 274/274**，全量 test262 **17472 → 17530（95.5%）**，逐用例
**+58 / −0**。

没有 trap 时，规范说的是 `target.[[X]](…)`，实现做成了"读 target 的属性表"。代理自己的
属性表是**空的**（属性在 target 上），所以对 proxy target 永远答 `undefined`，基于它的
不变量检查也全部空转。同一条规则在九个内部方法里各错一次：`[[GetOwnProperty]]`、
`[[GetPrototypeOf]]`（proxy 的 `proto()` 恒为 `None`，链在这里断掉）、`[[SetPrototypeOf]]`、
`[[IsExtensible]]`、`[[PreventExtensions]]`，以及 `[[DefineOwnProperty]]` / `[[Delete]]` /
`[[HasProperty]]` / `[[OwnPropertyKeys]]` 的不变量。

同一类错误在 schema 之外还露了三次头：

* `Object.prototype.propertyIsEnumerable` 读表 → 经代理的每个属性都答 `false`，而
  `verifyProperty` 用它交叉验证 `enumerable`；
* `get_property_key_for` 的原型链回退用静态 `lookup_key`，顺着 `proto()` 走并在代理处停下，
  于是 `Object.create(proxy)` 之后**每一次读**都是 `undefined`；
* `a[i] = v` 的内联快路径在 `i` 是**洞**时直接写向量 —— 洞不是自有属性，`[[Set]]` 必须交给
  原型链，`new Array(1)` 配代理原型时 `set` trap 一次都不跑。

### `[[DefineOwnProperty]]` 的五个不变量与「是否指名」

§10.5.4 的每条都以「Desc **has** [[Writable]]」开头，而 `{writable: false}` 与省略 `writable`
是同一个 `Property`。`DescriptorFields` 因此补了 `get`/`set`（用来认出**访问器**描述符），
代理也改为拿**原样的部分描述符**、由它最终落到的对象做合并 —— 原来在代理自己的空表上合并，
省略的属性一律落成 `false`，`Object.defineProperty(new Proxy({a:1},{}), "a", {value:2})`
把 `a` 锁死了。

### 两个"本来就该对"的错

* `RegExp` 的 `lastIndex` 由 `with_attributes(v, true, false)` 建，那个 helper 把
  `configurable` 绑在 `writable` 上 → 可配置、可删除；§22.2.5 要求不可配置。
* `Reflect.setPrototypeOf(Object.preventExtensions({}), null)` 答 `true` 并真的改了原型；
  数组的 `length` 同理（`Reflect.deleteProperty([1], "length")` 答 `true`）。

### 一条由上一批的正确答案照出来的回归

`indexOf`/`lastIndexOf` 原来只做 `[[Get]]`，靠"代理从不派发"碰巧没跑 trap。§23.1.3.15
步骤 8.e 是先 `HasProperty` 再 `[[Get]]`，两条用例计的就是这个。

## v0.16.6 — 2026-12-05

**`Array` 的三个「顺序」错误：`splice` 的三阶段、`reverse` 的 `Get`、`toReversed` 的降序读。**

`Array/prototype` 剩余失败里最大的三条都不是算错值。

### `splice` 的三个阶段必须按序

§23.1.3.29 是 `Set` 元素 → `Delete` 尾部多余索引 → `Set length`。我们写成了"先设 length
再写元素"，于是缩短的 `splice` 留下旧尾巴：

```js
var obj = {0:0,1:1,2:2,3:3}; obj.length = 4;
obj.splice(0, 3, 4, 5);   // length 变 3，但 obj[3] 还是 3
```

先设 length 之后第 2 步无从观察——`length` 已经把它隐藏了。

### `reverse`/`splice` 读元素必须走 `Get`

`padded_elements` 读密集向量，不查原型链。而这三个方法在规范里是通用的，每步都是
`HasProperty` + `Get`：

```js
Array.prototype[1] = 1;
var x = [0]; x.length = 2; x.reverse();   // x[0] 必须是 1
```

### `toReversed` 降序读、升序写，`ArrayCreate` 在最前

§23.1.3.34 里 `k` 从 `len-1` 降到 0，写到 `len-k-1`。所以 `a[2]` 的 getter 先跑、`result[0]`
先写。升序读再反转向量，值对了顺序错了，还把接收者快照了。

`ArrayCreate(len)` 在**读任何索引之前**，所以超长 `length` 是 `RangeError` 且那些会抛异常
的 getter 一次都不跑。

### 实测

test262 **17399 → 17406/18357（94.8%）**，逐用例 **+7 / −0**。
`splice` 65/79 → **69/79**，`reverse` 13/18 → **15/18**，`toReversed` 15/17 → **17/17**。

## v0.16.5 — 2026-12-05

**`v` 模式从"当 `u` 用"到真有早期错误；`RegExp.prototype` 的十个访问器全都不认识自己。**

`RegExp/prototype/unicodeSets` 有 29 条失败，其中 26 条是 `breaking-change-from-u-to-v-NN.js`
——每个文件一行 `/[(]/v`、`/[&&]/v`……全部 `$DONOTEVALUATE()` + 期望 parse 期 `SyntaxError`。

### `v` 类语法的两条规则

此前 `v` 只是「`unicode = true` 的别名」，字符类走 `u` 的语法。`v` 的类内有两组形状：

| 规则 | 内容 | 用例 |
|---|---|---|
| `ClassSetSyntaxCharacter` | `( ) { } / \|` **必须转义** | 01–08 |
| `ClassSetReservedDoublePunctuator` | 保留标点的**双写**是未来运算符占位 | 09–28 |

第二个集合容易想错：`[^^]` 是合法的，但原因是「取反 + 一个 `^`」——真正的探针是 `[a^^]`，
它必须报错。用 oracle 穷举确认集合是 `! % * + , . : ; < = > ? @ \` ~ # $ ^`，
**不含** `&`（`&&` 已是运算符）、`-`（`--` 同理）、`_`（不是标点）。`[&]` 合法而 `[&&]` 非法。

### `RegExp.prototype` 不是 `RegExp`

`this-val-regexp-prototype` 要求 `get unicodeSets.call(RegExp.prototype)` 答 `undefined`。
查下去发现**十个**访问器全错。§22.2.6 每条都有前置步骤：`RegExp.prototype` 没有
`[[OriginalSource]]`/`[[OriginalFlags]]`，所以答"无模式"值而非抛异常：

- flag getter → `undefined`
- `source` → `"(?:)"`
- `flags` → `""`（逐项读那些 getter，自动修好）

顺带：getter 的 `name` 少了 `get ` 前缀。

### `source` 要转义，`u` 模式要合并代理对

`EscapeRegExpPattern`（§22.2.6.13）只转义三个字符：`/`→`\/`、换行→`\n`、回车→`\r`，
其余原样输出（非 ASCII 也是）。我们直接回显原串，于是 `new RegExp('/').source` 是 `"/"`，
`eval('/' + source + '/')` 就解析坏了。

`/\ud834\udf06/u` 的两个 `\uXXXX` 是**一个码点** U+1D306，解析时合并（源文本保留两个转义）。

### `exec` 的 `lastIndex` 是 `ToLength`

`lastIndex = undefined` 此前返回 `null`。`ToLength` **钳位**而不拒绝：`NaN`→0、负数→0、
小数截断，只有 `+Infinity` 是"越界"。

### 实测

test262 **17343 → 17399/18357（94.5% → 94.8%）**，逐用例 **+56 / −0**。
`RegExp/prototype` 64 → **16**；`unicodeSets` 8/37 → **35/37**；`exec` 69/77 → **75/77**。

## v0.16.4 — 2026-12-05

**`Set` 的七个 set-like 方法：两条路都是可观察的；`Iterator` helper：两条关闭规则方向相反。**

继续按失败签名聚类。`Set/prototype` 有 31 条失败，签名看着毫不相干（"should not call
`keys`"、结果顺序、`has` 不该被调用），其实是同一个结构的两个侧面。`Iterator/prototype`
的 28 条同理。

### `Set`：`size` 比较决定**可观察**的分支

| 方法 | `this.size ≤ other.size` | `this.size > other.size` |
|---|---|---|
| `intersection` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，留下接收者持有的 |
| `difference` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，从副本里**删**命中的 |
| `isDisjointFrom` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，查接收者 |

两条路不只是快慢：一条**从不调用** `other.keys()`，另一条**从不调用** `other.has`。
原实现一律走 `has` 循环，于是 `set-like-array`（让 `keys` 抛）和
`difference/set-like-class-mutation`（让 `has` 抛）双双失败。

### `Set`：接收者必须**实时**重读

`GetSetRecord(other)` 读 `size`/`has`/`keys`，而这些可以是 getter、可以改 `this`。
顺序是先读 record 再重读 `this`，之后每步再查一次。三种写法都能被观察到：
先读 `this` → `union` 从过期快照作答；快照后循环 → `symmetricDifference` 丢掉
`next` 里才出现的键；只查一次 → `isDisjointFrom` 会把 `has` 刚删掉的键再问一遍，
`isSubsetOf` 则会漏掉"`has` 删了它所以不该再问"。

### `Set`：`symmetricDifference` 的形状和直觉相反

不是"两个差集的并集"，而是「用接收者条目做初始结果，然后对 `other.keys()` 的每一项：
接收者此刻持有就删掉，否则追加」。`add-not-called`/`delete-not-called` 还要求不能用
`Set.prototype.add`/`delete` 实现。

顺带：`Set.add(-0)` 存的是 `-0`（构造器走 `normalize_key` 归一成 `+0`，`add` 忘了调）；
`GetSetRecord` 不校验 `size` 是 `NaN`/负数。

### `Iterator` helper：两条关闭规则方向相反

helper 的实体是 generator，所以：

* **回调抛错** → `IteratorClose` 跑，源的 `return` 调用一次（`mapper-throws`）；
* **源的 `next` 抛错** → 异常穿过 generator 完成流程，helper 就此完成，之后 `return()`
  是完成态 generator 的 no-op，**不再转发**（`completed-after-abrupt-completion`）。

一个 `DONE` 标志表达不了两件事：第一版都当"已完成"→ `mapper-throws` 系列 6 条回归；
第二版都转发 → `completed-after-abrupt-completion` 系列失败。最终由 `step_source`
（源抛错时置 `DONE`）与 `helper_next`（回调抛错时调 `close_helper`）分工，两者互斥。

### `Iterator`：计数参数不是 `ToIntegerOrInfinity`

规范是 `ToNumber` → 截断 → `>= 0` 且 `≤ 2^53-1`。差别在三个值：

| 输入 | `ToIntegerOrInfinity` | 规范要求 |
|---|---|---|
| `NaN` | `0`（接受） | **`RangeError`** |
| `undefined` | `NaN`→`0`（接受） | **`RangeError`** |
| `Infinity` | `+∞` | **接受**（无上限） |

所以 `is_nan()` 要单独判，上界只对**有限**值生效。

另加 `RUNNING` 标志：helper 是 generator，源 `next` 里再调 helper 自己的 `next` 是
`TypeError`（`throws-typeerror-when-generator-is-running`，每个 helper 一份）。

### 实测

test262 **17284 → 17343/18357（94.2% → 94.5%）**，逐用例 **+59 / −0**。
`Set/prototype` 七个方法 186 条全部 100%；`drop` 36/36、`chunks` 38/40、
`take` 33/35、`windows` 37/42。

## v0.16.3 — 2026-12-05

**`Object.freeze` 手写的三处都不是规范的动作，`%ThrowTypeError%` 只有一个入口而引擎里没有。**

上一版修完 typed array，继续按失败签名聚类，第一条是
`TypeError: cannot read property 'get' of undefined` × 13，全部来自 `test/built-ins/ThrowTypeError/`。
这一版就从那一行代码展开。

### 一个「读不到」背后是两个缺失的内建

那 13 条用例都用同一行找到被测对象：

```js
var ThrowTypeError = Object.getOwnPropertyDescriptor(function() {
  "use strict";
  return arguments;
}(), "callee").get;
```

这是规范里**唯一**的入口（§10.4.4.6：严格模式的 arguments 对象有一个 `callee` 访问器，
getter/setter 都是 `%ThrowTypeError%`）。引擎里严格模式的 arguments 干脆没有 `callee`，
注释还写着「这个毒丸在本引擎里不可达，因为 `arguments.callee` 是编译期错误」——那句话对
**语法**成立，对**反射**不成立，而 test262 走的正是反射。

补上之后暴露第二层：`%ThrowTypeError%` 必须是**冻结**函数，`length` 和 `name` 都是
`{writable:false, enumerable:false, configurable:false}`，而 `new_native` 装的是可配置的
`name_or_length`。§10.2.4 还要求每 realm 一个，`Function.prototype.caller` 与
`arguments.callee` 拿到的是**同一个**对象，所以它进了 `Realm`。

### `Object.freeze` 三处都不是规范的动作

`17/53` 之后查出来它根本没用 `SetIntegrityLevel`，手写版本三条都错：

| 规范 | 手写版 | 后果 |
|---|---|---|
| 先 `[[PreventExtensions]]` | 直接 `set_extensible(false)` | 代理的 `preventExtensions` 陷阱不跑 |
| 再 `[[OwnPropertyKeys]]` | `own_keys()` 读属性表 | 代理的 `ownKeys` 陷阱不跑，symbol 键也漏 |
| 逐键 `[[DefineOwnProperty]]` | `define_key` 直接改表 | `defineProperty` 陷阱不跑；数组元素描述符不变 |

`own_keys()` 只返回**字符串**键这一点尤其贵：`Object.freeze(o); o[sym] = 2` 存进去了 2。
`freeze`/`seal`/`isFrozen`/`isSealed` 四个函数全用它，于是一个 bug 是四个。

`SetIntegrityLevel` 还要求描述符是**部分**的：`{ [[Configurable]]: false }`，`Frozen` 时加
`{ [[Writable]]: false }` 且只对数据属性加。`proxy-with-defineProperty-handler` 断言陷阱收到的
`descriptor.value === undefined`。`Property` 表达不了「字段缺席」，加了
`descriptor_fields: Option<DescriptorFields>`——`None` 是「全都在」，只有这一个调用者用 `Some`。

### 两条独立的 `isFrozen` 错误

- `isFrozen(null)` 答 `false`。非对象一律冻结（`null` 在内），代码把它排除了。
- `Object.isFrozen(frozenFunction)` 永远 `false`：`§7.3.14 step 2.b` 对每个自有键查
  `[[GetOwnProperty]]`，而函数有一份不可写的 `prototype` 不在属性表里。

### `Reflect.defineProperty` 把 symbol 键折成了字符串

```rust
if !object.is_extensible() && !object.has_own(&arg(args, 1).to_js_string())
```

`to_js_string()` 对 symbol 得到 `"Symbol()"`，于是 symbol 键属性读成「不存在」，每个不可扩展
对象上的定义都答 `false`——正好是 `SetIntegrityLevel` 的第二步。

### 顺手：`Array` 的物种创建时机与参数转换

| 方法 | 错法 | 对法 |
|---|---|---|
| `concat` | 先收集元素、最后才 `ArraySpeciesCreate` | 先建结果，逐项 `@@isConcatSpreadable` + `CreateDataPropertyOrThrow` |
| `concat` | 数组 receiver 跳过 `@@isConcatSpreadable` | **每个** item 都要读，没有短路 |
| `flat` | 同上（收集完才建） | 先建，逐元素写 |
| `ArraySpeciesCreate` | 非对象 `constructor` 当默认 | `TypeError`（§23.1.3.1.1 step 5） |
| `slice` end | `Value::to_number` | `ToIntegerOrInfinity`（要走 `ToPrimitive`） |
| `receiver_copy` length | `Value::to_number` | `ToNumber` + `ToLength` 钳位 |
| `splice` length 写回 | `array_set_length` | 非数组走 `[[Set]]` |

### 发布时撞上的：一个已经写过警告、却没人检查的坑

`crates/quickjs-capi/Cargo.toml` 里 `engine` 和 `js-gc` 的版本一直停在 `0.16.1`，
`0.16.2` 那一版发布时没跟着改。`^0.16.1` 能被**已经发布**的 0.16.2 满足，所以：

- 预检里那条「依赖尚未发布」的豁免不触发（它确实已发布，只是旧的那个）；
- cargo 拿 registry 上的 0.16.2 去编译本版 tarball，而 0.16.2 没有本版新加的
  `descriptor_fields` 字段；
- 报错是 `struct Property has no field named descriptor_fields`，落在
  `quickjs-capi` 里——一个源码完全正确的 crate 里。

`Cargo.toml` 的注释早就把这个陷阱写下来了（0.7.0 因为同样的原因失败过一次），但
**注释不是检查**。新增 `scripts/check-versions.py` 进 `check.sh`：每个非
`publish = false` 的 crate，其 `path` 依赖必须同时写 `version = "<workspace 版本>"`。
反向验证过——把 capi 的 pin 改回 `0.16.1`，门禁红；改回来，绿。

### 实测

test262 **17233 → 17284/18357（93.9% → 94.2%）**，逐用例 **+51 / −0**。
`ThrowTypeError` **13/13**、`Object/seal` **93/93**、`Object/isFrozen` **59/59**、
`Object/isSealed` **33/33**、`Object/preventExtensions` **40/40**、`Array/prototype/slice`
63/69 → **67/69**、`splice` 19 失败 → 15。

## v0.16.2 — 2026-12-05

**TypedArray 的整数索引不是属性，而引擎把它们当成了属性——§10.4.5 的六个内部方法一条都没有。**

这一版不是从「缺什么属性」开始的，是从**失败聚类**开始的：1329 条失败按签名归堆，最大的一堆
是 `TypedArrayConstructors/internals/` 的六个子目录。它们测的是同一件事，而那个东西在引擎里
不存在，于是所有索引操作都掉进普通属性路径：

| 程序 | 之前答 | 应该答 |
|---|---|---|
| `Reflect.defineProperty(ta, "0", {get(){}})` | `true`，装上访问器 | `false` |
| `ta["-0"] = 1` | 造出属性 `"-0"` | 静默无操作 |
| `delete ta[0]` | `true`，真删了 | `false` |
| `"1.5" in ta` | 走原型链 | `false` |
| `Object.getOwnPropertyDescriptor(ta, "0")` | `undefined` | 完整描述符 |

关键认识：**typed array 的索引不是属性**，是缓冲区里的字节；`[[GetOwnProperty]]` 当场合成
描述符，而那个描述符的形状是**固定**的（可写、可枚举、可配置），所以
`[[DefineOwnProperty]]` 只能改值。把它当属性表处理，就要为每个索引维护一份永远读不到的
Property，而且形状还随时可能与缓冲区不一致。

### 一个谓词收口六个方法

`IsValidIntegerIndex(O, index)` 抽成 `typed_array_index_is_valid`，被 `[[Get]]`、
`[[GetOwnProperty]]`、`[[HasProperty]]`、`[[DefineOwnProperty]]`、`[[Set]]`、`[[Delete]]`
共用。两处判据容易写错，各有一整族用例压着：

- **`-0` 要看符号。** `-0.0 == 0.0` 且 `fract() == 0.0`，少这一条 `ta["-0"]` 就读写 0 号元素。
  test262 对 `-0` 的读、写、`in`、`delete`、`defineProperty` 各有一条。
- **键的判据是 `CanonicalNumericIndexString`，不是 `array_index`。** `"-1"`、`"1.5"`、`"-0"`
  不是「非数字键」，是**数字但无效**，所以 §10.4.5 直接作答，**原型链根本不查**。用
  `array_index` 会让它们落到普通查找，于是 `Object.defineProperty(TypedArray.prototype,
  "-1", {get(){throw 1}})` 会在 `a["-1"]` 上跑起来——`Get/key-is-out-of-bounds` 装的正是它。

### `Set/` 揭出两处赋值协议本身的错

这两条与 typed array 无关，是普通路径上的真 bug：

1. **`OrdinarySet` 的第 2 步是派发，不是查找。** 旧代码自己沿原型链找一遍再套用结果，对普通
   原型等价，对 exotic 原型完全不同：`var p = new Uint8Array(1); var o = Object.create(p);
   o[0] = v` 必须问**那个 view**，而 view 答「receiver 不是我」并且不碰缓冲区。旧代码找不到
   属性，就给 `o` 建了 `o[0]`——值没被转换，`o[0]` 是原始对象。§10.1.9 第 3 步也一并修正：
   创建发生在 **Receiver** 上，不是 `O` 上。
2. **`Reflect.set` 的返回值被丢掉。** 它对只读属性答 `true`。`[[Set]]` 与赋值语句的唯一区别
   就在这里——它**报告**成功与否——而 `set_property_with_key_receiver` 的 `bool` 被
   `Ok(Value::Bool(true))` 盖掉了。

`IntegerIndexedElementSet` 的顺序也是踩出来的：正确答案是「**先转换，再查索引，无效则静默
不存**」。`Set/tonumber-value-throws` 要求 `valueOf` 在 `a["1.1"]`、`a["-0"]`、`a["-1"]` 上
**跑起来并抛出**；`resized-out-of-bounds-to-in-bounds-index` 要求 `valueOf` 把缓冲区改回范围内
之后**存进去**。两者只有「先转换」才同时成立。

### 顺带撞出来的三条

- `Object.getOwnPropertyDescriptor(ta, "0")` 答 `undefined`：`ordinary_own_property` 没有
  typed array 分支。
- **代理没有 `set` 陷阱时写到了代理自身上。** `object_define_own_property` 在
  `proxy_define_property` 返回 `None` 后继续走普通路径，于属性被定义在代理对象上，target 从未
  见过它；§10.5.4 要求转给 `target.[[DefineOwnProperty]]`。
- **`a.length = 4294967297` 不抛 `RangeError`。** 普通赋值路径只查「有限且非负」然后截断，
  造出一个数组装不下的长度。同一处还发现 `new Number(6)` 因 `to_number` 跳过 `ToPrimitive`
  而变 `NaN`。

### 实测

test262 **17000 → 17233/18357（92.6% → 93.9%）**，逐用例 **+233 / −0**（`test262-diff.py`
按用例名求集合差）。六个子目录：

| 子目录 | 之前 | 之后 |
|---|---|---|
| `DefineOwnProperty` | 30/52 | **52/52** |
| `GetOwnProperty` | 20/22 | **22/22** |
| `Set` | 25/51 | **51/51** |
| `Delete` | 21/33 | **33/33** |
| `Get` | 18/24 | **24/24** |
| `HasProperty` | 24/30 | **30/30** |

88 条来自 `internals/`，其余 145 条是同一批根因在别处的投影（`String/prototype` 52、
`Array/prototype` 34、`Function/prototype` 27、`Proxy/set` 9、`Array/length` 6、
`Reflect/set` 5、`Object/defineProperty` 3 …）。基线文件与 `docs/test262-status.md` §2、§4.45
一并重新冻结，`scripts/verify-claims.py` 的 26 个数字全部对账通过。

## v0.16.1 — 2026-12-04

**四个「一个属性、一个方法」的缺口，以及它们照出来的四个既有缺陷。**

这一版按 `scripts/builtin-surface.py` 的缺口表往下做，每条都先量代价再动手。四条都不大，但
每一条都至少牵出一处**不是缺口、是错答案**的东西——这是这一版真正的内容。

| 缺口 | 用例 | 一句话 |
|---|---|---|
| `Math.f16round` | +5 | `Float16Array` 早就实现了，它要舍入的那个函数没接上 |
| `Set.groupBy` | 0 | `Map.groupBy` 的孪生体，同一条规范、同一个结果 |
| `RegExp.prototype[@@search]` | 12/23 → **23/23** | `@@replace`/`@@split` 之后，同族最后一个还在直接扫匹配器 |
| `Error.prototype.stack` | 0/33 → **33/33** | 参考里是**访问器**，我们把它装成了构造时的数据属性 |

内建面门禁的缺口表 **9 → 4**，`KIND_GAPS` **2 → 0**。test262 **+59 / −1**。

### `Math.f16round`，以及它照出的 65504 边界

`Float16Array` 存在而 `Math.f16round` 是 `undefined`——五条用例里四条只检查属性形状，
全部失败的信息就是「Math.f16round is not a function」。

实现是 `f16_to_f64(f64_to_f16(x))`，直接复用 `Float16Array` 的元素路径。**不是**为了少写几行：
两条独立实现的「11 位有效数字上取最近偶数」会在 tie 和次正规边界上分歧，而
`Math.f16round(x) === new Float16Array([x])[0]` 正是用例断言的东西。

接上去当场抓到 `f64_to_f16` 一个既有 bug：`magnitude >= 65504.0` 直接答 Infinity。65504 是
最大的有限 half，能编码；65505–65519 该**舍**回 65504（最近偶数），真正的溢出阈值是 65520。
所以 `new Float16Array([65504])[0]` 一直答 Infinity，而参考答 65504——test262 没有用例覆盖
它，是 `f16round` 的 `value-conversion` 顺手抓到的，连带转正 4 条 `TypedArray` 用例。

### `Set.groupBy`

提案把 `groupBy` 同时挂在两个构造器上，取哪个只影响可发现性，不影响结果——两个都返回 `Map`。
所以这里直接复用 `Map.groupBy` 的实现而不是包一层：两节规范逐字相同，写两份就是两份会漂移
的副本。

test262 上游没有 `Set/groupBy` 目录，所以这条的收益全在门禁上（缺口表少一条）。

### `@@search`：同族最后一个还在直接扫匹配器

§22.2.6.13 步骤 5 是 `RegExpExec(rx, S)`，不是编译好的 matcher。`@@replace`（§4.40）和
`@@split`（§4.41）都修过同一处，`@@search` 是最后一个——它失败的信息是
`method called on a non-RegExp`，在怪调用方按规范使用钩子。

改完 12/23 → 17/23。剩下的都卡在 `lastIndex` 上，而那段规范的四步每一步都可观测：

```
4. previousLastIndex = Get(rx, "lastIndex")      // 第 1 次读
5. 若不为 0 则 Set(rx, "lastIndex", 0)
6. result = RegExpExec(rx, S)                    // 可能再读
7. currentLastIndex = Get(rx, "lastIndex")       // 第 2 次读
8. 若与 previous 不同则 Set 回 previous
```

「先把 `lastIndex` 清成 0、不恢复」是最自然的读法，也是全错的读法：`lastIndex == 0` 时一次都
**不该写**，`== 420` 时该写两次，而且第 8 步的恢复正是 `search` 不破坏 `lastIndex` 的原因。
调整顺序（先写后 exec 而不是先 exec 后写）还会让 `exec` 的计数对不上。**23/23。**

### `Error.prototype.stack`：访问器，以及它要的那个抽象操作

参考里 `stack` 是 `Error.prototype` 上的访问器，所以 `new Error()` **没有自有的 `stack`**。
我们把它装成构造时的数据属性，35 条用例因此全红。

三个语义点各自有用例：

* getter 只认 `[[ErrorData]]`——有 `Error.prototype` 在原型链上的 `Object.create(Error.prototype)`
  答 `undefined`，已经有自有 `stack` 的也答 `undefined`，`Error.prototype.stack` 自己是
  `undefined`，proxy 更是（连 trap 都不该触发）。
* getter **不物化**：`get.call(e)` 之后 `hasOwnProperty("stack")` 仍是 `false`。我先写的版本
  会缓存成自有属性，那让答案取决于两次读的**顺序**。
* setter 是 §7.3.40 `SetterThatIgnoresPrototypeProperties`，不是「在 `this` 上定义一个属性」。
  这个抽象操作引擎里**根本没有**，所以顺带实现：`this === home` 抛 `TypeError`、值必须已经是
  String（不走 `ToString`）、已有自有属性决定走 `[[Set]]` 还是 `[[DefineOwnProperty]]`。
  那条 `[[Set]]` 分支是 proxy 的 `set` trap 能被看见的原因。

`Iterator.prototype.constructor` 要的是同一个操作（`sec-set-iteratorprototype-constructor`），
所以 `KIND_GAPS` 那两条一起清零——这正是门禁把两条记成同一个根因的价值。

### 顺带撞出的两个既有缺陷

**`Reflect.get` 丢掉了第三个参数。** `Reflect.get(target, key, receiver)` 的 receiver 要交给它
找到的 getter，否则 `Reflect.get(inner, "stack", proxy)` 会用 `inner` 当 `this` 答出一段
trace，而正确答案是 `undefined`（proxy 没有 `[[ErrorData]]`）。`Reflect.set` 早就修过同一个
错误，旁边还留着解释它们的注释——`get` 被落下了。

**引擎自己抛的错误 `Error.isError` 答 `false`。** `internal_error` 设了 `_class` 却没设
`[[ErrorData]]`，只有构造器设。参考对 `try { null.x } catch (e) { Error.isError(e) }` 答
`true`。在 `stack` 变成由该槽把守的访问器之前，这个遗漏只是不精确；之后它让每个引擎抛出的
错误都丢了一个换行——`print_error` 靠「`stack` 是不是字符串」决定要不要补空行。

### 数字

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16942/18357（92.3%） | **17000/18357（92.6%）** |
| 可运行中失败 | 1415 | **1357** |
| `builtin-surface.py` KNOWN | 9 | **4** |
| `builtin-surface.py` KIND_GAPS | 2 | **0** |

`cargo test` 全过，`scripts/check.sh` 全绿，26 个已发布数字全部匹配。

**那条 −1 仍是环境差异，不是回归**：`Array/S15.4_A1.1_T10` 在 Linux 上失败（runner 的
512 MiB `ulimit -v` 真的生效），基线是 macOS 上测的（`ulimit -v` 不支持、失败被
`2>/dev/null || true` 吞掉）。`docs/test262-status.md` §4.32 有完整分析。上一版试过「修」它，
把 `ARRAY_ELEMENT_LIMIT` 改成按字节计，结果 `m15-capi --embed` 立刻红：那个用例是
`new Array(64<<20).fill(0)`，64M 正好卡在原上限上。

## v0.16.0 — 2026-12-04

**一整个「内建面从来没跟参考比过」的缺口：`String.prototype.toLocaleLowerCase`、`Promise.allKeyed`、`Symbol.matchAll` 这类「整个属性不存在」各自活过至少一个发布。**

这一版的开头不是某个 bug，而是一个**没人问过的问题**：`host-gaps.py` 对账 `std`/`os` 的导出面，
而引擎自己的内建面**从来没有逐属性跟参考比对过**。三个缺口因此各自以「响亮失败」的形式活过
至少一个发布——一个 `TypeError`，看着像调用方的 bug：

| 缺口 | 藏着多少 |
|---|---|
| `String.prototype.toLocaleLowerCase/UpperCase` | 52 条 test262，全部以 `undefined is not a function` 报出 |
| `RegExp.prototype[Symbol.matchAll]` | 整族，v0.14.1 已修 |
| `Promise.allKeyed`/`allSettledKeyed` | 89 条，被 skip 表记成「引擎没这功能」 |

新门禁 `scripts/builtin-surface.py` 枚举两边每个内建对象的每个自有属性 + 描述符形状并 diff，
进 `check.sh`。快照用 `--record` 从参考二进制**录**，不是手抄；`KNOWN` 48 条带理由，
**补上了不删就报 `STALE`**——一个没人 prune 的缺口表会停止描述这棵树。

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16581/18357（90.3%） | **16942/18357（92.3%）** |
| 可运行分母 | 18232 | **18357**（159 条不再被 skip） |
| `builtin-surface.py` KNOWN | 48 | **7**（另有 2 条 `KIND_GAPS`） |

三节的细节：补齐 31 条内建属性（+150）、两个被 skip 盖住的提案（+168）、
`JSON.rawJSON` 与 reviver 的 `context.source`（+25）。

**一处环境差异，不是回归**：`Array/S15.4_A1.1_T10` 在本机失败而基线里是 PASS，
所以这台 Linux 机器上实测是 **16941**，基线（macOS）是 16942，逐用例差分 **+0 / −1**。
它在第 25 次要一块 512 MiB 的稠密元素向量，而 runner 给每个进程 `ulimit -v 512MiB`。
基线是在 macOS 上测的，那里 `ulimit -v` 不支持、`2>/dev/null || true` 把失败吞掉了，
限制根本没生效。同一现象在 `docs/test262-status.md` §4.32 已有完整分析，不是这一版引入的：
在基线提交上用 worktree 跑同一条用例，**同样 abort**。

### `json-parse-with-source`，以及它顺手照出来的三个既有缺陷

跳过表里那一条的理由写的是「reviver 只被传两个参数」——**那不是「引擎没有这个功能」，
那是一个 bug 的描述被登记成了功能缺口**。同一条 skip 同时盖住了两件不相干的事：
`JSON.rawJSON`/`JSON.isRawJSON` 两个属性都不存在（接口级），reviver 的第三个参数
`context.source` 根本没传（行为级）。21 条用例因此从分母里消失。

补的东西：`rawJSON` 把文本原样交给 `stringify`（`9007199254740993` 这种 double 存不下的
数字才走得通），参数必须是**恰好一个** JSON 原始值（`"[1]"`/`"{}"`/`"1 2"` 都是
`SyntaxError`），`Symbol` 走 `ToString` 抛 `TypeError`，`[[IsRawJSON]]` 是槽不是属性；
reviver 的 `context.source` 只在**原始值**上出现，内容是原文（`1.0` 解析成 `1`，source
是 `"1.0"`），span 在解析时截取而不是事后重扫。

补的过程中撞出三个**既有**缺陷，都不是 JSON 特有的：

* **内部槽泄漏到 `Object.getOwnPropertySymbols`。** source 表要放进隐藏槽，而隐藏槽用的是
  普通 symbol，于是 `Object.getOwnPropertySymbols(new Error("x"))` 列出两个引擎自己的记账
  符号，参考是 0 个。改成 `JsSymbol::hidden`（`private` 标记，`[[OwnPropertyKeys]]` 按它
  过滤）。这是全引擎的可见泄漏，不只是 JSON。
* **`JSON.parse` 不对参数跑 `ToString`。** 用了不会失败的 `Value::to_js_string`，于是
  `JSON.parse({toString: () => '"s"'})` 是 `SyntaxError`，`JSON.parse(Symbol())` 也不抛
  `TypeError`。
* **`JSON.parse` 比 RFC 8259 宽松。** 扫描是字符类连续串加 `f64::from_str`，后者接受
  `01`、`1.`、`-01`：`JSON.parse("01")` 一直答 `1`。现在严格方言按 RFC 的 `number` 产生式
  校验，扩展方言（`std.parseExtJSON`）保持宽松。

后两条 test262 没有用例覆盖，是自己的探针抓到的。

test262 **+25 / −0**。

### 两个「被 skip 认成缺功能」的提案：`Promise.allKeyed` 与 `Uint8Array` 的 base64/hex

test262 的跳过表里挂着 `await-dictionary` 与 `uint8array-base64`，理由写的是「引擎完全没
这功能」。实际缺的是**方法**：`using`/`await using` 从 v0.14 就编译了，缺的是
`Promise.allKeyed`/`allSettledKeyed`；`Uint8Array` 那六个 base64/hex 方法确实不存在，但
一条 `skip` 把 70 条用例从**分母**里删掉了。两批合计 159 条，报出来是「跳过」，读起来像
「与本题无关」。

判据：**跳过的理由必须回答「本引擎缺什么原语」，不能回答「本引擎缺这个接口」**——后者
就该是红色的失败。

补 `allKeyed` 时被它遮住的三处**既有**错答案（都影响早已存在的组合子）：

* `remainingElementsCount` 少一个基数（参考从 1 起，那个 1 是「循环还在跑」的标记）。
  只有「`then` 同步回调」才显形：自定义构造器的 `resolve` 可以立刻 `onFulfilled`，第一个
  元素 settle 就把计数压到 0，**用部分结果提前 resolve**。`all/resolve-before-loop-exit.js`
  等四条跟着转绿。
* `Promise.any` 全部同步拒绝时 `AggregateError.errors` 是空数组——那条路径原本只被「空迭代」
  走到，写的是 `Vec::new()`。
* `NewPromiseCapability` 的 executor `length` 是 1，规范是 2。只有自定义构造器能看见。

`Uint8Array.{fromBase64,fromHex}` 与 `prototype.{toBase64,toHex,setFromBase64,setFromHex}`
是手写的状态机（NFR-7：`quickjs-pure` 无第三方依赖），因为 `setFromBase64` 的
`{read, written}` 与「出错前写进去的字节要留下」都是**循环的性质**。四件事各有用例：
容量检查必须在提交这一位之前；`lastChunkHandling` 三档（loose/strict/stop-before-partial）；
空目标的 `read` 是 0；hex 的奇数长度先报错、一个字节都不写。`alphabet` 与
`lastChunkHandling` 只接受**原始字符串**，`Object("base64")` 是 `TypeError` 且它的
`toString` 一次都不许调用。

顺带一条被正确删掉的「通过」：加 `immutable-arraybuffer` 到跳过表后
`ArrayBuffer/prototype/sliceToImmutable/this-is-not-detached.js` 从 PASS 变 SKIP，差分报
−1。它在方法不存在时也一直通过——`undefined is not a function` 抛的正是那一条测试要的
`TypeError`。**「断言某些东西会抛」的用例在被测功能缺失时几乎总是空过。**

test262 **+168 / −1**（那 −1 是上一条），可运行分母 18232 → 18336。

### 内建面：一整批「属性根本不存在」，以及让它们显形的门禁

`scripts/host-gaps.py` 只对账 `std`/`os` 的导出面，**引擎自己的内建面从来没有跟参考逐属性
比过**。三个同形的缺口因此各自活过至少一个发布——`RegExp.prototype[Symbol.matchAll]`、
`Promise.allKeyed`、`String.prototype.toLocaleLowerCase`——形态都是「整个属性不存在」，
于是失败看起来像调用方写错了。第三个一个方法就藏着 52 条 test262。

新门禁 `scripts/builtin-surface.py`（进 `check.sh`）把它变成机械问题：枚举两边每个内建对象
的每个自有属性**加描述符形状**，diff。快照从参考 `--record` 录（不手抄，有参考就每次重新
求一遍比对）；`KNOWN` 登记今天确实没有的（带理由，补上了不删就 `STALE`）；`EXCLUDED` 登记
宿主全局与 M8.5 决定不做的 `Atomics`/`SharedArrayBuffer`。三条通路都故意弄坏验证过。

补上的（每条都与参考对拍，合计 test262 **+150 / −0**）：

* `Math` 的 8 个超越函数（`acosh`/`asinh`/`atanh`/`cosh`/`sinh`/`tanh`/`expm1`/`log1p`），
  +42。200 条探针里只有 `atanh(-0.5)` 差 1 ULP（Rust 用 `0.5*ln((1+x)/(1-x))`，参考调平台
  `atanh`）；规范把这一类定为 implementation-approximated，所以记录而不是追。
  **同一句话没能阻止最初那条断言把参考在 macOS 上的输出当期望值钉死**，CI 的
  ubuntu-latest 报 `Math.acosh(2)` 差 1 ULP（glibc 与 macOS 的 libm 不同）。现在分层：
  每个 libm 上都精确的值（`acosh(1)`=0、`cosh(0)`=1、`atanh(±1)`=±Infinity）照旧精确断言，
  其余按相对误差 1e-15（约 4 ULP），并反向验证过容差能抓住写错的公式（`tanh`→`tan` 会红）。
* `String.prototype.toLocaleLowerCase/toLocaleUpperCase`，+52。规范要求 locale-insensitive，
  参数被忽略（`"I".toLocaleLowerCase("tr")` 是 `"i"`，参考同）。
* `Map.prototype.getOrInsert/getOrInsertComputed`，+23。三个顺序各有用例：`IsCallable` 在
  查表之前、键先归一化再交给回调、回调自己设了同一个键要重新扫描后原地覆盖。
* `Error.isError`，+10。`[[ErrorData]]` 不能复用 `_class`——构造器身上也有 `_class`，那样
  `Error.isError(Error)` 会误答 `true`。
* `Number.parseInt/parseFloat`：§21.1.2.13 要求是**同一个函数对象**，所以从 `Number` 上取
  来装到全局。
* 内建错误构造器的 `[[Prototype]]` 现在指向 `Error`（原本挂在 `Function.prototype` 上）。
* `String.prototype` 的自有 `length`（0）、`trimLeft`/`trimRight`（与 `trimStart`/`trimEnd`
  是**同一个函数对象**）、13 个 Annex B HTML 方法（只转义属性值里的 `"`）。这一族有一个
  故意的偏离：`"x".link()` 这里给 `<a>x</a>`（§B.2.3.2 步骤 3：值为 `undefined` 就省掉
  属性），参考抛 "null or undefined are forbidden"，而 test262 对整个族零覆盖。

两个顺手发现的**静默错答案**：集合存储时不把 `-0` 归一化成 `+0`（`Object.is` 能看见，
查表本来就是对的）；`Map.prototype.getOrInsert.call(new Set(), …)` 不抛——`Set`/`Map` 共用
一套表示，`[[MapData]]` 得显式查。后两条用例在方法存在**之前是空过的**：`undefined` 也抛
`TypeError`。

## v0.15.3 — 2026-12-03

**`IteratorComplete` 之后仍去读 `value`：终局那一步的属性 getter 被跑了一次。**

§7.4.3 的写法是：先 `Get(result, "done")`，**`done` 为假时**才 `Get(result, "value")`。
我们两句话都读了，无条件：

```js
var values = [];
var it = { [Symbol.iterator]() { var n = 0; return { next() {
  n += 1; return { done: n === 3, get value() { values.push(n) } } } } } };
new AggregateError(it);        // v0.15.2：values 是 [1, 2, 3]
```

一个三步的迭代器只有两个元素，第三个结果对象的 `value` 属于「不会到达」的分支。
多读一次不只是多一个副作用——`next-method-returns-throwing-value-done` 那一族
用例的 `value` getter 会**抛错**，于是本来正常的遍历在收尾时炸掉。

影响面比预想大得多。除 `AggregateError/errors-iterabletolist` 外，整个
`Iterator.prototype` 家族（`map`/`filter`/`take`/`drop`/`flatMap`/`reduce`/`toArray`/
`forEach`/`every`/`some`/`find`/`includes`/`chunks`/`windows`）以及 `Iterator.concat`、
`Iterator.zip`、`Iterator.zipKeyed` 共用这条路径，**一处修完同时清掉 19 个用例**。
这是那种「一个底层函数写错、上层十几个方法集体失守」的典型。

顺带把 `collect_iterable` 到达上限时的行为补全：它原来直接 `RangeError`，不调迭代器的
`return`，也就是放弃遍历时没有 `IteratorClose`（§7.4.6）——一个 `finally` 块不会跑、
一个被锁住的资源不会释放。现在先关再报。

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16581/18232（90.9%） | **16600/18232（91.0%）** |
| 逐用例差分 | — | **+19 / −0** |
| `AggregateError` | 19/24 | **20/24** |

反向验证：把 `iterator_step` 改回无条件读 `value`，`values` 重新变成 `[1, 2, 3]`。

`cargo test` 74 套全过，`scripts/check.sh` 全绿，26 个已发布数字全部匹配。

剩余 1 个 hang 是既有的、与迭代器取值无关：`Iterator/prototype/windows/
throws-typeerror-when-generator-is-running` 与 `AsyncFromSyncIteratorPrototype/next/
for-await-next-rejected-promise-close`，基线里就在失败列表，本轮前后一致。

## v0.15.2 — 2026-12-03

**`Array.from` 的求值顺序是错的：先收集完再映射。遇到不结束的迭代器，它挂死；遇得到，它也漏掉 `IteratorClose`。**

```js
var it = { [Symbol.iterator]() { return { next() { return { done: false } },
                                        return() { closed++ } } } };
Array.from(it, function () { throw new Error("boom") });   // v0.15.1：永不返回
```

规范 §23.1.2.1 是 `next` / 映射 / `CreateDataProperty` **三步交错**。旧实现把迭代器
读干成 `Vec`，之后才跑映射函数。三件事因此全错：

* mapper 在**第一个**元素上就抛错也停不下来——无限迭代器上它根本没机会跑，于是挂死
  （`Array/from/iter-map-fn-err`，本轮之前唯一的 hang）；
* 放弃遍历时不调迭代器的 `return`，`closeCount` 永远是 0；
* mapper 的第二个参数（元素下标）不是迭代中的下标而是收集后的。

改成真交错之后，`Array/from` 从 **35/46 走到 46/46**。

顺带修掉的同族错误：

| 缺陷 | 规范 |
|---|---|
| mapper 非可调用时不抛（空源上完全静默） | 步骤 4 先于源被触碰就 `TypeError` |
| `Construct(this, 0)` 传了长度参数 | 步骤 7.a 是 `Construct(C)`，无参 —— `Array.from.call(Object, [])` 因此变成 `new Object(0)`，一个 `constructor` 是 `Number` 的装箱数字 |
| `CreateDataProperty` 覆盖不可配置属性还报成功 | §10.1.6.3 step 4.a.ii 必须失败 |

**这里也踩了一个坑，和上一轮的形状一样。** 最后一条我先去改
`object_define_own_property` 的非数组分支，让它对不可配置属性一律拒绝——跑出
**−8 回归**，全是 `Object/defineProperty`。原因是那个函数收到的是**填满的**
`Property`，分不清「描述符没写 `writable`」和「写成了 `false`」，于是把
`{value: 1002}` 改不写属性的合法情形（不可配置但可写的数据属性，`[[Value]]` 可改）
一并拒了。改成在 `create_data_property_or_throw` 里判——那里属性必定是全默认值，
判据是确定的——就回到 **+20 / −0**。

同一个教训第二次出现：**校验放在拿不到「什么被省略了」的那一层，就会拒绝合法的部分更新。**

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16561/18232（90.8%） | **16581/18232（90.9%）** |
| 逐用例差分 | — | **+20 / −0** |
| `Array/from` | 35/46 | **46/46** |

反向验证：把 `from_iterable` 换回「先收集再映射」，`Array.from(neverEnding, () => { throw x })`
重新 `exit=124`。

`Interp::iterable_values` 随之没有调用者了——它正是那个无界 drain，留着就是个陷阱，删掉。
（`collect_iterable` 是同类但不同的函数：它有 `MAX_ITEMS` 上限，不会挂死，但到顶是**静默截断**
而不是报错，`new AggregateError(不结束的迭代器)` 因此答出一个截断的结果而不是失败。
已记入 `lib.rs` 缺口清单，不在本轮修。）

`cargo test` 74 套全过，`scripts/check.sh` 全绿，26 个已发布数字全部匹配。

剩余 1 个 hang 是既有的、与 `Array` 无关：`Iterator/prototype/windows` 与
`AsyncFromSyncIteratorPrototype` 各有一个，基线里就在失败列表里，本轮前后一致。

## v0.15.1 — 2026-12-03

**`Array` 的整数限制检查整族不存在。`unshift` 让调用永不返回，`push` 静默写坏 `length`。**

三行脚本就能让引擎挂死：

```js
var a = []; a.length = 2**32 - 1; a.unshift(1);   // 永不返回
```

不是崩溃，是**不返回**——进程活着、CPU 在烧，嵌入方拿不到任何信号。这比 v0.15.0 修的
`JSON.stringify` abort 更难处理：abort 至少留下了栈回溯。

根因是单一的一类：规范里 `push`/`unshift`/`splice`/`concat` 各自写着
`if len + argCount > 2^53 - 1, throw a TypeError`（§23.1.3.34 步骤 4.a 等），
而**一条都没有实现**。于是：

| 方法 | 修前 | 规范 |
|---|---|---|
| `push` | **不抛**，`length` 写成 `2^53`（不再精确可表示） | `TypeError` |
| `unshift` | **挂死**（`for index in (0..length).rev()`） | `TypeError` |
| `splice` | `RangeError` | `TypeError` |
| `concat` | **不抛**，结果长度越过上界 | `TypeError` |

**test262 的 3 个 hang 全部出自这里**，修后清零。

`push` 还漏了规范步骤 7 的 `Set(O, "length", len, true)`——无参调用时它一次都没执行，
所以 `push.call({length: 2**53})` 既不 clamp 也不写，返回一个它从未写过的新长度。

**另外 4 个方法挂死，但性质不同。** `fill`/`indexOf`/`lastIndexOf`/`copyWithin` 的循环上界
直接取 `length`，规范对它们**没有**整数限制检查（`while k < final` 就是真有 2^53-1 次迭代，
任何实现都做不完），内存限制也救不了——每次写入都是一个很小的整数键属性，循环是饿死的
而不是撑爆的。按仓库既有的 `MAX_ARRAY_LIKE`（`receiver_copy` 早就这么做）加界，报 `RangeError`。

**这里踩了个坑，值得记下来。** 第一版按**区间大小**判断：`end - start > MAX_ARRAY_LIKE`
就拒绝。跑 test262 是 **+10 / −9**——`{0: 0, length: Infinity}` 这类接收者在索引 0 就命中，
合法答案是 `0`，却被提前拒绝成了 `RangeError`。改成按**迭代次数**计界（循环体内累计），
早期退出保住了，真挂死照样拦住：**+10 / −0**。同一个"防挂死"意图，两种写法差 19 个用例。

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16551/18232（90.8%） | **16561/18232（90.8%）** |
| 逐用例差分 | — | **+10 / −0** |
| 挂死用例 | 3 | **0**（`Array` 全族） |

反向验证：把 `check_integer_limit` 的两处调用删掉重编译，`unshift` 重新 `exit=124`（挂死）、
`push` 重新答 `2^53`，探针确实测的是这两个缺陷而不是别的东西。

`cargo test` 74 套全过，`scripts/check.sh` 全绿，26 个已发布数字全部匹配。

**还剩一个 hang，不在本轮范围**：`Array.from/iter-map-fn-err.js`。它用的是**永不结束的迭代器**
（`next()` 恒返回 `done: false`），`Interp::iterable_values` 无界循环读完才返回。这是独立的
缺陷，影响所有迭代器消费者，和整数限制无关——`symbol.iterator` 路径根本走不到
`MAX_FROM_LENGTH`。已在 `lib.rs` 的缺口清单里登记。

## v0.15.0 — 2026-12-03

**一个 JS 表达式可以让宿主进程 abort。`JSON.stringify` 的循环引用检查从根上不存在。**

`var a = {}; a.self = a; JSON.stringify(a)` 在参考实现里抛 `TypeError`，在我们这里让**整个宿主
进程**死掉：

```
fatal runtime error: stack overflow, aborting
```

它比抛错难查得多，因为**沙箱的三道配额一道也拦不住**：CPU 配额、64 MB 内存上限、`--stack-size`
的 JS 栈限制，全部形同虚设——递归发生在 Rust 侧的 `stringify_value` 里，还没轮到 JS 栈。
一个不可信的脚本用三行就能击杀嵌入它的宿主。

按 §25.5.2 的 `stack` 语义修：进入对象时压栈，**用 `Object.is` 级别的身份比对**（不是结构相等，
所以 `var s={x:1}; JSON.stringify([s,s])` 照旧输出两遍），离开时弹出，撞栈抛
`TypeError: circular reference`。test262 对应 5 例由「进程崩掉」转为通过。

**同批四个规范缺口，都是「安静答错」那一类：**

| 缺口 | 修前行为 | 为什么难发现 |
|---|---|---|
| `Error.cause`（ES2022 §20.5.1.1） | 构造参数被**静默丢弃** | 不抛错，错误链无声断开 |
| `Map.groupBy`（ES2024 §24.1.2.4） | 属性不存在 | 有 `Object.groupBy` 而独缺它，像是漏抄 |
| `arguments` 映射形参（§10.4.4） | `(function(a){arguments[0]=2;return a})(1)` 答 **1** | 文档自己登记的唯一一条「错答案」 |
| `Function.prototype.toString`（§20.2.3.5） | 脚本函数一律答 `[native code]` | 依赖源码自省的工具全废 |

`arguments` 映射是四层改动：编译期给形参分配引用单元（新增 `simple_parameter_list` 贯穿
serialize）、运行期映射索引做成访问器读写穿透、`getOwnPropertyDescriptor` 报回规范要求的数据
属性（不暴露管道）、`[[DefineOwnProperty]]` 按 §10.4.4.2 决定是否解除映射。顺带补 sloppy 的
`callee`，`delete arguments` 由 `true` 改正为 `false`。

`Error.cause` 一并修正 `cause`/`stack` 的可枚举性——两者都该不可枚举，此前 `stack` 会漏进
`Object.keys` 和 `JSON.stringify`（这个 bug 对普通对象同样成立）。

顺带修一个独立缺口：严格模式下删除不可配置属性应抛 `TypeError`，此前静默回 `false`。

| | 前 | 后 |
|---|---|---|
| test262 built-ins | 16522/18232（90.6%） | **16551/18232（90.8%）** |
| 逐用例差分 | — | **+29 / −0** |
| `arguments-object` | 226/263 | **256/263** |
| `Function/prototype/toString` | 70/80 | 70/80（无回归） |

`cargo test` 74 套全过，`scripts/check.sh` 全绿（lang-diff 91/97、realworld 2/2）。
沙箱复测：循环引用从「进程 abort」变为正常捕获 `TypeError`，进程存活。

**未修好，如实记录**：方法的 `toString` 仍答 `[native code]`。规范要求从名字起、剥
`static`/`get`/`set` 但保留中间注释；试过从字节区间重建文本，改对了少数、弄错了多数
（`get x(){}` 输出成 `x(){...}`），并崩掉 13 个原本通过的用例，已回退。普通函数与箭头函数的
还原是准确的。已在 `quickjs-pure/src/lib.rs` 的缺口清单里标注。

**文档修正**：`lib.rs` 开头的缺口清单此前登记了 `RegExp.escape`、lookbehind、命名组、
`\p{...}`、`arguments` 映射五条，实测前四条**早已能工作**（探针全部通过），只有 `arguments`
是真缺口。清单已按实测重写。

## v0.14.4 — 2026-12-03

**`RegExp.prototype[Symbol.split]` 从来不克隆、也从来不调 `RegExpExec`；顺带查出
`ToString(Symbol)` 在七个地方没抛 `TypeError`。**

`@@replace` 修完之后，同一张表里最后一个登记在案的缺口就是这个。它是**安静答错**那一类：

```js
var r = /a/; r.exec = () => null;
"abc".split(r)      // 答案对（["abc"]），但 exec 一次都没被调用
```

按规范 §22.2.6.14 重写：`SpeciesConstructor` 造 sticky 克隆 → 对克隆逐次 `RegExpExec`。
三处细节各自都有用例，写错就是错答案而不是报错：

| 细节 | 错法 | 后果 |
|---|---|---|
| `limit` 是 `ToUint32` | 当成「负数归零」 | `split(re, -1)` 与 `split(re, 2**32)` 两个方向都反 |
| 克隆的 `flags` 补 `y` | 直接用 `flags` | 克隆不 sticky，非 `g` 模式从任意位置匹配 |
| 扫描回到 `p` 而非 `e` | `q = e` | 空匹配处漏片或死循环 |

**一个只有探针被设计对才看得见的 bug。** `Construct(C, ...)` 的 `newTarget` 我最初传的是
`%RegExp%`（照抄 `@@matchAll`），于是克隆永远是普通 `RegExp`，子类原型上的 `exec` 走不到。
**结果看起来却是对的**——内置 matcher 照样把 `"abc"` 切成 `["a","c"]`。第一版探针观察
receiver 上的 `exec`，而那个本来就不会被复制，观测不到任何东西；改成观察子类原型上的 `exec`
后立刻变红。反向验证（把 `newTarget` 改回去）确认探针确实会红。

**同族的第二个 bug**：`flags` 是 Symbol 时应抛 `TypeError`，但 `Interp::to_js_string` 对 Symbol
返回描述性字符串而非抛错：

| 方法 | 修前 | 参考 |
|---|---|---|
| `@@split` / `@@matchAll` | `SyntaxError`（拿 `"Symbol(split)"` 去编译 flags） | `TypeError` |
| `@@match` / `@@replace` | **不抛**，安静走错分支 | `TypeError` |

7 处 `ToString(Get(rx, "flags"))` 统一换成本来就为这件事写的 `Interp::checked_to_string`。

| | 前 | 后 |
|---|---|---|
| `Symbol.split` 一族 | 27/44 失败 | **44/44 通过**（剩 2 条 SKIP 是 runner 缺 `$262.createRealm`） |
| 全量 test262 | 16488/18232（90.4%） | **16522/18232（90.6%）** |
| 逐用例差分 | — | **+34 / -0** |
| `regexp-dispatch.py` | 49 must + 1 gap | **53 must + 0 gaps** |

**同族还剩一个，已登记**：`@@search` 也用 `exec_on` 而非 `RegExpExec`，普通对象当接收者会抛
`method called on a non-RegExp`（参考返回 `-1`），该族 11/25 失败。不在本轮范围。

**为什么是 patch**：没有新增能力边界，没有破坏性变更，`pub` 面只多了一个本该存在的行为。

### 文档里四条已经不成立的缺口条目（同一次提交的第一个 commit）

缺口表自己写着「只列当前还缺的东西；已经做完的不再留在这里假装还缺」，而 8 行里有 4 行已过期。
逐条跑了一遍而不是读代码推断：`std`/`os` 宿主模块（标着「M9 下一项」，实际早已可用）、
私有类字段 `#x`（说「编译器报 not supported」，实际实例字段/私有方法/静态/`#x in o`/
品牌 `TypeError` 全对）、语法错误位置（说仍缺 `at file:line:col`，实际会输出）、
字符串拼接（说 `O(n²)`，实际 rope 已在；但**慢 33 倍是真的**，所以改成准确描述留在表里，
不是整行删掉）。

`test262-status.md` 同样的问题：§4.15 私有字段整节没有 ✅ 且正文说「未实施」，
而 `requirements.md` 另外两处说能做——同一份仓库对同一特性给出相反答案；§4.5 正则文法四条
全已实现也没标 ✅。§4.9 举了两个例子，其中 `push.call(1,2)` 已修好但 `splice.call` 仍然错，
所以标「部分已修」而不是 ✅。

---

## v0.14.3 — 2026-12-03

**写全局变量每次都线性扫描装着全部内建的全局属性表。**

起因是查 `own_property_key` 为什么在 `object:allocate` 上占 22%。用计数器量出来的
结果不是 `o.x` 造成的：

```js
for (var i = 0; i < 5000000; i++) s += o.x;   // s 是全局 var：20,000,036 次
function f(o) { var s = 0; /* 同一循环 */ }    // s 是局部变量：            32 次
```

差三个数量级，热点全在**写全局**。根因是一处对称性缺失：读全局早就有按 slot 的缓存
（M12b 加的 `get_plain_global`），**写全局没有对应物**。`put_global` 每次把名字转成
`PropertyKey`（两次分配）、再线性扫描全局对象的整张属性表。于是循环体里 `s += 1`
每轮付一次全局查找。

修法是把读侧镜像到写侧：

* `JsObject::write_data_at(index, name, value)`，校验与读侧同一对（位置没变、仍是
  数据属性）再加一条 `writable`——写比读多一种失败方式；
* 首次走慢路径时把 slot 回填进 `global_cache`。不回填的话，**只写**的循环永远学不会：
  它的条目本来只能由同一 slot 的读来建立，而只写的循环没有读。

| | 前 | 后 |
|---|---|---|
| `global:write`（5M 次） | 1958 ms | **466 ms** |
| 对参考比值 | 0.03× | **0.13×** |
| `call:recursion` | 0.10× | 0.13×（副产物：`fib` 每层递归读写全局名字） |

**顺带发现尺子有个洞。** `object:allocate` 与 `global:read` 都用函数内局部变量，
恰好绕开被修的这条路径——所以第一次测 `object:allocate` 只快了 4%，而用
`/usr/bin/time` 跑同构但 `s` 为全局的脚本是 1.69s → 0.79s。**一个用例用局部变量，
就测不到全局变量的开销。** 新增 `global:write` 用例补上这个覆盖。

**为什么是 patch**：没有能力边界的移动，没有破坏性变更。唯一新增的 `pub` 面是
`JsObject::write_data_at`（`quickjs-pure`），纯增量——一个按索引写数据属性的方法，
既有调用方一个都不用改。这一轮**不是**零 `pub` 变化，所以不套上一版的措辞。

**test262：16488/18232（90.4%）不变，+0 / −0。** 这一轮一个语义也没动，改的是查找
路径；基线不需要重新冻结。

性能区间 **13 个用例 0.10×–0.58× → 14 个用例 0.09×–0.61×**。仍低于 0.15× 地板的是
`property:polymorphic` 0.14、`property:method-call` 0.14、`global:write` 0.14、
`call:recursion` 0.09（实测下限口径：27 次迭代、参考侧抖动比 15% 容差还大）。**NFR-2 的 0.5× 仍未达标，判据不下调**：剩下的差距在 `execute`
的 `match` 分派（自耗 39.5%），是 Rust 表达不了 computed goto 的语言级限制，不是分配
问题——这也是这轮顺手排除掉的一条路（arena 分配器在分配相关开销上的上界只有 11%，
而到 0.15× 需要 +67%）。

**一处自己造成的失误，记在这里。** 插新基线表时列序没和 `bench.sh` 的
`$(NF - 1)` 对齐，`call:loop` 298 对记录 298 被判 `REGRESSED`；同时
`verify-claims.py` 的正则要求行尾粗体，比值列没加粗使两条区间检查**静默跳过**
（26 条掉到 24 条，输出看起来还是绿的）。两处都是「检查没跑、看起来却是绿的」——
这个仓库一直在修的那类问题，这次是自己造的，已在 `fix(bench)` 提交里修掉。

## v0.14.2 — 2026-12-03

**`RegExp.prototype[Symbol.replace]` 从不调用 `exec`。**

```js
var r = /a/; r.exec = () => null;
"abc".replace(r, "X")      // 答案对（"abc"），但 exec 一次都没被调用
```

`@@matchAll` 那一版是**属性不存在**，响亮地失败；这一版是**属性在、行为错**，安静地答对
了一半的用例。`symbol_replace` 用编译好的 matcher 直接扫描，于是三件事同时错：

| 症状 | 规范要求 |
|---|---|
| 用户的 `exec` 从不被调用 | §22.2.6.11 步 11.a 是 `RegExpExec(rx, S)`，它读 `exec` **属性** |
| `lastIndex` 从不写回 | 步 11.c.iii.2.c 对空匹配写 `Set(rx, "lastIndex", nextIndex)` |
| `global`/`unicode` 读编译时的 flags | 步 10 / 11.c 是 `Get(rx, "global")` / `Get(rx, "unicode")` |

重写后按规范的**字面步序**读属性，因为用例就在断言这个顺序：`ToString(string)`(3) →
替换值的 `IsCallable`+`ToString`(5–7，所以坏的替换值在触碰正则任何属性之前就抛) →
`flags`(9) → `global`(10) → 仅全局分支读 `unicode`(11.c)。最后一条是真语义而非优化：
非全局正则配一个抛异常的 `unicode` getter **不该抛**。

顺带修掉两个同源错答案，**它们不是想出来的，是全量差分逼出来的**（第一版跑出 −2 回归）：

- **捕获来自 `LengthOfArrayLike`**，不是内部数组长度。手工 `exec` 返回的是普通对象，
  `array_length()` 答 `None`，于是所有捕获消失、该抛的 `toString` 也不抛了。
- **未参与的命名组展开成空串**，不是 `"undefined"`。`groups` 上属性**存在**但值是
  `undefined`，这是值判断不是存在判断；写错让 `"abcd"` 变成 `"undefinedcd"`。

**为什么是 patch**：这一轮**零 `pub` 变化**（`git diff v0.14.1..HEAD -- 'crates/*/src/**'`
里没有一行新增或删除的 `pub` 项），没有破坏性变更，没有能力边界移动。

**test262：16453 → 16488（90.2% → 90.4%）**，逐用例 **+35 / −0**，基线重新冻结。

门禁 `scripts/regexp-dispatch.py` 从 28 条扩到 **49 条**（+21 条 `@@replace`），并新增
`GAPS` 机制。**`@@split` 仍是已知缺口**：它同样走编译 matcher 而非
`SpeciesConstructor`+`RegExpExec`（27/44 失败），需要以 sticky 克隆为中心的另一次重写，
所以登记在案、一旦转通过就报 `STALE`，而不是留一句「以后再说」。

## v0.14.1 — 2026-12-03

**`RegExp.prototype[Symbol.matchAll]` 整个属性不存在。而 `[...s.matchAll(/x/g)]` 抛出的
`TypeError` 说的是「regexp must have the 'g' flag」——把责任指向了调用者，尽管那个正则
是 global 的。**

**为什么是 patch**：没有能力边界的移动，没有破坏性变更。唯一新增的 `pub` 面是
`Property::configurable_only`（`quickjs-pure`），纯增量。改的全是「本来该这样、实际不是」
的错答案。

一个入口后面藏着五个错答案，都不是「少了个功能」，是**安静地给出错误的答案**：

| 症状 | 根因 |
|---|---|
| `[...s.matchAll(/\d/g)]` 抛错，怪调用者 | 属性不存在；`String.prototype.matchAll` 派发失败后硬编码抛 `TypeError` |
| `"a.b".match(".")` 把 `.` 当字面量 | 三个字符串方法各有字面匹配快速路径，规范要 `RegExpCreate(P, flags)` 后 `Invoke(@@which)` |
| `"ab".match("[")` 返回 `null` 而不是 `SyntaxError` | 同上 |
| `"abc".match()` 返回 `null` 而不是 `[""]` | 同上（`undefined` 是空模式，不是字符串 `"undefined"`） |
| `"aa".match(/a/g)` 成了 `[["a"],["a"]]` | 全局分支 push 整个 exec 数组，规范要 `ToString(result[0])` |
| 用户定义的 `global` getter 被绕过 | `flags` 读内部槽，规范要逐个 `Get(R, name)` |
| `new RegExp(x)` 不跑 `@@match` getter | 用内部槽判 `IsRegExp` |

新实现照 §22.2.7.3 + §22.2.9，含 `lastIndex` 创建时读一次、`g`/`u`/`v` 从强制转换后的
flags 字符串解析、空匹配按 `AdvanceStringIndex` 前进、`%RegExpStringIteratorPrototype%`
（`@@toStringTag` 是 `{writable:false, configurable:true}`，为此才有 `configurable_only`）。
`unicodeSets` getter 之前缺失，是 flags 改属性读取后暴露的连带修复。

**test262：89.6% → 90.2%（16330 → 16453）**，逐用例 **+123 / -0**，基线重新冻结。

**这一版还补了门禁，因为它能活这么久不是偶然。** 三个 runner 都恰好绕开这一族：test262
覆盖得到但要几分钟且刻意不在 `check.sh` 里；`lang-diff.py` 跑上游 `tests/` 的文件，没有
一个把**字符串**传给 `match`；Rust 单测只覆盖「修 bug 那个人当时想到的」。新增
`scripts/regexp-dispatch.py`：28 条探针，进 `check.sh`，几秒。两条设计取舍：

- **期望值不手抄。** 每条探针的答案是参考实现自己的输出，`--record` 录进脚本；有参考构建
  时每次运行都重新求一遍并比对，对不上报 `harness:` 错。手写期望值是给 bug 准备的第二个
  住处——`bench.sh` 的记录值读到文件里第一张表、于是对所有用例都通过，就是同一类事故
  （`handoff.md` §5 的教训：「一个永远绿的检查比没有检查更糟」）。
- **门禁被反向验证过。** 故意把一条记录改错，结果变红（`exit=1`）；恢复后绿。

它当场抓到本轮唯一一个 test262 没抓到的 bug：`ToString(result[0])` 走了 lossy 的 `String`
路径，`"𠮷".match(/./g)` 的两个半代理对都变成 U+FFFD（`charCodeAt` 是 `65533,65533`
而不是 `55362,57271`）。test262 那几条只比 `length` 和 `===` 到同样构造的字符串，看不出
码元被换了内容。

## v0.14.0 — 2026-12-03

**M16 完成：宿主层在 Windows 上从「编不过」变成「有门禁」，`-d`/`--dump` 从「选项被解析
然后没人读」变成输出参考形状的内存报告。**

**为什么是 minor 而不是 patch**，两条，任一条都够：

1. **能力边界变了。** 上一版 `quickjs-host` 在 Windows 上是 40 个编译错误，`os` 模块整个
   不存在（`lib.rs` 的 `#[cfg(unix)] pub mod os`），而 NFR-8 的 CI 矩阵为此挂了两轮、没有
   任何东西会变红。这一版它在 MSVC 上编得过、跑得过，`host (windows-latest)` 是**真门禁**
   （`continue-on-error` 已删）。这不是「修了个 bug」，是「一整块平台从没有变成有」。
   同一把尺子也适用于 `-d`：它此前输出零字节，而 NFR-3 的「`-d` 统计对比」与 NFR-9 的
   「`--dump`」两条验收就挂在这个选项上，所以那两条验收一直无法执行。
2. **已发布的 crate 增加了 `pub` 面，且带一处行为变更。** 新增（无删除，全是增量）：
   `quickjs-gc` 的 `Heap::for_each_live` + `LiveVisitor`；`quickjs-pure` 的 `memory` 模块
   （`MemoryUsage`/`ClassCensus`/`compute`/`dump`）、`Context::memory_usage`/
   `dump_memory_usage`、`HostSurface` trait、`ObjectKind::variant_name` 与
   `JsObject::props_capacity`/`with_kind`。行为变更在 C ABI 那一侧：
   `JS_ComputeMemoryUsage` 的 `malloc_limit` 在「宿主没设限额」时从 `0` 改成 `-1`
   （参考的 `(size_t)-1`），因为 `0` 是「一个字节都不许分配」——两个意思印成同一个数，
   正是这个项目一直在修的那类问题。0.x 的破坏性变更按 semver 抬 minor。

**test262 数字这一版没有动**：可运行通过率仍是 **89.6%（16330/18232）**，基线文件没有重新
冻结（`docs/test262-baseline.txt.gz` 与 v0.13.1 是同一份）。本轮在 macOS/M1 Max 上实测
**16331/18232**，那 +1 是 `Array/S15.4_A1.1_T10` —— macOS 不支持 `ulimit -v`，限制静默
失效，它在这台机器上本来就 PASS（见 `handoff.md` §「测试环境」），**不是修复**。
换句话说：这一版的价值全在「让缺口显形」，不在「多通过了几条用例」。

> **发布之后追加**：`Symbol.matchAll` 整族与 `@@` 派发门禁在 **v0.14.1**，见 [CHANGELOG](CHANGELOG.md)。

八个小节，按它们解决的缺口归在一起：

| 小节 | 缺口 |
|---|---|
| Windows：宿主层这一支写完了（NFR-8） | `quickjs-host` 40 个编译错误；两处「编译得挺好、行为是错的」 |
| 构建/门禁：三处「测不了」被当成「测坏了」 | CI 首次运行红了三个 job，三个原因都是门禁在测**环境**而不是提交 |
| 测试卫生：`cargo test` 不再往源码树里写文件 | `test_std.js` 的相对路径 + 每个用例一个临时 cwd |
| `-d` / `--dump`：内存报告 | `-d` 被解析、存进 `Options`、没有任何一处读它 |
| `quickjs-host` 少五个依赖 | `tokio` 声明了六轮、一次都没被调用过 |
| `--memory-limit` 的两处 CLI 分歧 | 限额太小会 panic（退出码 101）、`--memory-limit 0` 的意思搞反 |
| 宿主层：`import "std"`/`"os"`、`std` 的导出面、`os.seek` 的 BigInt | `m9-plan.md` 立的验收基准被 `lang-diff.py` 排除掉了 |
| 门禁与 CI | NFR-8 的「CI 矩阵」此前没有 `.github/` 目录 |

下面八节是这一版的正文。

### Windows：宿主层这一支写完了（NFR-8）

`quickjs-host` 在 Windows 上曾**编译不过**（40 个错误，`rustix`/`libc`/`std::os::fd`）。
`Cargo.toml` 里声明了 `windows-sys` 而整个 `crates/` 树下对它的引用是 **0 处**，
`lib.rs` 是 `#[cfg(unix)] pub mod os;` —— 整个 `os` 模块在 Windows 上不存在。于是
NFR-8 的「CI 矩阵」挂了两轮，而没有任何东西会变红。

做法不是「把 `rustix` 换成 Windows API」，是**把平台差异收到三个点，上面全部写一次**。
新文件 `quickjs-host/src/sys.rs`：

* `errno` —— Unix 用 `rustix` 的真值（`ENOSYS` macOS 78 / Linux 38），Windows 用 **CRT 的**
  值，因为参考报的就是 CRT 的（它调 `_open`/`_read`/`_close` 读 `errno`）。而 Rust 的
  `raw_os_error` 在 Windows 上给 Win32 码（`ACCESS_DENIED`=5 而非 `EACCES`=13），
  所以有一张 `win32_to_crt` 表。少了它脚本拿 `std.Error.EACCES` 永远匹配不上 ——
  比错数字更糟：一个看起来对的错数字。
* `Handle` —— **`std::fs::File` 就是 Unix 的 `OwnedFd`，也是 Windows 的 `OwnedHandle`**，
  两边都实现 `Read`/`Write`/`Seek`。于是读、写、seek 一行平台代码都没有，而 64 位 seek
  是白送的（`SetFilePointerEx`）。只剩槽位号要自己分配（`HANDLE` 没有 `int`：`os.open`
  在 Windows 上返回本 host 的槽位，从 3 起，跳过 0/1/2），而这对脚本不可见。
* `oflag` —— `O_CREAT` 在 POSIX 是 0o100、Windows CRT 是 0x100；`O_APPEND` 0o2000 对 0x8。
  照抄 POSIX 的值会让每个传 `os.O_CREAT` 的 Windows 脚本开错东西，**静默地**。

`os` 的导出面按参考的 `_WIN32` 分支**逐函数** `cfg`，不再让整个模块消失（模块级 `cfg`
让「缺什么」不可见，而它已经不可见了两轮）。不做：`exec`/`waitpid`/`getpid`/`kill`/
`pipe`/`dup`/`dup2`、`lstat`/`symlink`/`readlink`、`SIG*` 从 17 个收成 CRT 认的 6 个、
`S_IF*` 收成 MinGW 有的 5 个。

三个在 Windows 上写错会静默的地方：**`os.setReadHandler` 不能用
`WaitForMultipleObjects`**（控制台句柄不是可等待对象，后者在它上面立刻返回且永远返回，
改用 `GetNumberOfConsoleInputEvents`）；**读只写句柄必须答 `EBADF` 而不是 `EACCES`**
（`ReadFile` 给 `ERROR_ACCESS_DENIED`，参考的 `_read` 先查自己的 `_IOREAD` 位）；
**errno 不能借道 `io::Error` 传递**（会把已经翻译过的 errno 二次翻译：`EBADF`(9) 在
Windows 是 `ERROR_INVALID_HANDLE`，落到 `_ => EIO`；现在 `Handle::read` 的返回类型是
`Result<_, i32>`，类型自己说出这是 errno）。

编译期修完之后，「对着参考的 `_WIN32` 分支逐函数走一遍」又找到两个**编译得挺好、行为是错的**：

* `std.popen` 硬写 `sh -c`。参考调 `popen(3)`，Windows CRT 的 `_popen` 走 `cmd.exe /c`，
  而出厂 Windows 的 `PATH` 里没有 `sh` —— 每次调用 `ENOENT`，函数类型检查通过、返回
  `null`、`.errno` 把错推给脚本。现在按平台选 shell。
* `os.setReadHandler` 在 Windows 上接受非 stdin 的 fd。`fds.rs` 里有个
  `ARBITRARY_FDS = cfg!(unix)`，注释说「调用方会检查」，而**没有任何代码读它**。于是
  `os.setReadHandler(3, fn)` 成功返回、handler 永不触发（事件循环只等 stdin）。现在非
  stdin 直接 `TypeError` —— **故意偏离参考**，参考在该分支上也接受任意 fd 然后永不触发，
  依赖它的脚本两个引擎上都坏，区别只在能不能知道。

这两处**都过得了 `check-windows.sh`**：编译期门禁抓不到「答错话」。

三处新门禁，全是「下次别靠人眼」：

* `scripts/check-windows.sh` 进 `check.sh`：对已安装的 Windows target 跑 clippy +
  `cargo check -D warnings`（`--all-targets`）。没有 target 时响亮跳过。
  **两遍而非一遍**，因为 CI 抓到的第一个错误在 `cargo check` 下根本不出现 ——
  宿主平台从不编译 `#[cfg(windows)]` 的代码。
* `crates/quickjs-host/tests/fs_portable.rs`：15 条，两边都跑。`quickjs-host` 原有 8 个
  集成测试**全部**是 `#![cfg(unix)]`，所以 `cargo test -p quickjs-host` 在 windows-latest
  上等于什么都没证明。它抓到两个真 bug：读只写句柄答 `EACCES`、`lstat` 对符号链接答
  `S_IFREG`。
* `sys.rs` 两条单元测试：18 个 errno 两两不同；`win32_to_crt` 的 7 个码（只跑 Windows，
  此前没有任何机器执行过这张表）。

CI 的 `host (windows-latest)` 去掉 `continue-on-error`，改成真跑
`clippy --workspace --all-targets -D warnings` + `cargo test`。

**第 3 条的验收口径（2026-12-03 改）**：`m16-plan.md` §6 要求 Windows 上跑 `test_std.js`。
按字面执行需要参考解释器，而那是 Unix C 构建；在 Windows 上编它（MinGW + winpthreads）
会把 MinGW 与 ucrt 的 libc 差异混进「逐字相同」的比较里，**判据本身就不可信**。所以改成
**文件面等价**：`test_std.js` 里不需要 oracle 的每一条断言都搬成两边都跑的 Rust 用例，
期望值用参考的答案（记录在测试里）。落地 27 条，全部在 `host (windows-latest)` 上执行：

* `tests/fs_portable.rs` 15 条（`test_os` 的文件面，未变）；
* `tests/std_file.rs` **不再是 `#![cfg(unix)]`**：10 条里 8 条两边都跑（`test_file1`/
  `test_file2`/`test_getline`，加 `FILE` 的可观测形状、`RangeError` 边界、`std.out` 的
  sink）。留在 Unix 的 `test_popen` 与 `fdopen(os.pipe())` 不是能力缺失 —— `std.popen`
  在 Windows 上跑 `cmd /c`，缺的是测试里的命令文本（`echo hello`/`exit 3` 是 `sh` 语法）。
  整文件 gating 把 `std.tmpfile`/`puts`/`getByte`/`getline`/`readAsString` 一起藏进了
  Unix，与 `lib.rs` 的模块级 `#[cfg(unix)]` 是同一类错，只是小一号。
* `tests/std_portable.rs` 4 条（新）：`test_printf` 的 15 个格式串（含 `%e`/`%g`/负 `*`
  宽度/`%5.2s`）与 `test_ext_json` 的扩展方言，外加「扩展方言不污染 `JSON.parse`」。
  这两处此前只有 `lang-diff.py` 在测，也就是只在有参考解释器的机器上测。

分拣标准与理由全文在 `docs/m16-plan.md` §9.1；27 条的数字记在
`docs/test262-status.md` §4.38。

### 构建/门禁：三处「测不了」被当成「测坏了」

CI 首次运行红了三个 job，三个原因不同，共同点是**门禁在测环境而不是提交**：

* `scripts/m15-capi.sh` 无参数那条（`cmd_accept`）在缺 oracle 时 `die`，而 CI 里
  `oracle/` 永远不存在（构建产物，不提交）。上一轮只把 `--abi` 改成跳过，漏了它。
  现在 `need_reference` 统一：**缺参考就响亮跳过，参考在但缺 `--baseline` 才报错** ——
  前者这台机器产不出 baseline，后者是开发者疏漏。
* `verify-claims.py` 把「disassembly 测试跳过了」当成「字节码数字错了」。字节码那几行是
  唯一**跑**出来数的，需要参考的 `qjsc-dump`。现在同样分开：缺参考则跳过并打印
  `SKIPPED: bytecode rows need …`，其余 17 个数字照查；参考在但没产出 counts 仍是错误
  （那意味着计数器本身坏了）。
* `check.sh` 新增一步：`M15_PLATFORM=linux ORACLE=/nonexistent` 跑 `m15-capi.sh` 全部四种
  模式，每种必须 exit 0。**这测的是策略，不是功能。** 加了它之后这类 bug 在开发机上就能
  发现，不用等 CI —— 平台守卫在 macOS 上会先触发，坏掉的守卫根本执行不到。

### 测试卫生：`cargo test` 不再往源码树里写文件

`tests/test_std.js` 的 `test_os()` 用相对路径建 `test_tmp_dir/tmp_file.txt` 和
`test_tmp_dir/test_link`，而 `quickjs-conformance` 的 `script_cases` 把该文件收进了语料，
测试进程 cwd 又是 crate 根。于是每次 `cargo test` 都在 `crates/quickjs-cli/` 里长出一个
目录（含一个符号链接和一个 mtime 1970 的文件，后者是 `os.utimes` 设的），`git status`
一直脏，而 `git add -A` 会把它一起提交。

现在 `Harness::run`/`self_check` 给**每个用例**一个临时工作目录，两个引擎都在里面跑
（共用同一个目录是保持比较公平的关键：用例读回自己刚写的东西时两边看到同一份），跑完删掉。
修的是这一整类，不是这一个名字。

### `-d` / `--dump`：内存报告

`-d` 从 v0.13.1 之前就一直被解析、存进 `Options`、然后**没有任何一处读它**，所以 `qjs -d`
输出零字节。这不只是少个调试开关：NFR-3 的「`-d` 统计对比」与 NFR-9 的「`--dump`」都把验收
挂在这个选项上，而那两条验收因此一直无法执行。

现在它输出参考形状的报告（`memory allocated` / `strings` / `objects` / `  properties` /
`  shapes` / `bytecode functions` / `  bytecode` / `C functions` / `arrays` / `  fast arrays` /
`  elements` / `binary objects`），并且 `JS_ComputeMemoryUsage` 从「填两个字段、其余为 0」
变成填全部字段——两边调同一个渲染函数，不会漂。

**做法是量，不是记。** 加计数器意味着在两百个定义属性、压元素的地方各写一句，漏一句就是
静默错数——这正是 `Heap::measure_used` 拒绝维护运行总量的理由。所以 `quickjs-gc` 的 `Header`
多了一个 `visit_fn`（每盒 8 字节），`Heap::for_each_live` 把每个活动盒子以 `&dyn Any` 交出
来，`quickjs-pure/src/memory.rs` downcast 后累加。参考的 `JS_ComputeMemoryUsage` 同样是
遍历（`gc_obj_list` 按 `gc_obj_type` 分派），所以这是同一个设计。

两处刻意留白，都写在报告里而不是闷着：`shapes` 恒 0（本引擎没有隐藏类共享，渲染成
`(not modelled)`），`atoms` 不印（属性键是普通字符串）。

第一次能对比了（空 realm）：`memory allocated` 518737 B 对参考 175872 B，其中
**属性表一项就占 248320 B（48%）**——一个属性槽在这里 80 字节，参考约 9 字节，因为参考把
939 个属性塞进 120 个共享 shape 里。缺的 `shapes` 就是这 29.6× 的原因，要动就是动对象模型。`-q -d` 的 instantiation 计时也实现了
（参考 `qjs.c` 的 `empty_run && dump_memory` 分支，100 次取最优）。

### `quickjs-host` 少五个依赖

`tokio` 从 M9 起就声明在 `quickjs-host` 里，**一次都没被调用过**——事件循环的就绪等待最终是
`rustix::event::poll`，即 `poll(2)` 本身。它连同 `bytes`/`mio`/`socket2`/`pin-project-lite`
一起删了，`cargo tree -p quickjs-host` 现在只剩 6 行（`libc`、`rustix` 及其
`bitflags`/`errno`/`linux-raw-sys`）。对嵌入者（NFR-11）是实打实的收益，对构建则是不再每次
都印一行 `unused_dependencies`。`NFR-7` 的白名单同步收窄。

### `--memory-limit` 的两处 CLI 分歧

`-d` 和内存限额一碰就露出来的两条，都是照着 `qjs.c` 改的：

* `--memory-limit 100000 -e 1` **panic，退出码 101**。`from_async::install` 里那句「装不上
  就是引擎 bug」的 `panic!` 是对的，但「限额太小、装不下 realm」不是 bug 而是配置，所以
  现在按 `qjs.c` 里 `JS_NewCustomContext` 返回 NULL 那条路走：`qjs: cannot allocate JS
  context`，退出 2。判据是 `Heap::over_limit()` —— 引擎把分配拒绝折成可捕获的
  `InternalError`，没有 NULL 可以看。
* `--memory-limit 0` 原来被当作「一个字节都不给」。C API 那边 0 确实是这个意思，但 `qjs.c`
  有 `if (memory_limit != 0)` 守卫，在 CLI 层它就是「不改默认值」。现在两个意思各自归位
  （`--stack-size 0` 同一条守卫，一并改）。报告表头因此把「没设」印成 `-1`、「设成 0」
  印成 `0` —— 差一字节的两个状态不能印成同一个数。

### 宿主层：`import "std"`/`"os"`、`std` 的导出面、`os.seek` 的 BigInt

四条从 v0.13.1 起就登记在 `docs/test262-status.md` §4.37 的宿主层缺口，修了两条半：

* **`import * as std from "std"` / `"os"`** —— 之前只有 `set_global` 装的全局变量，
  模块名根本没注册，所以 import 走「按路径 dlopen」那条路必然报
  `could not load module filename 'std' as shared library`。现在 `load_native` 认这两个
  名字，且与全局对象共用**同一份** `exports()` 列表，两个面不可能再漂移。
* **`std` 的导出面** —— 真正缺的只有 `Error`（errno 常量对象）与 `urlGet`
  （照参考的做法跑 `curl -s -i --`，不引入 TLS 依赖）；`in`/`out`/`err` 之前是
  `define_hidden`，现在可枚举（参考那边它们是模块导出，天然可枚举）。顺带删掉
  `os.SEEK_*` 三个多余导出——参考只在 `std` 里有。
* **`os.seek` 的 BigInt** —— `js_os_seek` 先 `JS_IsBigInt` 记住方向，返回类型跟着输入走；
  我们走 `to_number()`，BigInt 折成 0。现在 `os.seek(fd, BigInt(6), 0)` 答 `6n`，
  失败值也保持类型（`-22n`），且 `whence` 不在 0/1/2 时按 `EINVAL` 处理，
  而不再默默当成 `SEEK_END`（那是错答案，不是错误）。

为此 `quickjs-pure` 新增 `HostSurface` trait：模块加载器只拿得到 `&mut Interp`，而装宿主
模块需要 `new_host_function_value`/`define_hidden`/`global` 这些原本只有 `Context` 有的操作
（`Context` 拥有 `Interp`，反向构造不出来）。宿主模块代码因此只有一份，`Context` 与
`Interp` 各实现 trait 一次。

验收：上游 `tests/test_std.js` 从 `lang-diff.py` 的排除表移进被测表，**11/12 通过**
（余下 `test_print_value` 是参考自己也失败的用例）；`scripts/host-gaps.py` 进 `check.sh`。

### 门禁与 CI

* `.github/workflows/ci.yml`：`engine` 三平台跑引擎 crate 测试、`host` 两平台跑完整
  `check.sh`、`windows-host` 跑 Windows 编译。NFR-8 的「CI 矩阵」到这里才有第一个实现。
  **这一节记的是它刚建起来的样子**：那时 `windows-host` 带 `continue-on-error`（已知必红），
  同一版后段它被去掉、改名成 `host (windows-latest)` 并成了真门禁——见上面「Windows：宿主层
  这一支写完了」的末尾。
* `scripts/host-gaps.py`：宿主层的探针（`-d` 修完后是 10 个 `must`、0 个 gap），
  一条登记过的缺口开始通过就算失败，逼人回来改表。
* `scripts/m15-capi.sh` 在非 ELF 平台上响亮跳过。此前它在 macOS 上 `exit 2`
  （`libquickjs.so` 在那边叫 `.dylib`），所以**这台机器的 `check.sh` 从来不是绿的**。

## v0.13.1 — 2026-12-02

**patch 版本：无 API 变化，只有一致性与缺陷修复。** test262 可运行通过率
**88.2% → 89.6%（15720 → 16330 / 18232）**，逐用例 **+612 / -2**。
这个数字不能与 88.2% 直接相减着讲——分母从 17823 涨到 18232，因为
`resizable-arraybuffer` 不再按 feature 跳过，409 条原本「跑不通」的用例进入了可运行集合；
可比的是逐用例差分：+411（§4.34）+153（§4.35）+48（§4.36）= +612。
那 2 条「回归」是 `Array/prototype/push/set-length-array-{is-frozen,length-is-non-writable}`，
**在 v0.13.0 的 HEAD 上同样失败**（stash 掉工作区重编译验证过）：`push` 的稠密快路径
不查原型链上的元素 setter。属既有缺陷，逐条解释见 `docs/test262-status.md` §4.34 末。

三批改动都在同一个根因家族里：**`TypedArray` 是缓冲区上的一扇窗，而代码把它当普通数组**。

### `Array.prototype` 在 typed array 上：写回 receiver，迭代先 `HasProperty`（+48 例）

`reverse`/`splice`/`sort` 原来先把接收者复制一份，再读写那个副本。对普通数组
`receiver_copy` 恰好返回接收者本身，所以看不出问题；对 typed array 它返回一个新数组，
于是 `Array.prototype.reverse.call(new Uint8Array([1,2,3,4]))` 改的是一个马上就丢掉的
临时数组。现在读仍走副本（保留「过长 array-like 拒掉」「字符串接收者只读」两条既有语义），
写走接收者。

**只改这个不够**：`store_or_throw` 走的是 `array_store`，那只是往稠密向量里塞值，
对 typed array 会「成功」而什么也没写。它现在先看对象是不是异质对象或代理，是就走真正的
`[[Set]]`；顺带把 `Value::Hole` 从「一个要写进去的值」改成「一个要 `[[Delete]]` 的索引」。

迭代方法（`every`/`some`/`map`/`filter`/`reduce`/`reduceRight`）原来各自手写循环、直接
`[[Get]]`。规范是 `HasProperty` 之后才 `Get`，而这两件事在 typed array 上分叉：一个缓冲区
收缩后再也覆盖不到的规范数字索引，`[[HasProperty]]` 答 **absent**（§10.4.5.4 只看
`IsValidIntegerIndex`，不走原型链），`[[Get]]` 答 **`undefined`**（§10.4.5.8）。所以
`every` 必须**跳过**它而不是把 `undefined` 交给回调。`includes` 与 `find` **故意不加**：
规范对它们说的是 `Get`，加了会让 `[,,].includes(undefined)` 从 `true` 变 `false`。

`reduce` 还多一层：它原来先把所有存在的元素收集成 `Vec` 再开始回调，于是回调里那次
`resize` 对本次遍历完全不可见。改成逐个索引取，上一个回调返回之后才问下一个。

数字：`Array` 2876 → **2920/3067（95.2%）**，`TypedArray` 1369 → **1372/1446（94.9%）**。

### `TypedArray` 的每一次参数转换都会跑脚本（+153 例）

`at`/`fill`/`with`/`slice`/`subarray`/`copyWithin` 里九处读参数的 `to_number()` 全部换成
真正的 `ToIntegerOrInfinity`。`Value::to_number()` 对对象答 `NaN` 且**不调用 `valueOf`**，
所以「转换时 resize 缓冲区」这件事在这些方法里从来没发生过，一整族
`coerced-*`／`return-abrupt-from-*` 用例测的是一个没发生的事件。

转换之后还认不认旧长度，六个方法各不相同且都正确，逐条写在 `docs/test262-status.md` §4.35
的对照表里。最反直觉的是 `copyWithin`：`count` 的源端用**新**长度、目标端用**旧**长度，
两条方向相反的用例把它钉死。`slice` 复制的是**字节**而不是元素——结果块零填充，
复制不到的位置保持 0；改成逐元素 `Get`+`Set` 会让 `undefined` 变成 `NaN`。
`subarray` 改为经由构造函数生成，好让「按旧长度算出的长度对新缓冲区过长」由构造函数报
`RangeError`，并保留 `[[ByteOffset]]` 槽（越界视图的访问器答 0，槽里仍是原值）。

### 顺带修掉四处，都不在 `TypedArray` 里

- `Object.prototype.toLocaleString` 曾被装成 `toString` 的第二个名字。规范说它答
  `this.toString()`，所以 `"".toLocaleString()` 是 `""`、`{toString(){return "x"}}` 是 `"x"`。
- `Reflect.set` 丢掉了第四个参数 receiver。
- `in` 与 `Reflect.ownKeys` 没走整数索引对象的规则：`[[HasProperty]]` 对规范数字索引
  只看 `IsValidIntegerIndex`（不走原型链），`[[OwnPropertyKeys]]` 先给 `0..len-1`。
- typed array 的索引写入不区分 receiver：receiver 是自己时先转换再问有效性，
  是别人时无效索引直接答 `true` 且不转换；这条路径不经过 `OrdinarySet`，
  所以原型链上的 setter 不能跑。

### resizable `ArrayBuffer` 的视图语义（M8 最后一个挂着的）

上一版只补到 `test_bjson.js` 需要的那一层，视图仍是一个构造时钉死的字节区间。现在
「视图多长」是视图每次重新问缓冲区的量：

- `ViewLength::{Fixed(n), Tracking}` 挂在 `TypedArray`/`DataView` 上。无长度参数 + 可调缓冲区
  → `Tracking`，长度每次重算；给了长度或缓冲区不可调 → `Fixed`。
- `view_geometry` 是 `IsTypedArrayOutOfBounds`/`TypedArrayLength`/`TypedArrayByteOffset`
  的唯一实现（typed array 与 `DataView` 只差一个 unit）。越界一律答 `(0, 0, true)`。
- `ValidateTypedArray` 现在也拒绝**越界**视图，而不只是分离的——两者都报 `length 0`，
  靠 geometry 的 `out_of_bounds` 位区分，因为「缓冲区末尾的合法空视图」必须不抛。
- 迭代方法改成一个 `Elements` 逐步 `Get`（`len` 开头取一次，元素走到哪读到哪）；
  快照会让 `every/callbackfn-resize` 看到 `[0,0,0]` 而不是 `[0,0,undefined]`。
  `indexOf`/`lastIndexOf`/`includes` 另走 `HasProperty`，越界即跳过。
- `subarray` 只在源为 `Tracking` **且 `end` 省略**时继续 `Tracking`。
- `DataView` 的 `get`/`set`：**越界是 `TypeError`、索引超范围才是 `RangeError`**。
- `transfer(newLength)` 保留可调性，新增 `transferToFixedLength` 与 `detached`。
- `ArrayBuffer` 构造器的校验顺序被两条反方向的用例钉住：`maxByteLength` 的比较在
  `OrdinaryCreateFromConstructor` 之前，数据块的分配在它之后。为此改用 `new_native_ctor`。

### 非 `u` 正则按 UTF-16 码元匹配

匹配器的输入一直是码点，而「单位」其实由 flags 决定：没有 `u`/`v` 时模式是**码元**序列
（`/^.$/` 不匹配 U+10300，`/(?:😀)+/` 的 `+` 绑在低代理项上，`[😀]` 是两码元类，
`/[😀-😁]/` 是 `SyntaxError`）。修法是把这个单位定义清楚：模式侧在编译前把星面字符展开成
`\uXXXX`（量词绑定与字符类成员都是解析期决定的），输入侧由 `Regex::per_code_unit()` 告知，
`builtins/regexp.rs` 用一个 `MatchInput` 统一四个调用点的码元/码点映射（`split` 原来那份
整个缺了）。

case folding 同时按方言分叉：非 Unicode 按大写折叠并拒绝「非 ASCII 折进 ASCII」
（`/\u017F/i` 不匹配 `s`），Unicode 按简单 case fold（`ſ→s`、`K→k` 两个码点就够覆盖
ASCII 跨越）。`regexp-modifiers` 因此 **70/70** 全绿（含 5 条点号按码元、2 条 `\w` 的 orbit
以及它的全部负向用例）。

### 一个被「RAB 缺口」藏起来的编译 bug

`{ function g(){} }` 里的 `g` 在块内也是 `undefined`：`emit_scope_enter` 用
`std::mem::take` 把整张 `hoisted` 列表取空，只保留本块的条目，其余全丢。于是任何
「先进入外层作用域、再进入内层块」的形状都会静默丢掉内层块的函数声明。test262 里最典型的
形状是 `for (const ctor of ctors) { function f(){} … }`——一整族 `resizable-arraybuffer`
用例都死在 `callback is not a function` 上，上一版把它们记成了「视图语义缺失」。

## v0.13.0 — 2026-12-02

**test262 可运行通过率 85.1% → 88.2%（15173 → 15720 / 17823），逐用例差分 +547 / -0。**
这一轮的六个根因都是"失败聚类"里排在最前面的形状，各自一个提交，各自可独立复现。

### `Symbol.species` 与派生实例（+240 例）

八个内建构造器上**一个 `Symbol.species` 都没有**（`Object.getOwnPropertyDescriptor(Array,
Symbol.species)` 是 `undefined`），84 条用例直接因此失败，还有一批是"间接"的：`Array` 子类
`class A extends Array {}` 的 `new A(3)` 根本不是 `A`。

现在：访问器答 `this`（`install_species_accessor`）；`Array` 构造器按 `new.target` 建实例；
`slice`/`splice`/`concat`/`map`/`filter`/`flat`/`flatMap` 走 `ArraySpeciesCreate`；
`Array.from`/`of` 走 `this`。三个容易做反的细节写在代码注释里：species 要在回调循环**之前**建、
写元素要用 `CreateDataPropertyOrThrow` 而不是 `Set`、`toReversed`/`toSorted`/`toSpliced`/`with`
**不看** species（它们是 `ArrayCreate`）。

### `NewPromiseCapability(C)`（Promise 组 372 → 46 条失败）

`Promise.all` 忽略 `this`，`Promise.all(false)` 还**同步抛出**而不是返回一个已 reject 的 promise
——`IfAbruptRejectPromise` 的意义就是让 `Promise.all(x).catch(…)` 成立。

现在 `Promise.all/allSettled/any/race/try/resolve/reject/then/catch/finally` 全部按 `this` 走：
- `NewPromiseCapability(C)` 会 `new C(executor)`，executor 二次调用的判据是"槽里是否已非 undefined"
  而不是调用次数（`executor()` 之后 `executor(f, g)` 是合法的）；
- `GetPromiseResolve` 只读一次 `C.resolve`，迭代中出错先 `IteratorClose` 再 reject；
- `then` 走 `SpeciesConstructor`，用户 handler 必须挂在 capability 的 shim 上——直接交给
  `PerformPromiseThen` 会去结算引擎自己的 derived promise，链子永远不落定；
- `catch`/`finally` 是 `Invoke(this, "then")`（先读属性）；
- 每个元素一个 `alreadyCalled`，thenable 同步调两次 handler 时第二次是空操作；
- `Promise.any` 的拒绝带 `errors` 数组。

### `ArrayBuffer.isView`

§25.1.3.1 看的是 `[[ViewedArrayBuffer]]` 槽，所以它必须对"代理了类型化数组的代理"答 `false`。
判定放在 `JsObject::is_array_buffer_view`，一处定义这条规则。

### 被吞掉的 abrupt completion

- `entries`/`keys`/`values` 把 `ToObject(this)` 推迟到第一次 `next`，于是
  `Array.prototype.entries.call(undefined)` 返回了一个能用的迭代器；
- `copyWithin` 用 `[[Get]] != undefined` 判断存在性，而规范问的是 `HasProperty`——代理对缺失元素
  答 `undefined` 不等于存在，那条路径要走 `DeletePropertyOrThrow`；
- `fill` 写的是拷贝而不是接收者，两个边界走 `Number` 而不是 `ToIntegerOrInfinity`，于是
  `fill(1, Symbol())` 是 `NaN` 而不是 `TypeError`；
- `push`/`pop`/`shift`/`unshift` 是"拷一份再改拷贝"：`push.call({length:0}, 1)` 什么也没写，
  `length` 超过拷贝上限时抛的还是 `RangeError`。四个都改成按 `Get`/`Set`/`DeletePropertyOrThrow`
  直接改接收者；
- `OrdinaryDefineOwnProperty` 没查可扩展性（§10.1.6.3 step 2.a）。`Object.defineProperty` 的入口
  查了，内部走 `CreateDataPropertyOrThrow` 的路径没查。

### `(?ims-ims:…)` 正则修饰符（ES2025）

匹配器现在把"生效 flags"作为递归参数传下去，而不是读 `self.flags`：`(?i:…)` 只改组内内容，
continuation 由外层构建并捕获外层 flags，所以"不影响组外分支"自然成立。63 条用例 54 条转正，
剩下 7 条是两条已登记的表示层缺口（见 `docs/test262-status.md` 第 4.33 节末）。

顺带对齐两处：`(?-:a)` 是对 early error 的；**`` 的 `WordCharacters` 是 63 个 ASCII 字符加它们在
`i` 下的折叠 orbit**，不是 `char::is_alphanumeric()`——原来 `//.test("é")` 我们答 `true`、参考答
`false`，而且和同文件里按 ASCII 实现的 `\w` 自相矛盾。

### `for (const x of …)` 每次迭代一个新绑定

`for (const x of [1,2,3]) fs.push(() => x)` 打印 `3,3,3`。§14.7.5.6 的
`CreatePerIterationEnvironment` 复用 C 式 `for` 已有的 `CloseCaptured`（换一个装着当前值的引用
单元），位置是循环体**末尾**——放在开头的话闭包指向的单元会被下一轮 `put_loc` 改写，得回
`2,3,3`。`for-of`/`for-in`/解构/`continue`/`break`/生成器内都已验证；`var` 头不变。

### 一个"接受了但被忽略"的选项，和一条测量口径

`--no-unhandled-rejection` 从 CLI 存在起就只被解析、从没被读过。参考实现把它当 **context** 属性
（`eval` 自己就把未处理的 rejection 变成错误，在事件循环里判断已经太晚），现在语义一致：
同一个脚本两边的退出码相同。

同时纠正**尺子**：test262 的 runner 现在用 `--no-unhandled-rejection` 跑。INTERPRETING.md 判的是
"代码有没有抛异常"，不是宿主怎么报告游离的 rejection（`d8` 根本不报告）。不纠正的话，`Promise`
实现越正确分数越低——正确的 `IfAbruptRejectPromise` 真的会留下没人接的 rejection。

### 一个性能回归，被门禁抓住

`fill` 改写成 `[[Set]]` 之后，每个元素都走通用属性 setter（字符串键、原型链、代理检查），
`new Array(64 << 20).fill(0)` 从不到 1 秒变成 **16 秒**，`m15-capi --embed` 的 120 秒上限因此超时。
`write_element` 补了一条元素向量快路径（前提写在注释里：元素向量仍是权威）。回到 1.2 秒。

---

**以下四组改动自 v0.12.0 起一直挂在"未发布"里，这次随 0.13.0 一起发布。**

### `String.prototype.replaceAll`，与一份共用的 `GetSubstitution`

**`String.prototype.replaceAll`，以及 `$` 展开的一份共用实现。**

`replaceAll` 此前整个不存在（`String.prototype` 上没有这个属性），45 条 test262 全红，**现在 45/45**。
同时把 `replace` 与 `RegExp.prototype[Symbol.replace]` 的 `$` 展开抽成同一份 `GetSubstitution`
（`crates/quickjs-pure/src/builtins/substitution.rs`），`String/prototype/replace` 由基线 41/55 到
**55/55**。

### 三条容易踩的规则

`GetSubstitution`（§22.1.3.19.1）只有五种 `$` 序列，但其中两条的方向与直觉相反，第三条是
"按码元还是按码点"：

1. **`$n` 指向不存在的组时是字面文本。** `"a".replace("a", "$1")` 是 `"$1"`，因为字符串模式没有组；
   `"a".replace(/(a)/, "$2")` 也是 `"$2"`。`$12` 在只有 2 个组时退回 `$1` + 字面 `2`，不是 `$12`。
2. **`$<name>` 指向不存在的名字时是空串，不是字面文本。** 那是 groups 对象上一个缺失属性的
   `ToString`。但**模式完全没有命名组**时 `$<` 是字面两字符——两者规则不同，所以
   `Substitution::names` 用 `None` 表示"没有命名组"，`Some(&[])` 表示"有命名组但一个都匹配不上"。
3. **全部按 UTF-16 码元。** `"🐱".replaceAll("", "-")` 是 `"-\uD83D-\uDC31-"`（5 个），因为空模式在每个
   码元位置各插入一次，代理对的两半是分开的插入点。同理 `"🐱"` 里**确实**含有孤立高代理
   `"\uD83D"`。此前正则一侧按码点算，函数替换收到的 `position` 也是码点偏移，两处一起改成码元。

### `replace` 的顺序错误，不只是 `$` 展开残

`replace` 原先第一步就 `ToString(this)`，再查 `@@replace`。规范是：
`RequireObjectCoercible(this)` → `IsRegExp` 与 `g` 检查 → `GetMethod(@@replace)` → **然后**才
`ToString(this)`、`ToString(searchValue)`、`ToString(replaceValue)`。顺序是可观测的
（`searchValue-tostring-abrupt.js`、`searchValue-replacer-before-tostring.js` 逐条数），所以接收者
被毒化时抛的错来自错误的那一步。`replaceAll` 与 `replace` 现在共用一个 `replace_shared`，`every`
只决定两件事：`RegExp` 没有 `g` 是 `TypeError`，以及搜索循环。

### 顺带修掉的四个缺陷（都是 replaceAll 的用例逼出来的）

| 缺陷 | 症状 |
|---|---|
| 类的计算键方法 | `class C { [k]() {} }` 让 `C` 变成 `undefined` |
| 计算键方法的 `[[HomeObject]]` | `[k]() { super.m() }` 抛"cannot read property of null" |
| 尾位置的展开调用 | `return super.m(...a)` 编译期报"this expression form is not supported" |
| `RegExp(pattern, flags)` 的 flags | `new RegExp(undefined, "g")` 丢掉了 flags |

前两个是同一处相邻代码：`define_method_computed` 弹 `function, key, object`，而编译器先 `fclosure`
再 `Swap` 后求键，于是原型落到了闭包下面——方法定义到了构造函数上，原型自己丢了。改成**先求键再
生成闭包**（这也是规范的求值顺序：先元素名、后元素函数），并在解释器里补上与 `define_method` 相同的
`set_home_object`。

第三个是优化与语法的冲突：`tail_call` 逐个从栈上取实参，而 `f(...xs)` 是先建数组再 `apply`，所以
尾位置没有展开调用的形式。判据放在 `expr_if_tail_call` 的最前面（发出任何指令之前），返回 `false`
让它退回普通调用——语义正确，代价是少省一帧。

第四个让 `"asdf".replace(new RegExp(x, "g"), "1")` 只替换一次（`replace/S15.5.4.11_A1_T17`）。
顺着这条线还发现 `RegExpAlloc` 用的是**固定的** `%RegExp.prototype%` 而不是 `new.target.prototype`，
于是 `class RE extends RegExp` 的 `super()` 造出的是普通 `RegExp`，子类覆写的 `@@replace` 永远不被
调用——这正是 `replaceAll` 剩余两条用例的根因。现在拆成 `allocate`（`OrdinaryCreateFromConstructor`）
+ `initialise`，两条用例跟着绿。

### 验收

```
String/prototype/replaceAll   45/45  (100.0%)   ← 0/45
String/prototype/replace      55/55  (100.0%)   ← 基线 41/55
全量 built-ins                15173/17823 runnable (85.1%)，本轮 +101 例、回归 0 例
```

新增 Rust 用例 8 个（`crates/quickjs-pure/tests/builtins.rs`）：空模式与代理对拆分、无 `g` 抛
`TypeError` 且**在转换之前**、`IsRegExp` 走 `@@match`、`@@replace` 分派与参数个数、四种 `$` 展开 +
正则的分组规则、函数替换的调用次数与码元偏移、`RegExp` 构造器的 flags 与子类原型、类计算键。

**一条环境性"回归"，不是本轮引入的**：`Array/S15.4_A1.1_T10` 在 Linux 上 abort
（`memory allocation of 536870912 bytes failed`）。它把 32 次幂的数组下标一个个存进去，第 25 次
（下标 `2^25-2`）让稠密元素向量要 512MiB，而 test262 runner 给每个进程 `ulimit -v 512MiB`。同一个
测试在**基线提交 `f4c95f9` 上同样 abort**（已用 worktree 复现），入库基线里的 PASS 是在
`ulimit -v` 不生效的机器（macOS 不支持该选项，`2>/dev/null || true` 把失败吞了）上记的。根因是
早已登记的表示层缺口——数组没有稀疏表示，`2^26` 以内一律稠密——不是这一轮的改动。

**Unicode 归一化：`String.prototype.normalize` 与两种 well-formedness 方法。**

`normalize` 此前是整个缺失的——`String.prototype` 上根本没有这个属性，14 条 test262 全红。
这次按 UAX #15 实现了四种形式，并把 `isWellFormed`/`toWellFormed` 一并补上（FR-8 同一句里
列出的三个方法）。

### 数据从哪来

`scripts/gen-normalize-tables.py` 读 UCD 的两份文件，生成 7329 行表：

| 表 | 来源 | 规模 |
|---|---|---|
| 规范分解 / 兼容分解 | `UnicodeData.txt` 第 5 字段 | 2081 / 3833 条 |
| 规范组合类 | `UnicodeData.txt` 第 3 字段 | 968 个码点 → **403 个区间** |
| 主组合对 | **推导**：长度为 2 的规范分解，减去 `Full_Composition_Exclusion` | 961 条 |
| Hangul | 无（算术式） | 11172 个音节不需要表 |

两个刻意的选择：

- **单步映射，不存闭包。** `UnicodeData.txt` 怎么写就怎么存，展开成闭包是算法的活。表里存闭包
  等于在数据之外引入一条推导规则，规则错了表还是"对"的。
- **不读 `CompositionExclusions.txt`。** `DerivedNormalizationProps.txt` 的
  `Full_Composition_Exclusion` 是同一集合加上 UAX #15 要求的脚本特定排除和单例排除，严格更全。

### 三个只有对着数据才会发现的问题

1. **ASCII 不变性是个假设，所以让生成器断言它。** 快路径对全 ASCII 串直接返回，依据是"ASCII
   码点不分解、无组合类、两个 ASCII 码点不组合"。第一版断言写错成"组合对任一成员是 ASCII 就报错"，
   于是 `(U+0041, U+0300)` 也被判违规——但那对 ASCII 输入无害，因为输入里根本不可能出现 `U+0300`。
   正确的条件是**两端都是 ASCII**。
2. **`isWellFormed` 不能按码元判断。** 一个合法代理对在码元上是两个 `0xD800..0xDFFF`，按码元
   替换会把每个星面字符的字节都改成 U+FFFD。必须走 `code_point_values`：合法对是一个码点。
3. **`JSON.parse` 那个 harness 的坑不是引擎的。** 生成的是数组**字面量**，`JSON.parse(...)` 会先
   把它 stringify 成 `"44,7690,…"` 再解析，报错信息（一串裸数字）看起来像数据坏了。JSON 是 JS
   的子集，直接赋值即可。

### 验收

Unicode 官方的 `NormalizationTest.txt`，20034 行 × 20 条断言 = **400680 条，全过**。同一 harness
也跑 node（ICU）：也是 0 失败——这是为了证明 harness 本身，一个把数据编码错的 harness 会让坏引擎
看起来是干净的。脚本 `scripts/normalize-conformance.py`，首次使用自动下载并缓存，不进
`check.sh`（理由与 `test262.sh` 相同：数据来自仓库外）。

### 顺带修掉：`padStart`/`padEnd` 的四个缺陷

跑 test262 时 `padStart/normal-operation` 报"回归"，深挖后发现是**上一轮修字面量后暴露的真 bug**：
`pad` 用 `String::from_utf16_lossy` 截断填充串，把截断处的孤立高代理变成 U+FFFD。此前这条用例是
**两个错误互相抵消**才通过的——期望值里的孤立代理也被词法器丢成了 U+FFFD。

同一个函数里还有三个独立缺陷，一起改对：`length` 元数据是 2（应为 1）、`maxLength` 没走
`ToNumber`（对象参数被当 NaN → 不填充）、`fillString` 没走 `ToString`（Symbol 该抛 TypeError）。
`padStart`/`padEnd` 因此 22/26 → 26/26。

### 顺带修掉：数组元素描述符被稠密存储快路径绕过

尾数上跑全量 test262 时出现 5 条回归，根因不在字符串侧：

```js
var a = [];
Object.defineProperty(a, "0", { get(){ return 7; }, set(v){} });
a[0] = 13;          // 直接写进了元素向量，访问器被一个数据属性盖掉
```

`array_store` 先看 `elements_writable()`，为真就直接写元素向量——只有当整个对象被 `Object.freeze`
时它才会去查属性表。所以**任何**逐元素描述符都被无视：访问器、`writable: false` 都一样。
字符串键 `a["0"] = 13` 走的是另一条路，一直是对的，这也是它没被发现的原因。

修法是给数组加一个 `element_descriptors` 标记：元素一旦以非默认属性落进属性表就置位，此后
`array_store` 与 `fast_array_set` 都退到慢路径（慢路径本来就会调 setter、按严格模式抛错）。标记
永不回退——`delete` 只留洞、不留属性，让标记回 false 就得重新证明属性表是干净的。热路径只多读一个
bool，`array:indexed` 仍是 0.26×。顺带修了 `array_store` 用 `element_is_locked`（要求"既不可写
**又**不可配置"）判断存储，而存储只需要"不可写"。

## v0.12.0 — 2026-12-02

**M15 完成：C ABI 兼容层可以替代 `libquickjs.so`，`quickjs-capi` 首次发布。**

这一版的主题是一个可验证的结论：把参考实现的 `quickjs.h` 放进 C 编译器、把我们的
`libquickjs.so` 放进链接器，程序的行为与链接参考实现时逐字节相同。四条证据互不重叠：

| 证据 | 是什么 | 结论 |
|---|---|---|
| 三个验收驱动 | `tests/bjson.c`/`examples/fib.c`/`examples/point.c` 编成 `.so`，被我们的 `qjs -m` 加载 | stdout/stderr/退出码与参考**逐字节一致** |
| `--exports` | 我们的 `nm -D` 与参考的逐名比对 | 参考导出的 **211** 个符号全在（另有 11 个 `js_*` 分配器与 `JS_IsException`，共 **223** 个） |
| `--embed` | `tests/c/embed.c`：不经过 `qjs`、自己建 runtime/context/限额/中断 | 两套库各编一遍，输出**逐字节一致** |
| `--abi` | 一个 C 文件用参考 `quickjs.h` 编译、链接我们的 `.so` | 位兼容：`static inline` 的 `JS_DupValue` 直接写 `payload - 4` |

### 223 个符号，逐条写在表里

`crates/quickjs-capi/tests/symbols.rs` 是一张 **223 行**的字面表：每个符号一行判定
（`yes`/`partly`/`no`）加一句行为说明，并有一条测试拿参考实现自己的 `nm -D` 输出双向比对——
**加了符号不写表会失败，表里的条目没有对应符号也会失败**。当前分布：**194 一致 / 17 部分 /
12 在位但拒绝**。拒绝的 12 个都有具体理由（没有 `Intl`、没有 `Temporal`、没有
`SharedArrayBuffer`、没有不可变 `ArrayBuffer`、不能替换每运行时分配器……），写在
`crates/quickjs-capi/README.md` 的 Limitations 一节，而不是靠"能链接"混过去。

### 本轮补掉的五个 partial，以及它们各自的坑

1. **不可捕获的抛出。** `JS_SetUncatchableException` 原来是空函数，中断抛的
   `InternalError: interrupted` 能被脚本 `catch` 吞掉。做对不需要给 `Signal` 加变体（那要改
   115 个 match 分支）：`Interp` 上两个标志——`uncatchable_next`（宿主的请求）与
   `uncatchable`（正在回卷的这条异常）——由 `execute` 的唯一回卷入口读。失败过的第一版把两者
   合成一个字段，于是最外层 `execute` 在脚本抛出之前就把它清掉了，一行有效代码都没跑到。
2. **`JS_EvalThis` 真的给了 receiver。** 但它不能走 direct-eval 那条路径：`class` 在 eval 体里是
   词法的，`JS_EvalThis` 之后再跑一个普通脚本，变量环境已经处于下一次求值会踩到的状态
   （测试里表现为 SIGSEGV）。改成复用 `run_script` 这条脚本路径。
3. **`JS_DupContext` 有了引用计数。** 原来是"返回同一个指针"，配对的 `JS_FreeContext` 直接
   use-after-free。
4. **`JS_PrintValue` 的三个上限**（depth / 字符串长度 / 条目数）生效。顺带发现
   `JS_PrintValueSetDefaultOptions` 写的是全零，还声称"头文件如此"——参考实现写的是
   2/1000/100。
5. **`JS_NewArrayBuffer`/`JS_NewUint8Array` 的 `free_func` 改为回收时调用**，与头文件一致。
   字节仍然是拷贝的（引擎的存储是 `Vec<u8>`，别名外部指针要引入第二种表示），所以宿主在创建
   之后继续写自己的块，脚本看不到——这条差异留在 `partly` 里。

### 三个 C 侧证据才抓得出来的引擎缺陷

都是同一个形状：**限制存在，但只在宿主碰不到的时刻生效**。

- `JS_SetMemoryLimit` 在第一次求值之后设无效（只记录字段，真正生效是在建解释器时交给 heap）。
  `embed.c` 打印出一个限额本该拒绝的 64 MiB 数组才暴露。
- `JS_SetMaxStackSize` 同形状，修法不同：栈预算是解释器的字段，只能逐个活上下文写。
- `JS_SetInterruptHandler` 只记录、从不轮询。补上轮询后仍有一半不工作：`for(;;){}` 编译成一条
  跳回自己的 `goto`，而 `run_fast()` 整段跑完不回到 `step()`。现在快速循环在**回边**和调用处
  轮询，间隔 10000 与参考的 `JS_INTERRUPT_COUNTER_INIT` 相同。

另外一条方向搞反的语义：`JS_SetMemoryLimit(rt, 0)` 在参考里是"一个字节都不许分配"
（`malloc_limit` 是 `size_t`，初值 `-1`），这一层原来当成"取消限制"。

### 发版

版本号抬到 **0.12.0**（`JS_SetMemoryLimit` 的语义修正 + 新 crate，strictly 不是 patch）。
`quickjs-capi` 从 `publish = false` 改为发布——M15 的全部内容都在这个 crate 里，不发等于
M15 没进 crates.io。

## v0.11.0 — 2026-12-01

**性能：三个用例跨过或接近门槛，外加三个静默错误答案的修复。**

这一版把 M12b 的第九到第十一轮合在一起发：`global:read` 0.10 → 0.18、`array:indexed`
0.14 → 0.15、`property:method-call` 0.09 → 0.14。整体 **0.09×–0.40×**（0.5× 仍未达标，
卡在帧的表示，见下）。同时修掉三个**合法程序拿错答案**的 `[[Set]]` 行为差异——它们不是
性能问题，是正确性问题，所以不跟着"M12b 未达标"一起压着。

### 性能：三个用例的边际指令数

方法固定：`perf stat -e instructions:u` 跑两个迭代数做差分，得到**每迭代的指令数**（比墙钟
稳得多——共享机器上墙钟噪声可达 20%，指令数几乎不动），`perf record` 定位热点，改一处、
量一次、对拍参考实现。

| 用例 | 改前 | 改后 | 砍掉的是什么 |
|---|---|---|---|
| `global:read` | 0.10 | **0.18** | 每次全局读**分配一个 `String`** 存名字，再拿它哈希查表 |
| `property:method-call` | 0.09 | **0.14** | `this.value += by` 走完整 `[[Set]]`（proxy/typed-array/数组索引/`length` 四道检查后才线性扫表） |
| `array:indexed` | 0.14 | **0.15** | `fast_array_get` 每次算**两次**（守卫一次、取值再一次） |

`global:read` 这条最典型：`global_binding` 里 `closure_vars[slot].name.clone()`——名字躺在
代码对象里不动，每次读却复制一份 `String` 并哈希。改成借用后 `global_binding` 从 profile 的
17.7% **归零**，`malloc` 从 4.2% 消失，`get_var` 从 894 条指令降到 323。

### 三个静默的错误答案（`[[Set]]`，都不是这版引入的）

给写路径捷径写边界用例时撞出来的，`git stash` 回测确认改动前后一模一样：

1. **继承的只读数据属性被遮蔽。** `Object.create(Object.freeze({x:1}))` 之后 `o.x = 9`
   我们答 `o.x === 9` 且 `hasOwnProperty` 为 `true`，参考答 `1` 和 `false`。根因是
   `set_property_with_key` 里 `owner.ptr_eq(object) && !property.writable`——`ptr_eq` 让
   继承的漏了，落到「创建自有属性」。
2. **getter-only 在严格模式下静默。** 同一函数里访问器分支「没有 setter 就 `return Ok(())`」，
   两种模式一样；规范要 sloppy 静默、strict 抛 `TypeError`——紧挨着的只读数据属性分支本来
   就分了模式，这一支漏了。
3. **数组索引不查原型链。** `Object.defineProperty(Array.prototype, '0', {set})` 之后
   `arr[0] = 7`：setter 从没被调用，数组还多了个规范不会有的自有索引。根因是元素分支直接写
   元素向量，而 `[[Set]]` 要求先查原型链。

三个都修了，`tests/builtins.rs` 新增两个测试，每个都验证过能抓到（回退那一行 → 测试失败）。

### 0.5× 还差什么：帧的表示，不是某个算法

`call:recursion` 0.09 是所有用例里最差的。用「一次调用 + 计数循环」的最小程序做差分：

| | 每次调用（条指令） |
|---|---|
| 我们 | **1852** |
| 参考 | **138** |

13.4×。profile 里帧管理占 45%，`Frame` 是 **240 字节**（汇编里的 `imulq $0xf0` 就是按下标
走这个步长），每次调用要把它移进 `Vec<Frame>`；参考的 `JSStackFrame` 压在一条 push-down
栈上、`sp` 指针推进。

试过并回退的九条路（`args` 池化 +20%、`pop_n` 池化 +39%、`stack` 不走池化 +35%、
`clear`+`resize` 合一 −1%、`frames` 预分配 0%……）都更慢或没动，共同原因：`take_values`
的 `resize` 填充比它省下的那次 `malloc` 更贵。

**所以下一个杠杆是帧的表示**——把 `Frame` 的五个 `Vec` 拆成一条 push-down 缓冲 + 偏移。
它需要操作数栈的免检访问，也就是 `unsafe`。**NFR-6 已决定：目标不下调，走这条路**
（`interp.rs` 已在白名单里，目前零个 `unsafe` 块，见 `docs/nfr-6-discussion.md` §24）。
这不在本版范围内，是下一版的主体。

> **更正（2026-12-02，发版后同日）**：上面那句"把五个 `Vec` 拆成一条缓冲"**是错的**。
> 照它动手前先量了一遍，那五个 `Vec` 里 `locals`/`cells`/`passed_overflow` 在最慢的用例
> （`call:loop`/`call:recursion`）里**都是空的**——`take_values(0)` 直接返回空 `Vec`。
> 合并能省到的是零，而三条同方向的替代方案实测都更慢（`pop_n` 池化 +36%）。
> 真正的候选见 `docs/nfr-6-discussion.md` §25.3：`Frame` 的 240 字节搬运（`execute` 里
> `imulq $0xf0` 占 7.8%）和纯分派（34 vs 19 条指令）。NFR-6 的决定不变。

### 发布

5 个 crate 已上传 crates.io（`quickjs-gc` / `quickjs-parse` / `quickjs-regexp` /
`quickjs-compile` / `quickjs-pure`），顺序由依赖决定——前一个上架后，后一个才能从 registry
解析到它的版本。第一次 `--upload` 撞上 `[56] Connection reset by peer`，`cargo search`
确认 `quickjs-gc` 仍是 0.10.1（未落地）后重试成功。

### 验收

- 门禁全绿：`cargo test --workspace`（157 个 `builtins` 测试）、`lang-diff` 80/85、
  realworld 2/2、NFR-6/NFR-7、bench checksums 13 个用例、`verify-claims` 23/23
- test262 `built-ins` **+0 / −0**
- `docs/m12-plan.md` §4 的基线表重测（五轮 `BENCH_SCALE=1 BENCH_REPEAT=3`），三个绝对值小的
  用例按实测下限记录，`bench.sh --assert` 连跑 6 次全绿
- 新增：`tests/builtins.rs` 2 个 `[[Set]]` 测试；`docs/nfr-6-discussion.md` §19–§23

---

## 历史：M12b 第三到第四步（并入 v0.11.0 的进度，原本各自挂"未发布"）

下面三段是 M12b 早期的账，一直没有单独的版本号。它们和上面的 0.11.0 是同一段持续的
性能工作，所以合在这里，保留当时的测量与结论。

#### M12b 第一步之前：字符串与属性（执行内核未动）

#### 字符串 rope：`string:concat` 0.004× → 0.05×

`text += "abc"` 是程序建日志、报表、JSON 串的形状，不是微基准的构造。扁平字符串每次拼接都复制
整个左侧，n 次拼接就是 O(n²) 字节——20 万次拼 3 个字符到 60 万字符，复制了 60 GB，**比参考慢
250 倍**，是尺子找到的最大单项。

`JsString` 现在是 `Flat(Wtf8)` 或 `Rope { left, right, 字节数, UTF-16 长度, OnceCell<扁平缓存> }`：

- 长度与 `length` 走预存字段，**不扁平化**——一个"边拼边查 `s.length`"的循环不该每次摊平。
- 扁平化用 `OnceCell` 而不是 `RefCell<Option<_>>`：读接口是 `wtf8() -> &Wtf8`，`RefCell` 的借用
  守卫活不过 accessor，`OnceCell` 给的引用绑在 `&self` 上没有运行时标记——**所有既有调用点一个字
  都不用改**。
- 阈值照抄参考（≤512 的追加 + ≤8192 的左侧 → 扁平复制，否则绳子），因为具体数值不承重，重要的是
  两个阈值都在远小于"复制开始占主导"的尺寸上。

**深度上限是个折中，记在这里而不是藏着**：连续拼接停止在右子找到空间之后，每次追加都会加一层，
超过上限就整体 flatten。上限先设 60（照抄参考）→ 469ms，比不设上限的 139ms 还慢：`O(n²/60)`。
改成 2048 → 162ms，`O(n²/2048)`。参考是在 60 层做**再平衡**（平衡重建，`O(n log n)`），那才是
正解，留到 M12b 第三步。

另外补上 `JS_STRING_LEN_MAX`：`text += text` 现在抛 `InternalError: string too long`，与参考
一致；之前是 `attempt to add with overflow` 的 panic。

#### 属性访问：去掉两次分配，加一层内联缓存

- **`Wtf8.bytes` 从 `Box<[u8]>` 改成 `Rc<[u8]>`**：`Wtf8::clone` 原本是深拷贝，而它出现在每一次
  属性键比较、每一次原子查找、每一次 `Value::String` 拷贝里——等于每次属性读取一次 malloc + memcpy。
- **`atom_text` → `atom_key`**：`GetField` 原本先把原子克隆成 `String`，再由 `read_field` 造一个
  `PropertyKey`（又一次分配）。现在原子直接产出 `PropertyKey`，O(1) 引用计数。
- **内联缓存**：直接映射 4096 槽，键是（对象弱引用、名字、表内位置）。命中时**重新验证**——表项
  没被动过、没变成访问器；所以缓存陈旧只会变成 miss，不会给错答案。这是没有 hidden class 时唯一
  安全的形态：记住的是"这个对象的属性表第几项"，不是指针算术。对象持有的是弱引用，否则最多 4096
  个对象会被永久保活——那种程序看不见也躲不开的泄漏。
- 单态 0.06× → **0.08×**，多态 0.06× → 0.07×。

#### 还有三处小账

`step()` 不再每指令克隆一次 `Gc<CompiledCode>`（解码放在借用作用域里，只留 `Copy` 字段）；操作数
栈按字节码算好的 `stack_size` 预分配（原来猜 16，超了就 realloc）；`arguments` 的 `passed` 数组
一次精确分配（原来 `args.clone()` + `drain().collect()` 两次）。

#### 总账，以及为什么离 0.5× 还远

**0.004×–0.18× → 0.04×–0.18×。** 剩下的差距是**每指令开销**，不是某个算法的错：
`dispatch:empty-loop` 每次迭代 13 条指令、共 2.8 秒 ≈ **10.6 ns/指令（约 32 周期）**，参考 ~0.5
ns/指令。一条 `get_loc1` 要经过两层函数调用、带边界检查的逐字节解码、`OpInfo` 表查、巨型 match、
`slot_operand` 的 match、帧查找、`loc_cell` 查表、`locals` 查表、`read_slot` 分支、再两次帧查找
加 Vec 检查。

要补的不是几处，是执行模型：预解码/直接线程化、操作数栈改裸 `sp`、超指令、帧分配进 arena。四项
都要重跑 422 条字节码对拍与 test262，所以是**下一轮的主题**，不是这一轮的尾巴。

#### 顺带修掉两个静默错误

- **`array_set` 的稠密上限只查了一半**：`a.length` 可以是 42 亿而不分配任何东西，于是紧接着
  "在长度之内"的一次存储会去 resize 一个 68 GB 的向量——实测 8 秒、几十 GB。现在两个分支都查。
- **稀疏存储会缩短 `length`**：往一个已经很长的数组里存稀疏索引时调 `array_set_length(index+1)`，
  若 index 在长度之内就成了**缩短**，`drop_sparse_indices` 随即删掉上面所有稀疏属性——包括刚存的
  那个。现在只延长。

#### 验收

- 门禁全绿：lang-diff 80/85（含参考自己的 `test_rope`）、realworld 2/2、verify-claims 21/21、
  NFR-6/NFR-7、bench checksums；`cargo test --workspace` 全绿
- test262 `built-ins` **+0 / −0**（14953/17822）
- `./scripts/bench.sh`：12 个用例的完整比值表在 [`docs/m12-plan.md`](docs/m12-plan.md) §4

#### 没做

- **性能目标 0.5× 没达到**（现在 0.04×–0.18×）。差距是每指令开销，要重写执行内核：预解码/直接
  线程化、操作数栈改裸 `sp`、超指令、帧 arena。这是 M12b 剩下的部分，也是 v0.11.0 的主题。
- 字符串 rope 的深度上限是**折中**（超 2048 层整体 flatten，`O(n²/2048)`），参考是在 60 层做
  再平衡（`O(n log n)`）。
- NaN boxing、peephole 优化：没动。前者是表示层重写，后者要先有超指令。
- `--memory-limit` 的迟滞是 64 KiB：`catch` 之后仍能继续分配到再次越界。比"限制形同虚设"好，
  但不是参考那种"分配当场失败"。


#### M12b 第三步：执行内核

这一轮只做一件事：**把"每指令开销"降下来**。上一版结束时写的是"剩下的是每指令开销，要重写执行
内核"，这就是那件事的前半。

**先量再改。** 四组测量决定了所有动的刀：

| 测量 | 结果 | 结论 |
|---|---|---|
| 直线代码（无循环无分支）的每指令成本 | **8.4 ns**，参考 1.5 ns ≈ 26 周期 vs 4.8 | 差在每指令，不在某个算法 |
| `t = 1`（`push_1; put_loc`，最便宜的一对） | 仍 **6.25 ns/指令** | 20 周期是**纯分派开销** |
| `sample` 采样 | `step` 是独立函数、没被内联，占 **16.4%** | 每指令一次调用/返回 |
| 去掉 `get_loc` 的 cell 映射（实验） | 8.44 → 8.44 ns | 槽位查找**不是**瓶颈 |
| `Value` vs 参考的 `JSValue` | 都是 **16 字节** | **NaN boxing 不是收益点** |

#### 预解码：字节码只在编译时解一次

新模块 `insn.rs`。字节码是变长编码，每条指令要查表、按宽度分支、带边界检查地逐字节读——而
这些答案**永不改变**，函数的字节码编译完就不动了。所以编译时解成 16 字节定长记录
（`op`、`fused`、`a`、`b`、`offset`），`pc` 变成下标。

三个细节：

- **跳转操作数在解码时就从"相对字节偏移"换成"第几条指令"**，`goto` 于是是赋值而不是算术。
- **`offset` 必须留着**：`pc` 不再回答"第几个字节"，而栈回溯和行号表按字节下标索引。`at` 仍然
  是字节偏移。
- **隐式操作数也一起填**：`get_loc0` 的槽位、`push_3` 的值都编码在 opcode 里，解码时写进 `a`，
  于是处理臂是一次操作数读取，而不是第二次 `match`。

顺带修掉一处潜藏的错：`atom_label_u8`/`atom_label_u16` 的布局是"原子、**标签**、值"，旧解码把
标签的头几个字节读成了值。无人受害只是因为用到这两种格式的 opcode（`with_get_var` 一族、
`scope_make_ref`）都还没实现——这种错会在实现它们的那天变成"跳到了随机位置"。

#### `step` 内联进 `execute`

采样里它是独立函数、只占一个调用点。每指令一次调用/返回是纯开销。

#### 热 opcode 的整数快路

- `binary_add`：两个 `Int` 直接加。`x += 1` 是真实脚本里最常见的指令序列，它原本要过
  `ToPrimitive`、字符串检查、BigInt 检查三道，才到同一个 `checked_add`。
- `relational`：两个 `Int` 直接比。每个循环的每次迭代都要走它。
- `arithmetic`：位运算（`^ & | << >> >>>`）和减法先看两个 `Int`。原来 `to_number` 写在 `match`
  **之前**，连用不到它的臂也要付钱。

#### 超指令：四条记录顶十三条

降低"每指令成本"不够，得降低"指令条数"。预解码时把热组合折成一条记录，执行一条就跳过其余：

| 融合 | 原始序列 | 出现频率 |
|---|---|---|
| `x += k` | `get_loc; push k; add; put_loc` | 每个累加器、每个循环计数器 |
| `x++`（语句位置） | `get_loc; post_inc; put_loc; drop` | 每个 `for` 的递增 |
| `x = k` | `push k; put_loc` | 初始化 |
| 循环头 | `get_loc; get_arg; lt; if_false` | **每个循环的每次迭代** |

**字节码一个字节没改**，422 条反汇编对拍照旧通过；跳转目标也不动，因为融合记录仍以它第一条
指令的偏移开头。所以这不是编译器优化，是执行层的旁路。

整数走快路、不抛也不分配；其余类型**退回真正的指令序列**，按原顺序执行，异常时操作数栈与没融合
时一致。所以 `x += "a"` 仍是拼接、`b += 1`（BigInt）仍抛 `TypeError`、`x++` 在表达式里仍返回旧值
——这几条都有测试。

#### 两个错，都是这一轮自己引入、都被门禁抓住的

**第一个是错答，不是崩溃，而且三重门禁全没看见。**

融合规则最初只要"两端的本地槽位相同"，于是 `push_0; get_loc0` 被判成"往槽位 0 存 0"——它丢掉
推入的实参、覆盖了本地变量。`str.slice(0, p)` 于是变成"把 `p` 当函数调用"。
**编译器没意见、单元测试全绿、422 条字节码对拍也通过**（字节码确实没变）；只有与参考实现的
差分套件（`lang-diff`）从 80/85 掉到 78/85 才发现。修法是把"读槽位"和"写槽位"分成两个函数——
一个叫"本地槽位"的辅助函数同时接受 `get_loc` 和 `put_loc`，是这次事故的全部原因。

**第二个是融合读到未解析的跳转操作数。** 融合跑在"标签→指令下标"之前，于是 `if_false` 的目标
还是字节偏移，被当成指令下标用，`dispatch:arith` 直接答 `NaN`。`bench.sh` 的 checksum 校验当
场拦下。修法是把融合挪到解析之后——两个 pass 的**顺序本身就是正确性**。

#### 顺带修掉的规范错误：对象比较不调用 `valueOf`

`0 < {valueOf: () => 2}` 我们答 `false`，参考答 `true`；`relational` 对对象直接取
`to_number`（得到 `NaN`），从不跑 `ToPrimitive`。所以 `for (i = 0; i < obj; i++)` **一次都不
跑**。现在两边先 `ToPrimitive(Number)`，因此它也能抛——`relational` 于是改成返回
`JsResult<Value>`。这个错误是写"融合后语义不变"的测试时撞出来的。

#### 账

| 用例 | v0.10.0 | 现在 | 现在/参考 |
|---|---|---|---|
| dispatch:empty-loop | 2828ms | **1114ms** | 0.04 → **0.12** |
| dispatch:arith | 1805 | **1165** | 0.10 → **0.15** |
| property:monomorphic | 1463 | **1011** | 0.08 → **0.11** |
| property:polymorphic | 1984 | **1391** | 0.07 → **0.11** |
| array:indexed | 1582 | **1069** | 0.04 → **0.06** |
| array:map | 607 | **576** | 0.18 → **0.21** |
| call:loop | 632 | **465** | 0.08 → **0.10** |
| string:concat | 163 | **142** | 0.05 → **0.06** |
| object:allocate | 884 | **707** | 0.12 → **0.14** |

**0.004×–0.18× → 0.06×–0.21×。`dispatch:empty-loop` 快 2.5 倍（相对最初基线 2.7 倍），
`string:concat` 快 16 倍。NFR-2 的 0.5× 仍未达标，还差 2.5–8 倍。**

#### 没做到，以及为什么

还差的那部分不是"再调几个参数"：

- `dispatch:*` 每次分派仍要两次 `frames.last()`（各带一个 panic 分支）、写 `at`/`pc`、
  `check_memory`、间接跳转，opcode 臂里再 `frame_mut()` + `Vec::push` 容量检查。参考的
  `get_loc` 是 `*++sp = fp[idx]` 加一次 `goto *dispatch[*pc++]`。
- `call:recursion` 每次调用 **4 次堆分配**（`args`/`passed`/`locals`/`cells`）。
- `string:concat` 每次 `+=` **3 次 GC 分配**（合并右子、新 rope 节点、外层 `Gc::new`），
  参考是 1 次。
- `array:indexed` 每个元素一次 `RefCell` 借用 + 一次稀疏/稠密分支。

下一轮是**帧缓存**（把 stack/locals 挪到 `Interp` 上，去掉每指令五次 `frames.last()`）+ 帧 arena，
预计再 1.5–2 倍。

**还有一件必须明说的事**：参考的 1.5 ns/指令里没有边界检查，而 NFR-6 规定 `unsafe` 只能出现在
`gc`/`atomics`/`typed_array`/`c-api`/`value` 五个模块——`interp.rs` 不在其中。所以"操作数栈改成
裸 `sp`"在这条约束下做不到不带检查。要么把栈的访问搬进白名单模块（逐处 `// SAFETY:`），要么把
NFR-2 的目标下调。**这是需要明确决定的事，这一轮没有偷偷绕过。**

#### 验收

- 门禁全绿：`cargo test --workspace`、`lang-diff` 80/85、realworld 2/2、NFR-6/NFR-7、
  bench checksums、`verify-claims` 21/21
- test262 `built-ins` **+0 / −0**（14953/17822）
- `insn.rs` 11 个单元测试 + `tests/run.rs` 6 个融合语义测试


#### M12b 第四步：寄存器化 pc、帧回收、全局缓存

上一轮把每指令的**成本**降下来了，这一轮降**存取开销**。四件事，每件都由一次测量指出。

| 测量 | 结果 | 结论 |
|---|---|---|
| `check_memory` 改成直接返回 | 1043 → 1022ms（−2%） | 内存检查**不是**瓶颈 |
| opcode 计数（13 用例 × 300 次） | `GetArg0` 20%、`Push2` 11.5%、`Return` 8.6%、`Lt` 7.6% | 快路该覆盖取值/跳转/算术 |
| `call:recursion` 采样 | `get_global` 20%，其下 `lookup_key` 19% | `fib` 的递归调用是 `get_var fib`——**一次全局读取一次原型链遍历** |

#### `run_fast`：`pc` 提到寄存器

`step` 的 `pc` 活在帧里，所以每条指令写回、再读出、再加两次边界检查——而循环体内部什么都不
可能发生。快路把 `pc` 放在局部变量里推进，只在要进慢路时写回；顺带把帧的**三次借用**
（`last` 读、`last_mut` 写、臂里再一次）合成一次。

**不变式是全部正确性**：每个臂只做不会跑脚本、不会抛、不会换帧的工作——不碰属性、不碰
`ToPrimitive`/`ToString`、不调用、不分配。操作数不符合就**停下**，让慢路拿到原封不动的指令和
栈。所以快路不是第二份实现，是同一批辅助函数（`get_loc`、`put_loc`、`binary_add`）外面只换了
分派记账。

#### 数字快路不再要求两个 `Int`

量出来的：`+scriptArgs[2]` 永远是 `Float`，所以"两边都是 `Int`"的快路在被基准套件自己调用的
循环里**一次都没命中**——`dispatch:empty-loop` 每轮都在 `IfFalse8` 掉回慢路。改成 `is_number`
（`Int` 或 `Float`）后命中率才上来。这一条**不改就不会有任何效果**，而它靠读代码看不出来。

#### 帧缓冲回收

一次调用原本分配 4 个 `Vec`（参数槽、`arguments` 副本、locals、操作数栈）。`call:recursion`
是 40 万次调用来维持 27 层帧——工作量与**深度**无关，与**调用次数**成正比。改成池：取、还，
于是与深度成正比。池有上下界（8 个缓冲，单个不超过 4096 槽），否则一个推了一万次的操作数栈
会把那块内存钉到进程结束。

#### 全局读缓存

每个绑定槽一条，记住"值是全局对象属性表第几项"，每次用**名字 + 槽位 + 对象弱引用**重新校验。
`var` 全局是不可变绑定，属性位置只在全局对象被改时才动，校验抓得住。

`dispatch:empty-loop` 1114 → **629ms**，`dispatch:arith` 1165 → **667ms**，
`call:loop` 465 → **330ms**。

#### 这一轮自己的两个错

**复用缓冲忘了 `clear`，于是池成了 GC 根。** 一个装满值的缓冲就是可达根：IIFE 里那个 `{}`
明明已经没人引用，却因为躺在池里的操作数栈上而**永不回收**，`FinalizationRegistry` 的回调永远
不触发。测试一次就抓住（`seen.length` 停在 0），修法是在**还回去的时候** `clear`——晚一步就
已经错了。这类错误只有在支持弱引用的语言里才有机会被发现，值得记下来。

**全局缓存的"没有 eval"判断问错了对象。** 短路条件问的是 `frame().local_vars`，但一个在跑过
`eval("var z = 1")` 的帧里创建的闭包，是通过 **`ClosureEnv`** 继承那些变量的。闭包于是走了全局
路径，`z` 读不到。上游 `test_closure.js` 的 `test_with` 抓住，`lang-diff` 从 80/85 掉到 79/85。
修法是问 `visible_local_vars()`——**和通用路径问同一个问题**。

#### 账

| 用例 | v0.10.0 | 第三步 | 现在 | 现在/参考 |
|---|---|---|---|---|
| dispatch:empty-loop | 2828ms | 1114ms | **445ms** | 0.04 → **0.29** |
| dispatch:arith | 1805 | 1165 | **569** | 0.10 → **0.33** |
| property:monomorphic | 1463 | 1011 | **868** | 0.08 → **0.13** |
| property:polymorphic | 1984 | 1391 | **1080** | 0.07 → **0.14** |
| property:method-call | 1037 | 846 | **750** | 0.08 → **0.10** |
| global:read | — | — | **742** | **0.12**（新用例） |
| array:indexed | 1582 | 1069 | **815** | 0.04 → **0.08** |
| array:push | 406 | 325 | **343** | 0.06 → **0.08** |
| array:map | 607 | 576 | **533** | 0.18 → **0.21** |
| call:recursion | 157 | 153 | **155** | 0.07 → **0.09** |
| call:loop | 632 | 465 | **296** | 0.08 → **0.18** |
| string:concat | 163 | 142 | **152** | 0.05 → **0.07** |
| object:allocate | 884 | 707 | **674** | 0.12 → **0.17** |

**0.004×–0.18× → 0.06×–0.33×。`dispatch:empty-loop` 相对最初基线快 6.4 倍（相对参考 0.04 →
0.29），`string:concat` 快 15 倍。NFR-2 的 0.5× 仍未达标，差距 1.5–5 倍。**

#### 还差什么

| 差距 | 证据 |
|---|---|
| `call:recursion` 0.09 | 采样 `lookup_key` 19%：全局缓存已在，剩下的是属性表线性扫描，要**形状/隐藏类** |
| `string:concat` 0.07 | 每次 `+=` **3 次 GC 分配**，参考 1 次 |
| `array:indexed` 0.08 | 每元素一次 `RefCell` 借用 + 稀疏/稠密分支 |
| `object:allocate` 0.17 | `DefineField` 14%：每个字段一次属性插入 |
| `dispatch` 0.21–0.27 | 慢路的 `frame_mut()` + `Vec::push` 容量检查、opcode `match` 间接跳转 |

**NFR-6 的决定仍未做**，而它挡着最大的一笔（操作数栈免检访问）。这一轮绕过了它：快路里每次
`push`/`pop` 仍走 `Vec`，带容量与边界检查。

#### 顺带又拿到 29%：内联 `get_loc` 的 cell 检查

采样显示 `get_loc` 10.8% + `read_slot` 6.4%——每轮循环 17% 花在一次辅助调用上，而那个调用在
"未捕获槽位"（任何不建闭包的函数里的全部槽位）上什么也没做。把 cell 检查内联进
`get_loc`/`get_arg`/`put_loc`（规则与原来的 `read_slot` 完全一致，包括"捕获的槽位忽略槽位值、
只信 cell"），`put_loc` 顺带从三次 `frames.last()` 降到一次。`read_slot` 成为死代码。

`dispatch:empty-loop` 629 → **445ms**（0.21 → **0.29**），`dispatch:arith` 667 → **569**
（0.27 → **0.33**），`call:loop` 330 → **296**（0.15 → **0.18**）。

#### 关于 NFR-6：试了，失败了两次，然后写了结论

见 [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md)。两次实现裸指针操作数栈都在几分钟内
写出了**答错的代码**（一次是 `peek` 按位复制让一个 `Gc` 有两个所有者，一次是寄存器 `sp` 与
`Vec` 的 `len` 不一致），而 `unsafe` 块的类型检查全部通过——错的是不变量。

更关键的是：挡住 0.5× 的**不是**操作数栈。离目标最远的五个用例全部卡在分配次数与属性表线性
扫描上，被操作数栈挡住的那两个（`dispatch:*`）恰恰已经是最接近目标的。

#### `string:concat` 0.05× → 0.52×：和参考实现一样就地追加

整个套件最慢的用例，而诊断一直是错的：不是 rope 造得不好，是**每次 `+=` 都在复制整条字符串**。

参考实现的 `s += x` 是 `OP_add_loc`，把**变量自己的** `JSString*` 交给
`JS_ConcatStringInPlace`，`ref_count == 1` 成立，于是在原缓冲区上 memcpy 三个字节。我们的
`get_loc` 先 clone 出第二个句柄，所以在 `add` 时刻变量已经不是唯一所有者。

- 三条融合记录（`AddAtomLoc`/`AddLocLoc`/`AddArgLoc`，4 条指令压成 1 条）先把槽位的值**取出来**
  （`take_loc`），此时句柄唯一，追加完放回。省下的三次分派是附带的，**让槽位成为唯一所有者**
  才是融合的目的。
- 字节表示加 `Bytes::{Shared, Owned}`：原子（每次属性访问都新建）仍走 `Shared`（一次分配、
  零拷贝）；拼接结果走 `Owned(Rc<Vec<u8>>)`，`Rc::get_mut` 后 `Vec` 倍增，追加摊还 O(1)。
- **新增一处 `unsafe`，在 NFR-6 白名单内**：`quickjs-gc` 的 `Gc::get_mut`。条件是
  `strong == 1 && weak == 0`——`WeakGc::upgrade` 只借 `&self`，单看 strong 计数排除不了
  "借用期间冒出第二个句柄"。NFR-6 不变；这处 `unsafe` 在能局部证明不变量的模块里。

`string:concat` 142 → **19 ms**（0.05 → **0.52**），是第一个越过 0.5× 的用例。

**两个都答错而不是崩溃的坑：**

1. 用 `utf16_len()` 查长度上限。扁平串的 `utf16_len` 是全文扫描，而就地追加让字符串一直保持
   扁平——每轮扫一遍，149 ms → **16.6 s**。改用 O(1) 的字节长度（一个码元最多 3 字节，字节
   总数低于上限就不可能超上限）。
2. `x += "a"` 里 `x` 持有 `5` 时，两个条件写成一个 `if let` 链，模式不匹配时值已被取出并丢弃，
   通用路径读到 `undefined`，答 `"undefineda"`。现在有测试守着这一条。

`--memory-limit` 也跟着更准了：`Bytes::allocated()` 对 `Owned` 报**容量**而不是长度，
因为 `Vec` 倍增意味着一条追加出来的字符串实际握着两倍于长度的内存。

#### NFR-2 从"一个 0.5×"改成四条可判定的目标

决定写在 [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md)：**保留 NFR-6 不动，把 NFR-2
改成能验证的形式**。

| | 内容 | 由谁判定 |
|---|---|---|
| ① | 每个用例 **≥ 0.15×** | `bench.sh` 每行 verdict |
| ② | **离散度：最慢一档 ≥ 最快一档的一半** | `bench.sh` 收尾 spread |
| ③ | **不回退**：不低于 `docs/m12-plan.md` 记录值（15% 噪声容差） | `bench.sh --assert` → 非零退出 |
| ④ | 阶段目标 0.15× → **0.25×** → 0.5× | 隐藏类落地后重测 |

三条取舍：

- **为什么四条。** 单一数字让"平均还行但有个用例慢十倍"看起来过关，而程序由最慢的路径决定。
  今天最快 0.33、最慢 0.06，差 5.5 倍。
- **为什么 `--assert` 只在 ③ 上失败。** ① ② 不达标是项目距离目标的位置，不是提交者弄坏的；
  因别人造成的红而红的门禁，最后一定会被关掉。
- **为什么记录值从文档读。** 两份数字必然漂移。`bench.sh` 与 `verify-claims.py` 都通过
  `<!-- nfr2-baseline -->` 定位同一张表，所以**表写不动就等于没有基线**。这条检查当天就抓到了
  一次真事：`recorded_hundredths` 最初读的是文件里**第一张**表（也就是最初的基线 0.09），于是
  回归检测对所有用例都通过——把一个"永远绿的检查"当成门禁，比没有检查更糟。

#### 验收

- 门禁全绿：`cargo test --workspace`（含新增 8 个测试）、`lang-diff` 80/85、realworld 2/2、
  NFR-6/NFR-7、bench checksums 13 个用例、`verify-claims` 23/23（新增 2 条：性能范围上下界
  对 `m12-plan.md` 的表）
- test262 `built-ins` **+0 / −0**
- 新增：`global:read` 微基准用例；`tests/run.rs` 5 个全局缓存测试 + 3 个帧回收测试


## v0.10.1 — 2026-11-29

**文档修正，无代码变更。** `quickjs-pure` 的 crate 级文档还停在 v0.4.0/M0–M6：把私有类元素
`#x`、`Iterator` helpers、原生函数注册与回调调用都列为"还没做"，而这四样都已到位。已发布版本的
docs.rs 首页就是这段，所以只能发一个 patch 去替换它 —— 代码一个字节没动。

顺手把那段里"每个缺口都是响亮失败而不是错答"这句改准：至少有一处是错答 —— `arguments` 不与
形参映射（`function f(a){ arguments[0]=2; return a }` 我们答 1，参考答 2）。这句承诺是从这个
crate 的文档页上删掉的，不是从代码里删掉的。

## v0.10.0 — 2026-11-29

这一版把 `--memory-limit` / `--stack-size` 从"帮助里写着"变成"**真的会停住**"，并且第一次给出
性能基线 —— 以及它离目标还有多远。

**为什么是 minor**：能力边界变了（限制从声明变成执行），而且带一处 **pub 破坏性变更**。

**pub 破坏性变更（`quickjs-pure`）**：`JsObject` 的八个数组/集合方法多了一个
`heap: &js_gc::Heap` 参数 —— `array_push`、`array_push_hole`、`array_set`、`array_store`、
`array_set_length`、`array_truncate`、`set_collection`、`set_weak_collection`。原因是载荷记账
必须在**增长点**拿到堆（不然 `--memory-limit` 数不到元素占的字节），而"从作用域里摸一个全局堆"
会让记账变成测不了的状态。除此之外没有删除任何 pub 项（新增 19 个 `pub fn`），没有新增 `unsafe`。

### `--memory-limit` 与 `--stack-size` 真正生效

这两个选项从 M2 起就在 `--help` 里：解析、写进帮助、执行前报 `not implemented yet`。当时那
是诚实的做法（"接受即忽略"更糟），但用户传 `--memory-limit 64M` 时相信的是"无界脚本会被停
住"——而这个相信正是危险本身。

**`--stack-size`：两种模型，一个语义。** 参考量的是 **C 栈**（每次调用 `alloca`，比较栈指针与
`rt->stack_limit`）；我们不递归——一次 JS 调用推一个 `Frame`，主循环继续——所以没有 C 栈可耗尽。
深递归真正吃的是**帧状态**，那就量帧状态：
`size_of::<Frame>() + size_of::<Value>() * (args + vars + stack_size) + size_of::<usize>() * var_ref_count`。
前三项与参考的 `alloca_size` 同形，多出来的 `size_of::<Frame>()` 正是参考在 C 栈上付的那部分，
于是两者落在同一个量级（我们 ~264 字节/帧，参考 ~528）：100k/1M/4M 下前者的深度是
193/1985/7942，我们是 386/3970/15886。**约 2 倍，没有去凑**——要凑只能乘一个凭空系数，那会让
"限制"变成"模仿"。测试断言的是方向（四倍预算必须换来多得多的帧），不是那个数字。

总量 = 栈顶帧的 `stack_base + cost`，所以**弹出不需要任何记账**：`pop`、`truncate`、异常展开三条
路径都不会漏减。先前那种累加字段的写法在一个有八处丢帧的循环里，漏一处就够让预算一路缩小。

**错误形状也修了**：之前抛 V8 的字符串 `"Maximum call stack size exceeded"`，字符串意味着
`catch (e) { e.name }` 得到 `undefined`、`e instanceof InternalError` 为假。现在是参考的
`InternalError: stack overflow`。

**`--memory-limit`：把容器里的东西也算进去。** 堆早就有 `allocated` 计数，但只数 **GcBox 本身**。
`var a = []; for (;;) a.push(1.5)` 只分配一个对象、然后几 GB 的元素槽，计数器一动不动——限制
等于不存在。补上的是五件事：`Trace::external_bytes()`（值在自己 box 之外占的字节：字符串编码与
`u16` 缓存、数组元素、`Map`/`Set` 条目、`ArrayBuffer`）、注册时加/释放时减、原地增长按**容量**
增量上报、按请求大小预检、每条指令一个检查点。载荷按容量报，因为容量才是真占着的；上报与减去
必须是同一个量，否则释放时多减。

**三个坑，每个都是"测试是绿的但功能不存在"**：

| 坑 | 症状 |
|---|---|
| `impl<T: Trace> Trace for &T` 遮蔽真实现 | `payload_impl` 里 `value: &T` 的方法解析命中 blanket impl，返回默认 0：2 MB 字符串报 0 字节，限制形同虚设，**没有任何断言会红** |
| `Option<&Option<T>>::as_ref` 绑到 `&Option<T>` | 同一类错更隐蔽（`Option<T>` 也可 trace），又一个静默 0 |
| 按指令检查让 `catch` 自己也抛 | 处理块里 `print` 要分配，堆仍在限额上，下一条指令又抛——错误从脚本看**无法观察**，比没有限制更糟。参考天然没这问题（它败在 `js_malloc` 里，而打印不分配） |

最后一个的修法是"只在堆又长高时才再报"（64 KiB 迟滞）：`catch` 能跑，继续无界分配仍会在 64 KiB
内被停住。

**顺带修掉两个静默错误**，都在内存这条路上：

- `a[2**32 - 2] = 1` 之前让 `length` 停在 0、值消失——合法程序拿到错答案且不报错；现在 `length`
  4294967295，与参考一致（超出稠密上限的索引作为普通属性存）。
- `for (;;) a.push(x)` 填满 64M 槽时抛 `TypeError: '67108864' is read-only`：把**内存**问题说成
  **权限**问题。它正是在测试内存限制时撞上的，把排查方向指错了整条街。

### M12b 第一步：尺子（优化未开工）

需求写的验收是「≥ 0.5× C 版」，在能验证之前它只是愿望。所以先立尺子：
`scripts/bench/microbench.js`（12 个用例）+ `scripts/bench.sh`（两引擎同跑、出比值）。

**先验证再计时**：每个用例打印 checksum，两引擎必须一致，不一致报 `MISMATCH` 并退 3。一个
"因为算错了所以很快"或"把活省掉了"的用例不许赢——这是基准套件最常见的自欺，而它恰好在优化期
会反复发生。

用例按**优化手段**分组（分派 / 属性 / 数组 / 调用 / 字符串 / 对象），不是"一个大循环"：
`property:monomorphic` 与 `:polymorphic` 的比值就是将来内联缓存的成绩单。

基线（本机，12 个用例全跑）：**0.004×–0.18×**，离 0.5× 差一个数量级，最差差两个。三处立刻
看得见的：

- **`string:concat` 0.004×**（250 倍）：`text += "abc"` 每次复制整个字符串，平方级拷贝；参考有
  rope。唯一"改数据结构"级别的差距。
- **`dispatch:empty-loop` 0.04×**：20M 次迭代 3 秒 ≈ 150ns/迭代，每次迭代只有几条指令。`step()`
  里每指令一次 `Gc` 引用计数克隆加一次 decode，优化时要先看这一层。
- **单态与多态几乎相同**（0.06 vs 0.06）：说明现在根本没有缓存。

进 `check.sh` 的是 `BENCH_MODE=check`：每个用例压到 ≤200 次迭代、只比 checksum，0.4 秒。
**速度不进 check.sh**——共享机器上的墙钟阈值必然 flaky，而 flaky 的门禁最后一定会被关掉。

### 验收

- `crates/quickjs-cli/tests/limits.rs`：10 组整进程对拍（对象/元素/字符串三条内存路径、可 catch、
  可恢复、未捕获退 1、深度随设置变化），其中 8 组同时跑参考实现比 stdout/首行 stderr/退出码
- `crates/quickjs-gc/tests/cycles.rs`：`payload_accounting_returns_to_zero` —— 载荷记账的漂移只有
  这条不变量能发现
- `crates/quickjs-pure/tests/run.rs`：溢出可 catch、默认预算有限、深度随 `set_stack_size` 变化
- `check_memory` 的代价实测为零：`fib(27)` 有/无 `--memory-limit` 都是 0.23s
- test262 `built-ins` 14947 → **14953**/17822（**+6 / −0**）：稀疏索引进属性表之后，`Array` 的
  `S15.4.5.2_A*`、`indexOf`/`lastIndexOf` 的 `15.4.4.*` 一族由错转对。基线已重新冻结
- 顺带修掉一个被上面那条暴露的 **O(n) 循环**：`x.length = 2` 会从 2 扫到 4294967295 找"不可
  删除的元素"，因为以前的稀疏存储让 `length` 停在 0、这个区间是空的；现在改为只看真正可能不可
  删除的两类（冻结对象、有描述符的索引），那一条用例从 hang 变回 pass
- 拆解（含 M12b 为什么单列、23× 的性能差距）：新文件 [`docs/m12-plan.md`](docs/m12-plan.md)

## v0.9.0 — 2026-11-29

**这一版把"能嵌入"扩成了"能交付成品"：JS 编译成不依赖源码的可执行文件，脚本和模块都行。**

v0.8.0 之前，`serialize` 有 668 行、有 round-trip 测试，但**全仓没有一处把它读回来执行**。
于是三个字段一直是 `None` 而没有任何测试会红——往返相等的测试，测不出"两端都没写"。这一版
把它们补齐，才让 AOT 成立。

**为什么是 minor，且仍然零破坏性变更。** 已发布的 `pub` 项一个都没改签名，全是新增
（`Context::eval_bytecode`/`register_module`/`register_data_module`、
`Interp::register_module`/`register_data_module`/`run_precompiled_module`、
`ModuleLoader::resolve`（带默认实现，旧 loader 不改也能用）、
`serialize::Options`/`serialize_with`、`normalize_specifier`、`is_module_source` 移到
`js_parse` 后原路径重新导出）。

| | v0.8.0 | v0.9.0 |
|---|---|---|
| 字节码脱离源码运行 | 不可能（`serialize` 没人读） | `Context::eval_bytecode` |
| `qjsc` 等价工具 | 不存在 | `quickjs-aot` 的 `qjsc`：`-c`/`-e`/默认出可执行文件 |
| 模块 AOT | — | `-m` 打包整张 import 图；`-D` 追加按名字用的模块 |
| 数据模块（`type: "json"/"text"/"bytes"`） | — | 打包进产物（参考在这里不行，见下） |
| 字节码格式版本 | `QJSB` v8 | v9（带文件名、可选源码、模块三张表） |
| 新 crate | — | `quickjs-aot`（`publish = false`，与 `qjs` 同理：会和 C 版 `qjsc` 抢命令名） |

test262 与 v0.8.0 持平（`built-ins` 14947/17822、`language` 21612/23743），逐用例 **+0/−0**
——这一版动的是序列化与工具链，不是语言。

**已知但这一版没做**（都写在这里，不藏着）：

- **`M10c` 早期错误长尾**（约 470 条）：按"类"分批，`docs/m10-plan.md` §5 明确不设完成日期。
- **`import.source` / `import.defer` / import attributes 提案**（约 290 条）：提案特性。
- **mapped `arguments`**：sloppy 模式的参数映射未实现。
- **AOT 产物的 `std`/`os` 与事件循环**：宿主层是不可发布的独立 crate，摸到 `os.setTimeout`
  会响亮失败。参考靠把 `quickjs-libc` 链进产物（`-M`）解决，我们的 `-M` 明确拒绝。
- **`Function.prototype.toString` 仍报 `[native code]`**：源码现在**能**随 blob 走
  （`--keep-source`），但 `toString` 还不读它。
- **BJSON 划归 M15**：实测参考的 bjson 是 `tests/bjson.c` 用 C API 编出的模块，`std` 导出表里
  没有它——它是 C API 能力，验收对象是 M15 的 `examples/*.c` 与 `tests/bjson.c`。

### M11a：字节码脱离源码运行（序列化补全 + `eval_bytecode`）

序列化写了 668 行、有 round-trip 测试，但**全仓没有一处把它读回来执行**——所以三个字段一直
是 `None`，而没有任何测试会红。往返相等测不出"两端都没写"。

| 字段 | 丢了会怎样（都是静默的） |
|---|---|
| `filename` | 每一帧报 `<input>`；模块也失去 import 的解析基准 |
| `module`（requests/imports/exports） | 模块 blob 能跑，但没有任何导入被接线 |
| `source` | `Function.prototype.toString` 报 `[native code]`（原本就是 README 的已知缺口） |

格式 version 8 → 9；`Options::keep_source` 决定源码是否随行（参考的 `--keep-source`/`-s`）。
运行时加 `Context::eval_bytecode`：按 blob 是否带模块表分派到 `run_script` 或新的
`run_precompiled_module`，后者与源码模块只差"字节从哪来"——每变量一个 cell、每个 request
一个坑位、`import.meta`、link 全部共用 `module_record_from_code`（把这段抽出来，是为了让
"预编译的模块"不是"几乎像编译出来的模块"）。

`crates/quickjs-pure/tests/bytecode.rs`：6 组"同一段源码跑两次"（源码 vs blob），比的是
**输出**而不是结构体：普通脚本、栈帧（`<test>:2:28` 这种）、可选源码、直接 `eval` 的
同名遮蔽、模块导入源码文件、坏 blob（magic/截断）响亮失败。

### M11b：`qjsc` 等价工具

新增 `quickjs-aot`（bin `qjsc`）。参考的三形态照抄语义、换掉产物语言：`-c` 出 `.rs` 里的
`pub static qjsc_<stem>: &[u8]`；`-e` 再加 `fn main()`；默认生成临时 crate 调 `cargo build
--release` 出一个真二进制。产物里的 `main()` 与参考同形：`scriptArgs`（元素 0 是产物自身，
对齐 `js_std_add_helpers`）、错误走 stderr 并退 1（对齐 `js_std_dump_error` + `exit(1)`）。

`-x`（byte swap）、`-M`/`-D`（C 模块与动态模块）、`-m`（模块）都**响亮报错**而不是接受即忽略；
`-p`/`-S` 只影响 C 符号名与 C 侧栈大小，这里没有对应物，接受并忽略。

一个真踩到的坑：产物默认依赖 registry 上的 `quickjs-pure`，而本树的能力比已发布版本新时，
那个版本没有 `eval_bytecode`，产物在 `cargo build` 阶段就挂。加了 `--lib-path`（非参考选项）
指向仓库内 crate，失败信息也直接给出这条提示。并发也修了：产物名按输出路径哈希，否则两个
`qjsc` 共用 target 目录时会在同一个 artifact 上打架。

### M11c：端到端对拍

`quickjs-cli/tests/aot.rs` 六组，**整进程**比 stdout + stderr + 退出码：普通打印、未捕获异常、
栈帧、`scriptArgs`、直接 `eval`、语法错误。6 组 2.2 秒（共享一个 target 目录）。
`quickjs-aot/tests/cli.rs` 另有 7 组选项面。

### 顺带：`is_module_source` 搬到 `quickjs-parse`

`qjsc` 需要"这段源码是脚本还是模块"这个判断，而它不该为此链接一个解释器。判定只关乎源代码
文本，于是搬进解析器；`quickjs::is_module_source` 仍然可用（重新导出）。

### BJSON 划出 M11

需求文档把 `write_object`/`read_object` 与 BJSON 写在同一行，容易读成 BJSON 属于 AOT。实测：
参考的 BJSON 测试 `import * as bjson from "./bjson.so"`，那个 `.so` 由 **`tests/bjson.c`** 用
C API 编出来；参考的 `std` 导出表里没有 bjson。它是 C API 能力，验收对象是 M15 的
`tests/bjson.c` 与 `examples/*.c`。留在 M11 只会让 AOT 的验收押在 M15 之前。

### 顺带：`scripts/publish.sh` 三处

- **用调用方的 `CARGO_HOME`**：交互式 zsh 里已经导出了一个（`$CARGO_HOME` 指向 registry 已
  预热的那份）。原来每次都 `mktemp -d` 重建一个空 home，于是每次都重下整个 index。现在只有
  config 里真的有 `[source.crates-io]` 替换时才需要拷贝。
- **拷贝缓存进 `target/publish-home`**：干净 home 的目的只是绕开**镜像**的 index（它比刚发布
  的 crate 慢一拍），不是每次从空缓存开始。
- **版本没抬时说清楚**：`quickjs-pure@0.8.0` 已发布，于是 cargo 拿*已发布的*依赖去验证它，
  而本树新加的 `is_module_source` 在那边还没有 —— 失败信息像拼写错误（`no is_module_source in
  the root`），实际要做的只是抬版本。现在直接打印这条。

### M11d：模块的 AOT（`-m` 打包整张图 + `-D` 额外模块）

计划里以为参考只靠 `-D` 显式列模块，实测不是：`qjsc -m main.js` 会顺着 requests 递归调它自己
的 loader，把每个依赖的 blob 一并写进产物，`-D` 只是追加"没有静态 import、运行时按名字要用"
的模块。所以"打包"和 `-D` 是一条路加一个补充入口，我们照做。

**名字必须一字不差，这是这一项的全部难点。** 模块在注册表里的键就是 loader 会给它的名字，即
`normalize_specifier(referrer, specifier)`。这条规则从 `quickjs-cli/src/modules.rs` 搬进
`js_parse`，由 loader、bundler、以及"没装 loader 时"的运行时三处共用——三份实现会漂移，症状是
**产物带着一个模块却报 `could not load module filename`**。搬之前对着参考测了七种拼写，包括
"`..` 抵到只剩 `.` 就不再 fold"这条怪规则。

| 参考 | 我们 |
|---|---|
| `jsc_module_loader` 递归 `output_object_code` | `bundle.rs`：从**模块自己的 requests 表**读依赖（不从源码再解一遍 import 语法），编译，递归；环在递归前标记，菱形不会打两遍 |
| `js_std_eval_binary(..., load_only=1)` | `Context::register_module(bytes)` / `register_data_module` |
| `js_find_loaded_module` 先于 `js_module_loader` | `Interp::load_module` 先按解析出的名字查注册表，再考虑 loader |
| `-D module_name` | `qjsc -D <file>`：名字即路径，与参考同形 |

**没有 loader 的运行时**：产物里没有文件系统，也就不装 loader。`load_module` 用同一条文本规则
解析后查注册表，查不到就报 `could not load module filename '<name>'`——参考对"文件不存在"就是
这么说的，比 `InternalError: no module loader is installed` 有用（后者说的是宿主配置）。

**一处比参考做得多**：数据模块。参考的 `qjsc` 会把 `type: "json"` 的依赖当 dummy C 模块发出去，
但产物运行时**仍报 `could not load module filename 'data.json'`**（实测，1.18MB 的产物）。我们
把文件字节留在包里、启动时 `register_data_module`，于是 `qjs -m` 与产物一致。有意偏离，方向是
"能用"。

**一处保留参考的坑，但会说出来**：`-D ./dep.js` 注册的是字面的 `./dep.js`，而 `import("./dep.js")`
从 `main.js` 解析出 `dep.js`。参考在此静默地运行期失败；我们构建时打 warning，指出该写
`-D dep.js`。改成双注册会掩盖真正的名字错误。

### 发布后验证（从 crates.io 上的包，不是从本仓库）

独立项目 `quickjs = { package = "quickjs-pure", version = "0.9" }`，只测这一版新增的两条：

```
2-4-6                          从源码求值（回归：v0.8.0 已能做到）
x 42 bump 43                   模块字节码按名字注册，**且上下文里没有装 loader**
invalid bytecode: …            坏 blob 响亮失败，不会跑出半个程序
```

第二条是这一版的核心：`register_module(&dep)` 之后 `eval_bytecode(&main)`，
`import { x } from "./dep.js"` 靠注册表里的名字命中——产物就是这么跑的的另一条路。
顺带确认门面把编译器也导出（`quickjs::js_compile`/`js_parse`），宿主可以自己造 blob，
不必直接依赖内部 crate。

### 验收

- `cargo test` 全绿；`cargo fmt` / `cargo clippy -D warnings` 干净
- `scripts/check.sh` 全绿：lang-diff 80/85、realworld 2/2、verify-claims 21/21、NFR-6/NFR-7
- AOT 测试网：`quickjs-pure/tests/bytecode.rs` 9 组（源码 vs blob 逐字节、按名字注册、数据
  模块、缺失模块文案）、`quickjs-aot/tests/cli.rs` 10 组、`quickjs-cli/tests/aot.rs` 10 组
  （脚本 6 + 模块 4，均整进程比 stdout/stderr/退出码）
- 新增 crate `quickjs-aot`（`publish = false`，与 `qjs` 同理：会和 C 版 `qjsc` 抢命令名）
- 拆解与 BJSON 的归属证据：新文件 [`docs/m11-plan.md`](docs/m11-plan.md)
- `docs/test262-baseline.txt.gz` 无需重新冻结：本版逐用例 +0/−0，与 v0.8.0 那份一致
  （`verify-claims` 会拿它和 `docs/test262-status.md` 互相校验）

## v0.8.0 — 2026-11-29

**这一版抬的是"现代 JS 库能不能跑"，不是"里程碑清单走到第几行"。** v0.7.0 能跑自包含脚本、
能跑 `std`/`os`，但只要 `import` 到的库里有 `#priv`，或者用了带默认值/解构的函数，就当场
SyntaxError——真实库两条都占。现在这一类跑得动了。

**为什么是 minor，且这次没有破坏性变更。** 已发布的 `pub` 项一个都没改签名，全是新增
（`Class::has_own_name`、`Interp::propkey`/`eval_strict`/`script_or_module_name`、
私有 brand 一族、`Symbol::new_private`/`is_private`、`AsyncRequest`、`computed_field_binding`、
`ANONYMOUS_BINDING`）。抬 minor 是因为能力边界变了，不是因为得跟着改调用方。

| | v0.7.0 | v0.8.0 |
|---|---|---|
| test262 `language`（可运行） | 15144/23743（63.8%） | **21612/23743（91.0%）** |
| test262 `built-ins`（可运行） | 14921/17822（83.7%） | **14947/17822（83.9%）** |
| 私有类元素 `#x`（字段/方法/访问器/brand） | 编译器报错 | 可用，含 `#x in o`、计算属性私有名 |
| 异步生成器 | `next` 直接打进函数体 | 请求队列 + `yield*` 异步协议 |
| 有默认值的函数 | 参数与函数体共用一个环境 | **两个**变量环境，参数列表在 TDZ 里 |
| 函数/类的 `name`（`NamedEvaluation`） | 三处漏命名、一处多命名 | 与参考一致 |

`language` 一次抬 **+6468 / −1**（分母不变），是项目至今最大的一跳，分五段：M10b 尺子
+405、私有类元素 +2230、异步生成器与 `yield*` +1489、模式绑定 +779、参数作用域 +566。

**已知但这一版没做**（都写在下面，不是藏在后面）：

- **`M10c` 早期错误长尾**：约 470 条「应抛 SyntaxError 却没抛」。`docs/m10-plan.md` §5 明确
  写了它**不设完成日期**——按"类"分批，每批独立可停。等它等于永远等，所以这一版不等它。
- `import.source` / `import.defer` / `import()` 的第二个参数（import attributes）：约 290 条，
  是三个**提案**特性，不是缺陷。
- **mapped `arguments`**：sloppy 模式下 `function f(a){ a = 2; return arguments[0] }` 应得 2，
  我们得 7。映射本身没实现（有参数表达式时恒为 unmapped，那部分是对的）。
- **解构的外层形状**：参考把初始化器排到模式代码之后形成回环，我们内联在默认值分支里。
  行为一致，字节码不一致。

### M10b：把尺子修准（+405 / −1）

三件事都是"测量工具本身有问题"，而选型正在用这些数字。

**`qjs -I` 从来没生效过。** `-I`/`--include` 被解析、写进 `--help`、然后被丢掉——第四个"接受即
忽略"的选项。参考用它在**同一个 realm 里以全局脚本**求值若干文件，再跑主文件；这正是给**模块**
装 helper 的唯一办法（模块看不见另一个模块的绑定，但看得见全局）。实现之后 test262 的模块测试
拿到了 `assert`/`$262`，`language` 里 163 条 `'assert' is not defined` 归零。顺带把 `--strict`
也实现了（`JS_EVAL_FLAG_STRICT` 的等价：整个脚本从第一个字符就 strict），主文件读失败的消息也从
`qjs: cannot read … (os error 2)` 改成参考的 `perror` 形态 `<path>: <strerror>`。

**脚本里的 `import()` 曾按进程工作目录解析。** `dynamic_import` 只从模块栈取 referrer，
脚本没有模块栈，于是 `await import('./module-code_FIXTURE.js')` 找不到就在旁边的文件。参考用的是
`JS_GetScriptOrModuleName(ctx, 0)`——最内层帧的文件名，不区分模块还是脚本。改成读帧之后
`expression/dynamic-import` 一个目录 **408 → 647**。

**写进 checkout 的测试副本泄漏成"新测试"。** 被打断的运行留下 `__qjs_runner_*`，目录扫描会把它
当测试再跑一遍（出现过 `__qjs_runner___qjs_runner_…`，以及一条
`could not load module filename 'true'`）。现在"写在哪就清哪"，扫描也跳过这个前缀。
模块测试不再跑两遍（模块没有 sloppy 模式）；`negative: runtime` 的模块用例改用一个探针模块
`import()` 它并打印构造器名——模块不能包 `try`（`import`/`export` 不许进块），而 `import()` 的
rejection 正是它抛出的值。

结果：`test/language` **15144 → 15548（+405，-1）**。那 1 条是
`module-code/source-phase-import/import-source.js`，原来靠"referrer 为空导致加载失败"混过去，
现在失败得有理（差别在模块图遍历顺序：先 Load 全图再 Link，我们在 Link 时就报 export 缺失）。

### M10b：class 字节码对拍，挖出三个静默错

`disasm_diff` 的比较方式改成**按函数头配对**（函数先后顺序不参与，函数内部仍逐字节比）。它当场
挖出三个"不报错、只给错值"的 bug：

| bug | 症状 |
|---|---|
| 类体不是 strict 解析的 | `class C { m() { x = 1 } }` 创建**隐式全局**，参考抛 `ReferenceError` |
| 基类构造函数的字段在函数**尾部**才装 | `class C { x = 1; constructor(){ print(this.x) } }` 打印 `undefined`（参考 `1`） |
| 派生构造函数在 `super()` 之后也不装 | `constructor(){ super(); print(this.x) }` 同样是 `undefined` |

第三条的修法就是照参考在**每个 `super()` 调用点**发 `emit_class_field_init`，不是在函数尾发一次。
顺带对齐：`<class_fields_init>` 是 `const` 且在 heritage 之后声明，构造函数的常量池槽位取成员之后
的下一个（参考在类解析结束时才 patch 这个操作数）。这三处一改，`close_loc`、`var_ref_count`、
槽位编号自动对上。

还没对上三处（测试标 `#[ignore]`，清单写在 `docs/m10-plan.md` §4.3）：static 方法的函数位置、
计算属性方法的发射顺序、派生构造函数序言里的 `this.active_func`/`new.target`/`get_loc_checkthis`。
都是"字节码不同、行为相同"，留到 M10a 之后与私有元素的编译一起收。

### M10a：私有类元素（字段完成，方法/访问器留待下一步）

**a1 符号模型。** `JsSymbol` 加 `private` 标志（参考的 `JS_ATOM_TYPE_PRIVATE`）。私有名是对象
上的**普通自有属性**，只是没有枚举路径能看见它——`Object.getOwnPropertySymbols`、
`Reflect.ownKeys`、`JSON.stringify`、spread、`Object.assign` 全部经过同一个出口，在那里过滤即
成立。

**a2 私有字段。** 编译器给每个 `#name` 一个类作用域 `const` 绑定，`define_class` 之后发
`private_symbol "#x"` + `put_loc` 填上：私有名因此像普通类作用域变量一样解析（包括穿过嵌套
函数的闭包），而在类外根本无法命名。运行期补 `private_symbol`、`define_private_field`、
`get_private_field`、`put_private_field`、`private_in` 五个 opcode，错误消息与位置照参考
（`private class field '#x' does not exist` / `already exists` / `object is not extensible` /
`invalid 'in' operand`）。

这条线路上撞出两个**静默给错值**的既有 bug：

| bug | 症状 |
|---|---|
| 计算属性字段的键与值**顺序颠倒** | `class C { ["a"] = 1 }` 得到 `{1: "a"}` |
| 计算属性字段的键**每实例重算** | `class C { [k] = 1 }` 在 `new` 时读 `k`；参考在类定义时求值一次，存进 `<computed_field>N` 绑定 |

顺带四处早期错误对齐：`delete o.#x`（含括号与调用包裹的形式）报
`cannot delete a private class field`；`# x` 报 `invalid first character of private name`；
`#constructor` 与 `get`/`async`/`* constructor` 报 `invalid method name`；
`for (#f in v;;)` 与嵌套的 `#f in #f in o` 报 `unexpected token in expression: '#f'`
（`#x` 只在 `in` 可用处才是一个表达式）。

**没做的**：私有**方法**与访问器（brand 检查）。机制已经摸清并写进 `docs/m10-plan.md` §4ter，
包括 `#a<set>` 这个双绑定、`add_brand`/`check_brand` 的栈形状，以及类级与实例级 brand 的发射
位置——留作下一轮，它牵着约 580 条 test262 用例。

### M10a：私有方法、访问器与 brand

私有**方法**不是属性。类把每个方法体存进类作用域绑定，再给每个实例盖一个 **brand**，使用点
先查 brand 再运行——这就是"类外的对象不能调用它"的全部机制。

| 成员 | 类作用域绑定 | 读 | 写 |
|---|---|---|---|
| `#m(){}` | 函数对象 | `obj; #m; check_brand; nip` | `throw_error`（只读） |
| `get #a(){}` / `set #a(v){}` | 两个绑定：`#a` 与 `#a<set>` | `obj; #a; check_brand; call_method 0` | 经 `#a<set>` |
| `#x = v` | 私有 symbol | `obj; #x; get_private_field` | `obj value insert2; #x; put_private_field` |

**brand 有两个槽，不能合并。** `[[PrivateBrand]]` 在每个类自己的 home object 上（实例方法用原型，
静态方法用构造函数）；"携带的 brand"是对象上的一个**集合**——`class D extends C` 两半都有私有
方法时，一个 D 实例同时带 C 和 D 的两个 brand。第一版把它们合成一个字段，于是
`add_brand(obj, home)` 在 obj == home 时（静态私有方法的正常形态）把自己判成"已存在"，
163 条用例报 `TypeError: private method is already present`。

顺带对齐的接口细节：私有访问器对必须 `static` 一致；字段或普通方法后面不能再跟同名成员
（规则是"一个 getter、一个 setter，且不出现在别处"，我们原来漏了"第一项必须是访问器"）。

**顺带修掉两个非私有 bug：**

- **`Object.prototype.propertyIsEnumerable` 把符号键字符串化**，于是所有用 `verifyProperty`
  验符号属性的测试都报 "descriptor should be enumerable"，而属性明明可枚举。
- **`get_async_iterator` 在 `@@asyncIterator` 存在但不可调用时退回 `@@iterator`**。规范要求
  直接 TypeError——不可调用不等于不存在。

还有一条与匹配度有关的真 bug：`put_loc`/`get_loc`/`set_loc` 的**八位短码形式**（槽位 4–255 用
`put_loc8`）从未生成过，而参考一直用它。影响的不是行为而是每一个局部变量超过 4 个的函数的
字节码长度——也就是每一个类。

### 异步生成器与 `yield*`

异步生成器**不是**一个返回 promise 的函数，是一个**队列**。每个 `next`/`return`/`throw` 是一个
请求，按顺序服务；体内的 `await` 挂起的是驱动器，不是当前请求。原来每条请求直接打进函数体，
于是"先调用三次 `next` 再等"的语义全错：最后一个参数被投给了任意一个活着的挂起点，
`var a = yield 1; var b = yield a` 里 `a` 和 `b` 拿到同一个值。

补上请求队列（`VecDeque` + `busy`，队首在自己的 promise settle 之前一直留着）、完成态的直接应答
（`return(v)` 还要先 await `v`）、以及 `yield*` 的异步协议（`for_await_of_start` + 每步 `await` +
`get_field value; async_yield_star`）。`yield v` 与 `return v` 现在都先 settle `v`。

**顺带修掉四个静默错：**

| bug | 症状 |
|---|---|
| `initial_yield` 发在**参数之前** | `function* g(a = sideEffect())` 调用时不跑 `sideEffect()`，推迟到第一次 `next()`；`function* g(a = (()=>{throw})())` 根本不抛 |
| `return_async` 不算终止指令 | 生成器体末尾的 `return` 后面又跟一条隐式的 `undefined; return_async` |
| `yield*` 的 `throw` 被体自己的 `catch` 吞掉 | 调用方的 `throw()` 必须转发给内层迭代器的 `throw`；生成器状态原来不区分停在 `yield` 和停在 `yield*` |
| `IteratorClose` 是空实现 | `break` 跳出 `for of` 从不调用内层 `return` |

以及两个 `super` 作用域错：`this.active_func` 与 `new.target` 只看当前帧的 callee，而箭头函数
读的是**书写位置所在函数**的——这是词法关系不是栈关系。`iter.return = () => super()` 这种逃出
构造器的箭头被回调时，`super()` 要么"不是构造器"要么"必须用 new 调用"。改成照参考的做法给外层
函数加 `this.active_func` / `new.target` 本地变量，箭头通过闭包读。

### 模式绑定：默认值命名、catch 解构、转义关键字

三类问题，共用一个根源：**绑定的不只是值，还有值的名字与作用域**。

| 修的东西 | 症状 |
|---|---|
| 模式默认值里的匿名函数没有名字 | `var {e = function(){}} = {}` 的 `e.name` 是 `""` 而不是 `"e"`。ES2018 起**赋值**模式也一样（`[f = () => {}] = []`），所以这是 `NamedEvaluation` 的两处而不是一处 |
| `catch` 参数不能解构 | `catch ({a})` / `catch ([e, ...r])` 直接报「not supported」。参考把这些名字声明成 `let`（`catch (e)` 才是 `catch e`），但**不进 TDZ** |
| 转义拼写被当成关键字 | `({ \u0067et x() {} })` 被当成 getter。转义过的词只是标识符：作为属性名合法，作为名字不合法 |
| `new import(x)` 只在顶层被拒 | 嵌套时（`() => new import('')`）不报错。`ImportCall` 是 CallExpression，`new` 只吃 MemberExpression；`import.meta` 反而是 MemberExpression，`new import.meta()` 只能运行时失败 |
| 模式里的成员目标 | `[o.y = 42]`、`for ([o.y = 42] of …)` 报「invalid destructuring target」——`pattern_to_expr` 把 `Member`/`Object` 变成了占位符 `null` |

顺带把对象解构的读取指令对齐参考：目标是嵌套模式时用 `get_field2`（一次完成复制+读取），
否则 `dup; get_field`；`for await` 与 `try/catch` 的形状也补齐了 `emit_iterator_close` 那一半。

test262：`language` 20267 → **21046（+779 / -0）**，`built-ins` 14947 不变。
新增 `crates/quickjs-cli/tests/binding_patterns.rs`（3 组整进程对拍）。

### 参数作用域

有默认值（含模式内嵌套的默认值）的函数，参考给它**两个**变量环境：参数列表自己一个，函数体
另一个。这一轮补上了这两个环境的分离，以及它带来的全部后果。

| 之前 | 现在 |
|---|---|
| `function f(a = a){}` 返回 `undefined` | 抛 `ReferenceError`——参数作用域**在 TDZ 里** |
| `function f(x = y, y){}` 返回 `undefined` | 抛 `ReferenceError`——后面的参数还不存在 |
| `args: <null>`（有默认值的普通参数也是） | `args: a`——参考按 `add_arg(name)` 命名 |
| 参数映射成两个 `var` 本地 | 一个 `let`（参数作用域）+ `set_loc_uninitialized`，字节码逐指令一致 |

关键设计：**函数体读的是参数槽，不是参数作用域的那个 `let`**。列表用 `set_arg` 把替换值写回槽，
所以 `function f(a = 1){ a = 9; return a }` 得到 9；而在默认值里写 `a = 5` 只动参数作用域的
副本，函数体看不见——`function f(a = 1, b = (a = 5)){ return a }` 因此是 1，与参考一致。
模式绑定的名字没有槽，于是列表结束后有一趟「参数作用域 → 函数体 `var`」的拷贝，读用
`get_loc_check`。

`arguments` 在有参数表达式时永远是 **unmapped**（`special_object 0`），因为没有任何一个参数能被
反射进去；`emit_scope_enter` 也移到参数之后——函数体的 `let` 在默认值跑的时候还不存在。

### 顺带修掉三个名字相关的错

| bug | 症状 |
|---|---|
| `is_anonymous_function_definition` 不看括号 | `[f = (function(){})] = []` 的 `f.name` 是 `""`，应为 `"f"` |
| 匿名类若自带 `static name` | `xCls2 = class { static name(){} }` 被改名，规范要求「已有 own `name` 就不命名」 |
| `define_field` 在**运行时**给每个函数值命名 | `{xId: (0, function(){})}` 得到 `xId`。命名是编译期决定（`set_name`），只有 `NamedEvaluation` 的形态才该有 |

### 顺带修掉三个作用域/早期错误

- **块的 `let` 没有盖住参数**：`function f(a){ { let a = 2 } }` 写进了参数槽——`resolve_slot` 在
  走块链之前就返回了 `Slot::Arg`。参数槽现在是块链之后的答案。
- **`export`/`import` 声明只允许模块顶层**：`class C { m() { export default 1 } }` 之前一路编译到
  `module_meta()` 里 panic（34 条）。解析器现在按作用域深度拒绝。
- 转义拼写的 `\u0061sync` 在表达式位置仍被当成 `async` 关键字（`{ async function(){} }` 的反面），
  现在只有未转义的拼写才算。

### 发布后验证（从 crates.io 上的包，不是从本仓库）

按惯例用一个独立项目 `quickjs = { package = "quickjs-pure", version = "0.8" }` 拉回来验，
**只测这一版新增的能力**，不重测 0.7.0 就已经好的东西：

```
2,g,2,true,false          class C { #x = 1; static #s = 2; #m(){} get #g(){} static has(o){#x in o} }
closure sees param: 1     function f(a = 1, p = () => a) { a = 2; return p() }  —— 闭包读参数作用域
body sees arg: 7          (function ({a = 7}) { return a })({})
tdz: ReferenceError       (function (x = x) {})()
async gen: 1+2+3          for await (const v of outer()) push —— yield* 走异步协议
names: ["f","","cls","function"]   [f = (function(){}), xF = (0, function(){}), cls = class {}, xCls = class { static name(){} }] = []
```

最后一行是这一版修的三处命名边界同时在场：括号要看穿（`"f"`）、序列表达式不算
（`""`）、自带 `static name` 的类保持自己的方法（仍然是 `function`，不是被改名的字符串）。

### 验收

- `cargo test` 全绿；`cargo fmt` / `cargo clippy -D warnings` 干净
- `scripts/check.sh` 全绿：lang-diff 80/85、realworld 2/2、verify-claims 21/21、NFR-6/NFR-7
- 新增 `crates/quickjs-cli/tests/parameters.rs`（5 组整进程对拍）；`disasm_diff` 累计 422 条
  字节码用例逐指令一致，本轮新增的 `parameter_scopes_match_the_reference` 一条不忽略
- `docs/test262-baseline.txt.gz` **在发布前重新冻结**（17822 可运行 / 14947 通过 / 2875 失败 /
  6063 跳过），此后任何回归都能拿它做集合差分

## v0.7.0 — 2026-11-28

**这一版抬的是"能不能被嵌入使用"，不是"语言覆盖面"。** v0.6.1 之前它只能在命令行里跑
自包含脚本：没有文件、没有环境变量、没有定时器，`--std` 报 `not implemented yet`。现在
`qjs --std` 跑的是参考实现那一整套宿主 API，`qjs -i` 跑的是**参考自己的 `repl.js`**。

**为什么是 minor。** 改了已发布的 `pub` 项，没有兼容写法：

| 变更 | 从 | 到 |
|---|---|---|
| `Interp::property_key` | `&Value -> PropertyKey` | `&Value -> JsResult<PropertyKey>` |
| `Class`（AST） | — | 新增字段 `body_end` |
| `ClassElement::StaticBlock` | `{ body, span }` | `{ body, body_start, span }` |

`property_key` 那条是**修 bug 必须的**：它原来把 `ToPrimitive` 抛出的异常吞掉、换成
`[object Object]` 继续算，于是 `Object.hasOwn(obj, {toString(){throw 1}})` 得到 `false`
而不是抛出。要让它能抛，签名就得能返回错误。AST 两处是位置信息的修正，见「栈帧」一节。

| 能力 | v0.6.1 | v0.7.0 |
|---|---|---|
| `std` / `os` 宿主模块 | 不存在，`--std` 报错 | `std` 文件对象（17 方法）、`printf`、`parseExtJSON`、环境变量、`loadFile`；`os` 文件/目录/进程/时间/终端面，`setTimeout`/`setReadHandler` |
| 事件循环 | 不存在 | timer + 微任务排空，`os.setTimeout` 按参考的形状（**没有** `setInterval`） |
| REPL | 不存在 | `qjs -i` 跑参考的 `repl.js`：行编辑、着色、补全、`\h` |
| class 静态块 `static { … }` | 编译器报错 | 可用，含 `super.x` 与 `super.x = v` |
| 语法错措辞与参考一致率 | 2.3%（93/4055） | **44.5%** |
| test262 `built-ins` | 14907/17822（83.6%） | **14921/17822（83.7%）** |
| test262 `language` | — | **15144/23743（63.8%）** |
| 引擎依赖（NFR-7） | 零依赖 | 仍零依赖：`tokio`/`rustix` 只进 `quickjs-host` |

`built-ins` 只涨 14 例，因为这一版的工作几乎都在 `language/` 与宿主层：两个 class 目录
1904→1946、1728→1749（**+63，-0**），`language` 总计 **+80**。

### 加：`std`/`os` 宿主模块与事件循环（M9）

新增 `quickjs-host` crate，等价于参考实现的 `quickjs-libc.c`：它坐在引擎**旁边**而不是
里面。`tokio`（timer + fd 就绪）与 `rustix`（syscall 的安全封装）只允许出现在这一层，
NFR-7 的断言守着引擎那侧的 `cargo tree` 必须为空。

验收基准是参考自己的 `tests/test_std.js`，方法是拿同一个探针脚本跑 `qjs --std` 并与参考
**逐字节**比对。逐个函数对下来，有三件事是猜不中的：

**`os` 的失败约定有两套，不是一套。** 二元组返回 `[value, 正 errno]`
（`stat`/`lstat`/`readlink`/`realpath`/`readdir`/`getcwd`/`utimes`），裸值返回**负** errno
（`open`/`close`/`seek`/`read`/`write`/`mkdir`/`remove`/`rename`/`chdir`）。第一版写成一致
的一套，31 条用例错了 13 条。另有两处不规则：`isatty` 返回裸 Boolean，`pipe` 返回裸
`[r, w]`。都不是笔误，是参考本来的形状。

**`std.parseExtJSON` 不能用 `serde`。** 实测它对扩展方言需要的 12 项特性**全部拒绝**
（注释、行注释、裸键、尾逗号、单引号、`+1`、`0o10`、`0xa0`、`Infinity`、`NaN`、`.1`、
换行续行）——serde 实现的是 JSON 的严格**子集**，这里要的是**超集**。参考的做法也不是
"预处理成标准 JSON 再解析"，而是同一个解析器加 `JS_PARSE_JSON_EXT` 标志位，所以照做：
`Parser` 加 `ext: bool`，每处放宽各自门控。这样 `JSON.parse` 保持严格，两条路径共享同一套
错误位置。顺带修掉一个预存在 bug：`JSON.parse("+1")` 和 `JSON.parse(".1")` 一直是成功的。

**`os` 里一个 `unsafe` 都没有。** 把脚本给的 fd 数字变回描述符本来需要
`BorrowedFd::borrow_raw`（`unsafe`），解法是一张 `fdtable`：宿主持有 `OwnedFd`，只把数字
交给脚本，读写走 `OwnedFd::as_fd()`。副作用是"宿主不持有的 fd 报 EBADF"，结论与参考真去
`read(999)` 拿到的相同。

**`os.setInterval` 不存在，而且不能加。** 浏览器心智会让人反射性地加上它，但参考里
`grep -c setInterval quickjs-libc.c` 是 0。加了它等于给引擎一个参考产不出来的 timer，
差分测试根本没有东西可比。

### 加：REPL——跑参考的 `repl.js`，不重写

`qjs -i` 加载的是参考仓库里 `repl.js` 的原文，行编辑、语法着色、补全、`\h` 帮助全是它的
代码。为此补了四处引擎能力，每一处都是被 REPL 逼出来的：

- **`std.evalScript` 的 `async` 选项**：参考用 `JS_EVAL_FLAG_ASYNC` 把完成值走 promise
  送回，形状是 `{value: …}` 且**不隐式 await**；语法错同步抛（promise 还不存在）、运行时错
  reject、成功则 resolve。
- **`backtrace_barrier` 截断栈**：让 REPL 只报刚求值那行，不把 readline 循环也报出来。
  屏障必须在**编译前**建立——语法错的栈也要截断。
- **native 帧要按深度交错**：原来的 `stack_trace` 把所有 native 帧排在最前，理由是
  "native 从不重入 JavaScript"。`std.evalScript` 重入了，前提不再成立。
- **`std.in.fileno()` 必须是 0**：原先 `std.in` 持有 `dup(0)` 并报 3，而 `repl.js` 把读
  处理器装在 `os.setReadHandler(std.in.fileno(), …)` 上，于是等的是一个终端永不写入的
  描述符——打印提示符后永久静默。

一处**刻意**与参考不同：管道 stdin 到 EOF 时参考会挂死（CPU 100%），我们干净退出。复刻一个
挂死不是值得保留的行为。

### 修：一个静默给错的窥孔（`dup; put; drop; get` → `set`）

REPL 曾被它挡住。`emit_var` 的窥孔把 `dup; put_x; drop; get_x` 折成 `set_x`，只在**顺序
落下**时等价。当跳转**落在**那条 `get_x` 上（`if` 体结束、`switch` case、循环头），删掉它
就把跳转重定向到后一条指令，于是 `return` 在空栈上执行。

危险在于它不报错，只给 `undefined`，所以大量测试碰巧通过——值恰好等于前一条语句留在栈上的
东西。修法：被跳转指向的 `drop`/`get` 不能折叠。回归覆盖两层：`run.rs` 断言运行时行为
（`if`/`switch`/`while` 三种标签位置），`disasm_diff.rs` 用 6 条字节码逐字节对拍。

### 修：栈帧位置

参考只在少数算子处 `emit_source_pos`：成员选择、调用、赋值、二元/一元运算、
`return`/`throw`、变量**读取**。我们原来给每个表达式节点都记一条，多出来的条目污染了位置
继承——`using` 的处置尾声没有自己的位置，于是继承到最后一条记录，报 `1:26`（声明处）而不是
`1:35`（`{ [Symbol.dispose]: 1 }` 里那个 `.`）。

三处配套修正：位置表从 pc 0 起就播种函数自身的定义位置（`compute_pc2line_info` 用
`fd->source_pos`），否则无自写位置的函数退化成 `(file)`；无显式构造器时合成构造器建在类体
的 `}` 上（`js_parse_class_default_ctor` 拿 `s->token.ptr`），于是 `1:25` 而非 `1:1`——这
就是 `Class::body_end` 的来由；`super` 的错误位置是关键字**之后**的 token（参考先
`next_token` 再检查）。

### 修：两处 native 构造器行为

`BigInt`/`Symbol` 在参考里是 `JS_CFUNC_constructor_or_func`：`[[Construct]]` **存在**，
拒绝发生在原生函数**内部**，所以栈里有 `at BigInt (native)`。我们原来在进入之前就拒了，
少一个帧；错误名也要按 `new.target` 取（`class B extends BigInt{}; new B(1)` →
`B is not a constructor`）。

同时修掉一处真实的状态泄漏：`construct()` 里 `pending_new_target` 用 `?` 提前返回时不还原，
构造失败之后**所有** native 调用都被误判为"在构造中"。症状是 `var s=Symbol(); new
FinalizationRegistry(1)`（抛错）之后 `Symbol()` 报 `FinalizationRegistry is not a
constructor`。

### 加：class 静态块

静态块不是类的成员，是一段在类定义走到它时立刻执行的语句。参考把它编成一个函数塞进**静态
字段初始化器**里调用，所以真正的改动是让初始化器也能装语句、并按源码顺序交错
（`static a = 1; static { this.a = 2 }` 与反序结果不同，不能拆成两个 pass）。

静态块函数在参考里没有 `this`/`new.target`/`arguments`，`super` 有但 home object 没有
——这正好是**箭头函数**的形状，所以编译端就编成箭头。途中挖出两个早已存在的 bug：

- **`super` 在箭头里一直就是错的**：`super_base()` 一律发 `special_object 4`，对箭头压出来
  是 `null`，于是 `class C extends B { n(){ return () => super.m() } }` 抛
  `cannot read property 'm' of null`。按参考的 `resolve_pseudo_var` 补了 `<home_object>`
  局部（与 `this`/`new.target` 完全同构）。
- **`get_super_value` 的栈效应是 3 进 1 出，我们做成了 3 进 2 出**：`receiver` 读了没消费，
  多出来的 `this` 正好落在调用指令找函数的位置，于是 `print(super.p)` 报
  `class constructors must be invoked with 'new'`。它只在结果被消费的位置可见
  （`return super.x` 把结果留在上面，谁也碰不到残留），所以长期没被发现。

`super.x = v` 顺带可用（`insert4` + `put_super_value`；复合与逻辑赋值先 `to_propkey` +
`dup3`，保证计算键只求值一次），运行时补了 `insert4`/`dup3`。早期错误一并按参考对齐：
`return` 报 `return in a static initializer block`、`arguments` 被禁、`await` 在块内是保留字
（但在箭头体内不是——参考那个"向上找祖先"的循环在箭头体就断了）、`super()` 不许、
`new.target` 合法且为 `undefined`、`var` 合法（参考不实现 spec 那条禁令）。

### 加：顶层 `await`、语法错措辞对齐、早期错误对齐

三层都先把判定做成可执行的差分，再改代码：

- **顶层 `await`**：`JS_EVAL_FLAG_ASYNC` 的可挂起脚本，`parse_suspensible_script` +
  `compile_script_suspensible`。
- **语法错措辞**：`parse_oracle.rs` 只对拍接受/拒绝、不验文本，所以措辞完全没被测量过——
  动手前对齐率 **2.3%**（93/4055），408 类不同形状。关键发现是参考只有**一条**通用 token
  消息，且 `%.*s` 是 token 的**原始源码切片**（文件结束打印 `''`，字符串连引号一起打印），
  不是描述。对齐后 **44.5%**。
- **早期错误**：重复声明四条消息按冲突绑定**在哪里**分开（同作用域 lexical / 顶层 `var` /
  函数内 `var` / 同体简单形参）；重复参数两条消息、两个判定时刻（参数解析期 vs 收尾）。

这三族都属于"接受一个本应拒绝的程序"这类静默错误，所以判据都是**消息 + 位置**逐条与参考一致。

### 修：`scripts/publish.sh` 的两处"检查在，但拦不住"

**一、一个检查在 macOS 上从来没跑过。** "path 依赖必须带 version" 那条检查写成了多行
`sed -nE`：GNU sed 接受，BSD sed 报 `extra characters at the end of p command`。报错进
stderr，管道状态取自后面的 `grep`，于是**在 macOS 上这条检查静默失效**——而这正是它两代前
被重写的原因（上一代是 `grep -q … | grep -v …`，`-q` 不打印任何东西，第二个 `grep` 永远看
不到行）。改成 `awk`：没有方言差异，并用"故意写坏一个 manifest"验证了两个方向都能触发。

**二、`--registry crates-io` 只解决了一半问题。** 脚本注释一直写着"这台机器把
`crates-io` 换成了镜像，所以发布时点名 `--registry crates-io`"。但那个参数只改**上传**目标，
**依赖解析**仍然读 `[source.crates-io]` 指的索引，也就是镜像。0.7.0 就是在这里挂的：
`quickjs-compile` 要 `quickjs-parse = "^0.7"`，crates.io 一分钟前已经有了，镜像还没有，
于是 `candidate versions found which didn't match: 0.6.1, 0.6.0, …`。镜像本来就落后，
而上架要满足的是 crates.io。现在整段打包/预检/上传都在一个**没有源替换**的临时
`CARGO_HOME` 里跑（只带 `credentials.toml`）：修完之后 `cargo package` 与
`publish --dry-run` 对五个 crate 全部 `ok`，修之前 compile/pure 两个是
`skipped (a dependency is not published yet)`——**一条永远不会红的预检，正是它会放过的错误**。

### 顺带：`TEST262_SIGNATURES=1` 现在给出每个失败形状的一个例子

之前只有计数。"245 Expected SameValue(" 是个没人能动手的数字——要找一个实例得重跑几分钟
套件。加一行的成本，换掉的是这一次选型里的全部猜测：`import defer` 那 93 条、
module 测试缺 harness 那 163 条，都是这个改动当场指出来的。

### 测量：`language` 的 8599 条失败长什么样

下一阶段做什么不该由里程碑清单的下一行决定，所以先量（拆解见
[`docs/m10-plan.md`](docs/m10-plan.md)）：

| 条数 | 是什么 |
|---|---|
| **3451** | 私有类元素 `#x`——编译器明确报"不支持" |
| 1180 | "应抛未抛"（`Test262Error`/`TypeError`/`SyntaxError`/`ReferenceError` 四个签名） |
| 303 | 期望解析期 `SyntaxError`，我们接受了 |
| 163 | `ReferenceError: 'assert' is not defined`——**我们 runner 的问题**，模块测试没拿到 harness |
| 106 | 模块 fixture 路径重定向没做——同上 |
| 91 | 解构形式的 catch 参数，编译器没实现 |
| 93 | `import defer`——**参考实现也没有这个提案**，不跳过的理由见 m10-plan §3.3 |

结论：**私有类元素一个人占 40%**，所以下一步是语言收尾，AOT/BJSON 顺延为 M11。

### 验收

- `cargo test` 全绿；`cargo fmt` / `cargo clippy -D warnings` 干净
- `scripts/check.sh` 全绿：lang-diff 80/85、realworld 2/2、verify-claims 21/21、NFR-6/NFR-7
- test262 `built-ins` 14907→**14921**/17822（83.7%），逐用例差分 **+14 / -0**
- test262 `language` **15144**/23743（63.8%）
- `qjs --help` / 用法错误与参考逐字节一致；`qjs --std` 的探针脚本逐字节一致
- `qjs -i` 跑参考的 `repl.js`，结果输出逐行一致

**已知缺口**（都是响亮失败）：私有类字段 `#x`（编译器报错；它是 `language` 失败里最大的单一
来源，3454/8599）、`--memory-limit`/`--stack-size` 解析了但仍不生效、resizable
`ArrayBuffer`、`RegExp.escape`/lookbehind/`v` 模式的 emoji 字符串属性、
`Function.prototype.toString` 返回 `[native code]`。

## v0.6.1 — 2026-11-27

**这一版的主要成果不是"多修了几个测试"，而是把账算对了。**

上一轮结束时是 14910/18487（80.7%）。但那个分母里混着 550 条**根本跑不起来**的用例：
它们标着 `features: [resizable-arraybuffer]` 之类，而引擎没有对应 API，于是死在 test262
自己的辅助函数上，被统计成"答题错"。补全跳过表之后分母变成 17822，通过率 83.6%。

**记这一笔是因为它改了后面所有决策的依据**：之前按"失败数量"排序，`Array`（363 条）排在
`ArrayBuffer`（155 条）前面；剔掉假失败后可以看出，前者大半是同一个后加的提案没实现，
后者才是引擎的真缺口。

| | v0.6.0 账上 | 剔掉假失败 | 修完之后 |
|---|---|---|---|
| 可运行 | 18487 | 17822 | 17822 |
| 通过 | 14910（80.7%） | 14885（83.5%） | **14907（83.6%）** |
| 失败 | 3577 | 2937 | 2915 |

**修掉的三处"参数被静默忽略"**：

- `JSON.stringify` 的 replacer（函数形态与键名数组形态语义不同，用一个枚举分开）
- `JSON.parse` 的 reviver（`InternalizeJSONProperty`：自底向上，返回 `undefined` 即删除该属性）
- JSON 字符串里的原始控制字符（此前 `JSON.parse('"a<TAB>b"')` 成功，语法要求 `SyntaxError`）

**修掉一处真实语义错误**：`Array.prototype.sort` 把空洞也拿去排序，于是空洞变成 `undefined`
且位置漂移。规范要求空洞排在末尾且从不传给比较函数。

**跳过表本身也修了两处**：漏了六个引擎确实没有的 feature（`resizable-arraybuffer` 等 461+89+
70+21+15+61 条）；以及 `regexp-modifiers` 被**误**跳过——那 147 条大多是负向用例，"引擎拒绝
修饰符"恰好就是期望答案，跳过等于抹掉 77 条真实通过。

**里程碑重排**（用户决定，理由记在 README）：`Atomics`/`SharedArrayBuffer`、`Temporal`、
`Intl` 三项明确**不做**——前两者在单线程引擎里无法真正执行其语义，后者与零依赖前提冲突。
`std`/`os`/事件循环（M9）提前到下一项，因为"能嵌入当脚本引擎用"才是可用性边界。

## v0.6.0 — 2026-11-27

**为什么是 minor 而不是 patch。** 这一版改了已发布 API 的签名：
`quickjs_pure::regexp::Regex::exec_at` 从 `&[char]` 变成 `&[u32]`，`Node::Char` 与
`ClassSet` 的成员从 `char` 变成 `u32`，`builtins::regexp::exec_on` 从 `&str` 变成
`&Wtf8`。这三处都是 `pub` 项，改动是为了让孤立代理项能参与匹配（`char` 装不下它），
没有兼容的写法。0.x 的破坏性变更按 semver 抬 minor，所以是 0.6.0 而不是 0.5.1。

新增 crate `quickjs-regexp`：正则引擎原本在 `quickjs-pure` 内部，但字面量要在**解析期**
校验，而 `quickjs-compile` 在 `quickjs-pure` 之下——两边都需要它，只能下沉。零依赖。

| 能力 | v0.5.0 | v0.6.0 |
|---|---|---|
| `\p{…}` Unicode 属性转义 | 只有 `Lower`/`Upper`，其余报错 | 全部单码点属性，606/613 |
| 正则字面量的 early error | 运行期才报 | 编译期，且带 `SyntaxError:` |
| `WeakMap`/`WeakSet`/`WeakRef`/`FinalizationRegistry` | 不存在 | 全套，297/298 |
| 孤立代理项参与匹配 | 不可能（`char` 装不下） | `u32` 码点，`\p{Cs}` 可匹配 |
| test262 可运行通过率 | 72.3%（13371/18487） | **80.7%（14910/18487）** |

两处文档与事实不符一并改了：README 的 M7 写着"缺 Unicode 属性表"（已补），M8 写着
`WeakMap` 家族"均为 `undefined`"（已实现）；`scripts/publish.sh` 的发布顺序漏了新 crate，
预检容忍"依赖尚未发布"所以照样变绿，而真实上架会在 `quickjs-compile` 处失败。

### 加：`WeakMap`/`WeakSet`/`WeakRef`/`FinalizationRegistry`（+324 例）

引擎按引用计数释放，最后一个强句柄消失的瞬间就回收，所以 `WeakGc`（本来就有）已经具备
"不持有强引用、不参与环检测"两件事。于是 `WeakMap` 的条目**恰好在键死亡时消失**，不需要
第二遍清扫阶段，也不需要追踪式收集器。终结回调在 `drain_jobs` 的任务边界排空，而不是在
`Drop` 里跑脚本（那是最坏的重入场景）。

四处语义被用例纠正：构造器须 `Get(instance,"set")` 再逐条 `Call`；`unregisterToken` 可以
是 target 而 held value 不行；`getOrInsertComputed` 回调后**无条件**覆盖；
`CanBeHeldWeakly` 拒绝注册 Symbol。

**顺手修掉一个 use-after-free**：`quickjs-gc` 的 `release()` 先调 `drop_fn` 再读 header，
而丢弃值的过程可能放掉指向本盒的最后一个 `WeakGc` —— `WeakMap` 的弱边正是这个形状 ——
于是 header 被释放、后续读取越界。

### 加：`Set` 的七个集合方法、四个 URI 全局、`AggregateError`（+567 例）

`union`/`intersection`/`difference`/`symmetricDifference`/`isSubsetOf`/`isSupersetOf`/
`isDisjointFrom`，以及 `encodeURI`/`encodeURIComponent`/`decodeURI`/`decodeURIComponent`
与 `AggregateError`。

### 修：`String.prototype` 把 `ToString` 写成了 brand check（+358 例）

`String.prototype.slice.call(1)` 这类调用此前抛 `TypeError`，而规范要求先 `ToString` 再
操作。例外是 `toString`/`valueOf`，它们确实要求 `this` 是字符串。

### 修：`ToBigInt` 被写成了 `BigInt(value)`（+219 例）

TypedArray 写入 BigInt 元素时只接受 `Value::BigInt`，其余一律 `TypeError`。规范要求走
`ToBigInt`：String → `StringToBigInt`（空串为 `0n`、单独符号是 `SyntaxError`、
`0x`/`0o`/`0b` 前缀有效）、Boolean → `0n`/`1n`、Object → `ToPrimitive` 再递归、
Number → `TypeError`。障碍是写入函数不接收解释器，而 `ToPrimitive` 需要它，所以换了
转换的入口位置。

### 加：Unicode 属性转义 `\p{…}`，顺带修好字面量的编译时机（+648 例）

`\p{…}` 此前只有 `Lower`/`Upper` 两个硬编码变体，其余一律"unsupported property name"，
该目录 613 条用例 **0 条通过**，是 RegExp 失败的大头。

表由 `scripts/gen-unicode-tables.py` 从 **UCD 自身**（`UnicodeData.txt`、`Scripts.txt`、
`ScriptExtensions.txt`、`PropList.txt`、`Derived*Properties.txt`、`emoji-data.txt`）
生成，不是从 test262 期望值反推——否则表与用例按构造一致，等于没测。产出 38 个
General_Category 值、175 个 Script、175 个 Script_Extensions、53 个二进制属性、
约 24500 个区间。

三件**引擎层面**的事一并修了：

| 问题 | 后果 |
|---|---|
| 正则**字面量在运行期**才编译 | 规范要求非法 `/…/u` 是 early error；`print(1); /\p{Nope}/u;` 会先打印 `1`。163 条用例专测这个 |
| 单字符无界重复按层递归 | `/^\p{ASCII}+$/u` 撞上约 110 万码点的串 → 原生栈溢出。改为循环快路径 + 按输入长度计的预算 |
| 匹配单位是 `char` | 孤立代理项是合法字符串内容，`\p{Cs}` 必须能匹配它，而 `char` 装不下。改为 `u32`，经 UTF-16 与 `Wtf8` 往返 |

为了让编译期能校验、运行期又能执行，正则引擎从 `quickjs-pure` 里**下沉为独立 crate
`quickjs-regexp`**（零依赖）——`pure` 依赖 `compile`，反向依赖会是循环。

四处**数据/语法**细节同样被用例逐个纠正：裸名只能是二进制属性或 GC 值（不是 Script，
所以 `\p{Greek}` 必须报错）；二进制属性是封闭列表（`Expands_On_NFC`/`Hyphen` 等必须
拒绝）；`scx` 是**逐码点**回退到 `sc`（写成并集会让 `\p{scx=Common}` 多匹配 2 例）；
`Scripts.txt` 与 `ScriptExtensions.txt` 的名字长短不同（`Balinese` vs `Bali`），别名表
必须统一到长名。

结果 0/613 → **606/613**；剩下 7 条是 `v` 模式的 emoji **字符串**属性，它们表示码点
序列而非单码点集合，需要另一套表示与匹配路径，已在生成器里显式排除而不是假装支持。

## v0.5.0 — 2026-11-27

**可用性边界抬了一格**：`qjs` 能跑的语言和标准库比 v0.4.0 明显更宽。这不是"又一批
文档修正"——标准库补了五个整块，test262 可运行用例通过率 **42.7% → 72.3%**。

| 能力 | v0.4.0 | v0.5.0 |
|---|---|---|
| `DataView` | 不存在 | 423/520 用例 |
| TypedArray 的数组方法 | 7/29，无 `Symbol.iterator` | 29 个里 28 个，迭代可用 |
| `Iterator` 全局与 helpers | `Iterator` 未定义 | 全局 + 全部 helper（`map`/`filter`/`take`/`zip`…） |
| `Array.fromAsync` | 不存在 | 95/95 |
| `BigInt64Array`/`BigUint64Array` | 不存在 | 全套 + species + `%TypedArray%` |
| test262 可运行通过率 | 42.7%（7536/17665） | **72.3%（13371/18487）** |

**v0.4.0 的边界描述当时就不准。** 已发布的 `v0.4.0` 标签指向 `4a30079`（11-22），
而 TypeArray、`DataView`、`Iterator`、`Object` 的缺件这些提交全在它**之后**；标签里那份
README 说"TypedArray 只有 7/29"，可那时的代码已经比这多。把一个能力写少不算错答案，
但它让"v0.4.0 能做什么"变成一个没人能核对的说法——这版把缺口表逐条对着实测重写了一遍。

重复一遍尺子：**数量不是目的**。下面每一条都先有最小复现、再修，修完用逐用例差分
比对，回归 0 例才算过。六轮合计 +3398 例。

### 加：`Iterator` 全局与全部 helper（+523 例）

`Iterator.from`、`Iterator.prototype.{map,filter,take,drop,flatMap,reduce,toArray,forEach,
some,every,find}`，以及 `Iterator.{zip,zipKeyed,concat}`，配 `Iterator.prototype[@@toStringTag]`。
"什么时候关闭下层迭代器"这件事，参考实现里是**三种**分开的情形，猜错的代价是 26 条回归：

| 情形 | 是否关闭下层 |
|---|---|
| 回调抛错 | 关闭（`IfAbruptCloseIterator`） |
| 迭代器自己的 `next`/`done`/`value` 抛错 | **不关闭**，原样上抛 |
| 提前结束（`some`/`find` 命中） | 关闭 |

第二行就是 `underlying-iterator-not-closed-when-step-throws` 这一族用例名在说的事。

### 加：`Array` 的七个缺件与两个根因（+475 例）

`copyWithin`、`toReversed`、`toSorted`、`toSpliced`、`with`、`findLast`、`findLastIndex`、
`Array.prototype[@@unscopables]`。两个根因各自散在十几个方法里：

- **所有回调方法把 `undefined` 传给 `[[Call]]`**，`thisArg` 被静默丢弃。
  `forEach`/`map`/`filter`/`some`/`every`/`find`/`findIndex`/`flatMap` 全中，test262 里
  159 个文件除了 `assert(this === thisArg)` 什么都不做。`reduce`/`reduceRight` 是例外且
  必须保持例外：它们的第二个参数是累加值，不是 `thisArg`。
- **`new String(x)` 只填了 `_value`**，没有 `length` 与索引属性，于是盒子是长度 0 的
  array-like。

### 修：数组的 `length` 截断成 `i32`（内存事故的根因）

`Value::Int` 只装得下 `i32`，于是 `a.length = 2**32-1` 溢出负值，几条用例直接
`memory allocation of 68719476720 bytes failed`。改法是 `length` 与存储解耦：
逻辑长度按 `u32` 存，索引写入越过 `ARRAY_ELEMENT_LIMIT`（`2^26`）时返回失败并转成
`RangeError`，而不是真的去填 68 GB 空洞。

### 加：`Array.fromAsync`，并用它逼出四个引擎 bug（+219 例）

它不是 `NativeFn`，而是 `builtins/from_async.rs` 里的一段 JS，install 期编译成函数对象。
规范要求它是 async 函数，而引擎已经把 async 函数体跑成协程——在 Rust 里手写那个状态机
等于把 `…-awaits-once.js` 那 12 条时序用例逐条对一遍。顺带修掉四个影响 `fromAsync` 之外的缺陷：

- `return g()` 让 generator/async 体继承调用者的帧（`tail_call` 漏了这个分支）；
- `generator.return()` 跳过 `finally`：从 `yield` 恢复后直接 `return_async`，没走
  `return` 的清理链。抽成 `emit_unwind_for_return` 两处共用；
- 内部槽（`_value`/`_class`/`_date_value`）是可枚举的**字符串**属性，于是
  `Object.getOwnPropertyNames(new Number(1))` 报 `["_value"]`。改成符号键；
- 不可构造的函数不该有 `prototype`（§10.2.5 随 `[[Construct]]` 建），
  此前 generator/async/箭头函数都拿到了一个。

### 加：`DataView`、BigInt64Array、TypedArray 的迭代族（+1474 例）

`DataView` 从 0 到 423/520，顺带修掉 `Reflect.construct` 与原生构造顺序；
`BigInt64Array`/`BigUint64Array`、`%TypedArray%` 这一层原型、species 支持，
以及让 `for…of` 能遍历 typed array。

### 修：可构造性被写成了可调用（+332 例）

`is_callable()` 曾同时回答"能不能 `new`"。两者是独立的：箭头函数可调用不可构造，
class 构造器可构造但直接调用报错。拆开之后 `Proxy.revocable(function f(){})` 撤销后
仍应 `typeof === "function"`。

### 修：`Math`/`Number` 绕过 `ToNumber`（+7 例）

Symbol 与 BigInt 被无错地换成 `NaN`，于是 `(1.5).toPrecision(Symbol())` 报的是
`RangeError` 而不是 `TypeError`。同一个根因让 `--memory-limit`/`--stack-size`/`--std`
三个"接受即忽略"的选项也改成了响亮失败——假的安全比缺功能更贵。

### 测量工具：两张过期跳过表，与按用例名的差分

`$DONE` 接线之前，所有异步用例都被判成 SKIP；两张跳过表（`flag:async`、
`explicit-resource-management`）里 822 条根本不该跳。解锁后分母从 17665 涨到 18487，
**通过率因此从 61.4% 降到 60.7%** ——数字变低而引擎变强，这是聚合指标会骗人的又一例。
所以 `docs/test262-baseline.txt.gz` 入库，差分按**用例名**求，不按总数：总数相同的
两次运行完全可能是一次回归加一次修好互相抵消。

### 修：发布预检里两处永远不会触发的门禁

`scripts/publish.sh` 的 `tar tzf … | grep -q` 在 `set -o pipefail` 下必然失败——
`grep -q` 命中即退出，`tar` 收到 SIGPIPE（141），于是**每个 crate 都误报"README 不在
包里"**。另一处 `grep -q … | grep -v version` 的第二个 `grep` 永远收不到输入，等于
从未检查过"路径依赖有没有写版本"。两处都改成先把输出收进变量再判断。

这两个 bug 有一个共同点，也正好是本轮反复出现的主题：**门禁只在真的跑过之后才算门禁**。
`check.sh` 自己丢过可执行位，`fmt --check` 红着一个提交就进了仓库——不跑的门禁
和不存在的门禁在结果上没有区别。同一句话在 `publish.sh` 上又应验了一次，见下。

### 修：门禁本身，三处

`./scripts/check.sh` 一度两步都过不去，而 README 与脚本自己的 header 都写着它
"提交前必跑"。三条都以"没人真的跑过"收尾：

1. **`cargo fmt --check` 失败** —— `crates/quickjs-pure/tests/builtins.rs` 里一处
   5 个片段的 `concat!` 是 rustfmt 要收成一行、而代码写成多行的形态。这是
   `check.sh` 的**第一道**关卡，也就是说"提交前必须全绿"这条约定在最后一个提交上
   并不成立。改成单个字符串字面量，内容逐字节不变。
2. **`scripts/check.sh` 在 git 里是 `100644`** —— 几个脚本里只有它漏了可执行位，
   于是文档里那条命令执行时直接 `权限不够`。用 `git update-index --chmod=+x` 修，
   不留一个只有本地才对的 `chmod`。第 2 条正好解释了第 1 条为什么能一直藏着：
   门禁自己跑不起来，红绿就没人看见。
3. **`scripts/publish.sh` 两处检查永远不会触发**（见上一节的 `pipefail`/`grep -q`）。
   修好之后它立刻抓到了一条真问题——`quickjs-conformance` 这个 dev-dependency 没写
   版本号，于是检查要限定在非 dev 段，因为 cargo 发布时会剥掉 dev-dependencies。

### 修：五处文档与事实不符

| 位置 | 原状 | 现状 |
|---|---|---|
| `quickjs-pure/src/lib.rs` 模块文档 | `# Current state (M3)`，并写"Not there yet: classes and generators, and modules" | 改成 M0–M6 的实际状态，列出实际标准库与 ES6+ 运行期；新增 `# Not there yet` 段记录真实缺口 |
| `README.md` 里程碑表 | `M5–M11` 一整行 ⬜ | 拆成 M5 ✅（残留私有字段）、M6 ✅、M7–M11 各自 ⬜ 并标注"已可用 / 未开始" |
| 四个 crate 的 `README.md` | 依赖示例写 `"0.2"` | 跟 `[workspace.dependencies]` 的宽版本一起走，本版为 `"0.5"` |
| `docs/test262-status.md` 首行 | `测量时间：2026-02` | 改成实测日期，并写明基线提交 |
| `docs/test262-status.md` 4.3 末 | "仍未做：`DataView` 0/520，完全缺失" | 与 4.10 已修（423/520）矛盾，改为指向 4.10 |

第一条最要紧：那是 `cargo doc` 的首屏，也是唯一一处会把"类、生成器、模块都没有"
当成当前状态告诉使用者的地方——而 `quickjs-pure` 已经发布到 crates.io 了。

### 验证

`./scripts/check.sh` 退出码 0，五步全跑：fmt 干净、`clippy -D warnings` 干净、
`cargo test` 全绿、`lang-diff.py` **80/85**（5 条参考实现自己也失败，已登记为忽略）、
`realworld.sh` 2/2 与参考一致、`verify-claims.py` 确认 README 发布的 18 个数字
与套件实测一致。

test262 全量重跑一遍：`PASS 13371 / FAIL 5116 / SKIP 5398`，与入库基线逐字节相同。
`lang-diff` 这一轮不再是 SKIPPED——oracle 建起来了，一致性回归这次**被测过**了。

### 顺带记录：仍未处理

以下都是读代码与实跑时确认的、**不属于本次改动范围**的事，写在这里是为了不让它们
只留在对话里：

- **FR-12 的 Rust 宿主 API 基本没做。** `Context` 只暴露 `eval`/`eval_module`/
  `output`/`last_value`；注册原生函数与回调 JS 函数的入口在 `Interp` 上，而
  `Context.interp` 是私有字段。作为门面 crate 发布出去之后，这是"可嵌入"这个定位上
  最实际的障碍。
- **`--memory-limit` / `--stack-size` 现在是响亮失败，但仍未实现。** 选项被接受、
  写进 `--help`、被 `Runtime` 存下，然后什么也不做——改成抛错只是让它在"没实现"时
  诚实，不等于有了限制。
- **分配失败应走 `Error::OutOfMemory`**，而不是让 Rust 分配器 abort。没有兜底的话
  任何 OOM 都是核心转储。这需要把 `Vec` 的分配点收进一个可控分配器。
- **稠密数组仍有 O(index) 的存储代价**（`test262-status.md` 4.22）：`a.length = 2**32-1`
  是 O(1) 了，但 `a[2**32-2] = 1` 仍要真的填出空洞。现在至少会转成 `RangeError`
  而不是拖垮整机。残留的 resizable-arraybuffer 用例属于已登记的表示层缺口。
- **数组下标两个真相源**（`test262-status.md` 4.9）：8 个改写方法仍写快照副本，
  `Array.prototype.push.call(1, 2)` 抛 `TypeError: '0' is read-only` 而不是返回 1。

## v0.4.0 — 2026-11-22

M6（ES 模块）完成，并修掉三处**给错答案而不报错**的缺陷——三处都在 v0.3.0 里，
这也是这一版不能等的原因：版本号只表达可用性边界，而 v0.3.0 的边界里含着错误答案。

边界：模块系统齐了（`import`/`export`、循环导入、`import()`、JSON/text/bytes 模块、
顶层 `await`、`import.meta`），语言特性齐了。仍未完成的是本机 I/O 那一层——
`std`/`os`（M9），所以还写不了读写文件的脚本；私有类字段与 TypedArray 的数组方法
是**响亮失败**的已知缺口，见文末。


### 加：ES 模块（M6）—— 链接、循环导入、`import()`、JSON/text 模块

`qjs` 现在能跑模块：`import`/`export` 的四种形式、`export *`、`export * as ns`、
`import.meta`、动态 `import()`、`with { type: "json" | "text" | "bytes" }`、
`-m`/`--script` 与自动检测。三个验收物与参考**逐字节一致**：
`examples/hello_module.js`、`tests/test_cyclic_import.js`，以及一个 `a.js ↔ b.js`
互引且 `b` 在顶层调用 `a` 的函数的三文件用例。

实现上最值得记的一条：**模块的顶层绑定就是模块体的闭包变量**
（`ClosureType::ModuleDecl` / `ModuleImport`），读一个模块变量是普通的 `get_var_ref`，
所以 `is_global_slot` 里的 `ModuleDecl`/`ModuleImport` 分支必须去掉——它们在
v0.3.0 之前是"把模块变量当全局"的占位。剩下的全是"谁填这个 cell"：

* 自己的声明分配新 cell；
* import **直接用导出方的 cell**，不复制 —— live binding 与循环导入都是这一条的推论。

三个坑，都是对照参考才发现、且都会给出**看似合理**的结果：

1. **模块体要执行两次。** 编译出的前缀是 `push_this; if_false <body>`，于是
   以真值 `this` 调用时只建立提升的绑定、立刻 `return_undef`。这一次调用发生在
   **链接期**（`js_inner_module_linking` 末尾那次 `JS_Call(func, JS_TRUE)`），
   而不是求值期——正因如此，循环里任何模块的函数在每个函数体开跑前就已存在。
   先求值后提升，`b.js` 顶层调用 `a` 的函数就会看到 `undefined`。
2. **同一个文件作为 JSON 与作为 text 是两个模块。** 缓存键必须带上 attributes，
   否则 `import m from "./m.json"` 与 `import m from "./m.json" with { type: "text" }`
   会撞成一条记录，第二次导入静默拿到第一次的值——`hello_module.js` 正是这么写的。
3. **`declare_module` 恒返回 0**（它的调用者要的是 slot，而模块变量不是 slot），
   于是 `import * as ns` 的 `var_idx` 也成了 0，把前一个导入覆盖掉。

顺带修掉四个此前没被端到端测出来的解析器 bug：
* `export { a as b } from "m"` 被当成"导出本地绑定"检查，报 `exported variable 'a' does not exist`；
* `import("./x")` 在语句位置被当作 import 声明拒绝；
* `import()` 与 `import.meta` 此前没有编译路径；
* 自动检测规则换成了参考的规则：**首个 token** 是 `import`（后面不是 `.`/`(`）
  或 `export`，或后缀 `.mjs`。原先"脚本解析失败就当模块"会让只提到 `import.meta`
  的文件变成模块，而参考会按脚本处理并报错。

新增覆盖：`crates/quickjs-pure/tests/module.rs`（9 个用例，内存加载器，不碰文件系统）、
conformance 里整文件跑 `test_cyclic_import.js` + `hello_module.js` + 循环三文件用例。

### 修：三个静默错答案（都在扫"真实程序能不能跑"时撞出来的）

推进 M6 之后拿一段普通业务代码去跑，暴露出三处**给错答案却不报错**的实现，
和之前几轮那类"字节码不同"的问题不是一回事：

* **`Set` 的默认迭代器接成了 `entries`。** `Map` 迭代 `[key, value]` 对，`Set` 迭代
  值——两个集合共用了同一个 `Symbol.iterator` 安装函数，于是
  `[...new Set([3])]` 得到 `[[3, 3]]`（一个 pair）而不是 `[3]`。
* **`Array.from` 只认字符串和 array-like。** `Map`/`Set` 没有 `length`，于是
  `Array.from(new Set([1,2]))` 返回 `[]`——错答案，不是报错。改为先走
  `Symbol.iterator`，落后才按 array-like 读。
* **`break label` 在 `for…of` / `for…in` 上失效。** 循环的跳转目标要记住它被哪些
  标签命名，而 `for_in_of` 没接收这些名字，把 `names` 写死成空——于是
  `outer: for (const x of xs) … break outer` 报 "break has no enclosing loop"，
  说的却是一个明明包围它的循环。`for(;;)` 一直是对的，所以没人发现。

### 加：模块的顶层 `await`

`await` 出现在模块顶层时（现在很常见：`const db = await connect()`），模块体要编成
async 函数、由宿主当协程跑完再继续。此前模块体恒为普通函数，一挂起就报
`InternalError: a generator body ran as an ordinary call`——`hello_module.js` 不含 TLA，
所以 M6 的验收物没照到这条。依赖带 TLA、父模块不带的情况也覆盖了。

### 已知差异（记录，不隐藏）

* **私有类字段（`#x`）未实现。** 编译器报 `private class fields are not supported by
  the compiler yet`，19 个 `private_*` opcode 已在 `opcode.rs` 定义但 VM 没有实现。
  FR-1/FR-3 把它算在 M5 范围内，所以 M5 的"完成"有这一处残留——v0.3.0 发布时
  写的"M5 完成"是过度断言。它是**响亮失败**，不会给错答案。
* **通用语法错误的输出格式不同。** 参考是 `SyntaxError: <消息>` 加一行
  `    at <file>:<line>:<col>`；我们是 `<file>: <line>: <col>: <消息>`，且列号有时偏向
  词法起点。与模块无关，早就存在，因为差分套件只比 stdout 与退出码所以一直没暴露。
  要修得让 `Error::Syntax` 带上位置而不是只带字符串。消息**文本**已对齐
  （例如 `import.meta only valid in module code`、`Could not find export 'x' in module 'm'`、
  `unsupported module type: 'x'` 都是参考的原文）。

## v0.3.0 — 2026-11-22

M5（ES6+ 运行期）完成。这一版的边界是：v0.2.0 发布时 M5 还没开始，
现在语言特性齐了——但模块系统（M6）与 `std`/`os`（M9）仍然缺。


### 加：`Promise`、async/await、`for await`、async generator

前两轮一直把 Promise 排除在外，理由写的是"对现有测试收益为 0"。那个判断错在
**测量方式**上：`test_language.js` 里有 30 个测试函数，其中一个
`async function test_await_using()` 是 `async` 声明的，而差分工具的切片正则只认
`^function `——它从未进入索引，于是"29/29 通过"实际上是 28 个测试的结果。
修好正则之后真相是 79/85，缺口正是那一个 async 用例。**M5 之前并没有完成，是靠
漏测通过的。**

这一版补齐了让那个用例真正跑起来所需的全部东西：

1. **`Promise`** —— 构造器、`then`/`catch`/`finally`、`resolve`/`reject`/
   `all`/`allSettled`/`any`/`race`/`try`/`withResolvers`、`[object Promise]`。
   状态是 `ObjectKind::Promise`；`resolve`/`reject` 与 `Proxy.revocable` 的
   `revoke` 一样做成 `Callable` 变体，因为 `NativeFn` 是函数指针、捕获不了它们要
   记住的那个 promise。
2. **微任务队列** —— 脚本执行完由 `run_script` 排空。队列里放的是**数据**而不是
   闭包，否则 GC 看不见；一个挂起的反应恰恰必须让它的事件处理器和 promise 活着。
3. **async/await** —— 完全复用生成器的协程机制：`await` 就是一次挂起，帧脱离后
   由微任务恢复。`call_value` 里那句"需要 Promise，尚未实现"的 `InternalError`
   换成了真正的执行。
4. **`for await`** —— 编译器不再拒绝；VM 补上 `for_await_of_next` 与
   `iterator_get_value_done`，因此既能迭代同步可迭代对象（回落到
   `Symbol.iterator`），也能迭代自定义的 `Symbol.asyncIterator`。
5. **async generator** —— `%AsyncGeneratorPrototype%`：`next`/`return`/`throw`
   返回 promise，`Symbol.asyncIterator` 指向自身。`yield v` 和收尾的 `return v`
   都会先 await，所以 `yield Promise.resolve(3)` 产出的是 `3`。
6. **未处理拒绝** —— 脚本结束后把没人接的拒绝按参考的格式报到 stderr 并以 1 退出：
   `Possibly unhandled promise rejection: <error>` + 栈。逐字节与参考一致。
7. **`AsyncDisposableStack.disposeAsync()`** 真的按顺序 await 每个 disposer（之前
   因为"没有 Promise"而同步跑完，顺序是错的）。

顺带修掉五处**既有** bug，都是这轮推进时才暴露出来的：

- **`async function` 体被生成了 `initial_yield`**：那是生成器的语义（创建时不跑
  体）。async 函数必须同步执行到第一个 `await`，否则 `log.push("a"); await 0`
  里的 `a` 永远不会在调用返回前出现——而且这种挂起与真正的 `await` 在运行期无法
  区分，只能在编译期就生成对。
- **`await` 后面多出 `if_false`/`return_async`**：参考实现的 `await` 只发一条
  指令。这一对是我们 VM 早期"value + magic"设计的补偿，`for await` 复用同一个
  `await` 时会多压一个值。现在 await 只压它的值，magic 只留给 `yield`。
- **`drive_async` 用"如何恢复"判断"如何结束"**：被 `throw` 恢复的体，如果
  `try { await p } catch {}` 之后正常返回，会被判成拒绝，拒绝理由是这个函数的
  返回值。
- **`AwaitResume` 多推一个微任务**：恢复被推迟一拍，导致 `f().then(g)` 跑到 `f`
  自己的下一句前面。现在在反应里直接恢复，顺序与参考逐字一致。
- **`async` 体的 `return promise` 没有采纳**：用 `fulfill` 而不是 `resolve`，
  于是 `async function f(){ return Promise.resolve(1) }` 交回的是"promise 的
  promise"。

### 加：`Proxy`

`Proxy` 和 `Proxy.revocable` 落地，十一个 trap 全部接线：`get`、`set`、`has`、
`deleteProperty`、`ownKeys`、`getOwnPropertyDescriptor`、`defineProperty`、
`getPrototypeOf`、`setPrototypeOf`、`isExtensible`、`preventExtensions`，外加
`apply`/`construct`（所以 `typeof proxyOfFunction === "function"`、
`new proxyOfConstructor()` 都对）。为此在 `ObjectKind` 上加了一个 `Proxy` 变体，
持有 target 与 handler 两个槽位；`revoke` 共享同一份槽位，清空即撤销，撤销之后
任何操作都是 `TypeError`。

不变量全部实现，这不是装饰 —— 没有它们，`new Proxy(frozen, {…})` 就能绕过
`Object.freeze`：非配置属性不许被藏、被删、被改名；非可扩展的 target 不许让
`isExtensible` 撒谎、不许让 `ownKeys` 多报或漏报、不许换原型；trap 存在但不可调用
是 `TypeError` 而不是"当作没有 trap"。

这一版还顺手补了三处**既有**的漏洞，都是"对象之外还藏着属性"这一类的：

1. **`Reflect.ownKeys([1,2])` 少了 `length`**。`length` 是数组的自有、非枚举、
   非配置属性，却存在元素数组里而不在属性表里，于是所有"取自有键"的视图都漏了它。
   这同时让 proxy 不变量覆盖不到 `length` —— handler 可以把 `length` 报成可配置的
   而没人拦。现在 `property_entries` 统一合成它。
2. **`Array.prototype.map.call(proxyOfArray, f)` 静默返回 `[]`**。一个数组的代理
   没有自己的元素数组，而所有高阶数组方法都从一个 `elements()` 读元素。现在
   `elements()` 走 `[[Get]]`，一次修好 `map`/`filter`/`reduce`/`join`/`slice`/
   `concat`/`flat` 等二十来个方法。同样地 `{...proxy}`、`Object.assign({}, proxy)`、
   `hasOwnProperty`、`JSON.stringify` 也都改走内部方法。
3. **`goto` 超过 127 字节被截断**。`choose_short_form` 无条件把 `Goto` 选成
   `Goto8`、`IfFalse` 选成 `IfFalse8`，不检查偏移是否装得下 i8。溢出后跳转落进
   字节码中间甚至函数之外，而 VM 把"跑出末尾"当作返回 —— 于是脚本**静默停止**，
   没有报错，也没有异常，看起来就像整个文件只有前半段。触发它需要恰到好处的形状：
   一个嵌套循环、循环体里四个含 `eval` 的闭包。现在短形式的选择是一个不动点：
   从最宽形式开始，只把**确实装得下**的跳转收窄，并且 `goto` 在装不下 i8 时退到
   `goto16` —— 与参考实现的指令选择一致（反汇编差分测试对着 oracle 通过）。

### 修：六个错答案，两个一直没被量到的测试文件

`test_loop.js` 和 `test_bigint.js` 是纯语言测试、不需要任何宿主注入，却从来没跑过。
补跑之后暴露出六个错误答案。它们都不是"缺功能"，而是**看起来合理、结果错**：

1. **`0n` 被当成真值**：`if (b & 1n)` 变成无条件分支。这是最恶劣的一处 ——
   它让每个按位判断的 BigInt 算法静默算错，`compute_pi(2000)` 从第 29 位开始
   全错（`…338951984927…` 而不是 `…338327950288…`），却照样打印出一串像 π 的数字。
2. **`Number == BigInt` 恒为真**：松散相等里那条分支丢了比较对象，拿右边的 BigInt
   和自己比，于是 `2 == 3n` 和 `0 == 7n` 都是 `true`。顺带修了精度：原本两边形如
   `100000000000000000001n == 1e20` 会因为都四舍五入成同一个 double 而判真，现在
   按精确整数比。
3. **BigInt 的 `++`/`--` 变成 `NaN`**：`ToNumeric` 保持类型，走数字路径就毁了。
   后果是所有 `for (i = 0n; i < n; i++)` 的 BigInt 算法只跑一轮。
   同时 `a.x++` 的返回值补上 `ToNumeric`（`a.x` 是 `true` 时旧值是 `1`，不是 `true`）。
4. **内层函数看不见后置的 `var`**：`function f(){ function g(){ return t } var t; }`
   里 `g` 读到的是**全局** `t`。原因是函数体在声明处就编译，那时 `var t` 还没声明。
   现在先提升完本作用域的所有名字，再编译函数体。
5. **`"a" + 1n` 抛 TypeError**：`+` 的拼串判断被排在 BigInt 算术之后。
6. **`Number(BigInt)` 是 `NaN`**，`BigInt("")` 是 `SyntaxError`：前者按 `ToNumber`
   取最近的 double，后者按 `StringToBigInt` 是 `0n`（而 `"+"`/`"-"` 仍是语法错）。

另外三处缺口补上：`for (a[0] in o)` 这类成员表达式循环目标（原先直接拒绝编译）、
`for (const [x] of o)` 这类解构循环目标（复用赋值模式的存储路径），以及
`for…in` 的枚举顺序 —— 整数键优先**只对单个对象成立**，原先被套用到整条原型链上，
于是一个原型上的 `"4"` 会插到自己的 `x`/`y` 前面；非枚举的自有属性现在也正确遮蔽
原型上的同名属性。

### 测试：差分套件终于进了门禁

`scripts/lang-diff.py` 把上游测试按函数逐个切片、逐个跑，结果与参考实现对比，并把
「已知缺口」写成清单：参考能过的测试我们必须过，清单里已经能过的一项会被报成
`STALE` 并让门禁失败，所以清单不会烂。参考自己也过不了的（`test_cyclic_labels` 会
死循环、WeakMap 系列要 `std`/`os`）单独归类忽略。`scripts/check.sh` 现在跑它；
参考实现没编译时**明确打印 SKIPPED**而不是静默跳过，CI 可用 `--require-oracle`
把它变成硬要求。

当前账（参考能跑的 80 个测试全过）：

| 文件 | 结果 |
|---|---|
| `test_language.js` | 30/30（含 `test_await_using`） |
| `test_closure.js` | 7/7 |
| `test_loop.js` | 18/18 |
| `test_bigint.js` | 5/5 |
| `test_builtin.js` | 20/20 |

已知缺口清单现在是**空的**。上游整文件语料（7 个脚本，含 `test_std.js`）的
stdout 与退出码也全部与参考一致。

## v0.2.0 — 2026-11-21

首次发布到 crates.io：`quickjs-gc`、`quickjs-parse`、`quickjs-compile`、`quickjs-pure`
（`quickjs-cli` 与 `quickjs-conformance` 标了 `publish = false` —— CLI 会跟 C 版 `qjs`
抢同一个命令名，conformance 只是 dev-dependency）。

**可用性边界**：`qjs` 能真正执行 JavaScript，并带标准库第一波。
`qjs -e 'print([1,2,3].map(x=>x*2).join())'` 打印 `2,4,6`。

### M4：标准库第一波

`Object`、`Function`、`Array`、`String`、`Number`、`Boolean`、`Math`、`JSON`、`Reflect`
与八个错误类，外加精确到 `file:line:column` 的栈回溯。

参考实现的 `test_builtin.js` 里 M4 范围的测试函数**全部通过**（14 个）：
`test`、`test_function`、`test_enum`、`test_array`、`test_array_extension`、
`test_array_iterator`、`test_string`、`test_math`、`test_number`、`test_json`、
`test_line_column_numbers`、`test_eval`、`test_eval2`、`test_date`。用
`scripts/slice-builtin-test.py` 可以复现（它把每个测试函数单独切出来，这样一个测试
失败不会因为整文件编译失败而掩盖其余；`test_eval` 依赖 `test_eval2`、
`test_array` 依赖 `test_array_extension`，切片时要把依赖一起保留）。

余下的 11 个不在 M4 范围，分属后面几个里程碑：`test_regexp`（M7）、`test_symbol`/
`test_typed_array`/`test_map`/`test_map1`/`test_weak_map`/`test_weak_map_cycles`/
`test_weak_ref`/`test_finalization_registry`（M8）、`test_generator`（M5）、
`test_rope`（M11：语义正确，10 万次拼接慢）。

### M4 收尾：`Date`、直接 `eval` 的作用域、spread 调用

**`Date`** —— 全部构造形式、`now`/`parse`/`UTC`、22 个 getter/setter、
六种字符串格式与 `toJSON`。两处不能照规范正文写，必须照参考实现逐句移植：

- `MakeTime`/`MakeDay` 的运算**顺序**是规范的一部分。参考实现用 `volatile`
  中间变量阻止编译器重排与 FMA 合并，`Date.UTC(1970, 0, 1, 80063993375, 29, 1,
  -288230376151711740)` 只有在那个顺序下才等于 `29312`。这里用同样的分步写法。
- **本地时区**由 `crates/quickjs-pure/src/tzif.rs` 直接读平台 TZif 数据库
  （`/etc/localtime` 或 `$TZ`），取 64 位转换块。参考实现叫 `localtime_r`；
  本 crate 不加外部依赖，所以自己解。`getTimezoneOffset` 按参考返回**整数**，
  否则 UTC 下会打印 `-0`。

**直接 `eval` 的作用域** —— eval 的代码现在能读写调用者的绑定，而不再只看全局：

- `this` 与 `arguments` 取自最内层调用者。
- 名字绑定沿**整个帧链**解析，所以内层函数里的 eval 能看到外层函数的局部变量；
  写回落到原来的槽位或闭包单元，因此 `f("a = 3")` 对调用者可见。
- strict 下 eval 有自己的变量环境：`eval("var v = 1")` 不再泄漏成全局，
  而对未声明名字的**赋值**仍然是 `ReferenceError` —— 声明与赋值是两条路。
- 已知边界：`let`/`const` 的暂时性死区、以及 eval 内声明的函数对调用者的可见性
  都还没有按规范细化。

**spread 调用参数** —— `f(...args)`、`o.m(...args)`、`new C(...args)` 编译为
「构造一个实参数组 + `apply`」。为此补了 VM 的 `apply`、`swap`、`perm3` 三条指令。
混合形式（`g(0, ...v, 3)`）走同一条路径，不需要额外特例。

几处容易写错、都按参考行为实现的语义：

- **`Object.prototype.toString`** 用标签判断（`[object Array]`），不是查类字段。
- **`Object.is`** 与 `===` 只差两处：`NaN` 与 `-0`。
- **`defineProperty`** 省略的属性描述符一律为 `false`，所以能造出不可见属性。
- **`freeze`/`seal`/`preventExtensions`** 三者可区分（`isFrozen`/`isSealed`），
  且失败写入在 sloppy 下静默、strict 下 `TypeError`；`sort`/`reverse` 这类写回方法
  一律抛错，因为它们走 `[[Set]]`。
- **数组的洞是真洞**：`[1,,3]` 与 `[1,undefined,3]` 不同，`forEach` 跳过前者，
  打印器显示 `<1 empty item>`；`a.length = 5` 用洞填充，`a[3]=4` 在中间留洞。
- **`Math.round`** 半数向 `+∞` 舍入（`-0.5` → `-0`），**`toFixed`/`toExponential`/
  `toPrecision`** 半数远离零（Rust 的格式化是半数取偶，`(1.125).toFixed(2)` 会差一位）。
- **`Math.sumPrecise`** 不是补偿求和：它要「精确求和后一次舍入」，三累加器才够。
- **`sort` 默认按字符串序**，所以 `[10,9,1].sort()` 是 `[1,10,9]`。
- **数组方法泛型**：`Array.prototype.join.call("abc")` 是 `a,b,c`，而 `sort.call("aa")`
  抛 `TypeError`（字符串盒的索引只读）。
- **数组迭代器惰性**：`keys.call({length: 2**32+1})` 只推进几步，不能物化。
- **`arguments`** 由 `special_object` 在函数体开头初始化，是普通对象而非数组。
- **sloppy 模式的 `this`** 会把原始类型装箱（`typeof this` 是 `object`），strict 不装箱。
- **`bind`** 用独立的 `Callable::Bound` 变体承载 target/this/leading args，
  而不是塞进属性（那些不可观测）。

### 修：M4 过程中暴露的编译器与词法 bug

1. **词法层不合并代理对**：`"\u{dbff}\u{dfff}"` 与 `"\u{10ffff}"` 曾是两个字符串。
   Rust 的 `char` 存不了孤立代理项，但**成对**的两个转义必须合成一个码点；
   状态改为词法器字段，跨转义保留高半。
2. **`put`+`get` 折叠在标签之后仍然发生**：`for (i=0; …)` 的 init 多留一个值
   （`dup` + `drop`），后置折叠把 `dup;put` 变 `set` 再吃掉 `drop`，于是循环条件
   比的是上一次迭代的残留。现在标签用 `label_since_insn` 标志记录，init/update
   的表达式改用已有的 discard 机制，与参考形状一致。
3. **`get_length`** 补上：`.length` 读取有自己的 opcode，参考对任何对象都用它。
4. **`Loc8` 窄槽编码**：`encode_operands` 对 `Loc8`/`Loc16` 静默不写操作数（同 M2
   的 `AtomU8` 一类问题），`inc_loc` 因此编码出垃圾字节。
5. **`compile_function` 早退留下 `FnState`**：后续 `stmt_depth -= 1` 作用到错的状态。

### 栈回溯与位置信息

`error.stack` 现在可用，位置精确到 `file:line:column`，且与参考逐字一致。

- **编译期为每条指令记录位置**：`Function::positions` 是 `pc → (line, column)` 表，
  由 `pc2line` 一样的思路生成——只记位置变化的点，运行时二分查找。解析器把算符
  所在的 token 位置带到 AST（`Expr::op_pos`），因为出错的是**算符**而不是表达式
  起点：`1 + null[0]` 报 `[` 的列，`o.foo = 1` 报 `.` 的列，`not_def = 1` 报标识符
  的列，而 `a += poisoned` 报 `+=` 的列（读 `a` 成功、在 `ToPrimitive` 里才失败）。
- **`stack` 在错误被创建时生成**，不是被抛出时：`new Error("x").stack` 立刻可用，
  引擎内部抛的 `TypeError` 也带位置。`throw 42` 没有栈（非对象），参考同样如此。
- **`<input>` 与文件名的分工**：直接 `eval` 的代码叫 `<input>`，`-e` 叫 `<cmdline>`，
  脚本文件用自己的路径。宿主通过 `Context::set_script_name` 告诉引擎。
- **`JSON.parse` 的错误位置指向解析文本内部**：`JSON.parse('
 "  \@x"')` 的栈首行是
  `<input>:2:5`，其后才是调用者。
- **`Function.prototype.fileName`/`lineNumber`/`columnNumber`** 三个 getter 读函数自己的
  声明位置（参考实现私有约定，测试脚本依赖它）。

### 修：静默错误答案（不是"字节码不同"，是结果错）

跑参考的 `test_builtin.js` 时暴露出来的六处，每处都返回一个看起来合理但错误的答案：

1. **对象字面量的 getter 被 setter 覆盖**：`{get z(){…}, set z(v){…}}` 的第二个
   `define_method` 整体替换了属性，于是 `a.z` 是 `undefined`。现在只填自己那一半。
2. **`new` 不展开 `bind`**：`new (C.bind(null,1))()` 用 bound 的 `this` 跑函数体，
   报 `cannot set property 'x' of null`。现在解包到 target、按 target 的原型造对象。
3. **算术运算符不走 `ToPrimitive`**：`2 * {valueOf(){return 3}}` 是 `NaN`，且
   `valueOf` 抛的异常被吞掉。现在走 `ToNumber`。
4. **访问器函数没有名字**：`{get z(){}}.z.name` 是空串，栈帧因此打印成 `at  (…)`。
   现在叫 `get z`/`set z`（`set_name` 不能把空串当成"已有名字"）。
5. **`"use strict"` 泄漏到函数的兄弟**：解析器保存/恢复了 `ctx` 与 `top_level`，
   却漏了 `strict`，于是某个函数里的指令让整个脚本变 strict，**它后面**的函数声明
   失去声明身份，调用时报未定义。
6. **先引用、后声明的全局函数解析错**：`function a(){ b() } function b(){}` 在编译
   `a` 时还不知道 `b`，把这个名字记成了未声明的全局，等真正遇到声明时直接 return，
   于是 `b` 在运行期不存在。现在会把那个猜测改成声明。

另外补齐了：

- **`toString(radix)` 的精确转换**：新增 `bignum` 模块（只用加、减、乘、移位、
  除以小整数和按基数长除），按参考 `dtoa.c` 的算法找「能读回同一个 double 的最短
  数字串」。旧的浮点近似会少一位或末位舍错（`(1.3).toString(7)` 是
  `1.204620462046204621`，参考是 `1.2046204620462046205`）。
- **`delete <名字>`**：新增 `delete_var` 指令。声明的绑定（局部、参数、全局声明）
  一律 `false`；**隐式全局**（`x = 1` 且无声明）是全局对象上可配置的属性，真的删得掉。
- **strict 模式下给未声明名字赋值抛 `ReferenceError`**：之前静默创建全局。
- **直接 `eval` 继承调用者的 strictness**：`"use strict"` 函数里的
  `eval("x = 1")` 现在抛 `ReferenceError`。

### 已知缺口（记录，不隐藏）

- `RegExp`、`Symbol`、`Map`/`Set`、TypedArray、生成器/async。
- **`Function.prototype.toString`** 返回 `[native code]` 而不是源码，需要保留源码
  与函数自身的 span。
- **字符串拼接是 O(n²)**：`test_rope` 的 10 万次拼接要几十秒（参考有 rope）。
  属 M11 性能优化。
- `Object.freeze` 后的数组在参考里退化为稀疏形态、打印成 `[ 0: 1, … ]`；
  这是其内部表示泄漏，未复刻。

### M3：VM 核心

`qjs` 现在真的执行 JavaScript：`qjs -e 'print(1+1)'` 打印 `2`，
`function fib(n){…} print(fib(20))` 打印 `6765`。

- **值层** —— `Value` 的 `Int`/`Float` 之分镜像参考实现的 `JS_TAG_INT` /
  `JS_TAG_FLOAT64`；`ToNumber`/`ToInt32`/`ToString`/`ToBoolean`/`==`/`===`/`typeof`
  按规范实现，含 `-0`、`NaN`、`"12px"` 不是数字这些细节。数字打印的阈值与指数写法
  与参考逐字对齐（`1e-7`、`1e+21`、`0.30000000000000004`）。
- **对象模型** —— 属性表（保留插入顺序，整型键优先升序）、数组元素向量、原型链、
  访问器、函数对象。引用计数 + 循环回收直接复用 `quickjs-gc`：VM 栈上的 `Gc` 句柄
  天然是根。
- **解释器** —— 帧、操作数栈、116 个 opcode 中的执行面。异常不用旁表：`catch`
  往值栈压一个标记，抛出时向下扫找到最内层的那个，这就是参考实现的做法。
- **调用与闭包** —— 捕获变量放进堆上的 cell，`var_ref_count` 在入帧时分配；
  被捕获的**实参**必须从实参槽搬进 cell，否则闭包读到的是空值。
- **构造** —— `new C(args)` 走 `call_constructor`；函数对象带 `prototype`，其
  `constructor` 指回去（一个 GC 环，正是循环回收存在的理由）。
- **内建** —— 仅 `print` / `console` / `undefined` / `NaN` / `Infinity`。
  完整的 `Object`/`Array`/`String`/`JSON` 属 M4。
- **`new`** —— 编译器与 VM 两侧补齐（`callee; dup; args…; call_constructor n`）。
- **箭头函数的简写体** —— `x => x*2` 此前报 "concision bodies are not supported"。

### 修：VM 跑起来之后暴露的五个编译器 bug

这些都不是"字节码不同"，而是**语义错**，差分套件覆盖不到，只有真跑才看得见：

1. **`put`+`get` 折叠穿透了标签** —— `for (var i=0; i<3; i++)` 的初始化与循环头之间
   有一个跳转目标，把 `put_loc i; get_loc i` 折成 `set_loc i` 会让条件比较上一轮残留
   在栈上的值。现在标签在中间就不折叠。
2. **`-0` 被折掉了符号** —— `-0` 常量折成 `push_0`，于是 `1/-0` 变成 `Infinity`。
   参考只折叠负**整数**，`-0` 与 `-2.5` 都保留 `neg`。
3. **`var` in `for` 头变成局部变量** —— 全局性判断看的是"游标是否在 body 块"，
   而 `var` 属于函数作用域。现在按声明种类判。
4. **脚本 body 块键与 offset 0 撞车** —— 顶层 `{ let x }`、`for (let i…)` 因此丢掉
   自己的作用域（`let` 变成全局）。body 块改用语句不可能产生的键。
5. **`<ret>` 槽只 push 了 `vars` 没 push `var_block`** —— 索引从此错位一格，
   脚本自身块的 `set_loc_uninitialized`（TDZ 标记）全部丢失。函数帧没有 `<ret>`，
   所以只在顶层暴露。

另外修掉两处**状态泄漏**：`compile_function` 早退时把 `FnState` 留在栈上（后续
`stmt_depth -= 1` 于是作用到错的状态，表现为"subtract with overflow"崩溃）。

### 赋值、`??` 与可选链

- **语法错误修复（三处静默错误码）** —— 这三个都不是"字节码不同"，而是编译出来
  的字节码**语义是错的**，而差分套件里一条赋值用例都没有，所以一直没被发现：
  - `o.a += b` 编译成了 `o.a = b`：复合赋值的成员/计算键路径根本没读旧值，
    操作符被 `Nop` 吞掉。现在用 `get_field2`（`get_array_el3`）把对象（与键）
    留在栈上再读值。
  - `a ||= b` / `a &&= b` / `a ??= b` 编译成了 `a = b`：无条件求值右操作数并
    永远赋值。现在先 `dup` + 测试 + 跳到末尾，右操作数只在需要时才求值。
  - `o.m(args)` 丢掉了 `this`：`get_field` + `call` 没有接收者槽位，调用时
    `this` 是空的。现在改为 `get_field2`（`get_array_el2`）+ `call_method`。
    注意方法调用与复合赋值用的是不同的"读"：前者键用完即弃，后者要留键回写。
- **`??`** —— `is_undefined_or_null` + `if_false`。不能复用真值跳转：
  `0 ?? b` 是 `0`，而 `0 || b` 是 `b`。
- **可选链** —— `?.` 短路的是**整条链**而不是自己那一节：`a?.b.c` 在 `a` 为
  nullish 时不能去读 `undefined.c`。解析器已经把链的范围包成
  `ExprKind::OptionalChain`，编译器只在这层建一个 end 标签，链上每个 guard 都
  跳过去。
- **同算符逻辑链共用 end 标签** —— `a || b || c` 此前每节一个标签，第一个测试
  命中后落进第二节的测试里重新判一次（语义不变但多绕）。现在按左脊展开成操作数
  序列，一次测试直接跳到末尾；`(a || b) && c` 因为算符不同仍各用各的标签。
- **赋值是否留下值** —— `put_field`/`put_array_el` 会吃掉对象和值，所以"值被保留"
  的赋值才需要 `insert2`/`insert3`。此前无条件加，导致表达式语句多留一个栈槽；
  现在由上下文决定。脚本里的表达式语句例外：它的值就是程序的值。
- **逻辑型成员赋值漏了 store 路径的 `goto`** —— keep 路径要靠 `nip` 丢掉保留的
  对象，store 路径必须跳过它；少了这条 `goto` 会直接落进 `nip`，而那时栈上只有
  值，等于下溢。

### 对象与数组字面量

- **对象字面量** — `define_field` / `define_array_el` / `define_method` /
  `define_method_computed` / `set_proto` / `copy_data_properties`。指令取决于属性
  **怎么写**而不是值是什么：`{a: 1}` 是 `define_field`，`{a(){}}` 是 `define_method`，
  `{__proto__: p}` 是 `set_proto`（`{__proto__}` 简写不是），计算键先用
  `to_propkey` 而计算方法不用（`define_method_computed` 自己转换）。
- **数组字面量** — 参考实现的三阶段：前 32 个连续普通元素走 `array_from`；遇到洞
  或前 32 个之后改用显式索引 `define_field <i>`；遇到 spread 后索引上栈，用
  `append` / `define_array_el` / `inc`。洞会让 `length` 需要单独修补，因为显式索引
  不会像压入元素那样延长数组。

### 修正

- **AST 增加 `PropertyKind`**：`MethodKind::Method` 原先同时表示 `{m(){}}` 和
  `{a: 1}`，编译器无法区分二者，而它们编译出的指令不同。现在对象字面量用独立的
  `PropertyKind::{Value, Method, Get, Set}` —— `MethodKind::Constructor` 本来也不可能
  出现在对象字面量里，共用这个枚举本身就是类型在说谎。顺带修掉了
  `expr_to_pattern_inner` 里一个恒真的判断（四个分支全过，等于没有判断）。
- **`Atom` 区分字符串与数组索引**：参考实现把「规范数组索引」（无符号、无前导零、
  ≤ 2^31−1）做成 tagged int 原子而不是字符串，所以 `{2: x}` 反汇编成
  `define_field 2`，而 `{1.5: x}` 是 `define_field "1.5"`。现在 `Function::atoms` 是
  `Vec<Atom>`，序列化加了种类标签（字节码格式版本 2 → 3），索引原子按数字往返。
- **`encode_operands` 补全 `AtomU8`/`AtomU16`/`AtomLabelU8`/`AtomLabelU16`/`LabelU16`/
  `NpopU16`**。此前这些格式落到 `_ => {}`，静默不写任何操作数 —— 写出来的字节码看着
  合理却是另一条指令。这一条是 `define_method` 暴露出来的：没有它，`AtomU8` 的原子
  和标志位一个都不会被编码。

### 测试

233 个测试，30 个测试套件，全部通过；`cargo clippy -D warnings` 干净。

VM 侧新增 `tests/run.rs`：17 条行为断言，期望值全部取自参考实现（`qjs -e …`）而不是
我们自己的输出。另有 36 条 `qjs -e` 端到端差分全对。

字节码逐 opcode 差分增至 **365 条**用例（新增对象与数组字面量 56 条、赋值 36 条、
方法调用 16 条、`??`/可选链 21 条），另有 11 条字面量与 9 条赋值结构不变量测试。

赋值这条补齐的意义大于数字：成员赋值此前在差分套件里**一条用例都没有**，正是
三处静默错误码长期存活的原因。

### 包名与发布准备（行为无变化）

crates.io 上 `quickjs`、`qjs`、`quickjs-rs` 三个名字都已被他人占用，其中
`quickjs`（2019，FFI 包装）与 `qjs`（2019，`qjs-sys` 绑定）都还很活跃；
`quickjs-rs` 的版本虽已全部 yank，yank 不等于让名。因此包名一律加前缀，
**lib 名与二进制名保持不变** —— 包名与模块路径是两件事。

| 目录 | 包名 | lib / bin |
|---|---|---|
| `crates/quickjs-gc` | `quickjs-gc` | lib `js_gc` |
| `crates/quickjs-parse` | `quickjs-parse` | lib `js_parse` |
| `crates/quickjs-compile` | `quickjs-compile` | lib `js_compile` |
| `crates/quickjs-pure` | `quickjs-pure` | lib `quickjs` |
| `crates/quickjs-cli` | `quickjs-cli` | bin `qjs` |
| `crates/quickjs-conformance` | `quickjs-conformance` | lib，不发布 |

配套改动：

- 内部依赖同时写 `path` 与 `version`（集中在 `[workspace.dependencies]`，
  version 用宽版本 `"0.1"`，patch 升级只改 `workspace.package.version`），
  这是 `cargo publish` 的硬要求：发布时 `path` 会被去掉，只留版本约束。
- 补 `repository`、`readme`、`keywords`、`categories`；`readme` 从 workspace
  继承根 `README.md`，每个待发布 crate 目录内放 `LICENSE` 副本。
  此前 `cargo package` 会警告「没有 documentation/homepage/repository」，
  打包产物里也没有 README 与 LICENSE。
- `quickjs-cli` 与 `quickjs-conformance` 设 `publish = false`：前者会和 C 版抢
  同一个 `qjs` 命令名，后者依赖本机构建的 C 参考实现。

**发布本身仍未做**，本项目在 M3 让 `qjs` 能真正执行 JavaScript 之前不发布 ——
理由记在 `docs/requirements.md` 的「发布策略」。当前 `cargo package` 在
`quickjs-pure` / `quickjs-compile` 上仍会离线失败，原因是本机 cargo 走 mirror
索引且这两个包的上游依赖尚未上传；只要 path 依赖都带了 version，发布顺序
`quickjs-gc → quickjs-parse → quickjs-compile → quickjs-pure` 即可。

## v0.1.1 — 2026-11-21

**可用性边界未变**：`qjs` 仍不能执行 JavaScript，任何需要求值的命令依旧以
`not implemented yet` 退出。这个版本扩大的是一条已经跑通的编译链路的覆盖面，
不是可用性 —— 按本项目的版本规则，这正是不该抬到 `0.2.0` 的理由。

抬到 `0.2.0` 的时刻是 **M3 让 `qjs` 跑起来**。

### 编译器新增

- **`try`/`catch`/`finally`** — 异常表与 `catch_offset`、`gosub`/`ret` 让三个出口
  共享一份 finalizer、空 `finally` 被消除、catch 参数与 block/handler 三个独立作用域。
- **跨 `try` 边界的 `return`/`break`/`continue`** — 逐层展开 finally，`nip_catch`
  与 `gosub` 的顺序、以及「值已在栈上」时不再补 `undefined`。
- **`for`/`in` 与 `for`/`of`** — 枚举记录随循环留在值栈上；`for`/`of` 在退出时
  `iterator_close`，`for`/`in` 只 `drop`。`break` 落到唯一的清理指令上，因此循环内的
  `break` 自身不发指令，只有*穿越*整个循环的跳转会为它的记录付费。`return` 出
  `for`/`of` 时按 `nip_catch` → `rot3r` → `undefined` → `iterator_close` 收尾。

### 修正

- 循环变量的绑定 opcode 区分「初始化」与「赋值」：声明式用不带检查的 `put_loc`
  （这正是把 `let` 带出 TDZ 的动作），赋给已有绑定才用 `put_loc_check`。
- 循环变量绑定与循环体之间保留参考实现的 `label_body` 标签。少了它，
  `put_loc v; get_loc v` 会被折叠成 `set_loc v`，循环体首个读取消失。

### 测试

155 个测试，23 个测试套件，全部通过；`cargo clippy -D warnings` 干净。

字节码逐 opcode 差分从 138 条用例增至 **236 条**，新增的部分全部逐字节一致：
`try/catch/finally` 25 条、`for`/`in`/`of` 20 条，以及跨 try 转移与标签组合。

## v0.1.0 — 2026-06-04

第一个版本：**解析器与字节码编译器可用，运行期尚未开始**。

`qjs` 仍不能执行 JavaScript —— 任何需要求值的命令都会以 `not implemented yet`
退出。这个版本对标的是一条已验证的编译链路，不是一台能用的引擎。

### 可用的部分

- **`js-gc`** — 引用计数 + trial-deletion 循环回收，`Gc`/`WeakGc`，确定性释放。
- **`js-parse`** — ES2025 全量词法分析器，AST，完整解析器，early errors，
  作用域分析。与 C 参考实现做差分，覆盖字面量、语法、作用域与上游语料。
- **`js-compile`** — 字节码编译器。反汇编输出与参考实现**逐字节一致**，覆盖：
  - 字面量、算术/比较/逻辑/位运算、变量读写（`var`/`let`/`const` 的全局与局部差异）
  - `if`/`while`/`do`/`for`、`break`/`continue` 与标签（多层标签链、跨层 `break outer`）
  - `switch`（fallthrough、`default` 在任意位置、空 `case` 链）
  - 函数声明与表达式、闭包、调用、成员访问、`return`
  - TDZ 与作用域链：`set_loc_uninitialized`/`get_loc_check`/`put_loc_check`，
    捕获绑定分配引用格并在离开块时关闭
  - `typeof`/`void`/`!`/`~`、自增自减、复合赋值、条件与逗号表达式
- **`qjs`** — 选项面与上游逐字节一致（`--help` 文本、用法错误、退出码、组合短选项）。
- **`quickjs-conformance`** — 候选实现与 C 参考实现之间的差分测试 harness。

143 个测试，23 个测试套件，全部通过；`cargo clippy -D warnings` 干净。

### 尚未实现

运行期整体缺失（M3+）：对象模型、调用栈、异常、内建库、模块、正则、BigInt、
TypedArray、`std`/`os`、AOT、C ABI 层、Temporal、Intl。

编译器层面仍未实现，均返回明确的 `SyntaxError` 而不是静默生成错误的字节码：
`try/catch/finally`、`for-in`/`for-of`、解构、类、生成器与 async、`with`、模块、
可选链、数组与对象字面量、`??`。

### 已知优化差距

以下用例**语义正确但字节码不同**，全部来自参考实现的优化层，单独记录在一个
`#[ignore]` 的差分测试里，让差距可见且无法悄悄扩大：

- `fold_constants` — 常量条件（`while(1)`、`if(0)`）应删除测试指令
- `skip_dead_code` — 跳转之后的连续死跳转应删除
- `tail_call` — `return f()` 应编译为尾调用

### 许可

MIT。这是对 [bellard/quickjs](https://github.com/bellard/quickjs) 的重写，
原实现同为 MIT 许可。
