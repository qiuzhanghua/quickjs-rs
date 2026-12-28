# P5 S2.1–S2.2：超限索引的复现与溢出存储设计（2026-12-28）

**状态：S2.1 复现已完成并留档；S2.2 设计已确定（本文）；S2.3/S2.4 的记账与实现记录见
[`p5-plan.md`](p5-plan.md) 的 S2 完成记录。不新增公开 API，不改 `ARRAY_ELEMENT_LIMIT`，
不改 `docs/api-surface.txt` 的 promised 集合。**

## S2.1 复现（改动前，HEAD `54d5afc`）

同机（Linux x86_64，`--release` 构建的 `qjs`），脚本 `/tmp/s21_bench.js`：`let a = [];
for (i = 0; i < N; i++) a[(1 << 24) + 1 + i] = i`，索引全部 `>= ARRAY_ELEMENT_LIMIT`
（`1 << 24`），`--memory-limit` 未设：

| N | write_ms | 相对 N/2 倍率 | 进程 RSS | malloc 调用数 |
|---:|---:|---:|---:|---:|
| 2000 | 39 | — | 12064 KB | 23342 |
| 4000 | 124 | 3.2× | — | 35342 |
| 8000 | 459 | 3.7× | 12952 KB | 59342 |
| 16000 | 1816 | 4.0× | 14032 KB | 107342 |

- 写入量翻倍、时间接近 4×：`props` 是 `Vec<(PropertyKey, Property)>`，每次新索引落进去都要
  线性扫描“是否已存在”（`try_define_key` 的 `iter_mut().find`），所以是 O(N²)。
  对比同一 N 的稠密写入（`a[i] = i`）：N=2000/4000/8000/16000 分别 1/4/9/12 ms，接近线性。
- 分配计数：每次写入约 4–5 次 `malloc`（`PropertyKey` 的字符串、`props` 扩容、`length`
  更新产生的临时量等），N 翻倍计数翻倍，但墙钟是二次的——瓶颈不是分配器而是线性查找。
- `--memory-limit 2M` 下 `for (i = 0; i < 15000; i++) a[(1 << 24) + i] = i`：
  **完整跑完、exit 0**（`completed written=15000`）。N=100000 时同样 exit 0、RSS 26980 KB、
  耗时 74.66 s——这部分存储完全没有进入 heap 记账，所以 `--memory-limit` 既没报错也没
  提前停下。`qjs -d` 也看不到它作为数组存储：这些条目只体现为 `properties` 行里普通属性
  槽的增长。
- `Object.keys(a)` 在 N=2000 时 10 个键正常（仅做功能确认）；稠密前缀与 `length` 语义不变。

结论：问题可以复现，且是“线性查找的二次形状 + 未记账”两件事，S2.2 只针对**超限索引**设计
溢出存储，不动稠密路径与普通对象属性表。

## S2.2 溢出存储设计

### 位置

`ObjectData` 增加一个私有字段（`pub(crate)` 不进入 promised API；`ObjectKind::Array` 的
字段与 `ObjectData.props` 的类型都不改，保持公开签名与既有普通对象属性表原样）：

```rust
/// 数组元素索引 `>= ARRAY_ELEMENT_LIMIT` 的存储（按索引有序）。
overflow: std::collections::BTreeMap<u32, Property>,
```

只有 `ObjectKind::Array` 的对象会用到它；普通对象、字符串属性、`length` 仍走 `props` 与
现有数组路径。稠密前缀 `Vec<Value>` 与 `ARRAY_ELEMENT_LIMIT` 都不变。

### 候选与取舍

| 候选 | 查找/写入 | 有序性 | 删除 / 截断 | 结论 |
|---|---|---|---|---|
| 继续放 `props`（现状） | O(n) 线性扫描 | 数组索引由 `OwnPropertyKeys` 另外排序，但扫描仍然线性 | 线性移位 | 不采用：这就是复现出来的问题 |
| 第二张 `Vec<(u32, Property)>` 保持有序 | 二分查找 O(log n)，但**插入/删除 O(n) 移位**；顺序写是 O(1) 摊还，随机写仍是二次 | 天然升序 | 截断可取前缀 | 不采用：随机高索引写入仍是“另一个线性表”，只是改名（S2 停止条件明确排除） |
| `HashMap<u32, Property>` | O(1) 平均 | 无；`OwnPropertyKeys` 每次都要取出并排序 O(k log k) | 截断要全表扫描 | 不单独采用：截断/删除与枚举顺序的成本落到了别处 |
| **`BTreeMap<u32, Property>`（采用）** | O(log n) 查找/插入/删除 | 迭代即索引升序 | `split_off` 截断 O(log n + 被删项)；`remove` O(log n) | 采用 |

`BTreeMap` 的取舍逐项：

- **有序性**：`BTreeMap` 迭代顺序就是 `u32` 升序，正好是 §10.1.6 `OrdinaryOwnPropertyKeys`
  对数组索引要求的数字升序；不需要像 `props` 那样先收集再 `sort_unstable`。
- **删除**：`remove(&index)` O(log n)，不像 `props` 的 `Vec::remove` 要搬移后面的条目。
- **属性描述符**：值仍是完整的 `Property`（value/getter/setter/writable/enumerable/
  configurable/descriptor_fields），所以 `Object.defineProperty(a, LIMIT + k, {get…})`、
  非默认可写性等描述符与普通属性完全同形，不需要第二套属性类型。
- **空洞**：不插入即空洞；`delete a[LIMIT+k]` 直接 `remove`。不会存储 `Value::Hole`
  （空洞与显式 `undefined` 仍由“没有条目”与 `Value::Undefined` 区分）。
- **`length` 截断**：`a.length = n` / `array_truncate` 对 `overflow` 做一次 `split_off(&n)`
  一次砍掉 `>= n` 的全部条目（与 `props` 的 `drop_sparse_indices` 并列），并把砍掉的大小
  退回 heap 记账。
- **`seal`/`freeze`/`preventExtensions`**：数组元素属性仍由 `elements_writable` /
  `elements_configurable` 与逐索引条目共同决定；`set_integrity_level` 走
  `[[OwnPropertyKeys]]` + `[[DefineOwnProperty]]`，溢出条目出现在 `property_entries()` 里，
  因此会像稠密元素一样被逐个应用 `configurable:false`/`writable:false`；`seal` 不改值，
  `freeze` 锁值。`preventExtensions` 只影响新增条目，已有条目仍可改值/重定义（与普通属性
  一致）。
- **`OwnPropertyKeys` 顺序**：`property_entries()` 把 `props`、稠密元素与溢出条目合在一起，
  调用方（`object_own_property_keys`）本来就把数字键收集后 `sort_unstable`，所以升序数字键
  在所有字符串键之前、字符串键按定义顺序、symbol 最后；与改动前完全一致。
- **与普通字符串属性的区分**：溢出表只接收经 `array_index` 解析且 `>= ARRAY_ELEMENT_LIMIT`
  的键；`"01"`、`"-1"`、`"4294967295"`（`2^32-1`，`length` 保留值）等仍然走普通属性表。
  数组上的非数字字符串属性也仍在 `props`。
- **与 `props` 中已有同名数值键的关系**：通过公开 `define_key` 等无 heap 参数的老入口
  直接写进 `props` 的数值键保持在 `props`（不迁移、不复制）；溢出插入先看 `props` 是否
  已有该键，有则替换 `props` 里的条目，避免同一索引出现两份。

### 查找与修改路径

- 读：`own_property_key` / `has_own_key` / `write_value_key` 在 `props` 未命中时按索引查
  `overflow`（`array_index` 不匹配数字键时直接返回 `None`，普通字符串键不付 `BTreeMap`
  的代价）；`ordinary_own_property`、`lookup_key`、`own_property_including_array`、
  `element_attributes`、`first/last_*_at_or_above`、`lowest_table_index_at_or_above` 都经由
  这些入口或显式查 `BTreeMap` 的区间，因此不再线性扫描。
- 写：脚本可达的数组索引写入最终走 `set_property_with_key`、`object_define_own_property`、
  `builtins/array.rs::store_or_throw` 与 `define_function_property` 四个入口；当索引
  `>= ARRAY_ELEMENT_LIMIT` 时走 `try_define_overflow_key`，其余索引仍走原有稠密/属性表路径。
- `array_set_length` / `array_truncate` 截断时同时清理 `overflow`；`delete_key_accounted`
  （引擎内部入口）删除溢出条目并把大小退回记账。
- 公开的 `delete_key`（无 heap）仍能删掉溢出条目（脚本可见语义一致），只是不退记账；
  因为那些条目本来就是经带 heap 入口创建的，所有引擎 `[[Delete]]` 走
  `delete_key_accounted`。
- 稠密路径（`try_array_set`/`try_array_store`/`try_array_push*`、`fast_array_set`）不增加
  任何分支成本：进入溢出表前原本就会走 `Ok(false)` / `try_define_key` 的稀疏分支。

### 记账（S2.3 已实现，记录见 [`p5-plan.md`](p5-plan.md) 的 S2 完成记录）

- 全部引擎写入口（`builtins/*.rs`、`interp.rs` 共 24 处调用点）改走带 `&Heap` 的
  内部入口 `try_define_key` / `try_define_data_key` / `try_create_data_property_key` /
  `define_function_property`；它们都汇入 `try_define_key_inner(Some(heap), …)`，溢出表只在
  `heap: Some` 时创建条目并 `adjust_payload(+OVERFLOW_ENTRY_BYTES)`。删除走
  `delete_key_accounted`，`array_set_length`/`array_truncate` 走 `drop_overflow_above`
  （`split_off`），两者按移除条数退回记账（`delete_key_inner(Some(heap), …)`）。
- 溢出条目按**建模大小** `OVERFLOW_ENTRY_BYTES = size_of::<(u32, Property)>()` 计（
  `BTreeMap` 真实节点开销不可精确取得，按每项一个槽位建模，与 `props` 报告“按容量计槽位”
  同一口径；该常量同时用于 heap 记账和 `-d` 报告，两者不会各说各话）。
- 每次插入新条目 `heap.adjust_payload(+OVERFLOW_ENTRY_BYTES)`；截断/删除按移除条数
  `adjust_payload(-n * OVERFLOW_ENTRY_BYTES)`；`JsObject::external_bytes` 的 Array 分支把
  `overflow.len() * OVERFLOW_ENTRY_BYTES` 加进去，确保 register/释放与增量记账对称。
- `--memory-limit` 下，写入循环在解释器checkpoint（回边/调用/每指令）或 builtin 循环里的
  `check_memory_limit` 处看到增长后的 `used_bytes`，抛出可 catch 的
  `InternalError: out of memory`；`qjs -d` 的 `properties` 行包含溢出条目的计数与字节，
  `malloc_size` 不重复计数（`allocated_bytes` 已含溢出字节，报告只再加未计入 heap 的
  `props` 槽位）。
- 公开的 total 入口（`JsObject::define_key`/`delete_key` 等不带 `&Heap` 的 API）保持签名
  不变；它们不负责记账（与 `props` 表本来就不入 heap 记账同一原则），引擎脚本路径全部经
  带 `&Heap` 的内部入口。

### 不做的事

- 不改 `ARRAY_ELEMENT_LIMIT`（不降上界来“绕过”问题）。
- 不重写 `props` 为哈希表/字典；不新增公开 API/字段/变体；不改 test262 skip 判据。
- 不改 `ObjectKind` 枚举的变体或字段（避免公开 API 破坏）；`ObjectData` 只加私有字段。
