# Handoff

交接文档。**读完这一页应当能直接接着做，不需要翻会话记录，也不需要翻别的文档。**

- 仓库：**`/home/q/space/research/quickjs-rs`**（Linux 这台就是当前开发机）
- 上一台是 macOS（写作 `/Users/q/...`），那台的分母与这台一致，见 §3.3。
  `cd` 进去之后一切命令行都相对仓库根，见 §5
- 分支：`main`，直接提交，不走 PR
- **HEAD：v0.17.48**（`test/language` **23740/23740，0 失败**；`test/built-ins` 18351/18351）
- 工作树：干净
- 远端：`gh` = `git@github.com:qiuzhanghua/quickjs-rs.git`

> 这份文档曾经有两份：根目录这份（当前状态）和 `docs/handoff.md`（停在 v0.14 的历史版）。
> 两份并存本身就是坑——接手者按 README 的指引读到的是**旧的那份**，在里面找一个根本不
> 存在的章节号。已在 v0.16.9 合并，`docs/handoff.md` 删除。**不要再建第二份。**

---

## 1. 项目与本轮目标

纯 Rust 重写的 QuickJS。工作区六个 crate，主 crate 是 `crates/quickjs-pure`（lib 名 `quickjs`）。

本轮的目标一直是同一句话：**按失败签名聚类持续修 test262 失败用例**，每轮修完 → 全量实测 →
`./scripts/check.sh` → CHANGELOG + 版本号 → 发布。用户明确说过"不用问，继续做"。

**每轮都必须真的发布**（push + tag + GitHub release + crates.io 六个 crate）。曾经有过
"提交了但忘了发"的情况，用户会问。

## 2. 当前数字（已实测，非估算）

两个套件分开报，**从不相加**：

| | `test/built-ins`（标准库） | `test/language`（语言本身） |
|---|---|---|
| 用例总数 | 23896 | 23832 |
| **可运行中通过** | **18351（100%）** | **23740（100%）** |
| 可运行中失败 | **0** | **0** |
| 跳过 | 5545 | 92 |

```bash
# 两个数字的来源（都要跑，别只跑一个）
./target/release/test262 --root $T262 --dir test/built-ins  --show-failures 0 --outcomes /tmp/bi.txt
./target/release/test262 --root $T262 --dir test/language   --show-failures 0 --outcomes /tmp/la.txt
```

`test/built-ins` 从 v0.17.15 起一直是 100%，**任何一轮都不能把它弄红**。真值校验器是
`scripts/verify-claims.py`，它拿 README 里发布的数字与这两个 gz 基线对账。

### 最近四轮

| 版本 | `test/language` | 逐用例 | 病根 |
|---|---|---|---|
| v0.17.44 | **23740（100%）** | +59 / −0 | `import.meta` 每模块一个、生成器方法保留 `prototype`、`with` 的绑定与 `this`、`PutValue` 之前的一步、模块图两趟 |
| v0.17.45 | 23740 | ±0 | 不是语义：`-T`/`--trace` 从"解析了从来没读过"变成真的跟踪分配 |
| v0.17.46 | 23740 | ±0 | 不是语义：NFR-2 ③ 报的两条回归（`array:push` 2×、`object:allocate` 1.5×） |
| v0.17.47 | 23740 | ±0 | 不是语义：`object:allocate` 剩下的 13% —— 属性内联缓存的 own 候选不再需要接收者身份（0.16× → 0.30×） |
| v0.17.48 | 23740 | ±0 | **是语义**：`qjs --dump-bytecode`（NFR-9 收尾）；它当天抓到 `catch` 块没重置完成值——`eval("try{1;throw 2}catch(e){}")` 答 1 |

**`test/language` 已经没有失败用例了**（v0.17.44 起；v0.17.45–47 三轮都是性能/工具，
语义一行没动，两个套件的数字与逐用例结论都没变）。剩下的 92 条跳过都各有理由（见
`CHANGELOG` 的 v0.17.44 段和 `docs/test262-status.md` 的跳过表），其中 5 条是 v0.17.44
新记进去的：4 条正则
字面量里的孤立代理项（源码在引擎里是 `&str`）、1 条 `import source` 提案语法（参考实现
同样拒绝，没有 oracle）。

> **下一轮该做什么，不再是"按失败签名聚类"了** —— 分母里没有失败可聚。可选的方向：
> ① 把那 5 条跳过变成真通过（前者要动整个 lexer 的字符串表示，后者要等提案）；
> ② 转向 `test/staging`、`test/intl402` 或真实语料；③ `docs/requirements.md` 的 NFR-2
> （性能）仍是已记录缺口，`bench.sh --assert` 会打出来。**不要**为了凑数去放宽跳过判据。

## 3. 下一块的优先级

**分母里没有失败可聚了**——`test/language` 23740/23740。所以这一节从「修什么」变成
「还能往哪儿走」，以及「哪些东西不许动」。

### 3.1 已知缺口（都在跳过表里，不是 bug）

| 缺口 | 条数 | 真因 | 要动什么 |
|---|---|---|---|
| 正则字面量里的孤立代理项 | 4 | eval 源码在引擎里是 `&str`，孤立代理项只能写成 `\uXXXX`；而 `RegExp.source` 报告「照写的样子」 | lexer / `Program` 的源码类型（wtf8 化），影响面大 |
| `import source x from "m"` | 1 | 提案语法，参考实现同样拒绝 | 等提案，或先实现 source-phase 模块 |
| `Temporal` | 4624 | 整个命名空间没有 | 单独的大工程 |
| `Atomics` / `SharedArrayBuffer` | 487 | 单线程、无共享内存 | 需要线程模型 |
| `$262.createRealm` 等 runner 能力 | 22+ | 单 realm | host 层 |

### 3.2 明确不要做的两件事

1. **不要放宽跳过判据去凑 100%。** `unsupported_reason` 里每一条都是**量过**的：把一个
   我们其实支持的 feature 放进 `MISSING_FEATURES`，会把真实失败藏起来
   （`docs/test262-status.md` §4.43 记着两次这样的错误：`await-dictionary` 与
   `uint8array-base64`，共 159 条通过被埋掉）。
2. **不要为了动数字去改分母。** 这版 `test/language` 的分母从 23745 变成 23740，是因为
   5 条从 FAIL 移到 SKIP，理由逐条写在 `CHANGELOG` 的 v0.17.44 段。**分母变小 + 通过率
   变高本身不是证据**；能作证的是逐用例差分（`+59 / −0`，用 `--outcomes` 做集合差分）。

### 3.3 还可以量的东西

* `test/staging`、`test/intl402`、`test/built-ins/Temporal`（后者现在整体跳过）。
* `scripts/realworld.sh` 与 `oracle/quickjs-master/tests/*.js`：这版顺手修掉了上游语料里的
  三条（`test_closure2`、`test_eval`、`test_function_expr_name`），现在是 **91/97、零
  known gap**——除了参考实现自己失败的那 6 条之外没有差异。
* NFR-2（性能）仍是已记录缺口，见 `docs/requirements.md` §4，`bench.sh --assert` 会打出来。

## 4. 方法：本轮真正有效的两件事

### 4.1 按失败签名聚类，而不是按目录修

最好的例子是 `Set` 的七个方法：31 条失败的签名看着毫不相干（"should not call `keys`"、
结果顺序不对、"`has` 不该被调用"），其实是同一个结构的两个侧面。按目录逐个法子看会
看成 31 个独立的 bug。

同样的模式重复出现了七次：

- `own_keys()` 只返回字符串键 → `freeze`/`seal`/`isFrozen`/`isSealed` **四个函数**同时错
- `%ThrowTypeError%` 没有唯一入口 → 13 条用例全靠那一行 `arguments.callee`
- `GetSetRecord` 不校验 `size` → 七个方法各挂一条 `size-is-a-number`
- `padded_elements` 读密集向量 → `reverse`/`splice`/`sort` 一起错
- **读内部槽代替规范操作** → 八处，见 `docs/test262-status.md` §4.53
- **先对两边跑 `ToPrimitive`、再各自 `ToNumeric`** → 11 个目录的 `order-of-evaluation`
  同时错（v0.17.41）。而它错的方式不是"多跑了一次"，是**答错了哪一个异常**
- **同一条 IEEE 754 规则写了两遍、只修了一遍** → `Math.pow` 修了 `(-1)**Infinity` 而
  `**` 没修（v0.17.41）。规范原文是 "the result of `base ** exponent`"，本来就只能有一个
  实现；**看到两个调用点各自 `powf`，就该把它们并成一个函数**

### 4.2 用 oracle 穷举差分，不要猜规范

`oracle/quickjs-master/qjs` 是参考实现。写到 `.tmp/probe.js`，两个引擎各跑一遍，`diff`。

本轮靠这个确定了三件靠读规范容易搞错的事：

1. **`v` 模式的保留标点集合**——穷举 `[XX]` 对全部标点，
   确认是 `! % * + , . : ; < = > ? @ \` ~ # $ ^`，**不含** `&`/`-`/`_`。
   还发现 `[^^]` 是合法的那是因为它是「取反 + 一个 `^`」，真正的探针是 `[a^^]`。
2. **`Iterator` 关闭的调用次数**——`mapper-throws` 要 `returnCalls === 1`，
   `completed-after-abrupt-completion` 要 `retCalls === 0`。
3. **`source` 的转义规则**——只转义 `/`、`\n`、`\r` 三个，其余原样（含非 ASCII）。

## 5. 换机器接手：不在 git 里、必须在本机重建的东西

**接手第一件事就是这个，不是读代码。**

### 5.0 这次换到 Linux：和 macOS 的四处差别

| 差别 | 在 Linux 上会怎样 | 要做什么 |
|---|---|---|
| **C ABI 门禁** | macOS 上 `m15-capi.sh` 的四个模式**全部 SKIPPED**（它要 ELF：`libquickjs.so`、`nm -D`、`-rdynamic`）；Linux 上**会真跑** | 这是好事，但意味着 `check.sh` 第一次可能报出 macOS 上从没验过的错。**先单独跑** `./scripts/m15-capi.sh`、`--exports`、`--embed`，再跑整套 |
| **`ulimit -v`** | macOS 上**静默失效**，所以 `Array/S15.4_A1.1_T10` 那条一直 PASS；Linux 上真的生效 | v0.17.41 起两个平台不再有差（那条用例的真因已修，见 §3.3）。但差分仍请**逐用例**比对，别直接比通过数 |
| **性能基线** | `bench.sh --assert` 读的是 `docs/m12-plan.md` 里**最后一个** `<!-- nfr2-baseline -->` 表 | 换了机器必须重测并在 `docs/m12-plan.md` 追加一张新表。沿用 macOS 的记录值 → 闸门永远红或永远绿 |
| **test262 checkout** | `/tmp` 会被清空（这台 Linux 上曾经整块消失，clone 回来时大了 3 条） | 重新 clone 后 `git rev-parse --short HEAD` 必须仍是 `380d42b7`，否则数字不可比。`test262.sh` 会打印这句 |

### 5.1 不在 git 里、必须重建的东西

| 东西 | 大小 | 怎么来 | 没有会怎样 |
|---|---|---|---|
| `oracle/quickjs-master/` | ~31M | `./scripts/setup-oracle.sh`（网络一次 + C 工具链） | `lang-diff.py`、`realworld.sh`、`bench.sh` 全部只打印 **SKIPPED 而不是失败**——所有"与参考实现逐字节一致""0.11×–0.47×"的说法在那台机器上都**无法验证** |
| test262 checkout | ~200M | `git clone --depth 1 --filter=blob:none --sparse https://github.com/tc39/test262` 后 `git sparse-checkout set test/built-ins test/language` | 全量数字无从谈起。默认路径是 `/tmp/tc39-test262`，可用 `TEST262_ROOT=` 覆盖 |
| `target/` | ~17G | `cargo build --release` | 只是慢；`bench.sh` 需要 `--release` |

oracle 是**参考实现的构建产物**，不是 vendored 源码，所以 `.gitignore` 把它挡在外面。这是
有意为之，但它意味着**新机器上第一次 `check.sh` 之前必须先跑 `setup-oracle.sh`**，否则门禁会
"通过"得毫无意义——那是最容易被接管者忽略的一条。

一套开箱动作：

```sh
git clone git@github.com:qiuzhanghua/quickjs-rs.git
cd quickjs-rs
git log --oneline -1              # 应当是 v0.17.48

# test262：Linux 上要自己 clone（macOS 那台在 /tmp/test262-380d42b7）
git clone --depth 1 --filter=blob:none --sparse \
    https://github.com/tc39/test262 /tmp/test262
git -C /tmp/test262 sparse-checkout set harness test/built-ins test/language
git -C /tmp/test262 checkout 380d42b7     # 基线钉在这个提交上，否则分母会漂

./scripts/setup-oracle.sh         # 必需，且需要网络一次 + C 工具链
cargo build --release             # 全工作区，不只是 -p quickjs-cli

# Linux 上这四步真跑（macOS 上跳过），先单独验
./scripts/m15-capi.sh && ./scripts/m15-capi.sh --exports && \
    ./scripts/m15-capi.sh --embed && ./scripts/m15-capi.sh --header

./scripts/check.sh                # 提交前的门禁，全绿就说明接手正确
./scripts/bench.sh --assert       # NFR-2 ③；换了机器先按 §5.0 重测基线
```

`T262=/tmp/test262` 之后所有 test262 命令用它作 `--root`。全套跑一遍约 10 分钟。

`check.sh` 会跑 fmt + clippy `-D warnings` + 全部测试 + 上游差分 + NFR-6/NFR-7 断言 +
bench checksum + `verify-claims`，**退出码 0 且最后一行是**：

```
all 30 published numbers match what the suites measure
```

**但"退码 0"里有一部分是 SKIPPED，而且它在不同的机器上是不同的四步。** `m15-capi.sh` 的
四个模式（`--abi` / 三个驱动 / `--exports` / `--embed`）依赖 ELF 的四个东西
（`libquickjs.so`、`nm -D`、`-rdynamic`、`.so` 原生模块），所以在 macOS 上它们**全部跳过**，
在 Linux 上才真跑。此前没有这道平台判断，macOS 上 `check.sh` 直接死在
`m15-capi: no libquickjs.so in target/debug`（`cargo build` 是成功的，产物叫 `.dylib`）——
也就是说这台机器的门禁在 2026-12-02 之前一直不是绿的，只是没人在这台机器上跑过。
C ABI 的 211 个符号现在**只在 CI 的 ubuntu 任务里被检查**（`.github/workflows/ci.yml`）。

`bench.sh --assert` 是**另一条命令**，因为它测量的墙钟不进 `check.sh`（共享机器上的时间阈值
按构造就是 flaky，而 flaky 的门禁会被关掉）。它的输出里要找的是这一行：

```
no case fell below its recorded value (NFR-2 3)
```

而它**同时**会打：

```
NFR-2 1/2 not met yet — that is the project's current distance from the target,
not a regression in this change.
```

**这句是预期的，不是接手失败**：NFR-2 ①（每用例 ≥0.15×）和 ②（离散度）现在确实没达标
（指纹 C 上 0.10×–0.58×）。这已经记成**已知缺口**而不是待办，权威记录在
[`docs/requirements.md`](docs/requirements.md) §4 "NFR-2 的已知缺口"：判据**不下调**，
但依据自耗采样写明"剩下的路走不通"。

**不要**为了把它变绿而调低 0.15×、放宽容差、或再叠一轮 1% 的改动假装在逼近。
**基线是分机器的**：`docs/m12-plan.md` 里有三张表，`--assert` 与 `verify-claims` 都读
**最后一个** `<!-- nfr2-baseline -->` 标记之后的行。换到第四种机器必须重测并新增一张表——
沿用别台机器的记录值，闸门会永远通过（或永远红），两种都和没有闸门一样。

## 6. 踩过的坑（下次别再踩）

### 6.1 规范里方向相反的两条规则

这是本轮唯一两处我**第一次都写错了**的地方，两次都是"以为一条规则"：

**`Iterator` 的关闭**：

- 第一版把回调抛错和源 `next` 抛错都当"已完成"→ 6 条回归
- 第二版都转发 → 另一批失败
- 最终：`step_source`（源抛错时置 `DONE`）与 `helper_next`（回调抛错时调 `close_helper`）
  **互斥分工**

**`Iterator` 的计数参数**（`take`/`drop`/`chunks`/`windows`）：

| 输入 | `ToIntegerOrInfinity` | 规范要求 |
|---|---|---|
| `NaN` | `0`（接受） | **`RangeError`** |
| `undefined` | `NaN`→`0`（接受） | **`RangeError`** |
| `Infinity` | `+∞` | **接受**（无上限） |

三处都不对。`is_nan()` 要单独判，上界只对**有限**值生效。

### 6.2 `close_helper` 自己会置 `DONE`

调用它之前先置 `DONE = true`，它就立刻短路返回，源永远收不到 `return`。
`mapper-throws` 因此答 0 次而不是 1 次。

### 6.3 clippy 会拦下测试跑通后的代码

`check.sh` 是 `-D warnings`。被拦过的几类：

- `let _ = write_hidden(...)` → `clippy::let_unit_value`
- `interp.new_native(&format!(...))` → `clippy::needless_borrows_for_generic_args`
- `return Ok(f()?)` → `clippy::needless_question_mark`
- 文档注释后留空行 → `empty_line_after_doc_comments`

### 6.4 发版门禁 `check-versions.py`

`crates/quickjs-capi/Cargo.toml` 里的 path 依赖曾经停在 `0.16.1`，而 `^0.16.1` 被已发布的
`0.16.2` 满足 → tarball 用旧 pure 编译 → 报 `no field named descriptor_fields`。
现在 `check.sh` 里有 `scripts/check-versions.py` 专门拦这个。

### 6.5 语义类的坑（都是"答错"而不是"崩溃"，这是最贵的类型）

| 坑 | 症状 | 教训 |
|---|---|---|
| `peek` 用 `ptr.read()` 按位复制 | 同一个 `Gc` 两个所有者 → `NaN` | 裸指针操作数栈我试了两次，两次都在几分钟内写出答错的代码（`docs/nfr-6-discussion.md` §2） |
| 寄存器 `sp` 与 `Vec::len` 不一致 | `dispatch:arith` 答 3（应为 15000006） | 同上 |
| 复用缓冲忘 `clear` | 池里含 GC 根 → `FinalizationRegistry` 永不触发 | 池化必须清空，测试抓到了 |
| 全局缓存短路问 `frame().local_vars` | 漏掉 `ClosureEnv` 的 eval 变量 → `test_with` 报 `ReferenceError` | 必须走 `visible_local_vars()` |
| `append_in_place` 用 `utf16_len()` 查上限 | 扁平串全文扫描 → 149ms 变 **16.6s** | 就地追加后字符串一直扁平，长度检查要用 O(1) 的字节数 |
| `x += "a"` 的两个条件写成一条 `if let` 链 | 模式不匹配时值已被取走丢弃 → `"undefineda"` | `take_loc` 单独做，每条不追加的路径都把值放回 |
| `bench.sh` 的"记录值"读到文件里**第一张**表 | 回归检测对所有用例都通过 | 一个永远绿的检查比没有检查更糟（`<!-- nfr2-baseline -->` 标记定位） |
| 整模块 / 整文件的 `#![cfg(unix)]` | 缺口不会报错，只会**消失**：`lib.rs` 的 `#[cfg(unix)] pub mod os` 让「Windows 少了什么」看不见（M16 拖了两个发布），`std_file.rs` 的 `#![cfg(unix)]` 让 `std.tmpfile`/`getline` 在 Windows 上零覆盖 | `cfg` 要按**被测的那一件东西**放：函数级、测试级，不是文件级、模块级 |
| `Property::with_attributes(v, writable, enumerable)` | 它把 `configurable` 绑在 `writable` 上 → 要 `{w:false,c:true}` 的地方全成 `{w:false,c:false}` | 那个 helper 在批次 C/D 里错了**四次**（两个 `constructor`、动态函数的 `name`、`Date` 的 `@@toPrimitive`）。要 `configurable` 独立就用 `name_or_length` 或 `configurable_only` |
| 读内部槽代替规范操作 | 在普通对象上答案一模一样，差别只在代理 / 用户 getter / 包装对象 | `LengthOfArrayLike`、`IsArray`、`ToObject`、`[[GetPrototypeOf]]` 都是**能跑脚本的**，八处栽在这上面（`docs/test262-status.md` §4.53） |

### 6.5b 这几轮新踩的坑（v0.17.38–v0.17.41）

**（1）"提交了"不等于"发布了"。** v0.17.38 的 commit 落在本地，push / tag / release /
crates.io 一步都没做，用户直接问"v0.17.38 又没发？"。**每轮的最后一步必须是
`./scripts/release.sh`**，它会在 preflight 里检查"有 commit 没 push"并**拒绝往下走**——
所以顺序只能是 commit → `git push gh main` → `release.sh`。`release.sh` 可从任意中断点重跑。

**（2）`Option<Option<T>>` 的 `is_some()` 永远为真。** `eval_caller` 是
`Option<Option<usize>>`，外层 `Some` 只表示"字段被写过"。问 `is_some()` 判断"有没有调用者"
会恒真，必须 `.flatten()`。v0.17.37 踩过，v0.17.39 改模块求值时差点再踩。

**（3）作用域查找的"兜底分支"必须筛作用域。** `resolve_slot` 有四段分支，最后那段按名字
扫整个 `vars` 而**没筛作用域**，于是任何块里的 `let` 都成了外层可见（v0.17.40）。教训不是
"这条写错了"，而是**"按名字找绑定"这个动作本身**在任何地方都要带上作用域条件——同一个文件
里 `declare_var` 也犯了同一族的错（把块级 `let` 当成"已声明"）。

**（4）规范里"退回外层再求值"这种修饰往往是把规范读反了。** heritage 那一处，实现里写着
"The heritage clause is evaluated outside the class's own scope"，理由是"它不该看见类名"。
规范的真实做法是**留在 classEnv 里**——绑定此时在死区，直接读照样抛，但闭包能捕获它。两句
话都"说得通"，差别只在测试能看见哪一种。**看到"我们为了让 X 看不见 Y 而退回了 Z"这种注释，
就要去核对步骤号。**

**（5）`gather`/`ready` 这类遍历的停止条件，两个函数常常不一样。**
`GatherAsynchronousTransitiveDependencies` 只停 `~evaluating~` 和 `IsModuleSCCEvaluated`，
`ReadyForSyncExecution` 还要停 `~evaluating-async~`。把两条写成一个辅助函数会同时错两处
（v0.17.39 实际发生了）。**同名遍历要各写各的，注释里写清"另一处为什么不一样"。**

**（6）一个常量同时被"资源上限"和"快路径"两种职责用到时，只顾一头就会两处都坏。**
`ARRAY_ELEMENT_LIMIT` 既是稀疏存储的**守卫**（越过它就写属性表），也是稠密写入的**预算**
（它以下都是一次 `Vec` 写入）。v0.17.41 把它从 `2^26` 收到 `2^22` 是为了满足
"小于 runner 的 512 MiB 地址空间"这一个约束，结果把 `fill` 的 5900 万次写入推出了快路径：
属性表**不计入堆**（所以 `--memory-limit` 看不见它增长），而 `fill` 是纯 Rust 循环
（所以每指令的 `check_memory` 一次也不跑）——两条机制同时失效，1.2 秒的 OOM 变成卡死。
最终取 `2^24`（256 MiB，上限的一半），**同时**给 `fill` 的循环补 `check_memory_limit()`。
**看到 `pub const XXX_LIMIT` 这样的名字，先问它有几个职责。**

**（7）"某台机器上少一条"是缺陷，不是环境差异。**
`Array/S15.4_A1.1_T10` 被当成"macOS 恒比 Linux 多 1 条"记了好几版，理由是 `ulimit -v`
在 macOS 上静默失效。这个解释**每一句都对**，但它把读者的注意力从"为什么一个合法程序
要 1 GiB"上移开了。真因是守卫常量比它保护的进程上限还大。两个 bug（守卫太大、
限制没生效）互相掩盖，看起来就像一条无害的平台差异。**任何"平台差异"的记录，都要配一句
"这为什么不是 bug"，否则它就是一张写好的免死金牌。**

### 6.6 事故：`scripts/publish.sh` 删掉了 Rust 工具链（2026-12-02）

**症状**：跑完 `./scripts/publish.sh` 之后 `cargo: command not found`，`rustc` 也没了，
`CARGO_HOME` 整个目录消失。已构建的 `target/release/qjs` 还在（所以引擎本身没坏），
但任何新代码都无法编译。

**根因**是两行单独看都没问题的代码凑在一起：

```sh
clean_cargo_home() {
    home="${CARGO_HOME:-$HOME/.cargo}"
    if [[ ! -f "$home/config.toml" ]] || ! grep -q '^\[source\.crates-io\]' "$home/config.toml"; then
        printf '%s' "$home"        # ← 干净时返回**调用者的真实 CARGO_HOME**
        return
    fi
    ...
}

PUBLISH_HOME=$(clean_cargo_home)
trap 'rm -rf "$PUBLISH_HOME"' EXIT   # ← 无条件删掉那个返回值
```

这个函数有两条返回路径：`CARGO_HOME` 干净时返回调用者自己的目录，需要清理时返回
`target/publish-home` 的副本。而 trap **不看是哪种**，退出时一律 `rm -rf`。

**最坑的地方是它看起来完全成功**：`== metadata` 阶段把所有 crate 的版本号都正确打印了，
`== package` 才开始调 cargo —— 而目录是在 `EXIT` 被删的，也就是所有输出之后。所以屏幕上
没有一行错误，退出码也是 0。

**修法**：`clean_cargo_home` 返回**两行**（目录 + `caller`/`scratch`），只有 `scratch` 才注册
trap；再加一条纵深防御：标着 `scratch` 但不在本仓库 `target/` 下就拒绝。四条分支现在都有
测试。

**三条教训**：

1. **`$(...)` 的返回值如果会被 `rm -rf`，它必须携带"我是谁创建的"。** 一个函数有两条返回
   路径、其中一条指向用户资产时，调用者不能只用"值"，还要用"来源"。
2. **退出码 0 + 输出全对，不等于没有破坏。** 这次的删除发生在 `EXIT` trap 里，晚于所有
   输出。验收要检查**副作用**（工具链还在吗），不能只看日志。
3. **`edit_file` 会丢掉文件的可执行位。** `scripts/publish.sh` 改完变成 `100644`，
   `./scripts/publish.sh` 直接 `权限不够`。改脚本后必须 `git diff --summary` 看 mode，
   用 `chmod +x` 补回来——`git ls-tree HEAD` 里是 `100755`。

### 6.5f v0.17.48：工具当天就还本了

**一个"只是调试用"的开关，接完第一个下午就抓到一条真 bug。** 有了 `--dump-bytecode` 之后做的
第一件事是拿它和 `qjsc-dump` 比同一份源码，于是看见参考实现在**进入 `catch` 块时**多两条指令
（`undefined; put_loc0 <ret>`）：`set_eval_ret_undefined` 对 `try` 块和 `catch` 块都调，我们只
在 `try` 块上调。后果不是一个不一样的布局，是一个**答错**：`eval("try { 1; throw 2 } catch (e)
{ }")` 答 `1`，参考答 `undefined` —— `try` 块抛之前留下的完成值泄漏到了整个语句上。

**为什么两个套件 100% 也没发现**：test262 没有这条；而"和参考逐用例比 PASS/FAIL"这种差分，
对一个**答错但不抛**的用例毫无办法（两边都 PASS）。能发现的只有"把中间产物摆在一起看"。
这条经历过三次同类（§6.5 的表里"语义类的坑：都是答错而不是崩溃"），这是第四次，**而这次是
工具发现的，不是人想到的** —— 所以工具不是锦上添花。

**踩到的两个坑**：

1. **`Interp::execute` 之外，另一处"体积预算"是隐藏局部变量的名字**。参考把顶层 `finally` 保存
   完成值的局部也叫 `<ret>`，我们的叫 `<finally.ret>`；指令一模一样，dump 里就是一行差异。
   想"对齐"就得让两个局部同名，而 `completion_slot()` 是**按名字**找 `<ret>` 的——改名会让它
   找到错的那个。**判断一条差异该不该修，看它是不是可观察的**：名字不可观察（dump 之外没人
   看得见），所以记进 `docs/compatibility.md` 就够了，不进代码。
2. **给 `bench.sh` 之外的脚本加断言，先看它会不会让 SKIPPED 变成静默通过**。这一轮新写的 CLI
   测试里有一条要与 `qjsc-dump` 逐字节比：`qjsc-dump` 不在时它 `eprintln!("skipping…")` 然后
   返回——和其它差分测试一致，但**这意味着"dump 与参考一致"这句话在没有 oracle 的机器上
   无人验证**。要么装 oracle，要么知道自己在看一条 SKIPPED。

### 6.5e v0.17.47 新踩的三个（都是性能类的"答对但慢"，最难发现）

**（1）"这个缓存项会不会被校验"和"这个缓存项还准不准"是两个问题。** 属性缓存改成
own/inherited 两种候选后，重记时"旧候选存在就留着"看起来无懈可击——两个候选都会被校验，
留着只可能把未命中变成命中。但 inherited 候选绑的是**某一次接收者**：
`for (k…){ var a = []; for(…) a.push(1) }` 里每轮换一个数组，候选永远指向上一轮的数组，
于是既命中不了、也永远不重记 → 6M 次 push 走 6M 次链，指令数 +35%。判据必须是
「候选指向的**是不是这个**接收者」。**单数组的 `array:push` 完全正常**——探针里必须有
"多轮新建接收者"这一维，否则这个 bug 一生都看不见。

**（2）`Interp::execute` 的体积是共享预算，不是某个用例的私事。** `fast_field_get` 内联进
那个巨型 `match` 后，`array:push` 185 ms、`global:write` 508 ms；`#[inline(never)]` 后
174 / 490 ——而 `global:write` **一次属性读都不做**。指令数不变、周期数变，是前端/布局。
所以：**看到"某个不相干的用例也慢了 3–6%"，先怀疑循环体变大**，量指令数（`perf stat -e
instructions`）来区分"多做了事"和"排得不好"。反过来说，`#[inline(never)]` 这类标注要有
测量支撑，别凭感觉加。

**（3）1 ms 的时钟不是只影响小数字，它会让闸门自己发疯。** `string:concat` 17 ms 对参考
9–11，一次 tick 就是 6%，比值在 0.50–0.68 之间摆，`--assert` 的 ③ 于是报过它 REGRESSED。
`bench.sh` 现在把**同一个 run 重复到较快那台也过 50 ms** 再相加。**不要改成加大迭代数**：
`string:concat` 迭代数 ×16 变成 10 MB 字符串的内存测试，读数 0.93 ——那是另一种测法，而且
是偏袒我们的那种。"测量方法变了"和"代码变快了"必须分开写（`call:recursion` 0.09 → 0.10 就是
前者）。

### 6.5d v0.17.44 新踩的四个

**（1）一个 setter 只该做它名字说的事——第二次。** v0.17.43 已经记过
`set_home_object` 顺手清 `[[Construct]]`/删 `prototype` 的坑。这版又栽在同一条的**反面**：
`MakeMethod` 确实会删 `prototype`，但**生成器函数**的 `prototype` 是 §27.3.3 给的，
`MakeMethod` 不收回。判据要写成「这一种函数有没有 `prototype`」，不能写成「它是不是方法」。

**（2）「隐藏局部」这个名字不足以让它免于 guard。** 编译器自己的局部叫 `<with2>`、
`<rest_exclude>` 之类，源码写不出来，于是 `with` 的对象永远不可能拥有它们——但
`visible_with_names` 只豁免了当时登记在 `with_names` 里的那几个，其余照样每次访问都发一条
`with_has_var`。**对一个 store 来说这不只是浪费**：它会在日志里留下一条假的
`binding::<with2>`。规则应该是「名字里带 `<…>` ⇒ 编译器自有 ⇒ 永不 guard」。

**（3）依赖「栈上先后」的补丁，写完要立刻看反汇编。** 这版三次踩在同一件事上：
① 两条分支共用一个 `nip` 会吃掉 `{ [x ??= 1]: 2 }` 的值；② `using_dispose_async` 把
error state 弹出来又压回去，同步 disposer 抛错时连"待处理回调"标记一起丢了，于是
`SuppressedError` 的嵌套少一层；③ 解构的 pin 放错位置，`has` 探针跑在属性名求值之前。
三次都不是逻辑写错，而是**栈的形状与语句的先后不是一回事**。`cargo run --example dump`
（这版临时加又删掉的工具）比读代码快一个数量级——它该常驻。

**（4）一个函数一个环境、一个模块一个 `import.meta`。** 把 `import.meta` 做成模块体上的
隐藏绑定是对的，但必须声明在**模块体那一层**（`stack[0]`）。方法是独立编译的
`CompiledFunction`，在它里面 `declare_module_var` 会得到一份宿主永远不填的闭包变量，
于是每个方法看到的都是死区。**"声明在哪个帧"和"谁在读"是两个问题。**

### 6.5c v0.17.43 新踩的三个

**（1）"把函数标记成方法"不是可以借用的动作。** 构造函数要 `[[HomeObject]]`，而唯一写这个字段
的入口 `JsObject::set_home_object` 顺手做了另外两件事：清 `[[Construct]]`、删掉 `prototype`——
因为对方法来说那正是"成为方法"的时刻。直接复用让 `new C` 变成 `TypeError`，一次 2229 条
（`statements/class` 全红）。**一个 setter 名字里只有"设置"，却承担了状态迁移时，要用它之前
先读它做了什么。** 新加的是 `set_constructor_home_object`，只写字段。

**（2）"提前建立环境"要按"谁有这个环境"筛。** 参数列表里的直接 `eval` 需要一个提前存在的
`LocalVars`，于是按 `has_parameter_expressions && eval_sites 在 body_start 之前` 建。箭头函数
也满足这两个条件——但箭头**没有自己的变量环境**，它的 `var` 属于外层。给它建了一份空记录，
正好把外层那份**挡住**，`eval("var c = 1")`（参数里）与 `eval("c")`（箭头默认值里）就断了。
参考实现自带的 `tests/test_language.js` 抓到了，test262 一条都没有。**判据要写成"这个函数有
自己的 X 吗"，而不是"它的形状看起来需要 X 吗"。**

**（3）早期错误里的"嵌套但不跨函数边界"是按<产生式位置>判的，不是按词法作用域。**
`async function f(){ function await(){} }` 是 `SyntaxError`，
`async function f(){ (function await(){}) }` 不是；`class C { static { function await(){} } }`
是，`class C { static { (function * await(await){}) } }` 不是。区别只在**声明的名字**属于外层
代码、**表达式的名字**属于它自己。第一次改把两侧都放开了，立刻红了三条回归
（`await-BindingIdentifier-nested`、`static-init-await-binding-invalid`、
`for-await-of/head-lhs-async`——最后这条还叠了"`for await` 的 lookahead 只排除 `let`"）。
**"某一类节点在某个上下文里被禁止"这类规则，先问它是哪个非终结符的早期错误。**

## 7. 文件索引

| 想知道 | 看 |
|---|---|
| 目标与非功能需求（NFR-1…12） | [`docs/requirements.md`](docs/requirements.md) |
| **test262 现在多少、差距在哪、每条修了什么** | [`docs/test262-status.md`](docs/test262-status.md)（§2 数字、§3 失败面、§4.NN 每个根因一节、§4.52 生成器、§4.53 内部槽） |
| 下一轮修什么、为什么这么排 | [`docs/plan-next.md`](docs/plan-next.md) |
| Windows 方案的每一步与验收口径 | [`docs/m16-plan.md`](docs/m16-plan.md)（方案 C；§6 第 3 条与 §9.1 是口径） |
| 宿主层缺口（`std`/`os`） | [`docs/test262-status.md`](docs/test262-status.md) §4.37 / §4.38；测试头注释见 `crates/quickjs-host/tests/` |
| `std`/`os` 怎么设计的、fd 多路为什么分层 | [`docs/m9-plan.md`](docs/m9-plan.md) |
| M12b 每一轮的账、为什么这么排 | [`docs/m12-plan.md`](docs/m12-plan.md)（§4 末是真·指纹 C 表） |
| NFR-6 该不该放开、0.5× 的障碍是什么 | [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md) |
| C ABI 层为什么必须位兼容 | [`docs/m15-plan.md`](docs/m15-plan.md) |
| 这轮改了什么 | [`CHANGELOG.md`](CHANGELOG.md) |
| 解释器 | `crates/quickjs-pure/src/interp.rs`（`run_fast` 快路、`execute_fused` 融合、`step` 慢路）。MOP 的命名空间入口搜 `trigger_deferred_namespace_for_key` |
| 指令解码与融合 | `crates/quickjs-pure/src/insn.rs` |
| 字符串/值表示 | `crates/quickjs-pure/src/value.rs`（`Wtf8`、`Bytes`、`JsString`） |
| GC 与 `Gc::get_mut` | `crates/quickjs-gc/src/lib.rs` |
| 宿主层（`std`/`os`/事件循环） | `crates/quickjs-host/src/` |
| **模块系统**（加载/link/求值/延迟命名空间/异步 TLA） | `crates/quickjs-pure/src/module.rs`——`InnerModuleEvaluation` 在文件中部，`import defer` 的触发点搜 `trigger_deferred_namespace` |
| **作用域解析**（`let` 可见性、类作用域、闭包转发） | `crates/quickjs-compile/src/compiler.rs` 的 `resolve_slot` / `declare_var`——**改作用域前先读 §6.5b（3）** |
| 模块解析 / 内建模块名 | `crates/quickjs-pure/src/module.rs`（`load_native` 钩子）、`crates/quickjs-cli/src/modules.rs` |
| 基准 | `scripts/bench/microbench.js`、`scripts/bench.sh`（`--assert` 跑回归判定） |
| 上游 C 源码（对照用） | `oracle/quickjs-master/`（`quickjs-libc.c` 的 `_WIN32` 分支是 M16 的规格） |

## 8. 常用命令

`T262` 是 test262 的根：macOS 上是 `/tmp/test262-380d42b7`，Linux 上新 clone 的按 §5 写。

```bash
export T262=/tmp/test262          # ← 换机器第一件事

# 单目录（先跑小的，快）
./target/release/test262 --root $T262 --dir test/language/import --show-failures 3

# 只要失败清单（聚类就靠这个）
./target/release/test262 --root $T262 --dir test/language \
    --show-failures 0 --outcomes /tmp/la.txt
grep '^FAIL' /tmp/la.txt | sed 's|.*test/language/||'

# 全量两个套件（各约 5 分钟）→ 差分；−regressed 必须是 0
./target/release/test262 --root $T262 --dir test/built-ins --show-failures 0 --outcomes /tmp/bi.txt
./target/release/test262 --root $T262 --dir test/language   --show-failures 0 --outcomes /tmp/la.txt

# 逐用例差分（**唯一正确的比较方式**，别比通过总数——macOS 与 Linux 差 1 条）
python3 - <<'EOF'
def load(p): return {r[1]:r[0] for r in (l.rstrip('\n').split('\t') for l in open(p) if l.strip())}
old, new = load('/tmp/la_prev.txt'), load('/tmp/la.txt')
print("回归:", [n for n in old if old[n]=='PASS' and new.get(n)!='PASS'])
print("新通过:", sum(1 for n in old if old[n]!='PASS' and new.get(n)=='PASS'))
EOF

# 门禁（fmt + clippy + tests + 6 个门禁，必须 exit 0）
./scripts/check.sh

# 性能回归（不进 check.sh：墙钟阈值在共享机器上按构造就是 flaky）
./scripts/bench.sh --assert

# 发布：一条命令做完全部四步（tag、push、GitHub release、crates.io 六个 crate）
# 前置：工作树干净、已在 main 上、**且 commit 已经 push**（否则 preflight 拒绝）
git push gh main && ./scripts/release.sh
./scripts/release.sh --dry-run         # 只打印计划，不动任何东西
```

macOS 那台的 checkout 在 `/tmp/test262-380d42b7`（不是文档里常见的 `/tmp/tc39-test262`）；
`/tmp/tc39-test262` 在那台机器上 clone 会 `curl 56 Recv failure`，别重试。Linux 上按 §5 自己
clone 并 `checkout 380d42b7`。

## 9. 提交约定（照做即可）

1. 改代码 → `cargo fmt --all`
2. 全量两个套件 → `python3 scripts/test262-diff.py /tmp/la.txt` 确认 **−0 回归**
   （有回归先修，不要带着发；`built-ins` 必须仍是 18351/18351）
3. `./scripts/check.sh` → exit 0
4. 更新**五份**文档，数字**必须来自实测**：
   - `docs/test262-baseline.txt.gz` 与 `docs/test262-language-baseline.txt.gz`
     ← 两个 outcomes 文件 gzip 一遍（`mtime=0`，见下面的 `conv` 片段）
   - `docs/test262-status.md` §2 表格（通过数/失败数）+ 新增一节 §4.NN
   - `docs/capability-report.md` 与五个 crate 的 README：**不要手改**，跑
     `python3 scripts/gen-capability-report.py`（`--check` 是门禁）
   - `README.md` 顶部加一条 bullet，上一条保持不动（历史条目从不下移）
   - `CHANGELOG.md` 新增版本条目
   - **`handoff.md` 的 §2 / §3 / §10 / §11**（数字、失败聚类、待办、已知遗留）
5. `Cargo.toml` + `crates/quickjs-capi/Cargo.toml` 一起升版本（`check-versions.py` 会验）；
   五个 `crates/*/README.md` 里的版本串一起改
6. 再跑一次 `check.sh`（`verify-claims.py` 会核对 README 里的 **28** 个数字）
7. `git commit` → **`git push gh main`** → `./scripts/release.sh`
   （这一条做 tag、push tag、GitHub release、crates.io 六次上传；**只 commit 不发版 = 没做完**，
   见 §6.5b（1）。`release.sh` 可重跑）
8. 六个 crate 全部 `Published` 才算完；`gh release list | head -1` 与
   `git ls-remote --tags gh | grep vX.Y.Z` 各确认一次

**注意**：`verify-claims.py` 会把 README 里发布的所有数字和实测对账。写文档时不要四舍五入
或凭记忆填。

基线 gz 必须用 `mtime=0` 重压，否则每次生成都是二进制 diff（`gzip -c` 会带时间戳）：

```python
import gzip
for src, dst in [("/tmp/la.txt", "docs/test262-language-baseline.txt.gz"),
                 ("/tmp/bi.txt", "docs/test262-baseline.txt.gz")]:
    with open(dst, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as g:
        g.write(open(src, "rb").read())
```

**一条纪律**：`scripts/check.sh` 全绿才提交。它已经抓到过：稀疏数组答错、
`FinalizationRegistry` 不触发、`test_with` 的 `ReferenceError`、以及一个永远绿的回归检查。
**这些都不是靠读代码发现的。**

## 10. 待办

- [x] ~~根 `handoff.md` 与 `docs/handoff.md` 两份并存~~ —— **已合并**（v0.16.9），
  `docs/handoff.md` 删除，README 与三处测试注释的引用一并改到这份
- [x] ~~push 五个 tag 和 5 个 commit 到 `gh`~~ —— `git ls-remote --tags gh 'v0.16*'` 可见
  `v0.16.2`–`v0.16.9`
- [x] ~~批次 A/B/C/D/E~~ —— 全部完成，见 §2 的表
- [x] ~~v0.17.38 / v0.17.39 / v0.17.40 三版全部发布~~ —— tag、GitHub release、crates.io 六个
  crate 均已确认
- [x] ~~**Linux 首次接手**~~ —— v0.17.41 在这台机器上做的：test262 重新 clone 并钉在
  `380d42b7`（`/tmp/tc39-test262`），`m15-capi.sh` 四个模式**真跑**并抓到一条 stop-ship
  （§3.3 第 2 条），两个套件全量重测。**还没做**：`bench.sh` 的 Linux 基线（见下）
- [x] ~~**`docs/m12-plan.md` 需要一张 Linux 的性能基线表**~~ —— v0.17.46 补上（带机器键
  `<!-- nfr2-baseline Linux-x86_64 -->`），v0.17.47 按新口径重记一次。`bench.sh` 优先读这张，
  没有标记时回退到 canonical 并在屏幕上说明
- [x] ~~**NFR-9 的字节码反汇编**~~ —— v0.17.48：`qjs --dump-bytecode`，并在同一天抓到
  `catch` 块不重置完成值的 bug（§6.5f）。**NFR-9 四项齐了**
- [x] ~~**在 Linux 上量 `call:recursion` 的每次调用指令数**~~ —— v0.17.48 量完：
  空调用 1276 条对参考 246、`add(s,1)` 1863 对 320、`fib` 每步 2397 对 419（5.7×），
  IPC 3.35 对 4.85。**结论不变**：要动架构（分派或不建帧），不是这一层。数字与量法
  （混合核心必须 `taskset`）在 `docs/m12-plan.md` 指纹 D 续 2、`requirements.md` §4
- [x] ~~**下一个真目标：`qjs` 的启动**~~ —— v0.17.49 做完第一条：realm 里那两段 JS 搬到
  `builtins/*.js`，`scripts/gen-builtin-bytecode.py` 在 build 时编成字节码签入，启动只
  `deserialize`。`-e '1+1'` 的 32.8M → **8.0M** 条指令、6.5 → **1.47 ms**、42K → **9.7K** 次
  `malloc`（参考 3.2M / 0.76 ms）。**第二条是假的**：属性缓存的 4096 项改成按需分配反而多
  1% 指令（`property:monomorphic` 命中率本来就是 100.0%），已回退，数字与教训在
  `m12-plan.md` 指纹 D 续 3。剩下的 8.0M 对 3.2M 是第 3 条（realm 里逐项 `Gc::new`），
  profile 里已是长尾，没有再值一整块的
- [x] ~~**发布面比 API 大，而且没有闸门**~~ —— v0.18.0 三步做完：① `scripts/api-surface.py`
  + `docs/api-surface.txt` + `check.sh` 的 `--check`（按**包名**逐 crate 导出 rustdoc
  JSON，沿 `use` 走 re-export，双向拦）；② 机制用 `#[doc(hidden)]` 收回承诺，**不是**
  `pub(crate)`（它们出现在必须保留的签名里），快照从 3877 reachable 切成 **2768 promised /
  1109 internal**；③ 32 个 enum 加 `#[non_exhaustive]`、14 个故意不加，判据是"调用者拿到
  没见过的变体能不能做事"，由编译器的 6 处穷尽匹配逼出来。
  **顺手抓到的老 bug**：`compatibility.md` 的"1323 个 pub 项"是另外五个 crate 之和，
  `quickjs-pure` 整个不在里面（两个 crate 的 lib 都叫 `quickjs`，rustdoc 输出互相覆盖）。

- [ ] **`call:recursion` 0.10×（地板 0.15×）**：自耗在帧架构与分派上，已按"已知缺口"归档，
  判据不下调；`property:method-call` 0.13–0.14×、`global:write` 0.12× 也压线。
  见 `docs/requirements.md` §4
- [ ] **`Interp::execute` 的体积预算**（§6.5e（2））：它没有测试守着。往循环体里加东西
  之后，`--assert` 里"不相干的用例慢 5%"是唯一的信号，而它要被单独跑
- [ ] **凡按元素个数循环的 builtin 都缺 `check_memory_limit()`** —— v0.17.41 只给
  `Array.prototype.fill` 补了。`copyWithin`、`push` 的批量路径、`TypedArray` 的
  `fill`/`set`/`sort` 写回、`String.prototype.repeat` 等都在同一个形状里（纯 Rust 循环
  不返回解释器）。不是 bug，是内存上限在这些路径上不生效
- [ ] 未跟踪的 `.tmp/` 探针目录已在提交前删除；需要时重建
- [ ] `docs/test262-status.md` §4 的编号是历史追加的，§4.45–§4.53 排在中部而 §4.1–§4.44
  在文件前部（中间被 §5–§8 隔开）。这是文件既有的结构问题，不影响内容，暂未整理

## 11. 已知遗留

- **NFR-2 未达标**（每用例 ≥0.15×）：记为已知缺口，判据不下调，见
  `docs/requirements.md` §4。
- **C ABI 的 211 个符号**：macOS 上相关门禁 SKIPPED，Linux 上 `m15-capi.sh` 真跑
  （v0.17.41 起这台机器上已验证）。
- **`docs/m12-plan.md` 的性能基线是分机器的**（指纹 A/B/C/D）。这台 Linux 的表是带机器键
  的那张（v0.17.47 口径），换机器必须重测并追加，别沿用。
- **稠密数组仍是 O(index) 的存储代价**：越过 `ARRAY_ELEMENT_LIMIT`（`2^24`）的索引
  存成普通属性（正确，但属性表是线性扫描，成批写入会退化成 O(n²)）。参考实现用哈希表。
  这是已登记的表示层缺口（`docs/test262-status.md` 4.22 末尾）。
- **分配失败应走 `Error::OutOfMemory`** 而不是让 Rust 的分配器 abort —— 仍然没有兜底，
  任何真正的 OOM（超出 `ARRAY_ELEMENT_LIMIT` 的守卫范围、也不在 `check_memory_limit`
  覆盖的路径上）仍会核心转储。v0.17.41 缩小了这个窗口，没有关掉它。
- **`test/language` 已无失败用例**（23740/23740，v0.17.44 起）。还剩 92 条跳过，逐条理由在
  `docs/test262-status.md` 的跳过表；**不要**为了让数字好看去放宽跳过判据（§3.2）。
- **`source-phase-imports`（静态 `import source x from`）仍未实现**：243 条继续走"正向 +
  解析器拒绝 = 不支持"的判定，不计入失败。动态 `import.source()` 已收下语法（按
  §16.2.1.7.2 一律抛 `SyntaxError`）。
