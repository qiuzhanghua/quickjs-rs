# P5 S1.1：分配点清单与失败边界（2026-12-23）

**状态：S1.1 已完成，S1.2 的测试注入器已完成；S1.3 已获授权并完成，C2 稠密数组元素、
C3 属性表、C4 `Map`/`Set` entries、C5 字符串、C6 词法/解析、C7 编译、C8 RegExp、C9 批量
临时数组与 C10 调用帧/参数已修复并注入验证，均按本节的范围完成。S1 整批验收于 2026-12-25
通过并随 v1.0.2 发布（记录见 [`p5-plan.md`](p5-plan.md) 的 S1 整批验收记录）。**
S1.4（`Gc::new` 对象图）spike 于 2026-12-28 完成（[`s1.4-gc-spike.md`](s1.4-gc-spike.md)），
随后按批准的 [`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md) 实施：`Gc::try_new`
+ 隐藏 `try_*` 构造点 + `alloc_failure` 的 box 拒绝回归；C1 从“保留 abort 边界”改为
**已覆盖（按 C1 范围）**，残余边界见下表与 S1.4 记录。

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

以上是 S1.1 的基线快照。S1.3 C5 已把 `String.repeat`、pad 的最终 joined buffer、
`Array.join` / `TypedArray.join` / `toLocaleString` 的成品串、RegExp substitution 输出与
JSON/Base64 等字符串载荷改成 fallible（见下文 C5 记录）；`Array.sort` 的临时数组与
TypedArray 的其他临时 buffer 等仍以此表的“未覆盖”为准，直到各自条目被修复。

这些覆盖**都只覆盖子分配**。结果值最终还要经过 `Gc::new`（见 C1），所以不能据此说整个
builtin 不会 abort。

## 未覆盖/保留边界（S1.3 的候选范围）

| 类 | 脚本控制 | 当前失败行为 | heap 记账 | 代表点 | S1.3? |
|---|---|---|---|---|---|
| C1 `Gc::new` 对象图 / `Box` | JS 每创建一个对象、字符串、闭包、编译对象；源码长度也会放大 | **已覆盖（S1.4，2026-12-28 实施）**：`quickjs-gc` 新增公开 `Gc::try_new` + `#[non_exhaustive] GcAllocError`（`BoxAllocation` / `HeapRegistry`），`Heap::try_register` 的槽位增长先 `try_reserve`；`Gc::new` 签名不变、委托并在 `Err` 时 abort。`quickjs-pure` 的构造点改走隐藏 `try_*` 变体 + `Interp::box_alloc` 映射为可 catch 的 `InternalError: out of memory`。**仍保留的边界**：引擎初始化/原型安装与少数 total helper（`make_error`、`part_object`、`iterator_result` 等，见 S1.4 记录）仍是 total abort；`Drop for Gc` 的 `pending_releases.push` 与 `Heap::collect` 的快照/标记栈属 C11 | 分配与注册失败都不改 `live`/`allocated`/`boxes`，`value` 恰好 drop 一次（`tests/try_new.rs`） | `quickjs-gc/src/lib.rs` 的 `try_new`/`try_register`；`quickjs-pure` 的 `try_string*`/`try_new_object`/`try_new_native*` 等；`interp.rs:box_alloc` | 已完成（S1.4，按 C1 范围） |
| C2 稠密数组元素 `Vec<Value>` | `a.length`、索引写入、`push`、`new Array(n)` | **已覆盖（S1.3 C2）**；JS 可达路径改走 `try_array_set`/`try_array_store`/`try_array_push*`，失败为可 catch 的 `InternalError`。公开的 `array_set`/`array_store`/`array_push`/`array_push_hole` 签名不变，仍保留 abort 兼容行为（仅外部直接调用者如 C ABI `bjson`）；`Interp::new_array` 直接移入 `Vec`，不再先建空数组再逐个写入 | 增长后 `charge_capacity`；`try_reserve` 在扩容前执行，失败不改 `length` | `object.rs` 的 `array_*` / `try_array_*`；`interp.rs:array_alloc` | 已修 |
| C3 对象属性表 `props` | 大量属性键；对象属性表增长 | **已覆盖（S1.3 C3）**：脚本可达的属性插入走 `try_define_key` / `try_define_data_key` / `try_create_data_key_fallible` / `try_create_data_property_key`，增长前先 `try_reserve`，失败为可 catch 的 `InternalError`。公开的 `define_key`/`define_data_key`/`try_create_data_key`/`create_data_property_key` 签名不变，仍保留 abort 兼容行为；引擎初始化阶段的原型/内建方法安装仍用公开的 total 入口 | **不计入 heap**（`memory.rs` 单独加回报告）；本类不改记账 | `object.rs` 的 `try_define_key` / `try_create_data_key_fallible`；`interp.rs:prop_alloc` | 已完成（按 C3 范围） |
| C4 `Map` / `Set` entries | 大量 `set/add`、集合运算、迭代器结果 | **已覆盖（S1.3 C4）**：Map/Set 方法先取得可失败 entries/slots 快照，重建与结果集合也走可失败分配；失败为可 catch 的 `InternalError`。公开 `collection_*` 与 `set_collection` 仍保留兼容的 total/abort 语义 | 重建时把 slots 整体移回对象；快照与增长先 `try_reserve`/`try_push`，失败不改原集合 | `object.rs` 的 `try_collection_entries` / `try_collection_slots` / `try_set_collection`；`builtins/map.rs` | 已完成（按 C4 范围） |
| C5 字符串载荷与字符串 builtin | 字符串长度、repeat/pad、replace、JSON.stringify、Base64、字符串拼接/转换 | **已覆盖（S1.3 C5）**：字符串拼接/转换、repeat/pad、slice/replace/split/case/normalize、fromCharCode/raw、JSON.stringify、Base64、escape/URI 编码与解码均走 fallible helper 并映射为 `InternalError`；边界见 C5 记录（运行时 parser、RegExp、批量数组、非字符串 total 转换与 `Gc::new` 不在本类） | 最终字符串 bytes 在 `Gc` 后计入；中间 buffer 不计 | `value.rs` 的 `try_wtf8_*`；`builtins/{string,json,base64,global}.rs`；`quickjs-parse/src/wtf8.rs:162,190` | 已完成（按 C5 范围） |
| C6 词法/解析（源码长度驱动） | 脚本长度、token 数、AST 节点数 | **已覆盖（S1.3 C6）**：lexer/parser 的 token、字符串、AST 节点与回溯快照（`Node<T>`、`ParseFail`）全部可失败，公开 `parse_*`/`Lexer` 入口保留 `SyntaxError` 兼容并在分配失败时 abort；引擎 `eval`/`Function`/module/`evalScript` 路径改走 `*_fallible` 并把失败映射为可 catch 的 `InternalError: out of memory`。边界见 C6 记录 | **否**，AST/lexer 临时数据不在 heap | `quickjs-parse/src/{error,ast,lexer,parser,wtf8}.rs` | 已完成（按 C6 范围） |
| C7 编译（源码长度驱动） | 函数大小、指令/常量/atom 数量 | **已覆盖（S1.3 C7）**：`Compiler` 的指令/常量/atom/变量/作用域/跳转表、AST 深拷贝（`TryClone`）、名字格式化与 `String` 缓冲全部走 `ParseFail` / `PResult` 的 fallible helper；公开 `compile_*`/`Compiler::compile` 保持 `SyntaxError` 签名与历史 abort，引擎与 `quickjs-pure` 入口改走 `*_fallible` 并映射为可 catch 的 `InternalError: out of memory`。边界见 C7 记录 | **否**，编译中间表不计；最终 `CompiledCode` 注册后计入 | `quickjs-compile/src/alloc.rs`；`compiler.rs` 的 `try_push`/`tvec!`/`try_collect_result` 等 | 已完成（按 C7 范围） |
| C8 RegExp 模式编译与 captures | pattern 长度、输入长度、捕获组数 | **已覆盖（S1.3 C8）**：pattern 编译的 chars、语法树节点/`Box`、类区间与集合、组名表、错误文案与匹配期 captures 复制/长度表全部可失败；公开 `parse`/`Regex::compile`/`exec_at` 保持签名与历史 abort，隐藏 `*_fallible` 入口报告 `RegexFail`；引擎 `exec`/构造器/`compile`/`source`/`RegExp.escape`/`MatchInput` 等改走 fallible 并映射为可 catch 的 `InternalError: out of memory`。边界见 C8 记录 | **否**（临时数据不计；最终结果对象随后走 C1） | `quickjs-regexp/src/{alloc,parser,matcher,lib}.rs`；`builtins/regexp.rs` | 已完成（按 C8 范围） |
| C9 Array/Iterator/TypedArray 批量临时数组 | `Array`/`Iterator` 的元素数量、参数数量 | **已覆盖（S1.3 C9）**：`Array`/`Iterator`/`TypedArray` 的批量临时 `Vec`（`sort` 的键/归并缓冲、`with`/`toSorted`/`toReversed`/`splice`/`flat` 的收集、`Array.of`/`from` 的参数表、`Array.from` 字符串分支、`Iterator` 的 `toArray`/`join`/`concat`/`zip`/`zipKeyed`/`chunks`/`windows` 缓冲、TypedArray 的元素快照与 `filter`/`reduce`/`find`/`copyWithin`/`with`/`toReversed`/`toSorted`/search 索引表、`ArrayBuffer.slice` 复制）改走 `Interp::try_vec_with_capacity`/`try_push`/`try_clone_slice`/`try_vec_filled`/`try_array_elements` 与 `JsObject::try_indexed_data_snapshot`，失败为可 catch 的 `InternalError` | **否**（临时数组不计；结果对象随后走 C1） | `interp.rs` 的 `try_*` helper；`object.rs:try_array_elements`/`try_indexed_data_snapshot`；`builtins/{array,iterator,typedarray}.rs` | 已完成（按 C9 范围） |
| C10 调用帧、operand stack、参数/rest 数组 | 调用深度、参数数、数组展开长度 | **已覆盖（S1.3 C10）**：调用帧的 `values`/`frames` 增长、`cells`、参数表（`array_like_to_args`/`list_from_array_like`）、`arguments`/`...rest` 的 `try_passed` 拷贝、`passed_overflow` 的 `take_values`、spread 的 `pop_n` 拆栈、`Function.prototype.call` 的 rest、闭包 `cells`、生成器 `DetachedFrame::attach` 与恢复栈增长、模块包的 `pairs` 都改走 `try_reserve*`/`try_vec_with_capacity`/`try_push`/`reserve`，失败为可 catch 的 `InternalError`（调用深度本身仍由 `stack_limit` 报 `stack overflow`，与此无关） | **否**；只有 stack-size 预算，未新增 memory-limit 记账 | `interp.rs` 的 `push_frame`/`take_values`/`try_reserve_values`/`passed_arguments`/`rest_arguments`/`pop_n`/`array_like_to_args`/`list_from_array_like`；`builtins/function.rs` | 已完成（按 C10 范围） |
| C11 GC/运行期内部临时量 | 堆对象数、存活对象数、回收栈 | **abort**；快照/标记栈的临时 `Vec` 都是 raw | **否** | `quickjs-gc/src/lib.rs:636` 及 `collect` 内快照/栈 | 否，单独评估 |
| C12 固定大小/未逐点列出的 raw 分配 | 不直接由脚本长度决定，或未逐点审计 | **abort / 未验证**；任何不在上表或覆盖项里的 raw 分配都按未覆盖处理 | 视位置而定，未逐项证明 | 其余 `Vec` / `String` / `Box` / `Gc` 分配 | 先不承诺 |

## 边界说明

- C1 在 S1.4 之前是“全局保留边界”：即使修了某个大 buffer，它最终仍要构造
  `Gc<JsObject>` / `Gc<JsString>`，`Gc::new` 失败即 abort。S1.4 之后构造点改走
  `Gc::try_new` / 隐藏 `try_*`，残余范围见 C1 行；C11/C12 仍是保留边界。S1.3 在那之前
  的注入回归必须用大小阈值或计数把失败打在目标 buffer 上，不能把“整个 builtin 不 abort”
  当成验收结论——这条对 S1.4 的回归同样成立：`box-refusal` 只拒绝那次 box 分配。
- S1.4 新增的 `Gc::try_new` + `GcAllocError` 是一次公开 API 变更（promised 4194 → 4197），
  按批准单独落地，不是随补丁夹带；`docs/api-surface.txt` 已重录。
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
`repeat` 结果 bytes、C2 数组元素扩容、C4 集合 slots 快照与 C5 的命名路径；其余“可 catch /
abort”是代码审计分类，不是逐点注入结果。注入器目前也不能证明不同 allocator 实现（例如
返回 null 与回收站语义不同的分配器）下的行为；C1/C11 及第三方分配仍是保留边界。S1.3
每修一类，应把该类加入这个父子进程 runner，并在成功路径上保持现有测试和
`./scripts/check.sh` 全绿。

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

### C4 `Map` / `Set` entries（2026-12-24，完成）

本次修的是 Map/Set builtin 在读取、重建与增长集合条目时由脚本可控制的分配；没有改公开
API、集合语义、迭代顺序、tombstone 语义或 test262 判据。内部仍沿用“取得整个 entries/slots
快照、必要时重建”的表示，不改变这一存储模型。

- `object.rs` 新增 crate-private 的 `try_collection_entries` / `try_collection_slots`，分别以
  `try_reserve_exact` 为 live entries 与含 tombstone 的 slots 预留容量，再逐项克隆；公开的
  `collection_entries` / `collection_slots` 保持原样。另新增 `try_set_collection`，把
  entries 转成 slots 的过程改为可失败，公开 `set_collection` 仍保留兼容的 total 行为。
- `builtins/map.rs` 中 `entries_of`、`map_entries_of`、`entries_of_method`、
  `entries_of_method_slots`、`set_entry`、`this_set`、`receiver_has` 改为可取得 `Interp`
  的失败结果；Map/Set 的 `set`/`add`/`delete`/`get`/`has`/`size`、`getOrInsert*`、
  `groupBy`、`forEach`、迭代器 `next`、`clear` 与集合运算均走可失败快照或增长。集合运算
  的结果 `Vec`、`union`/`difference`/`intersection`/`symmetricDifference` 的 keys/kept 缓冲
  与 `set_of` 都以 `try_vec_with_capacity` / `try_push` 预留；失败在 JS 可达调用处映射为
  `InternalError: out of memory`。
- 注入回归：`alloc_failure` 新增 `collection_growth_failure_is_catchable`（`collection-growth`），
  构造 8192 项的 Set 后注入其 slots 快照分配，`set.add` 被 catch 为
  `InternalError: out of memory`，Set 仍为 8192 项且不含失败的新元素。`alloc_failure`
  共 20 个测试；`builtins` 238 passed / 1 ignored；test262 定向 `Map` 203/203、
  `Set` 382/382（各 1 条 unsupported 为 runner 的 `$262.createRealm`）。其余 Map/Set 路径
  是同一组 helper 的代码审计结论，不称为逐点注入。
- **C4 完成判据**：Map/Set builtin 中由集合规模直接驱动的 entries/slots 快照、结果集合
  构建与条目增长已走可失败入口，失败可被脚本 catch；没有新增公开 API，没有改变集合语义
  或 test262 判据。
- **保留边界（不把 C4 算作覆盖这些）**：`collection_entries()` / `collection_slots()` /
  `set_collection()` 这三个公开方法仍是 total 兼容入口；`print.rs` 的对象打印仍直接使用
  `collection_entries()`，属于 C10/C12 的展示/参数路径。`Gc::new` 创建 Map/Set 与迭代器
  对象本身仍属 C1/S1.4；集合方法里的参数表、call frame、回调 payload 等固定或按参数
  构造的临时 `Vec` 仍按 C10 处理；集合键/值的字符串转换、错误消息与打印格式化仍按 C12
  保留。

### C5 字符串（2026-12-24，完成）

本次修的是字符串构造中可由脚本长度直接放大、且调用方能把失败变成 JS 异常的路径；没有改
公开 API、`Wtf8` 定义或 test262 判据。C5 的范围是字符串载荷与字符串 builtin 中由字符串
长度直接驱动的分配；运行时 parser、源码编译、RegExp 编译、批量数组与 `Gc::new` 的最终对象
不在本类，保留边界见本节末尾。

- `value.rs` 新增内部 `StringAllocError`、`try_wtf8_concat`、`try_wtf8_repeat`、
  `try_wtf8_from_units` / `try_wtf8_to_units`；`JsString::concat` 的公开签名不变，内部拆为
  `try_concat`。扁平拼接仍保留跨边界的 high+low surrogate 合并语义，失败返回
  `StringAllocError::OutOfMemory`。
- `interp.rs` 的字符串 `+` 改为 `try_concat` / `try_wtf8_concat`，失败映射为
  `InternalError: out of memory`；`None`（超过字符串长度上限）仍是原 `string too long`
  错误。
- `builtins/string.rs` 的 trim/concat/toWellFormed/createHtml/split/replace/localeCompare/
  normalize/case mapping/slice/substring/substr/charAt/fromCharCode/fromCodePoint/raw、
  dispatcher 参数表、`matchAll` 的 flags 检查与 HTML 属性值复制均改走 fallible helper；
  `String.prototype.repeat` 使用 `try_wtf8_repeat`，`padStart/padEnd` 的 filler、text units、
  最终 joined `Vec<u16>` 与 units→Wtf8 也都可失败。按 code unit 截断、lone surrogate 与
  跨 seam surrogate pair 合并语义保持不变。
- `substitution.rs` 的 units 版本与模板 group names、`regexp.rs` 的替换输出、`array.rs` /
  `typedarray.rs` 的 join/toLocaleString 成品串、`base64.rs` 的编码/解码与临时缓冲、
  `json.rs` 的 stringify 输出/转义/缩进/key 与 rawJSON 文本、`function.rs` 的
  `Function.prototype.toString` 源码复制均改为 fallible；`json.rs` 的 array replacer 属性
  列表也不再经过判不出失败的 `to_string_lossy` 与 raw `Vec`。
- `global.rs` 的 `escape`/`unescape`、`encodeURI`/`encodeURIComponent`/解码路径不再用
  `format!` 或逐字符 `String` 临时量，输出与
  escape 展开缓冲可失败；percent 编码直接走有效的 `str::chars`，避免
  `Wtf8::code_points` 为每个字符分配一个 `Wtf8`。
- `value.rs` 的 `JsString` rope flatten、`try_wtf8_concat`/`try_wtf8_repeat`/
  `try_wtf8_from_units`/`try_wtf8_to_units`/`try_wtf8_clone`/`try_wtf8_to_string_lossy`
  以及 `normalize.rs` 的 `try_normalize` 全部返回失败而非 abort；最终字符串对象仍受 C1 的
  `Gc::new` 边界约束。
- 注入回归：`alloc_failure` 现有 19 个测试，其中 15 个直接覆盖 C5 路径（`repeat`、pad 末尾
  buffer、`String.raw` 增长、slice、replace、normalize、case mapping 增长、Base64 编解码、
  JSON.stringify、array replacer、rawJSON、字符串转换、escape 输出增长、URI percent 编码
  增长），另有 C2 数组元素、注入器自身与 no-noise 对照；`builtins` 238 passed / 1 ignored，
  `basics` 7 passed。只有这些注入用例是实测；其余路径是代码审计结论。
- **C5 完成判据**：上述由字符串长度直接放大的字符串载荷与字符串 builtin 路径已全部走到
  可失败入口，失败在 JS 可达调用处映射为可 catch 的 `InternalError`；没有新增公开 API、
  没有改变字符串语义或 test262 判据。
- **保留边界（不把 C5 算作覆盖这些）**：`JSON.parse` 的运行时 parser（token 字符串、
  identifier、数组/对象 `Vec`、source map、索引转换与 reviver）属于 C6/后续解析类；
  `eval`/源码复制余下的 parser 与 Function constructor 源码拼接属于 C6/C7；RegExp 模式
  编译与 captures 属于 C8；`Array.from` 字符串分支、Array.sort 临时数组、Iterator/
  TypedArray 批量临时数组属于 C9；参数表/call frame 属于 C10；`Value::to_js_string` 的
  非字符串 total 转换（BigInt/Symbol/Number、错误消息、print/Intl 格式化）受公开 total API
  约束，列为 C12 保留边界；`quickjs-parse/src/wtf8.rs` 的公开 raw 构造方法、C ABI 与
  `Intl` locale 数据也不在本类；所有结果对象的最终 `Gc::new` 仍属 C1/S1.4。上述路径仍可能
  abort，不能由 C5 的完成推断为可 catch。

### C3 对象属性表 `props`（2026-12-24，完成）

本次修的是脚本可控的属性表增长；没有改公开 API、属性顺序、描述符合并、数组稀疏回退语义、
`ARRAY_ELEMENT_LIMIT` 或 heap 记账。属性表仍按插入顺序线性存放 `(PropertyKey, Property)`，
只是扩容前先问分配器。

- `object.rs` 新增 crate-private 的 `try_define_key` / `try_define_data_key` /
  `try_create_data_key_fallible` / `try_create_data_property_key`，在 `props` 满容量时先
  `try_reserve(1)` 再 `push`，失败返回 `TryReserveError`；公开的 `define_key`、
  `define_data_key`、`try_create_data_key`、`create_data_property_key` 委托到它们并在失败时
  保留原来的 `handle_alloc_error` abort 行为。`define_key` 的替换分支（键已存在）不增长，
  仍不失败。
- `interp.rs` 新增 `Interp::prop_alloc`，与 `array_alloc` 并列，把属性表增长失败映射为可
  catch 的 `InternalError: out of memory`。脚本可达的插入点已全部转换：
  `object_define_own_property` 的三处 `define_key`（数组稀疏索引、非普通元素、普通属性）；
  `set_property_with_key_receiver_aware` 的数组超限索引与 `OrdinarySet` 第 3 步新建属性；
  `define_field` 的对象字面量快速路径（`try_create_data_key_fallible`）；`DefineMethod` /
  `DefineMethodComputed` 的 `define_function_property`；`define_private_field`；
  `init_string_wrapper`（`new String(x)` / `ToObject` 的字符串索引，改为返回 `JsResult<()>`）；
  `keyed_result_object`（`Object.groupBy` 等）；`special_object` 的 `arguments` 对象的
  `length`/索引/`callee`/`Symbol.iterator`；`copy_properties`（对象展开与 rest）；
  `for_in_record` 的键记录对象（新增 `record_data` helper）。
- `builtins/object.rs` 的 `getOwnPropertyDescriptors`、`groupBy` 桶、`arguments` 映射索引的
  描述符改写、`fromEntries`；`builtins/array.rs` 的稀疏 `push` 回退；`builtins/iterator.rs`
  的 keyed `zip` 结果对象都改走 `try_define_key` / `try_define_data_key` 并映射失败。
- 注入回归：`alloc_failure` 新增 `property_table_growth_failure_is_catchable`，两个子进程
  用例——`prop-growth`（`o["k" + i] = i` 循环触发 8192→16384 条、80 字节/条 = 1.25 MiB 的
  扩容）与 `prop-define`（`Object.defineProperty` 同一路径）。二者都断言 catch 到
  `InternalError: out of memory`、属性表保持原来的 8192 项且失败键不存在、后续属性写入仍
  正常。`alloc_failure` 共 21 个测试；`builtins` 238 passed / 1 ignored，`basics` 7 passed。
  其余属性插入点是同一组 helper 的代码审计结论，不称为逐点注入。
- **C3 完成判据**：脚本可达路径上的对象属性表增长已走可失败入口，失败可被脚本 catch；没有
  新增公开 API 或改变属性语义；现有测试与 `./scripts/check.sh` 全绿。
- **保留边界（不把 C3 算作覆盖这些）**：公开的 `define_key` / `define_data_key` /
  `try_create_data_key` / `create_data_property_key` 仍是 total 兼容入口；引擎初始化时构建
  原型、构造函数与内建方法（`builtins/*.rs` 的 `install`、`interp.rs` 的 realm 初始化、
  `error` 对象的 `stack`/`message`、Promise 状态对象、迭代器 `done_result`/`value_result`
  等每次调用构造的固定几个属性）仍直接调用公开入口，规模不随脚本数据增长，失败仍按历史行为
  abort——`Gc::new` 本身也仍在 C1/S1.4；`PropertyKey` 的字符串克隆（`Wtf8::new` 的 `Rc`
  分配）属于字符串载荷，见 C5；`props` 表本身不计入 heap 记账（`memory.rs` 单独加回报告），
  本类未改记账；`Object.defineProperty` 等路径上的描述符对象构造、`Object.keys` 的
  `Vec<Wtf8>` 等临时数组属于 C9/C10；`print`/错误消息格式化仍在 C12。

### C6 词法/解析（2026-12-25，完成）

本次修的是源码长度驱动的 lexer/parser 分配；没有改语法、错误文案、`DEFAULT_MAX_DEPTH`
或公开入口的签名与返回类型。

- 新增内部 `ParseFail`（`Syntax(SyntaxError)` / `OutOfMemory`，其中 `SyntaxError` 装箱以
  保持 `PResult<T>` 与旧 `Result<T>` 同尺寸）与 `PResult<T>`；`error.rs` 提供
  `try_push` / `try_vec1` / `try_string` / `try_push_str` / `try_push_char` /
  `try_extend_units` / `try_format` / `try_copy_slice` / `TryClone` 等 helper。公开的
  `parse_script` 等包装函数与 `Lexer::{next_token, tokenize, re_scan_*}` 通过
  `abort_on_alloc_failure` 保留历史 abort 行为；`Parser::{new,new_suspensible,parse_program}`
  保持 `crate::error::Result<_>`（即 `Result<_, SyntaxError>`）。
- AST 的子节点从 `Box<T>` 改为 `Node<T>`（单元素 `Box<[T;1]>`，布局与 `Box` 相同）：
  `Node::try_new` 先 `try_reserve_exact(1)`，`node(value)` 在解析路径传播失败，
  `From<T>` 仅供测试/工具走历史 abort。`Pattern::try_bound_names` 与
  `MemberPattern::try_bound_names` 提供可失败版本，`bound_names` 保留 total 签名。
- `Lexer` 的标识符、数字/模板/字符串 cooked 与 raw、regex 字面量、模板续扫描以及
  `Wtf8::try_from_units` 都改为可失败；`Parser` 的 token 克隆、错误消息、标签/私有名/作用域
  表、回溯 `Snapshot` 深拷贝（`TryClone`）与各语句/表达式 `Vec` 都走 `try_push`。
  `quickjs-compile` 只做了 `Node<T>` 的类型适配（`deferred_funcs`、`for_*` 参数、
  `destructure_*`、声明类型两处 `Node::from`），编译缓冲的可失败化仍属 C7。
- 引擎接入：`crates/quickjs-pure/src/lib.rs`（`disassemble_source`、`eval_detailed`、
  `eval_in`）、`interp.rs`（`eval_builtin_source`、`eval_script_with_this`、
  `compile_global_script`）、`module.rs` 的模块编译、`builtins/function.rs` 与
  `builtins/generator.rs` 的动态构造器都改调 `*_fallible`；`ParseFail::OutOfMemory` 映射为
  `InternalError: out of memory`（`Signal::Throw(out_of_memory())` 或 `Error::OutOfMemory` /
  `EvalError::OutOfMemory`）。`builtins/global.rs` 的 `eval_source_text` 源码复制与
  placeholder 构建改为可失败，`regex_literal_spans` 改走 fallible 版本。
- 注入回归：`alloc_failure` 新增 `parse_source_failure_is_catchable`（子进程用例
  `parse-eval`：`eval("a;".repeat(400000))`，窗口在源码构造之后打开，失败落在 parser 的
  语句 `Vec` 扩容，脚本 catch 到 `InternalError|out of memory|true` 并继续输出 `ok`）；
  `alloc_failure` 共 22 个测试全部通过。
- 栈深度：`ParseFail` 装箱后，debug 深度（4 MiB 线程栈）从改动前的 112 回到 150、release
  （8 MiB）从基线 1548 回到 1672；`DEFAULT_MAX_DEPTH`（debug 120 / release 600）不变，
  `nesting_beyond_the_limit_is_a_syntax_error_not_a_crash` 与
  `deeply_nested_input` 通过。改动中途一度因 `SyntaxError` 直接内联进 `PResult` 使
  `parse_*` 栈帧变大使 debug 深度掉到 98（测试栈溢出），装箱是为此修复。
- **保留边界（不把 C6 算作覆盖这些）**：公开 `Lexer`/`Parser`/`parse_*` 与
  `Parser::new` 等仍是 total 兼容入口（直接调用时分配失败仍 abort）；`TokenKind::describe`
  与 `computed_field_binding` 等错误/调试文案的 `format!` 仍属 C12；`quickjs-aot` 的打包
  入口直接调用公开 `parse_script`/`parse_module`（构建期工具，不在 JS 引擎路径）；编译阶段
  （`quickjs-compile`）的缓冲属 C7；AST 节点与 token 的最终 `Gc`/对象图仍属 C1/S1.4。

### C7 编译（2026-12-25，完成）

本次修的是源码长度驱动的编译器分配；没有改语法、字节码、错误文案或公开入口的签名与
返回类型。

- `quickjs-compile` 新增内部 `alloc.rs`：`try_push` / `try_extend` / `try_vec_with_capacity`
  / `try_vec_filled` / `try_vec_from`（`tvec!` 宏）/ `try_clone_slice` / `try_copy_slice` /
  `try_insert` / `try_extend_slice` / `try_map_insert` / `try_set_insert` / `try_map_with_capacity`
  / `try_string` / `try_clone` / `try_push_str` / `try_format`（`tfmt!`）/ `try_wtf8` /
  `try_atom_from_text` / `try_atom_from_wtf8` / `try_collect_result`，全部把分配拒绝报告为
  `js_parse::ParseFail::OutOfMemory`。`tvec!` 替代 `vec![…]`，`try_collect_result` 替代
  `.collect::<PResult<Vec<_>>>()`（后者会按 `size_hint` 下界用 raw `Vec::with_capacity`
  预分配）。
- `Compiler` 的所有源码放大表全部可失败：`FnState` 的 `insns`/`atoms`/`cpool`/`vars`/
  `closure_vars`/`blocks`/`labels`/`jump_targets`/`eval_sites`/`param_prologue`/`hoisted` 等
  的增长、`Insn` 的 operands、`ClassPlan` 的私有名绑定表、模块 meta 的
  requests/imports/exports、`EvalVisible` / `EvalSite` 构造、常量池与 atom 驻留、
  公开 `Function` 的 `TryClone` 深拷贝（`positions` 也改为 `try_clone`）、`block_chain`
  的块链、块/作用域分配表、DCE/常量折叠/标签重映射的各临时 `Vec`。名字与标签文本的
  `format!` 改走 `try_format`（`using_method_name`、`with_local_name`、
  `computed_field_binding`、`#private`、`<set>` 名等）。
- 公开入口保持 total 兼容签名：`compile_script`、`compile_script_with_source`、
  `compile_module`、`compile_module_with_source`、`compile_script_suspensible`、
  `compile_eval_with_private`、`compile_eval_with_private_source` 与
  `Compiler::compile` 通过 `abort_on_alloc_failure` 把 `OutOfMemory` 还原为历史
  `handle_alloc_error`，`Syntax` 仍是 `SyntaxError`。对应的 `#[doc(hidden)]`
  `*_fallible` 入口（`compile_script_fallible`、`compile_script_with_source_fallible`、
  `compile_module_fallible`、`compile_module_with_source_fallible`、
  `compile_script_suspensible_fallible`、`compile_eval_with_private_fallible`、
  `compile_eval_with_private_source_fallible`、`Compiler::compile_fallible`）返回
  `PResult<CompiledFunction>`。
- 引擎接入：`quickjs-pure` 的 `disassemble_source`、`Context::eval_detailed`/`eval_in`、
  `interp.rs` 的 `eval_builtin_source`/`eval_script_with_this`/`compile_global_script`、
  `module.rs` 的模块编译、`builtins/function.rs` 与 `builtins/generator.rs` 的动态构造器
  全部改调 `*_fallible`，`OutOfMemory` 映射为 `InternalError: out of memory`
  （`Signal::Throw(out_of_memory())` 或 `Error::OutOfMemory` / `EvalError::OutOfMemory`）。
- 注入回归：`alloc_failure` 新增 `compile_source_failure_is_catchable`（子进程用例
  `compile-eval`：源码 `"x?.a?.b;".repeat(20000)` 在窗口打开前已解析；解析表峰值 < 3 MiB，
  编译期常量/操作数向量越过 4 MiB 阈值，失败落在编译器的 `try_push`/
  `try_collect_result`，脚本 catch 到 `InternalError|out of memory|true` 并继续输出
  `ok`）；`alloc_failure` 共 23 个测试全部通过。`quickjs-compile` 与 `quickjs-pure`
  其余测试通过。
- **保留边界（不把 C7 算作覆盖这些）**：每个编译后函数一个的 `Box<Function>` /
  `Box<ModuleMeta>` 单元（`Constant::Function`、`Function::module`）仍是 raw `Box::new`，
  属固定大小 C12；`number_to_string` 的数值属性键格式化（`format!`）沿用 public
  `number_to_string`，属 C12 文案路径；公开 total `compile_*` 与 `Compiler::compile`
  直接调用时仍 abort；`quickjs-aot` 的打包入口直接调用公开 `compile_*`（构建期工具，不在
  JS 引擎路径）；编译结果的最终 `Gc` 对象图仍属 C1/S1.4。

### C8 RegExp 模式编译与 captures（2026-12-25，完成）

本次修的是 pattern 长度与输入长度驱动的 RegExp 分配；没有改正则语法、错误文案、匹配语义
或公开入口的签名与返回类型。

- `quickjs-regexp` 新增内部 `alloc.rs`（`try_push` / `try_vec_with_capacity` / `try_box` /
  `try_string` / `try_push_str` / `try_push_char` / `try_format` / `try_chars` /
  `try_chars_to_string` / `try_clone_slice` / `try_extend_slice` / `try_collect`）与
  `#[doc(hidden)]` 的 `RegexFail { Syntax(PatternError), OutOfMemory }` / `RResult<T>`。
- parser：`source.chars().collect()` 改成 `try_chars`；`Box<Node>` 改成 `try_box`；分支/
  序列/区间/类原子/`\q{…}` 成员/组名/属性表等所有 pattern 长度表走 fallible；`ClassSet`
  的深拷贝独立成 `clone_set`（`#[derive(Clone)]` 会 raw 分配）；错误消息的 `to_string` /
  `format!` 改成 `try_string` / `try_format`；`class_for` 的 `to_vec` 改成
  `try_clone_slice`。
- matcher：capture 寄存器与它的每次复制（组进入、重复迭代重置、lookaround）经
  `try_reserve_exact` / `clone_caps`，分配失败记在 matcher 的 `failed` 标志上，`exec`
  收尾时报告 `RegexFail::OutOfMemory`（continuation 是 `-> bool`，不能直接返回错误，所以
  以"无匹配"回卷再检查标志）；`v` 模式的 length 列表改走 `new_lengths`/`push_length`；
  `property_holds` 的 4 元素候选表从 `Vec` 改成栈数组。
- 公开入口：`parse`、`Regex::compile`、`Regex::exec_at` 签名不变，分配失败经
  `abort_on_alloc_failure` 还原为历史 `handle_alloc_error`；`#[doc(hidden)]` 的
  `parse_fallible`、`compile_fallible`、`exec_fallible_at` 返回 `RResult`（自由函数，
  不用 inherent 方法，避免 surface 把它算成 promised）。
- 引擎接入（`quickjs-pure/src/builtins/regexp.rs`）：`RegExp` 构造器与
  `RegExp.prototype.compile` 改调 `compile_fallible`，`compile_text` 的字符串缓冲可失败
  （新增 `value.rs` 的 `try_string_with_capacity` / `try_string_push` / `try_owned_string`）；
  `exec_on` 的 `MatchInput`（units/unit_start）、capture 结果数组、`indices` pairs 与
  `points_to_wtf8` 改走 `Interp::try_vec_with_capacity` / `try_push` / `reserve`；
  `exec_at` 改调 `exec_fallible_at`；`RegExp.prototype.[Symbol.replace]` 的 captures 表
  走 `try_vec_with_capacity`/`try_push`；`toString` 与 `escaped_source`
  （`try_escaped_source`，`print` 与错误文本仍用 total 包装）的输出缓冲可失败；
  `RegExp.escape` 的输出缓冲走 fallible。`RegexFail::OutOfMemory` 映射为
  `InternalError: out of memory`。
- 注入回归：`alloc_failure` 新增 `regexp_compile_failure_is_catchable`（子进程用例
  `regexp-compile`：pattern `"(a)".repeat(100000)` 在窗口打开前构造，`new RegExp(pat)`
  的语法树向量越过 4 MiB 阈值，脚本 catch 到 `InternalError|out of memory|true` 并继续
  输出 `ok`）；`alloc_failure` 共 24 个测试全部通过；`quickjs-regexp` 测试通过。
- **保留边界（不把 C8 算作覆盖这些）**：公开 `parse`/`Regex::compile`/`Regex::exec_at`
  直接调用时仍 abort；`Wtf8::to_units` / `code_point_values` / `to_source_text`（在
  `quickjs-parse` 的 `Wtf8` 上）与 `value.rs` 的 `Wtf8::to_units` 缓存仍是 total 兼容
  入口，`MatchInput` 只把它们的结果拷入自己的 fallible 向量；`PatternError` 的 `Debug`
  与 `print`/错误文本格式化（C12）；`RegExp` 对象、`Rc<Regex>`、`Match` 内
  `captures: Vec<Option<..>>` 的最终 `Gc`/`Box` 属 C1/S1.4；`RegExp.prototype.[Symbol.match]`
  /`split`/`matchAll` 的其余临时 `Vec<Value>` 与字符串缓冲属 C5/C9。

### C9 Array/Iterator/TypedArray 批量临时数组（2026-12-25，完成）

本次修的是 `Array`/`Iterator`/`TypedArray` 方法在方法体内按脚本规模建立的临时 `Vec`；
没有改这些方法的算法、观察顺序、错误类型或公开 API。结果对象本身的 `Gc::new` 仍在
C1/S1.4，本类只覆盖临时数组。

- `interp.rs` 在既有 `try_vec_with_capacity` / `try_push` 旁新增 crate-private 的
  `try_vec_filled`（`vec![x; n]`）、`try_clone_slice`（`slice.to_vec()`）、
  `try_array_elements`（`JsObject::array_elements()` 的可失败转发）；`object.rs` 新增
  `try_array_elements` 与 `try_indexed_data_snapshot`（`vec![Hole; count]` 的占位表），
  公开的 `array_elements` 与 `indexed_data_snapshot` 签名不变，仍委托它们并在失败时保留
  原有 total/abort 行为。
- `builtins/array.rs`：`Array.from` 的字符串分支、数组类分支与 `Array.of` 的参数表；
  `sort` 的 `padded`→`current` 过滤、默认比较的 `keys` 表与展平、`merge_sort` 的 `merged`
  缓冲；`with`、`toSorted`、`toReversed`/`dense_elements`、`splice` 的 items、
  `iterate` 的结果表；`join` 与 `toLocaleString` 的 `parts` 已在 C5 改为 `try_*`，本类不再
  改动。
- `builtins/iterator.rs`：`Iterator.prototype.toArray`/`join`/`concat` 的结果与参数表；
  `zip`/`zipKeyed` 的 `records`/`pads`/`keys`/`pad_keys`、`zip_states` 与
  `write_zip_states`、`pack_records`/`unpack_records` 的列表快照、`chunks`/`windows` 的
  窗口缓冲与 `Buffer` 存储、`concat` 的 `items` 快照；`close_underlying` 的
  `zip_states` 不再用 `unwrap_or_else(|_| vec![...])` 吞掉失败。
- `builtins/typedarray.rs`：构造器的数组快照与 array-like 的 `items`、字符串分支、
  `Elements::to_vec`（改为返回 `JsResult<Vec<Value>>`）、`filter` 的结果表、`reduce`/
  `find` 的索引表、`copyWithin` 的 `source` 快照、`with` 的 `items`、`toReversed`/
  `toSorted` 的复制、search 方法的 `order` 索引表、`ArrayBuffer.prototype.slice`/
  `transferToImmutable` 的字节复制（`try_clone_slice`）。
- 注入回归：`alloc_failure` 新增 `batch_temporary_array_failure_is_catchable`，四个子进程
  用例——`array-sort-keys`（131,072 元素的 `sort` 键/归并缓冲）、`array-with`（`with` 收集
  的元素表）、`iterator-to-array`（`Iterator.prototype.toArray` 的结果增长）、
  `typedarray-filter`（`Float64Array.prototype.filter` 的元素快照）——均在窗口打开前构建
  输入，失败被 catch 为 `InternalError: out of memory` 并继续输出 `ok`。`alloc_failure`
  共 25 个测试；`builtins` 238 passed / 1 ignored，其余 `quickjs-pure` 测试通过。把 `with`
  的 items 临时改回 `Vec::with_capacity`/`push` 时该用例在子进程 SIGABRT，证明注入确实打在
  新增的 fallible 路径上；其余路径是同一组 helper 的代码审计结论，不称为逐点注入。
- **保留边界（不把 C9 算作覆盖这些）**：回调参数表（`vec![…]` 传给 `call_value` 的小固定
  长度数组）、call frame 与 `values`/`frames` 增长、`collect_with_method` 的参数策略仍属
  C10；`quickjs-pure` 的 `builtins/{object,string,map,...}.rs` 里其它临时 `Vec<Value>` 按
  C12；`print`/错误消息格式化仍属 C12；公开的 `array_elements`/`indexed_data_snapshot`
  直接调用时仍 abort；结果对象及其 `Gc::new` 属 C1/S1.4。

### C10 调用帧、operand stack、参数/rest 数组（2026-12-25，完成）

本次修的是每次调用按“参数个数”建立的临时缓冲和共享值栈/帧栈的增长；没有改调用语义、
帧布局、`stack_limit`/`max_frames`、`arguments` 映射规则或公开 API。调用深度仍按原有
`stack_limit` 报 `stack overflow`，本类只把分配失败变成可 catch 的 `InternalError`。

- `interp.rs` 新增 `Frame::try_passed`（`arguments`/`...rest` 的传参拷贝）、
  `Interp::passed_arguments`、`Interp::rest_arguments`、`Interp::try_reserve_values` 与
  只问分配器的 `Interp::try_vec_alloc`；`take_values` 在复用池容量不足时先
  `try_reserve_exact` 再 `resize`；`pop_n` 先预留再把栈尾拷出、最后 `truncate`（不再走
  `split_off` 的 raw 分配）。调用帧/参数表不走 `reserve`（不计 heap 记账）：它们的上限是
  `stack_limit`，`--memory-limit` 下 `catch` 里的 `print` 仍需能调用。
- `push_frame`：`FrameArgs::Owned`/`Stack` 的追加参数与 `passed_overflow` 走可失败路径；
  帧的 `cells` 改 `try_vec_alloc`/`try_push`；把参数/局部变量/操作数区一次性 `resize`
  之前先 `try_reserve_values`，`frames` 在 push 前 `try_reserve(1)`。
- 参数表：`array_like_to_args`（`apply`/`Reflect.apply`/spread 的 `CreateListFromArrayLike`）
  与 `list_from_array_like`（`proxy ownKeys` 列表）改 `try_vec_alloc`/`try_push`；
  `Function.prototype.call` 的 rest 改 `try_clone_slice`；`ownKeys` 的键表
  `Vec<PropertyKey>`、闭包环境的 `cells`（global 与 `closure()` 两处）改可失败；
  `AsyncDisposableStack.dispose_async_all` 的 `pairs` 改可失败。
- 生成器/异步帧：`DetachedFrame::attach` 返回 `Result<Frame, TryReserveError>`，恢复时把
  帧重新装回共享栈与 `frames` 前预留；`step_generator` 恢复值/魔数入 `detached.slots`
  前 `try_reserve(2)`。
- 注入回归：`alloc_failure` 新增 `call_frame_argument_failure_is_catchable`，三个子进程
  用例——`apply-args`（`f.apply(null, big)` 的参数表 `CreateListFromArrayLike`）、
  `frame-args-overflow`（允许参数表后再让帧的 `passed_overflow` 失败）、
  `rest-arguments`（再放开帧拷贝，让 `...rest` 的 `try_passed` 拷贝失败）——均 catch 到
  `InternalError: out of memory`。`alloc_failure` 共 26 个测试；把 `src` 的 C10 改动
  stash 掉后该用例在子进程 SIGABRT，证明注入确实命中新增的 fallible 路径。`builtins`
  238 passed / 1 ignored，其余 `quickjs-pure` 测试通过；`quickjs-cli` 的 `limits` 14 个
  测试通过（初版在调用帧上误用 `reserve`，`--memory-limit 1M` 下 `catch` 里的 `print`
  自身报 OOM，改为只问分配器的 `try_vec_alloc`/`try_reserve_exact` 后恢复）。
- **保留边界（不把 C10 算作覆盖这些）**：`interp.rs` 的 `Vec::with_capacity`/`collect`
  仍在若干调用路径之外（`print`/错误消息/描述、`Module` 解析表、`live` 句柄表、`order`
  帧排序表等）按 C12 处理；`new_generator`/`new_async_function` 最后的
  `Gc::new(GeneratorState)` 等对象图仍属 C1/S1.4；`try_stack` 里的每指令 `values.push`
  依赖帧入口已预留的操作数区，只有帧内深度超预期才会增长；`stack_limit`/`max_frames`
  仍决定深度拒绝（`stack overflow`），未并入 heap 记账。

## S1.4 完成记录（C1 spike，2026-12-28）

- 已完成 `Gc::new` 对象图的有限时间 spike，记录在
  [`s1.4-gc-spike.md`](s1.4-gc-spike.md)，可重放模型在
  [`spikes/s1_4_gc_box.rs`](spikes/s1_4_gc_box.rs)；API 提案单独在
  [`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md)。
- 结论：盒分配改可失败技术上可行，失败不变量在模型里成立（失败后 `live`/`allocated`/槽位
  不变、值恰好丢弃一次，`alloc+null` 与 `Box::new` 同为 9.63 ns/次）；“构造前按预算预留”
  不可行；`Box::try_new` 在 rustc 1.100.1 仍 unstable。引擎里有 44 处直接 `Gc::new` 与 645 处
  经构造函数间接调用（共 692 处），落地必须新增公开 `Gc::try_new` 并改这些入口，属公开
  API 变更，本批不批准、不实施。
- C1 的准确保留边界：`--memory-limit` 下对象分配循环仍由 `check_memory` 给可 catch 的
  `InternalError: out of memory`（实测 `let a=[]; for(;;)a.push({x:1})` 在 `--memory-limit 8M`
  下 catch 到并存活），但分配器真正返回 null 时 `Gc::new` 仍 abort；不写成“不会 OOM abort”。
- 本批没有修改 `quickjs-gc`、`docs/api-surface.txt`、`ARRAY_ELEMENT_LIMIT` 或 test262 skip。
