> ⚠️ **这是历史文档，停在 v0.14/0.16 之前的批次编号。当前交接以仓库根的
> [`handoff.md`](../handoff.md) 为准**；下一轮的排期见 [`plan-next.md`](plan-next.md)。
> 保留它是因为 §4.37/§4.38（宿主层与 Windows）与 §5「已经踩过的坑」仍然有效。

# 交接：换一台机器继续

写于 2026-12-02（提交 `f11bf5d`），2026-12-03 更新（第 0/1/2/3 批：CI、宿主层缺口、`-d`、Windows），
2026-12-03 收尾并发布 v0.14.0（M16 三项全部闭环）；同日发布 v0.14.1
（`Symbol.matchAll` 整族 + `@@` 派发门禁）、v0.14.2（`@@replace` 改走 `RegExpExec`）
与 v0.14.4（`@@split` 按 SpeciesConstructor + RegExpExec 重写，`Symbol.split` 一族 44/44；
头部提交号以 `git log -1` 为准）。
`main` 已推送到 `gh` = `github.com:qiuzhanghua/quickjs-rs`。**v0.14.3 与 v0.14.4 均已发布**，
六个 crate 都在 crates.io 上（`cargo package` 顺序：gc → parse → regexp → compile → pure → capi）；
工作区干净，**stash 为空**。

> **接手第一件事：读 §3 末尾的「现在的头号问题」。**
> 下面这张表曾是四条「查实但没修」的缺口，**四条全部修完并且每条都补了门禁**；
> M16 自己剩下的三项也已在 2026-12-03 全部闭环（第二项其实更早就写进了 NFR-8、只是这份
> 文档没跟上）。所以现在**没有已知的「查实但没修」**——
> 这意味着下一轮该做的是从 `requirements.md` 的里程碑表里挑一件没做的（M12 性能已归档
> 为已知缺口，M10c 早期错误是长尾），而不是接着修这四个。
>
> | 缺口 | 现在 |
> |---|---|
> | `import * as std from "std"` / `"os"` | ✅ 已修（28 / 71 个导出，`test_std.js` 11/12 通过） |
> | `std` 的导出面 | ✅ 已修（`Error`/`urlGet` 补上；`in`/`out`/`err` 已可枚举） |
> | `-d` / `--dump` | ✅ 已修（参考形状的报告 + `-q -d` 的 instantiation 计时） |
> | Windows | ✅ 已修（10 个 crate 零错误零警告；CI 的 `host (windows-latest)` 真跑） |
>
> 权威记录：[`test262-status.md`](test262-status.md) §4.37 / §4.38，
> M16 的验收与口径：[`m16-plan.md`](m16-plan.md) §9 / §9.1。

---

## 1. 一分钟上手

```sh
git clone git@github.com:qiuzhanghua/quickjs-rs.git
cd quickjs-rs

./scripts/setup-oracle.sh         # 必需，且需要网络一次 + C 工具链（见 §2）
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
（指纹 C 上 0.10×–0.58×，`property:polymorphic` 0.14、`property:method-call` 0.13、
`call:recursion` 0.10 在 0.15 线下）。

**而且「跌破地板的用例数」本身会抖。** 同一台机器上重跑，那三个用例的实测值在
0.10–0.11 / 0.13–0.14 / 0.14–0.16 之间浮动，所以 `below floor` 的行数会在 **1 到 3** 之间变化。
判「有没有回归」只看 `bench.sh --assert` 末尾那行 **`NFR-2 3`**（不回退），不要数那几行。

**而且它已经被记成"已知缺口"，不是待办。** 权威记录在 `docs/requirements.md` §4
"NFR-2 的已知缺口"：判据**不下调**，但依据自耗采样写明"剩下的路走不通"——`execute` 的
`match` 分派占 39.5%，那是 Rust 表达不了 computed goto 的地方，而 `push_frame` 里能挖的
（`this` 替换 1%、`check_memory` 2%、`Frame` 尺寸 1%）全加起来不到 5%，需要的是 15%。

**所以不要**为了把它变绿而：调低 0.15×、放宽容差、或再叠一轮 1% 的改动假装在逼近。三件事
这一档都试过了（帧缓存被否决、操作数栈免检 0%、`Frame` 缩小 1%），记录在
`docs/m12-plan.md` 第九至十二步和 `docs/nfr-6-discussion.md` §26。要动就动架构，不动判据。

**而且基线是分机器的。** `docs/m12-plan.md` 里现在有三张表：指纹 A（Linux/Intel，历史）、
指纹 B（macOS/M1 Max，历史）和 **指纹 C（Linux/AMD EPYC 28 核，现行）**。
`--assert` 与 `verify-claims` 都读**最后一个** `<!-- nfr2-baseline -->` 标记之后的行，所以新机器
只需在文件末尾追一个标记加一张表。**换到第四种机器也必须重测并新增一张表**——沿用别台机器的
记录值，闸门会永远通过（或永远红），两种都和没有闸门一样。`--assert` 只在 ③ 上失败，正是为了让“别人造成的红”
不会训练人忽略这个门禁——理由写在 `docs/nfr-6-discussion.md` §6。

**两个信号缺哪个都没接对**，别急着改代码——先看 §2。

---

## 2. 不在 git 里、必须在本机重建的东西

| 东西 | 大小 | 怎么来 | 没有会怎样 |
|---|---|---|---|
| `oracle/quickjs-master/` | ~31M | `./scripts/setup-oracle.sh`（网络一次 + C 工具链） | `lang-diff.py`、`realworld.sh`、`bench.sh` 全部只打印 **SKIPPED 而不是失败**——所有“与参考实现逐字节一致”“0.11×–0.47×”的说法在那台机器上都**无法验证** |
| `target/` | ~17G | `cargo build` | 只是慢；`bench.sh` 需要 `--release` |

oracle 是**参考实现的构建产物**，不是 vendored 源码，所以 `.gitignore` 把它挡在外面。这是
有意为之，但它意味着**新机器上第一次 `check.sh` 之前必须先跑 `setup-oracle.sh`**，否则门禁会
"通过"得毫无意义——那是最容易被接管者忽略的一条。

---

## 3. 现在做到哪

`main` 上的版本线：**v0.14.3**（2026-12-03 发布，六个 crate 都在 crates.io）。这是 **patch**：
没有破坏性变更，没有能力边界的移动；唯一新增的 `pub` 面是 `JsObject::write_data_at`
（纯增量，既有调用方一个都不用改——所以**不是**上一版那种「零 `pub` 变化」）。

修的是**写全局变量每次都线性扫描全局属性表**，详见 [`CHANGELOG.md`](../CHANGELOG.md) 的
v0.14.3 段。**test262 90.4% 不变（+0 / −0）**——这一轮一个语义也没动。

**这一轮也排除掉了一条走了很久的岔路**：arena 分配器。分配相关开销（`malloc`/`free`/
`memmove` 等）在 `call:recursion` 上的总上界只有 11%，而到 0.15× 地板需要 +67%，天花板
不够；第三方 arena crate 还直接违反 NFR-7（`quickjs-pure` 的依赖闭包必须为空）。剩下的
差距在 `execute` 的 `match` 分派（自耗 39.5%），是 Rust 表达不了 computed goto 的语言级
限制。

**一条给下一位的教训**：这一轮改动基线表时，列序没和 `bench.sh` 的 `$(NF - 1)` 对齐，
`verify-claims.py` 的正则也因比值列没加粗而**静默跳过两条检查**（26 条掉到 24 条，输出
仍是绿的）。改这两个文件的表格之前，先读它们的解析代码。

上一版 **v0.14.1** 同一天：`RegExp.prototype[Symbol.matchAll]` 整个属性不存在（响亮失败），
一个入口后面藏着五个安静出错的地方；唯一新增的 `pub` 面是 `Property::configurable_only`。
那一版补了门禁 `scripts/regexp-dispatch.py`，这一版把它从 28 条扩到 49 条并新增 `GAPS`。

上一版 **v0.14.0**（minor）：M16 让一整块平台（Windows 宿主层）从「编不过」变成「有门禁」，
`-d`/`--dump` 从输出零字节变成参考形状的报告，而这两件事都动了已发布 crate 的 `pub` 面
（新增 `Heap::for_each_live`、`quickjs::memory`、`HostSurface`），且 `JS_ComputeMemoryUsage`
的 `malloc_limit` 有一处行为变更（「没设」从 `0` 改成参考的 `-1`）。

最近几轮的主线不是性能，是一致性。开头的数字是 test262 的可运行通过率：

| 提交 | 内容 |
|---|---|
| `28b746c` | Windows：`test_std.js` 里不需要 oracle 的断言全部搬成两边都跑的用例（M16 第 3 条闭环，27 条） |
| `bc31614` | 文档：记下 M16 还欠什么（换机器前的那一份） |
| `faa6d7a` | Windows：修掉两个编译得挺好、行为是错的地方（`popen` 的 shell、`setReadHandler` 的 fd） |
| `794a284` | 宿主层：errno 分区传递——`Handle` 直接答 errno，不再借道 `io::Error`（那会二次翻译） |
| `1a375a9` | 宿主层：读只写句柄答 `EBADF`、`lstat` 对符号链接答 `S_IFLNK` |
| `8d32e66` | 门禁：CI 报出来的三处，都修在「下次能自己发现」上 |
| `41f9abc` | Windows 分支落地，NFR-8 从「编不过」变成「有门禁」 |
| `fbce3b1` | 一致性：每个用例用独立工作目录，不再往源码树里写文件 |
| `e9f2368`/`bacd887` | 删掉从未被调用的 `tokio`，连同它的四个传递依赖 |
| `a6c628a` | `-d`/`--dump` 输出参考形状的内存报告（`JS_ComputeMemoryUsage` 从填两个字段变成填全部） |
| `72132e7` | 宿主层：`import "std"`/`"os"`、`std` 的导出面、`os.seek` 的 BigInt |
| `37ec42a` | 宿主层的四个缺口接入门禁（先登记再修） |
| `e313267` | CI：三平台矩阵（NFR-8 从「一句话」变成会红的任务） |
| `f11bf5d` | 文档更正：§3 失败面表整整落后两轮（Promise 372→46 等）、新增 §4.37 宿主层缺口、§4.38 Windows |
| `29fb615` | 内部依赖改精确版本（宽版本 `^0.13.0` 会让 patch 发布的 tarball 拉回旧 crate） |
| `5d75421` | **release v0.13.1** —— 89.6%（16330/18232），+612 / -2 |
| `df58448` | `Array.prototype` 在 typed array 上：写回 receiver、迭代先 `HasProperty`（§4.36，+48） |
| `e42dffd` | `TypedArray` 的参数转换会跑脚本（§4.35，+153） |
| `992dfa7` | resizable `ArrayBuffer` 的视图语义（§4.34 的主体，该批合计 +411，另含码元级正则与一个编译 bug） |
| `7c939e0` | 嵌套块里的函数声明被外层 scope-enter 丢掉（就是这个「被 RAB 缺口藏起来的编译 bug」，是 +411 的一部分） |
| `00d27f5` | **release v0.13.0** —— 88.2%（15720/17823），+547 / -0 |

**当前 test262：17000/18357（92.6%）**，逐用例对 v0.13.0 基线是 **+1283 / -3**。
（v0.14.1 发布时是 16453；随后修 `@@replace` 一族 +35 / -0，见 `test262-status.md` §4.40；
v0.14.4 修 `@@split` 一族后是 16522，v0.15.0 修五项规范缺口 +29 / -0；
随后整数限制族 +10 / -0，那 3 个 hang 一并消除；
再修 `Array.from` 的求值顺序 +20 / -0；
再修 `IteratorComplete` 在 done 时仍读 value，+19 / -0；
v0.16.0 补 31 条内建属性 + 两个提案 + `JSON.rawJSON`，并加内建面对账门禁，
分母 18232 → 18357，见 `CHANGELOG.md` 的 v0.16.0 段；
v0.16.1 补 `Math.f16round`/`Set.groupBy`/`@@search`/`Error.prototype.stack` 并实现
§7.3.40，+59 / -1，见 `CHANGELOG.md` 的 v0.16.1 段。）
**v0.14.0 发布时这个数字没有动**（基线文件与 v0.13.1 是同一份，那一版的价值在「让缺口显形」：
Windows 宿主层、`-d` 报告、`std` 的导出面）。**v0.14.1** 修掉了 `Symbol.matchAll` 整族
（`docs/test262-status.md` §4.39）—— `RegExp.prototype[Symbol.matchAll]` 原本整个属性都不存在，
而 `String.prototype.{match,matchAll,search}` 的字符串快速路径把 `.`、`[`、`\d` 当普通字符
做字面匹配 —— 全量 **+123 / -0**，基线已重新冻结。同一版的门禁还抓到 test262 没抓到的
一条：半代理对被压成 U+FFFD（+1）。
2026-12-03（macOS/M1 Max）实测 v0.14.0 时任 **16331/18232**，那 +1 是
`Array/S15.4_A1.1_T10` —— macOS 不支持 `ulimit -v`，限制静默失效，它在
这台机器上本来就 PASS（见 §「测试环境」）。**所以这台机器上的数字恒比 Linux 多 1**，
差分表里的 `+1` 不是修复。
数字与 `docs/test262-baseline.txt.gz` 是同一份测量，`verify-claims.py` 拿两者互校。
逐节账在 [`docs/test262-status.md`](test262-status.md) §2–§4。

> **分母变过，别直接相减百分比。** 17823 → 18232 不是新加了用例：`resizable-arraybuffer`
> 不再按 feature 跳过，409 条原本「跑不通」的用例进入了可运行集合。可比的是逐用例差分。
> 剩下跳过的 5664 条里 4634 是 `feature:Temporal`（决定不做）。

**性能（NFR-2）：13 个用例 0.10×–0.58×（指纹 C：Linux / AMD EPYC）。** 逐用例的账在
[`docs/m12-plan.md`](m12-plan.md) 最后一节——**那张表是 NFR-2 ③ 的唯一来源**，
`bench.sh --assert` 和 `verify-claims.py` 都从它读数字，所以改了实现就要改那张表。

下面这张表是 `m12-plan.md` 里的**记录值**（2026-12-02 指纹 C 测的），不是某次跑出来的数——
`bench.sh --assert` 拿它判回归，所以它是权威值：

| 用例 | 记录值 | 说明 |
|---|---|---|
| string:concat | **0.58** | 最快；噪声大，按实测下限记 |
| dispatch:empty-loop | 0.38 | 分派本身 |
| object:allocate | 0.19 | `DefineField` 每字段一次插入 |
| array:push | 0.19 | 元素向量快路径（曾掉到 0.07，见 `m12-plan` 末） |
| global:read | 0.18 | 属性表线性扫描 |
| array:map | 0.17 | — |
| dispatch:arith | 0.16 | 分派 + 算术 |
| array:indexed | 0.15 | — |
| call:loop | 0.15 | — |
| property:monomorphic | 0.15 | 属性表线性扫描 |
| **property:polymorphic** | **0.14** | 同上 |
| **property:method-call** | **0.13** | 调用本身 |
| **call:recursion** | **0.10** | `match` 分派占 39.5%（Rust 表达不了 computed goto） |

抖动幅度与「怎么判回归」见 §1（`below floor` 的行数是 1–3 个，不是固定值）。

### 现在的头号问题

**不是性能，是「门禁覆盖不到的地方」——而且这一类还在产出，有两种形态。**

形态一：**没人问的问题。** 这一轮发现引擎内建面从来没跟参考比过（§4.42，新门禁
`builtin-surface.py`）。

形态二：**被 `skip` 表回答掉的问题。** test262 的跳过理由写着「引擎完全没这功能」，实际
缺的是方法，于是 159 条用例被报成「跳过」而不是失败（§4.43）。`skip` 表是唯一能
**从分母里删掉证据**的地方，所以它是这份文档里最该定期重审的一张表。

上一版的四条缺口全部修完并且都进了门禁；M16 自己剩的三项也已在 2026-12-03 全部闭环
（明细见 §4「M16 剩下的三项」，那一节现在记的是**怎么闭环的**，不是待办）：

| 缺口 | 现状 | 权威记录 |
|---|---|---|
| `import * as std from "std"` / `"os"` | ✅ **已修**。`load_native` 认这两个名字，与全局 `std`/`os` 共用同一份 `exports()` 列表。`--std` 仍是普通对象而不是命名空间（残留差异见 §4.37） | §4.37 |
| `std` 的导出面 | ✅ **已修**。真正缺的只有 `Error`/`urlGet`（原文说缺 5 个是量错了，`Object.keys` vs `getOwnPropertyNames`）；`in`/`out`/`err` 现在可枚举；`os` 删掉了多余的 `SEEK_*` | §4.37 |
| `-d` / `--dump` | ✅ **已修**。报告按参考的表形输出，`JS_ComputeMemoryUsage` 也从「填两个字段」变成填全部；`-q -d` 的 instantiation 计时一并实现 | §4.37 |
| Windows | ✅ **已修**。`quickjs-host` 新 `sys.rs` 收平台差异（`errno`/`Handle`/`oflag`），`os` 逐函数 `cfg`；10 个 crate 零错误零警告，CI 的 `host (windows-latest)` 从 `continue-on-error` 变成真门禁 | §4.38、[`m16-plan.md`](m16-plan.md) §9 |

前三条的门禁是 `scripts/host-gaps.py`（10 个探针，全是 `must`，没有登记中的 gap）
加上 `lang-diff.py` 里的 `test_std.js`（11/12，剩下那条参考自己也失败），再加大脑侧
`crates/quickjs-pure/tests/memory.rs` 的 10 条精确断言（对象的增量必须恰好是 2，属性的
增量必须恰好是 3 —— 「大于零」这种断言抓不到差一）。Windows 那一条的门禁是
`scripts/check-windows.sh`（进 `check.sh`）加三个两边都跑的测试文件：
`fs_portable.rs`（15 条，文件面）、`std_file.rs`（10 条，8 条两边都跑：`test_file1`/
`test_file2`/`test_getline` + `FILE` 形状）、`std_portable.rs`（4 条：`test_printf`/
`test_ext_json`）。**这三份合计 27 条在 windows-latest 上执行**，覆盖了 `test_std.js`
里所有不需要参考解释器的断言——「不需要参考解释器」这个分拣标准与理由见
[`m16-plan.md`](m16-plan.md) §9.1。

**为什么这些一直没显形**：上游 `tests/test_std.js` 第 2–3 行就是那两个 `import`，而
`lang-diff.py` 用 `EXCLUDED_FILES` 把整个文件排除了，理由是「需要 `std`/`os` 宿主模块」——
**`m9-plan.md` 的验收基准正是「`test_std.js` 通过」**。一边立验收、一边把验收对象排除掉。
同一个文件现在在 `FILES` 里，那 11 条用例就是这条验收第一次真正被执行。

### v0.14.1 记下的一条新产地

`RegExp.prototype[Symbol.matchAll]` 整个属性不存在，而这一族**同时躲开了全部三个 runner**：
test262 覆盖得到但要几分钟、且刻意不在 `check.sh` 里；`lang-diff.py` 跑上游 `tests/` 的文件，
没有一个把**字符串**传给 `match`；Rust 单测只覆盖「修 bug 那个人当时想到的」。三个缺口各自
都合理，加起来就是一个没人看的角落。

补的是 `scripts/regexp-dispatch.py`（28 条探针，进 `check.sh`，几秒）。两条取舍值得沿用：

- **期望值不手抄。** 每条探针的答案是参考实现自己的输出，`--record` 录进脚本；有参考构建
  时每次运行都重新求一遍并比对，对不上报 `harness:` 错。手写期望值是给 bug 准备的第二个
  住处——`bench.sh` 的「记录值」读到文件里第一张表、对所有用例都通过，就是同一类事故
  （§5 最后三行；教训写的是「一个永远绿的检查比没有检查更糟」）。
- **门禁要反向验证。** 故意把一条记录改错，确认它变红（`exit=1`），再恢复。没被反向验证过
  的断言只是「跑起来了」。

它当场抓到 test262 **没抓到**的一个 bug：`ToString(result[0])` 走了 lossy 的 `String` 路径，
`"𠮷".match(/./g)` 的两个半代理对都变成 U+FFFD（`charCodeAt` 是 `65533,65533` 而不是
`55362,57271`）。test262 那几条只比 `length` 和 `===` 到同样构造的字符串，看不出码元被换了
内容——**这提示下一类盲区不是「没测的方法」，是「测了但比对不够锐利的断言」**。

---

## 4. 下一步按什么顺序

**先补验证，再修功能。** 理由在 §3 的「现在的头号问题」：上一版那四条缺口全部落在
`check.sh` 覆盖不到的地方，而 `check.sh` 本身很严（26 个数字、三段 C ABI、91/97 差分）——
严的门禁加上一个整块没人测的宿主层，等于「绿得没意义」。**四条里三条已进
`scripts/host-gaps.py`，第四条（Windows）进了 `scripts/check-windows.sh` 与
`crates/quickjs-host/tests/fs_portable.rs`。** 剩下要小心的是同一类盲区的新产地，判断标准
不变：**一处代码如果在本机门禁里跑不到、在 CI 里也只跑一次，它就等于没测。**

### 第 0 批：让缺口能被自动发现（✅ 已完成）

| 动作 | 结果 |
|---|---|
| 三平台 CI 矩阵 | ✅ `.github/workflows/ci.yml`。`engine` 三平台、`host` 两平台跑 `check.sh`、`windows-host` 是 `continue-on-error` 的已知缺口 |
| `test_std.js` 进差分 | ✅ 11/12 通过（余下一条参考自己失败） |
| 给 `-d` 加「输出非空」断言 | ✅ `scripts/host-gaps.py` 的 `dump:short`/`dump:long`，当时登记为 gap，第 2 批已转成 must |

**这一批的价值不是修复，是止损**：不做它，后面每一步修完都会重新滑回「没人测」的状态。

顺带发现并修掉一条：`m15-capi.sh` 在非 ELF 平台上 `exit 2`，所以**这台 macOS 机器上
`check.sh` 此前从来不是绿的**。现在它响亮跳过，而 C ABI 的 211 个符号只在 CI 的 ubuntu
任务里跑。

### 第 1 批：`import 'std'`/`'os'` + `std` 的导出面（✅ 已完成）

原文估算 1–2 天，实际改动比预算小（基础设施都在），但**比计划多牵动三处**：
`quickjs-pure` 新增 `HostSurface`（`Context` 与 `Interp` 都能装宿主模块；模块加载器只拿得到
后者）、`os.setTimeout`/`clearTimeout` 从 `timers::install` 并入 `os::exports`（否则
`import "os"` 看不见它们）、以及 `os.SEEK_*` 这三个多余导出被删掉（参考只在 `std` 里有）。

落地的三处入口，供第 2 批参照（也供 M16 的 `cfg` 裁剪）：

- `quickjs_host::std::exports` / `quickjs_host::os::exports` —— **成员只有这一份**；
- `quickjs-cli/src/modules.rs` 的 `load_native` 认 `"std"`/`"os"` 两个名字；
- `quickjs-pure` 的 `HostSurface` trait —— `Context`（`--std` 启动时）与 `Interp`
  （模块加载中）都实现它，宿主模块代码因此只有一份。

### 第 2 批：`-d` / `--dump`（✅ 已完成）

**落地方式与计划不同，而且值得记下来**：计划说「要有这些计数器才谈得上对齐」，实际上
一个计数器都没加。做法是**量而不是记**——`Heap::for_each_live` 遍历活动盒子，把每个值以
`&dyn Any` 交出来，报告侧 downcast 后累加。理由和 `Heap::measure_used` 拒绝维护运行总量
的理由是同一条：计数器要在两百个定义属性、压元素的地方各加一次，漏一处报告就静默错，
而测量不会漏。参考的 `JS_ComputeMemoryUsage` 同样是遍历（走 `gc_obj_list` + 按
`gc_obj_type` 分派），所以这是同一个设计，不是替代品。

代价是 `Header` 多一个函数指针（`visit_fn`，每盒 8 字节）。`bench.sh` 的校验和没动。

| 行 | 真假 |
|---|---|
| `memory allocated` | 真——活动盒子数与它们的总字节 |
| `strings` / `objects` / `  properties` | 真——字符串按字节，属性按槽位容量 |
| `  shapes` | **恒 0**，打印成 `(not modelled)`：这个引擎没有隐藏类共享 |
| `bytecode functions` / `  bytecode` / `  pc2line` | 真 |
| `C functions` | 真——`Native` 与 `Host` 两种 callable |
| `arrays` / `  fast arrays` / `  elements` | 真；本引擎没有字典表示，所以两者只差空/非空 |
| `binary objects` | 真；**视图不重复计字节**（字节归 buffer） |

**顺带修掉两条 `--memory-limit` 的 CLI 分歧**（`-d` 与限额一碰就露出来）：
`--memory-limit 100000` 原来是 **panic，退出码 101**（`from_async::install` 里那句
「装不上就是引擎 bug」的 panic），现在按 `qjs.c` 的样子打 `qjs: cannot allocate JS context`
并退出 2；`--memory-limit 0` 原来被当成「一个字节都不给」（因为值直接传给了
`JS_SetMemoryLimit`，而 C API 那边 0 确实是这个意思），现在按 `qjs.c` 的 `if (memory_limit != 0)`
守卫当成「不改默认值」。两条都进了 `host-gaps.py`（`limit:too-small` / `limit:zero`）。

三处值得单独记的：

1. **`-q -d` 的 instantiation timing 也实现了**（参考的 `qjs.c` 里 `empty_run && dump_memory`
   那段，100 次取最优）。但我们必须先 `ctx.global()` 把 realm 逼出来——`Context::new` 是惰性的，
   而参考的 `JS_NewContext` 是急的，不逼就是四个空操作。实测 **1.31 ms**，参考 0.069 ms：
   这是建 realm 的真实成本差，不是 bug，但谁要动启动性能就从这里入手。
2. **`JS_ComputeMemoryUsage` / `JS_DumpMemoryUsage` 从「填两个字段」变成填全部字段**，
   并且和 CLI 走同一个渲染函数，两边不可能漂。`shape_count` 是唯一留 0 的，注释写明了。
3. **测试里量出的语言事实**：脚本顶层的 `var a = {}` 会在全局对象上建属性，`let` 不会。
   第一版测试断言「三个属性」而报告说五个，差别就是这个。现在两条都断言
   （`objects_and_properties_are_counted_exactly` 用 `let`，
   `a_top_level_var_is_a_global_property` 钉住 `var`），谁也不能漂回去。

**报告第一次给出了可执行的结论**（`-q -d`，空 realm）：

| | 我方 | 参考 |
|---|---|---|
| `memory allocated` | 518737 B | 175872 B |
| `objects` | 571（152 B/个） | 176（64 B/个） |
| `  properties` | 1779 个 / 248320 B | 939 个 / 8400 B |
| `  shapes` | 0 | 120 个 / 19392 B |
| `C functions` | 501 | 113 |
| instantiation | 1.319 ms | 0.061 ms |

**一句话：属性表占了总内存的 48%（29.6× 字节），而它正是 `shapes` 缺位造成的。** 一个属性槽
在这里 80 字节（`PropertyKey` 24 + `Property` 56，再乘 Vec 的 1.75× 容量余量），参考约 9 字节，
因为它把 939 个属性塞进 120 个共享 shape。多付 19 KB 换来属性表小 30 倍，净赚。
**要动就是动对象模型**，已按 NFR-2 的已知缺口归档，不要当成「顺手优化」。
NFR-3 的「空 Runtime < 1 MB」两个口径都满足（519 KB / 176 KB）。

### 第 3 批：Windows（✅ 已完成，2026-12-03）

方案 C 落地：`quickjs-host` 在 `x86_64-pc-windows-gnullvm` 上零错误零警告，CI 的
`host (windows-latest)` 从 `continue-on-error` 变成真门禁（clippy + `cargo test`）。
细节在 [`test262-status.md`](test262-status.md) §4.38「修法」与
[`m16-plan.md`](m16-plan.md) §9，这里只记三件能省下下次工时的事。

**一、第 2 步（描述符表抽象）比计划便宜三倍，因为一句观察。**
计划担心「怎么在 Windows 上伪造 fd 数字表」，实际不需要伪造：**`std::fs::File` 就是 Unix
的 `OwnedFd`，也是 Windows 的 `OwnedHandle`**，两边都实现 `Read`/`Write`/`Seek`。把
`Handle::File` 定义成 `std::fs::File` 之后，读/写/seek 一行平台代码都没有，而计划
§2.3(b) 要的 64 位 seek 是白送的。只剩槽位号要自己分配（`HANDLE` 没有 `int`），而它对
脚本不可见。新文件 `quickjs-host/src/sys.rs` 把平台差异收成三个点：`errno`、`Handle`、
`oflag`（`O_CREAT` 在 POSIX 是 0o100、Windows CRT 是 0x100 —— 照抄 POSIX 会让 Windows
脚本静默开错东西）。

**二、计划里「照抄参考」的三处，有一处不能照抄。**
`os.setReadHandler` 参考用 `WaitForMultipleObjects`，但**控制台句柄不是可等待对象** ——
后者在它上面立刻返回且永远返回。改用 `GetNumberOfConsoleInputEvents` + 1 ms 轮询。
另外两处（二进制模式、64 位 seek）照抄是对的。

**三、Windows 的 errno 有两个词表，而失误是静默的。**
参考报 CRT 的 `errno`（它调 `_open`/`_read`），Rust 的 `raw_os_error` 给 Win32 码
（`ACCESS_DENIED`=5 而非 `EACCES`=13）。所以有一张 `win32_to_crt` 表。**更进一步：
errno 不能借道 `io::Error` 传递** —— 我造过一个 `io::Error::from_raw_os_error(EBADF)`，
调用方再翻译一次，于是 9 被当成 `ERROR_INVALID_HANDLE`，落进 `_ => EIO`，CI 报出
`read-write-only -5`（参考答 `-9`）。现在 `Handle::read` 直接的返回类型是
`Result<_, i32>`，**类型自己说出这是 errno**。

**这一批新加的、以后别再拆掉的门禁**（比修复本身更值钱）：

| 门禁 | 抓到过什么 |
|---|---|
| `scripts/check-windows.sh`（进 `check.sh`，clippy + `check -D warnings`，无 target 时响亮跳过） | `transmute from a type to itself` —— 而这条在 `cargo check` 下**根本不出现**，宿主平台从不编译 `#[cfg(windows)]` |
| `crates/quickjs-host/tests/fs_portable.rs`（15 条，两边都跑） | 读只写句柄答 `EACCES`（应 `EBADF`）；`lstat` 对符号链接答 `S_IFREG`（应 `S_IFLNK`，`lang-diff` 从 91/97 掉到 90/97 才发现） |
| `sys.rs` 两条单元测试 | 18 个 errno 两两不同（手写表只有这两种错法）；`win32_to_crt` 的 7 个码（**只跑 Windows**，此前没有任何机器执行过这张表） |

**为什么这三条非加不可**：`quickjs-host` 原有 8 个集成测试**全部**是 `#![cfg(unix)]`，
所以 `cargo test -p quickjs-host` 在 windows-latest 上等于什么都没证明。这和 §3 那条教训
同族 —— 门禁覆盖不到的地方，绿就没意义。

**四、编译期绿了之后，还有两个「答错话」的。**
逐函数对着参考的 `_WIN32` 分支走一遍，又发现两个过得了 `check-windows.sh` 的 bug：
`std.popen` 硬写 `sh -c`（Windows 的 `PATH` 里没有 `sh`，于是每次调用 `ENOENT`、返回
`null`、`.errno` 把错推给脚本）；`os.setReadHandler` 在 Windows 上接受非 stdin 的 fd
（`fds.rs` 的 `ARBITRARY_FDS` 注释写着「调用方会检查」，而**没有任何代码读它**，于是
handler 注册成功、永不触发）。前者按平台选 shell，后者非 stdin 一律 `TypeError` ——
**后者故意偏离参考**，参考在该分支上也接受任意 fd 然后永不触发。教训是
**编译期门禁抓不到「答错话」**，只有「对着参考逐函数走一遍」能抓到；抓到之后要立刻变成
测试（`fs_portable.rs` 因此从 13 条变 15 条），否则下一个读代码的人还会以为那片是干净的。

**第 3 条当时没完全达成，2026-12-03 按 B 路补上了**：`m16-plan.md` §6 第 3 条要求
Windows 上跑 `test_std.js`。它需要参考解释器做比较，而那是 Unix C 构建，所以 CI 跑的是
三个两边都跑的测试文件（合计 27 条断言）。「文件面等价」现在有断言，「与参考逐字相同」
仍然没有 —— 那是**刻意的**，不是欠账：在 Windows 上编参考实现在判据上不可信，理由与分拣表
见下面的第 1 项与 [`m16-plan.md`](m16-plan.md) §9.1。

### 第 6 批：`json-parse-with-source`（✅ 已完成，+25）

**这一批的价值几乎全在「顺手量了旁边」的三条既有缺陷上**，见 `test262-status.md` §4.44：

1. **内部槽泄漏到 `Object.getOwnPropertySymbols`。** 全引擎的，不只是 JSON：
   `Object.getOwnPropertySymbols(new Error("x"))` 列出两个引擎记账符号，参考是 0 个。
   改法是 `internal_slot` 用 `JsSymbol::hidden`（`private` 标记，`[[OwnPropertyKeys]]`
   按它过滤）。**下一个该查的是**：`-d` 的 dump 走
   `own_property_keys_in_definition_order`，它**不**过滤 private，所以隐藏槽会不会出现在
   内存报告里，值得拿参考对一次。
2. **`JSON.parse` 没跑 `ToString`**（用了不会失败的 `to_js_string`）。这类错误在仓库里可能
   还有：搜 `to_js_string()` 的调用点，问「这里规范要的是 `ToString` 还是 `String`」。
3. **`JSON.parse` 比 RFC 8259 宽松**：`01`、`1.`、`-01` 都进得去，因为扫描是字符类连续串
   加 `f64::from_str`。严格方言现在按 RFC 的 `number` 产生式校验，扩展方言
   （`std.parseExtJSON`）保持宽松。

第 2、3 条 **test262 没有用例覆盖**，是自己的探针抓到的——`JSON.parse("01")` 一直答 `1`
而没人发现，因为它「看起来就对了」。

另外一条要接着用的判据：**skip 的理由如果描述的是一个 bug（「reviver 只被传两个参数」），
它就不再是 skip，是欠账。** 这一条当初同时盖住「两个属性不存在」和「少传一个参数」两件事，
前者是缺接口、后者是答错话，靠一条 skip 一起打包了 21 条用例。

### 第 5 批：两个「被 skip 占掉」的提案（✅ 已完成，+168 / −1）

**这一批的收获不是那两个提案，是「`skip` 表会吃掉缺失」这条结构性教训。**
`await-dictionary` 与 `uint8array-base64` 两条跳过的理由都写着「引擎完全没这功能」，
实际缺的是**方法**：`using`/`await using` 从 v0.14 就编译了，缺的是
`Promise.allKeyed`/`allSettledKeyed`。159 条用例被报成「跳过」，读起来像「与本题无关」。
判据记在 `test262-status.md` §4.43：**跳过的理由必须回答「本引擎缺什么原语」，不能回答
「本引擎缺这个接口」**——后者就该是红色的失败。检查一遍现有 `MISSING_FEATURES` 是下一步
最划算的事：`ShadowRealm`（61 条）、`json-parse-with-source`（21 条）、
`regexp-duplicate-named-groups`（15 条）里，`json-parse-with-source` 与
`regexp-duplicate-named-groups` 同样是**接口级**的理由，值得按同一条判据重审。

补的时候被遮住的三处**既有**错答案，都比提案本身值钱：

1. **`remainingElementsCount` 少一个基数。** 参考从 1 起，那个 1 是「循环还在跑」的标记。
   只有「`then` 同步回调」才显形：自定义构造器的 `resolve` 可以立刻 `onFulfilled`，第一个
   元素 settle 就把计数压到 0，**用部分结果提前 resolve**。四条早已红的用例跟着转绿。
   修好之后「元素 i attach 前计数是几」不能由 i 算出来，所以有了 `bump_remaining`。
2. **`any` 全部同步拒绝时 `AggregateError.errors` 是空数组。** 那条路径原本只被「空迭代」
   走到，写的是 `Vec::new()`。
3. **`NewPromiseCapability` 的 executor `length` 是 1，规范是 2。** 只有自定义构造器能看见。

**一条这次被证实两次的判据**：*「断言某些东西会抛」的用例，在被测功能缺失时几乎总是空过*。
`getOrInsert.call(new Set())`（§4.42）和
`sliceToImmutable/this-is-not-detached`（§4.43）是同一形态——后者加 `immutable-arraybuffer`
到跳过表后从 PASS 变 SKIP，差分报 −1，而那 −1 一直是空过的。**差分表里的「回归」要先查
是不是空过被收走，再查是不是真坏了。**

`Uint8Array` 的 base64/hex 是手写状态机（NFR-7 不许第三方依赖），因为 `setFromBase64` 的
`{read, written}` 与「出错前写进去的字节要留下」都是**循环的性质**，不是库函数返回值的性质。

### 第 4 批：内建面对账门禁 + 补齐 31 条属性（✅ 已完成，+150 例）

**做法与理由写在 `test262-status.md` §4.42，这里只记三件下次能省工的事。**

**一、怎么找到的：不是读代码，是把两边的属性面 dump 出来 diff。** 引擎内建面此前没有任何
门禁——`host-gaps.py` 只管 `std`/`os`。60 行脚本就能枚举 `globalThis` 每个属性的自有属性
加描述符形状，第一次跑就列出 48 条缺失、2 条描述符形状不同。这类缺口是「响亮失败」
（`TypeError: undefined is not a function`），所以不会静默错答案，但也因此从来没人当成
bug 去查：调用方看起来写错了。三个实例：`Symbol.matchAll`（§4.39）、
`Promise.allKeyed`（89 条 test262 被记成 skipped）、`String.prototype.toLocaleLowerCase`
（52 条失败）。

**二、补的过程里被抓到两条「答错而不报错」，都值得记住：**

* 集合存储不归一化 `-0`：查表早就是 `SameValueZero`，所以错的只有*存储*——
  `Object.is([...new Set([-0])][0], -0)` 是 `true`。`getOrInsert` 的用例把它逼出来。
* `Map.prototype.getOrInsert.call(new Set(), …)` 不抛：`Set` 与 `Map` 在这里共用一套表示，
  所以 `RequireInternalSlot(M, [[MapData]])` 必须显式查。**这两条用例在方法存在之前是
  *空过*的**——`undefined` 也抛 `TypeError`，断言恰好成立。凡是「断言某些东西会抛」的
  用例，在功能缺失时都是空过的，靠它们发现缺失是不可能的。这条比 bug 本身值钱。

**三、留下的 17 条 `KNOWN` 不是「不做」，是「登记了、有理由、会变红」。**
`Promise.allKeyed`（89 条跳过）、`Uint8Array` 的 base64/hex（70 条跳过）、`JSON.rawJSON`
（21 条跳过）是**提案**；`Error.prototype.stack` 是访问器而我们是实例数据属性；immutable
`ArrayBuffer` 一族与 `Math.f16round` 是没进要求的提案；`Set.groupBy`、`RegExp.compile` 是
Annex B。下一位要动它们时，先删 `KNOWN` 条目看门禁变红，再实现——顺序反了就会以为已经
覆盖。**顺带记一条观察**：`-v` 会列出「我们有、参考没有」的属性，其中有
`TypedArray` 构造器上的 `_element` 内部槽——它是可枚举自有属性，脚本能看见，值得单独查。

这一批的 8 条 Rust 断言在 `crates/quickjs-pure/tests/builtins.rs` 末尾（204 条全绿），
期望值都来自参考：`atanh(0.5)` 那一条按「差 1 ULP」写成近似，其余逐位相等。

### M16 剩下的三项：2026-12-03 全部闭环

2026-12-03 收工时记了三项「计划做完但验收没达成」。这里是**它们怎么闭环的**，以及每一项
留下的那条判据 —— 因为三项里有两项的真实教训是同一句：**「计划做完了」不等于「验收全
达成」，而「验收没达成」有时是代码缺，有时是验收写错了。**

#### 1. Windows 上跑 `test_std.js`（✅ 已按 B 路闭环）

`m16-plan.md` §6 第 3 条要求「Windows 上 `test_std.js` 的若干用例通过」。收工时两条路：

| 路 | 做什么 | 成本 | 问题 |
|---|---|---|---|
| A | 在 Windows 上装 MinGW/msys2，把参考解释器编出来，让 `lang-diff.py` 在那边跑 | 1–2 天，`setup-oracle.sh` 要 port 成 PowerShell | **判据不可信**：参考自己也不是 MSVC（`Makefile:92` 走 `x86_64-w64-mingw32-`，`quickjs-libc.c:69` 无条件 `#include <pthread.h>`），跑出来的差异会混进 MinGW 与 ucrt 的 libc 差异 |
| B | 把 `test_std.js` 里**不需要 oracle** 的断言搬成两边都跑的 Rust 用例 | 半天 | 无 |

**选了 B，理由不是成本低，是 A 的产出被高估了**：花两天买到一个判据本身可疑的门禁，
正是 §3 讲的「绿得没意义」的另一种形态。

分拣标准只有一句：**这条断言要不要一个别的解释器才能判对？** 落地结果——

| 文件 | 条数 | 覆盖 |
|---|---|---|
| `tests/fs_portable.rs` | 15（未动） | `test_os` 的文件面 |
| `tests/std_file.rs` | 10，其中 **8 条两边都跑** | `test_file1`/`test_file2`/`test_getline` + `FILE` 形状、`RangeError` 边界、`std.out` 的 sink |
| `tests/std_portable.rs` | 4（新） | `test_printf` 的 15 个格式串、`test_ext_json`、以及「扩展方言不污染 `JSON.parse`」 |

**`std_file.rs` 从 `#![cfg(unix)]` 变成逐测试 `cfg` 本身就是一处修正**：整文件 gating 的
理由原本只有 `popen` 和 `os.pipe` 两条，代价却是把 `std.tmpfile`/`puts`/`getByte`/
`getline`/`readAsString` 一起藏进了 Unix —— 与 `lib.rs` 的模块级 `#[cfg(unix)] pub mod os`
是同一类错，只是小一号。留在 Unix 的两条（`test_popen`、`fdopen(os.pipe())`）**不是能力
缺失**：`std.popen` 在 Windows 上跑 `cmd /c`（`fs_portable::popen_uses_the_platform_shell`
钉住这一点），缺的是测试里的命令文本（`echo hello`/`exit 3` 是 `sh` 语法）。

**判据已达成**：`m16-plan.md` §6 第 3 条的「通过」改成「那 11 个函数里的每一条断言都在
Windows 上有对应的 Rust 用例」，口径与分拣表写进 §9.1；`test262-status.md` §4.38 记 27 条。

#### 2. `Worker` 在 Windows 上不存在（✅ 更早就写进 NFR-8 了，是这份文档没跟上）

收工时判断「这句话只活在 `m16-plan.md` 里，NFR-8 一句边界都没带」。**那是错的** ——
`faa6d7a` 已经给 NFR-8 补上了这句：

```
**边界**：Windows 上没有 `Worker`（上游靠 MinGW 的 winpthreads 才有，MSVC 编不过），
没有 `exec`/`waitpid`/`pipe`/`dup`/`kill`/`lstat`/`symlink`/`readlink`——与参考的
`_WIN32` 分支逐条一致
```

所以这一条留下的教训不是「去改 requirement」，而是**收工时对文档的判断也要 diff 一下
再写**：我按记忆写待办，而记忆比 `git log` 慢了一个提交。`git log -S` 是这类判断成本最低
的验证方式（`git log -1 -S'Windows 上没有 \`Worker\`' -- docs/requirements.md` 直接指到
`faa6d7a`）。

**这一条仍然不要实现 `Worker`**：它是「上游自己也没有」的东西，做了等于替 MSVC 造一个
winpthreads 的替代，与「对齐参考」的目标相反。

#### 3. msvc 与 gnullvm 的分工（✅ 已覆盖，但别再写错话）

收工时我一度以为「MSVC 没验过」，那是错的，值得记下来防止下次重犯：

| 谁 | 跑在 | 目标 |
|---|---|---|
| CI `host (windows-latest)` | windows-latest 原生 | `x86_64-pc-windows-msvc`（ucrt） |
| 本机 `scripts/check-windows.sh` | 这台机器（Linux） | `x86_64-pc-windows-gnullvm`（MinGW CRT） |

两个都绿，所以**两套 CRT 都过了**。而 `fs_portable.rs` 与 `std_portable.rs` 里的 errno
断言用**常量**而不是数字，所以它们不依赖哪套 CRT —— 这不是漏洞，是刻意的（见 §4.38）。

别再写「只验了 gnullvm，msvc 没验」。

#### 收工时的 CI 状态（历史记录，只对 2026-12-03 那个晚上有效）

* run **46888058718** = **X**，但**只有 `engine (macos-latest)` 的结论是 `cancelled`**：
  它排队排了 15 分钟（GitHub 的 macOS arm64 容量提示就挂在 annotation 里），被我下一次
  push（`faa6d7a`）的 `concurrency: cancel-in-progress: true` 掐掉了。**不是代码红。**
* run **46892655614**（`faa6d7a`）收工时在排队；次日 `fh run list` 显示
  **46893315367 全绿（7m10s）**。
* **教训（新学到的，长期有效）**：`cancel-in-progress: true` 加 macOS 排队 15 分钟 = 下一个
  push 会掐死上一个 run 里还在排队的 macOS job，**run 变红而代码没问题**。判断真红还是被
  掐，看 step 级 `conclusion`（`cancelled` 对 `failure`），别只看 run 级的 X：
  `gh api repos/qiu.../actions/jobs/<id> | jq '.conclusion, [.steps[]|{n:.number,c:.conclusion}]'`。
  要么接受这个噪音，要么把 `engine` 的 macOS 那格从 `cancel-in-progress` 里摘出去 —— 至今
  没动，因为它也可能是「运行中的 job 被掐」，那种情况取消是对的。

#### 如果只有半小时

**这个队列现在是空的。** 三件事都闭环了；下一轮该做的不是接着修 M16，而是从
`requirements.md` 的里程碑表里挑新的工作（M10c 早期错误是长尾，M12 性能已按「已知缺口」
归档、判据不下调）。接手时先看 §1 的两条命令能不能跑绿，再决定动什么。

### 性能（NFR-2）不在这个队列里

**别把它当成待办。** 它已按「已知缺口」归档，判据不下调，依据是自耗采样：
`execute` 的 `match` 分派占 39.5%（Rust 表达不了 computed goto），`push_frame`+`pop_frame`
合计 24% 且逐项压过只剩个位数，**所有可压项加起来不到 5% 而需要 15%**。
帧缓存与 `unsafe` 操作数栈两条路线都已实测证伪并留了记录
（`docs/requirements.md` §4「NFR-2 的已知缺口」、`docs/m12-plan.md` 第九至十二步、
`docs/nfr-6-discussion.md` §26）。要动它得是架构级改动，不是再叠一轮 1%。

---

## 5. 已经踩过的坑，别重复

**两条都是“答错”而不是“崩溃”，这是最贵的类型。**

| 坑 | 症状 | 教训 |
|---|---|---|
| `peek` 用 `ptr.read()` 按位复制 | 同一个 `Gc` 两个所有者 → `NaN` | 裸指针操作数栈我试了两次，两次都在几分钟内写出答错的代码（`docs/nfr-6-discussion.md` §2） |
| 寄存器 `sp` 与 `Vec::len` 不一致 | `dispatch:arith` 答 3（应为 15000006） | 同上 |
| 复用缓冲忘 `clear` | 池里含 GC 根 → `FinalizationRegistry` 永不触发 | 池化必须清空，测试抓到了 |
| 全局缓存短路问 `frame().local_vars` | 漏掉 `ClosureEnv` 的 eval 变量 → `test_with` 报 `ReferenceError` | 必须走 `visible_local_vars()` |
| `append_in_place` 用 `utf16_len()` 查上限 | 扁平串全文扫描 → 149ms 变 **16.6s** | 就地追加后字符串一直扁平，长度检查要用 O(1) 的字节数 |
| `x += "a"` 的两个条件写成一条 `if let` 链 | 模式不匹配时值已被取走丢弃 → `"undefineda"` | `take_loc` 单独做，每条不追加的路径都把值放回 |
| `bench.sh` 的“记录值”读到文件里**第一张**表 | 回归检测对所有用例都通过 | 一个永远绿的检查比没有检查更糟（`<!-- nfr2-baseline -->` 标记定位） |
| 整模块 / 整文件的 `#![cfg(unix)]` | 缺口不会报错，只会**消失**：`lib.rs` 的 `#[cfg(unix)] pub mod os` 让「Windows 少了什么」看不见（M16 拖了两个发布），`std_file.rs` 的 `#![cfg(unix)]` 让 `std.tmpfile`/`getline` 在 Windows 上零覆盖 | `cfg` 要按**被测的那一件东西**放：函数级、测试级，不是文件级、模块级 |

---

## 6. 文件索引

| 想知道 | 看 |
|---|---|
| 目标与非功能需求（NFR-1…12） | [`docs/requirements.md`](requirements.md) |
| **test262 现在多少、差距在哪、每条修了什么** | [`docs/test262-status.md`](test262-status.md)（§2 数字、§3 失败面、§4.37 宿主层缺口、§4.38 Windows） |
| **Windows 方案的每一步、以及验收口径为什么是「文件面等价」** | [`docs/m16-plan.md`](m16-plan.md)（方案 C：对齐 `quickjs-libc.c` 的 `_WIN32` 分支；§6 第 3 条与 §9.1 是口径） |
| `std`/`os` 怎么设计的、fd 多路为什么分层 | [`docs/m9-plan.md`](m9-plan.md) |
| M12b 每一轮的账、为什么这么排 | [`docs/m12-plan.md`](m12-plan.md)（§4 末是真·指纹 C 表） |
| NFR-6 该不该放开、0.5× 的障碍是什么 | [`docs/nfr-6-discussion.md`](nfr-6-discussion.md) |
| C ABI 层为什么必须位兼容 | [`docs/m15-plan.md`](m15-plan.md) |
| 这轮改了什么 | [`CHANGELOG.md`](../CHANGELOG.md) |
| 解释器 | `crates/quickjs-pure/src/interp.rs`（`run_fast` 快路、`execute_fused` 融合、`step` 慢路） |
| 指令解码与融合 | `crates/quickjs-pure/src/insn.rs` |
| 字符串/值表示 | `crates/quickjs-pure/src/value.rs`（`Wtf8`、`Bytes`、`JsString`） |
| GC 与 `Gc::get_mut` | `crates/quickjs-gc/src/lib.rs` |
| 宿主层（`std`/`os`/事件循环） | `crates/quickjs-host/src/`（`os.rs` 1223 行、`stdio.rs` 811 行是 M16 的主战场） |
| 模块解析 / 内建模块名 | `crates/quickjs-pure/src/module.rs`（`load_native` 钩子在 188 行）、`crates/quickjs-cli/src/modules.rs` |
| 基准 | `scripts/bench/microbench.js`、`scripts/bench.sh`（`--assert` 跑回归判定） |
| 上游 C 源码（对照用） | `oracle/quickjs-master/`（`quickjs-libc.c` 的 `_WIN32` 分支是 M16 的规格） |

---

## 7. 交付模型：直接提交 `main`，**不用 PR**

这个仓库从 v0.1.1 到 v0.10.1 的十个版本**全部是直接提交 `main`**，`gh pr list --state all`
至今为空，也没有 CI workflow。所以：

- **不需要找 PR。** 交付物就是 `main` 上的提交 + 这份文档。换机器时 `git clone` 即得最新
  代码，没有"等合入的分支"要先处理。
- **门禁代替评审。** `scripts/check.sh` 全绿才提交（外加 `bench.sh --assert` 判回归）。
  这是唯一的把关环节，所以它不能是摆设。
- 想改成 PR 流程当然可以，但那要先决定谁来评审、CI 跑什么——**不是换个命令的事**。

## 8. 一条纪律

`scripts/check.sh` 全绿才提交。它已经抓到过：稀疏数组答错、`FinalizationRegistry` 不触发、
`test_with` 的 `ReferenceError`、以及一个永远绿的回归检查。**这些都不是靠读代码发现的。**

---

## 9. 事故：`scripts/publish.sh` 删掉了 Rust 工具链（2026-12-02）

**症状**：跑完 `./scripts/publish.sh` 之后 `cargo: command not found`，`rustc` 也没了，
`/home/q/cot/repo/cargo/` 整个目录消失。已构建的 `target/release/qjs` 还在（所以引擎本身
没坏），但任何新代码都无法编译。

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

这台机器的 `CARGO_HOME` 是 `/home/q/cot/repo/cargo`——真实的工具链目录（cargo 由 cot
管理）。它没有 `config.toml`，于是被判为"已经干净"，原样返回，然后被 `rm -rf` 删掉。

**最坑的地方是它看起来完全成功**：`== metadata` 阶段把所有 crate 的版本号都正确打印了，
`== package` 才开始调 cargo —— 而目录是在 `EXIT` 被删的，也就是所有输出之后。所以屏幕上
没有一行错误，退出码也是 0。

### 修法

`clean_cargo_home` 现在返回**两行**：目录，然后是 `caller` 或 `scratch`。只有 `scratch`
才注册 trap：

```sh
read -r PUBLISH_HOME PUBLISH_HOME_ORIGIN <<<"$(clean_cargo_home)"
if [[ "$PUBLISH_HOME_ORIGIN" == "scratch" ]]; then
    trap 'rm -rf "$PUBLISH_HOME"' EXIT
fi
case "$PUBLISH_HOME" in
    "$PWD"/target/publish-home) ;;
    *) [[ "$PUBLISH_HOME_ORIGIN" == "scratch" ]] && { echo "refusing …" >&2; exit 1; } ;;
esac
```

纵深防御那一段是第二条线：即使答案标着 `scratch`，只要不在本仓库的 `target/` 下就拒绝。
一次错误的代价是一个工具链，而检查是一次字符串比较。

### 验证

四条分支（干净 / mirror / 不存在 / 无 `config.toml`）下只有 `mirror` 返回 `scratch`，
其余都 `caller`。修复后在**本机真实环境**（`CARGO_HOME=/home/q/cot/repo/cargo`，正是会
触发事故的那个配置）跑完整 preflight：工具链跑前跑后都在，`Preflight passed`。

### 教训

1. **`$(...)` 的返回值如果会被 `rm -rf`，它必须携带"我是谁创建的"。** 一个函数有两条返回
   路径、其中一条指向用户资产时，调用者不能只用"值"，还要用"来源"。
2. **退出码 0 + 输出全对，不等于没有破坏。** 这次的删除发生在 `EXIT` trap 里，晚于所有
   输出。验收要检查**副作用**（工具链还在吗），不能只看日志。
3. **`edit_file` 会丢掉文件的可执行位。** `scripts/publish.sh` 改完变成 `100644`，
   `./scripts/publish.sh` 直接 `权限不够`。改脚本后必须 `git diff --summary` 看 mode，
   用 `chmod +x` 补回来——`git ls-tree HEAD` 里是 `100755`。
