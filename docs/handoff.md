# 交接：换一台机器继续

写于 2026-12-02，提交 `df58448` 之上（v0.13.1；`main` 已推送到 `gh` = `github.com:qiuzhanghua/quickjs-rs`，
工作区干净，无未推送提交，**stash 为空**——没有东西藏在 git 的边角里，全部工作都在提交里）。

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

`main` 上最近 6 个提交是 M12b 的连续五轮，每一轮都自带完整的账：

| 提交 | 内容 |
|---|---|
| `9389c54` | 预解码成定长记录 + 四条超指令 + 整数快路（0.004×–0.18× → 0.06×–0.21×） |
| `8710f37` | 寄存器化 `pc` + 帧缓冲回收 + 全局读缓存（→ 0.07×–0.27×） |
| `173b61c` | `get_loc`/`get_arg`/`put_loc` 内联 cell 检查（dispatch 再快 27%） |
| `8f6bda5` | NFR-6 的取舍记录（两次失败的裸指针实验） |
| `6a0119c` | NFR-2 改成四条可判定的目标 + `bench.sh --assert` |
| `75462f8` | `string:concat` 就地追加（0.05× → **0.52×**） |

**当前 13 个用例：0.11×–0.47×（指纹 B：macOS / M1 Max；中位数 0.52）。** 逐用例的账在
[`docs/m12-plan.md`](m12-plan.md) §4——**那张表是 NFR-2 ③ 的唯一来源**，`bench.sh --assert`
和 `verify-claims.py` 都从它读数字，所以改了实现就要改那张表。

| 用例 | 现在/参考 | 卡在哪 |
|---|---|---|
| string:concat | **0.45** ✅ | 已解决：就地追加 |
| dispatch:empty-loop | 0.30 | 分派本身 |
| array:map | 0.17 | — |
| object:allocate | 0.16 | `DefineField` 每字段一次插入 |
| dispatch:arith | 0.15 | 分派 + 算术 |
| array:indexed | **0.14** | 已解决：整数下标的字符串往返（**不是** `RefCell`） |
| call:loop | 0.12 | — |
| property:polymorphic | 0.10 | 属性表线性扫描 |
| property:monomorphic | 0.10 | 同上 |
| global:read | 0.10 | 同上 |
| array:push | 0.11 | 已解决：原型命中原先不缓存（`a.push` 在 `Array.prototype` 上）；剩下的是调用本身 |
| property:method-call | 0.09 | 调用本身（自有属性，早已命中缓存） |
| call:recursion | 0.08 | `lookup_key` 线性扫描 |

---

## 4. 下一步按什么顺序

按“收益 × 可验证性”，不要按“看起来最像 optimization”：

1. ~~**元素路径去 `RefCell`**~~ **已完成，而且原名是错的**（第六步，见
   `docs/m12-plan.md` §4）。`RefCell::borrow()` 从来不是主因；真正的开销是整数下标被
   `propkey` 转成字符串、再由 `array_index` 解析回来，而 `run_fast` 里根本没有
   `GetArrayEl` 快路。补上快路后 1013 → 478 ms（0.06 → 0.14）。
2. ~~**`CallMethod` 的快路**~~ **已做一半**（第七步）：真正的瓶颈不是调用而是**取属性**
   ——`a.push` 在 `Array.prototype` 上，而缓存只记自有属性。改成缓存原型命中后
   310 → 261 ms。剩下的 `array:push` 0.11 与 `property:method-call` 0.09 卡在调用机制
   本身（每次 ~50 ns），那是下一步。
3. **分派地板（先量，再决定要不要动）**（第八步，见 `docs/m12-plan.md` §4）——最简计数
   循环 `for(i=0;i<5e6;i++){}` 我们 0.20 s、参考 0.02 s，**差约 10 倍**，和属性表/调用/
   隐藏类都无关。`property:*`、`call:*`、`global:read` 全部压在这个基础上，所以它是它们
   共同的上限。**已经试过一个改动（`has_captured_locals` 跳过 `loc_cell` 查询），零收益，
   已回退**——那次实验的教训是：部件找对了也可能让步不够，测量同样要能说"到此为止"。
   真正要动的是操作数栈与帧的表示（每指令一次 `frames.last()`、`Vec<Value>` 的边界检查
   和克隆），那正是 NFR-6 悬着的那片区域：两次裸指针尝试都在几十分钟内写出答案错误的
   代码。**没有先决定 NFR-6 之前不要碰。**
4. **形状/隐藏类**（`call:recursion`、`property:*`、`object:allocate`）——**最大的一次重构**，
   放在最后：它同时动属性表、内联缓存和对象布局，而且它的收益上限受第 3 项压制。

**教训（这两轮各犯一次，都是同一类）**：`string:concat` 猜"rope 造得不好"（实际是
`JS_ConcatStringInPlace`）；第六步猜"`RefCell` 借用"（实际是整数字符串往返）；第七步
猜"`CallMethod` 没快路"（实际是属性查表）。**三次都是先有诊断、后有测量。** 诊断写进
文档前必须先隔离测一遍——`m12-plan` §4 里那些 224 ns / 100 ns / 50 ns 的量测，才是可以
据以动手的东西。

**同类陷阱：把"不能缓存"当成"不缓存"**（第七步）。原注释说原型命中的答案"depends on
more than the object and the name"——这句话是对的，但下结论"所以不缓存"就漏掉了一大块
热点。正确的读法是：那句话是在说**校验要覆盖什么**，不是**所以放弃**。缓存原型命中需要
记录整条走过的链（任何中间层出现遮蔽属性都会改变答案），这个代价完全付得起。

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

---

## 6. 文件索引

| 想知道 | 看 |
|---|---|
| 目标与非功能需求（NFR-1…12） | [`docs/requirements.md`](requirements.md) |
| M12b 每一轮的账、为什么这么排 | [`docs/m12-plan.md`](m12-plan.md) |
| NFR-6 该不该放开、0.5× 的障碍是什么 | [`docs/nfr-6-discussion.md`](nfr-6-discussion.md) |
| 这轮改了什么 | [`CHANGELOG.md`](../CHANGELOG.md) |
| 解释器 | `crates/quickjs-pure/src/interp.rs`（`run_fast` 快路、`execute_fused` 融合、`step` 慢路） |
| 指令解码与融合 | `crates/quickjs-pure/src/insn.rs` |
| 字符串/值表示 | `crates/quickjs-pure/src/value.rs`（`Wtf8`、`Bytes`、`JsString`） |
| GC 与 `Gc::get_mut` | `crates/quickjs-gc/src/lib.rs` |
| 基准 | `scripts/bench/microbench.js`、`scripts/bench.sh`（`--assert` 跑回归判定） |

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
