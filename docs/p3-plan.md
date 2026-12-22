# P3：稳定性、panic 边界与 fuzz（S1–S3）

## 定义来源

P1（M17 平帧）在 v0.29.6 完成，P2（`test/staging` parity gap）在 v0.29.14 清零。
下一阶段不再按 test262 失败签名聚类，而是按需求文档里的**稳定性条款**收口：

- NFR-5：「无 panic 逃逸：宿主回调 panic 转为 `InternalError`；`catch_unwind` 边界；
  `--stack-size` 防爆栈」，验收是「fuzz + 深递归测试」。
- NFR-10：「可测试：差分 oracle 框架 + test262 harness + fuzz 目标」，验收包含
  「`cargo test` 一键运行」。
- `docs/m15-plan.md` §风险 的「`extern "C"` 里 panic → 每个入口 `catch_unwind` →
  `JS_EXCEPTION`（NFR-5）」是 P3 开工前就写在纸上的承诺，但代码里没有这个统一边界。

本文件把 P3 固定为三批，之后每轮按这里记账，不再另起批次名。NFR-2 ②（离散度）已于
2026-12-21 放弃，不属于 P3。

## 总览

| 批次 | 主题 | 状态 |
|---|---|---|
| S1 | Rust 宿主回调 panic 边界；解析器确定性 mutation fuzz；深嵌套栈溢出修复 | **完成（v0.29.15）** |
| S2 | C ABI 所有 `extern "C"` 入口的 `catch_unwind` 边界与逐返回类型 fallback | **完成（v0.29.16）** |
| S3 | 执行期 / 资源压力 fuzz、OOM / `--stack-size` 压力、发现项修复 | 未开始 |

每批的共同要求：

- 两个主套件 `test/built-ins`、`test/language` 与 `test/staging` 逐用例不得回退；
  `intl402` 的已知数据缺口不变或缩小。
- `./scripts/check.sh` exit 0。新增的确定性 fuzz 必须在默认 `cargo test` 里跑完，
  不能依赖网络、外部 checkout 或人工启动。
- 只捕获宿主代码的 panic；引擎自身的 panic 在引擎内部仍应暴露为 bug。S1 的宿主回调边界
  只包 `HostFn`；S2 的 C ABI 边界是防止 unwinding 越过 `extern "C"` 的最后一道安全网，
  默认 panic hook 仍打印诊断，调用返回约定的失败值，不伪装成成功。
- `catch_unwind` 不是全部答案：栈溢出与 abort 不能被它捕获，深递归仍必须靠解析器深度
  限制和运行期栈预算在到达那一步之前拒绝。

## S1 — Rust 宿主回调与解析器 fuzz（完成，v0.29.15）

### 宿主回调

- `crates/quickjs-pure/src/interp.rs` 的 `NativeCall::Host` 分派用
  `catch_unwind(AssertUnwindSafe(...))` 包住 `HostFn` 闭包，panic 转成
  `InternalError: host function panicked`。普通调用和新调用（constructor）共用该分派，
  所以两条路径一起覆盖。
- 只包 `HostFn`，不包 `NativeCall::Native`：后者是引擎自己的内建实现，panic 属于引擎
  bug，不能伪装成脚本可 catch 的 `InternalError`。
- panic 被转换后仍恢复 `active_new_target`、弹出 `native_frames`、还原
  `current_native`；catch 之后同一个 context 继续可用。
- 回归测试：`crates/quickjs-pure/tests/host.rs` 的
  `a_host_panic_is_a_catchable_internal_error`。测试里 stderr 的 panic 栈来自 harness
  hook，不是测试失败。

### 解析器 fuzz 与深嵌套

- 新增 `crates/quickjs-parse/tests/panic_fuzz.rs`。固定种子 xorshift64*，以覆盖模板、
  正则、私有名、Unicode、`using`、`import`、`async` 等语法角的 18 个种子为基础做字符级
  变异，对 `parse_script`、`parse_module`、`parse_expression`、
  `parse_suspensible_script`、`parse_suspensible_global_eval` 五个入口各调用 2,000 次
  （共 10,000 次解析）。同时断言生成器既产生过可接受输入也产生过拒绝输入。
- 同一文件的深嵌套测试构造 10,000 层 `(...)`、`[...]`、`{...}`，以及 10,000 个一元运算、
  幂运算和赋值链，要求全部返回解析错误而不能 panic 或栈溢出。
- 修复了本轮 fuzz/深嵌套抓到的真实问题：`parse_array_literal` 经 `parse_assignment`
  递归，而旧代码只在 `parse_expression` 记深度，`[` 嵌套可以绕过限制。释放态下
  100,000 层 `[` 会让 CLI 收到 SIGABRT；修复后 `(`、`[`、`{` 都返回普通语法错误。
- 深度记账从 `parse_expression` 移到 `parse_assignment`，并且一元/二元运算只在**真正
  递归调用**时记一层。这样括号嵌套仍是一层一层计，原有「400 层、limit 500 通过」
  的测试不变；同时覆盖不经括号的递归链。
- 可扩展的语料活动：`scripts/fuzz-compile.py` 从真实 test262 `language`/`built-ins`
  源文件生成字符级变异，逐例跑 `target/release/qjs --dump-bytecode`，把 signal、abort、
  Rust panic、超时都记为 finding；种子与样本可复现。它需要 test262 checkout、跑几千个
  子进程，因此刻意不进 `check.sh`；默认的确定性 smoke 是上面那个 Rust 测试。

### 明确未声称

S1 只解决了 Rust `HostFn` 闭包的 panic，不能据此宣称 NFR-5 已全部达标：

- C ABI 的 `extern "C"` 入口还没有统一 `catch_unwind` 边界（S2）。
- 执行期 fuzz、OOM、深层 JS 递归的对抗性压力还没系统化（S3）；现有 `--stack-size`
  测试覆盖了运行期预算，但 P3 还要在 fuzz 条件下复验。

## S2 — C ABI 的 `catch_unwind` 边界（完成，v0.29.16）

目标：任一 Rust panic 都不能越过 `extern "C"` 栈帧回到 C 调用者。

- 先对 `crates/quickjs-capi` 的全部导出做清单，按返回形状分类（`JSValue`、指针、
  `int`、`void` 等），并确认每个入口都由同一个边界包裹；不靠逐个手写后遗漏。
- 每种返回形状的 fallback 逐类确认：能表达异常的地方用 `JS_EXCEPTION`，指针返回
  NULL，其余按 API 约定返回安全失败值。fallback 不能吞掉正常返回值或改变 ABI。
- 测试要能在 `cargo test` 里确定性地触发各返回形状的 panic（例如只在测试构建下打开的
  注入点），并检查 C ABI 调用返回约定的 fallback、随后仍能调用引擎。不能只做源码 grep。
- 保持 `unsafe` 只出现在白名单模块；如果边界需要 `unsafe`，按 NFR-6 写 `// SAFETY:`。

完成判据：清单内每个导出都有边界与对应 fallback；测试覆盖每类返回形状；`check.sh`
exit 0，两个主套件与 `test/staging` 无回退。

### 实现

- 新增私有模块 `crates/quickjs-capi/src/ffi.rs`。`guard(context, fallback, body)` 用
  `catch_unwind(AssertUnwindSafe(...))` 包住一次导出调用，成功时原样返回，捕获时调用
  `report_panic` 后返回调用方指定的 `fallback`。所有 223 个
  `#[unsafe(no_mangle)]` 导出（17 个 safe、206 个 unsafe）的函数体现在都由这一个函数包裹；
  C 签名、符号名和返回类型未改。
- `report_panic` 只在 `ctx` 非空且当前没有 pending exception 时，通过
  `runtime::throw_error` 写入 `InternalError: native API call panicked`，并保留已有 pending
  exception。构造错误本身也在一个嵌套 `catch_unwind` 里，失败时导出仍然返回 fallback。
  默认 panic hook 没有被替换，因此 panic 的位置和栈仍照常打印，边界不静默吞诊断。
- `JS_FreeContext` 是显式例外：销毁过程可能已经释放或部分释放上下文，所以它向 barrier
  传空 context，不尝试往正在销毁的对象写异常。`JS_ExecutePendingJob` 入口没有 `JsContext`
  参数（只有 `pctx: *mut *mut JsContext`），同样传空；其余有 context 参数的导出都把该参数
  交给 `report_panic`。
- 没有 context 的 51 个导出只能返回约定 fallback，无法设置 pending exception；这些函数
  仍会经过 barrier 并保留 hook 诊断。
- `unsafe` 只出现在既有白名单文件与 `ffi.rs`；`ffi.rs` 中每处裸指针解引用都带 `// SAFETY:`
  说明。测试通过 `#[cfg(test)]` 的 thread-local 开关在下一次导出调用时确定性注入 panic，
  开关消费一次即清除，不进入非测试构建。

按返回形状的 fallback 清单（机械分类在 `ffi.rs` 的测试里按 223 个导出核对）：

| 返回形状 | 数量 | fallback |
|---|---:|---|
| `JsValue` | 65 | `JS_EXCEPTION` |
| `c_int` / `core::ffi::c_int` | 68 | `-1`；四个特殊值见下表 |
| `Bool` / `crate::cdefs::Bool` | 13 | `0`（false）；`JS_HasException` 返回 `1` |
| 任意指针（`*mut` / `*const`） | 25 | NULL |
| `()` | 40 | 无返回 |
| `Atom` / `ClassId` / `usize` | 11 | `0` |
| `i64` | 1 | `JS_AtomicsPollWaiters` 恒返回 `0` |

六个与通用 `-1` / false 不同的具体约定：

| 导出 | fallback | 理由 |
|---|---|---|
| `JS_GetStripInfo` | `0` | 实现本来就用 `0` 表达缺失/不可读，不是 `-1` |
| `JS_IsRegisteredClass` | `0` | runtime 无效或类未注册时现有实现返回 `0` |
| `JS_IsException` | `1` | fail-closed：panic 时让调用方把结果当成异常，不要继续使用它 |
| `JS_HasException` | `1` | fail-closed；guard 同时写入 pending `InternalError` |
| `JS_PromiseState` | `2` | 返回约定是 PENDING=0、FULFILLED=1、REJECTED=2，非 promise 也返回 `2` |
| `JS_AtomicsPollWaiters` | `0` | 实现恒返回 `0`，没有失败哨兵 |

### 测试

`crates/quickjs-capi/src/ffi.rs` 的 `#[cfg(test)] mod tests` 用 thread-local 开关逐个触发
panic，并核对结果与正常路径可区分；覆盖 `JsValue`、`c_int`（`-1` 及四个特殊值）、
`Bool`（false 与 true）、指针、`Atom`、`ClassId`、`usize`、`i64`、`void` 和全部六个特殊
fallback。每次注入后检查 pending exception 是 `InternalError`、清掉异常后同一 context
仍能 `JS_Eval`；另有一个测试先制造脚本异常再注入 panic，确认原 pending exception
没有被覆盖。`js_malloc` / `JS_ToCStringNZ` / atom / class id / strip info 的测试先检查
正常结果，确保 fallback 不是靠运气与正常值相同。

同一模块的 `every_export_is_behind_the_guard` 扫描 `src/*.rs`，核对导出总数仍为 223，且
每个 `#[unsafe(no_mangle)]` 后的函数体都以 `crate::ffi::guard(` 开头。这是防漏的静态
回归；上面按形状注入的运行时测试才是行为验收，不能只靠源码 grep。

### 明确未声称

- 边界只捕获 unwind；abort、SIGSEGV 和栈溢出仍不能被它捕获，这些由 S3 的预算/压力测试
  继续处理。
- 若 panic 发生在导出函数已经部分修改对象之后，barrier 仍会返回 fallback 并保留诊断，
  但不承诺被修改对象处于事务性一致状态；它承诺的是不发生跨 C ABI 的 unwinding，以及
  有 context 时把失败记入 pending exception。
- NFR-5 尚未全达标：执行期 fuzz、OOM 与 `--stack-size` 的对抗性压力属于 S3。

## S3 — 执行期与资源压力 fuzz（未开始）

目标：把「解析器不 panic」推进到「运行脚本不 panic、不逃出栈/内存预算」。

- 在 `quickjs-pure` 增加确定性的执行期 smoke fuzz：输入来自受控的源片段或种子变异，
  用 `Interp::interrupt` 给每次执行设步数/时间预算，用 `set_memory_limit` 和
  `set_stack_size` 设资源上限；区分「脚本抛异常」「预算中断」和「宿主 panic/abort」。
- 复跑 test262 语料驱动的 compile fuzz 之上，增加执行 fuzz 的可选脚本；任何 finding
  保存可重放样本、种子和触发命令。默认 `cargo test` 只保留秒级 smoke。
- 压力项：极深 JS 递归、递归生成器/async、超大数组与对象、字符串重复、TypedArray/
  ArrayBuffer 边界、OOM 路径；验证 `--stack-size` 与内存上限在嵌入和 CLI 两条路都生效。
- 每个真实 finding 按根因修复并留回归测试；不用提高上限或把测试加 `#[ignore]` 代替修复。

完成判据：默认 `cargo test` 的运行期 smoke 与 `--stack-size` 压力通过；可选语料 fuzz 有
可重放样本；`check.sh` exit 0；两个主套件与 `test/staging` 逐用例无回退；NFR-5 的
Rust/C 两个 panic 边界和 NFR-10 的 fuzz 目标都有仓库内实现与证据。
