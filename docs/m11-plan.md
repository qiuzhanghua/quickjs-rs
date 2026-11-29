# M11 拆解：字节码脱离源码运行（AOT），以及 BJSON 为什么不属于这一项

状态：**已完成**（M11a–M11d）。M11 的目标是需求里的 FR-7：产物可执行且与 `qjs script.js`/
`qjs -m script.js` 输出一致。
验收基准仍是参考实现 `oracle/quickjs-master/qjsc`（`VERSION = 2026-06-04`）+ 整进程对拍。

---

## 0. 结论先说

| 步 | 内容 | 状态 |
|---|---|---|
| **M11a** | 字节码能被读回来跑：序列化补全 + `Context::eval_bytecode` | ✅ |
| **M11b** | `qjsc` 等价工具：`-c` / `-e` / 默认可执行文件 | ✅ |
| **M11c** | 端到端对拍：产物 vs `qjs script.js`（stdout/stderr/退出码） | ✅ 6 组 |
| **M11d** | 模块的 AOT：`-m` 打包整张图 + `-D` 额外模块 + 运行时按名字注册 | ✅ |
| — | **BJSON** | ❌ **不属于 M11**，划归 M15（理由见 §5） |

**M11 的价值不在"多一个产物形态"，在于它把序列化从"写读往返测试"变成了"真的能跑"。**
之前 `serialize` 有 668 行、有 round-trip 测试，但全仓没有一处把它读回来执行——于是三个字段
一直是 `None` 而没有任何测试会红：文件名（栈帧与模块名）、模块三张表、源码文本。M11a 把它们
补齐并逐项证明（`crates/quickjs-pure/tests/bytecode.rs`，9 组：脚本、栈帧、源码、直接
`eval`、模块图、坏 blob、以及 M11d 的按名字注册/数据模块/缺失模块）。

---

## 1. 现状与缺口（实测）

| 层 | M11 之前 | 现在 |
|---|---|---|
| 序列化格式 | `QJSB` + version 8，写读都全，但 `filename`/`source`/`module` 恒为 `None` | version 9，三者随blob 走 |
| 运行时入口 | `Interp::run_script(CompiledFunction)`、`ModuleRecord::new(.. code, meta ..)` | 加 `Context::eval_bytecode`、`Interp::run_precompiled_module` |
| 工具 | 无 | `quickjs-aot` crate，bin `qjsc` |
| 测试网 | 一个 round-trip（`tests/literals.rs`） | 6 组"源码跑 vs blob 跑"逐字节比 + 7 组 CLI + 6 组产物对拍 |

三个字段为什么非补不可——每一个丢了都是**静默**的错：

| 字段 | 丢了会怎样 |
|---|---|
| `filename` | 每一帧都报 `<input>`；模块的 import 也失去解析基准（`specifier` 相对谁？） |
| `module`（requests/imports/exports） | 模块 blob 能"跑"，但没有任何导入被接线，`import {x}` 得到 undefined |
| `source` | `Function.prototype.toString` 报 `[native code]`（这个本来就是 README 列的缺口，见 §6） |

---

## 2. M11a：字节码脱离源码运行

三件事：

1. **格式**（`quickjs-compile/src/serialize.rs`）：version 8 → 9，函数记录末尾追加
   `filename`（可选字符串）、`source`（可选字符串，由写入方决定）、`module`（tag + 三张表）。
   `Options { keep_source }` 决定源码是否随行——参考的 `--keep-source` 与 `-s` 就是这件事。
2. **运行时**（`quickjs-pure`）：`Context::eval_bytecode(bytes)`，按 blob 是否带模块表分派到
   `Interp::run_script` 或 `Interp::run_precompiled_module`；后者与源码模块的差别只是**字节从
   哪来**，之后（每变量一个 cell、每个 request 一个坑位、`import.meta`、link）全部共用
   `module_record_from_code`。副本会让"预编译的模块"和"编译出的模块"几乎一致——而"几乎"正是
   这一路的坑。
3. **对拍**（`quickjs-pure/tests/bytecode.rs`）：同一段源码跑两次，一次从源码、一次从 blob，
   输出必须逐字节相同。这条断言比"检查几个值"强：它把栈帧文本和错误文本也盖住了。

会话里踩到的一个真问题：`serialize` 的写入方与读取方当时都在结构体里放 `filename: None`，
于是 round-trip 测试永远是绿的——**往返相等的测试，测不出"两端都没写"**。M11a 的测试之所以
能发现，是因为它比的是"跑出来的结果"，不是"读回来的结构"。

---

## 3. M11b：`qjsc` 等价工具

参考 `qjsc -h`（实测）给三种产物形态，我们照抄语义、换掉产物语言：

| 参考 | 产物 | 我们 |
|---|---|---|
| `-c` | 只输出 bytecode 到 C 文件 | 只输出 bytecode 到 `.rs`（`pub static qjsc_<stem>: &[u8]`） |
| `-e` | 输出 `main()` + bytecode 到 C 文件 | 同一个文件里加 `fn main() -> ExitCode` |
| 默认 | 直接出可执行文件 | 生成临时 crate（`include_bytes!` 等价的字节数组 + runner）→ `cargo build --release` → 拷产物 |

产物里的 `main()` 是"最小但同形"的：一个 context、`scriptArgs`（元素 0 是产物自身，对齐
`js_std_add_helpers(ctx, argc, argv)`）、`eval_bytecode`、错误写 stderr 并退 1（对齐
`js_std_dump_error` 之后 `exit(1)`）。

**选项面**：`-c -e -o -N -m -s --keep-source -h` 实现；`-x`（byte swap）与 `-M`/`-D` 明确
报错（前者对固定大端格式无意义，后者是 §4 的未做项）；`-p`/`-S` 接受并忽略——它们只影响 C
符号名与 C 侧栈大小，我们的产物里没有对应的东西。

**生成物依赖谁**：默认依赖 crates.io 上的 `quickjs = { package = "quickjs-pure", version = "0.9" }`
（版本取自工具自身的 `CARGO_PKG_VERSION`）。开发期的坑：本树的能力比已发布版本新时，
产物会解析到不含 `eval_bytecode` 的旧包——所以加了 `--lib-path`（我们的扩展，非参考选项），
测试与 `scripts/` 用它指向仓库内的 crate，构建失败时的错误信息也会提示这一点。

---

## 4. M11c / M11d

**M11c（已完成）**：`crates/quickjs-cli/tests/aot.rs` 六组，全部是整进程比
stdout + stderr + 退出码：普通打印、未捕获异常、栈帧、`scriptArgs`、直接 `eval`、语法错误。
产物的构建共享一个 target 目录，6 组 2.2 秒。

**M11d（已完成）**：模块的 AOT。

先纠正一条：计划里原以为参考只靠 `-D` 显式列模块，实测**不是**——`qjsc -m main.js` 会顺着
`main.js` 的 requests 递归调它自己的 module loader，把每个依赖的 blob 一并写进产物（
`jsc_module_loader` 里 `output_object_code(..., CNAME_TYPE_MODULE)`），`-D` 只是追加"没有静态
import、但运行时按名字要用的"模块。所以"打包"与 `-D` 不是两条路，是一条路加一个补充入口。
产物里每个模块对应一次 `js_std_eval_binary(ctx, buf, len, 1)`（`load_only`）——读回来注册进
`ctx->loaded_modules`，之后 `js_find_loaded_module` 优先于文件 loader。

我们照这个做，逐条对应：

| 参考 | 我们 |
|---|---|
| `jsc_module_loader` 递归 `output_object_code` | `quickjs-aot/src/bundle.rs`：从**模块自己的 requests 表**里读依赖（不从源码再解析一遍 import 语法），`normalize_specifier` 出名字，编译，递归 |
| `js_std_eval_binary(..., load_only=1)` | `Context::register_module(bytes)`；数据模块走 `register_data_module` |
| `js_find_loaded_module` 先于 `js_module_loader` | `Interp::load_module` 先按解析出的名字查注册表，再考虑 loader |
| `-D module_name` | `qjsc -D <file>`：名字即路径，与参考同形 |

**名字必须一字不差，这是这一项的全部难点。** 模块在注册表里的键，是 loader 会给它的名字，
也就是 `normalize_specifier(referrer, specifier)`。所以那条规则从 `quickjs-cli/src/modules.rs`
搬到了 `js_parse::normalize_specifier`，由 loader、bundler、以及"没装 loader 时"的运行时三处
共用——三份实现会漂移，而漂移的症状是"产物带着一个模块却报 could not load module filename"。
搬的时候对着参考测了七种拼写（`./a.js`、`../a.js`、`../../a.js`、`a.js`、`/abs/a.js`、
`././a.js`、`../../../a.js`），包括"`..` 抵到只剩 `.`/`..` 就不再fold"这条怪规则。

**没有 loader 的运行时**：产物里没有文件系统，也就不装 loader。`load_module` 在这种情况下用
同一条文本规则解析，然后查注册表；查不到就报 `could not load module filename '<name>'`——参考
对"文件不存在"就是这么说的，比 `InternalError: no module loader is installed` 有用得多
（后者说的是宿主配置，不是用户的问题）。

**一处我们比参考做得多**：数据模块。参考的 `qjsc` 会把带 `type: "json"` 的依赖当作 dummy C
模块发出去，但产物运行时仍会报 `could not load module filename 'data.json'`（实测）。我们把
文件字节留在包里、启动时 `register_data_module`，于是 `qjs -m` 与产物行为一致。这是有意的
偏离，方向是"能用"。

**一处我们保留参考的坑，但会说出来**：`-D ./dep.js` 注册的名字是字面的 `./dep.js`，而
`import("./dep.js")` 从 `main.js` 解析出的是 `dep.js`。参考在这里静默地运行期失败；我们在
构建时打一条 warning，指出应该写 `-D dep.js`。改语义（双注册）会掩盖真正的名字错误。

---

## 5. BJSON 为什么不在这里

需求文档 FR-7 把 `write_object`/`read_object` 与 BJSON 写在同一行，容易读成"BJSON 属于 AOT"。
实测不是：

- 参考里 BJSON 的测试是 `tests/test_bjson.js`，第一行 `import * as bjson from "./bjson.so"`；
  `bjson.so` 由 **`tests/bjson.c`** 编译而来，用的是 C API（`JS_WriteObject(ctx, &len, val, flag)`）。
- 参考的 `std` 模块导出表里**没有** bjson。实测列表：
  `exit gc evalScript loadScript getenv setenv unsetenv getenviron urlGet loadFile strerror
  parseExtJSON open popen fdopen tmpfile puts printf sprintf Error`。

也就是说 BJSON 是"JS 值 ⇄ 二进制"的 **C API 能力**，它的验收对象是 M15（`examples/*.c`、
`tests/bjson.c` 链接后运行一致）。把它放进 M11 会让 AOT 的验收押在 M15 之前，而 AOT 根本
不需要它。**划归 M15，M11 只做字节码序列化。**

---

## 6. 已知缺口（这一轮不做，写在这里而不是藏着）

- **`Function.prototype.toString` 对用户函数报 `[native code]`**：`Function::source` 从来没有
  人填。序列化格式现在已经能带源码（`--keep-source` 会让 blob 变大且能 grep 到），但
  `toString` 不读它——要么按函数记录源码区间，要么继续留着这个缺口。README 的缺口表里一直
  列着它。
- **产物没有 `std`/`os` 与事件循环**：参考靠把 `quickjs-libc` 链进产物（`-M`）并调
  `js_std_loop`；我们的宿主层是独立的、`publish = false` 的 crate（`tokio`/`rustix`），产物
  暂时拼不进去。摸到 `os.setTimeout` 的脚本会**响亮失败**，不会静默丢定时器。
- **模块**：见 §4。
- **`--memory-limit`/`--stack-size`**：仍是 M12。

---

## 7. 验收清单

- [x] `serialize` 带 `filename`/`source`/`module`，version 9，旧 blob 响亮失败
- [x] `Context::eval_bytecode`：脚本与模块两条路，未捕获拒绝与错误映射复用现有形状
- [x] `quickjs-pure/tests/bytecode.rs`：6 组"源码 vs blob"逐字节相同
- [x] `quickjs-aot` + bin `qjsc`：`-c`/`-e`/默认/`-N`/`-o`/`-s`/`--keep-source`，`-m` 与
      `-x`/`-M`/`-D` 响亮报错
- [x] `quickjs-aot/tests/cli.rs`：7 组选项面
- [x] `quickjs-cli/tests/aot.rs`：6 组整进程对拍（stdout/stderr/退出码）
- [x] M11d：模块 AOT（`-m` 打包整张图、`-D` 额外模块、`register_module`/`register_data_module`）
- [x] `quickjs-cli/tests/aot.rs` 模块侧 4 组：基本导入、环、数据模块、`-D` 动态 import
- [x] `quickjs-aot/tests/cli.rs`：`-m` 打包出两个 blob、`-D` 对脚本入口生效、`-D` 名字不匹配
      的 warning、`-M`（C 模块）明确拒绝
- [x] `quickjs-pure/tests/bytecode.rs`：无 loader 时按名字找到注册模块、数据模块、缺失模块
      的报错文案
