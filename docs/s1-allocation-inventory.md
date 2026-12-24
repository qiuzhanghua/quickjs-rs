# P5 S1.1：分配点清单与失败边界（2026-12-23）

**状态：S1.1 已完成，S1.2 的测试注入器已完成；S1.3 已获授权，C2 稠密数组元素已修复并注入
验证，C5 字符串已修复拼接、repeat 与 pad 的末尾 buffer 并注入验证，C5 其余点仍在进行。**
S1.4（`Gc::new` 对象图）还没有授权，本文不把它算作已做。

这是本轮的范围声明，不是“所有分配都已审计”的证明。**不在本文的覆盖项里、或没有标为
已覆盖的分配，不因此变成可 catch。** 没有列出的 raw `Vec` / `String` / `Box` 分配仍按未覆盖
处理；C12 是这一类别的兜底项，不是“其他都不存在”。

## 范围与方法

- 对象：`quickjs-pure` 默认构建（无 `intl` / `temporal` feature），以及它直接依赖的
  `quickjs-gc`、`quickjs-parse`、`quickjs-compile`、`quickjs-regexp` 中**从 JavaScript 可达**的
  分配。
- 方法：按 `try_reserve*`、`try_vec_with_capacity`、`try_push`、`reserve`、
  `Vec::with_capacity`、`Vec::new` + `push`、`String`、`Box::new`、`Gc::new` 等模式做了静态
  搜索，并逐一读了会按脚本长度放大的主要路径。固定大小的小分配没有逐个列出，见 C12。
- 判断“可 catch”要求分配失败最终变成脚本可捕获的异常；本文明确区分：
  - **已覆盖**：走 `Interp` 的 `try_*` / `try_reserve*` 入口，或返回 `Option` 后由调用方映射；
  - **abort**：代码审计显示仍是 raw 分配，失败会走 Rust 的 `handle_alloc_error`；
  - **未验证**：代码尚未逐点证明，或依赖第三方分配器。
- 只有 S1.2 注入器**实际跑过**的路径才称为“注入验证”；其余“可 catch”是代码审计结论，
  后续 S1.3 仍要为每个已修类补注入回归。

## 已经接上的可失败入口（现状，不是 S1.3 的修复）

S1.1 时源码搜索得到默认引擎里显式的可失败分配入口只有这些（S1.3 C2 新增的
`try_array_*` 见下文完成记录，不在这个旧快照里）：

- 6 处 `try_vec_with_capacity`：`String.padStart/padEnd` 的第一个 padding buffer；
  `Array.join` 的 parts；`Array.sort` 的临时 values；`TypedArray.join` 与
  `TypedArray.toLocaleString` 的 parts；`RegExp` 的 generic substitution buffer。
- 5 处 `try_push`：`Array.join`、`Array.sort`、`TypedArray.join`、`TypedArray.toLocaleString`
  的增长点。
- 3 处直接 `try_reserve_exact`：`TypedArray` 的
  `allocate_zeroed`、可调整 `ArrayBuffer` 的增长、`TypedArray` 的 set growth。
- 另有 5 处先做 `Interp::reserve` 预检：`String.repeat`、数组 join 的最终字符串，以及
  `TypedArray` / `ArrayBuffer` 的分配与增长点。前两处后面仍接 raw 分配（`str::repeat` /
  `parts.join`），只预检 `--memory-limit`，不兜 allocator 失败；后三处后面接
  `try_reserve_exact`，所以 allocator 失败可 catch。

| 已覆盖的子分配 | 代表点 | 说明 |
|---|---|---|
| `String.padStart/padEnd` 的 padding `Vec<u16>` | `crates/quickjs-pure/src/builtins/string.rs:1491` | 只覆盖第一个大 buffer；第二个 `Vec::with_capacity` 在 `:1497`，不覆盖 |
| `Array.prototype.join` 的 parts | `crates/quickjs-pure/src/builtins/array.rs:1004,1015` | `try_vec` / `try_push`；最终 `parts.join`（`:1022`）仍是 raw 分配，只做了 `reserve`（`:1021`） |
| `Array.prototype.sort` 的临时 values | `crates/quickjs-pure/src/builtins/array.rs:2196,2206,2208` | 排序的临时数组；最终结果和其他临时 vec 未覆盖 |
| `TypedArray.prototype.join` / `toLocaleString` 的 parts | `crates/quickjs-pure/src/builtins/typedarray.rs:1540,1547,2857,2881` | 最终 `parts.join` 与结果字符串仍走 raw 分配 |
| `RegExp` substitution 输出 | `crates/quickjs-pure/src/builtins/regexp.rs:1752` | 只覆盖展开后的 `Vec<u16>`；captures/临时 vec 未覆盖 |
| `ArrayBuffer` / `TypedArray` backing store | `crates/quickjs-pure/src/builtins/typedarray.rs:644-653,768,904` | 分配失败可映射为 `RangeError`（ArrayBuffer）或 `InternalError`；内存记账在申请/增长处 |

旧文档里“`String.repeat`/`pad`/`join`/`sort` 都走 `try_*`”的概括不准确：当前树里
`repeat` 只做 `reserve`，`pad` 只有第一个 buffer 和 join 只有 parts / sort 只有临时表在
`try_*` 里。以本表为准。

以上是 S1.1 的基线快照。S1.3 C5 已把 `String.repeat` 和 pad 的最终 joined buffer 改成
fallible（见下文 C5 记录）；`Array.join`、`Array.sort`、`TypedArray` 等其余子分配仍以此表
的“未覆盖”为准，直到各自条目被修复。

这些覆盖**都只覆盖子分配**。结果值最终还要经过 `Gc::new`（见 C1），所以不能据此说整个
builtin 不会 abort。

## 未覆盖/保留边界（S1.3 的候选范围）

| 类 | 脚本控制 | 当前失败行为 | heap 记账 | 代表点 | S1.3? |
|---|---|---|---|---|---|
| C1 `Gc::new` 对象图 / `Box` | JS 每创建一个对象、字符串、闭包、编译对象；源码长度也会放大 | **abort**；`Gc::new` 用 `Box::new`，没有 fallible 入口 | 分配成功后才 `register`，不预检 | `crates/quickjs-gc/src/lib.rs:867`；`Gc::new` 被 `value.rs`、`interp.rs`、`object.rs` 大量调用 | **否，留给 S1.4** |
| C2 稠密数组元素 `Vec<Value>` | `a.length`、索引写入、`push`、`new Array(n)` | **已覆盖（S1.3 C2）**；JS 可达路径改走 `try_array_set`/`try_array_store`/`try_array_push*`，失败为可 catch 的 `InternalError`。公开的 `array_set`/`array_store`/`array_push`/`array_push_hole` 签名不变，仍保留 abort 兼容行为（仅外部直接调用者如 C ABI `bjson`）；`Interp::new_array` 直接移入 `Vec`，不再先建空数组再逐个写入 | 增长后 `charge_capacity`；`try_reserve` 在扩容前执行，失败不改 `length` | `object.rs` 的 `array_*` / `try_array_*`；`interp.rs:array_alloc` | 已修 |
| C3 对象属性表 `props` | 大量属性键；对象属性表增长 | **abort**；`data.props.push` 无 fallible 入口 | **不计入 heap**（`memory.rs` 单独加回报告） | `object.rs:3880,3888` | 是 |
| C4 `Map` / `Set` entries | 大量 `set/add`、集合运算、迭代器结果 | **abort**；`collection_entries()` 先 clone，再 push，再重建 | 重建后 `set_collection_slots` 才调整；中间不预检 | `object.rs:259,371`；`builtins/map.rs:524` 等 | 是 |
| C5 字符串载荷与字符串 builtin | 字符串长度、repeat/pad、replace、JSON.stringify、Base64、字符串拼接/转换 | **部分覆盖（S1.3 C5 进行中）**：`JsString::concat` 扁平路径、`+` 的 WTF-8 拼接、`repeat`、pad 末尾 joined buffer 已走 fallible helper 并映射为 `InternalError`；其余如 JSON 输出、Base64、replace/case/normalize、`fromCharCode`/`raw`、rope flatten 仍按点审计 | 最终字符串 bytes 在 `Gc` 后计入；中间 buffer 不计 | `value.rs` 的 `try_wtf8_*`；`builtins/string.rs` 的 `repeat`/`pad`；`builtins/json.rs:87`；`quickjs-parse/src/wtf8.rs:162,190` | 进行中，未完成 |
| C6 词法/解析（源码长度驱动） | 脚本长度、token 数、AST 节点数 | **abort**；`Vec` 增长与 `Box::new` 节点都是 raw | **否**，AST/lexer 临时数据不在 heap | `quickjs-parse/src/lexer.rs:207,656,957`；`parser.rs` 中大量 `Box::new` / `Vec` 节点 | 是 |
| C7 编译（源码长度驱动） | 函数大小、指令/常量/atom 数量 | **abort**；`Compiler` 的 `insns`/`atoms`/`cpool` 等是 `Vec::new` + push | 最终 `CompiledCode` 注册后计入；中间表不计 | `quickjs-compile/src/compiler.rs:800-866,10779,12269` | 是 |
| C8 RegExp 模式编译与 captures | pattern 长度、输入长度、捕获组数 | **abort**；`chars.collect`、captures/临时 units 的 `Vec::with_capacity` 都 raw | **否**（除最终结果外的临时数据） | `quickjs-regexp/src/parser.rs:84`；`builtins/regexp.rs:507,543,1606,1729` | 是 |
| C9 Array/Iterator/TypedArray 批量临时数组 | `Array`/`Iterator` 的元素数量、参数数量 | **abort**；`with_capacity`/`to_vec`/`collect` 多为 raw | **否**（临时数组）；结果对象随后走 C1 | `builtins/array.rs:2243,2390,2746,2801`；`builtins/iterator.rs:939,2104`；`builtins/typedarray.rs:2654,2667` | 是 |
| C10 调用帧、operand stack、参数/rest 数组 | 调用深度、参数数、数组展开长度 | **abort**；`frames`/`values` 的 push、`Vec::with_capacity(length)` 参数表都 raw | **否**；只有 stack-size 预算，没有 memory-limit 记账 | `interp.rs:1353,1359,6050,10917` | 是（需先限定范围） |
| C11 GC/运行期内部临时量 | 堆对象数、存活对象数、回收栈 | **abort**；快照/标记栈的临时 `Vec` 都是 raw | **否** | `quickjs-gc/src/lib.rs:636` 及 `collect` 内快照/栈 | 否，单独评估 |
| C12 固定大小/未逐点列出的 raw 分配 | 不直接由脚本长度决定，或未逐点审计 | **abort / 未验证**；任何不在上表或覆盖项里的 raw 分配都按未覆盖处理 | 视位置而定，未逐项证明 | 其余 `Vec` / `String` / `Box` / `Gc` 分配 | 先不承诺 |

## 边界说明

- C1 是全局保留边界：即使 S1.3 修了某个大 buffer，它最终仍要构造 `Gc<JsObject>` /
  `Gc<JsString>`；`Gc::new` 失败仍 abort。S1.3 的注入回归必须用大小阈值或计数把失败打在
  目标 buffer 上，不能把“整个 builtin 不 abort”当成验收结论。
- S1.4 如需给 `Gc` 增加 `try_new` 一类入口，属于公开 API 变更，必须单独提出、不能在本批
  顺手加。当前不存在这样的 API。
- 以下路径不在 S1.1 的审计范围，仍视为**未覆盖的第三方/宿主边界**，不能算作已修复：
  - `quickjs-intl` 在 `intl` / `temporal` feature 下的 ICU4X / `temporal_rs` 分配；
  - `quickjs-host` 的 `std`/`os` 宿主层分配；
  - `quickjs-capi` 的 C 侧 `js_malloc` 系列调用；它们有独立的 C ABI 生命周期，不经过
    Rust 的 `Vec`/`String` fallible 机制。
- 本文没有修改 `ARRAY_ELEMENT_LIMIT`、内存记账逻辑、`Gc`、任何公开 API 或 test262 skip
  判据；S1.1–S1.2 不改变引擎语义。

## S1.2 注入器

测试在 `crates/quickjs-pure/tests/alloc_failure.rs`。它只在那个 integration test binary 里
定义进程级 `#[global_allocator]`，生产库不链接它，也没有运行期开关；`scripts/check-unsafe.sh`
把该测试文件作为有理由的测试例外列在白名单里。

机制（细节见文件头注释）：

- 父测试进程以 `--exact child_case_driver --nocapture --test-threads=1` 重新启动自己，子进程
  才登记并 arm 注入；
- 只在一次 `Context::call` 的窗口内 arm，runtime / context / script / function value 都在
  arm 前构造；
- 只对大于等于阈值（测试里是 1 MiB）的请求失败一次，然后自动 disarm，因此小请求和错误路径
  不消耗/不重复消耗失败；
- 子进程存活并输出 `InternalError|out of memory|true` 才算通过；raw 分配失败会 abort 子
  进程，父进程会看到非零退出，不会被误报为通过。

当前提交的用例：

- `a_failed_allocation_is_catchable_in_a_subprocess`：`padStart(2^21)` 的第一个大
  `Vec<u16>` 走 `try_vec_with_capacity`，失败后脚本 catch 到 `InternalError: out of memory`；
- `array_element_growth_failure_is_catchable`：`a[131072] = 1` 的稠密元素扩容走
  `try_array_set`，失败后脚本 catch 到 `InternalError: out of memory`，`a.length` 仍为 0，
  随后的小索引写入成功；
- `string_repeat_failure_is_catchable`：`"x".repeat(1048576)` 的结果 bytes 走
  `try_wtf8_repeat`，失败可 catch；
- `string_pad_final_buffer_failure_is_catchable`：`padStart(2097152, "x")` 的第一个
  padding `Vec<u16>` 成功后，让最终 joined `Vec<u16>` 失败（`fail_after = 1`），仍可 catch；
- `small_allocations_do_not_consume_the_arming_window`：一个只分配小值的调用必须成功，且调用后
  触发仍处于 armed 状态，证明测试/调用机制本身的小分配不会污染窗口；
- `child_case_driver` 是子进程入口，在父进程里是 no-op。

命令和结果：

```text
$ cargo test -p quickjs-pure --test alloc_failure -- --nocapture
running 6 tests
test array_element_growth_failure_is_catchable ... ok
test child_case_driver ... ok
test small_allocations_do_not_consume_the_arming_window ... ok
test a_failed_allocation_is_catchable_in_a_subprocess ... ok
test string_repeat_failure_is_catchable ... ok
test string_pad_final_buffer_failure_is_catchable ... ok
```

限制：目前经过注入**实测**的是 padStart 第一个大 buffer、pad 的最终 joined buffer、
`repeat` 结果 bytes 与 C2 数组元素扩容；其余“可 catch / abort”是代码审计分类，不是逐点注入
结果。注入器目前也不能证明不同 allocator 实现（例如返回 null 与回收站语义不同的分配器）下
的行为；C1/C11 及第三方分配仍是保留边界。S1.3 每修一类，应把该类加入这个父子进程 runner，
并在成功路径上保持现有测试和 `./scripts/check.sh` 全绿。

## S1.3 完成记录

### C2 稠密数组元素（2026-12-24）

范围为 JS 引擎可达的稠密数组写入与扩容；未改公开 API、`ARRAY_ELEMENT_LIMIT`、内存记账或
稀疏回退语义。

- `JsObject` 内部新增 `try_array_set` / `try_array_store` / `try_array_push` /
  `try_array_push_hole`，扩容一律先 `try_reserve` 再 `resize`/`push`，失败返回
  `ArrayAllocError::OutOfMemory`；公开方法委托它们并在失败时保留原来的 abort 行为。
- `Interp::array_alloc` 把失败映射为 `InternalError: out of memory`；`interp.rs`、
  `builtins/{array,map,object,promise}.rs` 的 JS 可达调用点全部转换。`fast_array_set` 也改为
  返回 `JsResult<bool>`，OOM 不再被误当成“未命中快路径”。
- `Interp::new_array` 通过 `JsObject::array_from_elements` 直接移入 `Vec`，不再用
  `Vec::with_capacity` 后逐个 `array_set` 复制一遍。
- 已知保留：`quickjs-capi/src/bjson.rs` 直接调用公开 `array_push`，属于 C ABI 边界的宿主
  路径，仍按公开方法语义 abort；未纳入 JS 引擎可达路径的 C2 修复。

### C5 字符串（2026-12-24，进行中）

本次修的是字符串构造中可由脚本长度直接放大、且调用方能把失败变成 JS 异常的路径；没有改
公开 API、`Wtf8` 定义或 test262 判据。

- `value.rs` 新增内部 `StringAllocError`、`try_wtf8_concat`、`try_wtf8_repeat`、
  `try_wtf8_from_units` / `try_wtf8_to_units`；`JsString::concat` 的公开签名不变，内部拆为
  `try_concat`。扁平拼接仍保留跨边界的 high+low surrogate 合并语义，失败返回
  `StringAllocError::OutOfMemory`。
- `interp.rs` 的字符串 `+` 改为 `try_concat` / `try_wtf8_concat`，失败映射为
  `InternalError: out of memory`；`None`（超过字符串长度上限）仍是原 `string too long`
  错误。
- `String.prototype.repeat` 改为 `Wtf8` 上的 fallible repeat；`padStart/padEnd` 的 filler
  与 text units、最终 joined `Vec<u16>`、units→Wtf8 都改为 fallible。按 code unit 截断、
  lone surrogate 与跨 seam surrogate pair 合并语义保持不变。
- 注入回归：`alloc_failure` 增加 `repeat` 与 `pad-tail` 两个子进程用例，共 6 个测试通过；
  `builtins` 238 passed / 1 ignored，`basics` 7 passed。
- **C5 未完成部分**：`builtins/string.rs` 的 `fromCharCode`/`fromCodePoint`/`raw`、replace/
  split/slice/case/normalize/HTML 方法中的 raw `Vec` 与 `Wtf8::from_units`，JSON.stringify
  输出增长，Base64、`Array.prototype.join` 最终 `parts.join`，以及 `Wtf8` rope 的 flatten。
  这些仍是未覆盖边界，不能把 C5 记为完成。
