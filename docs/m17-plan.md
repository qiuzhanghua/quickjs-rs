# M17：平帧（flat frame）—— 性能第二阶段

状态：**计划 + 证据，尚未实现**。这份文档是 P1 的设计与验收口径；实现时按下面的
M17.1 → M17.2 → M17.3 分小步提交，每一步都要全量差分。

## 0. 为什么是平帧

NFR-2 的验收地板在 2026-12-21 调整为 **0.10×**，14 个用例已经全部达标；但：

- **② 离散度仍失败**：v0.29.2 实测最慢 `call:recursion` 0.11×、`property:method-call` 0.13×、
  `global:write` 0.13×，最快 `dispatch:empty-loop` 0.88×，门槛 0.44。
- **④ 阶段目标 0.15× 未过**：上述三条都在 0.15 以下。
- 2026-12-16 的 spike（`docs/spikes/README.md`）把「换分派/取指形状」四条假设全部否掉，
  唯一有证据的候选是**平帧**：模型里每次调用 **−46.4 ns**，投影 `call:recursion`
  **0.17–0.22×**。
- 平帧够 ④ 的 0.15× 阶段，**不够 ②**（② 还要最慢用例到 0.40 左右）。② 是另一轮的事，
  不能拿平帧的投影当作 ② 的承诺。

两个已经试过、不要重复的局部候选（2026-12-21，本机 Linux，release 树）：

| 实验 | `call:recursion` 我们(ms) | 结论 |
|---|---|---|
| 基线（RECYCLE_SLOTS = 8） | 548（repeat=3） | — |
| RECYCLE_SLOTS 8 → 64 | 547 | 无收益，回退 |
| `pop_n` 的 args 也进缓冲池 | 566–569 | 更慢，回退 |

所以回收池不是杠杆；问题在每帧的五个 `Vec` 与 224 字节 `Frame` 的搬动/寻址，不是池命中率。

## 1. 目标状态

现在一次普通 JS 调用（`push_frame`）的形状：

```
Interp.frames: Vec<Frame>
Frame { code, env, this, args: Vec<Value>, locals: Vec<Value>,
        stack: Vec<Value>, cells: Vec<Gc<Cell>>, passed_overflow, ... }
```

每个活跃帧拥有自己的四个值缓冲；`frames.push` 拷贝整个 224 字节结构，`locals`/`stack`
从缓冲池取，`args` 由调用方的 `split_off` 产生。平帧的目标：

```
Interp.values: Vec<Value>          // 一条共享值栈
Frame {
    code, env, this, callee, new_target,
    args_base, locals_base, operand_base,
    passed_count, pc, at, cost, stack_base, tail,
    cells, passed_overflow, local_vars,   // 暂留；见 §2
}
```

- 参数、局部槽、操作数栈按**同一帧连续**的区间放在 `Interp.values` 里；帧只存偏移。
- 调用 = 在共享栈上追加参数/局部槽的区间 + push 一个小 Frame；返回 = 截断到该帧起点。
- `Frame` 里不再有 `args`/`locals`/`stack` 三个 `Vec`；共享栈上的值由 `Interp` 统一 trace。
- 生成器/async 的挂起帧**先保留独立表示**（见 §3），不把挂在对象上的帧指进共享栈。

## 2. 不变量（实现前必须钉死）

1. **帧区间**：`args_base` 到 `locals_base` 是参数槽，`locals_base` 到 `operand_base` 是局部槽，
   `operand_base` 到帧顶是操作数栈。三个区间的长度由 `CompiledCode` 的
   `args.len()/vars.len()/stack_size` 决定，操作数栈只在其预算内 push/pop。
2. **GC 根**：共享栈上的每个 `Value` 都必须在 `Interp` 的 trace 里被访问；池里/已结束帧的
   缓冲不能留下旧值（现有 `recycle` 的 `clear` 规则继续适用）。
3. **异常展开**：`CatchOffset` 仍写在操作数栈里，`catch_here` 向下扫描的语义不变；
   只是索引改成 `values[operand_base + offset]`。`yield*`/`for-of` 的 `CatchOffset(0)`
   与 `iterator_close` 的布局必须逐条沿用现有测试。
4. **挂起/恢复**：`yield`/`await` 时把当前帧的 args/locals/操作数拷贝成 `DetachedFrame`
   并截断共享栈；恢复时按相反顺序压回并重建偏移。`RESUME_NEXT`/`RESUME_RETURN`/
   `RESUME_THROW` 的压栈顺序不能变（现有 4 组 async/generator 测试钉住）。
5. **非顶层访问**：`eval`、闭包绑定解析、栈回溯会看非顶层帧；提供
   `frame_slot(frame_index, slot)` / `frame_stack_from(frame_index, ...)` 一类的访问器，
   不要在调用点手算偏移。
6. **栈预算**：`frame_cost` 仍按 `size_of::<Frame>() + args + vars + stack_size`（或等价的
   槽位字节）计入 `stack_used`；`--stack-size` 与 `max_frames` 两个界都必须保持。
7. **host / 重入**：`call_value`、C 回调和 native 内再次进入解释器时，共享栈上的活跃帧
   必须仍可被 trace，且 `pop_frame`/`unwind_to` 能截断到正确位置。

## 3. 生成器与 async

`GeneratorState.frame: Option<Frame>` 现在把整个 Frame（连同它的 `Vec`）挂到生成器对象上。
平帧后不能把一个带 `Interp.values` 偏移的 `Frame` 直接存回生成器对象，因为
`Interp.values` 会增长/重用。做法：

- 新增 `DetachedFrame { frame: Frame, args: Vec<Value>, locals: Vec<Value>, stack: Vec<Value> }`
  （或等价的元数据 + 拥有值的结构）。
- `GeneratorState` 改存 `Option<DetachedFrame>`；挂起时 `detach_top_frame()` 把三块值从
  共享栈搬到 `Vec`；恢复时 `attach_detached_frame()` 压回共享栈。
- `new_coroutine_from` 直接构造 `DetachedFrame`（或 push 后立即 detach），不要走
  `frames.pop()` 留下悬空偏移。
- 这一步只放在 `step_generator` 的挂起/恢复边界，普通调用的热路径不碰它。

## 4. 实施顺序

### M17.1 数据结构与普通调用（第一步）

- 加 `Interp.values`；把 `push_frame` 改成写共享栈、push 小 Frame；`pop_frame` 截断共享栈。
- 先只迁 **普通函数调用**；`args`/`locals`/`stack` 的访问集中到 `Interp` 的方法
  （`push/pop/peek/pop_n/take_loc/...`），让编译器和 clippy 帮我们找出所有遗留访问。
- `GeneratorState` 暂时改成 `DetachedFrame`，挂起/恢复边界做拷贝。
- 跑 `cargo test`、`./scripts/check.sh`、两个主套件、`test/staging` 差分；要求逐用例 −0 回归。

### M17.2 热路径与 fused arms

- 把 `run_fast` 的 `plain_loc`/`plain_loc_mut`/`plain_arg` 改成基于共享栈偏移的访问
  （先保留 `debug_assert!` 契约测试）。
- 去掉不再需要的每帧缓冲池逻辑（`recycle` 里 locals/stack 两条）和对应的旧 `Frame` 字段；
  保留 `cells`/`passed_overflow`，直到确认它们也可以不动。
- 每次改动后跑 `BENCH_REPEAT=3 ./scripts/bench.sh --assert`，并记录 `perf stat` 的
  instructions/cycles。

### M17.3 测量与收尾

- 观察 `call:recursion` 是否到 0.15+（模型投影 0.17–0.22），同时看
  `property:method-call`/`global:write` 是否跟着抬。
- 若 0.15 已过而 ② 仍失败：**停在 ④ 达标**，把 ② 留到下一阶段（阶段规划与用户决定），
  不为了 ② 把这次重构扩大成无边界重写。
- 若 `call:recursion` 仍明显低于投影：用 `perf stat` + `perf annotate` 重新量，不要凭感觉
  继续叠优化。

## 5. 验收

- `test/built-ins` **18406/18406**、`test/language` **23740/23740**（逐用例 −0）
- `test/staging` 不倒退（当前 1270/1384；参考通过 / 我们失败的 78 条 parity gap 不在这一步要求修复）
- `./scripts/check.sh` exit 0
- `BENCH_REPEAT=3 ./scripts/bench.sh --assert`：① 14/14、③ 无回归；目标 `call:recursion` ≥ 0.15×
- 生成器/async/GC/栈回溯/`--stack-size` 的现有测试全部通过；新增至少：
  - 普通递归与深递归（栈溢出错误仍是 `InternalError: stack overflow`）
  - `try/finally` + `for-of` 的 `CatchOffset` 展开
  - generator `next/return/throw`、`yield*` 与 async `await` 的挂起/恢复
  - `eval` 访问非顶层帧的槽位
  - 共享栈上的对象在 `WeakRef`/`FinalizationRegistry` 下仍能回收

## 6. 非目标

- 平帧不是 ② 的解决方案：② 需要最慢用例从 0.11–0.13 提到约 0.40+。
- 不改变 `--features intl,temporal` 或默认 feature 口径。
- 不顺手做 `test/staging` 的语义修复（那是 P2 的 C1–C7 批次）。
