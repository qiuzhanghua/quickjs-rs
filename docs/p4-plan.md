# P4：NFR-2 的 0.15× 收口与 0.25× 缺口测量（S1–S3）

## 定义来源

P3 在 v0.29.17 完成。P4 不修语义，也不改 test262 分母，只处理 NFR-2 的阶段目标：

- ④ 的阶段目标是 **0.15× → 0.25× → 0.5×**（`docs/requirements.md` NFR-2）。
- v0.29.17 的 14 个基准用例里，只有 `global:write` 还在 0.15× 地板下（0.14×）。
  把这一条抬过 0.15× 之后，14/14 达到 0.15×，这一阶段才算收口。
- 0.25× 另有 **11 条**用例未过，且剩余距离不同。P4 不会在没有测量的情况下直接改引擎。

本文件把 P4 固定为三批，之后按这里记账。NFR-2 ②（离散度）已于 2026-12-21 放弃，
不是 P4 的验收项；0.5× 仍在需求里，但不属于 P4 本轮范围。

## 总览

| 批次 | 主题 | 状态 |
|---|---|---|
| S1 | 用 profile 收掉 `global:write` 的 0.15× 差额，14/14 达到 0.15× | **完成（v0.29.18）** |
| S2 | 对 11 条低于 0.25× 的用例做可复现成本测量，按共享成本桶给出 go/no-go | **测量完成（v0.29.19）— no-go；发布验收 ③ 未通过：最后一次运行 3 条低于记录基线**；2026-12-23 起 ③ 正式豁免为 1.0 门禁、仅作诊断 |
| S3 | 仅当 S2 判 go 时，先做可校准模型/spike，再实施共享杠杆 | **未授权（S2 no-go）** |

每批的共同要求：

- 两个主套件 `test/built-ins`、`test/language` 与 `test/staging` 逐用例不得回退，
  `intl402` 的已知数据缺口不变。
- `./scripts/check.sh` exit 0；`scripts/bench.sh --assert` 的 ① 必须通过，③ 必须测量。
  历史判据要求 ③ 通过；2026-12-23 起 ③ 正式豁免为 1.0 门禁、仅作诊断，脚本仍会 exit 4。
- 性能结论必须来自同机实测，不能用模型估算当作验收值；模型只用于 S3 之前的投影和校准。
- 不做 `intl402` 余下 8 条 CLDR 数据缺口，不修 `test/staging` 的 36 条 both-fail，
  不顺手新增 fuzz、整理文档或扩展 API。

## 已否决、不得重走的路线

这些路线都有过实测结论，P4 不再把它们当作候选：

- 参数走缓冲池、`RECYCLE_SLOTS` 一类槽位回收；
- 换分派形状/取指形状（`docs/spikes/README.md` 的四条假设全部为零或负收益）；
- 把帧缓存提升为 `Interp` 字段；
- 操作数栈免检或引入 `unsafe` 操作数栈；
- 以 NFR-2 ② 的离散度作为优化理由。

## S1 — `global:write` 的 0.15× 收口（完成，v0.29.18）

### 测量

基线（v0.29.17）：`global:write` 428 ms 对参考 62 ms，0.14×；其余 13 条都已 ≥0.15×。

`perf record -e cpu_core/cycles/ -F 999 -g`（5,000,000 次迭代）的自耗前列：
`execute_bytecode` 45.57%、`global_binding` 6.62%（inclusive 10.88%）、`push` 6.60%、
`write_data_at` 6.38%、`put_global` 5.87%。`global_binding` 的 inclusive 差距来自每写出
一次就克隆 `String`（`String::clone` 1.57%，其下 malloc/free），并在
`realm.globals` 与 `realm.lexical_consts` 上各做一次名字查询。读路径
`get_plain_global` 早先已经借用了代码对象里的名字，写路径没有。

### 改动

- `put_global` 改为和 `get_global` 一样持有 `Gc` 代码对象并借用其中固定不变的
  `ClosureVar::name`，不再为每次全局写分配一个 `String`。
- 普通全局 `var` 不再查 `lexical_consts`：只有 `realm.globals` 命中（词法全局）时才需要
  `is_const`。
- 在 `!lexical && scopes_are_plain()` 时先走纯净全局缓存，和读路径的 `get_plain_global`
  对齐；`with`、直接 `eval` 的绑定、eval 作用域等检查在没有这些环境时不可能命中，
  因此不改变语义。缓存未命中时仍回落到原来的完整路径。
- 没有引入新的 `unsafe`，没有改分派形状，也没有动参数池/帧缓存。

### 验收

`BENCH_REPEAT=3 ./scripts/bench.sh --assert`：`global:write` 330 ms 对 66 ms、
**0.20×**（428 ms → 330 ms，0.14× → 0.20×）；14/14 达到 0.15×（最慢
`property:polymorphic` 0.15×），③ 无回退。`./scripts/check.sh` exit 0。
两个主套件、`intl402`、`test/staging` 逐用例与 v0.29.17 相比 +0/−0。

## S2 — 11 条低于 0.25× 的测量与 go/no-go（测量完成，v0.29.19：no-go；③ 未通过，2026-12-23 豁免）

**判定：no-go；S3 未授权。** S2 没有改引擎，没有交付优化。`0.25×` 仍为 **3/14**，
14/14 达到 0.15× 的事实不变。测量树是 v0.29.18；v0.29.19 只增加测量脚本、数据和文档，
并升版本号，引擎与 v0.29.18 相同。下面的墙钟、指令和桶百分比是这棵测量树上的结果，
不是对 v0.29.19 发布树重新采样后的数字；版本号变化会改变链接布局，复跑时允许有小幅
布局差异，但 S2 的判定依据不变。

**v0.29.19 的发布验收没有通过 ③。** 本机 `BENCH_REPEAT=3 ./scripts/bench.sh --assert`
多次 exit 4；最后一次完整运行中 `dispatch:empty-loop` **0.75×**（记录 0.92×）、
`call:recursion` **0.16×**（记录 0.20×）、`string:concat` **0.60×**（记录 0.76×）低于
各自的 15% 容差下限，其余 11 条通过；14/14 仍 ≥0.15×，`0.25×` 仍为 3/14。用同样的
`cargo build --release` 重建的 v0.29.18 tag 在本机 empty-loop 也是 0.76×，而 v0.29.19
没有引擎源码改动。本次 ③ 的失败按链接布局/记录基线不可复现记账，**不写成“无回退”**；
它不是 S2 测量所依赖的判定，但确实是本批共同要求中未通过的一项。**2026-12-23 决定：
NFR-2 ③ 正式豁免为 1.0 门禁，仅作诊断；失败记录保留，豁免不等于通过。**

### 环境与采样

- 机器：Linux x86_64，kernel `7.0.0-44-generic`，Intel i7-13850HX，28 CPU；
  `rustc 1.100.1`、`cc 13.3.0`、`perf 7.0.14`。
- 同一棵树构建 ours 与参考实现，绑定 CPU 2（`taskset -c 2`）。每个用例分别测
  `n` 与进程基线 `n=0`，相减后使用；`S2_REPEAT=3` 取中位数。成本 TSV 的 `n` 是
  microbench 默认值，见下表。
- `perf stat` 采集 `cpu_core/instructions/`、`cpu_core/cycles/`、`cpu_core/branches/`、
  `cpu_core/branch-misses/`；表里列 instructions、cycles、IPC 和分配计数，完整
  branches / branch_misses 两列在 [`s2-cost.tsv`](s2-cost.tsv)。
- 墙钟来自同一次的 `BENCH_REPEAT=3 ./scripts/bench.sh --assert` 输出，`q = ref/ours`。
  bench 为满足 `MIN_MS` 自动放大有效 n：`array:push` 1,000,000 → **2,000,000**、
  `call:recursion` 27 → **108**、`call:loop` 2,000,000 → **4,000,000**，其余相同。
  **墙钟表的 n 不等于成本 TSV 的 n。**

### 分配与记录数：两种口径不能混比

- ours 的分配数用 LD_PRELOAD 的 [`s2-mcount.c`](../scripts/s2-mcount.c) 统计 libc
  `malloc+calloc+realloc` 与 `free`，3 次中位数再减 `n=0` 基线。
- reference 的数来自插桩的临时构建 `target/s2-oracle-instrumented/qjs`，统计
  `js_malloc_rt` / `js_realloc_rt` / `js_free_rt` 的逻辑请求，**不包含 calloc**。
  reference 的 arena 分配器通常不会让每次 JavaScript 分配都调用一次 libc malloc，
  所以两边不能拿 LD_PRELOAD 对等比较。reference 的 0 只表示没有计到对应的逻辑调用，
  **不表示没有分配**。
- `records` 来自独立的临时插桩构建（`QJS_RECORDS`），是确定性计数：每个用例只测
  `n` 与 `0` 各一次并相减，没有做 3 次中位数。reference 没有 records 列，显示为 `-`。
- TSV 的 instructions / cycles / branches / branch_misses / ipc / allocs / frees
  都是**每单位**成本，不是“每条 record”的成本。单位一般是 iteration；
  `call:recursion` 的单位是一次 fib 递归调用，`n=27` 是递归深度，总调用量
  `C(n) = 2*Fib(n+1)-1 = 635,621`。
- `allocs/frees` 是每单位调用次数，不是活堆平衡或泄漏指标，两者可以不相等。

可重放入口见本文末尾。原始 TSV 是 [`s2-cost.tsv`](s2-cost.tsv)。

### 逐 case 成本

| case | n | 单位 | records/单位（ours） | instr ours | instr ref | cycles ours | cycles ref | IPC ours | IPC ref | alloc/free ours | alloc/free ref |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| dispatch:arith | 5,000,000 | iteration | 21.0 | 1818.6895 | 436.2971 | 614.0912 | 97.9196 | 2.9616 | 4.4557 | 0 / 0 | 0 / 0 |
| property:monomorphic | 5,000,000 | iteration | 11.0 | 1408.9290 | 326.1754 | 318.6321 | 59.3430 | 4.4218 | 5.4964 | 0 / 0 | 0 / 0 |
| property:polymorphic | 5,000,000 | iteration | 17.5 | 1930.6511 | 449.7759 | 560.2019 | 84.1822 | 3.4463 | 5.3429 | 0 / 0 | 0 / 0 |
| property:method-call | 2,000,000 | iteration | 16.0 | 3736.4049 | 750.4910 | 854.0451 | 135.7223 | 4.3750 | 5.5296 | 0 / 0 | 0 / 0 |
| global:read | 5,000,000 | iteration | 9.0 | 918.6104 | 240.1289 | 215.8601 | 47.4160 | 4.2556 | 5.0643 | 0 / 0 | 0 / 0 |
| global:write | 5,000,000 | iteration | 9.0 | 1194.7390 | 225.1118 | 249.0127 | 45.1252 | 4.7979 | 4.9886 | 0 / 0 | 0 / 0 |
| array:indexed | 5,000,000 | iteration | 11.0 | 959.9402 | 270.1729 | 311.9431 | 51.6696 | 3.0773 | 5.2289 | 0 / 0 | 0 / 0 |
| array:push | 1,000,000 | iteration | 8.0 | 2812.1663 | 610.0603 | 645.8486 | 114.6563 | 4.3542 | 5.3208 | 3.0000 / 3.0000 | 0 / 0 |
| array:map | 200,000 | iteration | 44.0 | 38117.3326 | 11414.5590 | 12996.5222 | 2247.2744 | 2.9329 | 5.0793 | 55.0001 / 28.0000 | 15 / 8 |
| call:recursion | 27 | call | 8.0 | 1697.8950 | 401.4859 | 517.5038 | 73.2680 | 3.2809 | 5.4797 | 0 / 0 | 0 / 0 |
| call:loop | 2,000,000 | iteration | 12.0 | 1555.1875 | 469.3101 | 433.7364 | 86.7886 | 3.5856 | 5.4075 | 0 / 0 | 0 / 0 |

`array:push` 的 3 次分配来自 native 调用固定路径：`Interp::pop_n` 的参数 `Vec` 一次，
`Interp::call_value` 经 `PropertyKey` / `Wtf8::new` 的 String 与 Rc 两次；它们
**与数组容量增长无关**。`array:map` 的 55 次里，8 次是回调参数的 `vec![...]`，3 次是
native 调用固定路径，其余约 44 次包含每轮外层迭代的闭包或函数对象、8 次回调帧以及
结果数组存储等；**没有按调用点逐项拆分**。55 次分配与 28 次释放不平衡应按对象生命周期
解释，不能据此推断泄漏。reference 侧的 15/8 也受上述逻辑 API 口径限制。

### 墙钟、所需削减与投影

`q = ref/ours`，越高越好；目标 `q ≥ 0.25`。若可削减掉 ours 时间的比例 `s`，则
`q' = q/(1-s)`；要过 0.25 需削减的比例是 `f = 1 - q/0.25`，不是 `q×(1-s)` 之类的
乘法。下表的“单桶需清”是 `f / 该桶占比`；“清空单桶后”是只把该桶全部清零的投影；
“清空可归因桶后”是同时把 slots、property、array、global、frames、gc_alloc 全清空的上界，
**不包括 dispatch，也不包括 startup、unknown、other**。dispatch 是已否决的路线，不计入
可清除份额。

| case | bench n | ours ms | ref ms | q | 需削减 | 最大可动桶 | 清空单桶后 | 单桶需清 | 清空可归因桶后 |
|---|---:|---:|---:|---:|---:|---|---:|---:|---:|
| dispatch:arith | 5,000,000 | 798 | 129 | 0.16 | 36% | slots 11.77% | 0.181 | 306% | 0.181 |
| property:monomorphic | 5,000,000 | 420 | 81 | 0.19 | 24% | property 39.44% | 0.314 | 61% | 0.374 |
| property:polymorphic | 5,000,000 | 740 | 111 | 0.15 | 40% | property 22.29% | 0.193 | 179% | 0.238 |
| property:method-call | 2,000,000 | 454 | 74 | 0.16 | 36% | property 31.92% | 0.235 | 113% | 0.345 |
| global:read | 5,000,000 | 289 | 63 | 0.21 | 16% | global 28.27% | 0.293 | 57% | 0.356 |
| global:write | 5,000,000 | 329 | 64 | 0.19 | 24% | global 29.73% | 0.270 | 81% | 0.302 |
| array:indexed | 5,000,000 | 412 | 69 | 0.16 | 36% | array 14.53% | 0.187 | 248% | 0.211 |
| array:push | 2,000,000 | 350 | 70 | 0.20 | 20% | gc_alloc 29.79% | 0.285 | 67% | 0.777 |
| array:map | 200,000 | 686 | 121 | 0.17 | 32% | gc_alloc 49.65% | 0.338 | 64% | 0.922 |
| call:recursion | 108 | 360 | 71 | 0.19 | 24% | frames 14.07% | 0.221 | 171% | 0.274 |
| call:loop | 4,000,000 | 461 | 95 | 0.20 | 20% | frames 15.90% | 0.238 | 126% | 0.283 |

墙钟比值保留两位小数，因此 `q` 和投影按显示精度引用。S1 的 `global:write`
（330/66，0.20×）与这里的 S2 墙钟（329/64，0.19×）是两次不同的运行，两个数字都保留，
不能互相覆盖。

### 共享成本桶

[`s2-buckets.tsv`](s2-buckets.tsv) 的列是
`case dispatch slots property array global frames gc_alloc startup unknown other`：

| case | dispatch | slots | property | array | global | frames | gc_alloc | startup | unknown | other |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| dispatch:arith | 87.78 | 11.77 | 0.00 | 0.00 | 0.00 | 0.00 | 0.00 | 0.15 | 0.21 | 0.05 |
| property:monomorphic | 49.81 | 8.10 | 39.44 | 0.00 | 0.00 | 0.00 | 1.63 | 0.17 | 0.88 | 0.00 |
| property:polymorphic | 62.48 | 13.36 | 22.29 | 0.00 | 0.00 | 0.00 | 1.35 | 0.05 | 0.46 | 0.00 |
| property:method-call | 45.49 | 1.64 | 31.92 | 0.11 | 0.00 | 13.35 | 6.57 | 0.26 | 0.66 | 0.00 |
| global:read | 57.82 | 10.59 | 0.00 | 0.00 | 28.27 | 0.00 | 2.10 | 0.09 | 1.14 | 0.00 |
| global:write | 62.60 | 0.65 | 0.00 | 0.00 | 29.73 | 0.17 | 6.45 | 0.16 | 0.23 | 0.00 |
| array:indexed | 75.42 | 7.83 | 0.09 | 14.53 | 0.00 | 0.00 | 1.75 | 0.19 | 0.21 | 0.00 |
| array:push | 22.05 | 5.90 | 14.33 | 13.78 | 0.00 | 10.46 | 29.79 | 0.84 | 2.84 | 0.00 |
| array:map | 15.85 | 1.06 | 7.47 | 9.65 | 0.00 | 13.73 | 49.65 | 1.93 | 0.00 | 0.12 |
| call:recursion | 66.41 | 11.94 | 0.00 | 0.00 | 0.00 | 14.07 | 4.71 | 1.11 | 1.77 | 0.00 |
| call:loop | 70.11 | 9.69 | 0.16 | 0.00 | 0.00 | 15.90 | 3.49 | 0.13 | 0.50 | 0.00 |

行合计是 99.46–100.04%，差异来自 `--percent-limit 0.01` 丢弃和两位小数舍入；
不要重算或改数。桶定义：

- `dispatch`：`execute_bytecode` 的未映射部分、`execute_instruction`、
  `Interp::{push,pop,peek,pop_n}`、算术与部分容器操作；这是被否决的路线。
- `slots`：局部变量、参数、单元值、LOC 读写等。
- `property`：字段/属性查找、缓存路径、`fast_field_get`；global 用例中的
  `memcmp/strcmp` 也可归为 global。
- `array`：数组元素与数组专用操作。
- `global`：全局读取、写入与全局环境解析。
- `frames`：调用帧、参数扩展、`push_frame`、`call_value`、`extend_with`、帧/参数缓冲等。
- `gc_alloc`：引用计数（`dec_strong`）、GC 管理、分配/释放、分配器与内核/内存子系统；
  是一个宽桶，不代表单一可改机制。
- `startup`：解析/编译/安装/加载等启动成本，不算可清除运行时成本。
- `unknown`：未解析符号/地址；`array:map` 中作为 `malloc/free` 子链的内核地址归入
  `gc_alloc`。
- `other`：未分类的剩余成本，例如部分 drop glue。

分类由 [`s2-buckets.py`](../scripts/s2-buckets.py) 按**符号与行号启发式**完成，不是
源码级插桩。脚本只使用 `interp.rs` 映射表中的明确行把样本从 dispatch 移到其他桶；
未映射行和歧义容器代码保守留在 dispatch。映射行号对应 v0.29.18/v0.29.19 的
`interp.rs`；改引擎后必须重新核对。**桶表不是精确因果测量。**

### Profile 口径与限制

profile 是另一轮采样：`CARGO_PROFILE_RELEASE_DEBUG=1` 的独立构建放在 `target/s2-debug`，
仅用于符号和行级归因，不用于上面的成本表或墙钟表。事件是 `cpu_core/cycles/`，
`sample_freq = 1999`，`sample_type` 含 `CALLCHAIN`；不要用别的采样频率冒充。
完整自耗报告在测量机器的 `/tmp/s2-perf/full/*.txt`，行级摘要在
`/tmp/s2-perf/lines-summary/*.txt`，都不提交。

前 3 名自耗（程序 self%，保留两位小数）：

| case | 自耗前列 |
|---|---|
| dispatch:arith | execute_bytecode 86.66、get_loc 7.72、put_loc 3.55 |
| property:monomorphic | execute_bytecode 64.26、fast_field_get 16.03、get_loc 4.92 |
| property:polymorphic | execute_bytecode 65.00、get_loc 11.26、fast_field_get 9.80 |
| property:method-call | execute_bytecode 39.27、fast_field_get 10.81、dec_strong 6.46 |
| global:read | execute_bytecode 73.81、get_loc 7.79、memcmp 6.81 |
| global:write | execute_bytecode 56.82、put_global 9.14、execute_instruction 6.27 |
| array:indexed | execute_bytecode 82.39、get_loc 6.02、array_get 4.57 |
| array:push | execute_bytecode 18.46、dec_strong 10.69、_int_free 5.72 |
| array:map | execute_bytecode 9.97、_int_malloc 7.40、malloc 5.62 |
| call:recursion | execute_bytecode 52.81、cell_value 6.57、extend_with 6.50 |
| call:loop | execute_bytecode 59.78、push_frame 7.46、extend_with 6.40 |

限制：

- `perf annotate --stdio -l --symbol '<quickjs::interp::Interp>::execute_bytecode'`
  的行百分比是**该符号内部**占比，要乘以 `execute_bytecode` 的程序 self% 才是程序占比。
  例：mono 的 `interp.rs:12878` 行样本 19.17%，`execute_bytecode` self 64.26%，
  约 **12.3%** 的程序成本移入 property。`execute_bytecode` 的 self 已包含 inline
  行样本，不能再把行样本重复加到总 self 上。
- `interp.rs:0` 是未知行，不能归因；`mod.rs`、`result.rs`、`index.rs` 等内联容器代码
  不能可靠映射为语言操作，保守留在 dispatch。
- **不要**用 `perf report --children` 顶层 inclusive 做父级归因，也不要把同样本中的
  递归符号相加。`perf script` 显示 unwind 链断裂（如 `get_loc` 的父级落到未知地址而
  不是 `execute_bytecode`），`execute_bytecode` 的 inclusive 约等于其 self；使用
  `--children` 时顶层出现多个根且彼此重叠，未知地址可能超过 100%。
- 只可用**分配器子链的 inclusive** 证明 gc 桶包含内核/内存子系统成本，不能把一般
  inclusive 当桶归因或汇总成表。嵌套 sample 不可相加。可靠的 map 分配子链（按样本
  去重，inclusive）：`malloc` 27.54%、`_int_malloc` 26.42%、`finish_grow` 9.58%、
  `cfree` 4.54%、`realloc` 3.10%、`_int_free` 2.89%、`_int_realloc` 2.18%、
  `Wtf8::new` 4.57%、`predecode_inner` 4.17%、`push_frame` 6.10%、`closure` 2.10%、
  `execute_bytecode` 10.05%；对应 self：malloc 5.62、_int_malloc 7.40、
  _int_free 2.81、cfree 1.73、realloc 0.38、execute_bytecode 9.97、predecode_inner
  1.89、closure 1.05、Wtf8 0.34。push 分配子链 inclusive：cfree 8.16%、malloc 3.93%、
  Wtf8::new 2.37%、memmove 0.45%；self：_int_free 5.72、malloc 3.79、cfree 3.11、
  _int_malloc 0.14、execute_bytecode 18.46。这里的分配器子链只用于说明 gc 桶的
  组成，**不声称 malloc/finish_grow 的 inclusive 就是桶总量**。map 的 gc 桶为
  49.65%，其中分配器/内核成本说明“清掉 64% 的 gc 桶”并不对应一个可定位的
  JavaScript 分配点。

### 为什么是 no-go

- **arith、poly、indexed 绝对不可达。** 即使把 slots、property、array、global、
  frames、gc_alloc 全部清零，上界也只有 **0.181 / 0.238 / 0.211**。要再提升只能碰
  dispatch/execute，而这条路线已明确否决。
- **单桶理论候选需要清掉 57%–81%。** 理论上只清空最大桶能让 5 条过 0.25：mono 需清
  61% 的 property、read 57% 的 global、write 81% 的 global、push 67% 的 gc_alloc、
  map 64% 的 gc_alloc。它们只是算术上界，**不是可实施机制，也不是可校准模型**。
  method/recursion/loop 只清单桶仍不足，需要清 113% / 171% / 126% 的最大桶。
- **全清也不构成共享机制。** method/recursion/loop 即使清空全部可归因桶，也只到
  **0.345 / 0.274 / 0.283**；没有共享机制能解释“所有桶都消失”的假设。
- **共享桶关系不足。** property 只能稳定帮助 mono；即使把 method 的 property 全清，
  也只有 0.235。global 只帮助 read/write，gc_alloc 只帮助 push/map，而且后两者的
  所需比例很高。不存在既能解释多条用例差额、又有可校准候选机制、还能把目标用例稳定
  推过 0.25 的共同项。
- 按原定判据，S3 的 go 需要“至少一个共享桶能解释多条用例的差额，**且**候选机制有
  可校准模型”。S2 没有产生这样的机制，表中的比例只是对桶成本的理论裁剪上界；
  S2 也没有修改引擎，因此没有 spike 可作为机制证据。

**结论：S2 判定 no-go，S3 不授权。** 这份表不能解释为进入 S3 的授权；若以后根据新
证据重启 S2，需要另行说明。`0.25×` 仍 3/14，14/14 ≥0.15 不变。

### 可重放的测量入口

补丁和 shim 已提交；插桩后的源码树、临时构建和 profile 数据不提交。临时目录名可
自定，以下命令以仓库根为当前目录：

```sh
# records 临时构建（QJS_RECORDS）
git archive HEAD | tar -x -C target/s2-records
patch -p1 -i "$PWD/scripts/s2-records.patch" -d "$PWD/target/s2-records"
(cd "$PWD/target/s2-records" && \
  CARGO_HOME="$PWD/target/cargo-home" cargo build --release -p quickjs-cli)

# reference 逻辑分配计数
./scripts/setup-oracle.sh
cp -a oracle/quickjs-master target/s2-oracle-instrumented
patch -p1 -i "$PWD/scripts/s2-oracle-alloc.patch" -d "$PWD/target/s2-oracle-instrumented"
make -C target/s2-oracle-instrumented -j"$(nproc)" qjs

# 成本表（会调用 perf stat / taskset，并编译 s2-mcount.so）
S2_REPEAT=3 \
S2_RECORDS_BIN="$PWD/target/s2-records/target/release/qjs" \
S2_REF_ALLOC_BIN="$PWD/target/s2-oracle-instrumented/qjs" \
./scripts/s2-cost.py > docs/s2-cost.tsv
```

`git archive HEAD` 的临时副本里带一份 `scripts/s2-records.patch`，随后在副本上应用它；
这不影响被测引擎。records 构建和 oracle 插桩都只用于测量。重跑成本表会覆盖
`docs/s2-cost.tsv`，应先另存对比，**不要为了重跑改动已提交的数字**。

profile 的等价复现命令（`<case>` 取上表 case 名，profile 文件名把冒号换成下划线；
`<n>` 取 bench 报告的有效 iters）：

```sh
CARGO_PROFILE_RELEASE_DEBUG=1 \
  cargo build --release -p quickjs-cli --target-dir target/s2-debug
taskset -c 2 perf record -e cpu_core/cycles/ -F 1999 -g \
  -o /tmp/s2-perf/ours-<case>.data -- \
  target/s2-debug/release/qjs scripts/bench/microbench.js <case> <n>
```

profile 原始数据不包含命令行，所以上列是**等价复现命令**，不是当时命令行的逐字记录。
桶表由
`./scripts/s2-buckets.py --profiles /tmp/s2-perf --output docs/s2-buckets.tsv` 生成；
它读取 `perf report` 的自耗输出（过滤掉低于 0.01% 的样本）和每个 case 的
`perf annotate` 行级摘要。行级摘要只读按 `百分比 source` 排序的前 45 行。墙钟表的
入口是 `BENCH_REPEAT=3 ./scripts/bench.sh --assert`。

## S3 — 条件性共享杠杆（未授权）

S2 已判 no-go，S3 未授权。只有以后另有新证据并重新通过 S2 判据时，才先做可校准的
模型或 spike，确认共享机制对至少多条目标用例的方向和幅度，再决定是否实施。若实施，
仍需按批次跑 `check.sh`、`bench.sh --assert` 和四套 test262，逐用例 +0/−0，并真实
发布；0.5× 不在本轮承诺内。
