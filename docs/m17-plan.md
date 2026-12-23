# M17：平帧（flat frame）—— 性能第二阶段

状态：**M17.1（共享值栈与平帧）、M17.2（共享栈上的热路径与旧缓冲池收尾）、M17.3（测量）
已在 v0.29.6 完成**。实测 `call:recursion` **0.20×**（目标 ≥0.15×），两个 test262 主套件
与 `intl402` 逐用例 −0；**② 离散度已按 2026-12-21 的决定放弃**；④ 当时仍差的
`global:write` 一条（0.14×）已在 v0.29.18 的 P4 S1 补上（0.20×，0.15× 阶段完成），见 §5 与
[`p4-plan.md`](p4-plan.md)。

## 0. 为什么是平帧

NFR-2 的验收地板在 2026-12-21 调整为 **0.10×**，14 个用例已经全部达标；但：

- **② 离散度（计划制定时）失败**：v0.29.2 实测最慢 `call:recursion` 0.11×、`property:method-call` 0.13×、
  `global:write` 0.13×，最快 `dispatch:empty-loop` 0.88×，门槛 0.44。
- **④ 阶段目标 0.15× 未过**：上述三条都在 0.15 以下。
- 2026-12-16 的 spike（`docs/spikes/README.md`）把「换分派/取指形状」四条假设全部否掉，
  唯一有证据的候选是**平帧**：模型里每次调用 **−46.4 ns**，投影 `call:recursion`
  **0.17–0.22×**。
- 平帧够 ④ 的 0.15× 阶段；**② 已放弃**，不再作为目标，也不拿平帧的投影当 ② 的承诺。

> 上面的 ② 是计划制定时的验收项。**2026-12-21 决定放弃离散度 ②**；此后只按 ①、③、④
> 验收，`bench.sh` 仍打印最慢/最快比值作诊断。**2026-12-23 起 ③ 也正式豁免为 1.0 门禁、
> 仅作诊断；本节的验收记录保留当时口径。**

两个已经试过、不要重复的局部候选（2026-12-21，本机 Linux，release 树，当时 Frame 224 字节）：

| 实验 | `call:recursion` 我们(ms) | 结论 |
|---|---|---|
| 基线（RECYCLE_SLOTS = 8） | 548（repeat=3） | — |
| RECYCLE_SLOTS 8 → 64 | 547 | 无收益，回退 |
| `pop_n` 的 args 也进缓冲池 | 566–569 | 更慢，回退 |

所以回收池不是杠杆；问题是每帧的五个 `Vec` 与 `Frame` 的搬动/寻址，不是池命中率。

## 1. 实现后的形状

```
Interp.values: Vec<Value>              // 一条共享值栈
Frame {
    bytecode: Gc<BytecodeFunction>,    // code + 闭包 env，一个 Gc
    this,
    values_base, operand_base,
    passed_count, passed_overflow,     // 仅“实参多于声明参数”时保留一份拷贝
    cells, local_vars,
    pc, at, callee, new_target, cost, stack_base, discard_below, tail,
}
```

- 参数、局部槽、操作数栈是 `Interp.values` 上**同一帧连续**的三段：参数从 `values_base`
  开始，局部槽从 `operand_base - vars.len()` 开始，操作数栈从 `operand_base` 开始；
  三段长度由 `CompiledCode` 的 `args.len()/vars.len()/stack_size` 决定。帧只存偏移。
- 调用 = 在共享栈上追加参数/局部槽的区间 + push 一个 **160 字节**的 Frame；返回 =
  截断到该帧起点。普通调用不再分配 `args`/`locals`/`stack` 三个 `Vec`。
- 普通调用和方法调用的快路保留 dead slot：被调方/接收者原地替换成 `undefined`，参数不搬，
  由 `discard_below` 记住返回时要截掉多少槽；`pop_frame` 负责统一截断。
- sloppy `this` 的替换是 **lazy** 的：`push_frame` 不替换，`frame_this`/`current_this`
  按需做替换并写回，只有真正读 `this` 的帧才付这份成本。
- `BytecodeFunction { code: Gc<CompiledCode>, env: Gc<ClosureEnv> }` 把代码和闭包环境
  合成一个 `Gc`，帧和函数对象共享同一个根。
- 生成器/async 的挂起帧用 `DetachedFrame { frame, slots }`：挂起时把三段值从共享栈
  `split_off` 下来，恢复时按相反顺序压回并重连 `values_base`/`operand_base`。

## 2. 不变量（实现后的检查点）

1. **帧区间**：参数 `values_base .. operand_base - vars.len()`，局部槽
   `operand_base - vars.len() .. operand_base`，操作数栈 `operand_base ..` 帧顶；操作数栈
   只在其 `stack_size` 预算内 push/pop。
2. **GC 根**：`Interp::trace` 访问整条 `values`；`Frame::trace` 访问 `Gc<BytecodeFunction>`
   （包住 code/env）、`this`、`passed_overflow`、`cells`、`local_vars`、`callee`、
   `new_target`；`DetachedFrame::trace` 访问帧和它拥有的 `slots`。
3. **异常展开**：`CatchOffset` 仍写在操作数栈里，`catch_here` 向下扫描的语义不变；
   索引改成 `values[operand_base + offset]`。`yield*`/`for-of` 的 `CatchOffset(0)` 与
   `iterator_close` 的布局沿用现有测试。
4. **挂起/恢复**：`yield`/`await` 把当前帧的三段拷成 `DetachedFrame` 并截断共享栈；恢复时
   压回并重建偏移。`RESUME_NEXT`/`RESUME_RETURN`/`RESUME_THROW` 的压栈顺序不变
   （现有 async/generator 测试钉住）。
5. **非顶层访问**：`eval`、闭包绑定解析、栈回溯通过帧槽访问器看非顶层帧，调用点不手算
   `args_base + slot` 一类的偏移。
6. **栈预算**：`frame_cost` 仍按 `size_of::<Frame>() + args + vars + stack_size` 计入
   `stack_used`；`--stack-size` 与 `max_frames` 两个界都保持。
7. **host / 重入**：`call_value`、C 回调和 native 内再次进入解释器时，共享栈上的活跃帧
   仍被 trace，`pop_frame`/`unwind_to` 截断到正确位置。

## 3. 生成器与 async

挂起帧不能带着共享栈偏移存回生成器对象，因为 `Interp.values` 会增长/重用。实现是：

- `DetachedFrame` 持有 `Frame` 和 `slots: Vec<Value>`（参数、局部、操作数依次连续）；
- `GeneratorState.frame: Option<DetachedFrame>`；
- 挂起 `DetachedFrame::detach` 用 `split_off` 取走栈顶一段，恢复
  `DetachedFrame::attach` 重新压回并给出帧；
- `new_coroutine_from` 构造/挂起路径同样走 detach，不留下悬空偏移。

普通调用的热路径不碰这套拷贝。

## 4. 实施记录

### M17.1 数据结构与普通调用（已完成，v0.29.6）

- 加 `Interp.values`；`push_frame` 写共享栈、push 小 Frame；`pop_frame` 截断共享栈。
- `args`/`locals`/`stack` 的访问集中到帧/`Interp` 的访问器。
- `GeneratorState` 改 `DetachedFrame`，挂起/恢复边界做拷贝。
- 同期落地：单 `Gc<BytecodeFunction>`、lazy `this`、dead-slot 调用。

### M17.2 热路径与 fused arms（已完成，v0.29.6）

- `plain_loc`/`plain_loc_mut`/`plain_arg` 基于共享栈偏移；保留 `debug_assert!` 契约测试。
- 去掉 `locals`/`stack`/`args` 的每帧缓冲池与旧 `Frame` 字段；只保留 `passed_overflow` 的
  小池。
- 新增 `LtArgImmJump` 融合：`get_arg x; push k; lt; if_false target` 合成 width 4 的记录；
  只融合未捕获的参数槽（`arg < 0x10000` 且 `plain_slot(capture, false, arg)`），快路处理
  整数，字符串/`NaN`/对象/抛异常的 `valueOf` 走与慢路相同的比较。

### M17.3 测量与收尾（已完成，v0.29.6）

- `call:recursion` 达到 **0.20×**，停止继续叠优化；② 已按要求放弃，不再作为目标。
- 完整数字见 §5。同源 `BENCH_REPEAT=3 ./scripts/bench.sh --assert` 中：
  `call:recursion` 350 ms / 参考 73 ms（0.20×），`property:method-call` 444/72（0.16×），
  `global:write` 432/62（0.14×），最快 `dispatch:empty-loop` 182/169（0.92×）。

## 5. 验收（v0.29.6）

- `test/built-ins` **18406/18406**、`test/language` **23740/23740**；逐用例 −0。
- `test/staging` 不倒退：ours **1270/1384**、reference 1310/1383，78 parity gaps（与
  v0.29.5 基线一致），38 ours ahead，36 both fail。
- `./scripts/check.sh` exit 0。
- `BENCH_REPEAT=3 ./scripts/bench.sh --assert`：① 14/14 达标，③ 无回归；目标
  `call:recursion` ≥0.15× **达标（0.20×）**。
- ② 离散度：**已放弃**（原门槛 0.46×；实测最慢 `global:write` 0.14×、最快 `dispatch:empty-loop` 0.92×，仅作诊断）。
- ④ 0.15× 阶段目标：`call:recursion`/`property:method-call` 已过，`global:write` 0.14×
  仍未过。
- 现有测试覆盖：普通递归与深递归（`InternalError: stack overflow`、`--stack-size`）、
  `try/finally` + `for-of` 的 `CatchOffset` 展开、generator `next/return/throw`、`yield*`
  与 async `await` 的挂起/恢复、`eval` 访问非顶层帧、共享栈对象的
  `WeakRef`/`FinalizationRegistry` 回收。新增
  `a_fused_argument_base_case_respects_the_comparison` 钉住 `LtArgImmJump` 的边界。

## 6. 非目标

- 不追求离散度 ②：2026-12-21 已放弃该要求；平帧只对 ④ 的阶段目标负责。
- 不改变 `--features intl,temporal` 或默认 feature 口径。
- 不顺手做 `test/staging` 的语义修复（那是 P2 的 C1–C7 批次，定义与清单见
  [`docs/p2-plan.md`](p2-plan.md)）。
