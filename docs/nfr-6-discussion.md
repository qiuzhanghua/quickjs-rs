# NFR-6 与 0.5×：一次需要决定的取舍

> **状态（2026-12-21）**：本文是 M12b 时期的讨论记录。文中“① 和 ② 现在不达标”是当时的
> 状态；此后 ① 的地板调整为 0.10×、v0.29.6 实测 14/14 达标，② 离散度已于 2026-12-21
> 放弃，④ 只差 `global:write` 一条。NFR-6 的规则本身未变。

M12b 走到第四步，性能从 0.004×–0.18× 到 **0.07×–0.33×**。每一轮结束时都会遇到同一个问题：
「要不要为了速度放开 NFR-6 的 `unsafe` 限制？」这份文档把它变成一次有数字的决定，而不是每次
优化时临时判断。

---

## 1. NFR-6 现在到底禁止什么

> `unsafe` 只允许在 `gc`/`atomics`/`typed_array`/`c-api`/`value` 五个引擎模块，另加两处宿主
> 例外（`env.rs`、`signal.rs`），逐处 `// SAFETY:`。

`scripts/check-unsafe.sh` 把它做成了门禁：`crates/*` 下任何文件出现 `unsafe` 而不在白名单里，
构建失败。所以这不是一句约定，想绕就必须改那个脚本——一次显眼的、要评审的动作。

**它挡住的具体东西**是解释器的操作数栈：`interp.rs` 里的 `push`/`pop` 现在是

```rust
fn push(&mut self, value: Value) { self.frame_mut().stack.push(value); }
fn pop(&mut self) -> Value { self.frame_mut().stack.pop().unwrap_or(Value::Undefined) }
```

每次都是一次 `frames.last_mut()`（带 `Option` 解包）加一次 `Vec` 的容量/长度检查。参考实现的
对应代码是 `*++sp = fp[idx]` 加一次 `goto *dispatch[*pc++]`——**没有检查**，因为 `stack_size`
在编译期就算好了，C 版选择相信它。

要让这段变成裸 `sp`，`interp.rs` 必须能写 `unsafe`。这是唯一被这条规则实质挡住的东西。

---

## 2. 我试过，并失败了两次

这不是假设。这一轮我两次尝试实现裸指针操作数栈，两次都**在几分钟内写出了答错的代码**：

| 尝试 | 结果 |
|---|---|
| 第一次：`sp` 记在寄存器，`ptr.write`/`ptr.read`，`peek` 用 `ptr.read()` 复制 | `var t=0; for(var i=0;i<3;i++) t+=1` 答 **0**；`dispatch:arith` 答 **NaN**。原因：`peek` 用 `read()` 把值按位复制出来，同一个 `Gc` 指针于是有两个所有者 |
| 第二次：修掉 `peek`，加 `set_len` 同步 | 仍然答错（`dispatch:arith` 答 3，应为 15000006）。原因：算术臂走 `&mut self` 的辅助函数，而那些函数用 `Vec` 自己的 `len`，与寄存器的 `sp` 不一致 |

两次都**没有编译器帮忙**：`unsafe` 块的类型检查通过，错的是不变量。第二次甚至还有一整套测试
和 `lang-diff` 在外面等着——但代码本身就是错的，测试只是事后抓。

对比一下同一天里"安全"的那笔优化：把 `get_loc` 里的 cell 检查内联（不碰 `unsafe`），
`dispatch:empty-loop` **629 → 445ms（−29%）**、`dispatch:arith` **667 → 569（−15%）**。
它比我这天写出的任何 `unsafe` 尝试都更值钱，而且编译器全程在帮我。

---

## 3. 更关键的一件事：挡住 0.5× 的不是操作数栈

把每个用例的差距和它现在**真正的时间去向**并排放：

| 用例 | 现在/参考 | 时间花在哪（采样） | 放开 NFR-6 有用吗 |
|---|---|---|---|
| string:concat | **0.06** | `+=` 每次 **3 次 GC 分配**（合并右子、rope 节点、`Gc::new`），参考 1 次 | ❌ 与栈无关 |
| array:push | 0.08 | 元素写入 + 增长 | ❌ |
| call:recursion | 0.09 | `lookup_key` 线性扫描 19%，`get_global` 20% | ❌ 需要隐藏类 |
| array:indexed | 0.09 | `own_property_including_array` 的线性扫描、`RefCell` 借用 | ❌ |
| property:methcall | 0.11 | 同上 | ❌ |
| object:allocate | 0.15 | `DefineField` 每字段一次属性插入 | ❌ |
| dispatch:empty-loop | **0.29** | 分派本身 | ✅ **只在这里** |
| dispatch:arith | **0.33** | 分派 + 算术 | ✅ |

**离目标最远的五个用例，没有一个是被操作数栈挡住的。** 被挡住的那两个（dispatch 系列）恰恰是
现在最接近 0.5× 的。

一句话：**放开 NFR-6 只会让已经最快的两个用例再快一点，而让最慢的五个原地不动。** 0.5× 的真
正障碍是对象模型（隐藏类/形状、属性表线性扫描）和分配次数，而这两件事都在安全 Rust 的能力
范围内——只是工作量比"改几个指针"大得多。

---

## 4. 三个选项

### A. 保留 NFR-6，继续做结构性优化（推荐）

不改规则，继续第五步：形状/隐藏类、`+=` 的分配次数、元素路径去 `RefCell`、`DefineField` 批量
插入。这些正是第 3 节表里前五行的成因。

- 代价：工作量最大，且收益不确定（隐藏类是这个代码库里最大的一次重构）
- 好处：安全边界不动；每个改动都能被编译器、测试和差分套件三重检查
- 预期：`call:recursion`、`array:*`、`property:*` 有明显的空间；dispatch 系列停在 0.3 附近

### B. 把操作数栈搬进 `value.rs`（白名单内），逐处 `// SAFETY:`

技术上**符合** NFR-6 的字面意思——`value.rs` 就在白名单里，而且它已经是"字符串表示"这种带
不变量的模块。可以加一个 `OperandStack` 类型：容量由 `stack_size` 在构造时保证，`push`/`pop`
用 `get_unchecked`，`// SAFETY:` 写明"容量由编译器给的 `stack_size` 保证，且解释器从不让栈
超过它"。

- 好处：dispatch 系列可能再快 10–20%（**未测量**：我两次实现都答错，所以没有可信数字）
- 代价：把 `unsafe` 放进整个解释器最热、最状态化的路径；第 2 节的两次失败说明这里的错误会
  安静地答错而不是崩溃
- 我的判断：这是**用可见的安全边界去买一个未测量的收益**，而第 3 节说那个收益落在最不需要
  它的地方

### C. 重新定义 NFR-2 的目标

承认 0.5×（对着一个成熟的 C 解释器、有 NaN boxing 和 computed-goto 分派）在当前阶段不可达，
把目标改成能验证的东西，例如"**每个用例 ≥ 0.3×，且最慢的一档不少于最快一档的一半**"，并把
理由写进 `docs/requirements.md`。

- 好处：诚实。现在的文档一边写"目标 0.5×"一边写"未达标"，读者无法判断这是失败还是进行中
- 代价：降低了一个指标；必须说清楚为什么降低不是找台阶

---

## 5. 我的建议

**A + C。** 保留 NFR-6 不动（它在第 2、3 节里都证明了自己是对的），同时把 NFR-2 的目标改成
可验证、可达成的形式，并把"为什么 0.5× 现在不可达"写清楚——包括第 3 节那张表。

如果将来确实要做 B，前提应该是：先有一个**能通过全套门禁**的实现，再拿它的数字来讨论。
今天没有那个数字，所以今天不该为它改规则。

---

## 6. 决定（2026-11-30）：A + C

**NFR-6 不动。NFR-2 改写成可验证的形式。**

NFR-2 现在是四条，每条都能被机器判定：

| | 内容 | 由谁判定 |
|---|---|---|
| ① | 每个用例 **≥ 0.15×** | `scripts/bench.sh` 每行打 verdict |
| ② | **离散度：最慢一档 ≥ 最快一档的一半** | `scripts/bench.sh` 收尾打 spread |
| ③ | **不回退**：任何用例不得低于 `docs/m12-plan.md` 里记录的值（15% 噪声容差） | `scripts/bench.sh --assert` → 非零退出 |
| ④ | 阶段目标 0.15× → **0.25×** → 0.5× | 见下 |

三条取舍值得说清楚：

- **为什么是四条而不是一个"0.5×"。** 一个单一数字让"平均还行但有个用例慢十倍"看起来过关，
  而那正是程序实际体验的样子——程序由它最慢的路径决定。② 是对 ① 的补充，不是装饰：今天
  最快的 `dispatch:arith` 是 0.33，最慢的 `string:concat` 是 0.06，两者差 5.5 倍。
- **为什么 `--assert` 只在 ③ 上失败。** ① 和 ② 现在不达标，但那是项目距离目标的位置，不是
  提交者弄坏的。一个因为别人造成的红而红的门禁，最后一定会被关掉——而这个文件第 1 节刚说过
  "关掉的门禁不是门禁"。
- **为什么记录值从文档里读，而不是写进脚本。** 两份数字必然漂移，而读者看到的是文档那份。
  `bench.sh` 和 `verify-claims.py` 都通过 `<!-- nfr2-baseline -->` 标记定位同一张表，所以
  **改实现就要改那张表，表写不动就等于没有基线**。

**0.5× 的再评估条件**：等隐藏类/形状与分配次数这两件事落地后重测。如果那时最慢的一档还在
0.15–0.2，说明还有一条没找到的结构性原因，届时再讨论要不要动 NFR-6——**前提是先有一个能过
全套门禁的裸 `sp` 实现和它的数字**，而不是先改规则。

## 7. 下一步

按第 3 节的表排序，从收益最大、风险最低的开始：

1. ~~`string:concat` 的分配次数~~ —— **已完成，0.05× → 0.52×**。见下
2. 元素路径去 `RefCell`（`array:indexed`、`array:push`）
3. 形状/隐藏类（`call:recursion`、`property:*`、`object:allocate`）：最大的一次重构，最后做

### 完成记录：`string:concat`，以及它与 NFR-6 的关系

诊断原来是错的。它不是"绳子造得不好"，而是**每次 `+=` 都复制整条字符串**：参考实现的
`OP_add_loc` 把变量自己的字符串交给 `JS_ConcatStringInPlace`，那里 `ref_count == 1` 成立，
于是在原缓冲区上追加三个字节。我们这边 `get_loc` 先 clone 出一个句柄，`add` 时刻变量已经不是
唯一所有者。

修法**不需要动 NFR-6**：新增三条融合记录（`AddAtomLoc`/`AddLocLoc`/`AddArgLoc`），把槽位的值
先**取出来**再追加，追加完放回——句柄因此是唯一的。字节表示加一个
`Bytes::{Shared, Owned}`，`Owned` 背后是 `Rc<Vec<u8>>`，`Rc::get_mut` 成功后 `Vec` 倍增，
追加摊还 O(1)。

**但确实新增了一处 `unsafe`**：就地追加需要判断"这个 `Gc` 盒子只有我一个所有者"，那是
`Gc` 的不变量，所以加在 `quickjs-gc`（本来就在白名单里）的 `Gc::get_mut` 上。条件必须是
`strong == 1 && weak == 0`——`WeakGc::upgrade` 只借 `&self`，单看 strong 计数排除不了
"借用期间冒出第二个句柄"。

这件事和第 2 节的两次失败放在一起读，结论是一致的：**`unsafe` 该待在能局部证明不变量的模块
里**（这里是引用计数），而不是撒在解释器的热路径上（那里我两次都答错了）。

---

## 7. 决定（2026-12-01）：`interp.rs` 纳入白名单，但**先量后写**

§6 记的是"留 NFR-6 不动"。这条被推翻了，理由不是 §2/§3 的论证失效，而是**顺序变了**：
先把入口挪开，让"要不要用"变成一个能用数字回答的问题，而不是每次都在规则层面重新辩论。

`scripts/check-unsafe.sh` 与 `requirements.md` 的 NFR-6 现在把
`crates/quickjs-pure/src/interp.rs` 列进白名单。**这是预授权，不是既成事实**：纳入当天
`interp.rs` 里仍然是**零个** `unsafe` 块，任何一次使用都必须带 `// SAFETY:` 写明不变量。

### 第一个提交进去又退出来的东西

按 §2 记录的两次失败，这次刻意避开了它们共同的结构：**不引入第二个长度来源**。
`OperandStack` 类型拥有自己的 `Vec`，长度仍然只从 `Vec` 派生（`Deref` 出去就是
`&Vec<Value>`，索引/`split_off`/`mem::take` 全部照旧），只把 `Vec::push` 的容量检查换成
"写入备用容量 + `set_len`"。前提是真实的：帧缓冲区由 `take_values(stack_size + 1, …)`
精确分配，且编译器的栈深分析保证不会超。

`// SAFETY:` 与 debug 断言都写了，全套门禁通过（`lang-diff` 80/85 不变，23 个公布数字一致），
深递归、异常展开、`Array.prototype` 遮蔽等边界用例与参考逐条一致。

**然后它一个都没买回来：**

| 场景 | 有 `OperandStack` | 原始 `Vec::push` |
|---|---|---|
| `for(i=0;i<5e6;i++){}` | 0.19 0.19 0.19 | 0.20 0.19 0.19 |
| 10 参数调用 × 50 万 | 0.14 0.14 0.14 | 0.15 0.13 0.14 |

**已回退。** 容量检查几乎总被预测通过，`Vec` 读也不是瓶颈。这和第 8 步
（`has_captured_locals`）是同一类结论：**部件找对了，让步不够**。

### 那么真正的开销在哪

7 参数调用 100 万次：我们 0.28 s，参考 0.03 s——**9 倍**。而每次调用要做 7 次
`push`，每次 `push` 都先走 `frame_mut()`（`frames.last_mut()` 的 `Option` 解包）。
同一轮里最简计数循环是 `frames.last()` 每指令 2–3 次。

所以下一块该动的是**把操作数栈提到 `Interp` 上**（§1 说的那件"裸 `sp`"的另一半），
但它会同时改 `stack` 的 20 多处引用点和帧的 pop/push 搬迁——正是 §2 第二次失败踩的
"两份状态不一致"的形状。做它之前，先把"帧被 pop/push 时栈如何搬迁"写成不变量，
再动手；`build` 绿了不算数，`lang-diff` 和那几个边界用例才是判据。

---

## 8. `interp.rs` 预授权之后，四次消融全部落空（2026-12-01）

§7 说下一块是把操作数栈提到 `Interp` 上。动手之前先做了四次"更小、能独立验证"的消融，
**四次都没有收益**。这一节记的是被排除的假设，因为排除本身把搜索空间缩小了。

基线：`var t=0; for(var i=0;i<1e6;i++) t+=1`，我们 **0.05 s**，参考 **0.01 s**。放大到
1.6e7 次是 0.74 s vs 0.13 s，严格线性——所以差的是**每迭代成本**（我们 46 ns、参考 8 ns），
不是启动、不是 GC 周期。一次迭代 6 条指令，即我们 ~7.7 ns/指令、参考 ~1.3 ns/指令。

| # | 改动 | 结果 | 被排除的假设 |
|---|---|---|---|
| 1 | `push` 写备用容量 + `set_len`，省掉容量检查 | 0.05 → 0.05 | `Vec` 的容量检查 |
| 2 | `get_loc_push` / `pop_put_loc`，一次借帧顶替两次 | 0.05 → 0.05 | `frames.last_mut()` 的重复解包 |
| 3 | 删掉每指令的 `check_memory()` | 0.05 → 0.05 | 内存检查点 |
| 4 | 热 helper 全 `#[inline(always)]` | 0.05 → 0.05 | 函数调用开销 |

**第 4 轮最有信息量。** 反汇编证实 `execute_instruction` 里 `call push` 118 次、
`call pop` 139 次、`call get_loc` 3 次；加 `inline(always)` 之后这些调用**全部消失**
（函数从 7621 行涨到 15699 行），性能**纹丝不动**。所以那些调用不是瓶颈——它们本来就是
被调函数里最便宜的部分，热路径的真正成本在别处，而这些实验都没碰到它。

`#[inline]` 单独加、不加 `always` 时是完全无效的：`execute_instruction` 有 **34 KB**，
LLVM 不肯把热 helper 内联进这么大的调用者。这个事实本身值得记住——它意味着"给热函数加
`#[inline]` 就快了"这类直觉在这个代码库里不成立。

### 于是 §7 的结论要修正

§7 写"下一块是把操作数栈提到 `Interp` 上"。第 2 轮已经说明**单纯少借一次帧没有用**；
把栈整个搬出去是更大的改动，而它省下的东西（`frames.last_mut()` 的解包）正是第 2 轮量过
为 0 的那一个。所以**在没有新的证据之前，不该做那个搬栈重构**——§7 的那句话现在缺一个
前提：先说明那 7.7 ns/指令花在什么上。

### 缺的是什么

`perf` 在这台机器上不可用（`kernel.perf_event_paranoid = 4`，且 `ptrace_scope = 1` 只读，
无 root）。**下一步应该是先解决度量工具**，而不是继续猜：一个有采样能力的 perf、或者
callgrind，或者干脆在 `run_fast` 里插一个每 opcode 的计数器跑一轮，把"7.7 ns 在哪个
opcode 上"变成数字。四次盲猜已经证明，盲猜在这个函数上不收敛。

---

## 9. 拿到采样之后的答案：慢在**指令条数**，不在停顿（2026-12-01）

§8 说"缺的是度量工具"。这个判断是错的，而且是可修的那种错：`perf` 一直在这台机器上
（`/usr/lib/linux-tools/7.0.0-44-generic/perf`，7.0.14），`/usr/bin/perf` 只是另一个包装。
真正挡住它的是 `kernel.perf_event_paranoid`。把档位从 **4** 调到 **2** 就够用，因为硬件事件
被拒，而**软件事件不被拒**：

```sh
perf record -e task-clock -F 4000 -o /tmp/p.data ./target/release/qjs /tmp/long.js
```

硬件事件（`cpu_core/cycles/`）在 2 档仍会被拒，所以 `perf record` 不带 `-e` 会报
`Failure to open event 'cpu_core/cycles/Pu'` 并写出 `zero-sized data`——那是我一开始以为
"perf 不可用"的原因。`stat` 里 `cycles`/`instructions` 之所以有数字，是内核给了部分计数。

### 结论：不是停顿受限，是指令太多

`var t=0; for(i=0;i<2e7;i++) t+=1`（1.2e8 次分派），两份二进制都量了：

| | 我们 | 参考 | 倍率 |
|---|---|---|---|
| 硬件指令 / 分派 | **105.5** | **30.9** | **3.4×** |
| cycles / 分派 | 28.7 | 7.3 | 3.9× |
| IPC | 3.68 | ~4.2 | — |
| branch-misses | 75k / 2.44G = **0.003%** | — | — |
| cache-misses | 30k / 37k = 可忽略 | — | — |

**分支预测 0.003% 失败、缓存未命中可忽略。** 这两个数字把"分派器预测不准"和"数据布局差"
两类解释一起排除了。慢的原因就是**每次分派要多执行约 75 条硬件指令**，而 IPC 低一点是
因为那些指令大半在等前一条的结果（16 字节 `Value` 在栈上来回搬）。

### 这和 §8 的四次消融是自洽的

四次消融动的都是**指令条数之外的维度**：

- 容量检查、`frames.last_mut()` 次数、`check_memory`、`#[inline]`——每一样都在"每次分派
  105 条指令"这个总量里占几条，删掉它们测不出来，因为它们本来就不是那 105 条的主体。

而 `perf annotate` 直接指出主体在哪：`push` 里 **65.6%** 在 `movups %xmm0, (%rax,%rcx)`
（一次未对齐的 16 字节存储），`put_loc`/`get_loc` 的序言各占 5–7%，`execute` 里
**29.5%** 在 `movapd %xmm0, 0x10(%rsp)`——`Value` 被 spill 到栈上再传参。

一句话：**`Value` 是 16 字节、不是 `Copy`，于是每次涉及它的操作都要搬两个寄存器宽的数据，
而参考用 NaN boxing 让 `JSValue` 在比较、压栈、槽位访问时都走单寄存器路径。**

### 下一步（有依据的，不是猜）

`docs/m12-plan.md:192` 已经记过"`Value` 与参考都是 16 字节——NaN boxing 在这个代码库里
不是收益点"。**这个结论现在需要重新审视**：16 字节一样大，但差在**是否 `Copy`**。
一个 16 字节的 `Copy` 类型在寄存器里传，和一个 16 字节要 drop、要 spill 的类型，指令数差很远。

要验证的话，最小的实验是：给 `Value` 里那几个 `Gc` 变体做一个不需要 drop 的表示（或者
干脆先量一个只有 `Int`/`Float`/`Undefined` 的窄 `Value` 走同一条路径差多少指令）。在那之前
不动 `Value`——它是全库最大的类型改动，和 §2 的搬栈重构同级风险。

### 9.1 一个历史误判：`m12-plan.md` 的"16 字节所以 NaN boxing 无用"

`docs/m12-plan.md:192` 记着：

> `Value` 与参考的 `JSValue` | 都是 **16 字节** —— NaN boxing 在这个代码库里**不是**收益点

**大小一样，ABI 不一样，而 ABI 才是判据。** 今天的反汇编把这件事摆得很清楚：

```asm
; 热循环里 GetLoc 那一臂（execute+0x148 起）
155750:  mov  0x1c0(%r13),%rax      ; insns.ptr
15575a:  shl  $0x4,%rcx             ; pc * 16
15575e:  mov  (%rax,%rcx,1),%r14d   ; insn.op
...
1557ac:  lea  0x50(%rsp),%rdi       ; ← 结果写进栈上的 Value
1557b4:  call <Interp>::get_loc
1557b7:  mov  0x220(%r15),%rdi
1557c7:  lea  0x50(%rsp),%rdx       ; ← 再把栈上那个 Value 的地址传出去
1557cc:  call <Interp>::push
```

每次 `get_loc`/`push` 都要把 16 字节的 `Value` 摆到 `0x50(%rsp)`，再用指针传参、再读回来。
SysV x86-64 的规则是：`struct`/`enum` 超过 16 字节、或者 16 字节但字段不是两个整数，就
**必须走内存**。`Value` 是 enum，走内存。参考的 `JSValue` 是 NaN boxing 的 8 字节整数，
两个都用单寄存器传。

所以 `perf annotate` 里那些数字才有了解释：

- `push` 里 65.6% 在 `movups %xmm0, (%rax,%rcx)` —— 栈缓冲区写入（本身不贵，但前面
  还有 load/store 的栈往返）
- `execute` 里 29.5% 在 `movapd %xmm0, 0x10(%rsp)` —— `relational` 的结果 spill 到栈
- 每次分派 105 条硬件指令 vs 参考 30.9

**修正**：NaN boxing 的收益点不是"省字节"，是"让 `Value` 在比较、压栈、槽位访问时都走
单寄存器"，从而让这些微操作从 `lea`+`mov`+`call` 的栈往返变成寄存器直传。

---

## 10. 追问之后：`Value` 不是原因，我又猜错了四轮（2026-12-01）

§9.1 把根因归到 `Value` 的 16 字节 ABI，并说下一步是 NaN boxing。**这个推论没有测过，
而测过之后它不成立。** 记在这里，因为它比结论本身更该记住。

### 10.1 一个隔离实验直接否掉了 ABI 假设

写了一个最小复现（`/tmp/abi_bench`，不在仓库里）：同一个六 op 循环、同样的
`#[inline(never)]` helper + `&mut Frame` 间接、唯一差别是值表示——

| 表示 | 3 次耗时（2e6 迭代） |
|---|---|
| 16 字节 enum（走内存，`movups %xmm0,(%rdi)` 返回） | 0.05 / 0.05 / 0.04 |
| 8 字节 NaN box（走寄存器，`mov -0x8(...),%rdx` 返回） | 0.04 / 0.04 / 0.04 |

反汇编确认两者**确实走了不同的传参路径**，性能却差不出噪声。ABI 不是原因。

### 10.2 随后四轮实验，全部零收益

| 改动 | 指令数 | 时间 |
|---|---|---|
| `push`+`pop` 一起 `#[inline(always)]` | 37.97G → **35.40G（−6.8%）** | 2.74 → **2.73** |
| `get_loc_push` 合并成一次调用 | — | 2.73 |
| `to_boolean` `#[inline(always)]` | — | 0.92（基线 0.91） |
| `run_fast` `#[inline(never)]` 独立 | — | 0.91 |

**第一行是关键**：指令真的少了 2.6G 条（−6.8%），时间一点没少。所以这个循环**不是
指令吞吐受限**，IPC 从 3.66 自动升到 3.87 把省下的吃掉了。

### 10.3 那到底是什么

和参考的同机对照（`/tmp/huge.js`，60M 迭代 = 3.6e8 分派）：

| | 我们 | 参考 | 倍率 |
|---|---|---|---|
| cycles | 10.37G | 1.84G | 5.6× |
| instructions | 37.96G | 9.01G | 4.2× |
| IPC | 3.66 | **4.89** | — |
| cycles / 分派 | **28.8** | **5.1** | 5.6× |
| instructions / 分派 | **106** | **25** | 4.2× |

三个事实：**指令 4.2 倍、IPC 低 25%、cycles 5.6 倍。**

热循环的汇编（`execute+0x148` 起，153 字节回边）显示每分派至少两次 `call`
（`get_loc`、`push`），而 `get_loc` 有 73 条、`push` 54 条静态指令——**其中大半是
`Vec` 扩容和 panic 展开的冷路径**。内联掉了序言（省 6.8% 指令）没提速，说明瓶颈不是
这些指令本身；把两次调用合并（`get_loc_push`）也没提速。

**我没有解释 IPC 为什么是 3.66 而不是 4.9**，也没有解释为什么少 6.8% 指令不省时间。
这两个是现在唯一值得追的问题，而它们都需要**乱序执行层面的证据**（`stalled-cycles` 在这台
混合架构 CPU 上 `<not supported>`，perf 给不出）。

### 10.4 我该早点做的

五轮实验里，每一轮我都先有一个"机制解释"再动手，而四次被数据否掉。**§9.1 的 NaN boxing
结论尤其糟**：它是从一条汇编（`lea 0x50(%rsp)`）推出来的，而那一条汇编在隔离实验里被
证明是噪声。如果照它去做，会是一次巨大的类型重构，换来零收益甚至负收益。

下次的规矩：**先有一个能独立跑的最小复现，再谈改主代码。** §10.1 那个实验花了二十分钟，
否掉了一个我差点动手的大改动。

---

## 11. 校准分母：我前面的 per-dispatch 数字全错了一倍多（2026-12-01）

### 11.1 循环体是 13 条 opcode，不是 6

一直用"每迭代 6 条 opcode"当分母，从没查过。用仓库自己的
`js_compile::compiler::disassemble` 打出来（`for (i=0;i<60000000;i++) t+=1`）：

```
 4:  get_loc1 1: i
     push_i32 60000000
     lt
     if_false8 23
     get_loc0 0: t
     push_1 1
     add
     put_loc0 0: t
     get_loc1 1: i
     post_inc
     put_loc1 1: i
     drop
     goto8 4
```

**13 条**。迭代 6000 万次 = **7.8 亿次分派**，不是我一直在算的 3.6 亿。

参考侧核对：`qjsc -c` 出的函数体 21 字节；按 QuickJS 的 opcode 长度
（`get_loc1`/`push_1`/`add`/`lt` 各 1 字节，`push_i32` 5 字节，
`if_false8`/`goto8` 各 2 字节）约 12–13 条。**两边分母可比。**

### 11.2 修正后的两个实现（`/tmp/huge.js`，绑核 2，交替测 3 轮）

| | 我们 | 参考 | 倍率 |
|---|---|---|---|
| instructions / 分派 | **48.6** | **11.5** | 4.2× |
| cycles / 分派 | **13.24** | **2.35** | 5.6× |
| IPC | 3.67 | 4.89 | 1.33× |

**参考每个 opcode 只花 2.35 cycles。** 它有 11.5 条指令，在宽度 5 上若只靠吞吐至少要
2.3 cycles——也就是说它**把相邻 opcode 完全重叠执行**了。我们 13.24 cycles，比
48.6/5 ≈ 9.7 的理论吞吐值还高，说明除了指令多，**还有真实停顿**。

这才是"为什么慢"的形状：**指令多 4.2 倍 + IPC 差 33%，两者都要修。**

### 11.3 我上一节的两个微基准都不成立

§10.1 那个 `/tmp/abi_bench` 用它否掉了 ABI 假设，**但那个实验不可信**：

1. 它跑 **6 条 opcode**，真实循环是 13 条——形状不对；
2. 2e6 迭代跑 **0.04 秒**，而真实解释器同样量级要 **2.7 秒**（差 68 倍）；
   一个比真实代码快两个数量级的"复现"没有捕捉到任何真实成本；
3. §10.2 的 `/tmp/call_bench` 变体 B/C 直接跑出 **0.00 秒**（被 LLVM 提成空循环），
   我却在文字里拿它的 0.00 去和 A 的 0.02 比。

**所以 §10 的结论要撤回一半**：ABI/值表示这条线**是开放的，不是被否掉的**。我把
"无效实验"当成了"否定证据"，这比一开始那个没测就推 NaN boxing 的错误更糟——后者是草率，
前者是用错证据关掉一条可能对的路。

### 11.4 现在真正知道的

- 分母校准后差距是 **4.2 倍指令、5.6 倍 cycles**，两者都要解释。
- 唯一**忠实**的实验是 §10.2 第一行：真实代码里 `push`+`pop` 一起 `inline(always)`，
  指令 −6.8%（37.97G→35.40G），时间 2.74→2.73。**少了 2.6G 条指令却不省时间**，
  说明省下的是能和别的指令重叠的指令，真正卡住的是依赖链。
- 但把 `get_loc`+`push` 合并成一次调用（消除中间那次栈槽往返）也**零收益**，
  这条依赖链假设因此也不硬。

**最终原因仍然不知道。** 下一个可信的实验必须是**忠实的**：在真实 `interp.rs` 上，
用 13 条 opcode 的真实循环，每次只改一个结构（栈改成 `(ptr, len)` 裸数组 / 分派改
computed goto / 值改 8 字节），各自测 **instructions 和 cycles 两个数**。微基准这条路
我已经证明它骗我。

---

## 12. 用户要的"指令差 50%"实验：做了，找到真杠杆了（2026-12-01）

§10–11 花了五轮零收益，最后停在"最终原因不知道"。用户问：**能否做个指令差 50% 的实验？**
可以，而且它一次就定位了真杠杆。前五轮失败是因为都在抠单条指令的成本，
这次改的是**分派次数**。

### 12.1 关键发现：融合只在"上界是 arg"时才命中

`insn::fuse` 已有 7 种融合，包括 `LtLocArgJump`（循环头：`get_loc x; get_arg a; lt;
if_false t` → 1 条）和 `AddImmLoc`、`PostIncLoc`。但 `LtLocArgJump` 要求右操作数是
**arg**。所以：

| 写法 | 命中融合 | insns |
|---|---|---|
| `(function(){var i;for(i=0;i<60000000;i++)…})()` 上界立即数 | 2 | 18 |
| `function f(n){var i;for(i=0;i<n;i++)…}` 上界 arg | **5** | 19 |

立即数上界的循环头**永远不融合**——而这是最常见的写法之一。

### 12.2 同一工作量，融合把差距从 5.7× 压到 3.3×

| | 我们 | 参考 | 倍率 |
|---|---|---|---|
| `huge.js`（2 融合） | 2.73 s | 0.48 s | 5.7× |
| `argbound.js`（5 融合） | **1.63 s** | 0.50 s | **3.3×** |

指令与周期同步下降（**这正是用户要的 50% 量级**）：

| 指标 | huge.js | argbound.js | 变化 |
|---|---|---|---|
| instructions | 37.94 G | **23.06 G** | **−39%** |
| cycles | 10.31 G | **6.19 G** | **−40%** |
| 时间 | 2.73 s | **1.63 s** | **−40%** |

三者同步，**这解答了 §10.2 那个悖论**：`push`+`pop` 内联省下的 6.8% 是与别的指令可重叠
的序言指令；而少 39% 的**分派次数**砍掉的是串行依赖链上的真实工作。
**分派次数才是那个"最终原因"的主项。**

正确性核对：两侧与 node 都输出 `60000000`。

### 12.3 差距不是一个数，是一张分布

再测三种真实写法（绑核 2，交替各 3 次）：

| 脚本 | 我们 | 参考 | 倍率 |
|---|---|---|---|
| `while(i<n){t=t+2;i=i+1}` | 0.82 s | 0.29 s | **2.83×** |
| `for(…)s+=i`（`AddLocLoc`） | 2.12 s | 0.54 s | 3.93× |
| `for(…)a[i]=i`（数组写入） | 0.44 s | 0.03 s | **14.67×** |

**没有单一原因**：数组元素写入是 14.7 倍的离群点，简单循环只差 2.8×。
"优化解释器"不是一个任务，是按 opcode 排优先级的一张表。

### 12.4 下一步（按证据排序）

1. **`LtLocImmJump`**：立即数上界的循环头，当前完全不融合。§12.1 的 `huge.js` 就是它。
   需要三操作数（slot、imm、target），而 `Insn` 只有 `a`/`b`；`StoreImm` 用 `b` 存值、
   `LtLocArgJump` 用 `b` 存 target，所以这个融合要再挤一个字段或换编码。
2. **数组写入路径**（§12.3 的 14.7×）：独立的一项，收益最大。
3. 值表示 / ABI（§10.1 那条线）：仍未测清，但现在优先级排在分派之后。

**教训**：前五轮都在同一层（单条指令的成本）里试，而杠杆在上一层（分派次数）。
换一层再试，一次就出结果。

---

## 13. 做了 `LtLocImmJump`：2.72 s → 1.16 s（2026-12-01）

§12.4 第 1 项。**一个融合，把 `huge.js` 从 5.67× 拉到 2.42×。**

### 13.1 改了什么

`Fused::LtLocArgJump` 只匹配**上界是参数**的循环头，所以
`for (var i = 0; i < 60000000; i++)` 的头部四条指令从不融合。新增
`Fused::LtLocImmJump`（`get_loc x; push k; lt; if_false t`），并且把 `PushI32`
加进 `pushed_int`——之前只认 `push_i8`/`push_i16`，而 `60000000` 是 `push_i32`，
所以即使加了新融合也匹配不上（第一次编译通过、测出 2.72 s 没变，就是这个原因）。

`Insn` 从 16 字节变成 **20 字节**：`imm` 是第三个操作数，只有这一个融合用得到，
其余位置为 0。`--memory-limit` 按 `size_of::<Insn>()` 计量，所以自动跟着变；两处
"sixteen bytes" 的注释一并改了。

### 13.2 效果

| | 改前 | 改后 | 变化 |
|---|---|---|---|
| 时间 | 2.72 s | **1.16 s** | **−57%** |
| 对参考倍率 | 5.67× | **2.42×** | — |
| instructions | 37.94 G | **18.86 G** | **−50%** |
| cycles | 10.31 G | **4.42 G** | **−57%** |

**指令 −50%、周期 −57%**——正好是用户要的那个量级的实验，这次是真实改动带来的。

其余用例（绑核 2，交替各 3 次，全部与参考/`node` 输出一致）：

| 脚本 | 我们 | 参考 | 倍率 |
|---|---|---|---|
| `huge.js`（立即数上界） | 1.16 s | 0.48 s | **2.42×** |
| `argbound.js`（参数上界） | 1.64 s | 0.50 s | 3.28× |
| `while(i<n){t=t+2;i=i+1}` | 0.83 s | 0.29 s | 2.86× |
| `for(…)s+=i` | 2.10 s | 0.54 s | 3.89× |
| `for(…)a[i]=i` | 0.44 s | 0.03 s | **14.67×** |

### 13.3 语义安全的两条边界

`run_fast` 的**不变量**是不跑脚本、不抛异常、不换帧，否则 `stop(pc)` 交给慢路径，
`frame.at` 才指向正确的指令。所以：

1. **计数器必须是 number**。`if (!is_number(&left)) return self.stop(pc)` ——
   `k < "4"` 这种要让 `to_number`/`to_primitive` 跑的情况全部退回慢路径。
2. **否定不能折叠**。`!(a < b)` 不是 `a >= b`：`NaN` 下两者都为 false，折叠会让循环
   永远转下去。clippy 的 `neg_cmp_op_on_partial_ord` 在这里是误报，加了
   `#[allow]` 并写明理由。

`execute_fused`（慢路径）那个臂则允许调 `relational(...)?`，因为它可以抛，且 `at`
已经是对的。

### 13.4 测试

- `a_loop_header_with_a_literal_bound_fuses`：`i < 60000000` 融合，`imm` 是 60000000，
  `width() == 4`。
- `a_loop_header_with_a_small_literal_bound_fuses`：`i < 7`（`push_7`）同样融合。
- 原有的 13 个 `insn` 测试无一回归；`check.sh` 全绿（差分 80/85、realworld 2/2、
  23 个 README 数字全对）。

### 13.5 剩下的

`b_array`（`a[i]=i`）仍是 **14.67×**，是 §12.3 里最大的洞，下一个就做它。

---

## 14. 做了 `put_array_el` 快路：`a[i]=i` 14.67× → 6.33×（2026-12-01）

§13.5 说下一个做它。**根因不是元素路径，是整数键被转成了字符串。**

### 14.1 根因

`perf` 的头名是这个，不是任何属性查找：

```
13.63%  grisu::format_shortest_opt          <- f64 最短往返
 6.06%  float_to_decimal_common_shortest
 2.45%  format_inner
```

`put_array_el` 走 `propkey` → `write_field_key`，而 `propkey_of` 对 `Value::Int(_)` 也调
`number_to_string`，**把整数键转成字符串**，随后 `array_index` 再把它 `parse` 回 `usize`。
一次整数下标写入，做了一次浮点最短往返格式化 —— 这就是 20% 的来源。

### 14.2 改了什么

`run_fast` 里加 `Opcode::PutArrayEl if self.fast_array_set() => {}`，和已有的
`GetArrayEl` 快路对称。整数索引直通 `array_store(heap, index, value)`，不生成字符串。

### 14.3 两个 bug，都被门禁抓住了

这个快路我写错了两版，**每一版都编译通过、smoke test 通过**，只有门禁抓得住。

**bug 1：pop 先于判定。** 第一版在 peek 之后 pop 三个操作数，再调 `array_store`；
它返回 `false`（typed array 不是 `ObjectKind::Array`）时我直接 `return false` ——
**栈已经空了**。慢路径接手时没有操作数，报 `cannot set property 'undefined' of undefined`。
`cargo test` 的 `typed_array_reads_and_detachment` 等 5 个测试立刻失败。

修法：**所有判定都在 pop 之前**。pop 之后 `array_store` 必须成功。

**bug 2：静默吞掉严格模式的 `TypeError`。** 判定改成 pop 之前之后，差分套件报：

```
GAP  test_array: FAIL — expected exception
GAP  test_array_extension: FAIL — expected exception
```

`Object.preventExtensions(b)` 之后 `b[3]=9` 在严格模式下**必须抛 `TypeError`**，我只检查了
`elements_writable()`（那是 `Object.freeze` 的位），没检查 `is_extensible()`，于是写入
**静默成功**。这是最糟的一类错误：程序继续跑，值没人要。

修法：`is_extensible()` + `index < array_length()`，两者都要求才走快路。

### 14.4 判据（每条都是慢路径也会走的分支）

| 条件 | 为什么 |
|---|---|
| 键是 `Int` 且 `>= 0` | 这就是 `array_index` 接受的集合 |
| 目标是 `is_array()` | typed array 的元素在 buffer 里，不是元素向量 |
| `elements_writable()` | `Object.freeze` |
| `is_extensible()` | `preventExtensions`/`seal` 下要抛 `TypeError`，只有慢路径能抛 |
| `index < array_length()` | 超过长度会扩数组/改 length，那是慢路径的问题 |
| `element_attributes(index).is_none()` | `defineProperty` 记录的描述符 |
| `index + 1 <= ARRAY_ELEMENT_LIMIT` | `array_set` 会拒绝的上界 |

`new Array(n)` 后连续 `a[0], a[1], …` 填空：`index < length` 成立、`is_extensible` 成立，
走快路，`array_set` 只 `resize` 一个洞 —— 这正是快路存在的形状。

### 14.5 效果

| | 改前 | 改后 | 变化 |
|---|---|---|---|
| `b_array`（`a[i]=i`, 2e6） | 0.44 s | **0.19 s** | **−57%** |
| 对参考倍率 | 14.67× | **6.33×** | — |

其余用例无回归（绑核 2）：`huge` 1.23 s (2.56×)、`argbound` 1.64 s (3.28×)、
`b_while` 0.83 s (2.86×)、`b_addloc` 2.11 s (3.91×)。

### 14.6 测试

新增 `an_array_element_store_is_fast_but_not_too_fast`，13 条断言，**每条期望值都从
`qjs` 实测抄来**，覆盖：填空、前沿填满、超长度扩张、字符串键、`preventExtensions` 抛
`TypeError`、`seal` 抛 `TypeError`、typed array 不写入。

### 14.7 剩下的 6.33×

`b_array` 现在的热点是 `Vec::extend_with` 4.4% 加 `malloc`/`_int_free`/`cfree` 共 18% ——
是 `new Array(n)` 的向量分配与填充，属对象系统，不是这条路径能解决的。

---

## 15. 分配器：`array:push` 跨过门槛，`b_array` 再快 37%（2026-12-01）

用户说「先分配器，它似乎也影响 push」。**方向对，但归因和预想的不一样。**

### 15.1 先量，再动手

`array:push` 的 `perf` 头名不是分配器，而是一个**字符串**：

```
16.19%  JsObject::own_property_key          <- 属性表线性扫描 + 字符串比较
 7.42%  JsObject::write_value_key
 6.50%  malloc / 5.55% _int_free / 2.73% cfree
 2.87%  Value::to_js_string / 2.69% Wtf8::new
```

`malloc` 合计 12.6%，但 `own_property_key` 16% 更大。两个都要查。

### 15.2 第一个来源：我自己上一轮写的重复检查

`PutArrayEl` 快路里我写了 `object.element_attributes(index)`，防 `defineProperty` 记录的
描述符。它是这样实现的：

```rust
pub fn element_attributes(&self, index: u32) -> Option<Property> {
    self.own_property(&index.to_string())      // 整数 -> 字符串，再扫 props
}
```

**每次元素写入都做一次 `index.to_string()` 加一次 `props` 线性扫描** —— 这正是上一轮
刚消掉的那个整数转字符串，我换个入口又请回来了。

而且它是**多余的**：`array_store` 第一句就是

```rust
if self.elements_writable() { return self.array_set(...) }
```

可写时根本不看描述符。快路已经把 `elements_writable()` 查过了，这次检查纯属重复。

删掉：`b_array` 0.19 s → **0.12 s**（−37%），`array:indexed` 不变。

### 15.3 第二个来源：native 帧预存函数名

`to_js_string` + `Wtf8::new` 那 5.5% 的来源是 `call_value`：

```rust
let name = function.own_property("name")
    .and_then(|p| p.value).map(|v| v.to_js_string()).unwrap_or_default();
self.native_frames.push((name, function.clone(), self.frames.len()));
```

**每调用一次 native 函数**（`values.push(i)` 就是一次）读一遍 `name` 属性、分配一个
`String`、存进帧里 —— 而这个字符串**只在构建栈追踪时**被读一次（`interp.rs:11007`）。
栈追踪是罕见事件；`push` 是热循环。

改成帧里只存函数对象，名字在追踪时现读：

```rust
native_frames: Vec<(Gc<JsObject>, usize)>
```

**这个改动顺带更正确。** 名字来自函数**对象**，所以 `Object.defineProperty(Array.prototype.map,
'name', {value:'zzz'})` 之后，追踪要报 `zzz (native)`——预存的旧名字报不出来。
实测与参考逐字符一致：

```
    at zzz (native)
    at <eval> (/tmp/tn.js:2:79)
```

`p1`：0.26 s → **0.20 s**（−23%），指令数 3.84 G → **2.98 G**（−22%）。

### 15.4 试过但放弃的：`pop_n` 的 `Vec`

`pop_n` 用 `frame.stack.split_off(start)` 返回一个新的 `Vec<Value>`，每个 `call` /
`call_method` 都分配一次，看着很像 malloc 的来源。直接量它：

```
3000 万次 split_off：47.7 ms  =  1.6 ns/次
```

**1.6 ns。** 1e6 次调用是 1.6 ms，占 0.20 s 的 0.8%。不值得动 —— 要改 `call_value`
的签名（`Vec<Value>` → `&[Value]`），牵连 `push_frame`/`construct`/`apply`，为一个
测不到的收益。

`malloc` 那 8% 的调用者符号级追不出来（内联打散了），没有证据就不改。这是 §14 那两
个 bug 的教训：改不动的 8% 和改错的 5% 不是一个价钱。

### 15.5 效果

| 用例 | 改前 | 改后 | 变化 |
|---|---|---|---|
| `array:push`（bench 口径） | 0.12–0.14× | **0.16× ok** | 跨过 0.15 门槛 |
| `array:push`（墙钟，1e6） | 0.26 s | **0.20 s** | −23% |
| `p1` instructions | 3.84 G | **2.98 G** | −22% |
| `b_array`（`a[i]=i`, 2e6） | 0.19 s | **0.12 s** | −37% |

`array:push` 从 `below floor` 变成 `ok` —— 这是 NFR-2 里第一个真的被这个系列改动推过
门槛的用例。其余无回归：`huge` 2.60×、`argbound` 3.26×、`b_while` 2.86×、
`b_addloc` 3.93×、`b_array` 4.00×。

### 15.6 `array:indexed` 为什么没动

8.00×，profile 是 `execute` 28.8% + `Interp::push` 28.6% + `fast_array_get` 13.3%。
`push` 只是 `frames.last_mut().stack.push()` —— 它高是因为**每条指令都调它**，不是它
本身贵。这是 §10.2 已经论证过的东西：单条指令的微优化被乱序引擎吃掉，**串行的是分派**。
`array:indexed` 的循环体是 6 条指令一条链（`get_loc; push; and; get_array_el; add;
put_loc`），要动它得融合，不是省 `push`。

### 15.7 测试

- 新增 `a_native_frame_reports_the_name_it_has_now`：断言 `at map (native)`，以及改名后
  变成 `at zzz (native)`——后者是预存名字做不到的，锁住了「名字来自哪个对象」。
- 期望值第一版是我猜的（`not a function`），实际是 `callback is not a function`，列号也
  差一位。**从 `throws()` 的实测值抄**，这正是 §14.6 同一条教训。
- 已有的 5 处 `(native)` 栈追踪断言（`toISOString`、`getTime`、`RegExp`、`BigInt64Array` …）
  全部通过，是这个改动的现成回归覆盖。

---

## 16. `PostIncLoc` 就地读写：空循环 268 → 204 指令/迭代（2026-12-01）

§15.6 说 `array:indexed` 的瓶颈是「每条指令都调 `push`」，属分派问题。查下去发现
**分派之后还有一层浪费：一次借用做两遍。**

### 16.1 先量一条记录到底多少钱

用两个 `n` 值做差分，把启动开销排除掉（这个方法本轮才用起来，之前一直在看总量的绝对值）：

| 循环体 | 指令/迭代 |
|---|---|
| `for(j=0;j<n;j++){}`（空） | **268** |
| `t+=1`（`AddImmLoc` 已融合） | 446 |
| `t+=j`（未融合） | 996 |

**空循环 268 条指令**，而参考实现整个 `array:indexed` 循环（读元素 + 相加 + 递增）才 270。
也就是说光循环骨架就吃掉了一个完整循环的预算。

空循环的 profile：`execute` 60%、**`put_loc` 32%**、`get_loc` 6.6%。

### 16.2 根因：`PostIncLoc` 把同一个槽借了两次

`Fused::PostIncLoc` 是空循环的全部增量，它原来是：

```rust
let Value::Int(left) = self.get_loc(slot) else { return self.stop(pc) };
self.put_loc(slot, ...);
```

`get_loc` 和 `put_loc` 各自 `frames.last_mut()` 一次、`code.loc_cell.get(slot)` 查表一次，
`get_loc` 还要 `clone` 出一个 `Value`。**两次借用、两次查表、一次 clone**，为的只是
对一个槽做 `+= 1`。

改成一次借用、就地读、就地写：

```rust
let frame = self.frames.last_mut().expect("a frame is live");
let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
let target = if cell < 0 { frame.locals.get_mut(slot) } else { None };
let Some(target) = target else { return self.stop(pc) };
let Value::Int(left) = *target else { return self.stop(pc) };
*target = ...;
```

`*target = ...` 这一次赋值同时**释放旧 `Value` 的引用计数**并写入新的——原来的 `clone`
和它配对的 `drop` 都没了。

**空循环 268 → 204 指令/迭代（−24%）。**

捕获槽（`cell >= 0`）直接 `stop`，语义上交给慢路径，行为不变。

### 16.3 试过但放弃的：`AddLocLoc` 的数字快路

`t += j` 的 `AddLocLoc` 在 `run_fast` 里是 `return self.stop(pc)`，看着像白丢了一个快路
（两个槽相加不跑脚本、不抛）。改成两个 `Int` 就地加：

| | 指令数 | 墙钟 |
|---|---|---|
| 改前 | 4.98 G | 0.35 s |
| 改后 | **5.43 G** | 0.36 s |

**更差。** 已回退。慢路径的 `stop` + 重推两个操作数 + `binary_add` 看着浪费，但它和分派
成本重叠，乱序引擎吃掉了；我这个版本在循环里多了一次 `match insn.fused` 分支和两次
`get_loc` 借用。

这是 §10.2 第三次被验证：**「看到一个 `stop(pc)` 就以为有收益」是错的直觉。**

### 16.4 效果

bench 口径（NFR-2 的 0.15× 门槛）：

| 用例 | 改前 | 改后 | |
|---|---|---|---|
| `dispatch:empty-loop` | 0.30 | **0.37** | |
| `dispatch:arith` | 0.15 | **0.16** | ok |
| `array:indexed` | 0.14 | **0.15** | **ok**（新跨门槛） |
| `object:allocate` | 0.14 | **0.15** | **ok**（新跨门槛） |
| `string:concat` | 0.66 | **0.86** | |
| `array:push` | 0.16 | 0.16 | ok |
| **below floor 个数** | **8** | **6** | |

`array:indexed` 和 `object:allocate` 两个用例跨过门槛。`string:concat` 的大幅改善是
同一个 `PostIncLoc` —— 它也在那个循环里。

### 16.5 测试

新增 `a_fused_increment_keeps_every_case_the_slow_path_handles`，5 个断言，覆盖这个臂
处理**和**拒绝的每一类：捕获计数器（闭包必须看到增量）、`i32` 溢出到 `Float`、浮点
计数器、字符串计数器（`ToNumber` + `toString`，不是 `+ 1`）。

期望值先写后验（`3.5`、`number 3`）——这次猜对了，但那是运气不是方法；本系列已经有
两次猜错的记录（§14.6、§15.7）。规矩是从 `qjs` 实测抄。

---

## 17. atom 表预先转成属性键：属性读不再每次 malloc（2026-12-01）

`property:monomorphic` 0.09×，最慢。查下去不是 inline cache 的问题，**是每读一次属性就分配一次内存。**

### 17.1 2408 指令/迭代，其中 2200 是浪费

还是用差分法量单次迭代（空循环是 204）：

| | 指令/迭代 |
|---|---|
| 空循环 | 204 |
| `total += shape.x + shape.y` | **2408** |

profile 里出现了不该有的东西：

```
20.49%  read_field_cached
 5.32%  malloc                      <- 属性读不该分配
 2.77%  rc_inner_layout_for_value_layout
 1.56%  __memmove_avx_unaligned_erms
 2.86%  atom_key
```

### 17.2 根因：`from_rc_str` 的名字和注释都在说谎

`get_field x` 要先拿到 `x` 的 `PropertyKey`，走的是 `atom_key`：

```rust
Atom::Str(text) => PropertyKey::String(Wtf8::from_rc_str(text)),
```

而 `from_rc_str` 是：

```rust
pub fn from_rc_str(text: &str) -> Wtf8 {
    Wtf8 { bytes: Bytes::Shared(std::rc::Rc::from(text.as_bytes())), valid: true }
}
```

**`Rc::from(slice)` 分配一个新的 `Rc<[u8]>` 并把字节拷进去。** 它的文档注释写的是
「Build from a `&str` without copying it … sharing the bytes is free」，`Wtf8.bytes` 的
注释也写着「with a `Box` each clone deep-copied the bytes」—— 注释描述的意图是对的，
但 `Rc::from` 从来就不共享任何已经存在的 `Rc`，它只能新建一个。

所以每次 `shape.x` 都是：malloc + memcpy + 之后一次 free。一个纯读循环里。

### 17.3 改法：和 `arg_cell`／`insns` 同一个套路

`CompiledCode` 里已经有两个「编译期算好、运行期只读」的表。加第三个：

```rust
/// The atom table as property keys, built once.
pub atom_keys: Vec<PropertyKey>,
```

`CompiledCode::new` 里一次性转换，`atom_key` 改成 `self.frame().code.atom_keys.get(index).cloned()`
—— 一次 `Rc` 引用计数加一，零分配。也计入了 `external_bytes`，`--memory-limit` 看得见。

**`malloc` 从 profile 里完全消失**，指令 2408 → **1923**/迭代，墙钟 0.81 s → 0.58 s。

顺带修好了 `Wtf8::new(value.to_string())` 那条：`Atom::Index` 的数字键现在也只格式化
一次，不是每次读。

### 17.4 试过但放弃的两件

**`get_field` 的 `run_fast` 快路。** 加了一个「只命中、不写缓存」的
`cached_field_read`，命中就一次分派搞完。**0.58 s → 0.57 s**，1.7%，不值得为它加一个和
`read_field_cached` 平行的实现（那正是 `run_fast` 的注释警告的「同一语义的第二份实现」）。
已回退。

**`Wtf8::eq` 加指针短路。** 它的注释里已经写着试过了：

> Comparing pointers first would be one branch cheaper for two atoms — but it is two *more*
> branches for the atom-against-atom comparison this actually sees … measured, it cost 7% of
> `property:monomorphic`.

信这条记录，不重复踩。

### 17.5 剩下的 0.13× 是什么

改动后 `read_field_cached` 26%、`cached_data_property` 8.7%、`memcmp` 5.1%。先确认
inline cache 是不是在命中——插了计数器量：

```
hit=9999998 miss=5
```

**命中率 100%。** 那 26% 就是命中的必要成本：一次哈希、两次键比较（一次比请求键，
一次确认那个槽位上的键没变——**两个比较不同，都必要**）、一次走链、一次取值。不是浪费。

### 17.6 效果

| 用例 | 改前 | 改后 | |
|---|---|---|---|
| `property:monomorphic` | 0.09 | **0.13** | |
| `property:polymorphic` | 0.10 | **0.13** | |
| `property:method-call` | 0.08 | **0.10** | |
| `dispatch:empty-loop` | 0.37 | **0.40** | |
| `array:push` | 0.16 | **0.20** | |

三个 property 用例同步改善，因为它们的每一次读都走同一个 `atom_key`。

### 17.7 测试

新增 `an_atom_becomes_the_same_property_key_every_time`，6 个断言，覆盖共用这条路径且
必须保持答案的情形：普通字段、整数 atom（`Atom::Index` 存的是数字，键要是十进制串）、
含未配对代理的键、原型链查找，以及 cache 变陈旧的两种方式（改已 cache 的属性、加新属性）。

与 `qjs` 逐行核对。`\uD800` 在 Rust 字符串里要写成 `\\uD800` 才能让 JS 看到字面量——
第一次写成 `\uD800` 编译不过，是编译器抓的。

---

## 18. 方法调用：passed 缓冲不再无条件复制（2026-12-01）

`property:method-call` 0.10×。**这轮收益最小的一个**，记下来主要是因为它量得很清楚，
以及顺手发现 `call:loop` 也跨了门槛。

### 18.1 分解

先把这个用例拆成三份，还是差分法：

| 场景 | 指令/迭代 |
|---|---|
| 空循环 | 204 |
| `g(1)`（直接调用一个空函数） | **1932** |
| `c.add(1)`（一次属性读 + 调用） | **2531** |
| 完整（`this.value += by`） | **5117** |
| 参考实现，完整 | **750** |

**一次函数调用本身就是 1700 条指令。** 参考实现整个方法调用是 750。

### 18.2 找到的第一处：passed 缓冲

`push_frame` 里原来无条件做这件事：

```rust
let mut passed_values = self.take_values(passed, Value::Undefined);
for (slot, value) in passed_values.iter_mut().zip(&args[..passed]) {
    *slot = value.clone();
}
args.resize(arg_count, Value::Undefined);
args.truncate(arg_count);
```

每个传入参数被 `clone` 进第二个缓冲，为的是让 `arguments` 能看到 `truncate` 会从形参槽
里丢掉的那些多余参数。profile 里 `memmove` 11.6% + `Vec::resize` 4.1%。

**但多数调用没有多余参数。** 那种情况下 `args[..passed]` 本身就是全部传入值——复制一份
是纯粹的浪费。

改成只在 `passed > arg_count` 时复制：

```rust
let passed_overflow = (passed > arg_count).then(|| { … });
```

`Frame` 从 `passed: Vec<Value>` 变成 `passed_count: usize` + `passed_overflow: Option<Vec<Value>>`，
加一个 `Frame::passed()` 访问器：`None` 时返回 `&self.args[..self.passed_count]`。

`memmove` 11.6% → **3.3%**（剩下的是池化缓冲的 `resize`），指令 5117 → 4985。

### 18.3 找到的第二处：键被克隆了

`get_field` 原来是 `let key = self.atom_key(a)` —— 上一轮已经把分配去掉了，但**仍然是
一个所有权的 `PropertyKey`**，也就是一次 `Rc` 计数加，用完再减。

`read_field_cached` 只读这个键。改成借用：

```rust
let code = self.frame().code.clone();
let key = &code.atom_keys[a as usize];
```

`Gc` 的 clone 是一次引用计数，但比「键 clone + 析构」便宜，而且它让借用能活过
`read_field_cached` 需要的 `&mut self`。

0.67 s → **0.64 s**（−4.5%），指令 4985 → **4935**。

### 18.4 停在这里的理由

剩下的 0.11× 是：`read_field_cached` 18% + `memcmp` 8.2% + `push_frame` 5% +
`pop_frame` 3.2% + `own_property_key` 3.2%。

**这些全是每次方法调用必须付的**：一次属性查找（带完整链校验）、一次建帧、一次拆帧。
参考实现也要付，它只是每样都更紧。上一轮已经量过 inline cache 命中率是 100%，所以那
18% 不是浪费。

`memcmp` 是两次键比较。上一轮引用过 `Wtf8::eq` 里的记录：加指针短路反而更贵（atom 对
atom 时多两个分支，量到是 7%）。这里两边确实指向同一个 `atom_keys[i]`，但改 `eq` 会
影响所有比较点，而收益上限是 8% 里的一部分——不值得在没量的情况下动一个交叉点。

### 18.5 效果

| 用例 | 改前 | 改后 | |
|---|---|---|---|
| `property:method-call` | 0.10 | **0.11** | |
| `call:loop` | 0.13 | **0.15** | **ok**（新跨门槛） |
| `array:push` | 0.16 | **0.19** | |
| `dispatch:empty-loop` | 0.37 | 0.39 | |
| **below floor 个数** | **6** | **5** | |

### 18.6 测试

新增 `arguments_sees_exactly_what_the_caller_passed`，5 个断言——**每一种形参数量与
实参数量的关系**都覆盖到了：多传（`(1,2,3)` 对 `function a()`）、少传（`()` 对
`function b(x)`）、不传、`undefined` 当实参、`...rest` 从传入值切片、`arguments[1]`
越过形参数量。这正是「两个缓冲」曾经不同的地方。

---

## 19. 属性读进快循环：`get_field` 不再每次出圈（2026-12-01）

`property:monomorphic` 0.13×、`polymorphic` 0.13×。这两个一直是同一个原因，这轮把它
从两头都动了一下。**这是这几轮里最大的一次收益。**

### 19.1 单次属性读是 800 条指令

还是差分法，这次量的是「一次 `get_field` 值多少」：

| 循环体 | 指令/迭代 |
|---|---|
| `t += 1`（基线） | 314 |
| `t += o.x` | **1135** |
| `t += o.x + o.x` | **1890** |
| `t += o.x + o.y` | **1890** |
| 原型链 2 级 `t += o.x` | **1182** |
| 20 个属性的对象 `t += o.p0` | **1182** |

一次属性读 = **821 条指令**。

第一反应是缓存没命中，插桩验了一下：

```
HIT=4999999 MISS=4
```

**命中率 100%。** 那 821 条全在命中路径上。

### 19.2 慢在哪里：一个 `stop` 的往返

`run_fast` 是那个把 `pc` 放进寄存器的循环，它有一批内联的指令快路径——常量、局部变量
、算术、数组下标、融合记录。**`get_field` 不在里面。**

所以每次 `o.x` 都走：

```
run_fast → 不认识的 opcode → stop(pc)   写回 pc
        → 返回 execute          ret + 重新 match
        → step()                重新取指、重新算宽度、写回 pc、再 match
        → execute_instruction   真正的属性读
        → 回到 run_fast         重新加载 code、pc、insns
```

`read_field_cached` 本身只占 profile 的 18%，但它是**被打断了一整圈之后**才被调用的。

### 19.3 第一版是错的，而且更慢

照 `fast_array_get` 的样子加了个 `fast_field_get`，结果 **1890 → 2295 指令，慢了**。

原因两个，都很值得记：

1. **守卫和取值各调用了一次。** 我写了 `if self.fast_field_get(..).is_some()` 然后在体内
   再调用一次，哈希算了两次、链走了两遍。
2. **`site` 传的是 `insn.offset`（字节偏移），而慢路径传的是 `next`（指令索引）。**
   两者不一致 → **每次都快路径 miss → 每次都走完整慢路径 → 还多付了一次哈希**。
   慢 31%（902 → 1282 指令），而且**没有任何测试能发现**——它只是慢，不是错。

   `get_field` 慢路径的 `next` 是 `pc + insn.width()`，快路径必须传同一个值。

### 19.4 正确的版本

```rust
Opcode::GetField | Opcode::GetField2 => {
    let Some(value) = self.fast_field_get(insn.a as usize, pc + insn.width()) else {
        return self.stop(pc);
    };
    if insn.op == Opcode::GetField2 {
        self.push(value);            // 保留接收者给 call_method
    } else {
        let frame = self.frame_mut();
        match frame.stack.last_mut() {
            Some(slot) => *slot = value,   // get_field 是原地替换，不是 pop+push
            None => return self.stop(pc),
        }
    }
}
```

`fast_field_get` 只读：miss 时不记缓存（慢路径马上会记，记两次等于每次首次访问都建两遍
链），命中测试和 `read_field_cached` 完全相同——同一个槽、同一个键、同一个 `cached_hit`。

`get_field` 是**栈顶原地覆盖**：长度不变，`Vec` 不用做容量检查，旧值只 drop 一次。

### 19.5 顺手的两处

`cached_hit` 加了 level 0 的短路。它原来无条件 `target.clone()`（引用计数加）再进循环，
而单态读**永远**只走第一级。现在 level 0 直接 `target.upgrades_to(weak)` + 一次
`cached_property_at`，不 clone、不 `proto()`。

新增 `JsObject::cached_property_at(index, key, expected_len)`：把 `props_len()` 和
`cached_data_property()` 的**两次 `RefCell` 借用合成一次**，长度、键、是否访问器在同一个
借用里查完。原形式是两次借用、两次 `props.get`，而这两次调用就是单态命中的全部内容。

### 19.6 效果

| 用例 | 改前 | 改后 |
|---|---|---|
| `property:monomorphic` | 0.13 | **0.15–0.16** |
| `property:polymorphic` | 0.13 | **0.14** |
| `property:method-call` | 0.11 | **0.12–0.13** |
| `array:push` | 0.16 | **0.20–0.26** |

`property:monomorphic` 单次属性读 **821 → 902−314 = 588 条**（整个用例 1890 → 1550 指令，
0.66 s → 0.50 s，−24%）；`polymorphic` 2455 → 2117 指令，1.02 s → 0.77 s（−25%）。
`method-call` 也沾光，因为它循环体里的 `get_field2 add` 走同一条快路径。

`property:monomorphic` 和 `polymorphic` **跨过了 0.15× 门槛**（0.13 → 0.15/0.14，
polymorphic 还在门槛线上浮动）。`global:read` 仍在 0.10–0.11——它不是回归，这轮之前
就是，之前那一轮我数 below-floor 个数时漏看了它。

### 19.7 测试

`inline_cache.rs` 新增两个，其中 `the_fast_loop_and_the_slow_arm_agree_on_every_lookup`
是 13 个用例的一致性表：每个用例在循环里**先预热**（快路径跑），再通过**同一个字节码
site** 观察。覆盖自有数据属性、删除后读、访问器、数据属性改成访问器、Proxy、每次读都变
的 getter、原型命中、接收者上新增阴影、删阴影后回落到原型链、`get_field2` 的接收者、
值是对象、字符串接收者、数组越界。

**它抓不到 19.3 里那个 bug**——我特意用 `insn.offset` 破坏了 site 验证过：12 个测试全过，
只是慢了 31%。所以注释里写明了这一点：那条不一致只能靠性能发现，测试能担保的只是「答案
一样」。这个限制是真实的，写下来比假装没有好。

---

## 20. 全局变量读：不再每次分配一个名字（2026-12-01）

`global:read` 0.10×。这轮去掉的是**每次全局读一次 `String` 分配**，和一次多余的
`Gc` 引用计数。

### 20.1 量

用例是 `total += GLOBAL_A + GLOBAL_B`，两个 `get_var`：

| 循环体 | 指令/迭代 |
|---|---|
| `t += 1`（基线） | 314 |
| `t += GA` | **1208** |
| `t += GA + GB` | **2034** |

单次 `get_var` = **894 条指令**。profile：

```
17.70%  global_binding
13.91%  get_global
13.50%  push
 4.17%  malloc
 1.88%  String::clone
12.50%  memcmp          （这一项在第一处修完之后才露出来）
```

### 20.2 每个全局读分配一个 `String`

`get_global` 的第一行是 `let (name, lexical, _) = self.global_binding(slot)`，而
`global_binding` 这么开头：

```rust
let name = self.global_name(slot);   // closure_vars[slot].name.clone() —— 一次堆分配
let lexical = self.realm.globals.contains_key(&name);   // 一次哈希
```

**名字在代码对象里躺着不动，而每次读都复制一份。** 一个循环里的全局读就是每轮一次
`malloc` + 一次 `free` + 一次 `HashMap` 哈希 + 一次 `String` 析构。

改成借用：

```rust
let code = self.frame().code.clone();        // 引用计数加，让借用活过 &mut self
let name = code.code.closure_vars.get(slot).map(|c| c.name.as_str()).unwrap_or_default();
let lexical = self.realm.globals.contains_key(name);
```

`global_binding` 从 profile 里消失了（17.7% → 0），`malloc` 4.2% → 0。

`global_binding` 本身留着：`put_global` 和 `init_global` 要 **move** 名字进表里，那里
一次分配是必需的。热的只有读。

### 20.3 `scopes_are_plain` 每次 clone 一个 `Gc` 只为问 `is_none`

第一处修完，`visible_local_vars` 露出 4.1%。它返回 `Option<(Gc<LocalVars>, u8)>`，而
`scopes_are_plain` 只问 `.is_none()` —— 那个 `Option` 换来一次 `Gc` 引用计数加和一次减。

加了 `has_visible_local_vars()`，同样的判断，不构造句柄。1580 → 1513 指令。

### 20.4 名字被比了两次

第三处是 `memcmp` 12.5%：

```rust
&& cached.name == name                                   // 第一次比较
&& object.data_property_at(cached.index, name)           // 里面又比一次
```

两个比较的**字节来源不同**，但都是同一个 `name`。`cached.name` 那个字段存在的理由是
「slot 会碰撞」；而 `data_property_at` 比较的是**属性表里那个位置的名字**，它同时抓住了
碰撞和表被 delete 重排两种情况。

所以 `GlobalCache.name` 整个删掉了，只留 `data_property_at(cached.index, name)`：

```rust
if let Some(cached) = &self.global_cache[site]
    && object.upgrades_to(&cached.object)
    && let Some(value) = object.data_property_at(cached.index, name)
```

这还顺手去掉了一次 `name.to_string()`（每次记录缓存条目时的分配）。

### 20.5 效果

`global:read` **0.10 → 0.14–0.16**（跨过 0.15× 门槛），指令 **2034 → 1447**（−29%）。

### 20.6 测试

`inline_cache.rs` 新增三个：

* `the_global_variable_cache_is_keyed_by_name_not_just_slot` —— 两个函数读不同全局、
  槽号相同，交替预热后各读各的。这是 `GlobalCache.name` 删掉后最该担保的事。
* `the_global_variable_cache_notices_every_way_a_global_can_change` —— 6 个用例：原地
  重定义、数据属性改成访问器、别的全局出现、普通写入、闭包读、`eval` 加的 `var`。
* `a_lexical_global_never_goes_through_the_variable_cache` —— `let`/`const` 在侧表里，
  缓存记的是属性表下标，描述不了它们。

写这条时踩了一次自己的坑：一开始用 `var B = 1` 再 `defineProperty` 改成访问器，两个引擎
都抛 `TypeError: cannot redefine property`——`var` 全局是不可配置的。隐式全局（`B = 1`
无声明）才可以，改成那个之后两引擎一致答 `77`。这条注释写进了测试里，因为它解释的正是
那个用例为什么长成那样。

---

## 21. 递归调用：`get_var` 进快循环，空帧不再借缓冲（2026-12-01）

`call:recursion` 0.08×，`fib(27)` 约 83 万次调用。这是**纯建帧 + 调用开销**，没有别的。

### 21.1 量

| | 指令 | 每次调用 |
|---|---|---|
| 我们 | 1741M | ~2100 |
| 参考 | 259M | ~312 |

**6.7×**。profile：`execute` 23.9%、`push` 13.1%、`push_frame` 9.3%、`pop_frame` 8.0%、
`get_global` 5.3%、`call_or_push` 5.2%、`memmove` 3.9%、`_int_free` 2.4%。

先把「一次调用多少」单独量出来，用空函数：

| 循环体 | 指令/迭代 |
|---|---|
| `t += 1`（基线） | 314 |
| `g()`（无参、空体） | **1537** |
| `t += g(1)`（一个参数、返回值） | **2141** |

一次调用 **1223–1827 条指令**。

### 21.2 三处，按收益排

**（a）`get_var` 不在快循环里。** 和上一轮的 `get_field` 完全同构：`fib` 每次递归都要
读它自己的名字（一个全局 `get_var`），而 `get_var` 不在 `run_fast`，于是一次属性缓存
命中要付 `stop(pc)` + 返回 + `step` 重派发 + 重入。

加了 `Opcode::GetVar` 的快路径，守卫就是 `get_global` 的第一个分支，只读不写：

```rust
fn fast_get_plain_global(&self, slot: usize) -> Option<Value> {
    let name = frame.code.code.closure_vars.get(slot)?.name.as_str();
    if self.realm.globals.contains_key(name) { return None; }   // lexical
    if !self.scopes_are_plain() { return None; }                 // eval/with 在作用域里
    let cached = self.global_cache[slot & (GLOBAL_CACHE_SLOTS - 1)].as_ref()?;
    if !object.upgrades_to(&cached.object) { return None; }
    object.data_property_at(cached.index, name)
}
```

1631 → **1519M**（−6.9%）。顺带 `global:read` 也从 1447 掉到 **1307** 指令。

**（b）空帧也去借缓冲。** `take_values(0, …)` 会从池子里 pop 一个 buffer、`clear`、
`resize(0)` —— 四次操作换来一个空的 `Vec`。一个没有局部变量的函数（`fib` 就是）
每次调用都这样。改成 `if len == 0 { return Vec::new(); }`。1727 → **1631M**（−5.6%）。

**（c）`args.resize` + `truncate` 在等长时是空操作。** 实参数等于形参数量是绝大多数
调用，那时这两个调用只是两次长度比较。加 `if passed != arg_count` 包起来。1748 → **1727M**。

### 21.3 试了但更慢的两条

**把 `args` 纳入池化：1741 → 2087M，慢了 20%。** 池子是 LIFO 的 `Vec<Vec<Value>>`
（`RECYCLE_SLOTS = 8`），加进第四类 buffer 后 `args` 和 `stack`、`locals` 抢同样的槽，
而 `args` 每次都要重新 `resize` 填充——填充的开销超过省下的那次 `malloc`。回退了。

**`RECYCLE_SLOTS` 8 → 32：1519 → 1510M。** 0.6%，不值得为它改一个解释池行为的常量。

### 21.4 效果

`call:recursion` **0.08 → 0.10–0.14**，指令 **1741M → 1519M**（−13%），墙钟
0.13 s → **0.11–0.12 s**。这个用例参考侧只有 14–19 ms，测量噪声占比大，所以区间宽。

### 21.5 测试写了但证明不了什么——写下来

新增三个测试里，`a_scoped_read_never_answers_from_the_global_cache` 本来想覆盖
「`with` 里的名字必须回落」。**写完之后故意删掉 `fast_get_plain_global` 里的
`scopes_are_plain()` 守卫，17 个测试全过。**

原因查清楚了：`with (o) { x }` 根本不编译成 `get_var`。反汇编出来是：

```
push_atom_value x
get_loc1 1: "<with>"
in
if_false8 …
get_loc1 1: "<with>"
push_atom_value x
get_array_el
```

一个 `in` 测试加一次 `get_array_el`，和全局变量缓存没有关系。所以那个守卫删掉也不会被
这组测试发现——它是 `get_global` 文档里写的条件，保留是对的，但测试担保不了它。

我把这一点写进了测试的注释里，而不是留一个看起来在守它的用例。`eval` 那条路径同理：
`eval("var g=99")` 进的是**调用者**的 `local_vars`，而 `r()` 里的 `g` 编译期就解析到了
全局，读到的仍是 1——两个引擎一致，但也不是这个守卫在起作用。

---

## 22. `[[Set]]` 的三个漏判，和写路径的一条捷径（2026-12-01）

一开始只是为了 `property:method-call`（0.12×）。目标是 `this.value += by` 的写那一半：
`own_property_key` 5.3% + 它内部的 `memcmp`。加了一条捷径，量到 −7.5% 指令。

然后给这条捷径写正确性用例，**发现三个和参考不一致的行为，而且都不是这轮引入的**
（用 `git stash` 回测确认过：改动前后一模一样）。

### 22.1 三个漏判

**（a）继承的只读数据属性被遮蔽了。** `set_property_with_key` 里那一行是：

```rust
if owner.ptr_eq(object) && !property.writable {   // ← ptr_eq 让继承的漏了
```

`Object.create(Object.freeze({x: 1}))` 之后 `o.x = 9`，规范说 §10.1.9.2 step 4 拒绝，
不创建自有属性。实际答案：

| | `o.x` | `o.hasOwnProperty('x')` |
|---|---|---|
| 我们 | `9` | `true` |
| 参考 | `1` | `false` |

**（b）getter-only 在严格模式下静默。** 同一个函数里，访问器分支是「没有 setter 就
`return Ok(())`」，两种模式一样。规范要的是 sloppy 静默、strict 抛 `TypeError`——和紧挨着
的只读数据属性分支遵循的是同一条规则，那一支本来就分了模式，这一支漏了。

**（c）数组索引不查原型链。** `arr[0] = 7` 直接写元素向量，而 `[[Set]]` 要求先查原型链。
`Object.defineProperty(Array.prototype, '0', {set})` 之后：

| | `arr._s` | `arr.hasOwnProperty('0')` |
|---|---|---|
| 我们 | `undefined` | `true` |
| 参考 | `7` | `false` |

setter 从没被调用，数组还多了个规范不会有的自有索引。

三处都修了。第三处顺手也覆盖了数组索引上的继承只读和继承 getter-only。

### 22.2 捷径本身

写路径没有 inline cache，每次赋值走完整的 `set_property_with_key`：proxy 测试、
typed-array 测试、数组索引测试、`length` 测试，最后才线性扫一遍属性表。

但 `this.value = …` 的绝大多数情况是「自有、可写、非访问器的数据属性已经在那」——
那时 `[[Set]]` 没有任何决定要做：自有属性本来就遮蔽原型链，对象本来就有这个键所以
不用查可扩展性，`[[DefineOwnProperty]]` 也不用跑。所以在 `write_field_key` 最前面加：

```rust
if object.proxy_state().is_none()
    && !object.is_array()
    && object.typed_array_element_type().is_none()
    && object.write_value_key(key, value.clone())
{
    return Ok(());
}
```

`write_value_key` 自带「找不到就 `false`」和「访问器/只读也 `false`」，所以三个排除项
之外它只会在等价的情况下成功。**4397 → 4075 指令/迭代（−7.5%），`property:method-call`
0.12 → 0.14。**

### 22.3 测试

`builtins.rs` 新增两个，都验证过能抓到 bug（逐个 `git revert` 那一行，测试失败）：

* `an_assignment_that_cannot_stick_refuses_the_way_the_spec_says` —— 5 组断言：自有
  getter-only（两种模式）、继承只读（两种模式 + 深层原型）、类的 getter、继承可写属性
  被正常遮蔽、继承 setter 被调用。**回退 `ptr_eq`：`"no throw\n2 true\n2 true\n"`
  vs 期望 `"TypeError\n1 false\n1 false\n"`。回退 getter-only 分支：`"no throw\n4\n"`
  vs 期望 `"TypeError\n4\n"`。**
* `an_array_index_consults_the_prototype_chain_before_the_element_vector` ——
  **回退那段原型链检查：`"undefined true\n7 1\n"` vs 期望 `"7 false\n7 1\n"`。**

### 22.4 一个观察

这一轮的收益（7.5%）和它挖出来的东西不成比例：**三个沉默的错误答案**，全都在
`sloppy` 模式下最不易察觉的位置（静默失败、静默遮蔽、静默漏调 setter）。

写「快路径」的时候最容易犯的错就是拿「常见情况」代替「全部情况」。我加捷径时列的排除项
（proxy / array / typed array）是对的，但如果没有为它写那十几行边界用例，那三个 bug
会原样留在里面——而 `check.sh` 的差分测试一直是通过的，因为它们不在那 85 个用例里。

---

## 23. `a[i]` 每次算了两次，和一次调用到底多贵（2026-12-01）

这轮做了三件事：`array:indexed` 的一个明确浪费、`polymorphic` 的逐项排查（结论是
没有浪费）、以及把 `call:recursion` 的差距量到一个能写成结论的程度。

### 23.1 `fast_array_get` 被调用两次

`run_fast` 里那一条是：

```rust
Opcode::GetArrayEl if self.fast_array_get().is_some() => {
    let Some(value) = self.fast_array_get() else { return self.stop(pc); };
    self.pop(); self.pop(); self.push(value);
}
```

守卫跑一遍查询，手臂里**再跑一遍**去取值：两次 `peek`、两次 `array_get`、两次
`Value` clone 换一个元素。`fast_array_get` 占 `array:indexed` 的 **13.1%**。

这和 `get_field` 快路径的第一版是**同一个错误**（上一轮 19.3 记过）。改成只查一次，并且
用「截两个再推一个」代替 `pop`+`pop`+`push`：

```rust
let frame = self.frame_mut();
frame.stack.truncate(frame.stack.len() - 2);
frame.stack.push(value);
```

**1217 → 1079 指令/迭代（−11%），`array:indexed` 0.15 → 0.16。**

### 23.2 `polymorphic` 的逐项排查，没有找到浪费

`polymorphic` 0.14。和 `monomorphic` 的差别只在循环体 15 条指令 vs 11 条（多了三元
运算的 `and`/`if_false`/两个 `get_loc`）。

**单条字节码指令的成本两边一致**：`polymorphic` 2117/15 ≈ 141，`monomorphic`
1550/11 ≈ 141。所以它不是「某个用例特别慢」，就是指令多。

profile 是 `execute` 44.7% + `push` 28%。查了 `push` 的汇编，是 `movups` + `inc` +
store length + `ret`，四条，编译得很紧——占比高只因为它在最内层执行次数最多。

试过并回退的：`AddLocLoc` 的数字快路径（`add_into_loc` 原来对数字走
push/push/`binary_add`/pop/put_loc，比它替换掉的融合前形式还多一次 `get_loc`）。
插桩确认这条路径确实被走（`AIL` 计数等于迭代数），但**指令数一点没变**（844 → 844），
说明省下的栈往返本来就不在那个循环的指令预算里。改动保留了（更直接、少两次 `Value`
clone），但不声称收益。

### 23.3 一次函数调用：1852 指令对 138

`call:recursion` 0.09–0.14，是所有用例里最差的。它在参考侧只有 12–19 ms，
`Date.now()` 的分辨率让墙钟读数信噪比很差，所以改用指令数。

用「一次调用 + 计数循环」的最小程序，两个迭代数做差分：

| | 每轮 | 减去空循环 314 |
|---|---|---|
| 我们 | 2166 | **1852** |
| 参考 | 452 | **138** |

**一次完整的函数调用，我们 1852 条指令，参考 138 条 —— 13.4×。**

`fib` 上验算：1519M / 83 万次调用 ≈ 1830，参考 259M / 83 万 ≈ 312，同一个量级。

profile 是帧管理 45%：`push` 17%（内含 `frames.push(Frame)`）、`take_values` 8.4%、
`pop_frame` 7.0%、`call_or_push` 7.2%、`memmove` 5.6%。

`Frame` 是 **240 字节**（汇编里的 `imulq $0xf0, %rsi, %r12` 就是按下标走这个大小的
步长），每次调用要把它移进 `Vec<Frame>`。参考的 `JSStackFrame` 是压在一条 push-down
栈上、`sp` 指针推进，没有这次移动。

**试过并回退的六条**：`args` 纳入池化（+20%）；`RECYCLE_SLOTS` 8→32（0.6%）；
`take_values(0)` 之外的 `clear`+`resize` 合并成一趟（−1%，更慢）；`stack` 不走池化
直接 `vec![Undefined; n]`（+35%）；`frames` 预分配容量（0%）；`AddLocLoc` 数字路径
（0%）。

**结论：这一条不是单点浪费，是帧管理的架构。** 要把 1852 降到接近 138，需要把
`Frame` 的五个 `Vec` 拆成一条 push-down 缓冲 + 偏移，那是一次解释器重写，不是优化。
把它写下来，是为了让这个 0.09 有一个明确的、量过的解释，而不是留成「也许再找找就有」。

### 23.4 效果

| 用例 | 改前 | 改后 |
|---|---|---|
| `array:indexed` | 0.15 | **0.16** |
| `property:polymorphic` | 0.14 | 0.14（无浪费可除） |
| `call:loop` | 0.14 | 0.14（同 23.3） |

### 23.5 `call:loop`：同一个结论，再试三条

`call:loop` 0.14，profile 和 `call:recursion` 几乎一样：`execute` 31.3%、`push` 13.1%、
`pop_frame` 8.0%、`call_or_push` 7.9%、`memmove` 7.6%、`take_values` 7.4%、
`_int_free` 2.5%。

那 2.5% 的 `_int_free` 是 `pop_n` 的 `split_off`：它给参数尾巴分配一个新 `Vec`，frame
被丢弃时再 `free`。看起来是明确的浪费，试了：

| 试法 | 结果 |
|---|---|
| `pop_n` 从池里取 buffer + `drain` 搬值 | 2183 → 3045（+39%） |
| `pop_n(0)` 直接 `Vec::new()` | 无参调用变快，但 0 参不在 bench 里；`call:loop` 2220（+2%） |
| `args` 纳入 `recycle` 池（上一轮试过） | +20% |
| `stack` 不走池化 | +35% |

前两条都回退了。原因和上一轮 `args` 池化那条一样：**`take_values(count)` 的 `resize`
填充比它省下的那次 `malloc` 更贵**——池里的 buffer 长度是 0，要重新写 `count` 个
`Value`，而 `split_off` 只是把已有的 `count` 个值搬过去。

所以 `_int_free` 的 2.5% 买的是「不用重新填充」，是划算的。

`call:loop` 是 `call:recursion` 的同一个问题，没有独立的浪费。两者的差距都在 23.3 那个
1852 vs 138 里。

---

## 24. 决定（2026-12-02）：目标不下调，走 unsafe 路线

§5/§6 记的是 2026-11-30 的决定：**A + C**——保留 NFR-6 不动，把 NFR-2 的目标下调成可验证的
形式。这一节推翻它。理由是**它依赖的第 3 节那张表，被后来的测量证伪了**。

### 24.1 推翻的是前提，不是结论

§3 的核心论证是一张表，说离目标最远的五个用例"没有一个是被操作数栈挡住的"，所以放开
`unsafe` 只会让已经最快的两个（dispatch 系列）再快一点。那张表里 `call:recursion`(0.09) 一行
写的是：

| 用例 | 现在/参考 | 时间花在哪（采样） | 放开 NFR-6 有用吗 |
|---|---|---|---|
| call:recursion | 0.09 | `lookup_key` 线性扫描 19%，`get_global` 20% | ❌ 需要隐藏类 |

**这一行在当时是对的，现在不对了。** §20/§21 把 `get_var` 的快路径和全局读的 `String` 分配
都去掉了，`lookup_key` 和 `get_global` 已经从 profile 里消失。§23.3 重新采样，`call:recursion`
现在是：

| 项目 | 占 `call:recursion` 的 |
|---|---|
| 帧管理（`push` + `take_values` + `pop_frame` + `call_or_push` + `memmove`） | **45%** |
| `execute`（分发骨架） | 29.6% |

用「一次调用 + 计数循环」的最小程序做差分（§23.3），得到**每次完整调用**：

| | 条指令 |
|---|---|
| 我们 | **1852** |
| 参考 | **138** |

13.4×。`Frame` 是 **240 字节**（汇编里的 `imulq $0xf0` 按下标走这个步长），每次调用要把它移进
`Vec<Frame>`；参考的 `JSStackFrame` 压在一条 push-down 栈上、`sp` 指针推进。**这正是 §3 说
"只影响 dispatch 系列"的那片区域，只不过它现在长在了最慢的用例上。**

所以 §3 的那句话——"挡住 0.5× 的不是操作数栈"——**已经从真的变成假的**。§5/§6 的决定建立在
它上面，跟着作废。

### 24.2 为什么不下调目标

下调到 0.3× 有一个诚实的理由（§4 C 那段写了：现在的文档一边写"目标 0.5×"一边写"未达标"，
读者分不清是失败还是进行中）。但那个理由**解决的是文档表述，不是工程判断**：它把"这件事有多
难"和"要不要做"混成了一件事。

- 目标 0.5× 不是拍脑袋：它是"能替换现有 quickjs 使用场景"这个项目目标的下限（`requirements.md`
  开头）。慢 2 倍以内是"可以用"，慢 10 倍是"演示品"。
- 而 §23.3 证明了**差距有一个具体的、非算法的地址**：帧的表示。不是"还差很多不知道在哪"，
  是"在这里，13.4×，45% 的 profile"。
- 有地址而不去，只因为要走的路要 `unsafe`——那是把安全边界当成了不比性能值得付的代价。这个
  判断在 §2 写那两次失败时是对的（**当时没有可信的收益数字**），现在有了：1852 → 目标 ~400
  量级，是 4 倍以上，落在 **NFR-2 最慢的一档**上。

**决定：NFR-2 的目标保持 0.5× 不下调。NFR-6 的 `interp.rs` 白名单条目从"留着不用"改成"要用"。**

### 24.3 §2 那两次失败，为什么这次不会再发生

§2 记了两次裸指针操作数栈的失败，都答错而不是崩溃。它们的根因是**两套真相**：

| 失败 | 根因 | 这次的防法 |
|---|---|---|
| 第一次 | `peek` 用 `ptr.read()` 按位复制 → 同一个 `Gc` 两个所有者 | 不按位复制：读出来的位置**立即**用 `ptr::read` 交给一个所有者，或原地 `mem::replace`，不产生别名 |
| 第二次 | 寄存器 `sp` 与 `Vec::len` 不一致 → 算术臂读旧的 `len` | **只有一个真相**：不引入第二个长度。栈的指针和长度仍是 `Vec` 的，只是访问走 `get_unchecked` |

换句话说：**这次的 `unsafe` 只做一件事——去掉边界检查，不改所有权模型、不引入第二套状态。**
`Vec` 依然是唯一的长度真相，`Gc` 依然是唯一的引用计数真相。§2 那两次都是想同时改这两件事。

这也是唯一一个能被 `scripts/check-unsafe.sh` 逐处断言、并且能被 `// SAFETY:` 写成一句话的
形态：*"容量由编译器在 `push_frame` 时按 `stack_size` 保证，且 `run_fast` 里每条会推栈的指令
之后都检查过 `len < capacity`。"*

### 24.4 具体要做什么

（**本节的原方案已被 §25.1 证伪**：原写的是"把 `Frame` 的五个 `Vec` 换成一条 push-down
缓冲"，但实测那五个里三个在最慢用例里是空的，合并省到零。现在的结论见 §25.3——剩下的杠杆
是"纯分派 34 vs 19 条/指令"和"`Frame` 240 字节的搬运"，前者才是 `unsafe` 该去的地方。
下面保留原文是因为 §24 的**决定**（不下调目标）不依赖它，只有这一段的技术方案作废。）

**当时的方案：把 `Frame` 的五个 `Vec` 换成一条 push-down 缓冲 + 偏移。** 不是"给操作数栈加
`get_unchecked`"——那是 §4 B 那个方案，收益未测且只影响 dispatch。当时认为要做的是帧本身：

`Frame` 现在是：

```rust
pub struct Frame {
    code: Gc<CompiledCode>,          // 8
    env: Gc<ClosureEnv>,             // 8
    this: Value,                     // 16
    args: Vec<Value>,                // 24
    arg_count: usize,                // 8
    passed: Option<Vec<Value>>,      // 24
    locals: Vec<Value>,              // 24
    stack: Vec<Value>,               // 24
    cells: Vec<Gc<ValueCell>>,       // 24
    callee: Option<Gc<JsObject>>,    // 8+
    new_target: Value,               // 16
    pc: usize,                       // 8
    slot_records: usize,             // 8
    strict: bool,                    // 1
}                                    // ≈ 240，实测 0xf0
```

五个 `Vec` 是 120 字节，且每次调用要各自 `Vec::new`/从池里取/搬进去。改成：

```rust
pub struct Frame {
    // 元数据照旧（~120 字节）
    buffers: FrameSlots,   // 一个 (start, args_end, locals_end, stack_end) 的偏移组合
}

// `Interp` 上的一条 push-down 缓冲：
//   values: Vec<Value>          —— args 和 locals 和 stack 都在这里，靠偏移区分
//   cells:  Vec<Gc<ValueCell>>  —— 只有真的要闭包时才占位
```

一次调用就是：记 `base = values.len()`，连续 `resize` 出 `arg_count + locals + stack_size` 个
槽，帧只存四个 `usize`。返回时 `values.truncate(base)`。**一次长度变化，不是五次分配。**

这一步做完之后，§24.3 那个 `unsafe`（`get_unchecked` 访问 `values[base + off]`）才有意义——
它省的是每条指令一次边界检查，而那个检查现在每次都要算 `base + off`。

### 24.5 这一版不做的部分

这个改动**不在 v0.11.0 范围内**。v0.11.0 是在它之前的账（三个用例 + 三个 `[[Set]]` 修复），
已经提交。帧的重写是独立的一次改动，规矩照旧：改一处、量一次、对拍参考，而且这次加一条——
**每个 `unsafe` 块必须有 `// SAFETY:`，且 `scripts/check-unsafe.sh` 逐文件断言**（它已经在
`check.sh` 里，只是此前 `interp.rs` 零个 `unsafe` 块，所以那条断言一直空转）。

**这条规矩当场就赚回了一次**：照它先量再改，§25.1 发现原方案要省的"五次分配"里三次根本
不存在，避免了一次 66 处访问点的无用改动。

---

## 25. `call:recursion` 的真实成本：`execute` 的 33.2% 到底是分派还是别的（2026-12-02）

（本节原先是"帧重写"的设计稿，§25 的原始版本把 `Frame` 五个 `Vec` 当成五次分配。**那个账
算错了**，实测推翻它，见 §25.1。现在是重新测出来的账，以及据此修改的计划。）

### 25.1 原设计错在哪：那五个 `Vec` 里四个是空的

原稿写的是：

> `Frame` 的五个 `Vec`（`args`/`passed_overflow`/`locals`/`cells`/`stack`，共 120 字节）合成
> 一条 push-down 缓冲，把五次分配变成一次。

听起来有道理，但**它没有先量"在最慢的用例里，那五个 Vec 有几个非空"**。量出来：

`call:loop` 的被调用方 `g` 的字节码是：

```
function: g
  args: x
  stack_size: 2
  opcodes:  get_arg0 0: x / push_1 1 / add / return
```

**没有局部变量、没有闭包、没有多余的参数。** 于是每次调用：

| `Vec` | `take_values` 的入参 | 实际开销 |
|---|---|---|
| `locals` | `vars.len() = 0` | **零**——`take_values` 第一行 `if len == 0 { return Vec::new() }` |
| `cells` | `var_ref_count = 0` | **零**——`Vec::with_capacity(0)` 不分配 |
| `passed_overflow` | `passed > arg_count` 为假 | **零**——`then(|| ...)` 不执行 |
| `args` | 来自 `pop_n` | 一次 `split_off`（`memmove`） |
| `stack` | `stack_size + 1 = 3` | 一次 3 槽的 `resize` |

**五次里三次是空的。** 把它们合并进一条缓冲，省到的是零，而 §23.5 已经量过同方向的三次
尝试全部更慢：

| 试法 | 结果 |
|---|---|
| `pop_n` 回池复用（代替 `split_off`） | 2176M → **2968M（+36%）** |
| `args` 纳入池化 | +20% |
| `stack` 不走池化 | +35% |

共同原因写在那节里：**`resize`/`extend` 的填充比它省下的那次 `malloc` 更贵**。这次又验了一遍
（§23.5 之后、本轮之前又跑了一次 `pop_n` 池化，同样 +36%）。

**这是 §2 那两次失败的同类：诊断指错了部件。** 原稿用"五个 `Vec`、66 处访问点、240 字节"
描述了改动的**规模**，却跳过了"这些字节在热点里到底有没有被用到"。规模大不代表收益大。

### 25.2 重新测：`call:loop` 的 2176 条指令花在哪

`call:loop` 每迭代执行 11 条字节码（循环体）+ 4 条（`g` 的函数体）≈ 15 条。2176 ÷ 15 ≈
**145 条机器指令/字节码指令**。profile：

| 符号 | 占比 |
|---|---|
| `execute` | 33.2% |
| `push` | 11.7% |
| `take_values` | 9.1% |
| `call_or_push` | 8.0% |
| `pop_frame` | 7.9% |
| `__memmove` | 7.2% |
| `dec_strong` | 3.3% |
| `push_frame` | 3.2% |
| `get_arg` | 3.1% |

**关键是 145 这个数里有多少是纯分派。** 用空循环隔离：

```
function f(n){ var t=0; for (var i=0;i<n;i++){} return t }
```

两个迭代数做差分，每迭代 **203 条**（参考 112 条）。这个循环的字节码是
`lt / get_loc / post_inc / put_loc / drop / goto` ≈ 6 条，所以**纯分派 + 这几条最简指令 =
34 条/字节码指令**，参考是 19 条。

**所以 `execute` 的 33.2% 不是"分派太慢"那么简单**：分派本身约 34 条/指令，而 `call:loop` 的
145 条/指令里，剩下 111 条在**各条指令臂自己的工作**——其中最大的一块是调用建立/拆除
（`push` + `take_values` + `pop_frame` + `call_or_push` + `memmove` ≈ 40%）。

### 25.3 据此改过的计划

原稿的三步（先换结构、再加 `get_unchecked`、再动 `cells`）**作废**：
第一步要省的东西（那三次空分配）不存在。

按测量，剩下的杠杆按收益排：

| 杠杆 | 证据 | 属于 `unsafe` 吗 |
|---|---|---|
| **`__memmove` 7.2% + `take_values` 9.1%** | `pop_n` 的 `split_off` 每调用一次 malloc；`stack` 的 3 槽 `resize` | 否，但三条替代方案都更慢（§25.1） |
| **`Frame` 的 240 字节搬运** | `execute` 里 `imulq $0xf0`（按下标走 240 字节步长）占 7.8% | 否——缩 `Frame` 即可，**未试** |
| **纯分派 34 vs 19 条/指令** | 空循环差分 | **是**——操作数栈免检访问，§24 原本说的就是它 |

**`Frame` 缩小（240 → 更小）是本轮唯一还没试过的、有明确证据的方向**：`execute` 里那 7.8%
的 `imulq $0xf0` 就是 `Vec<Frame>::push` 内联后的下标计算，`call:loop` 每迭代一次。把
`callee`/`new_target`（两个 `Value`，32 字节）移到侧表，或把 `pc`/`at` 压成 `u32`，都能减少
这次搬运，而且**不做任何分配**——正好避开"填充比 malloc 更贵"那个坑。

### 25.4 本轮没有动 `interp.rs`

两次实验（`pop_n` 池化 +36%、以及确认 `locals`/`cells`/`passed_overflow` 为空）都回退了。
`interp.rs` 与 `v0.11.0` 提交时逐字节相同。

---

## 25b. （作废）原"帧重写"设计稿留档

下面这一节是 §25 原稿，**已被 §25.1 证伪**，保留是为了让"诊断错了"这件事可查——和 §5 的
坑表同一个用途。不要按它动手。

§24 做了决定（不下调目标、走 `unsafe`），§24.4 说了要做什么。这一节是那个改动的执行计划，
以及**它没能在本轮完成的原因**。

#### 25.1 `Frame` 的字段

```rust
struct Frame {
    code: Gc<CompiledCode>,            //  8
    env: Gc<ClosureEnv>,               //  8
    this: Value,                       // 16
    args: Vec<Value>,                  // 24   ┐
    passed_count: usize,               //  8   │
    passed_overflow: Option<Vec<Value>>, // 24 │ 这五个一起 120 字节，
    locals: Vec<Value>,                // 24   │ 而且各自分配、各自回收
    cells: Vec<Gc<Cell>>,              // 24   │
    stack: Vec<Value>,                 // 24   ┘
    local_vars: Option<Gc<LocalVars>>, //  8
    pc: usize, at: usize,              // 16
    callee: Value, new_target: Value,  // 32
    cost: usize, stack_base: usize,    // 16
    tail: bool,                        //  1
}                                      // ≈ 240（汇编 `imulq $0xf0`）
```

#### 25.2 目标形状（作废）

`args`、`locals`、`stack` 合成**一条** push-down 缓冲；`cells` 单独一条（它装的是
`Gc<Cell>` 而不是 `Value`，且只有真被闭包捕获时才占位）：

```rust
struct Frame {
    // 元数据不变
    slots: Slots,   // 4×usize: base / args_end / locals_end / stack_end
}

struct Interp {
    values: Vec<Value>,        // args、locals、stack 都在这里，靠偏移切分
    cells: Vec<Gc<Cell>>,
}
```

一次调用：记 `base = values.len()`，一次 `resize` 出
`arg_count + locals.len() + stack_size` 个槽；帧只存 4 个 `usize`。
一次返回：`values.truncate(base)`。**一次长度变化，取代五次分配。**

#### 25.3 规模

| 项 | 数量 |
|---|---|
| `frame().stack` / `.args` / `.locals` / `.cells` 访问点 | **约 66 处** |
| `frame()` / `frame_mut()` 调用点 | 75 处 |
| 需要改成 `unsafe { values.get_unchecked(base + off) }` 的热路径 | `run_fast` 里所有推栈/读栈的臂 |

这不是"改几个指针"。它要动 `push_frame`、`pop_frame`、`recycle`、`run_fast` 的每一个臂、
`execute_fused`、以及所有走 `frame().stack` 的辅助函数。**任何一处漏改都会答错而不是崩溃**——
§2 的两次失败和 §5 的坑表都在说这件事。

#### 25.4 原定的三步（作废）

1. **只换结构，不加 `unsafe`。** 把三个 `Vec` 合成一条 `Vec<Value>` + 偏移，访问照旧走
   `values[base + off]`（带边界检查）。这一步应该**几乎不提速**——它省的是分配次数，但如果
   `resize` 的填充开销更大就会像 §23.5 那样变慢。**必须先量到它不慢，才走第二步。**
2. **加 `get_unchecked`。** 只有第 1 步量到基线不塌，这一步省下的每次边界检查才是有意义的。
   每个 `unsafe` 块配一句 `// SAFETY:`，`scripts/check-unsafe.sh` 逐文件断言。
3. **`cells` 也进 push-down**（如果第 1、2 步之后 `cells` 还在 profile 里）。

**第 1 步就要先量。** §23.5 已经证明过"合并缓冲"这件事可能更慢（`pop_n` 池化 +39%），
所以这一步的验收标准是"指令数不高于现在"，不是"看起来更整齐"。

#### 25.5 当时的阻塞（已解除）

**`cargo` 和 `rustc` 在本机消失了。** `/home/q/cot/repo/cargo/`（PATH 里的工具链目录）
整个不在了，系统里也没有别的副本：

```
$ ls /home/q/cot/repo/
go  node_global  uv          # 原本的 cargo/ 目录不见了
$ find / -name rustc -o -name cargo 2>/dev/null | grep -v /proc/
(空)
$ cargo --version
zsh:1: command not found: cargo
```

已构建的 `target/release/qjs`（15:58，即版本号改成 0.11.0 之后那次构建）还能跑，但**任何新
代码都无法编译**。

对一个 66 处访问点、漏一处就静默答错的重写来说，"写完不能编译"不是可接受的中间状态——那正是
§2 两次失败的形式（`unsafe` 块类型检查通过，错的是不变量）。而这次连类型检查都没有。

所以这一轮停在第 1 步之前，把设计、规模、纪律（§25.2–§25.4）写下来，等工具链回来再按那三步
走。**本轮没有改动 `interp.rs` 一个字节。**

#### 25.6 工具链恢复后的第一条命令

```sh
cargo build --release -p quickjs-cli --bin qjs   # 先确认能编
BENCH_SCALE=1 BENCH_REPEAT=3 ./scripts/bench.sh call:recursion   # 先记下基线
```

第二步那个数字（`call:recursion` 0.09–0.10，每次调用 1852 条指令）就是第 1 步要打败的东西。

## 26. 操作数栈免检的评估：不值得（2026-11-30，macOS/M1 Max）

§24 把 `interp.rs` 写进白名单、§25 把它解释成"这是要用的"，理由是帧的重写需要它。帧的重写
那条（§25.3）已经做完并只留下 1%（`docs/m12-plan.md` 第九步）。这一节回答最后那个悬着的问题：
**操作数栈免检到底值多少。**

做法：`push`/`pop` 换成裸指针写入，`push_frame` 里 `stack.reserve(stack_depth)` 立住"容量恒够"
的不变量，`debug_assert` 守住。对 HEAD 交错测量（两个二进制轮流跑）：

| 用例 | HEAD | 免检栈 | 差 |
|---|---|---|---|
| `call:recursion` | 114–115 | 114–116 | **0** |
| `dispatch:empty-loop` | 345–367 | 346–359 | 0 |
| `dispatch:arith` | 556–561 | 542–549 | −2% |
| `property:polymorphic` | 604–607 | 598–599 | −1% |

**`call:recursion` 是唯一失败的用例，而它是 0。** 算一下就知道为什么：它每次调用约 573 个周期
（114 ms ÷ 635621 次 ÷ 3.2 GHz），参考 70；`fib` 每次调用约 8 次栈操作，4 周期一个 = 32 周期，
占差距的 6%，其中一半还是 `frames.last()` 而不是 `Vec` 的检查。`Vec::push` 的容量比较被分支
预测吃掉了。

自耗采样给出周期的真实落点（2729 个样本，采的是本节免检探针那个构建）：`execute`（分派）39.5%、`push_frame` 12.2%、`pop_frame` 11.9%、
`take_values` 3.6%、`numeric_pair` 3.2%、`dec_strong`+`malloc`/`free` 7.9%。**没有一项是免检能碰的。**

**所以 NFR-6 回到"留着不用"。** 2026-12-02 那条"从留口子变成要用"的措辞在需求文档里被保留，
但依据已经没了：`interp.rs` 至今零个 `unsafe` 块，而两次认真的尝试（§25 的帧重写、本节的
操作数栈）分别拿到 1% 和 0%。`scripts/check-unsafe.sh` 的断言里"pre-authorised, currently
zero"这句话现在是**结论**而不是**待办**。

**一个测量上的教训**（写在这里因为它差点变成错误结论）：第一次测免检栈时拿的是旧二进制当
基准——那时 `read_loc` 和 `Call` 臂都还没进——于是"`dispatch:empty-loop` −7.2%"看着很像真的。
从 HEAD 重新构建基准后归零。**A/B 的 B 端只要比 A 端多任何一个已提交的改进，测出来的就不只是
这一个改动的价值。**

---

## 27. §24/§26 的一个前提要重算：`execute` 的 39.5% 里有多少是分派（2026-12-16，macOS arm64）

§26 的结论（操作数栈免检不值得）**没变**，但它的依据里有一句话是错的读法：把
「`execute` 的自耗 **39.5%**」记成「`match` 分派本身」。`execute` 这个符号里含**内联进去的
全部臂体**，不是一个裸的 `match`。

两个 spike（[`docs/spikes/`](spikes/README.md)）把「一条记录的分派」单独拿模型隔离了出来。
模型按 `run_fast` 的形状照抄（4 条融合记录一条循环），同一条循环四个 runner：

| runner | ns/记录 |
|---|---|
| `engine`（两级 match + `width()` 的 match + `insns.get` + 每次 `frames.last()`） | **1.94** |
| 单一密集 op 空间（融合形式并进同一张表） | 3.90 |
| 免检取指 + 帧指针 hoist 进寄存器 | 3.84 |
| 上一条 + `width` 存进记录（不走 match） | **3.00** |

| 假设 | 结果 |
|---|---|
| 单一密集 op 空间更快 | **错**：慢 2 倍 |
| 免检取指 + 帧 hoist 能省 | **错**：3.90 → 3.84，噪声内 |
| 大 match 会溢出变慢（1 → 17 → 49 → 97 条臂） | **错**：1.00–1.01× |
| `width()` 的 match 值不值 0.8 ns/记录 | **对**：唯一确认的、便宜的收益 |

**这对 §26 意味着什么**：操作数栈免检是 0，这一点照旧；而且现在有了更好的理由——**不是
「碰不到分派」（它可能就在分派里，只是分派不是杠杆），而是免检取指在模型里本身也是零**。
所以 §26 的「不值得」成立，`check-unsafe.sh` 的 "pre-authorised, currently zero" 仍是结论。

**那 39.5% 去哪了**：同一条 `dispatch:empty-loop` 循环，**真引擎 4.54 ns/记录**（363 ms ÷
20e6 次 ÷ 4 条记录），模型 `engine` **1.94**，参考实现 **1.56**。模型里没有任何一条取指/分派
改动能补上这 **2.3×**——所以它要么在**臂体**（内联进 `execute` 的逐记录工作：`read_loc` 过
`Gc` 的 `Deref`、`Value::clone` 的引用计数、`numeric_pair()` 的预读、逐指令的检查），要么在
**模型没建模的那部分逐记录工作**里（这两者还没分开）。这改了下一刀的方向：不是重排分派，
而是**每条臂的工作量**，或者**减少记录的条数**（融合）。

下一步（Linux/指纹 D）：`perf stat -e instructions,cycles` 对真引擎与
`docs/spikes/b-dispatch-cost.rs` 的同一条循环，指令数差 = 「做的事多」、IPC 差 = 「做得慢」。
见 `docs/m12-plan.md` 指纹 D 续 4。**这一条已经做完了：§28**（2.1× 指令 × 1.33× IPC；修掉三处
出圈调用后是 1.34× 指令 × IPC 0.97）。

## 28. Linux（指纹 D）上的 `perf stat`：2.3× 是 **2.1× 指令 × 1.33× IPC**，修掉三处出圈调用后是 1.34× × IPC 0.97（2026-12-16）

§27 留的那一步做完了。同一条 `dispatch:empty-loop` 循环（`docs/spikes/empty-loop.js`，
`n = 20000000`，每迭代 4 条融合记录 = **8000 万条记录**），三个 runner 各 3 次取中位数，
再减掉启动（`qjs -e '1+1'` 10.5M 指令 / 8.4M 周期，参考 5.3M / 5.1M，模型 `0` 次迭代 3.0M / 3.6M）：

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎 v0.25.0** | **81.15** | **22.15** | **3.65** | **5.94** |
| 模型 `engine` | 42.36 | 8.68 | 4.86 | 2.32 |
| 参考实现 | 38.86 | 7.96 | 4.85 | 2.14 |

**2.3× 是两半的乘积**：指令数是参考的 **2.09 倍**，IPC 只有它的 **0.75 倍**（2.09 / 0.75 = 2.78，
与墙钟 2.77 对得上）。§27 说「不在分派形状上、要么在臂体要么在没建模的部分」——现在看是
**臂体**，而且它同时贡献了「做事多」和「做得慢」两半。改前的 `perf report` 自耗：

| 符号 | cycles | instructions |
|---|---|---|
| `<Interp>::execute` | 55.0% | 55.4% |
| `put_loc` | 20.3% | 26.4% |
| `read_loc` | 10.9% | 1.9% |
| `read_arg` | 4.4% | 16.1% |
| `to_number` | 8.9% | 0.18% |

`read_loc` 与 `to_number` **19.8% 的周期、2.0% 的指令**：这两个函数不是「做事多」，是每迭代
两次**出圈调用**（每迭代付一次 `Value::clone` + drop、两次 `ToNumber` 调用）的代价落在分支/
取指上——`read_loc` 每条指令的周期成本是 `execute` 的 5.9 倍，`to_number` 是 **50 倍**。
`put_loc` 是另一半——26.4% 的指令，`get_loc` + `put_loc` 两次借用、两次 `loc_cell` 查表、
一次克隆，而且它自己也是一次出圈调用。

### 改法：三个融合臂按引用读、就地写、自己比

只动三个臂体（`crates/quickjs-pure/src/interp.rs`），**分派形状一条没改**（§27 的四条假设已经
说明换分派不是杠杆）：

1. `Frame::loc_ref`/`arg_ref`：`LtLocArgJump` 与 `LtLocImmJump` **只比较**，未捕获的槽位按引用
   读（一次数组读、零引用计数），捕获变量仍走克隆读。
2. `AddImmLoc` 就地读改写（`*target = …`），与 `PostIncLoc` 同形，不再 `get_loc`+`put_loc`。
3. `Frame::numbers_lt` 直接比四种数字组合（Int/Int、Int/Float、Float/Int、Float/Float），
   不再调两次 `to_number()`；`i32 → f64` 无损所以等价，`NaN` 仍让 `<` 为假（`if_false` 不是 `>=`）。

第 3 条是量的结果：**混合组合才是常态**（上界来自 `scriptArgs` / `JSON.parse` / 除法是 `Float`，
计数器是 `Int`）。只做前两条时独立脚本 4.08G 指令、bench `dispatch:empty-loop` 287 ms；加上第 3
条独立脚本 4.18G、bench 253 ms。

### 改后

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎（本轮）** | **52.11** | **11.03** | **4.69** | **2.96** |
| 模型 `engine` | 42.37 | 8.68 | 4.86 | 2.33 |
| 参考实现 | 38.85 | 7.95 | 4.86 | 2.15 |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.25.0 | 2.09× | 0.75× | 2.78× | 2.77× |
| **本轮之后** | **1.34×** | **0.97×** | **1.39×** | **1.38×** |

绝对值 `6.502G / 1.780G / 0.4755 s` → **`4.180G / 0.891G / 0.2367 s`**（指令 −36%、周期 −50%），
`perf report` 99.8% 落在一个符号 `<Interp>::execute` 里（三个出圈调用没有了）。
`bench.sh --assert`：`dispatch:empty-loop` **0.37 → 0.68×**（249 ms 对参考 171 ms），记录值 0.38 → 0.68。

**对 §27 的答案**：那 2.3× **不在「模型没建模的部分」**，就在臂体里；而且**IPC 那一半已经补平了**
（4.69 对 4.86）。剩下的是纯指令数：每 4 条记录 208 条对参考 155 条。下一步要么数那 53 条多出来
的指令（`frames.last()` 两次、`loc_cell.get` 边界检查、`Value` 16 字节装载——**还没数**），要么
走 §27 之前就有的那块：**平帧**（`call:recursion` 0.10–0.12× → 0.17–0.22×，见
[`docs/spikes/`](spikes/README.md) Spike A）。

数字、量法、布局不确定性都在 `docs/m12-plan.md` 指纹 D 续 4/续 5。

## 29. 208 条指令按桶数清了：捕获表那三项是编译期的答案，搬到融合里之后 41.61 条/记录（2026-12-16）

§28 最后留了两条路：「数清那 53 条」或者「平帧」。这一轮把第一条做完了——因为**数了才知道
它是一整块**，而不是一堆零碎。

### 数法：静态 trace，不用样本质量

`perf annotate` 的**样本**有 skid，所以它不能回答「一条指令跑了几次」：`0x314896 jne` 拿到
3.31% 的样本，而按回路它每迭代只该走一次（1/208 ≈ 0.5%）——分支指令的样本被抬高是这套
计数器固有的。能用的只有**指令数**：带 `-C debuginfo=1` 的 release 构建采
`cpu_core/instructions/`，`perf annotate --stdio -l` 给出 `execute` 里循环内每条指令的行，
再按 `docs/spikes/empty-loop.js` 的回路静态走一遍（`LtLocArgJump` 不跳、`AddImmLoc`/
`PostIncLoc` 顺序、`Goto` 走 `je` 进**已检查入口**所以没有循环尾），每条记一次。

结果 **208 条/迭代 = 52.0 条/记录**，对 `perf stat` 的 52.11（差 0.2% 是循环外的固定成本）。
分桶（改前）：

| 桶 | 指令/迭代 | 哪几件事 |
|---|---|---|
| 取指 + 主 `match` + 二级 group 分派 | 58 (27.9%) | jump table 装载、间接跳转、group 的二级分派（每迭代 1 次） |
| 循环界检查 + pc 推进 | 12 | |
| 帧解析 | 33 (15.9%) | `frames.last()`（`len` + 空检查 + 指针）、`imul $0xe0`、`frame.code` 有效性 |
| **槽位解析与边界检查** | **47 (22.6%)** | **捕获表查表**（每个被碰槽位 5 条）+ `locals`/`args` 边界 + 地址算术 |
| 值 tag 解码 / 立即数 | 8 / 2 | 16 字节 `Value` 的 enum |
| 真正的工作 | 48 (23.1%) | 计数器 +1、一次比较、一次跳转 |

### 那一块是「编译期就知道的答案，每迭代再问三遍」

`loc_cell`/`arg_cell` 是 `CompiledCode` 上的两张表：表项 `-1` 表示这个槽位的值就在
`locals`/`args` 里，否则在 `RefCell` 里。**对一条给定的函数，这个答案永远不变**——可改前它
是在**运行期**问的：`loc_cell.get(slot)` 一次边界检查、一次装载、一次 `-1` 比较，每个被碰
到的槽位 5 条指令，`dispatch:empty-loop` 每迭代碰三个槽位。

而融合记录（`LtLocArgJump`/`AddImmLoc`/`PostIncLoc`/…）的语义本来就假设「按引用读写槽位、
零引用计数」——只在**未捕获**槽位上才成立。所以把答案搬到**预解码**里：

1. `predecode_with_capture(code, loc_cell, arg_cell)`：`fuse`/`fused_at` 的八个模式每个都要求
   **它碰到的每个槽位表项是 `-1`**（表里没有这一项也不算 plain，损坏的流于是不会被融合）。
2. 臂体里的 `Frame::loc_ref`/`arg_ref` 换成 `plain_loc`/`plain_loc_mut`/`plain_arg`：直接
   `locals.get(slot)`，没有捕获表装载、没有哨兵比较；「捕获槽位就回落 `read_loc`」的分支整个
   删掉——现在 `None` 只剩「越界（损坏的字节码）」，答案与改前那条回落路径一致（`undefined`）。
3. 契约由 `debug_assert!` 守：debug 构建里每次 `plain_*` 都重核表项是 `-1`（两个主套件与
   `cargo test` 都跑在这个断言下）。另有三条新测试：捕获的循环计数器**不**融合、同一个循环
   没有闭包时**三个都**融合、以及 `every_fused_record_names_only_plain_slots`（六种循环形状
   逐条断言每条融合记录的每个槽位都是 `-1`）。

**代价**：被闭包捕获的循环变量回到「一条记录一次分派」。它改前走的就是 `read_loc` 克隆读那
条慢路径（按引用读一个 `RefCell` 里的值**就是**一次克隆），所以不是回归；换来的是所有未捕获
槽位的融合记录不再问捕获表。

### 改后

| 桶 | 指令/迭代 | 指令/记录 | 占比 | 改前 |
|---|---|---|---|---|
| 取指 + 主分派 + 二级分派 | 50 | 12.5 | 30.1% | 58 |
| 循环尾（jump table 基址重装移进来） | 15 | 3.75 | 9.0% | 12 |
| 帧解析 | 23 | 5.75 | 13.9% | 33 |
| 槽位边界 + 地址算术 + 操作数解包 | 31 | 7.75 | 18.7% | 47 |
| tag 解码 | 12 | 3.0 | 7.2% | 8 |
| 真正的工作 | 35 | 8.75 | 21.1% | 48 |
| **合计** | **166** | **41.5** | | **208** |

（两次分桶的边界不完全一样——改后「循环尾」单独成桶、立即数折进相邻桶——所以结论看合计：
**−42 条/迭代 = −10.5 条/记录**。）

`perf stat` 同一条量法（`taskset -c 2`、3 次取中位数、减启动、8000 万条记录）：

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎 v0.27.0** | **41.61** | **8.68** | **4.80** | **2.29** |
| 模型 `engine` | 42.36 | 8.68 | 4.88 | 2.30 |
| 参考实现 | 38.86 | 7.97 | 4.88 | 2.11 |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.26.0 | 1.34× | 0.97× | 1.39× | 1.38× |
| **v0.27.0** | **1.07×** | **0.98×** | **1.09×** | **1.09×** |

`perf report`（`cpu_core/instructions/`）**99.87%** 落在一个符号 `<Interp>::execute` 里。
`bench.sh --assert`：`dispatch:empty-loop` **0.68 → 0.90×**（发布树 191 ms 对参考 170 ms，
四次 0.89 / 0.90 / 0.88 / 0.87），记录值 0.68 → **0.90**。**这一轮的收益全部是指令数**
（166 对参考 155 = 1.07×），周期与墙钟跟着同比例下来（1.39× → 1.09×），IPC 对参考 0.98×
（4.80 对 4.88）——已经不差。**注意版本号本身会改布局**：同一份源码把 `Cargo.toml` 的版本
从 0.26.0 改成 0.27.0，指令数一条不变而周期 −12%（crate 元数据哈希 → 符号哈希 → 链接布局
→ 热循环取指对齐），改版本号前那棵树上量到的是 5.35 IPC / 0.1641 s / `bench.sh` 1.01–1.04×，
**那是布局的运气，不能记进基线**（记了 `--assert` 就会在发布树上红）。

**下一刀仍是平帧**，理由在剩下的 166 条里：分派 + 循环尾 65 条（39%，§27 已证不是杠杆）、
**帧解析 23 条（13.9%）**「每臂一次 `frames.last()` + `imul $0xe0`」、槽位边界 31 条（18.7%，
要 `get_unchecked`，§26 量过依据不足、不开）、真正的工作 35 条（21.1%）。`call:recursion`
0.10–0.12× 还是 ① 唯一没过地板的用例，平帧是它唯一量过的候选。

数字、量法、布局不确定性都在 `docs/m12-plan.md` 指纹 D 续 6/续 7。
