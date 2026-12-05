# Handoff

交接文档。**读完这一页应当能直接接着做，不需要翻会话记录，也不需要翻别的文档。**

- 仓库：`/Users/q/space/research/quickjs-rs`（macOS；上一轮在 Linux 机器上，路径写作 `/home/q/...`）
- 分支：`main`，直接提交，不走 PR
- HEAD：v0.17.14（批次 A…S 都已落地，全量 99.97%）
- 工作树：干净

> 这份文档曾经有两份：根目录这份（当前状态）和 `docs/handoff.md`（停在 v0.14 的历史版）。
> 两份并存本身就是坑——接手者按 README 的指引读到的是**旧的那份**，在里面找一个根本不
> 存在的章节号。已在 v0.16.9 合并，`docs/handoff.md` 删除。**不要再建第二份。**

---

## 1. 项目与本轮目标

纯 Rust 重写的 QuickJS。工作区六个 crate，主 crate 是 `crates/quickjs-pure`（lib 名 `quickjs`）。

本轮的目标一直是同一句话：**按失败签名聚类持续修 test262 失败用例**，每轮修完 → 全量实测 →
`./scripts/check.sh` → CHANGELOG + 版本号 → 发布。用户明确说过"不用问，继续做"。

## 2. 当前数字（已实测，非估算）

```
test262  18346/18352 runnable pass (99.97%), 6 fail, 5544 unsupported of 23896 total
```

本轮起点是 v0.16.3 的 `17284/18357 (94.2%)`，**累计 +1062 / −0**。

| 版本 | 累计 | 逐用例 | 病根 |
|---|---|---|---|
| v0.16.4 | 17406 (94.8%) | +63 / −0 | `Object.prototype.toString` 的 `[object Set]` 与 `SameValueZero` |
| v0.16.5 | 17472 (95.2%) | +66 / −0 | 批次 A：五个局部根因（Proxy `null` trap、Map/Set 交叉内部槽、`@@toStringTag`、`Function.prototype[@@hasInstance]`、`trim` 空白集合） |
| v0.16.7（批次 B） | 17530 (95.5%) | +58 / −0 | 代理的九个内部方法「穿透」到 target 时走内部方法而非属性表 |
| v0.16.8（批次 C） | 17591 (95.8%) | +61 / −0 | 生成器每函数一个 `prototype`、`%AsyncIteratorPrototype%`、异步生成器的 reject/队列/`PromiseResolve`、形参里的 `yield`/`await` |
| v0.16.9（批次 D） | 17761 (96.8%) | +170 / −0 | 内部槽 vs 脚本可见操作（八处同一形状）、`toString` 的 tag 顺序、迭代器原型三份、`Wtf8` 一路到底、`new.target` 在原生函数里会漏 |
| v0.17.0（批次 E） | 17844 (97.2%) | +83 / −0 | 迭代器状态改内部槽、集合与 `forEach` 改「活」（`Vec<Option<…>>` 墓碑）、`Iterator` 计数参数的两条上界与关闭顺序、`finally` 的 `Invoke(then)`、`ArrayBuffer.slice` 的 species |
| v0.17.1（批次 F） | 17872 (97.4%) | +28 / −0 | 数组方法改成索引空间（`slice`/`reverse`/`splice`/`toSpliced` 不物化）、`HasProperty` 的第二份实现删掉、元素快路径查原型下标、`Array.prototype.toString` 走 `Get(join)` |
| v0.17.2（批次 G，按模块） | 17910 (97.6%) | +38 / −0 | 括号里的模板字面量（`arrow_follows_paren`）、`f(x = 1)` 的语句级丢弃标志、`\k<name>` 前向引用、组名 `\u` 转义先解码再校验、`groups` 用 CreateDataProperty、`$<name>` 按模板取值、后行断言反向匹配 |
| v0.17.3（批次 H，Object） | 17971 (97.9%) | +61 / −0 | 静态方法统一 `ToObject`、`EnumerableOwnProperties` 逐键问可枚举、`defineProperty` 的存在性/写回/长度锁、数组 `length` 在键列表首位、`for…in` 跳过洞、`Object.freeze` 对可调整 buffer 视图抛错 |
| v0.17.4（批次 I，Function） | 18023 (98.2%) | +52 / −0 | 严格函数的 `caller`/`arguments`、`"use strict"` 追溯校验参数名、`toString` 的源码区间（不含 `static`、类=构造器、动态函数拼文本）、`Function` 参数先 ToString |
| v0.17.5（批次 J，Iterator） | 18042 (98.3%) | +19 / −0 | `close()` 的三类校验与「第一个异常赢」、`zip` 逆序关全部、`reduce`/`join` 的 IfAbruptCloseIterator、`concat` 当场读 `@@iterator`、`@@toStringTag` 访问器、`flatMap` 拒绝字符串原始值 |
| v0.17.6（批次 K，String） | 18081 (98.5%) | +39 / −0 | 参数转换改 `ToNumber`（`Value::to_number` 是总函数）、`IsRegExp` 守卫、`ToUint16` 的模、模板 `raw` 规范化、`[]` 空字符类、`\k` 的 Annex B 退路、`@@toPrimitive` 返回 Symbol |
| v0.17.7（批次 L，Promise） | 18101 (98.6%) | +20 / −0 | 组合器的「共享 vs 每元素」函数、`then` getter 抛错改拒绝、自解析改拒绝、`withResolvers` 用 this、`Promise` 必须 new、`try` 走 `PromiseResolve` |
| v0.17.8（批次 M，TypedArray/DataView） | 18150 (98.9%) | +49 / −0 | `SetViewValue` 的转换先于范围检查、`ToIndex` 而非 `ToLength`、`subarray` 延迟分离检查、`includes` 无效索引读 undefined、`sort` 的 `SortCompare` |
| v0.17.9（批次 N，RegExp 二） | 18160 (98.9%) | +10 / −0 | `u` 模式的受限转义（IdentityEscape/`\c`/`\1`/`\00`）、断言不可量化、`RegExp(re)` 返回自身 |
| v0.17.10（批次 O，Array） | 18169 (99.0%) | +9 / −0 | `ArraySetLength` 的两次 ToNumber、包装对象的长度转换、`Array.of` 的尾部 Set、`isArray` 撤销代理、`flat` 的 depth |
| v0.17.11（批次 P，Map/Set/Stack） | 18212 (99.2%) | +43 / −0 | `new Map(iterable)` 走 set + IteratorClose、两个 Stack 的接口判别（隐藏槽）、`Symbol.dispose` 即 `dispose`、已处置的 `ReferenceError`、`move` 标记旧栈、`disposeAsync` 拒绝而非抛出 |
| v0.17.12（批次 Q，BigInt/Number/Math） | 18235 (99.3%) | +23 / −0 | `ToIndex`/`ToIntegerOrInfinity` 的又两处、`Math.pow` 的 IEEE 语义、`max/min` 全量转换、`round` 的边界与 `-0`、`sumPrecise` 走迭代器 |
| v0.17.14（批次 S，Iterator/Promise/AsyncFromSyncIterator） | 18346 (99.97%) | +53 / −0 | `Iterator.zip` 的三态状态机、`concat` 记住 `@@iterator` 方法、`%AsyncFromSyncIteratorPrototype%`、`[[AlreadyResolved]]` 是解析函数对的、`DisposableStack` 的收尾 `Await(undefined)`、`toReversed` 用 `CreateSameType` |
| v0.17.13（批次 R，转换与观察顺序） | 18293 (99.7%) | +58 / −0 | `toFixed`/`toExponential`/`toPrecision` 在**精确十进制**上舍入、`Math.sumPrecise` 改定点 `BigInt`、`flat`/`flatMap` 惰性 `HasProperty`+`Get`、`sort` 写回走继承访问器、错误类的 `message`/`cause` 转换与次序、`Reflect` 的非对象 target 与环路 `false`、JSON 的 `context.source` 归属、`Symbol` 的宽松赋值 |

（v0.16.4 的 +59 = `Set` 的 +31 + `Iterator` 的 +28。v0.16.6 是文档版本，没有代码改动。）

## 3. 下一块的优先级（按实测失败数排序）

> 真正的排期在 [`docs/plan-next.md`](docs/plan-next.md)——那一份把下面这些目录级数字
> **下钻到了根因**（每个根因都跑过探针，不是猜的）。这张表只回答"哪个目录最差"。

```
   3 built-ins/RegExp/lookBehind   `(?<=(b+))c` 该取最左起点：回溯方向与贪婪的交互
   1 built-ins/RegExp              unicode_full_case_folding（需要完整 case folding 表）
   1 built-ins/String              localeCompare（需要区域数据）
   1 built-ins/TypedArray          sort 的分离缓冲区与 ToNumber 顺序
```

**下一步（剩 6 条）**，全部是「需要新数据或新机制」而不是协议细节：

* **`RegExp/lookBehind` 的 3 条**：引擎把后行断言模拟成「从每个候选起点正向匹配、要求正好
  结束在当前位置」。真按规范做是**反向**匹配，于是贪婪的 `(b+)` 会一直吃到最左，而
  `(..|...|....)` 的第一个分支反而取最近。现在的模拟对交替是对的，对贪婪量词错。
  要修就得给 matcher 加反向步进，或者在这条路径上按「贪婪 → 取最左起点」重新枚举。
* **`unicode_full_case_folding`**：`\u0390` 与 `\u1fd3` 是同一字符的两种写法，`iu` 模式
  下要相等。这需要 Unicode 的 CaseFolding.txt 全表（目前只有简单折叠）。
* **`localeCompare`**：`o` + combining diaeresis 与 `ö` 要判等，需要 Unicode 规范化数据。
* **`TypedArray/prototype/sort/sort-tonumber`**：比较器把缓冲区分离之后，规范要求
  `ToNumber(结果)` 先跑完再检查 `IsDetachedBuffer`；参考实现自己在这条上也失败（差分里
  同样红），优先级最低。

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

./scripts/setup-oracle.sh         # 必需，且需要网络一次 + C 工具链（见上表）
cargo build --release -p quickjs-cli
./scripts/check.sh                # 提交前的门禁，全绿就说明接手正确
./scripts/bench.sh --assert       # NFR-2 ③：任何用例掉到记录值以下 → 退出码 4
```

`check.sh` 会跑 fmt + clippy `-D warnings` + 全部测试 + 上游差分 + NFR-6/NFR-7 断言 +
bench checksum + `verify-claims`，**退出码 0 且最后一行是**：

```
all 26 published numbers match what the suites measure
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
| 解释器 | `crates/quickjs-pure/src/interp.rs`（`run_fast` 快路、`execute_fused` 融合、`step` 慢路） |
| 指令解码与融合 | `crates/quickjs-pure/src/insn.rs` |
| 字符串/值表示 | `crates/quickjs-pure/src/value.rs`（`Wtf8`、`Bytes`、`JsString`） |
| GC 与 `Gc::get_mut` | `crates/quickjs-gc/src/lib.rs` |
| 宿主层（`std`/`os`/事件循环） | `crates/quickjs-host/src/` |
| 模块解析 / 内建模块名 | `crates/quickjs-pure/src/module.rs`（`load_native` 钩子）、`crates/quickjs-cli/src/modules.rs` |
| 基准 | `scripts/bench/microbench.js`、`scripts/bench.sh`（`--assert` 跑回归判定） |
| 上游 C 源码（对照用） | `oracle/quickjs-master/`（`quickjs-libc.c` 的 `_WIN32` 分支是 M16 的规格） |

## 8. 常用命令

```bash
# 单目录
./target/release/test262 --root /tmp/test262-380d42b7 \
  --dir test/built-ins/Object/prototype --show-failures 3

# 只要失败清单
./target/release/test262 --root /tmp/test262-380d42b7 \
  --dir test/built-ins/X --show-failures 0 --outcomes /tmp/o.txt
grep '^FAIL' /tmp/o.txt

# 全量（约 10 分钟）→ 差分；差分脚本报 +fixed / −regressed 两个数，后者必须是 0
TEST262_ROOT=/tmp/test262-380d42b7 TEST262_OUTCOMES=/tmp/full.txt ./scripts/test262.sh
python3 scripts/test262-diff.py /tmp/full.txt

# 门禁（fmt + clippy + tests + 6 个门禁，必须 exit 0）
./scripts/check.sh

# 性能回归（不进 check.sh：墙钟阈值在共享机器上按构造就是 flaky）
./scripts/bench.sh --assert

# 发布（顺序：gc, parse, regexp, compile, pure, capi）
./scripts/publish.sh --upload
./scripts/release.sh --github-only     # GitHub release
```

本机的 test262 checkout 在 `/tmp/test262-380d42b7`（不是文档里常见的 `/tmp/tc39-test262`）。
`/tmp/tc39-test262` 在这台机器上 clone 会 `curl 56 Recv failure`，**别重试**，直接用已有的。

## 9. 提交约定（照做即可）

1. 改代码 → `cargo fmt --all`
2. 全量 test262 → `scripts/test262-diff.py` 确认 **−0 回归**（有回归先修，不要带着发）
3. `./scripts/check.sh` → exit 0
4. 更新四份文档，数字**必须来自实测**：
   - `docs/test262-baseline.txt.gz` ← `gzip -c /tmp/full.txt`
   - `docs/test262-status.md` §2 表格（通过数/失败数）+ 新增一节 §4.NN
   - `README.md` 顶部加一条 bullet，上一条降级为「上一版」
   - `CHANGELOG.md` 新增版本条目
5. `Cargo.toml` + `crates/quickjs-capi/Cargo.toml` 一起升版本（`check-versions.py` 会验）
6. 再跑一次 `check.sh`（`verify-claims.py` 会核对 README 里的 26 个数字）
7. `git commit` → `git tag vX.Y.Z` → `git push gh main --tags` → `./scripts/publish.sh --upload`
   → `./scripts/release.sh --github-only`
8. 六个 crate 全部 `Published` 才算完；用 crates.io API 复核 `max_version`

**注意**：`verify-claims.py` 会把 README 里发布的所有数字和实测对账。写文档时不要四舍五入
或凭记忆填。

**一条纪律**：`scripts/check.sh` 全绿才提交。它已经抓到过：稀疏数组答错、
`FinalizationRegistry` 不触发、`test_with` 的 `ReferenceError`、以及一个永远绿的回归检查。
**这些都不是靠读代码发现的。**

## 10. 待办

- [x] ~~根 `handoff.md` 与 `docs/handoff.md` 两份并存~~ —— **已合并**（v0.16.9），
  `docs/handoff.md` 删除，README 与三处测试注释的引用一并改到这份
- [x] ~~push 五个 tag 和 5 个 commit 到 `gh`~~ —— `git ls-remote --tags gh 'v0.16*'` 可见
  `v0.16.2`–`v0.16.9`
- [x] ~~批次 A/B/C/D/E~~ —— 全部完成，见 §2 的表
- [ ] 未跟踪的 `.tmp/` 探针目录已在提交前删除；需要时重建
- [ ] `docs/test262-status.md` §4 的编号是历史追加的，§4.45–§4.53 排在中部而 §4.1–§4.44
  在文件前部（中间被 §5–§8 隔开）。这是文件既有的结构问题，不影响内容，暂未整理

## 11. 已知遗留

- **NFR-2 未达标**（每用例 ≥0.15×）：记为已知缺口，判据不下调，见
  `docs/requirements.md` §4。
- **C ABI 的 211 个符号只在 CI 的 ubuntu 任务里检查**，macOS 上相关门禁 SKIPPED。
- **`docs/m12-plan.md` 的性能基线是分机器的**（指纹 A/B/C），换机器必须新增一张。
