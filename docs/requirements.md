# quickjs-rs 需求分析（纯 Rust 重写 QuickJS）

> 状态：**1.0 的范围与 API 已冻结（2026-12-23），1.0.0 已于 2026-12-23 发布，条件 5 已关闭**；当前最后发布为 **v1.1.1**（2026-12-30 patch：test262 pin 从 `380d42b7` 换到 `3bdf15a6`，整套基线重录——`test/built-ins` **18497/18506**（9 FAIL）、`test/language` **23893/23895**（2 FAIL），11 条可运行失败全在新文件里、参考实现同败、逐用例 0 回退（`docs/test262-status.md` §4.73）；并修掉新 pin 暴露的 29 条失败：15 条 `intl402`（`intl402` **3416/3425**、`intl402/Temporal` **2071/2071**，§4.74）与 14 条 `built-ins/Temporal`（**4617/4628**，余 11 条参考同败的 `[Bad/IANA/00]`，§4.75）。没有公开 API 增量：promised 仍 **4197**、C ABI 仍 223 个导出、internal 1230 → **1243**，所以取 patch；跳过判据一条没动。上一个发布 v1.1.0（2026-12-29 P5 收尾 minor：按提案新增 `Gc::try_new` / `GcAllocError`，大索引数组改走溢出表并纳入 heap 记账，新增 clippy feature 矩阵与 `Interp::execute` 体积门禁，修 S4 test262 试跑的 7 条真失败；发布时 pin 仍是 `380d42b7`）。)
> M0–M6 的原始 v1.0 范围（能执行 JS 与 ES 模块）早已完成，后续范围与里程碑以本文各节及
> `docs/compatibility.md` 为准。NFR-2 ③ 已于 2026-12-23 正式豁免为 1.0 门禁，仅作诊断（见 §4）。
> 上游基线：`https://github.com/bellard/quickjs` `master`，`VERSION = 2026-06-04`

---

## 1. 背景与事实基线

目标：用**纯 Rust**（不链接任何 C 代码、不依赖 C 编译器）实现一个功能等价于 QuickJS 的 JavaScript 引擎，
最终能替换现有 quickjs 使用场景（嵌入式脚本、CLI 解释器、AOT 编译、以及其他语言绑定）。

上游规模（实测 `wc -l`，2026-06-04 版本）：

| 组件 | 文件 | 行数 | 职责 |
|---|---|---|---|
| 引擎核心 | `quickjs.c` | 65,793 | 词法、语法、字节码编译器、VM、对象模型、内建库、GC、模块、Promise |
| 标准库 | `quickjs-libc.c` | 4,506 | `std`/`os` 模块、事件循环、Worker、模块加载器 |
| 正则 | `libregexp.c` + `.h` | 3,448 | 自有 bytecode 正则引擎（回溯式） |
| 数字↔字符串 | `dtoa.c` | 1,620 | 最短往返 float 打印/解析 |
| Unicode | `libunicode.c` + `libunicode-table.h` | 2,131 + 5,212 | 大小写、规范化、脚本/属性表 |
| Intl（实验） | `intl/*.c` | 12 文件 | ECMA-402 + CLDR `locale-data.c` |
| Temporal（实验） | `temporal/*.c` | 15 文件 | ES2024 Temporal + `tzdata_generated.c` |
| CLI / REPL | `qjs.c` + `repl.js` | 587 + 39KB JS | 交互式解释器 |
| AOT | `qjsc.c` | 920 | 源码 → 独立可执行文件 |
| 字节码/原子定义 | `quickjs-opcode.h` / `quickjs-atom.h` | 252 opcode / 251 atom | |
| 公共 C API | `quickjs.h` | 1,289 / **211 个导出符号**（233 是头文件的声明行数，见 [`m15-plan.md`](m15-plan.md) §1） | |
| 内建函数 | `quickjs.c` | 176 个 `JS_CFUNC_DEF` + 44 个 getter/setter | |

语言能力（`doc/quickjs.texi` + `Changelog`）：
- 近乎完整 **ES2025**（含 Annex B、Unicode），未实现：尾调用、`Atomics.waitAsync`。
  **1.0 明确不承诺 `decorators` 与 `tail-call-optimization`**（见
  [`compatibility.md`](compatibility.md) 的“What is not promised”）。
- 全量 ES6 模块（含 TLA、动态 `import()`、JSON 模块 + import attributes、循环导入）。
- 自有字节码格式 + `JS_WriteObject/JS_ReadObject` 序列化（qjsc 的 AOT 基础）。
- GC = **引用计数 + 循环回收**（确定性释放、内存占用低）。
- Temporal / Intl **已编译进参考实现**（`Makefile:47` 是 `CONFIG_TEMPORAL_INTL=y`，`intl/` 目录 51515 行 C），
  但**运行期**被 `--experimental` 挡住：`qjs -e 'typeof Intl'` → `undefined`，
  `qjs --experimental -e 'typeof Intl'` → `object`（两条都已实测）。**所以参考实现是有 Intl 的**，
  过去的「C 版默认也没有」是一条错论据，见 [`m14-plan.md`](m14-plan.md) §1。

本机可构建出 C 版参考实现（`make qjs qjsc`，clang -O2，~50s 成功），
可作为 **差分测试的 oracle**：`tests/microbench.js` 总耗时约 4254（相对单位）。

---

## 2. "替换 quickjs" 的三种语义（决定整体架构）

需要先明确要替换哪一层，直接决定公共 API 形态：

| 方案 | 含义 | 一致性要求 | 代价 |
|---|---|---|---|
| A. 替换**引擎**（推荐） | 提供惯用 Rust API（`Runtime`/`Context`/`Value`/`Object`），同时提供可选的 `extern "C"` 兼容层 | 语义一致 + 可选符号兼容 | 中 |
| B. 1:1 复刻 **C API** | `quickjs.h` 的 211 个导出符号逐个 `extern "C"` 导出（验收只要 30 个），产出 `libquickjs.so/.a` | ABI 级 | 高（值表示/GC 语义被 C 布局绑死） |
| C. 兼容 **rquickjs** API | 让现有 `rquickjs` 用户零改动迁移 | Rust 层 API 级 | 中（受制于他人设计，且需跟随其版本） |

**已确认（v0.1 评审）：采用方案 A**，B 设计成可插拔的独立 crate（`quickjs-capi`，feature `c-api`），
C（rquickjs 兼容）暂不纳入范围，只在公共 API 设计上避免明显冲突。

---

## 3. 功能需求（FR）

按依赖顺序编号，每条都给出验收方式。验收口径统一为：**与 C 版 `qjs` 的差分测试通过** + 上游 `tests/*.js` 通过 + test262 对应用例通过。

### FR-1 词法与语法分析
- 完整 ES2025 词法：标识符（含 Unicode ID_Start/ID_Continue、`\u{}` 转义）、数字字面量（十进制/十六进制/八进制/二进制/数字分隔符）、BigInt 后缀、
  字符串/模板字面量、正则字面量、注释、ASIC/全角空白、hashbang。
- 完整语法：表达式（含 `**`、`??`、`?.`、解构、箭头、async 箭头、`yield`）、语句、类（字段/私有/静态块/装饰器不支持）、
  模块语法（`import`/`export`/`import.meta`/`import attributes`/`export * as`）、`using`/`await using`（显式资源管理）。
- 严格模式/非严格模式、保留字、早期错误（early errors）与准确报错位置（行 + 列）。
- 验收：语法错误用例的错误类型与消息类别一致；位置（line/col）与 C 版一致。

### FR-2 编译（AST → 字节码）
- 作用域解析：`var`/`let`/`const`/函数提升、TDZ（`check_uninitialized`）、闭包捕获（`closure_var`）、`with`/`eval` 打破静态作用域。
- 控制流：标签、`break`/`continue`、`try/catch/finally`（含 `catch_offset`、异常表）、generator/async 的挂起点。
- 优化 pass（对标上游）：常量折叠、peephole、死代码、`typeof` 特化、简单表达式合并。
- 输出：稳定的自有字节码（magic + version + 函数原型 + 常量池 + atom 表 + 调试信息 line/col + strip 选项）。
- 验收：字节码 dump 可读；`--strip-source` 后仍可执行；序列化往返稳定（同一输入两次编译产物字节一致）。

### FR-3 虚拟机（执行语义）
- 寄存器/栈式指令派发（沿用上游 252 opcode 的分类，命名可调整）；直接线程化不安全，改用 `match` + 分层 hot-path。
- 调用：普通/构造/`new.target`/`super`/`eval`（直接+间接）/`Function` 构造器；`arguments`（mapped + unmapped）。
- 异常：`throw`/`catch`/`finally`/`Error.cause`/`error.stack`（accessor）/`AggregateError`/`Error.isError`。
- Promise：微任务队列、`then/catch/finally`、`all/allSettled/any/race/try/withResolvers`、未处理 rejection 跟踪（默认致命，同上游）。
- 生成器/异步：状态机挂起/恢复、`AsyncGenerator`、`for await`、async 上下文传播。
- 对象模型：隐藏类无关的属性有序表（插入序 + 数组索引快路径）、原型链、`Proxy`（全 trap + revocable）、
  `Reflect`、私有字段/方法（`#x`）、`Symbol.toPrimitive` 等 Well-known symbols、`Object.freeze/seal`。
- 迭代协议：`Symbol.iterator`/`asyncIterator`、迭代器 helper（`Iterator.prototype.map/take/drop/...`）、
  `Iterator.concat`、`Iterator.from`。
- 内建对象全量：`Object Function Array String Number Boolean Math JSON Date RegExp Error` 家族、
  `Map/Set/WeakMap/WeakSet`（含 upsert：`getOrInsert` 等）、`Symbol`、`BigInt`、
  `ArrayBuffer/SharedArrayBuffer/DataView/TypedArray`（含 `Float16Array`、resizable buffer、`transfer`、base64/hex 编解码）、
  `Atomics`（含 `pause`）、`WeakRef`/`FinalizationRegistry`、`Intl`（FR-9，已确认纳入范围）。
- 验收：test262 选中 ES2025 features 的通过率 ≥ 95%（上游 ~100%），`tests/test_builtin.js` 等全通过。

### FR-4 模块系统
- ES 模块加载器：路径规范化、`import.meta`、命名空间对象、循环依赖（`tests/test_cyclic_import.js`）、TLA。
- 动态 `import()`、JSON 模块、import attributes。
- 宿主可插拔 `ModuleLoader` trait（对标 `JS_SetModuleLoaderFunc2`、`JS_ResolveModule`）。
- C 模块等价物：`quickjs::c_module!` 宏注册原生模块（对标 `JS_NewCModule`/`JS_AddModuleExport`）。
- 验收：模块相关测试与上游行为一致；错误（不可解析/循环未完成）信息一致。

### FR-5 正则引擎（`js-regexp`）
- 自有回溯 VM（对标 libregexp 3.4k 行）：字符类、Unicode 属性转义（`\p{Script=...}`）、`u`/`v` 标志、
  命名与重复命名捕获组、modifiers（`(?i:...)`）、lookbehind、`RegExp.escape`、`lastIndex`/sticky。
- 依赖 Unicode 表（FR-8）。
- 验收：test262 `RegExp` 目录通过率 + 与 C 版 `exec` 结果（捕获组/`indices`）逐字段 diff。

### FR-6 数字与字符串转换（`js-dtoa`）
- 最短往返 float64 打印（Grisu/Ryu 级别）、`Number.prototype.toString(radix)` 全 radix 域、`parseFloat`/`parseInt`、
  `Number()` 字符串文法（含 `+0`/`-0`、`NaN`、`Infinity`、下划线、前后空白）。
- 验收：与 C 版对大随机样本（含次正规数、极大指数）输出逐位一致。

### FR-7 字节码序列化与 AOT
- `write_object`/`read_object`（等价 `JS_WriteObject2`）：GC 无关的自描述格式、BJSON（`std` 中 `bjson`）。
- `qjsc` 等价工具：把 JS 编译成**不依赖外部文件**的可执行文件。纯 Rust 方案：生成一个临时 Rust crate
  （`include_bytes!` 内嵌字节码 + 极简 runner，链接 `quickjs` rlib）→ 调用系统 `cargo`/`rustc` 产出二进制。
  可选进阶：自建 ELF/Mach-O 包装器（零依赖，但平台相关，列为 stretch）。
- 验收：`qjsc` 产物在目标平台可运行且与 `qjs script.js` 输出一致。

### FR-8 Unicode 与日期
- Unicode 表由脚本生成（对标 `unicode_gen.c`）：大小写映射、`NFKC`/`NFC` 规范化、`ID_Start/ID_Continue`、
  `Script`/`General_Category`/`Emoji` 属性、`String.prototype.{isWellFormed,toWellFormed,normalize}`。
- 归一化表由 `scripts/gen-normalize-tables.py` 从 `UnicodeData.txt` 与 `DerivedNormalizationProps.txt`
  生成（单步映射，闭包由算法展开；Hangul 用算术式）；四种形式的验收是 Unicode 官方的
  `NormalizationTest.txt`，由 `scripts/normalize-conformance.py` 跑全部 20034 行（每行 20 条断言，
  共 400680 条），同一 harness 也跑 node/ICU 以证明 harness 本身正确。
- `Date`：全 ES2025 语义（含 `toString` 依赖时区）、`Date.parse` 各 ISO 形式。
- 验收：Unicode 用例 + `Date` 边界用例（DST、负年份、极值 ±8.64e15）与 C 版一致。

### FR-9 Temporal 与 Intl（已确认纳入范围，但排在最后：M13/M14）
- Temporal：`Instant/Duration/PlainDate/PlainTime/PlainDateTime/PlainYearMonth/PlainMonthDay/ZonedDateTime/Now`，
  需要内置 tzdata（对标 `tzdata_generated.c`）+ 日历（`iso8601`，可扩展）。
- Intl：`Collator/NumberFormat/DateTimeFormat/PluralRules/ListFormat/RelativeTimeFormat/Segmenter/DisplayNames/DurationFormat`，
  需要 CLDR 子集（对标 `locale-data.c`，体积数十 KB ~ 数 MB，做成独立 crate + 数据 feature）。
- 验收：`tests/test_intl.js` + Temporal 官方测试子集。
- 交付形态：默认关闭（与上游 `--experimental` 对齐），通过 `feature = "temporal"` / `"intl"` 开启；
  数据放独立 crate（`js-tzdata`、`js-intl-data`），不阻塞主线里程碑，也不污染核心引擎包体。

### FR-10 标准库（`std` / `os`）
- 模块：`std`（`exit`、`evalScript`、`loadScript`、`open/read/write`、`puts/printf`、`parseExtJSON`、`bjson`、
  `strerror`、`pipe`、`uuid`、`setTimeout/clearTimeout`、`Worker`、`os`（`open/read/write/close/seek/stat/...`、`exec`、
  `signal`、`setReadHandler`、`getenv`、`platform`、`cwd`、`mkdir`、`realpath`、`sleep`、`now`）。
- 事件循环：`setTimeout`/`setImmediate`/`os.setReadHandler` + Promise 微任务 + `Worker`（线程 + `SharedArrayBuffer`）。
- 验收：`tests/test_std.js`、`test_worker*.js` 通过；`os` 行为与平台一致。

### FR-11 CLI 与 REPL
- `qjs` 等价：全部选项（`-e/-m/--std/-I/-T/-d/-s/--memory-limit/--stack-size/--experimental/-q`…）行为一致。
- 交互式：多行编辑、补全、语法高亮、历史、`std.prettyPrint` 风格对象打印、promise rejection 追踪提示。
- 验收：选项矩阵测试（同脚本同选项输出 diff 一致）。

### FR-12 Rust 公共 API（替换交付面）
- 值层：`Value`（Copy、16 字节）、`Atom`、`Object`、`Function`、`Exception`；`OwnedValue` 用于跨作用域持有。
- 生命周期：`Runtime`（GC/内存上限/中断/作业队列）→ `Context`（全局对象/内建注入/模块表）→ 句柄。
- 宿主接口：`ClassDef`（含 exotic methods、opaque 回调、finalizer）、`CFunction`、`PropertyEnum`、
  `InterruptHandler`、`PromiseRejectionTracker`、`MemoryLimit`、`StackLimit`、`LocaleCallbacks`。
- 便捷层（对齐 rquickjs 用户习惯但不复制其设计）：`Context::eval`、`Function::call`、`Object::set/get`、
  `Context::coerce_*`、`#[derive(Trace)]`-风格宏、`module!` 宏。
- 错误：`Result<T, Exception>`；`Exception` 可 `catch` 成 Rust 错误或重新抛出。
- 验收：公共 API 0 `unsafe`；`#![deny(unsafe_op_in_unsafe_fn)]`；文档示例全部 doctest 通过。

### FR-13 C ABI 兼容层（`quickjs-capi`，feature `c-api`，M15）
- 导出 `quickjs.h` 的 **211 个**符号（`extern "C"`；233 是头文件里的声明行数，实际动态符号表 211，
  含 2 个 `__JS_*`）。`JSValue` 按上游当前平台布局实现——x86-64 上是 **8 字节 NaN boxing**
  （tag 在 bit 47 以上），而头文件里的 `JS_DupValue`/`JS_FreeValue` 是 `static inline`，
  会直接读写载荷指针 `-4` 处的 `ref_count`，所以这层必须**位兼容**而不是边界转换，
  见 [`m15-plan.md`](m15-plan.md) §2。
- 实际动态导出共 **223 个**：上述 211 个参考 `JS_*` 符号，加 11 个 `js_*` 分配器入口和
  1 个 `JS_IsException`（头文件里的 `static inline`，为 Rust 调用方导出；这是唯一一个参考
  实现不需要导出的条目）。逐符号表与计数断言见 `crates/quickjs-capi/tests/symbols.rs`。
- 目的：让现有 C/其他语言绑定（如 `quickjs-ng` 用户、Go/Python 绑定）可直接链接替换。
- 代价：值表示被 ABI 绑死 → 放在独立 crate，内部用 `Value ↔ JSValue` 转换，仅牺牲少量性能。
- 验收：用上游 `examples/*.c`、`tests/bjson.c` 编译链接通过并运行一致。实测这三个文件只用到
  **30 个外部符号**（27 个导出 + `__JS_FreeValue` + `js_mallocz`/`js_free`）；判据是
  `scripts/m15-capi.sh` 对三份 JS 驱动的 stdout/stderr/退出码逐字节对拍。

---

## 4. 非功能需求（NFR）

| 编号 | 要求 | 验收方式 |
|---|---|---|
| NFR-1 | **纯 Rust**：默认构建不调用 C 编译器、不链接 C 代码；`cargo build` 即可 | CI 在无 clang 容器内构建通过 |
| NFR-2 | 性能（对着本机 C 版 `qjs`，14 个用例）：**① 每用例 ≥ 0.10×**；**② 离散度：2026-12-21 放弃，不再作为验收项**（原“最慢一档 ≥ 最快一档的一半”取消；`bench.sh` 仍打印最慢/最快比值，仅作诊断）；**③ 不回退（2026-12-23 起豁免为 1.0 门禁，仅作诊断）**（任何用例不得低于 `docs/m12-plan.md` §4 记录的值）；**④ 阶段目标 0.15× → 0.25× → 0.5×**；启动 < 2 ms。**当前状态（2026-12-23，1.0.0 最终验收）：① 达标（14/14 至少 0.10×，最慢 `property:polymorphic` 0.14×）；④ 的 0.15× 阶段目标在 v0.29.18 记录完成（当时 14/14、`global:write` 0.20×），最终 1.0.0 运行最慢 0.14×、未复现 0.15×；0.25× 仍为 3/14，S2 对余下 11 条完成测量并判定 no-go，S3 未授权；最终 1.0.0 验收 ③ 未通过（2 条低于记录值），但 ③ 自 2026-12-23 起正式豁免为 1.0 门禁、仅作诊断（失败数据保留在下表与 `CHANGELOG.md`；见 `docs/p4-plan.md` §S1、§S2）**。见下方"NFR-2 的已知缺口"（2026-12-16 的两个 spike 见 [`docs/spikes/`](spikes/README.md)） | `scripts/bench.sh --assert`（仍判定 ① 与 ③，② 已放弃；但 ③ 自 2026-12-23 起仅作诊断，1.0 门禁已豁免；脚本在 ③ 失败时仍会 exit 4。墙钟阈值不进 `check.sh`，见下）+ `scripts/verify-claims.py` 校验公开数字 |
| NFR-3 | 内存：空 Runtime < 1 MB；`--memory-limit` 精确生效（超限抛 `InternalError: out of memory`） | 内存测试 + `-d` 统计对比。**两条都已接线**：`--memory-limit` 早已逐字节对拍过；`-d` 从「解析了但无人读」改成参考形状的报告（第 2 批，2026-12-03），`shapes` 一行恒 0 并标 `(not modelled)`，见 [`test262-status.md`](test262-status.md) §4.37 |
| NFR-4 | 确定性释放：`Rc` 语义，作用域结束即释放；循环引用由周期性 collector 回收（对齐上游 RD/GC 行为） | 析构计数器测试（finalizer 触发时机） |
| NFR-5 | 无 panic 逃逸：宿主回调 panic 转为 `InternalError`；`catch_unwind` 边界；`--stack-size` 防爆栈 | fuzz + 深递归测试。**当前进度（v0.29.17，P3 S3 完成）**：Rust `HostFn` 的 panic 已在统一分派点转为可 catch 的 `InternalError`；解析器有确定性 mutation smoke fuzz 与 10,000 层深嵌套/递归链回归测试；C ABI 全部 223 个 `extern "C"` 导出经 `ffi::guard` 的 `catch_unwind` 边界并按返回形状取 fallback，有 context 时记 pending `InternalError`，默认 panic hook 仍输出诊断；执行期有默认 `cargo test` 里的 `runtime_fuzz`（30 个压力片段 + 96 个种子变异 case，内存/栈/interrupt 预算），生成器与 async 的原生栈递归、GC 深链递归释放、ArrayBuffer/TypedArray 记账与长度边界、bjson 反序列化 OOM 均有回归测试；可选语料执行 fuzz 是 [`scripts/fuzz-execute.py`](../scripts/fuzz-execute.py)。见 [`docs/p3-plan.md`](p3-plan.md) |
| NFR-6 | 安全：`unsafe` 只允许在 `gc`/`atomics`/`typed_array`/`c-api`/`value`/`interp` 六个引擎模块，另加**两处宿主例外** `quickjs-host/src/env.rs` 与 `crates/quickjs-host/src/signal.rs`（见下），逐处 `// SAFETY:`。**`interp.rs` 于 2026-12-01 加入**（见 `nfr-6-discussion.md` §7）：它目前清单里仍为零个 `unsafe` 块，纳入是为操作数栈的免检写入留出入口；任何一次使用都必须带 `// SAFETY:` 说明不变量。**2026-11-30 起回到"留着不用"**：2026-12-02 曾因帧的重写（§24/§25）把这条改成"要用"，但那次重写做完只拿到 1%，而操作数栈免检的评估是 0–2%（在唯一失败的 `call:recursion` 上是 0）——依据没了，见 `nfr-6-discussion.md` §26。**目标仍不下调**：0.5× 是需求，只是已知当前架构够不到（见 NFR-2 的已知缺口） | `#![warn(unsafe_op_in_unsafe_fn)]` + `scripts/check-unsafe.sh` 逐文件断言 `unsafe` 只出现在白名单里（进 `scripts/check.sh`） |
| NFR-7 | 依赖最小化，**2026-12-09 由 M14 改判据**。原表述「引擎 crate 零第三方依赖」在 ECMA-402 进入范围后不再成立：`Intl` 要 CLDR 数据、`Temporal` 要 tzdata，参考实现自己也是 vendor（`intl/locale-data.c` 33k 行 / 1.13 MB）。改成三条**可分别验证**的规则：① **核心四 crate**（`gc`/`parse`/`compile`/`regexp`）依赖闭包仍为空；② **引擎侧不得出现 C**——`cc`/`bindgen`/`libc` 在整个**传递闭包**里都禁止（比原规则更强，原规则只看顶层，一个拉 `libc` 的 `-sys` 以前是隐形的）；`*-sys` 按**目标平台**判：出现在**多于一个**目标上就算引擎依赖、失败，只出现在**单个**目标上的那一种是该平台自己的 FFI 声明（需要 C 编译器的 `cc`/`bindgen` 不在此列），**允许但每次运行都打印出来**——2026-12 因 `core-foundation-sys ← iana-time-zone ← temporal_rs`（只在 apple 目标出现，linux/windows 闭包里没有任何 C 味道的依赖）在 macOS 上恒红而收窄，收窄的是 `*-sys` 的判据、不是把检查关掉；③ **可选 feature 默认关**——`quickjs-intl` 无 feature 时闭包为空，`cargo build -p quickjs-pure` 拉进零个第三方 crate。`Intl`/`Temporal` 落在**唯一**允许第三方代码的 `quickjs-intl`（纯 Rust：`icu` ICU4X + `temporal_rs`），且另受 `--experimental` 运行期开关约束。**宿主层**（`quickjs-host`/`quickjs-cli`）不变：Unix 允许 `rustix` + `libc`，Windows 只 `windows-sys`（NFR-8 / [`m16-plan.md`](m16-plan.md)）。dev-deps 不限。详见 [`m14-plan.md`](m14-plan.md) §4 与 §6.5 | `scripts/check-no-engine-deps.sh`（进 `scripts/check.sh`）断言五件事：核心闭包为空、`quickjs-pure` 在**每种 feature 组合** × **每个目标**（native + linux + windows + apple）下无 `cc`/`bindgen`/`libc`、且 `*-sys` 不会跨目标跟随、`quickjs-intl` 无 feature 时闭包为空、`quickjs-intl` 开 `intl`/`temporal` 后仍同规则、宿主层依赖在白名单内。**已做反证**：把 `quickjs-intl` 的 `default` 改成 `["intl"]` 后脚本以 exit 1 失败；把 `-p quickjs-host` 喂给同一条判定，`libc` 立刻失败（`linux-raw-sys`/`windows-sys` 只报 note） |
| NFR-8 | 平台：macOS(arm64/x64)、Linux(x64/arm64)、Windows(msvc) | **CI 矩阵已绿**（`.github/workflows/ci.yml`，2026-12-03）：`engine` 在 ubuntu/macos/windows 三格跑引擎七 crate 的 `cargo test`；`host gate` 在 ubuntu/macos 跑完整 `scripts/check.sh`（oracle 相关步骤响亮跳过）；`host (windows-latest)` 跑 `clippy --workspace --all-targets -D warnings` + `cargo test`（含 `quickjs-host` 的 27 条跨平台测试）。`continue-on-error` 已删除。**本地对应物**是 `scripts/check-windows.sh`（进 `check.sh`，对已安装的 Windows target 跑 clippy + `check -D warnings`；没有 target 时响亮跳过）。**边界**：Windows 上没有 `Worker`（上游靠 MinGW 的 winpthreads 才有，MSVC 编不过），没有 `exec`/`waitpid`/`pipe`/`dup`/`kill`/`lstat`/`symlink`/`readlink`——与参考的 `_WIN32` 分支逐条一致，**验收口径（2026-12-03 定）**：Windows 上是**文件面等价**，不是**与参考逐字相同**——后者要求一个 Windows 上的参考解释器，而参考自己也不是 MSVC（MinGW + winpthreads，`quickjs-libc.c:69` 无条件 `#include <pthread.h>`），跑出来的差异会混进 MinGW 与 ucrt 的 libc 差异，判据本身就不可信。所以 `test_std.js` 里不需要 oracle 的每一条断言都搬成了两边都跑的 Rust 用例（`fs_portable.rs` 15 + `std_file.rs` 8 + `std_portable.rs` 4 = 27 条，CI 的 `host (windows-latest)` 全部执行），期望值用参考的答案。分拣标准与理由在 [`m16-plan.md`](m16-plan.md) §9.1。见 [`m16-plan.md`](m16-plan.md) §5 与 [`test262-status.md`](test262-status.md) §4.38 |
| NFR-9 | 可调试：`--dump`、字节码反汇编、`trace` 分配跟踪、错误栈含行列与函数名 | 手工验收。`--dump` 已接线（第 2 批）；**`-T`/`--trace` 于 v0.17.45 接线**（`Heap::set_trace` 逐次上报 `AllocEvent`，CLI 按参考的 `A <size> -> H<offset>.<size>` / `F H<offset>.<size>` 格式打印，并与脚本输出按程序顺序交错；两种计数各有测试：按地址一一配对、容量增长在释放时收回）；**字节码反汇编于 v0.17.48 接线**（`qjs --dump-bytecode`：编译并打印，不求值；`quickjs::disassemble_source` 是引擎侧的入口，不需要 runtime——dump 是关于编译器的问题，`--memory-limit 1` 也能 dump；文本就是参考实现 `js_dump_function_bytecode` 的格式，CLI 测试里与 `qjsc-dump` 逐字节比对）。四项齐了 |"
| NFR-10 | 可测试：差分 oracle 框架（跑 C 版 `qjs` vs Rust `qjs`）+ test262 harness + fuzz 目标 | `cargo test` 一键运行；test262 见 `docs/test262-status.md`（`scripts/test262.sh`，因需外部 checkout 与一分钟墙钟，不进 `check.sh`）。**v0.29.15** 起默认 `cargo test` 跑解析器的确定性 mutation smoke fuzz，**v0.29.17** 起同一门禁跑执行期 `runtime_fuzz`；可扩展的 test262 语料 fuzz 是 compile 侧的 [`scripts/fuzz-compile.py`](../scripts/fuzz-compile.py) 与执行侧的 [`scripts/fuzz-execute.py`](../scripts/fuzz-execute.py)，见 [`docs/p3-plan.md`](p3-plan.md) |
| NFR-11 | 可嵌入：`no_std` 不支持（明确），但 `std` 访问集中在 `sys` 层，便于后续移植 | 架构评审 |
| NFR-12 | MSRV：edition 2024（rustc ≥ **1.100**）。2026-12-09 由 1.85 抬到 1.88（`icu` 2.4 与 `temporal_rs` 的要求，即 M14 期 0 的下限），随即按项目统一口径再抬到 **1.100**——与作者其它项目一致，只维护一个 MSRV。**1.100 高于依赖要求，是项目选择，不是外部约束**；代价是低于 1.100 的工具链不再能构建。**注意 clippy 的判断基准随 `rust-version` 与 stable 前进而上移**：每次抬 MSRV 都要重跑 `cargo clippy -D warnings`，新稳定语法的 lint（`collapsible_if`、`nonnull_unchecked_on_box_ptr` 等）会让既有代码变成错误；**CI 的 clippy 跟着 `dtolnay/rust-toolchain@stable` 走，stable 前进同样会红**——2026-12-30 推送 v1.1.1 后 CI 七个 job 红，根因是 stable 解析到 1.101.0，`clippy::items-after-test-module` 从 1.101 起默认 deny，`crates/quickjs-host/src/fds.rs` 与 `crates/quickjs-intl/src/temporal/duration.rs` 的 `mod tests` 后面还有 item（本地 1.100.1 看不见）；修法是移动测试模块到最后，无行为/API 改动 | CI（`rust-toolchain` 固定 stable；`cargo clippy -D warnings` 在 `check.sh` 里） |

**NFR-2 的已知缺口（2026-11-30 记录，2026-12-23 更新）**

**2026-12-21 决定**：① 的验收地板从 **0.15× 下调到 0.10×**；**② 离散度要求放弃**——原
“最慢一档 ≥ 最快一档的一半”不再是验收项，`bench.sh` 仍打印最慢/最快比值，仅作诊断；④ 阶段
目标仍写 0.15× → 0.25× → 0.5×。下面记的是当前实测和剩余距离。

**2026-12-23 决定：③ 正式豁免为 1.0 门禁，仅作诊断。** 豁免不是通过：③ 仍未通过，下面的
失败测量与历史记录不改写、不删除。理由如下。

- 1.0.0 最终验收（2026-12-23）：① 已在 0.10× 地板达标（14/14，最慢
  `property:polymorphic` 0.14×），② 已于 2026-12-21 放弃。④ 的 0.15× 阶段目标在 v0.29.18
  记录完成，但最终 1.0.0 运行最慢 0.14×，没有复现 0.15×；0.25× 仍为 3/14。未通过的是 ③。
- 1.0.0 最终 ③ 失败（`bench.sh --assert` exit 4）：2 条用例低于各自记录基线的 15% 容差下限
  ——`dispatch:empty-loop` 0.76×（记录 0.92×）、`string:concat` 0.55×（记录 0.76×）。
  历史 v0.29.19 的 3 条失败（0.75 / 0.16 / 0.60）保留在 `CHANGELOG.md`。在当前机器上按同一
  方式重建 v0.29.18 tag，`dispatch:empty-loop` 同样是 0.76×，而 v0.29.19 没有引擎源码改动。
  这**不能证明存在 v0.29.19 引入的引擎回退**，但也不能宣称“无回退”：记录基线在当前机器
  状态/链接布局下不可复现。
- 剩下的性能距离是架构性的，不是再叠一轮小优化能消掉的（见本节下方的 spike、`execute` 自耗
  与 `m12-plan` 的测量）。项目决定不让这项测量继续阻断 1.0；③ 继续由 `bench.sh --assert`
  测量并保留诊断价值，`check.sh` 的墙钟定位也不变。**1.0.0 已于 2026-12-23 发布，条件 5
  已关闭；③ 的豁免是发布门禁决定，发布本身经另行明确授权执行。**

| 判定 | 现在 | 差多少 |
|---|---|---|
| ① 每用例 ≥ 0.10× | **14 个全达标**（1.0.0 最终验收，2026-12-23）：最慢 `property:polymorphic` 0.14×，其余均 ≥0.10；v0.29.18 阶段记录的 0.15× 见 `docs/p4-plan.md` §S1 | 0.10× 地板已过；最终运行未复现 0.15×，v0.29.18 的 0.15× 阶段记录保留为历史 |
| ② 离散度（已放弃） | 最慢 0.14、最快 **0.76**（1.0.0 最终验收；原门槛 0.50）；比值继续打印，仅作诊断 | 不再是验收项 |
| ③ 不回退（**2026-12-23 起豁免为 1.0 门禁，仅作诊断**） | **1.0.0 最终验收未通过**：`BENCH_REPEAT=3 ./scripts/bench.sh --assert` exit 4，`dispatch:empty-loop` 0.76×（记录 0.92×）、`string:concat` 0.55×（记录 0.76×）低于 15% 容差下限；历史 v0.29.19 的 3 条失败记录不变。v0.29.18 tag 在当前机器重建 empty-loop 也是 0.76×；v0.29.19 无引擎源码改动，详见 `CHANGELOG.md` | 记录基线在当前机器状态/链接布局下不可复现；无证据归因于 v0.29.19 的引擎改动；**豁免不改变“未通过”这一事实** |
| ④ 阶段目标 | **0.15× 阶段目标在 v0.29.18 记录完成**（14/14，最慢 0.15×；`global:write` 0.20×），最终 1.0.0 最慢 0.14×、未复现；**0.25× 仍只有 3/14**（1.0.0 最终：`dispatch:empty-loop` 0.76、`string:concat` 0.55、`object:allocate` 0.32），其余 11 条已由 P4 S2 测量并判 no-go（v0.29.19），S3 未授权 | 0.25× 的距离与 no-go 证据见 `docs/p4-plan.md` §S2；最终未过的是 ③（已豁免为 1.0 门禁，仅作诊断），不是 0.25× 条数 |

**为什么"再攒几个小改动"不成立**，依据是自耗采样（`call:recursion`，CPU 采样 5 秒）：

| 符号 | 自耗 | 能否再压 |
|---|---|---|
| `execute`（`match` 分派 **+ 内联进它的臂体**） | **39.5%** | 不是分派形状的问题：换分派/取指的四条假设全是 0 或负收益（见下「2026-12-16 的两个 spike」） |
| `push_frame` | **12.2%** | 已试过 `this` 替换（1%）、`check_memory`（2%）、`Frame` 尺寸（1%） |
| `pop_frame` | **11.9%** | 已压到 110（原地回收，−3.9%），剩余是 `recycle` 的 `clear` |
| 其余（`take_values`/`numeric_pair`/`malloc`/`free`/`dec_strong`） | ~27% | 单次调用的固定成本，`fib` 每步都要付 |

把它们**全加起来也不到 5%**，而需要 15%。**所以 ① 在当时的架构（每个 JS 调用推一个 `Frame`、
`match` 分派）下不可达**，要动的是架构，不是再叠一轮优化。（这一条已由 M17 平帧改判：
`call:recursion` 0.11× → 0.20×，见 `docs/m17-plan.md`。）

**在 Linux（指纹 D）上重量的指令数**（`v0.17.48`，`taskset -c 2 perf stat -e instructions`，
同一进程内用「有调用」与「无调用」两个循环相减，启动成本抵消）：

| 形态 | 我们 | 参考 | 倍数 |
|---|---|---|---|
| 一次空调用（无参、`return 1`） | **1276** 条 | 246 条 | 5.2× |
| 一次 `add(s,1)` 调用 | **1863** 条 | 320 条 | 5.8× |
| `fib` 每步（调用 + 两次递归 + 一次加） | **2397** 条 | 419 条 | 5.7× |
| 循环本身每次迭代（`s = 1`） | 255 条 | 138 条 | 1.9× |

**指令数是 5.7 倍，墙钟却是 10 倍**——IPC 3.35 对 4.85。所以剩下的差距有两个来源：
每次调用的固定成本（≈1500 条指令，`push_frame`/`pop_frame`/`take_values`/`dec_strong`），
以及每调用分配/归还 `Vec` 带来的缓存流量（`fib` 每次调用 0.56 次 `malloc`，空调用是 0——
池是有效的，剩下的都在 `Vec` 的 `clear`+`resize` 与 `Gc` 的 drop 上）。这两条都不是"再攒
几个小改动"能压下去的：分派地板本身是 1.9×，而 ① 要的是把 `call:recursion` 再快 30%。

同一轮还证伪了两条曾经被写进计划的路线，都留下记录以防重走：
- **帧缓存**（把 `locals`/`stack` 提成 `Interp` 的字段）：只让已经通过的快用例变快，对
  `call:recursion` 持平或变慢，而离散度（②）看的是最慢/最快之比——抬高最快那一档只会让它
  更红。见 `m12-plan.md` 第十步。
- **操作数栈免检（`unsafe`）**：0–2%，在 `call:recursion` 上是 0。见 `nfr-6-discussion.md` §26。

**2026-12-16 的两个 spike（[`docs/spikes/`](spikes/README.md)，macOS arm64）：把「行不行」换成「哪一块」**

不碰引擎，写两个可独立编译的模型（`Value` 是 16 字节 enum + `Gc` 形状的引用计数、`Insn` 24
字节、`fib` 的字节码与 `--dump-bytecode` 出的一模一样，其余是桩），量两件事。**校准**是模型
自己：两个方向不同的消融（一处多池化、一处少池化）各自复现了历史实测（参数走缓冲池
**+40%** 对历史 +36%、`stack` 不走缓冲池 **+41%** 对历史 +35%），所以能拿去用的是模型内的
**差值**。

| 问题 | 回答 |
|---|---|
| 平帧（一条共享值栈 + `{pc, base}` 帧）值多少 | 模型里每次调用 **−46.4 ns（108.8 → 62.4，−43%）** |
| 投影到 `call:recursion`（**174 ns/call**、0.124×） | **0.17×–0.22×**（位移 / 比例两种投影）：**① 的 0.15 地板过**，**② 当时仍不过**（门槛随机器，0.31–0.35；② 后于 2026-12-21 放弃） |
| 换分派/取指形状值多少（四条假设） | **零**：单一密集 op 空间 3.90 对 engine 1.94（**更慢**）、免检取指 + 帧 hoist 3.84 对 3.90（噪声内）、match 1→97 条臂 1.00–1.01×、`Frame` 96→224 字节 0；`width()` 存字段是唯一确认的收益（0.8 ns/记录） |
| 模型里的引擎形状 vs 真引擎 | `dispatch:empty-loop`：**1.94 对 4.54 ns/记录（2.3×）**，参考实现 1.56。没有一条取指/分派改动碰得到 → **那 2.3× 在臂体（或模型没建模的逐记录工作）里** |

**所以**：① 有了一块量过的候选（平帧）；「换分派/取指」那一块**不该立项**；②（后于 2026-12-21 放弃）的 1.5–2× 还在
那 2.3× 里，没定位。下一步在 Linux（指纹 D）上拿 `perf stat -e instructions,cycles` 对真引擎
与 `docs/spikes/b-dispatch-cost.rs` 的同一条循环，把它拆成「指令多」还是「IPC 低」——**v0.26.0
做完了**：2.09× 指令 × 0.75× IPC，两半都在三个融合臂的出圈调用上，修掉后是 1.34× 指令 ×
IPC 0.97（`dispatch:empty-loop` 0.37 → 0.68×）。**v0.27.0 又把剩下的 208 条指令按桶数清了**
（静态 trace，见 `m12-plan.md` 指纹 D 续 6）：槽位解析 47 条里「捕获表查表」那三项
（每个被碰槽位 5 条）是**编译期就定了的答案**，搬到预解码（`predecode_with_capture`，融合拒绝
捕获槽位）之后 **52.11 → 41.61 条/记录**、`dispatch:empty-loop` 0.68 → **0.90×**（指令 1.07×、
周期与墙钟 1.09×）。剩下的 166 条里分派 + 循环尾 65 条
（39%，不是杠杆）、**帧解析 23 条（13.9%）**、槽位边界 31 条（18.7%，要 `get_unchecked`，
§26 量过依据不足）、真正的工作 35 条（21.1%）。

**"已知缺口"意味着什么**：① 的地板在 2026-12-21 按要求调到 0.10× 后已经达标；② 已放弃，
不再有“在 ② 上报警”这一说，`bench.sh` 只把最慢/最快比值当诊断打印；`README.md` 公开的
数字必须与实测一致，由 `verify-claims.py` 把关。剩余缺口是 ④ 的阶段目标：M17 平帧
（v0.29.6）把 `call:recursion` 抬到 0.20×，v0.29.18 的 P4 S1 再把 `global:write` 抬到
0.20×，**0.15× 这一档已 14/14 完成**；**0.25× 仍只有 3/14**，其余 11 条已由 P4 S2 测量，
S2 于 v0.29.19 判定 no-go、S3 未授权，见 `docs/p4-plan.md` §S2；③ 的回归测量保留为诊断，2026-12-23 起正式豁免为 1.0 门禁。
（2026-12-16 起：平帧已有量过的候选并已落地；
换分派形状已量过否决；「每条记录 2.3×」已定位并修到 1.07×。全部数字与跑法见
[`docs/spikes/`](spikes/README.md)、`m12-plan.md` 指纹 D 续 4–续 9、`docs/m17-plan.md`。）

---

**NFR-6 的宿主例外与测试例外**

**其一：`quickjs-host/src/env.rs`**

`std.setenv`/`std.unsetenv` 在参考实现里就是 `setenv(3)`/`unsetenv(3)`，Rust 对应
`std::env::set_var`/`remove_var`，edition 2024 把它们标成 `unsafe`——理由是真实的：
改环境不安全是因为 `getenv` 可能返回指向 `setenv` 即将重新分配的存储的指针。

为什么没有安全替代：

- `rustix` **故意不包**环境变量（那是 `std` 已经拥有的进程状态），实测其源码里没有任何
  `setenv`/`unsetenv`。
- `dotenv`/`dotenvy` 不解决问题：`dotenvy 0.15.7` 的 `src/iter.rs` 内部就是 `env::set_var`，
  是在它**之上**包一层，且额外承担「解析 `.env` 文件」的职责——而 `std.setenv` 拿到的
  已经是分开的两个字符串，没有文件可解析。
- 宿主侧 overlay map 能避开 `unsafe`，但会让子进程看不到改动（`popen`/`os.exec` 直接用
  裸 `sh -c`），必须把 overlay 合并进每条 spawn 路径，四处不变量替代一次 `unsafe`。

为什么此处是健全的：解释器全程单线程，`quickjs-host` 用 `poll(2)` 在调用线程上等待、不起任何线程、
不起工作线程，因此不存在与 `getenv` 的并发。若将来引入工作线程，`env.rs` 是必须重新论证
的地方——把例外收敛到一个模块正是为了让这件事可审计。

另有一处必须自己挡：`set_var`/`remove_var` 对空名、含 `=`、含 NUL 的名字是 **panic** 而非
返回错误，脚本能造出这三种。`setenv(3)` 对这些返回 `EINVAL` 且参考实现忽略返回值，所以
`env.rs` 在调用前拒绝，语义仍是「静默无效」。

**其二：`quickjs-host/src/signal.rs`**

`os.signal` 要装信号处理器，而「把 Rust 函数交给操作系统日后回调」这件事没有安全包装可言。
处理器只在一个 `AtomicU64` 上置位，真正的 JS 调用由事件循环做——这正是参考的做法
（`os_signal_handler` 只置 `sh->ishandling`，`os_poll` 发现），因此信号上下文里只有
`fetch_or`，天然是 async-signal-safe 的。

机制上有个实测结论：**`rustix` 1.1.6 把 `runtime` 模块标成 `pub(crate)`**，
`kernel_sigaction` 对外不可达。改用 `libc::signal`——它本来就是宿主层的声明依赖
且参考调的就是 `signal(3)`。

**测试专用例外（S1.2）**

`crates/quickjs-pure/tests/alloc_failure.rs` 的分配失败注入器需要
`unsafe impl GlobalAlloc`；它只编译进该 integration test，不进入库或生产二进制。
`scripts/check-unsafe.sh` 将这个文件单独列入白名单并注明理由。S1.2 不新增生产
`unsafe`，也没有运行期全局分配器开关。

---

## 5. 架构方案

```
crates/
  quickjs-gc/          # Gc<T>、Trace、循环回收、弱引用、finalizer
  quickjs-value/       # Value/Atom（NaN-boxing 可选 feature）、字符串（原子/rope）、属性表
  quickjs-parse/       # 词法、AST、解析器、早期错误
  quickjs-compile/     # 作用域解析 → 字节码、常量池、调试信息、序列化格式
  quickjs-vm/          # 指令派发、调用栈、迭代器、Promise 队列、异常、中断
  quickjs-builtins/    # 内建对象/函数（按 ES 章节分子模块）
  quickjs-dtoa/        # 数字↔字符串
  quickjs-regexp/      # 正则引擎（自有 bytecode）
  quickjs-unicode/     # 生成表 + 属性查询 + 规范化
  quickjs-std/         # std / os / Worker / 事件循环
  quickjs-pure/        # ★ 公共 API（Runtime/Context/Value/ClassDef/module!），lib 名 `quickjs`
  quickjs-cli/         # CLI + REPL，bin 名 `qjs`
  quickjs-aot/         # AOT 编译器（qjsc 等价）
  quickjs-capi/        # C ABI 兼容层（M15）
  quickjs-conformance/ # 差分测试 harness（dev，与 C 版 qjs 对拍，不发布）

包名一律带 `quickjs-` 前缀，lib/二进制名保持短名（`js_gc`、`js_parse`、
`quickjs`、`qjs`）：crates.io 上的通名不占位，代码里的模块路径也不变长。
```

关键设计决策：

1. **值表示**：`#[repr(C)] enum Value { Undefined, Null, Bool(bool), Int(i32), Float(f64), ShortBigInt(i64),
   String(Gc<String>), BigInt(Gc<BigInt>), Object(Gc<Object>) }`，16 字节。
   NaN-boxing 作为 `feature = "nanbox"` 的后优化（需 ABI 兼容时才启用，见 FR-13）。
2. **GC**：`Gc<T>` = 非原子引用计数 + `Trace` + 周期性 trial-deletion 循环回收（boa 已验证的路线），
   `WeakGc` 供 `WeakRef`/`WeakMap`/`FinalizationRegistry` 使用。保留 `JS_RunGC()` / `set_gc_threshold` 等价 API。
3. **执行模型**：字节码 VM（不采用 AST 解释），因为需要 qjsc/AOT、`eval` 性能与上游字节码语义对齐。
4. **原子（Atom）**：`u32` 全局 intern 表（每 Runtime 一份）+ 常见 atom 静态预置（对标 `quickjs-atom.h` 251 个）。
5. **异常模型**：`Exception` 携带 JS 值；VM 内部用 `ControlFlow` 处理 `try/finally`/`break` 目标，避免 Rust `panic`。
6. **`unsafe` 边界**：GC 内部（`UnsafeCell` + 手动引用计数）、TypedArray 视图、`SharedArrayBuffer`、C ABI。
7. **线程/Atomics**：`Runtime`/`Context` 为 `!Send`/`!Sync`；`SharedArrayBuffer` 用 `Arc<SharedMem>`；
   `Atomics.wait` 需真实线程阻塞 → Worker 线程池 + 条件变量（PR：列为高风险项）。

---

## 6. 里程碑（每阶段可独立验收，输出可运行产物）

| 里程碑 | 内容 | 出口标准（可运行/可验收） |
|---|---|---|
| M0 ✅ | 工作区骨架 + 差分 oracle 框架 + `quickjs-gc` | 已完成：`quickjs-gc` 16 个测试全绿；`qjs --help`/用法错误与 C 版**逐字节一致**；harness 自检通过 |
| M1a ✅ | 词法分析器 | 已完成：33 个单元测试；35 个数值字面量与 C 版**逐位相同**（DataView 取位对比）；13 个字符串字面量解码一致 |
| M1b ✅ | AST + 解析器 + early errors + 作用域分析 | 已完成：上游 `tests/`、`examples/` 全部 `.js` 的接受/拒绝与 `qjsc -c` 一致；104+55 条脚本、39 条模块、41 条声明冲突用例一致 |
| M2 | 字节码编译器 + 作用域解析 + 序列化 | 反汇编输出可读；往返稳定 |
| M3 | VM 核心（调用/对象/异常/闭包/原型）+ ~60 opcode | ✅ 能跑递归/fib/数组/闭包脚本 |
| M4 | 内建库第一波（Object/Function/Array/String/Number/Math/JSON/Error/栈回溯） | ✅ M4 范围内 `test_builtin.js` 全通过；`Date` 未做 |
| M5 ✅ | ES6+ 语法运行期（class/generator/async/迭代/解构/模板/Proxy） | 已完成：`test_language.js`、`test_closure.js` 全部通过；`Promise`/async/`for await`/async generator 就位。原残留的私有类元素已在 M10a 补齐（字段、方法、访问器、brand） |
| M6 ✅ | 模块系统 + 动态 import + JSON 模块 | 已完成：`test_cyclic_import.js`、`hello_module.js` 与参考**逐字节一致**；循环导入、live binding、`export *`、`with { type }`、`import.meta`、`import()` 全对拍 |
| M7 | 正则引擎 + Unicode 表 | ✅ `\p{…}` **613/613**，含 `v` 模式 7 个 emoji 字符串属性（`RGI_Emoji` 按规范实现为其余 6 个的并集，不另存一份表）；`v` 模式集合运算与参考一致；lookbehind（含变长）、命名捕获组 `(?<n>)`、`RegExp.escape` 均已补，test262 RegExp 区域 **+81 修好 / 0 回归**；`\uXXXX` 字符串字面量现保留孤立代理（`Wtf8` 下沉到 `quickjs-parse`，词法/AST/常量池/原子/运行时同一表示）；**ES2025 的 `(?ims-ims:…)` 修饰符 70/70 全绿**，`\b` 的 `WordCharacters` 收成 ASCII 加折叠 orbit；**非 `u` 模式按 UTF-16 码元匹配**（`/^.$/` 不匹配 U+10300、`/(?:😀)+/` 的 `+` 绑在低代理项上），case folding 按方言分叉（非 Unicode 按大写并拒绝"非 ASCII 折进 ASCII"；Unicode 按简单 case fold，`ſ→s`/`K→k` 是仅有的两个 ASCII 跨越）——逐条见 `docs/test262-status.md` §4.34 |
| M8 | BigInt / TypedArray / ArrayBuffer / WeakRef | 🟡 BigInt/TypedArray/DataView/弱引用一族已完成，`ArrayBuffer.prototype.transfer`、`TypedArray.prototype.toReversed`/`with` 已有；**resizable `ArrayBuffer` 已完整**（构造/`maxByteLength`/`resizable`/`resize`/`transfer`/`transferToFixedLength`/`detached`，以及视图语义：长度跟随缓冲区、放不下即越界、`ValidateTypedArray` 对越界视图抛 `TypeError`），test262 的 `resizable-arraybuffer` 因此不再按 feature 跳过；缺 `Uint8Array.fromBase64`/`toBase64`；resizable 视图的**参数转换语义**（转换可以 resize，六个方法对「用新长度还是旧长度」各有规定）与整数索引对象的 `[[Set]]`/`[[HasProperty]]`/`[[OwnPropertyKeys]]` 已按规范分开处理，见 `docs/test262-status.md` §4.35 |
| ~~M8.5~~ | ~~`Atomics` / `SharedArrayBuffer`~~ | ❌ 不做：单线程引擎，`wait` 无法真阻塞、`notify` 无等待者 |
| M9 🟡 | `std`/`os`/事件循环 + CLI + REPL | **代码在、验收没做**：`std`/`os` 只被 `set_global` 成全局变量，没有注册成内建模块名，于是 `import * as os from "os"`（参考 `tests/test_std.js` 第 2–3 行）直接 `ReferenceError`；绕过去之后 `os.seek(fd, BigInt(6), …)` 又答 `0` 而非 `6n`。该文件同时不在 `check.sh` 也不在 `lang-diff.py`（后者整条排除），所以「`test_std.js` 通过」这条验收从未被执行过。见 [`test262-status.md`](test262-status.md) §4.37。Worker 随 `Atomics` 一起不做 |
| **M10** ✅ | **语言收尾：私有类元素 `#x` + test262 尺子 + 早期错误收口** | M10a/M10b 已完成：`language` 可运行通过率 63.8% → **91.0%**（+6468/-1）。M10c 早期错误按 [`m10-plan.md`](m10-plan.md) §5 **不设完成日期**，按"类"分批长期推进 |
| **M11** ✅ | 字节码 AOT（qjsc 等价） | 脚本与模块都出可执行文件，与 `qjs script.js`/`qjs -m` 的 stdout/stderr/退出码逐字节一致（10 组整进程对拍）；`-m` 打包整张 import 图，`-D` 追加按名字要用的模块，数据模块也打包。**BJSON 移到 M15**：实测参考的 bjson 是 `tests/bjson.c` 用 C API 编出的模块，`std` 里没有它 |
| M12 | 性能优化（内联缓存、NaN boxing、字符串就地追加、peephole）+ 资源限制（`--memory-limit`/`--stack-size` 真正生效） | 🟡 **资源限制已完成**（M12a）：`--stack-size` 按帧状态计量、`--memory-limit` 把容器载荷算进去，两者超限都是可 catch 的 `InternalError`。性能（M12b）五轮后 **0.08×–0.52×**：预解码成定长记录、七条超指令、数字快路、寄存器化 `pc`、帧缓冲回收、全局读缓存、cell 检查内联、字符串就地追加（`+=` 摊还零分配）、属性内联缓存。`string:concat` 是第一个越过 0.5× 的用例。**整体 0.5× 未达标**，剩下的是属性表线性扫描与每元素的借用——已量过**不是** NFR-6 的限制，见 [`nfr-6-discussion.md`](nfr-6-discussion.md) |
| M15 | C ABI 兼容层（`quickjs-capi`，211 个符号，验收只需 30 个） | 上游 `examples/*.c`、`tests/bjson.c` 链接后运行一致（`./scripts/m15-capi.sh`）。计划见 [`m15-plan.md`](m15-plan.md)。**编号跳过 M13/M14**：那两位是当时已取消、后来重新排期的 Temporal/Intl，编号不复用 |
| **M16** | **Windows 宿主层对齐 C 版（方案 C）** | 把 `quickjs-host` 的 `_WIN32` 分支补齐到与 `quickjs-libc.c` 等价：`os.open/read/write/seek/close/stat/mkdir/readdir/getcwd/chdir/ttyGetWinSize/ttySetRaw/signal` + `setReadHandler` 的 stdin-only 语义；`Worker` 不做（与 M8.5 一致）。✅ **已完成**：10 个 crate 在 Windows 上零错误零警告，CI `host (windows-latest)` 是真门禁；`test_std.js` 里不需要参考解释器的断言全部搬成两边都跑的 Rust 用例（27 条）。**验收口径是「文件面等价」，不是「与参考逐字相同」**，理由见 [`m16-plan.md`](m16-plan.md) §9.1 |
| ~~M13~~ | ~~Temporal（tzdata + ISO 日历，9 个类型）~~ | ✅ **A–F 六期完成（v0.23.0）**：**2026-11-28 记过"不做"，已撤销**——FR-9 一直写着"已确认纳入范围"，M14 期 0 把 NFR-7 改判成"核心四 crate 空闭包 + 引擎侧无 C + 可选 feature 默认关"之后这条路就通了。`test/built-ins/Temporal` **4626/4626**、`test/intl402/Temporal` **2051/2051**（**6677/6677 = 100%**，参考自己过 6664；最后一条随 v0.24.0 的 `Intl.DurationFormat` 转绿）。见 [`m13-plan.md`](m13-plan.md) §11 |
| ~~M14~~ | ~~Intl / ECMA-402（CLDR 子集）~~ | **同上，已撤销**：`quickjs-intl` 是唯一允许第三方代码的 crate（纯 Rust ICU4X + `temporal_rs`，两个 feature 默认关），**`Intl` 六个构造器在 v0.22.0 收口**，见 [`m14-plan.md`](m14-plan.md) |

这三项"不做"是 2026-11-28 的决定。**`Temporal` 与 `Intl` 那两项已被撤销并做完大半**
（见上表两行与 FR-9）；**只剩 `Atomics`/`SharedArrayBuffer` 一项仍然不做**——单线程引擎里
`wait` 无法真阻塞、`notify` 没有等待者。把"跳过"写成"待做"会让人以为数字会自己涨上来；
反过来，把"已经做了"写成"不做"同样有害：这两行在 `Intl` 已经发版之后还挂着 ❌，读者会以为
4624 条 `Temporal` 跳过是永久性的。

规模量级（Rust 代码行数估算，仅供参考）：核心 ~45k、内建 ~25k、正则 ~8k、Unicode ~4k（大部分是生成表）、
dtoa ~2k、std ~6k、CLI/REPL ~3k、Intl ~10k / Temporal ~12k、C ABI 层 ~4k。**总计 ~100k+ 行，属于多阶段长期工程**，
不可能单会话完成；上下文（M0–M3 骨架 + 差分框架）必须最先落地，否则后续每步都无法验证。

---

## 7. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| 规模巨大（~100k 行） | 交付周期 | 里程碑切片 + 每片可运行；差分测试作为护栏 |
| GC 语义错（FinalizationRegistry 时机、循环回收） | 内存泄漏/测试不稳 | M0 先写 GC 单测；借鉴 boa 的 cycle collector |
| Intl/Temporal 数据体积（CLDR/tzdata） | 包体膨胀 | 独立 crate + 数据 feature；默认关闭（同上游 `--experimental`） |
| RegExp `v` 标志/Unicode 属性 | 通过率低 | 直接生成表 + 逐用例 diff |
| 性能不达标（Rust 解释器开销） | 替换价值下降 | NaN boxing + 指令分派优化 + 内联缓存；先正确后快 |
| C ABI 兼容与内部表示冲突 | 架构返工 | 一开始就把 ABI 层做成独立 crate（转换边界） |
| `SharedArrayBuffer`/`Atomics.wait` 跨线程 | 复杂性与 UB 风险 | 显式 `Arc` + 条件变量；`unsafe` 集中 + loom 测试 |
| 上游语义无文档（隐式行为） | 一致性偏差 | 一律以 C 版 `qjs` 实测输出为 oracle（本机可构建） |

---

## 8. 已确认决策（v0.1 评审通过）

| # | 决策点 | 结论 | 影响 |
|---|---|---|---|
| 1 | API 形态 | **方案 A**：惯用 Rust API 为主（`Runtime`/`Context`/`Value`/`ClassDef`/`module!`），C ABI 兼容层做独立 crate（M15） | 核心表示不被 C 布局绑死；ABI 层只做值转换 |
| 2 | 功能范围 | **全量**：核心 ES2025 + 模块 + BigInt/TypedArray/Atomics/WeakRef，**含 Temporal 与 Intl（ECMA-402/CLDR）** | Temporal/Intl 排 M13/M14，独立数据 crate + feature，不阻塞主线 |
| 3 | 字节码 | **自有稳定格式**（magic + version + 稳定序列化），不与 C 版二进制互通；保留 `write_object`/`read_object` 语义与 qjsc AOT | opcode 布局可自由优化；不能直接执行 C 版编译产物 |
| 4 | GC 路线 | **`Rc` + 循环回收**（引用计数 + trial-deletion cycle collector），确定性释放，对齐上游语义 | `Gc<T>`/`WeakGc<T>`/finalizer 必须在 M0 先落地并单测 |
| 5 | 发布时机 | ~~M3 之后~~ → **M4 之后**（M3 已达成，见下） | 见下方「发布策略」；边界不清的版本不发 |
| 6 | 包命名 | 一律 `quickjs-*` 前缀；lib/二进制名保持短名 | `quickjs`/`qjs`/`quickjs-rs` 三个名字在 crates.io 已被他人占用 |

### 发布策略

**结论：v0.2.0、v0.3.0、v0.4.0、v0.5.0、v0.6.x、v0.7.0、v0.8.0、v0.9.0、v0.10.0 均已发布**
（决策 5，经 M3/M4 两次修订）。

v0.10.0（2026-11-29）的边界是**限制真的会停住**：`--memory-limit` 把容器载荷（字符串编码、
数组元素、`Map`/`Set` 条目、`ArrayBuffer`）算进去，`--stack-size` 按帧状态计量（不递归，所以
没有 C 栈可量），两者超限都是可 `catch` 的 `InternalError`。**一处 `pub` 破坏性变更**：
`JsObject` 的八个数组/集合方法多一个 `heap: &js_gc::Heap` 参数（记账要在增长点拿到堆）。附带
修掉两个合法程序拿错答案的稀疏数组错误。性能第一次有基线：13 个用例 **0.08×–0.52×**，**NFR-2
的 0.5× 仍未达标**，差距是每指令开销（10.6 ns/指令 vs 参考 0.5），需要重写执行内核。

v0.9.0（2026-11-29）的边界是**能交付成品**：`qjsc` 等价工具把 JS 编译成不依赖源码的可执行
文件，脚本与模块都行（`-m` 打包整张 import 图 + 数据模块，`-D` 追加按名字用的模块），产物与
`qjs`/`qjs -m` 的 stdout/stderr/退出码逐字节一致。已发布的 `pub` 项**仍然零破坏性变更**
（全是新增，`ModuleLoader::resolve` 还带默认实现）。已知缺口：产物的 `std`/`os` 与事件循环
（宿主层不可发布）、`toString` 仍报 `[native code]`、动态 `import()` 的非字面量 specifier。

v0.8.0（2026-11-29）的边界是"现代 JS 库跑得动"：私有类元素 `#x` 不再编译报错、带默认值与
解构的函数有了规范要求的两个变量环境、异步生成器按请求队列服务。`language` 可运行通过率
63.8% → **91.0%**（+6468 / -1），`built-ins` 83.7% → **83.9%**（+26 / -0）。已发布的 `pub` 项
**零破坏性变更**（全是新增），抬 minor 是因为能力边界变了。

**为什么不等 M10c 再发**：M10c 是"应抛未抛"的长尾，`m10-plan.md` §5 已明确它按"类"分批、
不设完成日期。把它当发布门槛等于没有发布门槛——而这一版的收益（真实库里 `#priv` 与带默认值
的函数从"SyntaxError"变成"能跑"）不需要等它。剩下多少、剩下什么，写在 CHANGELOG 的
「已知但这一版没做」里，不在这一版里假装不存在。

v0.5.0（2026-11-27）是第一个"标准库算补齐一截"的版本：`DataView`、TypedArray 的数组方法
与 `Symbol.iterator`、`Iterator` helpers、`Array.fromAsync`、`BigInt64Array` 一族。
它比 v0.4.0 多走 18 个提交 —— v0.4.0 的标签指向 `4a30079`，而上面这些能力全在其后，
所以 v0.4.0 那份 README 对 TypedArray 的描述当时就不准。发布后按惯例用独立项目
`quickjs = { package = "quickjs-pure", version = "0.5" }` 验证：`toSorted`、`Iterator.from(...)`
`.map(...).toArray()`、`DataView.setInt32/getInt32`、`Array.fromAsync` 全部跑通。
v0.3.0 的边界是 M5 完成：语言特性齐了，但模块系统（M6）与 `std`/`os`（M9）仍缺，
因此**尚不能跑真实脚本**——README 与 CHANGELOG 都把这条写在显眼处，而不是只说"已完成 M5"。

2026-11-21 发布 `0.2.0`（M4 边界），11-22 发布 `0.3.0`（M5 边界），都按
`scripts/publish.sh` 的顺序：`quickjs-gc` → `quickjs-parse` → `quickjs-compile`
→ `quickjs-pure`。两次发布后都用独立项目
`quickjs = { package = "quickjs-pure", version = "0.x" }` 验证过能拉取、编译并执行 JS；
`0.3.0` 那次的验证用例专门覆盖了新能力（`Proxy` 的 `get` trap、`await`、async generator
配 `for await`），输出 `proxy:2 await:42 gen:1+2`。

M4 交付后，标准库第一波可用：`Object.keys`、`[1,2,3].map(x=>x*2)`、`JSON.stringify`、
`Math.sumPrecise`、`Reflect.apply`、`Object.freeze` 的冻结语义都按参考实现的行为工作。
`test_builtin.js` 里 M4 范围内的测试函数（`test`、`test_function`、`test_enum`、
`test_array`、`test_array_extension`、`test_array_iterator`、`test_string`、`test_math`、
`test_number`、`test_json`、`test_line_column_numbers`）全部通过；
`error.stack` 精确到 `file:line:column`。原先"连 `Object` 都没有"的理由消失了，
发布线可以往前移。**剩余的已知缺口**应当写进发布说明，而不是假装不存在：

这张表只列**当前**还缺的东西；已经做完的不再留在这里假装还缺。

| 缺口 | 影响 | 计划 |
|---|---|---|
| `Worker` | 不存在；与 `Atomics` 一起不做（没有并发模型） | ❌ 不做 |
| `Atomics` / `SharedArrayBuffer` | `undefined`；487 条按 feature 跳过 | ❌ 不做（单线程，语义无法真实执行） |
| ~~resizable `ArrayBuffer` 的视图语义~~ | **已完成**（`docs/test262-status.md` §4.34）：视图带 `ViewLength::{Fixed, Tracking}`，越界由 `view_geometry` 一处判定，`transfer`/`transferToFixedLength`/`detached` 齐备，`resizable-arraybuffer` 不再跳过 | M8 ✅ |
| TypedArray 的 `toSpliced` 等个别方法 | 29 个数组方法里已有 28 个，缺 `toSpliced` | M8 收尾 |
| `Function.prototype.toString` | 用户函数返回 `[native code]` 而非源码文本 | 未排期 |
| 字符串拼接 | 已不是 O(n²)（rope + 记忆化，20k→320k 是 4 倍数据 2.8 倍时长），但仍慢 33 倍：320k 次 504 ms 对参考 15 ms | M12 |

`Iterator` helpers、`Array.fromAsync`、`DataView`、TypedArray 的数组方法/迭代、`Set` 的七个
集合方法、`decodeURI`/`encodeURI`/`escape`/`unescape`、`AggregateError` 以及弱引用一族
（`WeakMap`/`WeakSet`/`WeakRef`/`FinalizationRegistry`）都已做完，从本表移除。

理由与硬约束：

- **名字被占**：`quickjs`（danclive，2019，FFI 包装）、`qjs`（flier，2019，`qjs-sys`
  绑定）都在 crates.io 上；`quickjs-rs` 亦被占用（2026-04 三个版本全被 yank，
  yank 不等于让名）。因此门面与 CLI 用 `quickjs-pure` / `quickjs-cli` 作包名，
  lib 名与二进制名保持 `quickjs` / `qjs` —— 包名与二进制名不必相同。
- **现在发仍然太早**：`qjs -e 'print(1+1)'` 打印 `2` 了，但 `qjs -e 'Object.keys({})'`
  报 `Object is not defined`，`[1,2,3].map(x=>x*2)` 报 `map is not a function`。
  与本项目「版本号只表达可用性边界」同一条尺子 —— 标准库缺到这个程度，边界还没
  移到"能当脚本引擎用"。
- **技术前提**（当前均已就绪，只剩版本号同步）：
  - 内部依赖同时写 `path` 与 `version`（`[workspace.dependencies]` 单点维护，
    version 用宽版本 `"0.1"`，patch 升级只改 `workspace.package.version`）。
  - `cargo publish` 会把 `path` 去掉、只留版本约束，因此依赖顺序必须
    `quickjs-gc → quickjs-parse → quickjs-compile → quickjs-pure`。
  - dev-dependencies 只写 `path` 是允许的，因此 `quickjs-conformance` 不必发布。
  - 每个待发布 crate 目录内有 `LICENSE` 副本（cargo 自动收进包），
    `license = "MIT"` 供 crates.io 显示 SPDX，`readme` 从 workspace 继承根 README。
- **不发布**：`quickjs-cli`（与 C 版抢同一个 `qjs` 命令名）、`quickjs-conformance`
  （依赖本机构建的 C 参考实现），二者 `publish = false`。

遗留待定（不阻塞 M0–M3）：

- 是否要求 `wasm32` 目标（影响 `std::thread` 与 `Atomics` 设计）。
- `qjsc` 产物形态：M11 先做「生成 Rust 源 + `cargo build`」，自建 ELF/Mach-O 包装器列为 stretch。


---

## 9. 参考（本地可用）

- C 版源码与参考二进制：`oracle/quickjs-master`（`scripts/setup-oracle.sh` 构建，
  `qjs --help` 选项可枚举）。这个目录已 gitignore——它是比对 oracle，不是 vendored 源码；
  放在仓库内而非 `/tmp` 是因为 `/tmp` 会被清空，清空后 `scripts/lang-diff.py` 只剩 SKIPPED，
  所有"逐字节一致"的结论就无法验证。
  重新获取（本机需直连、不经代理）：
  ```sh
  ./scripts/setup-oracle.sh                   # 下载 + 构建 qjs/qjsc/qjsc-dump
  ```
- 一致性基线命令：`./qjs tests/microbench.js`（total ≈ 4254）、`./qjs tests/test_builtin.js`、
  `./qjs tests/test_language.js`、`./qjs --experimental -e 'print(typeof Temporal)'`
- test262：需 `git clone https://github.com/tc39/test262`（`test262.conf` 已给出所选 features 清单）
