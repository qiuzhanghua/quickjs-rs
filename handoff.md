# Handoff

交接文档。**读完这一页应当能直接接着做，不需要翻会话记录，也不需要翻别的文档。**

- 仓库：`/Users/q/space/research/quickjs-rs`（macOS，最后一次更新在这台机器上）
- **下一台是 Linux**，路径会不同（上一台 Linux 写作 `/home/q/...`）。`cd` 进去之后一切
  命令行都相对仓库根，见 §5
- 分支：`main`，直接提交，不走 PR
- **HEAD：v0.17.40**（`test/language` 23589/23745，失败 156）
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
| **可运行中通过** | **18351（100%）** | **23589（99.3%）** |
| 可运行中失败 | **0** | **156** |
| 跳过 | 5545 | 87 |

```bash
# 两个数字的来源（都要跑，别只跑一个）
./target/release/test262 --root $T262 --dir test/built-ins  --show-failures 0 --outcomes /tmp/bi.txt
./target/release/test262 --root $T262 --dir test/language   --show-failures 0 --outcomes /tmp/la.txt
```

`test/built-ins` 从 v0.17.15 起一直是 100%，**任何一轮都不能把它弄红**。真值校验器是
`scripts/verify-claims.py`，它拿 README 里发布的数字与这两个 gz 基线对账。

### 最近三轮

| 版本 | `test/language` | 逐用例 | 病根 |
|---|---|---|---|
| v0.17.38 | 23566（99.2%） | +243 / −0 | `import defer`：相位属于**请求**而非绑定，延迟命名空间对象，读它先跑模块 |
| v0.17.39 | 23578（99.3%） | +12 / −0 | 顶层 `await` 的模块求值改成真的异步（完整的 §16.2.1.5.3.1） |
| v0.17.40 | **23589（99.3%）** | +10 / −0 | 块级 `let` 不再被外层看见；类 heritage 在 classEnv 内求值 |

三版合计 **+265 / −0**。更早的批次 A…T（v0.16.4–v0.17.15，`built-ins` 17284 → 18351）
见 [`docs/plan-next.md`](docs/plan-next.md) 的表和 [`CHANGELOG.md`](CHANGELOG.md)。

## 3. 下一块的优先级（按实测失败数排序）

剩余 156 条的实测聚类（`--outcomes` 跑的，不是猜的）：

```
  23  scope-lex-* 之外的作用域/声明类        statements/function, function-code, global-code
  15  order-of-evaluation                    expressions/{bitwise,shift,division,…}
  12  eval-code                              direct 4 + indirect 8
   9  statements/class                       private field 与 direct eval、subclass-Function
   6  expressions/object, expressions/super
   4  generator-created-after-decl-inst      三个目录各 1 + expressions/async-generator
   4  literals/regexp                        S7.8.5_A*（正则字面量里的 `\` 与换行）
   2  static-init-await-binding              static block 里绑 `await` 名字
   2  unpaired surrogate 的 module export name
  79  其余（每族 1–2 条）
```

### 3.1 最值得先做的三簇

**（a）`order-of-evaluation` 15 条 —— 一处改动，一族用例。**
`expressions/{bitwise-and,bitwise-or,bitwise-xor,division,left-shift,modulus,multiplication,
right-shift,subtraction,unsigned-right-shift}/order-of-evaluation.js` 全在断言同一个形状：
二元运算的 `ToPrimitive`/`ToNumeric` 顺序，以及**左操作数的 `valueOf` 必须在读右操作数之前**。
这是把 `binary_arith` 的求值次序摆正一次的事，不是 15 个 bug。先取一条读断言，再用
`disasm_diff` 对参考字节码——参考实现这一簇是对的。

**（b）`statements/function` / `function-code` / `global-code` 的作用域与声明（约 23 条）。**
`S13.2.2_A19_T{4,6,8}`、`S13_A15_T{1,3}`、`block-decl-onlystrict`、`switch-*-decl-onlystrict`、
`global-code/script-decl-*`。主题是**严格/非严格下的函数声明提升规则**（Annex B 的
`B.3.3`：块内函数声明在 sloppy 下要被提升成 `var` 并赋给外层同名变量），以及脚本级
`let`/`var`/`function` 的冲突检查。注意 `$262.evalScript` 这条路径在 v0.17.37 被改成
`std.evalScript`（它**不是** eval），`global-code/script-decl-*` 依赖那个语义。

**（c）`eval-code/indirect` 8 条 —— 间接 eval 的全局环境记录。**
`global-env-rec{,-catch,-eval,-fun,-with}` 五条是同一件事：间接 eval 的 `varEnv`/`lexEnv`
是**全局环境记录**，要看穿 `with` 和 `catch`。这与 v0.17.37 做的直接 eval 变量环境是
同一套机制的另一半，当时明确把间接那半留下了（注释在 `interp.rs` 的 `declare_eval_local`
附近）。**做之前先读 v0.17.37 那一节的决策**，那里记了 `eval_caller: Option<Option<usize>>`
这个陷阱。

### 3.2 明确不要碰的

- **`literals/regexp/S7.8.5_A*`（4 条）**：断言的是正则**字面量**里 `\` 后跟换行的行为，
  与 test262 自己后来的修正冲突。先与参考实现在同一文件上对答案再决定。
- **`statements/class/elements/private-field-visible-to-direct-eval-on-initializer`（4 条）**：
  要 direct eval 看见类私有名（`EvalSite.private_names` 已经有这个通道，v0.17.37 前后建的），
  现在是 `TypeError: not a symbol`——是那条通道没接上，不是新功能。
- **`module-code/instn-*`（约 10 条）**：`export *` 与 default 的组合、循环里同名导出的
  歧义。`resolve_export_inner` 的歧义判定已经很细（见 `namespace` 那几条测试），动之前
  先看 `docs/test262-status.md` 里 namespace 那节。

## 4. 方法：本轮真正有效的两件事

### 4.1 按失败签名聚类，而不是按目录修

最好的例子是 `Set` 的七个方法：31 条失败的签名看着毫不相干（"should not call `keys`"、
结果顺序不对、"`has` 不该被调用"），其实是同一个结构的两个侧面。按目录逐个法子看会
看成 31 个独立的 bug。

同样的模式重复出现了五次：

- `own_keys()` 只返回字符串键 → `freeze`/`seal`/`isFrozen`/`isSealed` **四个函数**同时错
- `%ThrowTypeError%` 没有唯一入口 → 13 条用例全靠那一行 `arguments.callee`
- `GetSetRecord` 不校验 `size` → 七个方法各挂一条 `size-is-a-number`
- `padded_elements` 读密集向量 → `reverse`/`splice`/`sort` 一起错
- **读内部槽代替规范操作** → 八处，见 `docs/test262-status.md` §4.53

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
| **`ulimit -v`** | macOS 上**静默失效**，所以 `Array/S15.4_A1.1_T10` 那条一直 PASS；Linux 上真的生效 | 全量数字会比 macOS **少 1 条**（历史上是 17470 vs 17471）。差分请**逐用例**比对，别直接比通过数 |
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
git log --oneline -1              # 应当是 v0.17.40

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
all 28 published numbers match what the suites measure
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

### 6.5b 这三轮新踩的五个坑（v0.17.38–v0.17.40）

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
- [ ] **Linux 首次接手**：按 §5.0 + §5.1 走一遍；`m15-capi.sh` 四个模式真跑一遍；重测
  `bench.sh` 基线并往 `docs/m12-plan.md` 追加一张新表
- [ ] 未跟踪的 `.tmp/` 探针目录已在提交前删除；需要时重建
- [ ] `docs/test262-status.md` §4 的编号是历史追加的，§4.45–§4.53 排在中部而 §4.1–§4.44
  在文件前部（中间被 §5–§8 隔开）。这是文件既有的结构问题，不影响内容，暂未整理

## 11. 已知遗留

- **NFR-2 未达标**（每用例 ≥0.15×）：记为已知缺口，判据不下调，见
  `docs/requirements.md` §4。
- **C ABI 的 211 个符号只在 CI 的 ubuntu 任务里检查**，macOS 上相关门禁 SKIPPED。
- **`docs/m12-plan.md` 的性能基线是分机器的**（指纹 A/B/C），换机器必须新增一张。
- **`test/language` 还剩 156 条**，聚类见 §3。其中 `order-of-evaluation`（15 条）与
  `statements/function`+`function-code`+`global-code` 的作用域/声明（约 23 条）是
  "一处改动一族用例"的类型，性价比最高。
- **`source-phase-imports`（静态 `import source x from`）仍未实现**：243 条继续走"正向 +
  解析器拒绝 = 不支持"的判定，不计入失败。动态 `import.source()` 已收下语法（按
  §16.2.1.7.2 一律抛 `SyntaxError`）。
