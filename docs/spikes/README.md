# 两个 spike：NFR-2 的可达上界（2026-12-16，macOS arm64）

NFR-2 一直是「**已知缺口**」：判据不下调，缺口要靠一次架构级改动关掉。在决定**要不要立
一次解释器重写**之前，得先回答两个问题——不是猜，是量：

1. **平帧（flat frame）能买多少？** 现在每个 JS 调用都推一个 224 字节的 `Frame`、五个
   `Vec`（`args`/`passed_overflow`/`locals`/`cells`/`stack`），还带一个缓冲池。
2. **「`execute` 的 39.5% 自耗 = 分派」这个读法对不对？** 换分派形状/取指方式能买多少？

两个**模型**（不是引擎）就是为这两个问题写的，各一个可独立编译的 `.rs`：

| 文件 | 量什么 | 一页结论 |
|---|---|---|
| [`a-call-cost.rs`](a-call-cost.rs) | 一次调用由什么构成；平帧能省多少 | **−46.4 ns/call**（模型 108.8 → 62.4，−43%） |
| [`b-dispatch-cost.rs`](b-dispatch-cost.rs) | 一条字节码记录要多少 ns；换分派形状能省多少 | **零**（四条假设全被打掉）；唯一确认的收益是 `width` 存字段（0.8 ns/记录） |
| [`empty-loop.js`](empty-loop.js) | 下一次（Linux）`perf stat` 要用的那条循环（`dispatch:empty-loop` 的函数体，`n = 20000000`） | — |

两个文件都**不在 `crates/` 里**：不进工作区、不参与构建、没有依赖。它们用 `rustc`
直接编译，靠把**一个**部件照实写、其余做成桩来隔离变量。

## 怎么跑

```bash
cd docs/spikes
rustc -O a-call-cost.rs   -o /tmp/spike-a && /tmp/spike-a 27 25   # fib 深度 27，25 轮
rustc -O b-dispatch-cost.rs -o /tmp/spike-b && /tmp/spike-b 2000000 # 迭代次数
```

`a` 每个变体打一行 `ns/call`（best of N 轮），`b` 打 `ns/record`。

## 模型的形状（为什么差值可以拿去用）

两个 spike 都是**模型**：`Value` 是 16 字节的 13 变体 enum + `Gc` 形状的引用计数；`Insn`
是 20 字节（与引擎同形）；`fib` 的字节码与 `qjs --dump-bytecode` 出来的 18 条记录逐条
相同。**绝对值不可比**（模型没有 RX/GC 的全部工作），所以能拿去用的是**同一个模型内的
差值**——前提是这个模型能复现项目自己量过的两次消融（一处在参数上多池化、一处在 stack
上少池化）。

**校准（Spike A）：**

| 消融（都相对 `engine`） | 模型 | 历史实测（`nfr-6-discussion.md` §23.5 / §25.1） |
|---|---|---|
| 参数走缓冲池（`pop_n` 用 `drain` 代替 `split_off`） | **+40%** | **+36%** |
| `stack` 不走缓冲池（`vec![Undefined; n]`） | **+41%** | **+35%** |

两个方向都对了，量级也对。所以「平帧相对 engine 省多少」这个**差值**可以带到真引擎上。

## Spike A — 一次调用由什么构成

同一条 `fib` 的字节码、同一种 `Value`、同一条全局读路（`HashSet` 探测 + slot 缓存）、
同一种内存检查，两个解释器：

- **`engine`**：现在的形状——每帧五个 `Vec`、缓冲池、`pop_n` 的 `split_off`、224 字节的
  `Frame`（模型里 96）整块搬进 `Vec<Frame>`、`run_fast` 每次调用后重进并再克隆一次 code 句柄。
- **`flat`**：一条共享值栈、帧就是 `{pc, base}` 偏移、每次调用零分配、callee 值留在栈上
  自己的槽里（`codes` 句柄克隆**故意保留**，所以测到的是帧机制，不是省掉一次引用计数）。

`/tmp/spike-a 27 25`，3 次取中位数：

| 变体 | ns/call | 相对 engine |
|---|---|---|
| `engine` | **108.8** | — |
| `engine/pool-args` | 152.3 | +40% |
| `engine/unpooled-stack` | 153.7 | +41% |
| **`flat`** | **62.4** | **−43%（−46.4 ns/call）** |
| `flat/no-lexical-probe` | 61.9 | — |

`fast_get_plain_global` 在归档的这份里是 `#[inline(always)]`。换成 `#[inline(never)]`
整个家族平移约 +15 ns/call，差值变成 48.0（124.0 → 76.0）而不是 46.4（108.8 → 62.4）：
**杠杆不随这个开关变，绝对值会。**

### 真引擎的两个参照点

| 形 | 每次调用 | 怎么来的 |
|---|---|---|
| `scripts/bench.sh` 的 `call:recursion`（套在 case 函数里的闭包 `fib`） | **174 ns** | 443 ms ÷ 4 次重复 ÷ 635 621 次调用（`fib(27)` 的调用数是 `2·F(28)−1`） |
| 独立脚本的全局 `fib(27)`（**与模型的字节码同形**） | **145–154 ns** | 92–98 ms ÷ 635 621 次；参考实现 13–14 ms → 20–22 ns |

`bench.sh` 的 0.12× 是前者：`443 / 55 ms`。

### 投影（这是这个 spike 的目的）

`call:recursion` 现在 **0.124×**（443 对 55 ms）。平帧从模型里拿走 46.4 ns/call，两种算法：

| 算法 | 假设 | `call:recursion` 变成 | ① ≥0.15× | ② 最慢≥最快之半 |
|---|---|---|---|---|
| **位移** | 那 46.4 ns 是纯帧开销，其余不变 | **0.17×** | **过** | 不过 |
| **比例** | 整块按 `flat/engine = 0.573` 缩放 | **0.22×** | **过** | 不过 |
| （独立脚本同形：0.142× → 位移 0.21×、比例 0.25×） | | | | |

② 的门槛是「最快那一档之半」：本机全量量到最快 `string:concat` **0.70×**（§「本机全量」），
门槛 0.35；canonical 表是 0.61 → 0.31。**0.17–0.22 都够不到 0.31。**

**所以：平帧这一块能兑现 ①，兑不了 ②。** ② 还要另找 1.5–2×（见「2.3×」）。

## Spike B — 一条记录的分派成本

程序是 `dispatch:empty-loop` 按引擎真实形状的 4 条融合记录（`LtLocArgJump → AddImmLoc →
PostIncLoc → Goto`），并且保留了 `predecode` 的布局：被融合的记录仍在数组里、靠 `width()`
跳过。四个 runner 只改取指/分派：

| runner | ns/记录 |
|---|---|
| `engine`（两级 match + `width()` 的 match + `insns.get` + 每次 `frames.last()`） | **1.94** |
| 单一密集 op 空间（融合形式并进同一张表，一次间接跳转） | 3.90 |
| 免检取指 + 帧指针 hoist 进寄存器 | 3.84 |
| 上一条 + `width` 存进记录（不走 match） | **3.00** |

| 假设 | 结果 |
|---|---|
| 单一密集 op 空间更快 | **错**：3.90 对 1.94，**慢 2 倍** |
| 免检取指 + 帧 hoist 能省（相对密集 op 空间） | **错**：3.90 → 3.84，1.5%，噪声级，离 engine 的 1.94 还很远 |
| 大 match 会溢出变慢（1 → 17 → 49 → 97 条臂） | **错**：3.93 / 3.94 / 3.98 / 3.97，**1.00–1.01×** |
| `width()` 的 match 值不值 0.8 ns/记录 | **对**：3.84 → 3.00；唯一确认的、便宜的 B 级收益 |

`Frame` 96 → 224 字节、状态结构体 +2 KB（一次性变体，没归档）：**0**。

**分派地板**（一张 200k 条**随机** trivial 记录的直通，间接跳转不可预测）：
engine 8.54、密集 op 空间 9.51、免检 8.70 ns/记录——三个一起落到同一条地板上。
**任何取指/hoist 改动都碰不到那条地板。**

## 合起来：那 2.3×

同一条循环，**真引擎 4.54 ns/记录**（`dispatch:empty-loop`：363 ms ÷ 20e6 次 ÷ 4 条记录），
**模型 `engine` 1.94**，**参考实现 1.56**（`bench.sh` 那一列 125 ms）。也就是：

> 模型的「引擎形状」几乎和 C 版参考实现一样快，而真引擎比它慢 **2.3×**。
> 而在模型里，把取指/分派的形状换了个遍（B 表），**没有一条**能补上这个差。

所以 **2.3× 不在分派机制上**，在别处：内联进 `execute` 的**臂体**（`read_loc` 过一次
`Gc` 的 `Deref`、`Value::clone` 的引用计数、`numeric_pair()` 的预读、逐指令的检查……），
或者模型没建模的那部分逐记录工作。**这两者现在还没分开。**

**这一条要改 `requirements.md` / `nfr-6-discussion.md` §26 的读法**：`execute` 的 39.5%
是整个符号（含内联的臂体），不是裸的 `match`。§26 的结论（操作数栈免检不值得）没变，
但它给出的理由要换——不是「碰不到分派」，而是**免检取指在模型里本身就是零**。

## 一条诊断性的全量（本机 macOS arm64，2026-12-16，`./scripts/bench.sh`，`BENCH_REPEAT=1`）

| 用例 | 比值 | | 用例 | 比值 |
|---|---|---|---|---|
| `string:concat` | **0.70** | | `property:polymorphic` | 0.25 |
| `dispatch:empty-loop` | 0.34 | | `array:indexed` | 0.25 |
| `dispatch:arith` | 0.34 | | `call:loop` | 0.21 |
| `object:allocate` | 0.34 | | `array:map` | 0.20 |
| `global:read` | 0.33 | | `array:push` | 0.17 |
| `property:monomorphic` | 0.27 | | `property:method-call` | 0.16 |
| | | | `global:write` | **0.12** |
| | | | `call:recursion` | **0.12** |

- **①**：2 条不过（`global:write`、`call:recursion`），各要 +25%。
- **②**：门槛 = 0.70/2 = **0.35** → 14 条里 13 条不过。**② 是相对判据**：任何普适提速都会
  把最快那条一起抬，门槛跟着抬；门槛也**随机器变**（canonical 表 0.61 → 0.31）。
- 这张表**不是基线**：本机（Darwin-arm64）没有 `<!-- nfr2-baseline ... -->` 表，
  `bench.sh --assert` 会回退去读 canonical（Linux）那张并打印说明。要当真就在这台机器上
  按 `BENCH_REPEAT=3` 重测并追加一张带机器键的表。

## Linux（指纹 D）的答案：**2.1× 指令 × 1.33× IPC**，修掉三处出圈调用后是 1.34× × IPC 0.97

2026-12-16，这台 Linux x86_64（rustc 1.100.1，参考实现 `-O2`）。**`taskset -c 2` 钉在
P-core**，每个 runner 3 次取中位数，再减掉启动成本（`qjs -e '1+1'` 10.5M 指令 / 8.4M 周期、
参考 5.3M / 5.1M、模型 `0` 次迭代 3.0M / 3.6M）；一条记录 = `20000000 迭代 × 4 条融合记录`
= 8000 万条。模型那一栏是 `b-dispatch-cost.rs` 的**单跑 engine 版**（`/tmp/spike-b-engine`：
原版取 best-of-N 并 `black_box`，那是给 ns/记录 用的）。

```bash
perf stat -e instructions,cycles taskset -c 2 ./target/release/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 ./oracle/quickjs-master/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 /tmp/spike-b-engine 20000000
```

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎 v0.25.0** | **81.15** | **22.15** | **3.65** | **5.94** |
| 模型 `engine` | 42.36 | 8.68 | 4.86 | 2.32 |
| 参考实现 | 38.86 | 7.96 | 4.85 | 2.14 |
| **真引擎（v0.26.0）** | **52.11** | **11.03** | **4.69** | **2.96** |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.25.0 | 2.09× | 0.75× | 2.78× | 2.77× |
| **v0.26.0** | **1.34×** | **0.97×** | **1.39×** | **1.38×** |

所以「那 2.3×」是**两半的乘积**，不是分派形状（上一节已经用模型打掉了），而是**臂体**：
改前的 `perf report` 里 `read_loc` 与 `to_number` 各占 10.9% / 8.9% 周期、合计 2.0% 的指令
（每迭代两次出圈调用的代价落在分支/取指上），`put_loc` 占 26.4% 的指令。三个融合臂改成
按引用读、就地写、自己比较之后 **IPC 那一半补平了**（4.69 对 4.86），剩下的是纯指令数
（1.34×）。改法与全部数字：`docs/m12-plan.md` 指纹 D 续 4、`docs/nfr-6-discussion.md` §28。

**这个 spike 的用途到此结束**：它把「要不要换分派形状」答成了「不要」，真引擎上的测量再把
剩下的差拆成指令数与 IPC。下一步是 Spike A 的那一块（平帧），或者数那 53 条多出来的指令。

## 对下一步（换到 Linux 之后）

这次 spike 把「要不要立一次架构改动」收窄成了「**哪一块**」：

- **平帧**：有证据（−46.4 ns/call），够 ①。是 M17 的候选第一块。
- **换分派/取指**：四条假设全被打掉，**不要立项**。
- **② 的 1.4–2×**：在「每条记录 2.3×」里——**已定位**（v0.26.0，Linux 上量完）：2.1× 指令 ×
  1.33× IPC，修掉三个融合臂的出圈调用后是 1.34× 指令 × IPC 0.97，见上一节。

**Linux（指纹 D）上的那次测量**（做完了，结果在上一节与 `docs/m12-plan.md` 指纹 D 续 4）：

```bash
# 同一段循环，真引擎 与 模型，各一次；看 instructions 与 cycles 的比值
perf stat -e instructions,cycles taskset -c 2 ./target/release/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 /tmp/spike-b 2000000
```

- **指令数差** → 「做的事多」（臂体工作 / 溢出）
- **IPC 差** → 「做得慢」（缓存、分支预测）

`taskset -c 2` 不能省（混合核心上不钉核，两组计数器会分裂，同一条命令能差 50%——见
`docs/m12-plan.md` 指纹 D 续 2）。
