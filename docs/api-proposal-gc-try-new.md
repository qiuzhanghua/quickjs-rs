# API 提案：`Gc::try_new` 及构造函数可失败入口（已批准，已实施）

**状态：2026-12-28 获批准并落地（S1.4 实施）。** 实施摘要：`quickjs-gc` 的
`Gc::try_new` / `GcAllocError` / `Heap::try_register` + `tests/try_new.rs`；`quickjs-pure`
的隐藏 `try_*` 构造点与引擎调用点迁移（`Interp::box_alloc` 边界）；`alloc_failure.rs` 的
`box-refusal` / `box-recovery` 子进程回归；`docs/api-surface.txt` 重录（promised 4194 →
4197，internal 1180 → 1230）；`compatibility.md` 计数同步。残余边界与测量见
[`p5-plan.md`](p5-plan.md) 的 S1.4 实施记录。依据见 [`s1.4-gc-spike.md`](s1.4-gc-spike.md)。

## 为什么不能用内部路径解决

`Gc::new` 是 `quickjs-gc` 的 promised API（`js_gc::Gc::new() | fn(heap: &Heap, value: T) -> Gc<T>`）。
调用面在引擎里不是一处：`quickjs-pure` 有 44 处直接 `Gc::new`，另有 645 处通过
`.string()` / `.new_object()` / `JsObject::function()` 等 promised 构造函数间接调用它
（合计 692 处，见 spike 第 1 节）。这些间接入口本身也是 promised API，且返回 total 的
`Gc<T>`/`Value`，要让最终对象盒可失败，必然要动它们的签名或新增可失败变体——无法只靠
crate 内部 helper 完成。

工具链也没有捷径：`Box::try_new` 在 rustc 1.100.1 上仍为 unstable（`allocator_ext`,
issue #163177），所以真 crate 里必须自己 `alloc(Layout)` + null 检查 + 可失败 `register`。

## 提案的公开变化（最小集）

### 1. `js_gc::Gc::try_new`

```
js_gc::Gc::try_new() | fn(heap: &Heap, value: T) -> Result<Gc<T>, GcAllocError>
js_gc::GcAllocError | enum { BoxAllocation, HeapRegistry }
```

- 新增：1 个方法 + 1 个（带 `#[non_exhaustive]` 的）枚举，进 promised。
- `Gc::new` **签名不变**，继续 total（失败仍走 `handle_alloc_error` 的兼容行为）；
  它委托 `try_new` 并在 `Err` 时 abort。这与仓库已有的 `array_set` / `try_array_set`
  模式一致：公开 total 接口保留兼容语义，内部/新增可失败接口返回错误。
- `GcAllocError` 的两个 variant 对应 spike 第 4 节的两步分配失败：
  - `BoxAllocation`：`GcBox<T>` 的 `alloc` 返回 null；
  - `HeapRegistry`：`Heap::register` 的槽位/注册表增长 `try_reserve` 失败。
  两种情况都保证正文所述的失败不变量：`live`/`allocated`/`boxes` 不变，`value` 被恰好
  丢弃一次。

### 2. 构造函数的隐藏可失败变体（`#[doc(hidden)]`，进 internal 而不是 promised）

为了让引擎迁移又不扩大承诺面，约定：每个构造点加一个
`#[doc(hidden)] pub fn try_*(...) -> Result<…, …>`，public 的 total 版本保持签名不变并委托。

| 现有 promised 入口 | 新隐藏入口（internal） |
|---|---|
| `Value::string(heap, text)` | `Value::try_string(...)` |
| `Value::string_wtf8(heap, text)` | `Value::try_string_wtf8(...)` |
| `Interp::string(text)` / `Interp::string_wtf8(text)` | `Interp::try_string(...)` / `try_string_wtf8(...)` |
| `Interp::new_object(proto)` / `new_object_with_prototype` | `Interp::try_new_object(...)` |
| `Interp::new_cell(value)` / `Interp::bigint(value)` | `try_new_cell` / `try_bigint` |
| `JsObject::ordinary/array/function/host_object/proxy` | 对应的 `try_*` |
| `JsObject::array_from_elements`（已 `pub(crate)`） | 改为返回 `Result` 或新增 `try_*` |

合计：promised 面只增 `Gc::try_new` + `GcAllocError` 两项；其余 645+ 个调用点通过隐藏
`try_*` 迁移，`docs/api-surface.txt` 的 internal 数量会上升，promised 从 4194 变为 4196
（实际落地时为 **4197**：`GcAllocError` 带 `#[non_exhaustive]` 且两个 variant 各算一项）。

## 实施步骤（批准后才做，单独一批）

1. `quickjs-gc`：`Gc::try_new` + `GcAllocError`；`Heap::register` 返回 `bool`/`Result`，
   顺序按 spike 第 4 节；`Gc::new` 委托并在 `Err` 时 abort。新增单元测试：注入分配失败
   后 `live_count`、`used_bytes`、`Gc::strong_count` 不变，值被 drop 一次。
2. `quickjs-pure`：按图上的 9 个构造函数加 `try_*`（`#[doc(hidden)]`），把 44 处直接
   `Gc::new` 和 645 处间接调用改到可失败路径，并在 `JsResult` 边界映射为
   `InternalError: out of memory`（复用 `Interp::out_of_memory` / `array_alloc` / `prop_alloc`
   的现有模式）。
3. 回归：在 `crates/quickjs-pure/tests/alloc_failure.rs` 增加一个子进程用例——在对象
   构造窗口内拒绝一次 `GcBox` 大小的分配，断言脚本 catch 到 `InternalError: out of memory`
   且 `Heap::live_count()`、`used_bytes()` 回到失败前；再加一个“对象图构造中途失败后继续
   运行正常”的对照。
4. 文档：重录 `docs/api-surface.txt`，更新 `compatibility.md` 的 promised 计数与
   `CHANGELOG`；在 `s1-allocation-inventory.md` 把 C1 从“保留边界”改为已覆盖并注明范围。
5. 门禁：`./scripts/check.sh`、主套件逐用例、bench ①。

## 不批准时的默认

保持现状：`Gc::new` 是 C1 保留 abort 边界，`docs/api-surface.txt` 不变。`--memory-limit`
下 `Gc::new` 仍能通过 `Heap::fits`/`check_memory` 在对象循环里给出可 catch 的
`InternalError`（实测 `var a=[]; for(;;)a.push({})` 在 `--memory-limit 8M` 下 catch 到
`InternalError: out of memory`），但真正的分配器返回 null 时仍 abort——这正是保留边界的
准确表述，不写成“不会 OOM abort”。

## 附带说明（不属于本提案）

`Drop for Gc` 的 `defer_release` 里 `pending_releases.push` 和 `Heap::collect` 的快照/标记
栈都是 raw `Vec`（清单 C11）。如果后续批准本提案，C11 的失败路径仍需另行处理；本提案
不覆盖它们。
