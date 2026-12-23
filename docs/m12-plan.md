# M12 拆解：资源限制，以及性能为什么排在它后面

状态：**M12a（资源限制）已完成并随 v0.10.0 发布；M12b（性能）已做十三轮，v0.29.6 在 Linux
指纹 D 上实测 0.14×–0.92×（14 个用例）；① 的 0.10× 地板 14/14 达标，② 离散度已按
2026-12-21 的决定放弃；④ 的 0.15× 阶段已在 v0.29.18 的 P4 S1 完成（14/14，最慢 0.15×，
`global:write` 0.20×；0.25× 仍为 3/14，见 [`p4-plan.md`](p4-plan.md)）**。**基线已按换机重测**（指纹 D 续 9：Linux / Intel i7-13850HX），
旧机器的表留作历史。NFR-6 已决定不下调目标、
走 `unsafe` 路线（`interp.rs` 已 pre-authorise，至今零个 `unsafe` 块）。**"缩 `Frame`"这条路
已走完：约 1%，见第九步——尺寸只在"大"的方向上是杠杆。剩下两条都是大改：帧缓存，或操作数栈
免检。**
验收基准：参考实现 `oracle/quickjs-master/qjs`（`VERSION = 2026-06-04`）+ 整进程对拍。

---

## 0. 结论先说

M12 在需求文档里是一行：「性能优化（内联缓存、NaN boxing、rope、peephole）+ 资源限制
（`--memory-limit`/`--stack-size` 真正生效）」。这两半不该一起做，理由和 M10 里"AOT 顺延"是
同一条：**先有尺子，再谈快慢**。

| 半 | 内容 | 状态 |
|---|---|---|
| **M12a** | `--memory-limit` / `--stack-size` 真正生效；顺带修掉两个静默错误 | ✅ |
| M12b | microbench 套件 + 性能优化，验收 0.5× C 版 | 🟡 十三轮后 v0.29.6 Linux 指纹 D 实测 **0.14×–0.92×**（14 个用例）；① 的 0.10× 地板 14/14 达标；② 离散度已于 2026-12-21 放弃；0.5× 未达；缩帧已走完（见第九步） |

**M12a 先做的直接理由**：这两个选项从 M2 起就在 `--help` 里，解析、写进帮助、然后在执行前报
`not implemented yet`。那是当时诚实的做法（"接受即忽略"比这个更糟），但一个用户传
`--memory-limit 64M` 时相信的是"无界脚本会被停住" —— 而这个相信正是危险所在：CHANGELOG 里记着
一次跑飞的 test262 把整个会话拖垮。

---

## 1. `--stack-size`：两种模型，一个语义

参考的做法是**量 C 栈**：每次 JS 调用 `alloca` 出自己的槽位，`js_check_stack_overflow` 把栈指针
与 `rt->stack_limit = stack_top - stack_size` 相比。它的"帧成本"是
`sizeof(JSValue) * (arg_count + var_count + stack_size) + sizeof(JSVarRef*) * var_ref_count`
加上真实的 C 栈帧（几百字节）。

**我们不递归。** 一次 JS 调用推一个 `Frame` 到 `Interp::frames`，主循环继续（见
`interp.rs` 模块注释）。所以没有 C 栈可耗尽，量 C 栈这件事在这里没有对象。深递归真正吃的是
**帧状态**，那就量帧状态：

```
frame_cost = size_of::<Frame>()
           + size_of::<Value>() * (args + vars + stack_size)
           + size_of::<usize>() * var_ref_count
```

前三项与参考的 `alloca_size` 同形，多出来的 `size_of::<Frame>()` 正是参考在 C 栈上付的那部分。
于是两者的帧成本落在同一个量级（我们 ~264 字节/帧，参考 ~528），实测深度也就可比而不是只成
比例：

| `--stack-size` | 参考深度 | 我们深度 |
|---|---|---|
| 100k | 193 | 386 |
| 1M（默认） | 1985 | 3970 |
| 4M | 7942 | 15886 |

约 2 倍。**没有去凑这个数字**：参考的一半成本是它的 C 栈帧，非递归实现在原理上不该付。要凑
只能乘一个凭空的系数，那会让"限制"变成"模仿"。方向的正确性是测试断言的东西
（`crates/quickjs-cli/tests/limits.rs` 的 `the_depth_follows_the_stack_size`），绝对深度不是。

**计数方式**：`Frame` 自带 `cost` 与 `stack_base`，总量 = 栈顶帧的 `stack_base + cost`。这样
**弹出不需要任何记账**——`pop`、`truncate`、异常展开三条路径都不会漏减。先前的写法是维护一个
累加字段，而 `interp.rs` 里有八处丢帧，漏一处就会让预算随程序运行一路缩小。

**错误形状**：`InternalError: stack overflow`，可 `catch`，未捕获则 stderr + 退出码 1。之前抛的
是 V8 的字符串 `"Maximum call stack size exceeded"` —— 一个**字符串**，所以
`catch (e) { e.name }` 得到 `undefined`，`e instanceof InternalError` 为假。那是 M12a 顺带修掉的
第一个静默错误。

---

## 2. `--memory-limit`：把"容器里的东西"也算进去

参考的实现是 `js_malloc` 在超过 `malloc_limit` 时返回 NULL（先触发一次 GC 再试），
`InternalError: out of memory` 因此是**可 catch** 的。

我们的堆早就有 `allocated` 计数，但它只数 **GcBox 本身**。一个
`var a = []; for (;;) a.push(1.5)` 只分配一个对象，然后几 GB 的元素槽——这个计数器一动不动，
限制等于不存在。所以真正的工作是**把容器载荷算进去**。

| 机制 | 覆盖什么 |
|---|---|
| `Trace::external_bytes()` | 一个值在**自己的 box 之外**占的字节：字符串的编码与 `u16` 缓存、数组元素、`Map`/`Set` 条目、`ArrayBuffer` 的字节 |
| 注册时加上、释放时减去 | box 出生就算、死亡就退（`Heap::release_payload` 在 `drop_fn` **之前**调用——值一没就量不出来了） |
| `Heap::adjust_payload(delta)` | 原地增长/收缩（`array_set`/`array_set_length`/`array_truncate`/`set_collection`…）按**容量**增量上报 |
| `Heap::fits(payload)` | 按请求大小预检（`new Array(n)`、`repeat(n)`）——一句话就要几 GB 的那类 |
| `Interp::check_memory()` | 每条指令一个检查点 |

载荷按容量（不是长度）上报，因为容量才是真正占着的；上报与减去必须是**同一个量**，否则释放时
会多减。

### 三个坑，每个都是"测试是绿的但功能不存在"

1. **`impl<T: Trace> Trace for &T` 会遮蔽真实现。** `payload_impl` 里写 `value.external_bytes()`
   时 `value: &T`，方法解析命中的是那个 blanket impl，返回默认的 0。2 MB 的字符串报 0 字节，
   限制形同虚设，而**没有任何断言会红**。修法：所有 blanket impl（`&T`/`Box<T>`/`Gc<T>`）都
   转发 `external_bytes`。
2. **`Option<&Option<T>>` 的 `.as_ref()` 绑到 `&Option<T>`。** 同一类错，更隐蔽：`Option<T>`
   也可 trace，于是又命中默认实现。修法是 `&*value.get()` 再 `Some(v)` 匹配。
3. **按指令检查会让 `catch` 自己也抛。** 处理块里 `print(e.message)` 要分配，堆仍在限额之上，
   于是下一条指令又抛——错误从脚本看**根本无法观察**，比没有限制更糟（它看起来在工作）。参考
   天然没有这个问题：它败在 `js_malloc` 里，而打印恰好不分配。修法：只在**堆又长高**时才再报
   （`oom_reported_at` + 64 KiB 迟滞），于是 `catch` 能跑，继续无界分配也仍会在 64 KiB 内被停住。

### 另一个方向的不一致：`props` 不计

属性表**不**报载荷。因为每个被 `external_bytes` 报出的字节都会在释放时被减掉，而属性表的增长
（`define_key` 等几十处）没有上报，减的时候就会把计数减成负数——这正是
`attempt to subtract with overflow` 在 **drop 过程中** abort 进程的原因。属性表的增长被"不同
键的个数"限住，而每个键至少是一个被计入的字符串 box，所以不计它只差一个常数因子。
`deregister` 同时改成 `saturating_sub`：这个位置的 panic 发生在释放其他 box 的时候，是最坏的
位置；`payload_accounting_returns_to_zero` 是守住漂移的那条不变量测试。

---

## 3. 顺带修掉的两个静默错误（都在内存这条路上）

| 症状 | 之前 | 现在 |
|---|---|---|
| `a[2**32 - 2] = 1` | `length` 停在 0，值消失了——**合法程序得到错的答案，不报错** | `length` 4294967295，与参考一致（超出稠密上限的索引作为普通属性存） |
| `for (;;) a.push(x)` 填满 64M 槽 | `TypeError: '67108864' is read-only` ——把**内存**问题说成**权限**问题 | 同上，落进属性表；稀疏语义正确 |

第二个尤其糟：它是在测试内存限制时撞上的，错误信息把排查方向指错了整条街。

修稀疏存储时又露出第三个：`x.length = 2` 会从 2 扫到 4294967295 去找"不可删除的元素"——
因为以前稀疏存储让 `length` 停在 0，这段区间一直是空的，扫描从来没跑过。现在只看真正可能不可
删除的两类（`Object.freeze` 过的对象、有描述符记录的索引），`S15.4.5.2_A3_T4` 从 hang 变回
pass。**一个静默的错答案被修好之后，它一直压住的性能炸弹就露出来了。**

---

## 4. M12b：尺子先立（已完成），三轮优化后仍差 4 倍

需求写的验收是 ≥ 0.5× C 版。在一句话能验证之前，它只是愿望。所以 M12b 的第一步不是优化，是
**尺子**：`scripts/bench/microbench.js`（12 个用例）+ `scripts/bench.sh`（跑两个引擎、出比值）。

**先验证再计时。** 每个用例打印一个 checksum，两个引擎必须一致；不一致就报 `MISMATCH` 并让整
次运行失败（退出码 3）。一个"因为算错了所以很快"或者"把活省掉了"的用例不许赢——这是基准套件最
常见的自欺，而它恰好会在优化期反复发生。

用例按**优化手段**分组，不是按"一个大循环"：

| 组 | 用例 | 它测什么 |
|---|---|---|
| 分派 | `dispatch:empty-loop`、`dispatch:arith` | 地板：纯字节码分派。内联缓存帮不上，它慢则上面全都慢 |
| 属性 | `property:monomorphic`、`:polymorphic`、`:method-call` | 内联缓存存在的理由；单态与多态的比值就是它的成绩单 |
| 数组 | `array:indexed`、`:push`、`:map` | 元素路径绕开属性表，有自己的成本 |
| 调用 | `call:recursion`（`fib`）、`call:loop` | 帧建立 |
| 字符串 | `string:concat` | rope 会在这里显形 |
| 对象 | `object:allocate` | 分配与字段初始化 |

### 基线（本机，`BENCH_SCALE=1 BENCH_REPEAT=2`）

| 用例 | 我们(ms) | 参考(ms) | 参考/我们 |
|---|---|---|---|
| dispatch:empty-loop | 3048 | 124 | **0.04** |
| dispatch:arith | 1918 | 178 | 0.09 |
| property:monomorphic | 1686 | 110 | 0.06 |
| property:polymorphic | 2264 | 149 | 0.06 |
| property:method-call | 1171 | 74 | 0.06 |
| array:indexed | 1639 | 69 | 0.04 |
| array:push | 363 | 25 | 0.06 |
| array:map | 561 | 106 | 0.18 |
| call:recursion（`fib(27)`） | 163 | 13 | 0.07 |
| call:loop | 646 | 50 | 0.07 |
| **string:concat** | **2236** | **9** | **0.004** |
| object:allocate | 793 | 106 | 0.13 |

**离 0.5× 差一个数量级，最差的一档差两个数量级。** 三个立刻看得见的线索：

1. **`string:concat` 0.004×（250 倍）**：`text += "abc"` 每次都复制整个字符串，200k 次就是
   平方级拷贝。参考有 rope（或等价的增量表示）。这是唯一"改数据结构"级别的差距。
2. **`dispatch:empty-loop` 0.04×**：20M 次迭代 3 秒 ≈ 150ns/迭代，而每次迭代只有几条指令。
   `step()` 里每指令 `self.frame().code.clone()`（一次 `Gc` 引用计数）加一次 decode，这一层
   的东西要在优化时先看。
3. **属性访问单态与多态几乎相同**（0.06 vs 0.06）：说明现在根本没有缓存，两者都是线性查表。

`check_memory` 的代价已经量过：有/无 `--memory-limit` 的 `fib(27)` 都是 0.23s（今天的尺子上是
163ms，同样无差异）。

### 优化过程：三轮，每轮都先量再说

第一轮（v0.10.0）是算法层面的：字符串 rope 把 `string:concat` 从 0.004× 拉到 0.05×，`Wtf8`
改引用计数、属性内联缓存把属性访问从 0.06× 拉到 0.08×。**但尺子的地板没动**：
`dispatch:empty-loop` 仍是 0.04×。那一轮结束时写在 CHANGELOG 里的话是："剩下的是每指令开销，
要重写执行内核。"

第二轮就是重写内核的前半。**先量，不猜**：

| 测量 | 结果 |
|---|---|
| 直线代码（无循环、无分支）的每指令成本 | **8.4 ns/指令**，参考 1.5 ns。所以"每指令 ~26 周期 vs 4.8" |
| `t = 1`（`push_1; put_loc`，能想到的最便宜的一对指令） | 仍要 **6.25 ns/指令** —— 说明 20 周期是**纯分派开销**，与具体 opcode 无关 |
| `sample` 采样 | `step` 是**独立的、没被内联的函数**，占 16.4% |
| 光秃秃的 `get_loc` 去掉 cell 映射（实验） | 8.44 → 8.44 ns。**槽位查找不是瓶颈** |
| `Value` 与参考的 `JSValue` | 都是 **16 字节** —— NaN boxing 在这个代码库里**不是**收益点 |

于是三处动刀，都是测量指出来的：

1. **预解码**（新模块 `insn.rs`）：字节码在编译时解成 16 字节定长记录（`op`、`a`、`b`、`offset`），
   `pc` 变成下标，跳转操作数在解码时就换成"第几条指令"。解码只做一次，之后每指令只剩一次
   `get` 和一次 `Copy`。**保留 `offset`** 是因为栈回溯与行号表按字节下标索引。
2. **`step` 内联进 `execute`**：它在采样里是独立函数、只占一个调用点，`#[inline(always)]` 后
   那 16.4% 的调用开销消失。
3. **热 opcode 的整数快路**：`binary_add` 先看两个 `Int`（`x += 1` 不再走 ToPrimitive / 字符串 /
   BigInt 三道检查）；`relational` 先看两个 `Int`；`arithmetic` 的位运算先看两个 `Int`（原来
   `to_number` 在 match **之前**，用不到的臂也要付）。

`dispatch:empty-loop` 2828 → 2150ms。有改善，但离 0.5× 还差 5 倍。**光降低"每指令成本"不够，
得降低"指令条数"。**

4. **超指令（fused instructions）**：在预解码时把热组合折成一条记录，执行一条就跳过其余——
   字节码一个字节没改（422 条反汇编对拍照旧），跳转目标也不动。四条规则：
   `x += k`（`get_loc; push; add; put_loc`）、`x++`（`get_loc; post_inc; put_loc; drop`）、
   `x = k`（`push; put_loc`）、循环头（`get_loc; get_arg; lt; if_false`）。一个计数循环从
   **13 次分派降到 4 次**。

`dispatch:empty-loop` 2150 → **1114ms**。

### 三轮后的账（`BENCH_SCALE=1`）

| 用例 | 基线 | v0.10.0 | 现在 | 现在/参考 |
|---|---|---|---|---|
| dispatch:empty-loop | 3048 | 2828 | **1114** | **0.12** |
| dispatch:arith | 1918 | 1805 | **1165** | **0.15** |
| property:monomorphic | 1686 | 1463 | **1011** | **0.11** |
| property:polymorphic | 2264 | 1984 | **1391** | **0.11** |
| property:method-call | 1171 | 1037 | **846** | **0.09** |
| array:indexed | 1639 | 1582 | **1069** | **0.06** |
| array:push | 363 | 406 | **325** | **0.08** |
| array:map | 561 | 607 | **576** | **0.21** |
| call:recursion | 163 | 157 | **153** | **0.09** |
| call:loop | 646 | 632 | **465** | **0.10** |
| string:concat | 2236 | 163 | **142** | **0.06** |
| object:allocate | 793 | 884 | **707** | **0.14** |

**总账：0.004×–0.18× → 0.06×–0.21×。`dispatch:empty-loop` 快 2.5 倍，`string:concat` 快 16 倍。
NFR-2 的 0.5× 仍未达标，还差 2.5–8 倍。**

### 为什么 0.5× 还没到，以及它需要什么

剩下的差距**不是某个算法错**，而是每一类的固定开销：

| 用例 | 它现在的时间花在哪 |
|---|---|
| `dispatch:*` | 每次分派仍要：取记录 → 两次 `frames.last()`（各带一个 panic 分支）→ 写 `at`/`pc` → `check_memory` → 间接跳转 → opcode 臂里的 `frame_mut()` + `Vec::push` 容量检查。参考的对应 opcode 是 `*++sp = fp[idx]` 加一次 `goto *dispatch[*pc++]` |
| `array:indexed` 0.06（**已解决，见下**） | 原以为卡在 `RefCell` 借用。实测是整数下标被 `propkey` 转成字符串（`number_to_string` 分配 `Wtf8`），再由 `read_field_key` 的 `array_index` 解析回整数；`run_fast` 里根本没有 `GetArrayEl` 快路，每次元素读取都要 `stop(pc)` 回慢路。第六步补上快路后 1013 → 478 ms |
| `call:recursion` 0.09 | 每次调用 **4 次堆分配**（`args`、`passed`、`locals`、`cells`）+ 一次 `Frame` 拷贝 |
| `string:concat` 0.06 | 每次 `+=` **3 次 GC 分配**（合并右子、新 rope 节点、外层 `Gc::new`），参考是 1 次 |

要把这些补上，需要的是**结构改变**，四件事按收益排序：

1. **操作数栈与 locals 挪到 `Interp` 上（帧缓存）**：现在每条指令要 `frames.last()` 五次左右，
   而且每次都带一条 panic 分支。改成"当前帧的 stack/locals 是 `Interp` 的字段、调用时把旧帧
   换进 `Vec`"，这些全部变成一次指针+长度加载。**这是最大的一笔，也是剩下最值得做的。**
2. **帧分配进 arena**：一次调用一次分配，而不是四次。
3. **元素路径去借用**：**已证明不是 `RefCell`**——见第六步。真正的开销是整数下标的
   字符串往返，已经用 `GetArrayEl` 快路绕开。
4. **更多超指令**：`a[i] += 1`、`x -= k`、`get_loc; get_field`（带内联缓存的那一对）。

**还有一件必须说清楚的事**：参考的 1.5 ns/指令里没有边界检查，而 NFR-6 规定 `unsafe` 只能出现在
五个引擎模块（`gc`/`atomics`/`typed_array`/`c-api`/`value`）——`interp.rs` 不在其中。所以
"栈改成裸 `sp`"这件事在这条约束下**做不到不带检查**。要么把操作数栈的访问搬进白名单模块（例如
`value.rs` 里一个 `OperandStack`，自带 `// SAFETY:` 说明），要么接受"每指令一次边界检查"并把
0.5× 的目标下调。这是一个需要**明确决定**的事，不该在优化里偷偷绕过——所以这一轮没有绕。

**结论（第三步结束时）：M12b 的 0.5× 目标在这一轮的架构下不可达，差距从 10–25 倍缩到
2.5–8 倍。** 下一步（帧缓存 + 帧 arena）预计还能拿到 1.5–2 倍；`0.5×` 本身需要在 NFR-6 上做
那个决定。

### 第四步：寄存器化的 `pc`、帧缓存、全局缓存

第三步结束时 `dispatch:empty-loop` 是 1114ms、参考 133ms。这一轮先做两个测量，都指向同一件
事：**每指令的固定开销在 `pc` 的存取和帧的三次借用上**。

| 测量 | 结果 | 结论 |
|---|---|---|
| 把 `check_memory` 改成直接 `return Ok(())` | 1043 → **1022ms**（−2%） | 内存检查**不是**瓶颈，不用动它 |
| 按 opcode 计数（13 个用例、每用例 300 次） | `GetArg0` 20%、`Push2` 11.5%、`Return` 8.6%、`IfFalse8` 7.7%、`Lt` 7.6% | 快路该覆盖的是**取值/跳转/算术**，不是冷门 opcode |
| `call:recursion` 采样 | `get_global` 20%，其下 `lookup_key` 19% | `fib` 的递归调用是 `get_var fib`：**一次全局读取一次原型链遍历** |

于是四件事：

1. **`run_fast`：把 `pc` 提到寄存器里。** `step` 的 `pc` 活在帧里，所以每条指令都要写回、
   再读出来，加两次边界检查——而循环体内部什么都不可能发生。快路把 `pc` 放在局部变量里推进，
   只有"要进慢路"时才写回。同时把帧的**三次借用**（`last` 读、`last_mut` 写、臂里再一次）
   合成一次。

   **不变式**是快路的全部正确性：每个臂只做"不会跑脚本、不会抛、不会换帧"的工作——不碰属性、
   不碰 `ToPrimitive`/`ToString`、不调用、不分配。任何一条操作数不符合就**停下**（`break`），
   让慢路拿到**原封不动的指令和操作数栈**。所以快路不是"第二份实现"，而是同一批辅助函数
   （`get_loc`、`put_loc`、`binary_add`）外面只换了分派记账。

2. **数字快路不再要求两个都是 `Int`。** 这一条是量出来的：`scriptArgs` 来的迭代数永远是
   `Float`（`+scriptArgs[2]`），所以"两边都是 `Int`"的快路在被基准套件自己调用的循环里**一次
   都没命中**——`dispatch:empty-loop` 的每一轮都在 `IfFalse8` 上掉回慢路。改成 `is_number`
   （`Int` 或 `Float`）后命中率才上来。

3. **帧缓冲回收。** 一次调用原本分配 4 个 `Vec`（参数槽、`arguments` 副本、locals、操作数栈），
   返回时全释放。`call:recursion` 是 40 万次调用来维持 27 层帧——工作量与**深度**无关，与
   **调用次数**成正比。改成从池里取、还回去，于是与深度成正比。

4. **全局读缓存。** 每个绑定槽一条，记住"值是全局对象属性表的第几项"，每次用**名字 + 槽位 +
   对象弱引用**重新校验。`var` 全局是不可变绑定，属性位置只在全局对象被改时才动，校验能抓住。

`dispatch:empty-loop` 1114 → **629ms**，`dispatch:arith` 1165 → **667ms**，
`call:loop` 465 → **330ms**。新增用例 `global:read` 记这条路径的成绩：**742ms，参考 94ms**。

### 这一轮自己引入的两个错

**第一个：复用缓冲忘了 `clear`，于是池成了 GC 根。**

`pop_frame` 收走 `locals`/`passed`/`stack` 就放进池里，值还留着。一个装满值的缓冲就是一个
可达根：IIFE 里那个 `{}` 明明已经没人引用，却因为躺在池里的操作数栈上而**永不回收**，于是
`FinalizationRegistry` 的回调永远不触发。`finalization_registry_runs_its_callback_at_a_safe_point`
一次就抓住（`seen.length` 停在 0）。修法是在**还回去的时候** `clear`，不是在再用的时候——
晚一步就已经错了。

**第二个：全局缓存的"没有 eval"判断问错了对象。**

快路的短路条件是 `frame().local_vars.is_none()`，但一个在跑过 `eval("var z = 1")` 的帧里创建
的闭包，是通过 **`ClosureEnv`** 继承那些变量的。于是闭包走了全局路径，`z` 读不到，
`ReferenceError: 'z' is not defined`。上游 `test_closure.js` 的 `test_with` 抓住，`lang-diff`
从 80/85 掉到 79/85。修法是问 `visible_local_vars()`——**和通用路径问同一个问题**。

### 第四步后的账

#### 指纹 A：旧机器（Linux / Intel）—— 历史，不再作为闸门

这组数字是 2026-12 在下面这台机器上测的，`main` 上第九~十一轮的改动都由它引导。**换机器之后
`--assert` 不能再拿它当基准**（本机整体更快，闸门会永远通过，等于没有闸门），所以留作历史，
现行基准见下面的"指纹 B"。

| | |
|---|---|
| CPU | 13th Gen Intel(R) Core(TM) i7-13850HX（28 线程） |

| | |
|---|---|
| CPU | 13th Gen Intel(R) Core(TM) i7-13850HX（28 线程） |
| governor | `powersave`（观测到 800 MHz–4.5 GHz 之间浮动） |
| 系统 | Linux 7.0.0-44-generic / Ubuntu 24.04 |
| rustc | 1.100.0 (0ef1bc386 2026-11-09) |
| gcc（参考实现） | 13.3.0，参考用上游 Makefile 的 `-O2`，无 LTO |
| 测量参数 | `BENCH_SCALE=1 BENCH_REPEAT=3`（每引擎取三次中最快） |

| 用例 | v0.10.0 | 第三步 | 第八步 | 现在 | 现在/参考 |
|---|---|---|---|---|---|
| dispatch:empty-loop | 2828 | 1114 | 546 | **425** | 0.04 → **0.38** |
| dispatch:arith | 1805 | 1165 | 806 | **778** | 0.10 → **0.16** |
| property:monomorphic | 1463 | 1011 | 790 | **508** | 0.08 → **0.15** |
| property:polymorphic | 1984 | 1391 | 1071 | **771** | 0.07 → **0.14** |
| property:method-call | 1037 | 846 | 797 | **503** | 0.08 → **0.14** |
| global:read | — | — | 623 | **347** | 0.10 → **0.18** |
| array:indexed | 1582 | 1069 | 480 | **437** | 0.04 → **0.15** |
| array:push | 406 | 325 | 261 | **155** | 0.06 → **0.20** |
| array:map | 607 | 576 | 656 | **624** | 0.18 → **0.18** |
| call:recursion | 157 | 153 | 171 | **128** | 0.07 → **0.09** |
| call:loop | 632 | 465 | 382 | **306** | 0.08 → **0.13** |
| string:concat | 163 | 142 | 22 | **19** | 0.05 → **0.40** |
| object:allocate | 884 | 707 | 666 | **649** | 0.12 → **0.15** |

<!-- nfr2-baseline -->
<!-- 下面这张表是 NFR-2 ③ 的唯一来源：`scripts/bench.sh --assert` 从它读每个用例的"记录值"，
     `scripts/verify-claims.py` 从它读 README 公布的最慢/最快比值。两处都靠这个标记定位，
     所以改表不用改脚本，但**改表要用名字里带冒号的那一列**，且必须是最新的账。 -->

#### 指纹 B：本机（macOS / Apple M1 Max）—— **现行基准**

2026-11-30 换到这台机器时重测。旧机器的记录值不能沿用：同一份代码在本机快 10–25%，沿用会让
`--assert` 永远通过。**这张表在文件里排在最后，`bench.sh --assert` 与 `verify-claims.py` 都
取"最后一个匹配行"，所以它自动生效。**

| | |
|---|---|
| CPU | Apple M1 Max（arm64，10 核） |
| 系统 | macOS 27.2.1 / Darwin 27.2.0 |
| rustc | 1.100.1 (20ddd0171 2026-11-25) |
| gcc（参考实现） | Apple clang，参考用上游 Makefile 的 `-O2`，无 LTO |
| 测量参数 | `BENCH_SCALE=1 BENCH_REPEAT=3`（每引擎取三次中最快） |

| 用例 | 旧机器（指纹 A） | 现在 | 现在/参考 |
|---|---|---|---|
| dispatch:empty-loop | 425 | **342** | 0.04 → **0.37** |
| dispatch:arith | 778 | **547** | 0.10 → **0.34** |
| property:monomorphic | 508 | **400** | 0.08 → **0.28** |
| property:polymorphic | 771 | **589** | 0.07 → **0.26** |
| property:method-call | 503 | **509** | 0.08 → **0.15** |
| global:read | 347 | **261** | 0.10 → **0.33** |
| array:indexed | 437 | **275** | 0.04 → **0.26** |
| array:push | 155 | **136** | 0.06 → **0.19** |
| array:map | 624 | **447** | 0.18 → **0.25** |
| call:recursion | 128 | **110** | 0.07 → **0.12** |
| call:loop | 306 | **246** | 0.08 → **0.20** |
| string:concat | 19 | **19** | 0.05 → **0.47** |
| object:allocate | 649 | **653** | 0.12 → **0.16** |

三个噪声大的用例（`string:concat`、`call:recursion`、`call:loop`）按实测**下限**记（0.47 /
0.11 / 0.17），其余记实测值：参考侧绝对值太小时比值噪声比 15% 容差还大，记中位数会让闸门每隔
几次飘一次红。中位数水平见上一节旧表末尾的说明，结论不变——**闸门宁可松一格，也不能因为噪声
红而被人关掉**。

<!-- 指纹 C：`bench.sh --assert` 与 `verify-claims.py` 都取最后一个匹配行，所以这段自动生效。 -->

#### 指纹 C：Linux / AMD EPYC（x86_64，28 核）—— **现行基准**

2026-12-02 换到这台机器（v0.13.0 发布前）。工具链与指纹 B 相同（rustc 1.100.1、上游 Makefile 的
`-O2` 无 LTO），`BENCH_SCALE=1 BENCH_REPEAT=3`，每引擎取三次中最快。

**换机器必须重测，理由与上一节相同**：这张表上的参考侧绝对值比指纹 B 低 25–35%（`call:loop`
45ms vs 246ms、`dispatch:arith` 132ms vs 547ms），我方绝对值也普遍更低，比值整体下移
0.02–0.05。沿用指纹 B 的记录值，`--assert` 会把 7 个用例报成回归，而代码一行没动。

| 用例 | 指纹 B 记录 | 现在 | 现在/参考 |
|---|---|---|---|
| dispatch:empty-loop | 342 | **440** | 0.37 → **0.38** |
| dispatch:arith | 547 | **784** | 0.34 → **0.16** |
| property:monomorphic | 400 | **506** | 0.28 → **0.15** |
| property:polymorphic | 589 | **775** | 0.26 → **0.14** |
| property:method-call | 509 | **515** | 0.15 → **0.13** |
| global:read | 261 | **348** | 0.33 → **0.18** |
| array:indexed | 275 | **439** | 0.26 → **0.15** |
| array:push | 136 | **164** | 0.19 → **0.19** |
| array:map | 447 | **667** | 0.25 → **0.17** |
| call:recursion | 110 | **124** | 0.12 → **0.10** |
| call:loop | 246 | **296** | 0.20 → **0.15** |
| string:concat | 19 | **17** | 0.47 → **0.58** |
| object:allocate | 653 | **534** | 0.16 → **0.19** |

`array:push` 是这一轮唯一自找的坑：把它改成按规范写接收者之后，每个元素既走通用 `[[Set]]`
又单独设一次 `length`，比值从 0.19 掉到 **0.07**（`m15-capi --embed` 的 120 秒上限因此超时）。
补了元素向量快路径（前提：普通数组、可扩展、元素可写、没记录过元素描述符）后回到 0.19。

NFR-2 ①（每用例 ≥ 0.15×）在这台机器上剩三个：`property:polymorphic` 0.14、
`property:method-call` 0.13、`call:recursion` 0.10。判据不下调的结论见
`docs/requirements.md` §4，与指纹 B 时期一致——这不是"这一轮退步了"，是同一份代码在不同
硬件上的比值不同。

<!-- 指纹 C 的表结束：下面回到 A 的历史说明 -->

---

（指纹 A 的说明：第九至第十一轮，见 `nfr-6-discussion.md` §20–§23。`现在` 列是五轮
`BENCH_SCALE=1 BENCH_REPEAT=3` 的中位数；**记录值取能让 `--assert` 稳定的下限，不是中位数**
——`--assert` 的 15% 容差是给"同一份代码在共享机器上飘 10% 左右"留的，但
`string:concat`（18–22 ms 对 10–15 ms）、`call:recursion`（27 次迭代、参考侧 12–15 ms）、
`call:loop` 这三个用例的**参考侧绝对值太小**，比值噪声比 15% 大得多：实跑里
`string:concat` 见过 0.41、`call:recursion` 见过 0.09，都低于中位数一档。记中位数会让
闸门每隔几次就飘一次红，比没有闸门更糟，所以这三行按实测下限记（0.40 / 0.09 / 0.13）。
它们的真实水平见上面那句"比值"列的中位数。）

这一批的量全部由**边际指令数**引导：`global:read` 每次 `get_var` 都在分配一个 `String`
（0.10 → 0.18），`array:indexed` 的 `fast_array_get` 每次算了两次（0.14 → 0.15），
`property:method-call` 的写路径走完整 `[[Set]]`（0.09 → 0.14）。明细与调过的死胡同见
`nfr-6-discussion.md` §19–§23。

**NFR-2 ①（每用例 ≥ 0.15×）现在剩三个没到：`property:polymorphic` 0.14、
`property:method-call` 0.14、`call:recursion` 0.10。** 前两个已在门槛线上（0.14 对 0.15 是
逐采样点的噪声带），`call:recursion` 是真正的结构差距——一次函数调用 1852 条指令对参考的
138 条（13.4×），因为 `Frame` 是 240 字节、每次调用要把它移进 `Vec<Frame>`，而参考的
`JSStackFrame` 压在 push-down 栈上、`sp` 指针推进。

### 基线为什么分手记

这张表换过机器。原先的"现在"列（446/588/780/…，0.08×–0.52×）是在另一台机器上测的，
搬到本机后**同一份代码、零改动**却报 6 个用例"低于记录值"，而且连跑三次回归集合各不相同
（`method-call`/`recursion`/`concat` 时有时无）。不是回归，是基线不可跨机器比较：

| | 原机器记录 | 本机实测 | 倍数 |
|---|---|---|---|
| `dispatch:empty-loop` 我方 | 446 | 553 | ×1.24 |
| `dispatch:empty-loop` 参考 | ~129 | 171 | ×1.33 |
| `dispatch:arith` 我方 | 588 | 807 | ×1.37 |
| `dispatch:arith` **参考** | ~182 | 130 | **×0.71** |
| `property:monomorphic` **参考** | ~109 | 78 | **×0.72** |

**两个被测对象朝相反方向漂移**——参考引擎在这台机器上快了 30%，我们慢了 25–37%。
`NFR-2 ③` 比的是同一台机器上两个引擎的比值，所以它有意义；但它记录的绝对值只对
产生它的那台机器成立。上表是本机的账，换机器请重跑
`BENCH_REPEAT=3 ./scripts/bench.sh` 并替换整张表（含指纹），否则 `--assert` 会给出
每次都不一样的红——那正是比没有检查更糟的情况。

注：`v0.10.0` 与`第三步`两列是历史账，保留原样，没有迁移到本机重量（它们只用来展示
优化幅度，不参与任何判定）。

**这张表是 NFR-2 ③ 的唯一来源：`scripts/bench.sh --assert` 从这里读每个用例的"记录值"，
任何用例掉到自己那一行以下（超出 15% 的运行噪声）就报 REGRESSED 并以非零码退出。所以改了
实现就要改这张表，表格写不动就等于没有基线。**

> **2026-12-23 决定**：NFR-2 ③ 正式豁免为 1.0 门禁，仅作诊断；本表仍作为回归测量的基线来源，
> `bench.sh --assert` 仍会因 ③ 退出 4，失败记录不删。豁免不等于通过。

**总账：0.004×–0.18× → 0.11×–0.47×（旧机器口径 0.08×–0.52×）。`dispatch:empty-loop` 相对最初基线快 6.4 倍，
`string:concat` 快 8.6 倍（142 → 19 ms，相对参考 0.05 → 0.52）。**

**`string:concat` 是第一个越过 0.5× 的用例。**做法见下一节：它从来不是"绳子造得不好"，而是
每次 `+=` 都在复制整条字符串——参考实现的 `JS_ConcatStringInPlace` 则在一块 ref_count 为 1
的缓冲区上就地追加。

NFR-2 的 0.5× 整体仍未达标，剩下六个用例卡在属性表线性扫描和每元素借用上。

### 还差什么（按收益排序，都已量过）

| 差距 | 证据 |
|---|---|
| `call:recursion` 0.09 卡在属性查表 | 采样：`get_global` → `lookup_key` 19%。全局缓存已经在，但 `fib` 的 `fib` 名字每次仍要 `PropertyKey` 比较；剩下的是 `own_property_including_array` 的线性扫描，要**隐藏类/形状**才能去掉 |
| `string:concat` 0.07 卡在每次 `+=` 三次 GC 分配 | 合并右子、新 rope 节点、外层 `Gc::new`，参考是 1 次 |
| `array:indexed` 0.14 已解决——**成因不是 `RefCell`** | 原先记的是"每元素一次 `RefCell` 借用"，实测是**整数下标被转成字符串再解析回来**：`propkey` 走 `number_to_string` 分配一个 `Wtf8`，`read_field_key` 又用 `array_index` 解析回整数。`RefCell::borrow()` 只是一次计数器自增，从来不是主因。第六步加了 `GetArrayEl` 快路（`run_fast` 里原先**完全没有**这个指令），1013 → 478 ms |
| `array:push` 0.10 卡在方法调用路径 | `a.push(i)` 编译成 `get_field2 push` + `call_method`，**不走 `ArrayPush` 指令**，而 `CallMethod` 同样没有快路。实测每次 push 约 290ns（参考 ~27ns），空循环只有 50ns/次——差的是整个通用调用机制，不是元素写入 |
| `object:allocate` 0.17 卡在字段定义 | `DefineField` 14%：每个字段一次属性插入 |
| `dispatch` 0.21–0.27 卡在慢路本身 | 剩下的是 `check_memory`（−2%，已排除）、`frame_mut()` + `Vec::push` 容量检查、opcode `match` 的间接跳转 |

**NFR-6 的决定仍待做**，但结论已有材料：见 [`docs/nfr-6-discussion.md`](nfr-6-discussion.md)。
一句话——放开它只对已经最快的 `dispatch:*` 有帮助，而离 0.5× 最远的五个用例（`string:concat`
0.06、`array:push` 0.08、`call:recursion` 0.09、`array:indexed` 0.09）全部卡在分配次数和属性表
线性扫描上，与操作数栈无关。同一天里"内联 `get_loc` 的 cell 检查"这个**安全**改动拿到 29%，
比两次写出答错的裸指针尝试都值钱。

### 第五步：`string:concat` 从 0.05 到 0.52 —— 和参考实现一样就地追加

这一轮之前，`string:concat` 是整个套件最慢的用例（0.05×），而我的诊断一直是错的：我以为是
rope 造得不够好。采样和读参考源码之后，真正的原因有两个，第二个是决定性的。

**一、参考实现有一个专门的超指令。** `s += x` 在 QuickJS 里是 `OP_add_loc`，它把**变量自己
的** `JSString*` 交给 `JS_ConcatStringInPlace`，那里 `ref_count == 1` 成立，于是直接在原缓冲区
上 memcpy 三个字节。我们的 `get_loc x; push "abc"; add; put_loc x` 里，`get_loc` 已经 clone 出
第二个句柄，所以在 `add` 时刻变量**不再**是唯一所有者——任何 `get_mut` 都会（正确地）拒绝。

于是加了三条融合记录（`AddAtomLoc`/`AddLocLoc`/`AddArgLoc`，各 4 条指令压成 1 条），它们先把
槽位的值**取出来**（`take_loc`），此时句柄唯一，追加完再放回去。这才是"融合"在这里的真正价值：
省下的三次分派是附带的，**让槽位成为唯一所有者**才是目的。

**二、我们的字符串字节是 `Rc<[u8]>`，增长就意味着整条复制。** 加一个
`Bytes::{Shared, Owned}`：原子（属性名，每次访问都新建）仍走 `Shared`（一次分配、零拷贝，
`property:*` 靠它），拼接结果走 `Owned(Rc<Vec<u8>>)`，`Rc::get_mut` 拿到 `&mut Vec<u8>` 后
`extend_from_slice`，`Vec` 的倍增让追加摊还 O(1)。`Clone` 两边都还是引用计数递增。

**这一步在 NFR-6 的边界内，但确实新增了一处 `unsafe`。** 就地追加需要"这个盒子只有我一个
所有者"这个判断，它属于 `Gc` 的不变量，所以给了 `quickjs-gc` 一个
`Gc::get_mut(&mut self) -> Option<&mut T>`（`quickjs-gc` 本来就在白名单里）。条件是
`strong == 1 && weak == 0`——**`weak == 0` 不是保守，是必需的**：`WeakGc::upgrade` 只借
`&self`，所以单看 strong 计数无法排除"借用期间突然冒出第二个句柄"。这是 `Rc::get_mut` 免费
得到、而分离的强弱计数得不到的条件。

**踩到的两个坑，都是答错而不是崩溃：**

1. `append_in_place` 里我用 `utf16_len()` 检查长度上限。扁平串的 `utf16_len` 是**全文扫描**，
   而就地追加让字符串一直保持扁平——于是每轮都扫一遍，`string:concat` 从 149 ms 变成
   **16.6 s**。改成用 O(1) 的字节长度（编码决定一个码元最多 3 字节，所以字节总数低于上限就
   不可能超上限）。
2. `x += "a"` 里 `x` 持有 `5` 时，我把两个条件写成了一个 `if let` 链：
   `if right is String && let Some(Value::String(left)) = self.take_loc(slot)`。模式不匹配时
   值已经**被取出并丢弃**，后面的通用路径读到 `undefined`，答 `"undefineda"`。修法是把
   `take_loc` 单独做，每一条不追加的路径都把值放回去——现在有测试守着这一条。

### 第五步的第一个改动（安全路线）：内联 `get_loc`/`get_arg`/`put_loc`

采样显示 `get_loc` 10.8% + `read_slot` 6.4%——每轮循环 17% 花在一次辅助调用上，而那个调用在
"未捕获槽位"（任何不建闭包的函数里的全部槽位）上什么也没做。

三个函数各自内联掉 cell 检查（规则与原来的 `read_slot` 完全一致，包括"捕获的槽位忽略槽位值、
只信 cell"），`put_loc` 顺带从三次 `frames.last()` 降到一次。`read_slot` 成为死代码，删除。

`dispatch:empty-loop` **629 → 445ms（0.21 → 0.29）**，`dispatch:arith` 667 → 569（0.27 → 0.33），
`call:loop` 330 → 296（0.15 → 0.18）。

### 第六步：`array:indexed` 从 0.06 到 0.14 —— 诊断是错的，不是 `RefCell`

交接文档把下一步写成"元素路径去 `RefCell`"，理由是 `array:indexed` 0.09 卡在每元素一次
`data.borrow()`。**这个诊断错了，而且错得像个陷阱**：`RefCell::borrow()` 只是一次计数器
自增，一次几纳秒，而两个引擎在这个用例上差了一个数量级。

隔离测量（500 万次迭代，本机）：

| 变体 | 时间 |
|---|---|
| `total += (j & 63)` 纯算术 | 4.30 s |
| `total += values[j & 63]` | 5.42 s |
| 差（数组元素访问） | 1.12 s = **224 ns/次** |
| `total += o.a`（对象属性，有内联缓存） | 4.65 s |

对照参考：整个用例 68 ms。所以差的不是一次借用，是**每次元素访问 224 ns**。

读代码找到真相：`values[j & 63]` 在字节码里是 `GetArrayEl`，而 **`run_fast` 里根本没有
这个指令**——每次元素读取都 `stop(pc)` 回慢路，慢路做的是：

1. `propkey(&key)`：`Value::Int` 走 `propkey_of` → `number_to_string` → **分配一个 `Wtf8`**
2. `read_field_key`：`key.as_str()` → `array_index(text)` **解析回整数**
3. `object.array_get(index)`：`data.borrow()` 里一次 `Vec::get`

一次遍历里两次字符串操作、一次堆分配。旁证：用字符串下标绕开第 1 步反而**更慢**
（6.00 s vs 5.42 s），因为它付了第 2 步却不省第 1 步的整数格式化。

**改法**是给 `run_fast` 补 `GetArrayEl` 快路，判据写成"当且仅当答案与慢路完全一致时才接管"：

- 键是非负 `Int`（`array_index` 拒绝负数与 `2^32-1`，后者是 length 不是下标）
- 接收者是数组的稠密前缀（`array_get` 对 proxy/typed array/普通对象答 `None`，各有各的规则）
- 槽位是真实值而非 `Value::Hole`——**这条是安全性所在**：hole 必须走慢路沿原型链找
  `Array.prototype[i]`，而命中的自有元素一定压过原型，无需再查

两个操作数都是 `peek` 而非 `pop`，所以任何一条不满足都不会改变栈，慢路接手时看到的现场
和它自己期望的一致（与 `Opcode::Add if self.numeric_pair()` 同一套约定）。

`array:indexed` **1013 → 478 ms，0.06 → 0.14**。`array:push` 顺带 314 → 310。

`array:push` 没有跟着变快，因为它的瓶颈在别处：`a.push(i)` 编译成 `get_field2 push` +
`call_method`（**不走 `ArrayPush` 指令**），而 `CallMethod` 同样没有快路。实测每次 push
约 290 ns（参考 ~27 ns），而同一循环去掉 push 只要 50 ns/次——差的是整个通用调用机制。
那是下一步的事。

### 第七步：`array:push` 0.10 → 0.11 —— 原型命中也进缓存

第六步之后 `array:push` 没跟着变快。逐段隔离测量（100 万次迭代，空循环 50 ms）：

| 变体 | 时间 | 每次 |
|---|---|---|
| 空循环 | 50 ms | 50 ns |
| `f = a.push`（只取属性） | 150 ms | +100 ns |
| `a.m(i)`（空函数方法调用） | 200 ms | +50 ns |
| `a.push(i)` 完整 | 330 ms | +130 ns |

最贵的一段是**取属性**，不是调用。原因是 `read_field_cached` 只缓存自有数据属性：

> Only own *data* properties of ordinary objects are cached. Everything else — a prototype
> hit, … — goes straight through, because those are the cases whose answer depends on more
> than "the object and the name".

而 `a.push` 恰好在 `Array.prototype` 上，所以每次 `get_field2 push` 都遍历原型链、
逐字符比较约 40 个属性名。

**判断"不能缓存"是对的，但结论"所以不缓存"过早。** 原型命中可以缓存，只要校验得够全。
现有实现改成：

- 记录**走过的整条链**（接收者到命中层），每层存 `(WeakGc, props_len)`
- 命中时逐层校验身份与属性表**长度**——任何新增/删除都会改变长度
- 命中层再用 `cached_data_property` 复查 key 且拒绝 accessor
- 链长超过 3 层（`MAX_CACHED_CHAIN`）就不记录，退回每次遍历——正确性不依赖链条能装下

**为什么必须记录整条链而不是只记命中的那层**：属性可能出现在**中间**原型上并遮蔽原来
的答案。只校验最终命中层会答错，而"答错"是本项目最贵的一类 bug。这条有专门的回归测试
（`crates/quickjs-pure/tests/inline_cache.rs`），并且做了变异验证——把校验从逐层退化成
只查命中层，那个测试立刻变红。

`array:push` **310 → 261 ms（0.10 → 0.11）**，`array:indexed` 顺带 485 → 480。
`property:method-call` 没变（797 ms），因为它的 `m` 本来就是自有属性，走的是旧路径——
那一项卡在调用本身，和属性查表无关。

### 第八步（未做改动）：分派地板，以及一次零收益的实验

第七步之后最慢的一批用例（`property:*`、`call:*`、`global:read`）都压在同一个基础上。
先量那个基础——最简计数循环，500 万次：

| 脚本 | 我们 | 参考 | 每次迭代 |
|---|---|---|---|
| `for(var i=0;i<5e6;i++){}` | 0.20 s | 0.02 s | 38 ns vs 4 ns |
| `while(i<5e6) i++` | 0.19 s | 0.02 s | 同量级 |
| `for(...) t+=1` | 0.23 s | 0.04 s | — |

**分派地板差约 10 倍**，而这与属性表、调用、隐藏类都无关——三者加起来也解释不了这个
差距。字节码只剩三条记录（`LtLocArgJump` + `PostIncLoc` + `Goto`），每条约 13 ns。

**试过的一个改动，零收益，已回退。** 假设是 `loc_cell` 的每槽查询太贵：`get_loc`/`put_loc`
每次都要 `frame.code.loc_cell.get(slot)`（一次带边界检查的 `Vec` 读加一个分支），而一个
不建闭包的函数里 `loc_cell` 全是 `-1`。于是给 `CompiledCode` 加编译期算好的
`has_captured_locals`，让叶函数一次加载就跳过整个查询。

结果是（三次测量，`for(var i=0;i<5e6;i++){}`）：

```
加 has_captured_locals:  0.20 0.19 0.19
回退后:                  0.20 0.19 0.19
```

**完全一致。** 那个分支几乎总被预测命中，一次 `Vec` 读也不是瓶颈；改动本身正确，但买
不到任何东西，所以不留——一个"看起来更快"的多余字段只会让下一个人误以为那里是热点。

这一条值得写下来的理由：它和前三轮的教训互补。前三次是**诊断指错了部件**，这次是
**部件找对了但让步不够**。两者都只有测量能分开，而测量同样能告诉你"到此为止"。剩下
10 倍的差距要动的是操作数栈与帧的表示本身（`frames.last()` 每指令一次、`Vec<Value>` 的
边界检查与克隆），那是 [`../handoff.md`](../handoff.md) §6.5 记着的、NFR-6 悬而未决的那片区域——两次裸指针尝试都
在两小时内写出了答错的代码，所以它不该在没做决定前动手。

### 第九步：`Frame` 240 → 224 —— 一个约 1% 的改动，以及它证伪了什么

第八步把地板定位在分派本身，接下来能做的只剩两件：帧缓存（架构改动）和操作数栈免检
（`unsafe`）。两者都大。在做大的之前，先把**已验证过杠杆存在**的那件小的做完：`Frame` 尺寸。

杠杆的证据来自一个**反向**实验，因为"缩小 6% 能省多少"算不出来，但"加倍会慢多少"一测就知道：

| `Frame` | `call:recursion` | `call:loop` |
|---|---|---|
| 240 B | 114 ms | 260 ms |
| **480 B（故意加坏）** | **122 ms（+7.5%）** | **290 ms（+11.5%）** |

方向确凿。于是按 11 次采样的中位数做 A/B：

| 变体 | `Frame` | `call:recursion` | `call:loop` | 结论 |
|---|---|---|---|---|
| 原样 | 240 | 114（min 112） | 258（min 256） | — |
| **`passed_overflow` 装箱** | **224** | **113（min 112）** | **257（min 255）** | **留下，约 1%** |
| 装箱 + `pc`/`at` 改 `u32` | 216 | 116（min 114） | 260（min 258） | **更慢，回退** |

**第三个变体是关键**：它把 `Frame` 再缩 8 字节，却比原样还慢。原因是 `pc`/`at` 改成 `u32`
之后，每处读写都要 `as usize` / `as u32`，而 `step()` 和 `run_fast` 的每一次分派都碰这两个
字段——**转换的代价大于省下的 8 字节 memcpy**。单独回退它、只留装箱，才拿回那 1%。

所以那条反向实验的结论要收窄：**`Frame` 尺寸只在"大"的方向上是杠杆**（480 字节时是缓存
压力），240 字节时它已经在舒适区，再削是负收益。这就是为什么本轮只留下 -16 字节。

**1% 意味着什么，要说清楚：** `call:recursion` 0.12 → 0.12，仍在 0.15× 地板下，离 0.5× 差
4 倍。**A 这条路到此为止**——把 `Frame` 压到 180 字节也不过再拿 1–2%，而差距是 4 倍。下一刀
必须是帧缓存（`call:recursion` 的 42% 在 `push_frame`/`pop_frame`/`call_or_push`/`take_values`）
或操作数栈免检，两者都不是攒小改动能替代的。

（同一轮还证伪了两个更便宜的假设，都是零收益已回退：给 `get_loc`/`get_arg`/`put_loc` 加
`#[inline]`（365→363 ms），以及给 `run_fast` 的 `LtLocArgJump` 加 Int 快路绕过 `to_number`
（363→365 ms）。profile 里 `get_loc`+`get_arg` 各 14%、`to_number` 8.6% 看着像可省，
但 LLVM 早已内联，那些百分比是**真实工作**，不是调用开销。）

### 第十步：一次改动，和一条被测量推翻的路线图

上一轮留下的两条路是"帧缓存"和"操作数栈免检"。这一轮先做帧缓存之前必须回答的那个问题：
**它能不能碰到失败的那个用例。** 答案是**不能**，而这个答案是先测出来的，不是推出来的。

#### 先证伪"布局有价"

帧缓存的假设是"热字段散落在 224 字节里、跨多条 cache line"。最便宜的证伪是**只重排字段**
（无逻辑改动），把 `code`/`locals`/`stack`/`args`/`cells`/`pc`/`at` 挤到结构体前部。交错测量
（两个二进制轮流跑，排除机器漂移）：

```
base  364 361 355 367 362 369 368 364
重排  364 361 359 367 363 370 366 366
```

**零。** 热字段本来就在 L1 里，顺序无关。布局不是杠杆。

#### 真正的杠杆是 `frames.last()` 的地址计算

改成在一条融合臂里只借一次帧、一次读两个槽（`LtLocArgJump` 读计数器与上界），交错测量：

```
base  364 363 362 363 367
新    337 337 338 338 338
```

**−7.2%**，`dispatch:empty-loop` 0.35 → 0.38。这说明 `frames.last()` 每次约值 **4 个周期**
（load `len` + `imul $0xe0` + panic 分支），而空循环每次迭代要付 3–4 次。

#### 但这条路的收益方向是错的

`call:recursion` 先做了交错测量：**114 对 114，持平**。而这是唯一该被修好的用例——NFR-2 的
判定是：

```
2 case(s) below the 0.15x floor (NFR-2 1)
spread: slowest call:recursion at 0.12x, fastest string:concat at 0.52x (NFR-2 2)
```

**② 也在失败**（最慢要 ≥ 最快的一半，即 ≥0.26）。于是帧缓存的方向性错误就清楚了：

| | 帧缓存对它的作用 | 它现在的状态 |
|---|---|---|
| `dispatch:*`、`property:*` 等快用例 | **变快** ✓ | 已通过（0.19–0.52） |
| `call:recursion` | **持平或变慢**（要把旧帧存回去） | **唯一失败的（0.12）** |

**给快用例提速不会让任何一条判定从红变绿，还会让 ② 更红**（离散度看的是最慢/最快之比，抬高
最快的一档只会拉大它）。所以帧缓存不做——这是本轮最有价值的一条结论，因为它推翻了上一轮写在
计划里的推荐。

#### 顺带两个消融

| 试法 | 结果 | 说明 |
|---|---|---|
| `pop_frame` 去掉 `recycle` | 114 → **132（+16%）** | 缓冲回收**必须留**，它省的不只是 `malloc`，还有 `Vec` 增长时的重分配 |
| `LtLocArgJump` 只借一次帧 | 114 → 114 | 见上，`call:recursion` 用的不是这条臂 |

（第二个消融同时纠正了 §23.5 的读法：那时"池化 +36%"的结论是"在 `pop_n` 那个位置上池化更贵"，
不是"池化本身没有价值"。）

#### 只留下能碰到判定的一行

`Frame::read_loc`/`read_arg` 成了单一实现，`Interp::get_loc`/`get_arg` 委托给它；融合臂里一
次借用读两个槽。3 行，无重复逻辑，−7.2%。

#### 下一刀：`Call` 回到快循环（已做完，见第十一步）

`call:recursion` 的 profile 里有一处很反常的数字：**`execute_instruction` 占 20.4%**——那是
慢速执行器。原因是 `fib` 的每次递归调用都是 `Call1`，而 `run_fast` **没有 `Call` 臂**，于是
每次调用都要 `stop()` → `execute()` 的 `step()` → 大 match 分派 → `call_or_push` → 再回到
`run_fast`，重新 `frame()` + `code.clone()`（一次引用计数递增）。

把 `Call|Call0..3` 接进 `run_fast` 可以跳过这一整圈。**门槛是 `run_fast` 目前不能抛错**
（`call_or_push` 会抛 `stack overflow`），所以签名要先改成 `JsResult<Option<Value>>`；而且
新帧推入后 `code`/`pc`/`insns` 全部失效，必须重新取，`let insns = &code.insns` 那个借用也得
拆掉。粗估 −10~15%，**够不着 0.15×**（需要 ≤93 ms，现在 114）。

这就是当前的账：**0.15× 需要的不止一处结构性改动**。要么这条路上再叠两三个这样的改动，要么
回到操作数栈免检（`unsafe`，NFR-6 已放行但至今零个块）。

### 第十一步：`Call` 接回快循环 —— 2.7%，以及一次读错的 profile

第十步留下的靶子是「`Call` 接回 `run_fast`」，理由是 profile 里 `execute_instruction` 占
`call:recursion` 的 **20.4%**。做完了，收益 **2.7%**。差得远，而差在哪值得写下来。

**改动**：`run_fast` 的签名从 `Option<Value>` 改成 `JsResult<Option<Value>>`（`call_or_push`
会抛 `stack overflow`），加 `Call|Call0..3` 臂，外层套一个 `'outer` 循环——字节码被调用方的帧
推上来之后，`insns`（借用**调用者**的 `CompiledCode`）和 `pc` 都描述的是错的那个函数，所以
`continue 'outer` 重新从栈顶帧取。两个正确性要点：调用者的 `pc` 必须在调用**之前**写回帧里
（`step` 就是这么做的，否则返回后重跑这次调用），`check_memory` 也必须调（`step` 每指令一次，
而一次调用要分配帧、局部变量和 cells——跳过就让 `--memory-limit` 每指令多冲一次）。

**收益**（交错测量，两个二进制轮流跑）：

| 用例 | 改前 | 改后 |
|---|---|---|
| `call:recursion` | 113 | **110**（−2.7%） |
| `call:loop` | 254 | **245**（−3.5%） |
| `property:method-call` | 504 | **496**（−1.6%） |

其余持平（`array:push`/`array:indexed`/`object:allocate` 在噪声内）。

**为什么 20.4% 只换来 2.7%：那个 20.4% 是包含式的。** 采样脚本对每个符号取的是**栈上最深
出现时的值**，也就是 inclusive time——`execute_instruction` 那 20.4% 里绝大部分是嵌在它下面的
`call_or_push`(18.1%)、`push_frame`(11.6%)、`pop_frame`(10.4%)，这些**现在仍然要付**。真正
被省掉的只是「`step()` 的分派 + 覆盖全部 opcode 的大 match + 回到 `execute` 循环再重新进
`run_fast`」这一圈。改完再采样，`execute_instruction` 已从榜上消失，`call_or_push` 升到第一
位——臂确实被走到了，省下的就是那一小圈。

**教训（第三次同类）**：§25.1 是"把规模当收益"，第六步是"把 `RefCell` 当瓶颈"，这次是
**"把 inclusive 当 exclusive"**。三次都是同一个毛病的三个变体：**没有先问"这个数字里哪部分
是我能拿走的"**。下次读 profile 先看自耗（叶子行），再看包含。

**它够不着任何判定**：`call:recursion` 0.11×，仍在地板下；离散度 0.11 对 0.47 仍不满足
（需 ≥0.235）。所以这一轮**没有任何一条 NFR-2 判定因此转绿**——留下它是因为它确实减少了工作
且无回退，不是因为达标。

#### 现在的账

三条判定都没动：① 一个用例破地板（`call:recursion` 0.11），② 离散度不满足，③ 无回退。要
把 ① 从 0.11 推到 0.15 需要 `call:recursion` 从 110 ms 降到 93 ms（−15%），而它现在的 40% 是
`execute`+`call_or_push`，往下的每一块都只有个位数百分比。**剩下唯一可能一次拿到两位数的，
是操作数栈免检（`unsafe`，NFR-6 已放行，`interp.rs` 至今零个块）。**

### 第十二步：评估 `unsafe` 操作数栈 —— 结论是"不值得"，并换到了 3.9%

第十一步末尾把最后一条路定成"操作数栈免检（`unsafe`）"。**评估做完了，它买不到东西。**
但同一轮消融里挖出了一个纯安全、真管用的改动。两个数字都是同一台机器上交错测的。

#### `unsafe` 探针：0–2%，在唯一失败的用例上是 0

做法是把 `push`/`pop` 换成裸指针写入（`push_frame` 里 `stack.reserve(stack_depth)` 立住
"容量恒够"的不变量，`debug_assert` 守住它），这正是"免检"的全部内容。对 HEAD 交错测量：

| 用例 | HEAD | 免检栈 |
|---|---|---|
| `call:recursion` | 114–115 | **114–116**（持平） |
| `dispatch:empty-loop` | 345–367 | 346–359（持平） |
| `dispatch:arith` | 556–561 | **542–549**（−2%） |
| `property:polymorphic` | 604–607 | 598–599（−1%） |

（**第一版测量是错的，差点当成结论**：拿旧二进制当基准，那时 `read_loc` 和 `Call` 臂都还没
进，于是"`dispatch:empty-loop` −7.2%"是假的。重新从 HEAD 构建基准后，那个数字归零。）

**为什么没有收益**：`call:recursion` 每次调用约 **573 个周期**（114 ms ÷ 635621 次调用 ÷
3.2 GHz），参考是 **70 个周期**。而 `fib` 每次调用只有约 8 次栈操作，4 个周期一个，共 32 周期
——占差距的 **6%**，且这 6% 里还有一半是 `frames.last()` 而不是 `Vec` 的检查。**`Vec::push`
那一条容量比较早被分支预测吃掉了。**

自耗（self time）采样说明了周期真正的落点（`sample` 5 秒、`fib(27)`×60、2729 个样本，
采的是**免检探针那个构建**、`pop_frame` 原地回收之前；换成原地回收后 `pop_frame` 会再低一点）：

| 符号 | 自耗 |
|---|---|
| `execute`（分派本身） | **39.5%** |
| `push_frame` | **12.2%** |
| `pop_frame` | **11.9%** |
| `take_values` | 3.6% |
| `numeric_pair` | 3.2% |
| `dec_strong` + `malloc`/`free` | 7.9% |

**结论：NFR-6 不动。** `interp.rs` 保持零个 `unsafe` 块。文档从 2026-12-02 起写的"这一项把它改
成要用"现在没有证据支撑——免检买 0–2%，而瓶颈在帧的建立与拆除（24.1%）和分派本身（39.5%）上，
两个都不是免检能碰的。

#### 换到的：`pop_frame` 原地回收，−3.9%

`pop_frame` 原来是 `self.frames.pop()` —— 把 224 字节的 `Frame` **整个搬到栈上**，只为取走它的
三个 `Vec` 缓冲，然后 `Frame` 连同剩下的字段一起 drop。改成原地回收再 `truncate`（原地 drop，
零搬运）：

| 用例 | 改前 | 改后 |
|---|---|---|
| `call:recursion` | 114 | **110**（−3.9%） |
| `call:loop` | 255 | **238**（−6.7%） |
| `property:method-call` | 516 | **504**（−2.3%） |
| `array:map` | 456 | **444**（−2.6%） |
| `dispatch:empty-loop` | 347 | 347（持平） |

`recycle` 因此从 `&mut self` 改成只借缓冲池的关联函数（`Self::recycle(&mut self.free_values,
&mut self.frames[last])`），这才让"原地"在借用检查下成立——两个 `&mut` 指向不同字段。

`call:recursion` 由此 **0.11 → 0.12**，是全轮唯一让判定数值动过的改动。

#### 现在的账（and what it would still take）

① `call:recursion` 0.12（地板 0.15，需 ≤93 ms，现在 110 → 还要 −15%）
② 离散度 0.12 对 0.47（需 ≥0.235）
③ 无回退

要够到 ① 得再省 17 ms。按自耗表，只剩 `push_frame`（12.2%）和 `execute`（39.5%）两块；`push_frame`
里已经有 `this` 替换的消融（只值 1%）、`check_memory` 已知约 2%、`Frame` 尺寸已走完（1%）。把
它们全加起来也不到 5%。**剩下的 39.5% 是 `match` 分派本身**，那是 Rust 无法表达"computed goto"
的地方——不是免检能解决的，也不是这一轮能解决的。

（**2026-12-16 重算**：`execute` 的 39.5% 是整个符号、含内联的臂体，不是裸的 `match`；两个
spike 把「换分派/取指形状」的四条假设全试了、全是 0 或负收益，留下每条记录 **2.3×** 未归因。
见 `docs/spikes/` 与本文指纹 D 续 4、`nfr-6-discussion.md` §27。）

### 进 check.sh 的是什么

`BENCH_MODE=check`：把每个用例压到 ≤200 次迭代，只比 checksum，0.4 秒。**速度不进 check.sh**
——共享机器上的墙钟阈值必然 flaky，而 flaky 的门禁最后一定会被关掉。

---

## 5. 验收清单

- [x] `--stack-size` 生效：帧状态预算、`InternalError: stack overflow`、可 catch、未捕获退 1
- [x] `--memory-limit` 生效：对象 / 数组元素 / 字符串字节三条路径都停得住，且可 catch / 可恢复
- [x] 两个选项从 `pending()` 里移除（`qjs: not implemented yet` 的最后一个使用者随之删除）
- [x] `crates/quickjs-cli/tests/limits.rs`：10 组整进程对拍，其中 8 组同时跑参考实现
- [x] `crates/quickjs-gc/tests/cycles.rs`：载荷记账归零的不变量
- [x] `crates/quickjs-pure/tests/run.rs`：溢出可 catch、默认预算有限、深度随设置变化
- [x] 两个静默错误（稀疏存储、64M 上限的假 `TypeError`）
- [x] M12b 第一步：`scripts/bench/microbench.js` 12 个用例 + `scripts/bench.sh`（比值表 + checksum
      校验），`BENCH_MODE=check` 进 `scripts/check.sh`（0.4 秒，只验算不算时间）
- [x] M12b 第二步（本轮）：字符串 rope、`Wtf8` 引用计数、原子→键、属性内联缓存、`step()` 去
      `Gc` 克隆、操作数栈定型、`arguments` 单次分配。总账 **0.04×–0.18×**（见 §4 的表）
- [x] M12b 第三步（本轮）：预解码成定长记录、`step` 内联、整数快路、四条超指令。总账
      **0.06×–0.21×**，`dispatch:empty-loop` 2.5 倍、`string:concat` 16 倍
- [x] M12b 第四步（本轮）：寄存器化 `pc` 的 `run_fast`（一次借用代替三次）、数字快路（不再
      要求两个 `Int`）、帧缓冲回收池、全局读缓存、新增 `global:read` 用例。总账
      **0.07×–0.27×**，`dispatch:empty-loop` 1114 → 629ms
- [ ] M12b 第五步（下一轮）：形状/隐藏类（`call:recursion` 的 19% 在 `lookup_key`）、
      `string:concat` 的分配、`define_field` 批量插入，以及 `CallMethod` 的快路
      （`array:push` 卡在这里）
- [x] **NFR-6 的决定（2026-12-02）：不下调目标，走 `unsafe` 路线。** `interp.rs` 早在
      2026-12-01 就进了白名单，但至今零个 `unsafe` 块——那时是"留着不用"。这一项把它改成
      "要用"。推翻旧的 A+C 决定的理由，是 §3 那张表已被后来的测量证伪：`call:recursion`
      现在 45% 的 profile 在帧管理，每次调用 1852 条指令对参考的 138 条。见
      `nfr-6-discussion.md` §24
- [x] M12b 第九步：`Frame` 240 → 224（`passed_overflow` 装箱），约 1%。**`pc`/`at` 改 `u32`
      的变体更慢，已回退**——转换的代价大于省下的字节。结论：`Frame` 尺寸只在"大"的方向上
      是杠杆，240 字节已在舒适区
- [x] M12b 第十步：**帧缓存被测量否决**（只帮已通过的快用例，对唯一失败的 `call:recursion`
      持平，且会恶化 NFR-2 ② 的离散度）。只留下 `Frame::read_loc`/`read_arg` 一次借用读两槽，
      `dispatch:empty-loop` 0.35 → 0.38。**下一刀是 `Call` 接回快循环**（`execute_instruction`
      占 `call:recursion` 的 20.4%），见第十步
- [x] M12b 第十一步：`Call` 接回快循环（`run_fast` 改 `JsResult` + `'outer` 重取帧）。
      `call:recursion` −2.7%、`call:loop` −3.5%，其余持平。**没有判定因此转绿**；profile 的
      20.4% 是 inclusive，自耗只有 2.7%，见第十一步
- [x] M12b 第十二步：**评估 `unsafe` 操作数栈 → 0–2%，在 `call:recursion` 上是 0，NFR-6 不动**
      （`interp.rs` 仍零个 `unsafe` 块）。同轮消融挖到 `pop_frame` 原地回收（`truncate` 代替
      `Vec::pop` 的 224 字节搬运）：`call:recursion` −3.9%、`call:loop` −6.7%，0.11 → 0.12
- [ ] **帧的下一刀（下一版）**：原计划"五个 `Vec` 合成一条 push-down 缓冲"**已作废**——
      实测 `locals`/`cells`/`passed_overflow` 在最慢用例里都是空的，合并省到零。(a) 缩
      `Frame` **已做完，1%，见第九步**；**(b) 帧缓存已否决**（见第十步）；**(c) `Call` 接回
      快循环已做完，2.7%，见第十一步**；**(d) 操作数栈免检已评估并否决**（0–2%，`call:recursion`
      上是 0，见第十二步）。**到此为止没有剩余的安全或 `unsafe` 杠杆能补上 ① 差的 15%**——
      剩下的是 `match` 分派本身（自耗 39.5%）
- [ ] 字符串 rope 的深度上限是**折中**：超过 2048 层整体 flatten（`O(n²/2048)`），参考是在
      60 层**再平衡**（`O(n log n)`）。§4 记了为什么先选前者

<!-- nfr2-baseline -->
<!-- 指纹 C（续）：v0.14.2 之后加了 `global:write` 用例并修掉写全局的线性扫描。 -->

#### 指纹 C 续：写全局的缓存（2026-12-03，v0.14.2 之后）

同上机器、同工具链、`BENCH_SCALE=1 BENCH_REPEAT=3`。这一轮的起因是找 `own_property_key`
为什么在 `object:allocate` 上占 22%：**它不是 `o.x` 造成的。**

用一个计数器量出来：`for (…) s += o.x` 在 `s` 是**全局** `var` 时调用
`own_property_key` **20,000,036** 次，把同一个 `s` 改成函数内的局部变量后是 **32** 次。
差三个数量级，说明热点全在**写全局**。

根因是一处对称性缺失：读全局早就有 `get_plain_global` 的按 slot 缓存（M12b 加的），
**写全局没有对应物**。`put_global` 每次都把名字转成 `PropertyKey`（两次分配）、再线性
扫描全局对象的整张属性表——那张表装着每一个内建。于是循环体里 `s += 1` 每轮付一次全局查找。

修法是把读侧那套镜像到写侧：`JsObject::write_data_at(index, name, value)`，校验与读侧
同一对（位置没变、仍是数据属性）再加一条 `writable`（写比读多一种失败方式），
首次走慢路径时把 slot 回填进 `global_cache`——不回填的话，一个**只写**的循环永远学不会，
它的缓存条目本来只能由同一 slot 的读来建立，而只写的循环没有读。

| 用例 | 指纹 C 记录 | 现在 | 现在/参考 |
|---|---|---|---|
| dispatch:empty-loop | 440 | **471** | **0.35** |
| dispatch:arith | 784 | **795** | **0.16** |
| property:monomorphic | 506 | **505** | **0.15** |
| property:polymorphic | 775 | **798** | **0.14** |
| property:method-call | 515 | **517** | **0.14** |
| global:read | 348 | **414** | **0.16** |
| global:write | 1958 | **473** | **0.14** |
| array:indexed | 439 | **436** | **0.17** |
| array:push | 164 | **165** | **0.20** |
| array:map | 667 | **684** | **0.17** |
| call:recursion | 124 | **123** | **0.09** |
| call:loop | 296 | **295** | **0.14** |
| string:concat | 17 | **18** | **0.61** |
| object:allocate | 534 | **535** | **0.19** |

`global:write` 是这一轮**新加的用例**，因为它此前没有覆盖：`object:allocate` 与
`global:read` 都用函数内局部变量，恰好绕开了被修的这条路径——这也是为什么第一次测
`object:allocate` 只快了 4%，而 `/usr/bin/time` 跑 `s` 为全局的同构脚本是 1.69s → 0.79s。
**一个用例用局部变量，就测不到全局变量的开销。**

`call:recursion` 的 0.10 → 0.12 是同一个修复的副产物：`fib` 每层递归都要读写它的全局名字。
这一行按**实测下限 0.09** 记，与本文档早先为它定的口径一致：它只有 27 次迭代，参考侧绝对值
12–18 ms 的抖动比 15% 容差还大，记中位数会让闸门每隔几次飘红一次（本轮实测到过一次
0.09，`recorded_hundredths` 拿 0.12 判它 REGRESSED）。

这一轮之后仍低于 0.15× 地板的是 `global:write`（0.13）、`property:polymorphic`（0.14）、
`call:recursion`（0.09，实测下限口径）。判据照旧不下调。

<!-- 上面这张表是 `bench.sh --assert` 与 `verify-claims.py` 现在读的基线。 -->

<!-- nfr2-baseline Linux-x86_64 -->
<!-- 本机（`uname -s`-`uname -m`）的表。`bench.sh` 优先读带标记的那张，没有标记时回退到
     上面那张不带标记的（canonical），并在屏幕上说出用的是哪一张。 -->

#### 指纹 D：Linux / Intel i7-13850HX（x86_64，28 线程）—— **本机基准，v0.17.46 重测**

2026-12-10。这台机器就是"指纹 C"那台——两边的 12 个用例吻合在 5% 以内，所以「AMD EPYC」
是当初写错的标签，不是第二台机器。**但 `array:push` 与 `object:allocate` 差得远，而那不是
机器差异，是回归**，见下。

工具链同前（rustc 1.100.1、参考用上游 `-O2` 无 LTO），`BENCH_SCALE=1 BENCH_REPEAT=3`。

**最后一列是"记录值"，取「指纹 C 的旧记录」与「今天实测」中较高者**：③ 的判据是"不得低于
本机曾经达到过的最好成绩"，所以一次重测不能把曾经达到过的高度抹掉。今天实测低于旧记录的
两个用例在表里都能看见——那是待修的缺口，不是新的基线。

| 用例 | 指纹 C 记录 | 今天(ms) | 参考(ms) | 今天/参考 | 记录值 |
|---|---|---|---|---|---|
| dispatch:empty-loop | 0.35 | **441** | 167 | 0.37 | **0.37** |
| dispatch:arith | 0.16 | **783** | 131 | 0.16 | **0.16** |
| property:monomorphic | 0.15 | **503** | 77 | 0.15 | **0.15** |
| property:polymorphic | 0.14 | **778** | 111 | 0.14 | **0.14** |
| property:method-call | 0.14 | **516** | 72 | 0.13 | **0.14** |
| global:read | 0.16 | **348** | 64 | 0.18 | **0.18** |
| global:write | 0.14 | **491** | 60 | 0.12 | **0.14** |
| array:indexed | 0.17 | **436** | 68 | 0.15 | **0.17** |
| array:push | 0.20 | **171** | 31 | 0.18 | **0.20** |
| array:map | 0.17 | **710** | 119 | 0.16 | **0.17** |
| call:recursion | 0.09 | **134** | 13 | 0.09 | **0.09** |
| call:loop | 0.14 | **297** | 44 | 0.14 | **0.14** |
| string:concat | 0.61 | **17** | 11 | 0.64 | **0.64** |
| object:allocate | 0.19 | **630** | 102 | 0.16 | **0.19** |

**这一轮修掉了两条 2 倍 / 1.5 倍的回归**，都是 `--assert` 一直在报、而没有人在看的：

| 用例 | v0.14.2 | v0.17.45 | v0.17.46 | 病根 |
|---|---|---|---|---|
| `array:push` | 160 ms | **314 ms** | 171 ms | v0.17.1 的 `prototype_chain_has_indexed_property`：`Set` 在洞上先查原型链，于是**每次 push 都扫两遍原型对象的整张属性表**（每个键还要 `array_index` 解析一次） |
| `object:allocate` | 556 ms | **813 ms** | 630 ms | v0.17.0 把类字段语义搬进了对象字面量共用的 `define_field`：每个字段一次 `[[GetOwnProperty]]` + 一次完整 `[[DefineOwnProperty]]` |

三处改法，都是"保留通用路径、给可证明等价的情形开快路"：

1. **`has_indexed_own_property` 记忆化**：原型对象的属性表几乎不变，答案按每对象的 epoch
   记忆化；表的三种改动（插入、删除、缩短数组时丢稀疏下标）各推一次 epoch。debug 构建每次
   命中都重扫一遍比对，所以 `cargo test` 同时验证了两条路。
2. **对象字面量的 `CreateDataProperty` 快路**：可扩展的普通对象 + 键不存在 ⇒
   `[[DefineOwnProperty]]` 就是"插入一个可写可枚举可配置的数据属性"，中间那套（陷阱、
   `length`、描述符合并）纯属开销。类字段的接收者可能是代理或冻结对象，所以判别放在运行时。
3. **`push` 的收尾 `Set(O, "length", len)` 在快路成立时跳过**：`array_set` 已经维护了
   `length`，那次 store 只是把已经在那里的值再写一遍——而它每次调用都要造一个
   `PropertyKey`。唯一不能跳过的是 `length` 只读的情形，那时这次 store 正是必须失败的那一步。

`Property` 从 64 字节压回 56（`DescriptorFields` 六个 bool 收进一个 `NonZeroU8`，顺带让
`Option<DescriptorFields>` 只占一个字节）——这一条**没有**测出收益。留着是因为它本来就是纯
浪费，但结论要写清楚：`object:allocate` 剩下的 13% 不在它身上。

**`object:allocate` 仍比 v0.14.2 慢 13%（0.16 对 0.19），还没有解释完。**已经排除的：
`Property` 尺寸（压完没变）、`ObjectData` 尺寸（记忆化从 24 字节压到 8 字节没变）、
`RefCell` 借用次数（合并成一次没变）、属性**读**（`o.a` 在稳定对象上反而快了 5%）。
剩下的症状很具体：造一个三字段字面量再读一个字段，比 v0.14.2 慢 39 ms/百万；只造不读慢 10 ms。

#### 指纹 D 续：v0.17.47 —— `object:allocate` 剩下的 13% 找到了

上一轮把症状缩到「造一个三字段字面量再读一个字段，比 v0.14.2 慢 39 ms/百万」。这一轮把
它拆成了三份，其中两份是缓存本身的问题：

| 片段 | v0.14.2 | v0.17.46 | v0.17.47 | 说明 |
|---|---|---|---|---|
| 只造不读 | — | 196 ms/百万 | **196** | 没变：本轮一行都没动定义路径 |
| 造完读一个字段 | — | 354 ms/百万 | **241** | 读的那一步从 158 降到 45 ns |
| 造完连读三个字段 | — | 365 ms/百万 | **241** | 三个字段读第二步起都是命中 |

病根不是「读慢」，是**读的命中率**：槽的位置由 `(接收者地址, 名字, site)` 混出来，而字面量
每轮都是新对象、地址每轮都不同，于是每次都是未命中 → 走完整条原型链 → 记一条下一个地址
不会再用的记录。一边走链一边往表里塞，`object:allocate` 的 62% 花在这条路上。

改法是把「自己身上的数据属性」和「从原型链上拿到的」分成两种**候选**，装在同一个 entry 里：

- **own 候选** = `(index, key)`，即「这张表在这个下标上有这个名字的普通数据属性」。这句话
  对**任何**这样布局的对象都成立，所以校验只需要表本身，不需要接收者身份，也不需要表长
  ——一个字面量记下的候选，下一个同形状字面量直接命中。
- **inherited 候选** = 「这个名字来自**这个**接收者的原型链」，无法共享，于是照旧带身份和
  每一环的表长。

两者放一个 entry，因为它们是同一个 **site**：`o.x` 的 `o` 有时自己带 `x`、有时继承 `x`，
不该互相驱逐。中间试过「两种候选各占一个槽」，功能对，但每次读要探两个槽，
`array:push` 169 → 185 ms/百万 —— 这一条留在代码注释里，免得下一个人再试一遍。

顺带三个坑，都写进了代码注释：

1. **淘汰旧候选要用「是不是这个接收者」判断，不是「有没有候选」。** 第一版见旧候选存在就
   留着，于是 `for (k…){ var a = []; for(…) a.push(1) }` 里每轮换一个数组、候选永远指向上一
   轮的数组：命中不了，也永远不重记。6M 次 push → 6M 次走链，指令数 +35%。这个 bug 只能靠
   一个「多轮新建接收者」的探针抓到——单数组的 `array:push` 本身是好的。
2. **`Interp::execute` 是一个巨大的 `match`，往里塞代码会拖慢别的用例。** `fast_field_get`
   内联时 `array:push` 185 ms、`global:write` 508 ms；改成 `#[inline(never)]` 后 174 / 490
   —— 而 `global:write` 一次属性读都不做。**指令数不变、周期数变**，是前端/布局，不是逻辑。
3. **1 ms 的时钟量 17 ms 的用例，一次 tick 就是 6%。** `string:concat` 因此一夜之间在
   0.50–0.68 之间摆动，③ 就报过它 REGRESSED。`bench.sh` 现在把**同一个 run 重复到较快
   那台也过 50 ms**再把时间相加（不是加大迭代数——`string:concat` 迭代数 ×16 会变成 10 MB
   字符串的内存测试，读数是 0.93，那是另一种测法，偏袒我们）。

今天的表（`BENCH_SCALE=1 BENCH_REPEAT=3`，工具链不变）。**注意 `array:push` 349 ms、
`call:recursion` 538 ms、`call:loop` 599 ms 是「重复到 50 ms」后的合计**（分别跑了 2、4、2
次，见 `iters` 列），跟上一轮的 171 / 134 / 297 单次值不能直接比；能比的是比值那一列。

| 用例 | 上一轮记录 | 今天(ms) | 参考(ms) | 今天/参考 | 记录值 |
|---|---|---|---|---|---|
| dispatch:empty-loop | 0.37 | **440** | 168 | 0.38 | **0.38** |
| dispatch:arith | 0.16 | **783** | 130 | 0.16 | **0.16** |
| property:monomorphic | 0.15 | **475** | 78 | 0.16 | **0.16** |
| property:polymorphic | 0.14 | **767** | 112 | 0.14 | **0.14** |
| property:method-call | 0.14 | **524** | 73 | 0.13 | **0.14** |
| global:read | 0.18 | **349** | 65 | 0.18 | **0.18** |
| global:write | 0.14 | **492** | 60 | 0.12 | **0.14** |
| array:indexed | 0.17 | **437** | 69 | 0.15 | **0.17** |
| array:push | 0.20 | **349** | 64 | 0.18 | **0.20** |
| array:map | 0.17 | **713** | 121 | 0.16 | **0.17** |
| call:recursion | 0.09 | **538** | 57 | 0.10 | **0.10** |
| call:loop | 0.14 | **599** | 94 | 0.15 | **0.15** |
| string:concat | 0.64 | **85** | 53 | 0.62 | **0.64** |
| object:allocate | 0.19 | **342** | 103 | 0.30 | **0.30** |

`object:allocate` 从 0.16 到 0.30，**不再比 v0.14.2 慢**（v0.14.2 是 556 ms，今天是 342）。
`array:push` 仍是 0.18 而记录值是 0.20：那是上一轮就记下的缺口，本轮没修，也**没有**下调
记录值去凑绿。`call:recursion` 从 0.09 到 0.10 与 `call:loop` 0.14 → 0.15 都不是代码变快，
而是这两个用例现在按「重复到 50 ms 再相加」口径测量，量化噪声小了；口径变了就要写出来。

#### 指纹 D 续 2：v0.17.48 —— `call:recursion` 每次调用 1863 条指令，和一处新发现

**量法**（可复现）：`taskset -c 2 perf stat -e instructions`，用同一个函数里的两个循环相减，
把启动成本抵消掉；一边 `s = 1`、一边 `s = add(s, 1)`，差值除以 100 万就是一次调用的指令数。

| 形态 | 我们 | 参考 | 倍数 |
|---|---|---|---|
| 一次空调用（无参、`return 1`） | **1276** 条 | 246 条 | 5.2× |
| 一次 `add(s,1)` 调用 | **1863** 条 | 320 条 | 5.8× |
| `fib` 每步 | **2397** 条 | 419 条 | 5.7× |
| 循环本身每次迭代（`s = 1`） | 255 条 | 138 条 | 1.9× |

`perf stat` 在混合核心的 CPU 上**必须 `taskset` 钉核**，否则 `cpu_core` 与 `cpu_atom` 两组
计数器会按调度分裂，同一条命令两次能差 50%（这一条骗了我半小时）。

**指令数 5.7 倍、墙钟 10 倍**，所以还有 IPC 的一半：我们 3.35、参考 4.85。用 LD_PRELOAD 数
`malloc`（`/tmp/mcount.c`，20 行）确认**不是每次调用都在分配**：空调用 100 万次只多 166 次
`malloc`（池是有效的），`fib` 每次调用 0.56 次——剩下的分配在 `Vec` 的 `clear`+`resize` 与
`Gc` 的 drop 上。**所以"再攒几个小改动"确实不成立**：① 要 `call:recursion` 再快 30%，而分派
地板本身是 1.9×，每次调用的固定成本（`push_frame`/`pop_frame`/`take_values`/`dec_strong`）
≈1500 条指令。结论不变：要动的是架构（分派或不建帧），不是这一层。

**顺带发现（下一块应该做的，不是 NFR-2 的 ① ②）**：`qjs -e '1+1'` 要 32.8M 条指令，参考 3.2M
——而 `qjs -q`（不建 realm）我们是 2.3M、参考 3.2M，**我们是快的**。也就是说差距全在
**建 realm** 这一步。42K 次 `malloc`（参考 68 次），墙钟 6.5 ms 对 1.7 ms。三个来源：

1. **realm 里有约 700 行 JS 是每次启动现编译的**（`builtins/from_async.rs`、
   `async_from_sync.rs` 的 `SOURCE`）。profiling 里 `Lexer::next_token` 8.9%、
   `Parser::bump`、`Compiler::block_chain`、`Vec<Op>::clone` 全在启动路径上——一台 `-e '1+1'`
   的进程竟然在跑词法器。`quickjs-compile` 已经有 `serialize`/`deserialize`（AOT 用的就是它），
   把这两段在 build 时编成字节码嵌进去是现成的路。
2. **属性缓存的 4096 个 entry 每次 `Interp::new` 都写一遍**（`resize_with`，占启动自耗 8.45%）：
   328 KB 的写。按需分配或缩小都行，但要**先量 `property:monomorphic` 的命中率**再动。
3. 其余是 realm 里每个内建函数/属性各自的分配（`Gc::new`、名字的 `Rc<[u8]>`）。

**这三条都不进 NFR-2 的 14 个用例**（`bench.sh` 在进程内计时，启动被排除），所以 ① ② 的
红与它们是两件事。记在这里是为了下一个接手的人知道：**`qjs` 启动慢 3.8 倍这事是真的，
量过，而且和性能闸门无关。**

#### 指纹 D 续 3：v0.17.49 —— 建 realm 的成本，两条里一条真、一条假

在上一条的建议顺序上做完了前两条。结论不一样，所以分开记。

**第 1 条是真的，也是最大的一块。** `from_async.rs` 与 `async_from_sync.rs` 的那两段
`const SOURCE: &str`（约 700 行 JS）每次建 realm 都跑一遍词法/解析/编译。改法是把源码搬到
`builtins/from_async.js` / `async_from_sync.js`，用 `scripts/gen-builtin-bytecode.py` 在
**build 时**编成 `js_compile::serialize` 的字节码，存进签入的 `builtins/builtin_bytecode.rs`，
启动只 `deserialize`。`Interp::eval_builtin_bytecode` 是这条路，和 `eval_builtin_source` 的
差别只有"谁来解析"。

`scripts/check.sh` 里加了 `gen-builtin-bytecode.py --check`：字节码格式带版本号，编译器一改
签入的 blob 就过期，而**过期的 blob 是运行时的响亮错误**——这条检查把那个运行时错误提前成
build 错误。

| `qjs -e '1+1'`（`taskset -c 2 perf stat -e instructions`） | 改前 | 改后 |
|---|---|---|
| 指令数 | 32.8M | **8.0M** |
| 墙钟（200 次取最小） | 6.5 ms | **1.47 ms** |
| `malloc`（LD_PRELOAD 计数） | 42 000 | **9 663** |

参考实现是 3.2M / 0.76 ms，所以差距从 10× 降到 1.9×。两个套件仍是 23740/23740 与
18351/18351：`Array.fromAsync` 与 async-from-sync 包装器的行为、`name`/`length`、
`Function.prototype.toString` 的 `[native code]` 形式、栈里的 `<builtin>` 帧都没有变，
`builtins.rs` 里那组用例就是钉这个的。

**第 2 条是假的：属性缓存改成按需分配，测不出收益。**

那张 4096 项的表现在在 `Interp::new` 里 `resize_with` 一次。profile 里它是 `qjs -e '1+1'`
的 **11%** 样本，看起来是"328 KB 白写"，于是改成第一次未命中再分配（快路 `get`、慢路
`resize`）。三组对照（每组 9 次取最小指令数，或 12×150 次取墙钟）：

| 形态 | 指令数 | 墙钟中位数 |
|---|---|---|
| 预先分配（原） | **7.94M** | 1.471 ms |
| 按需分配 | 8.01M | 1.474 ms |

按需分配**反而多 1% 指令**、墙钟在噪声内。原因：任何读属性的程序第一次未命中就会把表填满
（`property:monomorphic` 的命中率是 **100.0%**——1999998 次命中 / 1999999 次查表，见下），
所以省下的那次写只发生在"一个属性都不读"的程序上，而代价是快路每次多一个 `Option` 判断。
1.4 ms 的启动里 11% 样本只有几十微秒，**"11% 的 profile"和"11% 的启动时间"在这个尺度上不是
一回事**——这条教训值得单独写下来：短进程的 `perf` 占比会把一切放成可操作的样子。

顺带量了第 2 条动手前的前置问题（`property:monomorphic` 命中率），结论是**缓存本身没有
可捡的命中率**：一百万次 `shape.x + shape.y` 是 1999998/1999999 命中，多态用例也是 100%
（`cached_hit` 的 `own` 候选对同布局的任何接收者成立之后，两个形状共用的是两个不同的
site）。所以属性缓存剩下来的成本在**命中之后的那几步**，不在"命中率"。

**还剩什么**：启动 8.0M 对 3.2M。`qjs -q`（不建 realm）2.3M 对 3.2M 说明那 2.3M 是解释器
加 CLI，比参考便宜；剩下的 5.7M 是 realm 里逐项 `Gc::new` 与名字的 `Rc<[u8]>`（第 3 条），
profile 里已经是长尾（单个符号都在 3% 以下），**没有一处像第 1 条那样值一整块**。


#### 指纹 D 续 4：v0.26.0 —— 「每条记录 2.3×」拆开了：2.1× 指令 × 1.33× IPC，修掉臂体三处出圈调用后是 1.34× 指令 × IPC 0.97

2026-12-16 在 macOS arm64 上做了两个 **模型**（不是引擎，代码与全部数字在
[`docs/spikes/`](../docs/spikes/README.md)）。结论记在这里，因为下一步要在这台（指纹 D）
机器上做：

- **平帧**（一条共享值栈 + `{pc, base}` 帧）：模型里每次调用 **−46.4 ns/call**
  （108.8 → 62.4，−43%）。两个方向不同的消融（一处多池化、一处少池化）各自复现了历史实测
  （参数走缓冲池 **+40%** 对历史 +36%、`stack` 不走缓冲池 **+41%** 对历史 +35%），所以模型
  内的差值可以拿去投影。投影到 `call:recursion`（174 ns/call，0.124×）：**0.17×–0.22×**
  —— **① 的 0.15 地板过、② 不过**。
- **取指/分派形状**：四条假设全是 0 或负收益（单一密集 op 空间 3.90 对 engine 1.94，更慢；
  免检取指 + 帧指针 hoist 3.90 → 3.84，噪声内；match 1→97 条臂 1.00–1.01×；`Frame`
  96→224 字节 0）。唯一确认的收益：`Insn::width()` 的 match 换成记录里的字段，**−0.8 ns/记录**。
- **未归因的 2.3×**：同一条 `dispatch:empty-loop` 循环 —— 真引擎 **4.54 ns/记录**
  （363 ms ÷ 20e6 次 ÷ 4 条记录）、模型 **1.94**、参考实现 **1.56**。模型里没有任何一条
  取指/分派改动能补上这个差，所以它要么在**臂体**（内联进 `execute` 的逐记录工作），要么在
  **模型没建模的那部分逐记录工作**里。**`execute` 的 39.5% 是「分派 + 臂体」，不是裸的
  `match`**（见 `nfr-6-discussion.md` §27）。

**这台机器上的一次测量**（两行）：

```bash
# 同一条循环；看 instructions 与 cycles
perf stat -e instructions,cycles taskset -c 2 ./target/release/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 /tmp/spike-b 2000000
```

- **指令数差** → 「做的事多」（臂体工作 / 溢出）
- **IPC 差** → 「做得慢」（缓存、分支预测）

（`taskset -c 2` 不能省——混合核心上两组计数器会按调度分裂，同一条命令能差 50%，理由见
指纹 D 续 2。`docs/spikes/empty-loop.js` 就是 `dispatch:empty-loop` 的函数体、`n = 20000000`。）

**这一轮做完了这两行。** 三个 runner 各 3 次取中位数（`taskset -c 2` 钉在 P-core），
再减掉**启动开销**：同一份二进制跑 `-e '1+1'`（`qjs` **10.5M** 指令 / 8.4M 周期、参考
**5.3M** / 5.1M）或 `0` 次迭代（模型 **3.0M** / 3.6M），一条记录按 `20000000 迭代 × 4 条
融合记录 = 80,000,000` 条算。要跑的是这四条（前两条就是上面那两行）：

```bash
sh /tmp/measure.sh   # 就是下面四条乘 3 次，取中位数
perf stat -e instructions,cycles taskset -c 2 ./target/release/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 ./oracle/quickjs-master/qjs docs/spikes/empty-loop.js
perf stat -e instructions,cycles taskset -c 2 /tmp/spike-b-engine 20000000
perf stat -e instructions,cycles taskset -c 2 ./target/release/qjs -e '1+1'   # 启动，减掉它
```

（`/tmp/spike-b-engine` 是把 `docs/spikes/b-dispatch-cost.rs` 裁成**单跑 engine** 的那一份
——原版取 best-of-N 并 `black_box`，那是给 ns/记录 用的，给 `perf` 用的必须是同一个循环跑
一遍。）

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎 v0.25.0** | **81.15** | **22.15** | **3.65** | **5.94** |
| 模型 `engine` | 42.36 | 8.68 | 4.86 | 2.32 |
| 参考实现 | 38.86 | 7.96 | 4.85 | 2.14 |

**答案就是那个乘积，而且两半各占一半：**

| | 指令比 | IPC 比 | 周期比（=两者相乘） | 墙钟比 |
|---|---|---|---|---|
| v0.25.0 | 2.09× | 0.75× | 2.78× | 2.77× |
| **本轮之后** | **1.34×** | **0.97×** | **1.39×** | **1.38×** |

「2.3×」既不是纯指令也不是纯 IPC：**指令数是参考的 2.09 倍，同时 IPC 只有它的 0.75 倍**。
这两件事在 `perf report` 的**自耗**里能对上（同一条命令加 `perf record`，改前）：

| 符号 | cycles | instructions |
|---|---|---|
| `<Interp>::execute` | 55.0% | 55.4% |
| `put_loc` | **20.3%** | **26.4%** |
| `read_loc` | **10.9%** | **1.9%** |
| `read_arg` | 4.4% | 16.1% |
| `to_number` | **8.9%** | **0.18%** |

（`taskset -c 2 perf record -q -F 4000 -e cpu_core/cycles/`（或 `cpu_core/instructions/`）
对 `docs/spikes/empty-loop.js` 与「同一段循环跑 10 次」（4.75 s、18K 个样本），两次分符号的
占比差不到 0.5 个百分点。）

**`read_loc` 与 `to_number` 合计 19.8% 的周期、只占 2.0% 的指令**——它们不是「做的事多」，
是每次迭代两次**出圈调用**的代价压在分支/取指上：`read_loc` 每条指令的周期成本是
`execute` 的 5.9 倍（10.9/1.9 对 55.0/55.4）、`to_number` 是 **50 倍**（8.9/0.18）。
`put_loc` 反过来是「做的事多」那一半：26.4% 的指令、20.3% 的周期，`get_loc` + `put_loc`
两次借用、两次 `loc_cell` 查表、一次 `Value::clone`，而且它自己也是一次出圈调用。
**这样「每条记录 2.3×」就分完了：`put_loc`+`read_arg`+`read_loc`+`to_number` 四个符号
合计 44.6% 的指令、44.5% 的周期，其余 55.4% / 55.0% 在 `execute` 里（含内联的臂体）。**

### 改法：三个融合臂不再出圈，也不克隆

只动 `Interp::execute` 的三个臂体（`crates/quickjs-pure/src/interp.rs`），分派形状一条没改
——上一节的四条假设说得很清楚，分派不是杠杆。

1. **`Frame::loc_ref`/`arg_ref`：按引用读槽位。** `LtLocArgJump`（`i < n`，上界是参数）与
   `LtLocImmJump`（上界是立即数）**只做比较**，不需要值，所以未捕获的槽位就是一次数组读、
   零引用计数；只有**捕获变量**（槽位住在 `RefCell` 里）仍走 `read_loc` 的克隆读。改前的
   `read_loc` 每迭代付一次 `Value::clone`（tag 上的跳转表）加一次 drop。
2. **`AddImmLoc` 就地读改写**（`*target = …`），和 `PostIncLoc` 同形：一次借用、一次
   `loc_cell` 查表、没有克隆、没有 `put_loc` 调用。溢出（`checked_add` 为 `None`）仍落到
   `Float`，与慢路径一致；捕获槽位仍回落到慢路径。
3. **`Frame::numbers_lt`：四种数字组合直接比**（`Int/Int`、`Int/Float`、`Float/Int`、
   `Float/Float`），替代两次 `to_number()`。`i32 → f64` 无损，所以直接比 `i32` 与把 `i32`
   转成 `f64` 比是同一个答案；`NaN` 仍让 `<` 为假（`if_false` 的语义是「`<` 不成立就退出」，
   不是 `>=`）——不是数字的值返回 `None`，由慢路径按真实顺序处理。

**第 3 条是量的结果，不是猜的**：只做前两条时，独立脚本的指令数是 **4.08G**、`bench.sh` 的
`dispatch:empty-loop` 是 **287 ms**；加上第 3 条，独立脚本变成 **4.18G**、bench 变成
**253 ms**。原因是**混合组合才是常态**：上界来自 `scriptArgs`、`JSON.parse` 或除法的循环，
计数器是 `Int`、上界是 `Float`——只认 `Int/Int` 会把这种循环的每一次迭代都送回慢路径。两个
方向不同的测量（独立脚本对 bench）一升一降，就是下面那句「布局敏感」，不是矛盾。

**布局不确定性**：`Interp::execute` 是一个巨大的 `match`，往臂体里加代码会重排整块热路径。
续 3 已经写过一次「指令数不变、周期变」，这里同样：同一天里 `dispatch:empty-loop` 的比值在
0.66–0.68 之间摆、独立脚本的指令数随变体在 4.08G–4.18G 之间，**上面每个数字都带这个不确定
度**，记录值按当天最好的一次记。

### 改后（同一天、同一台机器、同一份脚本）

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎（本轮）** | **52.11** | **11.03** | **4.69** | **2.96** |
| 模型 `engine` | 42.37 | 8.68 | 4.86 | 2.33 |
| 参考实现 | 38.85 | 7.95 | 4.86 | 2.15 |

绝对值：`6.502G / 1.780G / 0.4755 s` → **`4.180G / 0.891G / 0.2367 s`**。
`perf report` 的 99.8% 落在 `<Interp>::execute` 一个符号里——三个出圈调用没有了，这也是
核对「改的是不是自己说的那三处」的办法。

**剩下的是纯指令数**：1.34× 指令、IPC 4.69 对 4.86（差 3.5%，在噪声内）。也就是说 ① / ② 的
下一步**不再是「做得慢」**，只是「做的事多」——每 4 条记录还要 208 条指令（参考 155 条）。
参考实现的每迭代 155 条指令做的是 4 条记录的分派、计数器 +1、一次比较与跳转；我们多出来的
53 条里，`Frame` 的两次 `frames.last()`、`code.loc_cell.get(slot)` 的边界检查、`Value` 16
字节的装载是最先要数的（**还没有数，别当成结论**）。

### 这一轮的记录值

`bench.sh --assert`（`BENCH_REPEAT=3`，`--assert` 读的是下面末尾那张带机器键的表）：
`dispatch:empty-loop` **249 ms 对参考 171 ms = 0.68×**，旧记录 0.38×。同一份代码换个迭代
计数能摆到 0.66–0.68，所以按当天的 0.68 记。**`string:concat` 的 0.73 与 `call:recursion` 的
0.12 不抬记录值**：前者在 0.61–0.73 之间随参考侧抖动（参考绝对值只有 53 ms），后者只有 108
次迭代（参考 71 ms），抬上去会让 `--assert` 隔几次就报一次 REGRESSED——本文档早先为
`call:recursion` 定的就是「按实测下限记」的口径。

#### 指纹 D 续 5：v0.26.0 本机基线（`BENCH_SCALE=1 BENCH_REPEAT=3`，2026-12-16）

工具链同前（rustc 1.100.1、参考用上游 `-O2` 无 LTO）。**最后一列是记录值，取「上一轮记录」
与「今天实测」中较高者**——③ 的判据是「不得低于本机曾经达到过的最好成绩」，判据不下调；
低于旧记录的行是本轮没修的缺口，不是新的基线。

| 用例 | 上一轮记录 | 今天(ms) | 参考(ms) | 今天/参考 | 记录值 |
|---|---|---|---|---|---|
| dispatch:empty-loop | 0.38 | **249** | 171 | 0.68 | **0.68** |
| dispatch:arith | 0.16 | **740** | 129 | 0.17 | **0.17** |
| property:monomorphic | 0.16 | **446** | 78 | 0.17 | **0.17** |
| property:polymorphic | 0.14 | **722** | 111 | 0.15 | **0.15** |
| property:method-call | 0.14 | **511** | 72 | 0.14 | **0.14** |
| global:read | 0.18 | **310** | 63 | 0.20 | **0.20** |
| global:write | 0.14 | **468** | 61 | 0.13 | **0.14** |
| array:indexed | 0.17 | **397** | 68 | 0.17 | **0.17** |
| array:push | 0.20 | **346** | 65 | 0.18 | **0.20** |
| array:map | 0.17 | **715** | 121 | 0.16 | **0.17** |
| call:recursion | 0.10 | **547** | 71 | 0.12 | **0.10** |
| call:loop | 0.15 | **563** | 94 | 0.16 | **0.16** |
| string:concat | 0.64 | **72** | 53 | 0.73 | **0.64** |
| object:allocate | 0.30 | **336** | 103 | 0.30 | **0.30** |

`call:loop` 的 0.16 是「重复到 50 ms 再相加」口径（`563 ms` 是 400 万次迭代合计，参考 94 ms
是同一口径，比值可比、绝对值与上一轮的单次值不可比）；`string:concat` 同理（80 万次合计）。

仍有 **3 条**在 0.15× 地板下：`call:recursion` 0.12（本机一直记 0.10）、`property:method-call`
0.14、`global:write` 0.13。判据照旧不下调；`call:recursion` 的 0.12 到 0.17–0.22 要的是平帧
（续 4 的 spike A），不是这一层。

#### 指纹 D 续 6：v0.27.0 —— 208 条指令数清了，「槽位是否被捕获」搬到编译期，52.11 → 41.61

续 4/续 5 留了一句「每 4 条记录 208 条指令，比参考多 53 条，**还没有数**」。这一轮先把它数完，
再动手。

**怎么数的。** `perf stat` 只给总数（52.11 条/记录 = **208.4 条/迭代**），`perf annotate` 的
样本有 skid——分支指令的样本被抬高（`0x314896 jne` 3.31% 而它的真值约 1/200 = 0.5%），所以
**样本质量不能验指令数**，只能做静态 trace：用带调试信息的构建
（`CARGO_TARGET_DIR=/tmp/tdbg2 RUSTFLAGS="-C debuginfo=1" cargo build --release -p quickjs-cli`）
采 `cpu_core/instructions/`，`perf annotate --stdio -l` 拿到 `execute` 里循环的逐指令行号，
再按 `docs/spikes/empty-loop.js` 的回路静态走一遍——`LtLocArgJump` 不跳、
`AddImmLoc`/`PostIncLoc` 顺序、`Goto` **走 `je` 进已检查入口**（它没有循环尾），每条指令
记一次。静态得 **208 条/迭代 = 52.0 条/记录**，与 `perf stat` 的 52.11 对得上（差 0.2% 是
循环外的固定成本），所以后面按桶分的话可以当真。

改前（v0.26.0，**208 条/迭代**）：

| 桶 | 指令/迭代 | 指令/记录 |
|---|---|---|
| 取指 + 主 `match` 分派 + 二级 group 分派（每迭代 1 次，`Goto`） | 58 | 14.5 |
| 循环界检查 + pc 推进 | 12 | 3.0 |
| 帧解析（`frames.last()`、`imul $0xe0`、`frame.code` 有效性） | 33 | 8.25 |
| 槽位解析与边界检查（**捕获表查表** + `locals`/`args` 边界） | 47 | 11.75 |
| 值 tag 解码 | 8 | 2.0 |
| 立即数解码 | 2 | 0.5 |
| 真正的工作（计数器 +1、比较、跳转） | 48 | 12.0 |

**最大的两块都不是「真正的工作」**：分派 58 条（27.9%）与槽位解析 47 条（22.6%），后者里
**捕获表那三项（`loc_cell.get(slot)` 的边界检查、装载、`-1` 哨兵比较）每个被碰的槽位 5 条**
——而它的答案（这个槽位住不住在 `RefCell` 里）是**编译期就定了的**，每迭代问三次。

### 改法：融合记录只覆盖**未捕获**的槽位

`crates/quickjs-pure/src/insn.rs` + `interp.rs`，两处一起改：

1. **预解码知道捕获表了**：`predecode_with_capture(code, loc_cell, arg_cell)`（`predecode`
   保留为「全部按 plain」的入口，只有测试用；引擎只在 `CompiledCode::new` 里调前者）。
2. **融合拒绝捕获槽位**：`fuse`/`fused_at` 的八个模式每个都加 `plain_slot(...)` 判断——局部
   槽位查 `loc_cell`、参数槽位查 `arg_cell`，**表项必须是 `-1`** 才融合。表里没有这一项
   （只有字节码损坏才会出现）也算作「不 plain」，于是损坏的流仍然走未融合的普通指令。
3. **臂体不再查表**：`Frame::loc_ref`/`arg_ref` 换成 `plain_loc`/`plain_loc_mut`/`plain_arg`
   ——直接 `locals.get(slot)`，**没有捕获表装载、没有哨兵比较**；契约由 `debug_assert!`
   守着（debug 构建里每次读都核一遍表项是 `-1`，两个主套件与 `cargo test` 都在这个断言下跑过）。
   四条臂里原本「捕获槽位就回落 `read_loc` 克隆读」的分支随之删掉——现在 `None` 只剩
   「槽位越界」（损坏的字节码），与改前那条回落路径的答案一样（`undefined` → 比较不成立）。

**代价说清楚**：被闭包捕获的循环变量不再融合，那条循环回到「一条记录一次分派」，正确但慢。
这是有意的取舍——捕获槽位的值住在 `RefCell` 里，按引用读它**就是**一次克隆，改前走的就是
那条慢路径，所以没有回归；换来的是**所有**未捕获槽位的融合记录不再问捕获表。三条新测试钉住
这个契约：`a_captured_loop_counter_does_not_fuse`、`the_same_loop_fuses_when_nothing_is_captured`、
以及 `every_fused_record_names_only_plain_slots`（六种循环形状，逐条断言**每一条融合记录的
每一个槽位**在表里都是 `-1`——将来加模式时它是第一道闸门）。

### 改后：**166 条/迭代 = 41.5 条/记录**（同一份脚本、同一天）

| 桶 | 指令/迭代 | 指令/记录 | 占比 |
|---|---|---|---|
| 取指 + 主分派 + 二级分派 | 50 | 12.5 | 30.1% |
| 循环尾（jump table 基址重装也在这里） | 15 | 3.75 | 9.0% |
| 帧解析（`frames.len`/test/`je`/ptr/`imul`/`leaq`） | 23 | 5.75 | 13.9% |
| 槽位边界 + 地址算术 + 操作数解包 | 31 | 7.75 | 18.7% |
| tag 解码 | 12 | 3.0 | 7.2% |
| 真正的工作 | 35 | 8.75 | 21.1% |

166 = 41.5 条/记录，与 `perf stat` 的 **41.61** 对得上。逐桶变化（两次分桶的边界不完全一样，
所以看合计而不是逐行相减）：槽位检查 **47 → 31**（捕获表三项全没了，剩下的是
`locals`/`args` 的边界检查与地址算术）、帧解析 **33 → 23**（`frame.code` 的有效性检查整体
消失）、真正的工作 **48 → 35**（CSE 消掉了重复的栈暂存）、分派 **58 → 50**、tag 解码
8 → 12（重分布）、循环尾 12 → 15（jump table 基址的重装移进尾部）。
**合计 −42 条/迭代 = −10.5 条/记录**，与 `perf stat` 的 52.11 → 41.61 一致。

`perf report`（`-e cpu_core/instructions/`，`taskset -c 2`）**99.87%** 仍落在一个符号
`<Interp>::execute` 里，所以改的确实是那三处，没有引入新的出圈调用。

### `perf stat`：**1.34× → 1.07× 指令**，周期 1.39× → 1.09×

同一条量法（`taskset -c 2`、3 次取中位数、减 `-e '1+1'` 的启动、8000 万条记录）：

| runner | 指令/记录 | 周期/记录 | IPC | ns/记录 |
|---|---|---|---|---|
| **真引擎 v0.27.0** | **41.61** | **8.68** | **4.80** | **2.29** |
| 模型 `engine` | 42.36 | 8.68 | 4.88 | 2.30 |
| 参考实现 | 38.86 | 7.97 | 4.88 | 2.11 |

| | 指令比 | IPC 比 | 周期比 | 墙钟比 |
|---|---|---|---|---|
| v0.25.0 | 2.09× | 0.75× | 2.78× | 2.77× |
| v0.26.0 | 1.34× | 0.97× | 1.39× | 1.38× |
| **v0.27.0** | **1.07×** | **0.98×** | **1.09×** | **1.09×** |

绝对值 `3.329G / 0.694G / 0.1835 s`（参考 `3.109G / 0.637G / 0.1684 s`）。**指令数是这
一轮的全部收益**：每迭代 166 对参考的 155，周期与墙钟跟着指令同比例下来（1.39× → 1.09×）。

**一处必须写下来的坑：版本号本身会改布局。** 同一份源码、同一个 rustc，把 `Cargo.toml` 的
`version = "0.26.0"` 改成 `"0.27.0"`（发布必须改），`perf stat` 的**指令数一条不变**
（3.339G），**周期从 630M 变成 702M、墙钟 0.1678 → 0.1876 s（−12%）**。原因是 cargo 把包的
版本算进 crate metadata 的哈希，符号哈希跟着变，链接后的布局跟着变：`<Interp>::execute` 的
入口地址从 `0x312cf0` 变成 `0x312f20`（一个 `mod 64` 为 48、一个为 32），热循环的取指对齐
就换了。这不是这一轮的代码造成的，也不是噪声——两个版本各建了两次（不同 `CARGO_TARGET_DIR`）
都复现。**所以本轮记录的数字是发布树（0.27.0）的**：IPC 4.80 对参考 4.88（0.98×），
`bench.sh --assert` 的 `dispatch:empty-loop` 是 **0.87–0.90×**（190–192 ms 对参考 167–171 ms），
记录值按发布树当天最好的一次记 **0.90**。改版本号前那棵树上量到的是 5.35 IPC / 0.1678 s /
bench 1.01–1.04×——**那是布局的运气，不能记进基线**（记了 `--assert` 就会在发布树上红）。
下一轮如果要做取指对齐（LLVM 的 block/function 对齐选项），那是另一件事，而且要先量它会不会
把别的用例弄慢。

### 还剩什么（166 条拆开）

**分派 + 循环尾 65 条（39.2%）**——续 4 的四条假设已经说明它不是杠杆（换分派形状全零），
而且 1.07× 里只剩 11 条/迭代的差，动这里最多换回十几条。
**帧解析 23 条（13.9%）**：每臂一次 `frames.last_mut()`（`Vec::len` + 空检查 + 指针）加
`imul $0xe0` 算帧步长——**平帧**（一条共享值栈 + `{pc, base}` 帧）把这两块一起换掉。
**槽位边界 + 地址算术 31 条（18.7%）**：`locals.get(slot)` 的边界检查有 3 处是
`Vec`/`slice` 的空指针检查（`testq %rdx,%rdx; je`），要消掉得用 `get_unchecked`——`interp.rs`
在 `check-unsafe.sh` 的白名单里，但 §26 已经量过「操作数栈免检 0–2%、在 `call:recursion` 上是 0」，
依据不足，**不开**。
**真正的工作 35 条（21.1%）**：其中 12 条是 `Value` 的 tag 解码（16 字节 enum），要动表示层。

**所以下一刀仍是平帧**，证据没变而且现在更完整：`call:recursion` **0.10–0.12×** 是 ① 唯一
还差一条的用例（模型里 −46.4 ns/call，投影 **0.17–0.22×**，过 0.15 地板）；`dispatch:empty-loop`
已经不需要它了，但 `call:loop` 0.17、`property:method-call` 0.14 这些**每次调用都要付帧步长**
的用例都要它。

#### 指纹 D 续 7：v0.27.0 本机基线（`BENCH_SCALE=1 BENCH_REPEAT=3`，2026-12-16）

工具链同前（rustc 1.100.1、参考用上游 `-O2` 无 LTO）。**最后一列是记录值，取「上一轮记录」
与「今天实测」中较高者**——③ 的判据是「不得低于本机曾经达到过的最好成绩」，判据不下调。
**这张表量的是发布树（`version = "0.27.0"`）**，见上一节那条「版本号本身会改布局」。

| 用例 | 上一轮记录 | 今天(ms) | 参考(ms) | 今天/参考 | 记录值 |
|---|---|---|---|---|---|
| dispatch:empty-loop | 0.68 | **191** | 170 | 0.89 | **0.90** |
| dispatch:arith | 0.17 | **734** | 130 | 0.17 | **0.17** |
| property:monomorphic | 0.17 | **454** | 78 | 0.17 | **0.17** |
| property:polymorphic | 0.15 | **738** | 112 | 0.15 | **0.15** |
| property:method-call | 0.14 | **498** | 73 | 0.14 | **0.14** |
| global:read | 0.20 | **300** | 64 | 0.21 | **0.20** |
| global:write | 0.14 | **462** | 59 | 0.12 | **0.14** |
| array:indexed | 0.17 | **387** | 68 | 0.17 | **0.17** |
| array:push | 0.20 | **342** | 63 | 0.18 | **0.20** |
| array:map | 0.17 | **714** | 119 | 0.16 | **0.17** |
| call:recursion | 0.10 | **550** | 55 | 0.10 | **0.10** |
| call:loop | 0.16 | **563** | 92 | 0.16 | **0.16** |
| string:concat | 0.64 | **98** | 83 | 0.84 | **0.64** |
| object:allocate | 0.30 | **335** | 104 | 0.31 | **0.30** |

`dispatch:empty-loop` 那一行：整轮 `--assert` 印的是 191 ms / 0.89，随后单独重跑四次是
0.89 / 0.90 / 0.88 / 0.87，所以记录值按当天最好的一次记 **0.90**（`--assert` 的容差是 15%，
跑在 0.87–0.90 的这一行离 0.90×0.85 = 0.765 还很远）。**只有这一行抬记录值**（0.68 → 0.90）：
它是这一轮唯一动过的用例。`global:read` 的 0.21、`array:indexed` 的 0.17（与记录同）、
`call:loop` 0.16、`object:allocate` 0.31 都在噪声里（这些路径一行没动），`string:concat` 的
0.84 与 `call:recursion` 的 0.10 照续 4/续 5 的口径（参考侧绝对值太小 / 只有 108 次迭代）
**不抬**。

仍有 **3 条**在 0.15× 地板下：`call:recursion` 0.10、`property:method-call` 0.14、
`global:write` 0.12（记录值 0.14，今天 0.12 在 15% 容差内）。② 的门槛随最快那条从 0.34 抬到
**0.45**（最慢仍是 0.10）——② 是相对判据，只能由「抬最慢那条」来关，也就是平帧。

<!-- nfr2-baseline Linux-x86_64 -->
<!-- 2026-12-21：v0.29.2 实测。① 的地板按要求从 0.15× 调到 0.10×；最后一列仍是当前记录值（沿用续 7）。 -->

#### 指纹 D 续 8：v0.29.2 本机基线（`BENCH_SCALE=1 BENCH_REPEAT=1`，2026-12-21）

`cargo build --release --offline -q -p quickjs-cli --bin qjs` 之后跑
`./scripts/bench.sh --assert`。**① 的地板从 0.15× 调到 0.10×**（用户 2026-12-21 的决定；
② 的离散度判据与 ③ 的回归判据不变，④ 的阶段目标仍是 0.15× → 0.25× → 0.5×）。最后一列
保留续 7 的记录值，本次没有抬任何一行的记录值（`--assert` 的 15% 容差内没有回归）。

| 用例 | 今天(ms) | 参考(ms) | 今天/参考 | 记录值 |
|---|---|---|---|---|
| dispatch:empty-loop | **192** | 169 | 0.88 | **0.90** |
| dispatch:arith | **741** | 134 | 0.18 | **0.17** |
| property:monomorphic | **453** | 81 | 0.17 | **0.17** |
| property:polymorphic | **728** | 116 | 0.15 | **0.15** |
| property:method-call | **518** | 72 | 0.13 | **0.14** |
| global:read | **304** | 65 | 0.21 | **0.20** |
| global:write | **465** | 61 | 0.13 | **0.14** |
| array:indexed | **395** | 76 | 0.19 | **0.17** |
| array:push | **348** | 69 | 0.19 | **0.20** |
| array:map | **704** | 119 | 0.16 | **0.17** |
| call:recursion | **552** | 66 | 0.11 | **0.10** |
| call:loop | **558** | 103 | 0.18 | **0.16** |
| string:concat | **90** | 54 | 0.60 | **0.64** |
| object:allocate | **344** | 103 | 0.29 | **0.30** |

本次 `--assert` 的三条判据输出：

```
every case is at or above the 0.10x floor (NFR-2 1)
spread: slowest call:recursion at 0.11x, fastest dispatch:empty-loop at 0.88x (NFR-2 2)
the slowest case is under half the fastest — the spread rule fails (NFR-2 2)
no case fell below its recorded value (NFR-2 3)
```

所以 **① 在 0.10× 地板下 14/14 达标**（最慢 `call:recursion` 0.11×，`property:method-call`
0.13、`global:write` 0.13 也都过线）；**② 仍失败**（最慢 0.11 对最快 0.88，门槛 0.44）；
**③ 通过**；**④ 的 0.15× 阶段目标仍未过**（上述三条均低于 0.15）。下一步仍是平帧。

同一天第二次 `./scripts/bench.sh --assert`（`BENCH_SCALE=1 BENCH_REPEAT=1`）的抖动也记下来：
`dispatch:empty-loop` 0.79×、`call:recursion` 0.13×、`property:method-call` 0.14×、
`global:write` 0.13×、`string:concat` 0.79×；同样是 ① 14/14 达标、③ 通过，② 失败
（最慢 0.13 对最快 0.79，门槛 0.395）。这三次低于 0.15× 的用例在 0.11–0.14 间抖动，
所以结论以「0.10× 地板 14/14、② 仍失败」为准，不把单次数值当基线抬。

<!-- nfr2-baseline Linux-x86_64 -->
<!-- 2026-12-21：v0.29.6 实测（M17 平帧）；记录值按上一轮与今天取较高者更新。 -->
#### 指纹 D 续 9：v0.29.6 本机基线（`BENCH_REPEAT=3`，2026-12-21）

`cargo build --release --offline -q -p quickjs-cli --bin qjs` 之后跑
`BENCH_REPEAT=3 ./scripts/bench.sh --assert`。这是 M17 平帧落地后的发布树；前四列是今天实测，最后一列的记录值按「上一轮记录与今天实测取较高者」更新。平帧去掉普通调用
的三次值缓冲分配并缩小 `Frame`，`call:recursion` 与 `property:method-call` 都进入 0.15×
以上，但 `global:write` 仍停在 0.14×。

| 用例 | 今天(ms) | 参考(ms) | 参考/我们 | 记录值 |
|---|---|---|---|---|
| dispatch:empty-loop | **182** | 169 | 0.92 | **0.92** |
| dispatch:arith | **800** | 130 | 0.16 | **0.17** |
| property:monomorphic | **415** | 81 | 0.19 | **0.19** |
| property:polymorphic | **730** | 113 | 0.15 | **0.15** |
| property:method-call | **444** | 72 | 0.16 | **0.16** |
| global:read | **285** | 63 | 0.22 | **0.22** |
| global:write | **432** | 62 | 0.14 | **0.14** |
| array:indexed | **414** | 69 | 0.16 | **0.17** |
| array:push | **335** | 64 | 0.19 | **0.20** |
| array:map | **670** | 121 | 0.18 | **0.18** |
| call:recursion | **350** | 73 | 0.20 | **0.20** |
| call:loop | **230** | 51 | 0.22 | **0.22** |
| string:concat | **108** | 83 | 0.76 | **0.76** |
| object:allocate | **302** | 106 | 0.35 | **0.35** |

**① 14/14 达标**；**② 已于 2026-12-21 放弃**（原判据的最慢 0.14、最快 0.92 仍由
`bench.sh` 打印作诊断）；**③ 通过**；**④ 0.15× 阶段目标只差 `global:write` 一条**——
`call:recursion` 0.20×、`property:method-call` 0.16× 已过线，`global:write` 0.14× 未过。
