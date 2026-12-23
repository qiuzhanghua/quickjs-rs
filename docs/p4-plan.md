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
| S2 | 对 11 条低于 0.25× 的用例做可复现成本测量，按共享成本桶给出 go/no-go | 待做（v0.29.19） |
| S3 | 仅当 S2 判 go 时，先做可校准模型/spike，再实施共享杠杆 | 未承诺；由 S2 决定 |

每批的共同要求：

- 两个主套件 `test/built-ins`、`test/language` 与 `test/staging` 逐用例不得回退，
  `intl402` 的已知数据缺口不变。
- `./scripts/check.sh` exit 0；`scripts/bench.sh --assert` 的 ① 与 ③ 必须通过。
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

## S2 — 11 条低于 0.25× 的测量与 go/no-go（v0.29.19）

### 要回答的问题

v0.29.18 之后 0.25× 仍未过的 11 条用例是：`dispatch:arith`、`property:monomorphic`、
`property:polymorphic`、`property:method-call`、`global:read`、`global:write`、
`array:indexed`、`array:push`、`array:map`、`call:recursion`、`call:loop`。

对每条用例给出同一台机器、同一构建上的可复现成本：

- 每条迭代的指令数与周期数（`perf stat`，混合核固定到同一类核）；
- 记录数、IPC、墙钟比；
- 分配/释放次数（`malloc`/free 计数或等价采样）；
- `perf report` 的 inclusive/自耗前列，并说明符号落在哪个共享成本桶。

成本桶至少区分：字节码分派/取指、槽位与变量解析、属性表查找、数组元素访问、
全局环境、调用帧推弹、GC 引用计数与分配。结论只按共享桶汇总，不把 11 条当成 11 个
互不相关的补丁。

### go/no-go 判据

- **go**：至少一个共享成本桶能解释多条（而非一条）用例的差额，且 S3 的候选机制有
  可校准模型，投影到目标用例后有望过 0.25×；它不能是上面「已否决」路线的改名重来。
- **no-go**：剩余差额分散在单条用例的局部路径，或共享机制投影后仍不足 0.25×，
  或需要以 NFR-6 的 `unsafe` 为代价却没有足够收益。
- 判 go 只授权 S3 先做模型/spike，不代表立即改解释器；判 no-go 则把证据和未达成的
  距离留在 `docs/p4-plan.md`，不把 0.25× 说成已达成。

### 交付

测量方法、原始数字、成本桶表、逐条 go/no-go 与理由写进本文件；可重放的命令保存在
仓库脚本或文档中。S2 只做测量与决策记录，不为了凑数改变引擎。

## S3 — 条件性共享杠杆（未承诺）

只有在 S2 判 go 后才开始。先做能校准的模型或 spike，确认共享机制对至少多条目标用例的
方向和幅度，再决定是否实施。若实施，仍需按批次跑 `check.sh`、`bench.sh --assert`
和四套 test262，逐用例 +0/−0，并真实发布；0.5× 不在本轮承诺内。
