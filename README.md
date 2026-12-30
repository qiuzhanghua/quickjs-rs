# quickjs-rs

用**纯 Rust** 重写 [bellard/quickjs](https://github.com/bellard/quickjs)（基线**钉在提交** `3d5e064`、`VERSION = 2026-06-04`，见 [`scripts/oracle-pin.txt`](scripts/oracle-pin.txt)），
目标：不依赖 C 代码即可构建，功能/语义等价，可替换现有 quickjs 使用场景（嵌入式脚本、CLI 解释器、AOT 编译）。

- 📄 需求分析：[`docs/requirements.md`](docs/requirements.md)（v1.0；范围与 API 已于 2026-12-23 冻结）
- 🔁 接手/换机器：[`handoff.md`](handoff.md)（开箱步骤 + 已知的坑 + 文件索引，**唯一一份**）；
  本仓库**直接提交 `main`、不用 PR**，门禁 `scripts/check.sh` 就是评审环节
- 🧭 M9 的拆解与验收：[`docs/m9-plan.md`](docs/m9-plan.md)（`std`/`os` + 事件循环 + CLI/REPL，已完成）
- 🗺️ M10 的拆解与验收：[`docs/m10-plan.md`](docs/m10-plan.md)（私有类元素 + test262 尺子，
  已完成；早期错误收口是持续性的长尾，见其 §5）
- 🤝 **兼容性与 1.0**：[`docs/compatibility.md`](docs/compatibility.md)（API 已冻结；1.0.0 与 1.0.1 已发布并完成验证，条件 5 已关闭；哪些 crate 进 1.0、Rust API 与 C ABI 各自承诺什么、明确不承诺什么、兼容目标钉在哪个提交）
- 🔒 M12 的拆解：[`docs/m12-plan.md`](docs/m12-plan.md)（资源限制已完成；性能为何单列，§4）
- 🧩 P2 的拆解与验收：[`docs/p2-plan.md`](docs/p2-plan.md)（`test/staging` 的 parity gap 按失败签名分 C1–C7；C1–C7 已分别在 v0.29.7、v0.29.8、v0.29.9、v0.29.10、v0.29.11、v0.29.12、v0.29.14 完成，v0.29.14 后 parity gap 清零）
- 🛡️ P3 的拆解与验收：[`docs/p3-plan.md`](docs/p3-plan.md)（稳定性、panic 边界与 fuzz：S1 Rust 宿主回调 / 解析器，S2 C ABI，S3 执行期与资源压力；S1 在 v0.29.15、S2 在 v0.29.16、S3 在 v0.29.17 完成）
- 🎯 P4 的拆解与验收：[`docs/p4-plan.md`](docs/p4-plan.md)（NFR-2 的 0.15× 收口；S1 在 v0.29.18 完成，S2 对 11 条低于 0.25× 的用例做成本测量，v0.29.19 判定 no-go、S3 未授权；NFR-2 ③ 于 2026-12-23 正式豁免为 1.0 门禁，仅作诊断）
- 🧱 P5 的拆解与记录：[`docs/p5-plan.md`](docs/p5-plan.md)（S0 是 1.0.0 发布门，已完成；S1.1–S1.3 随 v1.0.2 发布；S1.4 `Gc::try_new`、S2 大索引数组溢出存储、S3 可选 feature clippy 矩阵与 `Interp::execute` 体积门禁、S4 test262 重钉试跑与 7 条真失败修复均随 **v1.1.0** 发布（不换 pin）；S1 清单见 [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md)）

> **1.0 状态（2026-12-23）**：API 已冻结（1.0.0 时的基线 4194 个 promised items；S1.4 按
> 单独批准的提案新增 `Gc::try_new` / `GcAllocError`，现为 4197 promised / 1243 internal，见
> [`docs/compatibility.md`](docs/compatibility.md)），**1.0.0 已发布并完成验证，1.0.1
> 文档修正 patch 也已发布并验证**：annotated tag `v1.0.0`、`v1.0.1`，GitHub release、七个
> crate 的 1.0.1 与干净安装冒烟均已核实，条件 5 于 2026-12-23 关闭；1.0.1 不改引擎、公开
> API 或 C ABI。NFR-2 ③ 正式豁免为 1.0 门禁，仅作诊断——它仍未通过，失败记录不改写。

> **本页所有 test262 数字的口径。** 两个套件分开报、从不相加：
>
> | 套件 | 覆盖 | 可运行通过 |
> |---|---|---|
> | `test/built-ins` | 标准库 | **18497/18506（99.95%）** |
> | `test/language` | 语言本身（解析、作用域、闭包、类、`async`） | **23893/23895（99.99%）** |
>
> 上面是换 pin 后（test262 `3bdf15a6`，2026-12-29）的数字；换 pin 前（`380d42b7`）是
> 18406/18406 与 23740/23740。这 9 条与 2 条可运行失败都在新 pin 带来的新文件里，参考实现
> 同一条上也失败（逐条见 [`docs/test262-status.md`](docs/test262-status.md) §4.73）。
>
> 下面每一条历史记录里的「全量 test262」都指 **`test/built-ins`**，不是两个套件之和。
> 这一版之前只跑 `built-ins` 却把结论写成「全量」，`test/language` 的 24115 个文件一个都
> 没跑过 —— 数字没算错，口径错了，所以那段 100% 读起来像语言也实现了。实测是 93.1%，
> v0.17.18 之后 94.9%，v0.18.1 起两个套件的可运行集都是 0 失败。两张表都由
> [`docs/capability-report.md`](docs/capability-report.md) 生成。
- 📌 **v1.1.1**（patch，**换 test262 pin 版**）—— **test262 pin 换到 `3bdf15a6`、基线重录，并修掉新 pin 暴露的 29 条失败。**
  没有公开 API 增量：promised 仍 4197、C ABI 仍 223 个导出，新增的 13 项全是
  `#[doc(hidden)]` 内部助手（internal 1230 → **1243**），所以取 patch 而不是 minor。
  换 pin 本身不动引擎、跳过判据一条没动：`test/built-ins` **18497/18506**、
  `test/language` **23893/23895**（换 pin 前是 18406/18406 与 23740/23740，逐用例
  **0 回退**）；11 条可运行失败全在新 pin 的新文件里，参考实现 `oracle/quickjs-master/qjs`
  同一条上同样失败（8 条 `RegExp/buffer-boundaries`、1 条
  `Array/prototype/sort/precise-length-1-no-access.js`、2 条
  `language/statements/continue/labeled-continue-label-set*.js`）。两份基线 gz 以 `mtime=0`
  重压并把首行写成 `# test262 3bdf15a6e2`；`docs/capability-report.md` 与五个 crate README
  重新生成（百分比改为两位小数，一位会把 18497/18506 印成 100.0%）。
  随后修掉 pin 带来的 **15 条 `intl402` 失败**（`[[BoundFormat]]` 缓存、IXDTF 字符串路径
  拒绝 `islamic` 标注、`ZonedDateTime.equals` 对四个 split legacy zone 按名字比较、
  `PluralRules`/`NumberFormat` 的精确十进制 `ToIntlMathematicalValue`）：
  `intl402` **3416/3425**（`intl402/Temporal` **2071/2071**），余 9 条是 ICU4X 缺的 CLDR 数据；
  以及 **14 条 `built-ins/Temporal` 失败**（`PlainTime` 的日期歧义按文法复核、`Duration.from`
  拒绝超 `i64::MAX` 分量与重复设计符、属性袋缺必需字段先抛 `TypeError`）：
  `built-ins/Temporal` **4617/4628**，实验模式 `built-ins` **23122/23142**，余 11 条是
  参考实现同败的非法 IANA 标注 `[Bad/IANA/00]`。不进基线的 `staging` **1348/1384**
  （parity gap 0）与 `language`/`built-ins` 之外的口径逐条见
  [`docs/test262-status.md`](docs/test262-status.md) §4.73–§4.75。发布链验证记录见
  [`handoff.md`](handoff.md)。
- 📌 **v1.1.0**（minor，**P5 收尾版**）—— **新增 `Gc::try_new` / `GcAllocError`，大索引数组改走溢出表，两个工程门禁与 7 条 test262 真失败修复。**
  `js_gc::Gc::try_new(heap, value) -> Result<Gc<T>, GcAllocError>` 与 `#[non_exhaustive] enum
  GcAllocError { BoxAllocation, HeapRegistry }` 按 [`docs/api-proposal-gc-try-new.md`](docs/api-proposal-gc-try-new.md)
  落地；引擎里的对象盒构造走隐藏的 `try_*` 构造点，分配失败是可 catch 的
  `InternalError: out of memory`；`Gc::new` 签名不变。promised API 4194 → **4197**、internal
  1180 → **1230**，已承诺项一项未删改（所以本版取 minor），C ABI 的 223 个导出不变；`Gc::new`
  与 C11/C12 仍是 [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md) 列出的保留
  abort 边界。`>= ARRAY_ELEMENT_LIMIT` 的数组索引存进 `ObjectData.overflow` 并按条目计入 heap，
  纳入 `--memory-limit`。门禁新增 `intl`/`temporal`/`intl,temporal` 三个 clippy 组合与
  `scripts/execute-size.py` 的 +2% 符号字节门禁。test262 重钉试跑决定**不换 pin**（仍是
  `380d42b7`），试跑发现的 7 条真失败已修；默认 `built-ins` 18406/18406、`language` 23740/23740、
  `staging` 1348/1384（parity gap 0）、`intl402` 3386/3394 逐用例不变。发布链验证记录见
  [`handoff.md`](handoff.md)。
- 📌 **v1.0.2**（patch，**分配失败边界版**）—— **P5 S1.3 把脚本可放大的系统性分配改成可 catch 的 `InternalError`。**
  C2 稠密数组、C3 属性表、C4 `Map`/`Set`、C5 字符串、C6 解析、C7 编译、C8 RegExp、
  C9 批量临时数组、C10 调用帧/参数的分配失败不再是宿主 abort；生效范围与保留边界
  （C1 `Gc::new`、C11/C12）见 [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md)。
  公开 API 4194 promised 不变、C ABI 223 个导出不变、test262 数字不变（内部项
  1125→1180）。S1 整批验收通过：默认 `built-ins` 18406/18406、`language` 23740/23740
  逐用例 +0/−0，`staging` 1348/1384（parity gap 0），feature 全开 + `--experimental` 的
  `built-ins` 23040/23040、`staging` 1350/1387、`intl402` 3386/3394 均无新增差异；bench
  ① 14/14 至少 0.10×（最慢 `call:recursion` 0.14×），③ 仍 exit 4（2 条低于记录值，已豁免、
  仅作诊断）。发布链验证记录见 [`handoff.md`](handoff.md)。
- 📌 **v1.0.1**（patch，**已发布 2026-12-23**）—— **1.0.1 把 1.0.0 之后的文档更正装进发布包。**
  1.0 的公开 API、C ABI、引擎语义与 test262 数字均不变；修正 crate README 的 1.0 状态、
  安装示例与 1.0.0 验收记录中的 bench 表述：① 14/14 至少 0.10×、最慢
  `property:polymorphic` 0.14×，③ 仍 exit 4（2 条低于记录值，已豁免、仅作诊断）。
  1.0.0 的 tag 与已发布包内旧文档不可修改，本 patch 不移动它；crates.io 上的 `1.0.1`
  起已携带更正的 README。发布链验证记录见 [`handoff.md`](handoff.md)。
- 📌 **v1.0.0**（major，**已发布 2026-12-23**）—— **1.0 API 冻结后的第一个稳定版。** 冻结基线仍是
  `docs/api-surface.txt` 的 **4194 个 promised items**（1180 个内部项），没有删除、改名或
  收紧任何承诺；C ABI 的 223 个 `extern "C"` 导出不变。1.0 的五项关闭条件中，API 冻结、
  NFR-2 ③ 正式豁免（**仍未通过，失败记录保留**）、`Date.prototype.toTemporalInstant`
  与 scope exclusions 已关闭，发布链由本版执行并已完成验证；annotated tag `v1.0.0`、
  GitHub release、七个 crate 的 1.0.0 与干净安装冒烟均已核实，条件 5 于 2026-12-23 关闭。
  `Date.prototype.toTemporalInstant` 仅在 `temporal` feature + `--experimental` 可见，
  新增 8 个通过的 test262 用例，没有新增 Rust 公开 API。默认 `built-ins`
  **18406/18406**、`language` **23740/23740**、`staging` **1348/1384**；feature 全开 +
  `--experimental` 时 `built-ins` **23040/23040**、`staging` **1350/1387**（37 fail：
  36 wrong + 1 hang；100 skip）、`intl402` **3386/3394**（8 条已知 CLDR 数据缺口）。
  最终 bench ① 14/14 至少 0.10×（最慢 `property:polymorphic` 0.14×），③ 仍为 exit 4
  （2 条低于记录值，已豁免、仅作诊断）。**本批没有放宽任何 skip/分母，也没有改 API 基线。**
- 📌 **v0.29.19**（patch）—— **P4 S2：11 条低于 0.25× 的成本测量完成，判定 no-go，S3 未授权。**
  逐用例记录指令/周期/IPC、分配/释放、records、profile 自耗与共享成本桶，并按源码行映射
  汇总；数据在 [`docs/s2-cost.tsv`](docs/s2-cost.tsv)、[`docs/s2-buckets.tsv`](docs/s2-buckets.tsv)，
  方法与判定在 [`docs/p4-plan.md`](docs/p4-plan.md)。即使清空全部可归因的非 dispatch 桶，
  `dispatch:arith` / `property:polymorphic` / `array:indexed` 仍分别只有 0.181 / 0.238 / 0.211；
  其余单桶候选要清掉 57%–81% 的桶，且没有可校准的共享机制。**没有引擎改动**；
  `0.25×` 仍为 3/14，14/14 ≥0.15 不变。本机 `bench.sh --assert` 的 ③ 未通过（exit 4，
  最后一次完整运行 3 条低于记录基线）；这是记录基线在当前机器状态/链接布局下不可复现，
  不写成无回退，详见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.29.19 验收。**2026-12-23 决定：
  ③ 正式豁免为 1.0 门禁，仅作诊断；失败记录保留，1.0.0 尚未发布。**
- 📌 **v0.29.18**（patch）—— **P4 S1：`global:write` 收口，NFR-2 的 0.15× 阶段完成。**
  `put_global` 改为借用代码对象里固定不变的全局名，不再每次写入都克隆 `String`、
  对普通 `var` 也不再查 `lexical_consts`；在没有 `with`/`eval` 环境时先走纯净全局写缓存，
  缓存未命中仍回落完整路径。`global:write` 428 → 330 ms、**0.14× → 0.20×**，
  14/14 达到 0.15×（最慢 0.15×），③ 无回退。`./scripts/check.sh` exit 0；
  `test/built-ins`、`test/language`、`test/staging` 逐用例 +0/−0，`intl402` 无变化。
  0.25× 仍是 3/14，剩余 11 条的测量见 [`docs/p4-plan.md`](docs/p4-plan.md)。
- 📌 **v0.29.17**（patch）—— **P3 S3：执行期与资源压力 fuzz，P3 完成。** 默认
  `cargo test` 跑确定性 `runtime_fuzz`（30 个压力片段 + 96 个种子变异 case，内存/栈/
  interrupt 预算）；新增可选 `scripts/fuzz-execute.py`，本轮 1,000 case 0 finding。
  修复生成器/async 原生栈递归、GC 深链递归释放、ArrayBuffer/TypedArray 长度与记账、
  bjson 反序列化 OOM；`test/built-ins`、`test/language`、`test/staging` 逐用例
  +0 / −0，`intl402` 无变化。
- 📌 **v0.29.16**（patch）—— **P3 S2：C ABI 全部 223 个 `extern "C"` 导出加统一的
  `catch_unwind` 边界，按返回形状返回约定 fallback。** 有 context 的入口把 panic 记为
  pending `InternalError`，保留已有异常与默认 panic hook 诊断；无 context 的入口返回
  NULL / 安全失败值。新增按返回形状确定性注入 panic 的测试和源码导出清单回归；
  默认 `cargo test` 可跑。`test/built-ins`、`test/language`、`test/staging` 逐用例
  +0 / −0；执行期 fuzz 仍在 S3，不宣称 NFR-5 全达标。
- 📌 **v0.29.15**（patch）—— **P3 S1：Rust 宿主回调 panic 转为可 catch 的
  `InternalError`；解析器加确定性 mutation smoke fuzz，并修掉 `[` 深嵌套绕过深度限制
  导致的栈溢出。** `HostFn` panic 在统一分派点转换、catch 后 context 继续可用；解析器
  深度记账移到 `parse_assignment`，深一元/幂/赋值链同样受约束，`(`、`[`、`{` 的
  深嵌套都返回语法错误。新增 `scripts/fuzz-compile.py` 作为可选 test262 语料活动。
  `test/built-ins`、`test/language`、`test/staging` 逐用例 +0 / −0；这是 P3 的第一批，
  C ABI 边界与执行期 fuzz 尚未完成。
- 📌 **v0.29.14**（patch）—— **P2 C7 完成：修掉 `test/staging` 最后 4 条 parity gap，
  parity gap 4 → 0，P2 清零；C7 31/31。** 解构赋值里的 `super.x` 目标按 `put_super_value`
  所需顺序准备引用；Annex B 块级函数在参数作用域与 `with` 环境里的绑定/复制补齐；
  `regress-610026` 的 2^21 个空块由解析器折叠连续空块、`HashSet` 去重作用域注册、编译器
  跳过空块与 AST `Box` 化共同处理。`test/staging` **1344 → 1348/1384**（+4 / −0，
  parity gap **4 → 0**），`built-ins` **18406/18406**、`language` **23740/23740**、
  `intl402` **3386/3394** 逐用例 +0 / −0；C7 31/31，P2 完成；patch。
- 📌 **v0.29.13**（patch）—— **P2 C7：修掉 `test/staging` 剩余 30 条 parity gap 中的 26 条
  语法/早期错误、函数/生成器/async/eval/词法环境长尾，parity gap 30 → 4；C7 累计修掉 27/31。**
  解析器补齐 `for await`、一元 `**`、私有名 `in` 优先级、setter rest、属性简写、严格模式八进制
  转义与指令序言等早期错误；`super?.x` 被拒绝而 `super()?.x` 仍合法。函数、生成器与
  `%…Function%` 构造器在源码解析后才取 `newTarget.prototype` 并继承 `Function`，`bind` 结果继承
  目标的原型；原生函数的 `caller`/`arguments` 走 `%ThrowTypeError%`。`eval` 只在运行期确实是
  初始 `%eval%` 时才直接调用，绑定包装与原生回调走间接；`EvalSite` 记录完整范围、eval 函数保留
  自身源码。`with` 查找区分调用者正在执行的 with 与仅围住函数定义的 with。可选方法调用补齐
  短路守卫，Annex B `for (var x = init in obj)` 在迭代前执行初始化器。`test/staging` **1318 →
  1344/1384**（+26 / −0，parity gap **30 → 4**），`built-ins` **18406/18406**、`language`
  **23740/23740**、`intl402` **3386/3394** 逐用例 +0 / −0；C7 余 4 条，P2 未完成；patch。
- 📌 **v0.29.12**（patch）—— **P2 C6：修掉 `test/staging` 的 13 条迭代器关闭、Iterator helpers、
  TypedArray 与显式资源管理 parity gap，并顺带修掉 C7 清单里同根的 1 条 TypedArray detached
  用例。** Iterator helper 先校验 `_kind` 再写状态，`Iterator.from` 按 `IteratorHasPrototype`
  从原型开始走代理链；Map 构造器不在 `IteratorStep` 抛错时关闭迭代器，其他关闭点保留原异常并
  吞掉取 `return`/调用它的错误；TypedArray 元素类型改读内部槽、`from` 处理字符串来源、
  `set` 的 detached/越界检查放到偏移量转换之后；类静态块复用语句区使 `using` 生效，
  `await using` 只等待来自 `Symbol.asyncDispose` 的返回值，同步 `Symbol.dispose` 返回 promise
  也不等待。`test/staging` **1304 → 1318/1384**（+14 / −0，parity gap **44 → 30**），
  `test/built-ins` **18406/18406**、`test/language` **23740/23740** 逐用例 −0，
  `intl402` **3386/3394**；patch。
- 📌 **v0.29.11**（patch）—— **P2 C5：修掉 `test/staging` 的 4 条 Set 集合方法 parity gap。**
  `union` / `intersection` / `isSubsetOf` / `symmetricDifference` 在用户回调之间按实时
  `[[SetData]]` 重新观察 receiver，每次回调前跳过已删除的 tombstone、看到追加与重加的键；
  `intersection` 对删除后重加的键去重，`isSubsetOf` 在 `has` 返回 false 时提前结束；
  `union` / `symmetricDifference` 先取得 other 的 keys 迭代器（含可观察的 `next` 读取），
  再复制 receiver 作为结果初值。`test/staging` **1300 → 1304/1384**（+4 / −0，parity gap
  **48 → 44**），`test/built-ins` **18406/18406**、`test/language` **23740/23740** 逐用例 −0，
  `intl402` **3386/3394**；patch。
- 📌 **v0.29.10**（patch）—— **P2 C4：修掉 `test/staging` 的 8 条 RegExp 构造顺序、重编译、
  替换 trace 与 Unicode 转义 parity gap。** `RegExp` 构造器只做一次 `IsRegExp`，先快照
  内部 source/flags，再读取 `new.target.prototype`，最后才 `ToString`；`exec` 在
  `lastIndex` 转换后重新取内部 matcher；`Symbol.replace` 按规范顺序执行并推进空匹配；
  parser 接受代理项码点的 `\u{...}` 与严格模式字符类里的 `-`；`u`/`v` 正则编译和 `eval`
  源转换把原始孤立代理项写成 braced escape，不再与相邻转义配成代理对。`test/staging`
  **1292 → 1300/1384**（+8 / −0，parity gap **56 → 48**），`test/built-ins`
  **18406/18406**、`test/language` **23740/23740** 逐用例 −0，`intl402` **3386/3394**；
  patch。
- 📌 **v0.29.9**（patch）—— **P2 C3：修掉 `test/staging` 的 6 条 BigInt、Date、String
  数值/文本边界 parity gap。** BigInt 转 `f64` 改为完整 round-to-nearest-even；
  `asIntN`/`asUintN` 对超大位宽走无分配路径并抛可捕获的 `RangeError`；BigInt 字面量可以
  当属性键；非 ISO 日期的带符号年份不再被误当时区偏移；替换模板先无分配测量长度再分配；
  大小写映射保留孤立代理项、`Final_Sigma` 上下文与 Unicode 17 的 8 个 identity 码点，编译器
  atom 去重改为 `HashMap`。`test/staging` **1286 → 1292/1384**（+6 / −0，parity gap
  **62 → 56**），`test/built-ins` **18406/18406**、`test/language` **23740/23740** 逐用例
  −0，`intl402` **3386/3394**；patch。
- 📌 **v0.29.8**（patch）—— **P2 C2：修掉 `test/staging` 的 7 条 Object/Proxy/Reflect
  属性不变式与 receiver parity gap。** 非严格不可解析赋值改走全局 `Set`（让原型 setter 与
  全局 proxy 可见）；`propertyIsEnumerable` 先 `ToPropertyKey` 再 `ToObject`；Proxy 无
  `defineProperty` trap 时改用预先捕获的 target；`GetFunctionRealm` 解包 proxy/bound 并接到
  构造函数原型回退；`Reflect` 的 array-like 长度改用可观察 `ToNumber`；补齐不可配置属性的
  枚举性、类型与 getter/setter 不变式。`test/staging` **1279 → 1286/1384**（+7 / −0，
  parity gap **69 → 62**），`test/built-ins` **18406/18406**、`test/language`
  **23740/23740** 逐用例 −0，`intl402` **3386/3394**；patch。
- 📌 **v0.29.7**（patch）—— **P2 C1：修掉 `test/staging` 的 9 条内建转换、数值格式与描述符
  parity gap，并把 C1–C7 的定义与 78 条归属写进 [`docs/p2-plan.md`](docs/p2-plan.md)。**
  `parseInt`/`parseFloat` 改严格 `ToString` 与 ECMAScript 空白、`toExponential` 的 `-0`、
  `Symbol.for` 缺省键、`Array.prototype.join` 的 Symbol、`Promise.prototype.constructor`
  不可枚举、`JSON.stringify` 包装对象、`ToPrimitive` 的 Date 特判、`Math.atanh` 边界精度；
  `test/staging` **1270 → 1279/1384**（+9 / −0，parity gap **78 → 69**），`test/built-ins`
  **18406/18406**、`test/language` **23740/23740** 逐用例 −0，`intl402` **3386/3394**；patch。
- 📌 **v0.29.6**（patch）—— **P1 M17 平帧落地：参数、局部槽和操作数栈迁到一条共享值栈，`Frame`
  从 224 降到 160 字节，普通调用不再分配三个 `Vec`；同时换成单 `Gc<BytecodeFunction>`、
  lazy sloppy `this`、dead-slot 传参与 `LtArgImmJump` 融合。** 同一套 `test262` 仍
  `built-ins` **18406/18406**、`language` **23740/23740**，`test/staging` **1270/1384**
  （78 条 parity gap 不变），`intl402` **3386/3394**；`BENCH_REPEAT=3 ./scripts/bench.sh
  --assert` ① 14/14 达标、③ 无回归：`call:recursion` **0.20×**（v0.29.2 0.11×）、
  `property:method-call` 0.16×；**② 离散度按 2026-12-21 的决定放弃**（原门槛 0.46×，
  最慢/最快比值仍作诊断），④ 0.15× 阶段目标只差 `global:write` 一条；patch。
- 📌 **v0.29.5**（patch）—— **P1 计划：新增 `docs/m17-plan.md`，固定平帧（flat frame）的数据布局、
  不变量、生成器挂起帧方案与 M17.1→M17.3 实施顺序。** 记录了今天两个被否定的局部优化实验
  （`RECYCLE_SLOTS` 8→64 无效；把 args 放进缓冲池更慢），并明确平帧够 ④ 的 0.15× 阶段、
  不够 ② 离散度。本轮只落计划，引擎未动：`test/staging` **1270/1384**、`built-ins`
  **18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97**
  沿用 v0.29.2 实测；patch。
- 📌 **v0.29.4**（patch）—— **P0：新增 `scripts/staging-parity.py`，按参考实现给 `test/staging`
  的失败排优先序。** 同一套 `test/staging` 分别用我们的 qjs 和参考 qjs 跑，再按用例分类：
  **78 条 parity gap（参考 PASS、我们失败）、38 条我们领先、36 条两边都失败**。`handoff.md`
  §3.3 明确先修 78 条 parity gap，§8 固定 `BENCH_REPEAT=3` 的发布树采样口径。引擎未动：
  `test/staging` **1270/1384**，`test/built-ins` **18406/18406**、`test/language`
  **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97** 沿用 v0.29.2 实测；patch。
- 📌 **v0.29.3**（patch）—— **NFR-2 ① 的验收地板从 0.15× 调到 0.10×，并把 2026-12-21 在 Linux
  （指纹 D）上对 v0.29.2 的 14 个基准用例重测结果补进文档。** `./scripts/bench.sh --assert`
  实测 **0.11×–0.88×**：`call:recursion` 0.11、`property:method-call` 0.13、`global:write`
  0.13 都过 0.10× 地板，14/14 达标；`dispatch:empty-loop` 0.88 是最快的一条，所以 ② 离散度
  仍失败（最慢 0.11 对最快 0.88，门槛 0.44），④ 的 0.15× 阶段目标也未过，③ 回归判据通过。
  引擎未动：`test/built-ins` **18406/18406**、`test/language` **23740/23740**、`intl402`
  **3386/3394**、`test/staging` **1270/1384**、上游差分 **91/97** 沿用 v0.29.2 实测；patch。
- 📌 **v0.29.2**（patch）—— **三处 staging 失败各自追到一个真缺陷：`nip_catch` 在 `undefined`
  上提前收手、`for-in` 没做 `ToObject`、写原始值属性时把装箱对象当成了 receiver。**
  从 `for-of` 里 `return` 时 finally 的 epilogue 会在 `catch_offset` 上方留下一个占位
  `undefined`；`NipCatch` 原来遇到它也停，标记和 `iter next` 对留在栈上，后面的
  `iterator_close` 便关错了对象，迭代器的 `return()` 不会被调用。现在只有 `CatchOffset`
  结束扫描。`for-in` 按 §14.7.5.6 第 5 步先 `ToObject`，字符串原始值才会有 `"0"`、`"1"`
  两个下标。`PutValue` 按 §6.2.5.6 第 6.a.iii 步把原始值本身当 receiver 交给 `[[Set]]`
  （不是临时装箱对象），于是 `"use strict"; (10).x = 1` 抛 `TypeError`，sloppy 模式下
  setter 收到的 `this` 也是原始值。`test/staging` **1266 → 1270/1384**（+4 / −0），
  两个主套件仍 **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、上游差分
  仍 **91/97**；patch。
- 📌 **v0.29.1**（patch）—— **`instanceof` 的链式查找从 `O.[[GetPrototypeOf]]()` 开始，而不是
  从 `O` 本身。** §10.3.1 第 6 步第一句就是 `Let p be ? O.[[GetPrototypeOf]]()`，旧代码把
  `current` 初始化成 `Some(target)`，等于把对象自己也算进了它自己的原型链——于是程序里唯一
  必须答 `false` 的那个对象（它**就是**正在找的 `C.prototype`）答成了 `true`：
  `A.prototype instanceof A`、`B.prototype instanceof B`、`Function.prototype instanceof
  Function`、`Date.prototype instanceof Date` 全是 `true`。这不只是起点差一格：从
  `[[GetPrototypeOf]]` 开始也意味着链上第一个节点就走代理 trap 与异质对象钩子。
  `test/language` 的 43 条 `instanceof` 一条都不问「`C.prototype` 自己算不算」，只有
  `staging/sm/Date/prototype-is-not-a-date.js` 写了。`test/staging` **1265 → 1266/1384**
  （+1 / −0），两个主套件仍 **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、
  上游差分仍 **91/97**；patch。
- 📌 **v0.29.0**（minor）—— **`eval` 能不能写 `new.target` / `super.x` / `super()`，改成按
  调用点的*词法*位置判定，而不是翻运行时栈。** 旧代码问的是「栈上现在有谁」：`in_method`
  取最内层带 `[[HomeObject]]` 的帧，`new.target` 取最内层非箭头帧的 `is_script_body`。可
  规范（§19.2.1）问的是「调用点所在的函数」——箭头把三项能力从它被写下的函数借走，而那个
  函数往往早已返回，于是 `class C{m(){return()=>eval("super.x")}}` 出了方法就判非法。改法
  是把答案记在**编译出来的 `Function`** 上（三个新字段，编译期按 FnState 填：箭头全继承、
  普通函数只拿 `new.target`、方法由 `method_pending` 标出、派生类构造函数额外给 `super()`），
  运行时只读最内层帧那份拷贝，同一组答案再经 `EvalCapabilities` 落到 eval 自己的 `Function`
  上，于是嵌套 eval 也继承得到。顺带修掉「eval 出错时泄漏调用者环境」（「声明实例化 + 执行」
  整段用 `?` 提前返回，恢复调用者的那几行被跳过，残留的死环境会被下一个 eval 找到）、
  「`delete super[expr]` 不求值就抛」（§13.5.1.2 要先求值再 `ReferenceError`）、以及一个
  本轮自己引入又自己修掉的回归（字段初始化器里 `eval("new.target")` 应是 `undefined` 而非
  `SyntaxError`），以及「字段初始化器里的 `eval` 看不到自己那个类名」（`owner_level == 0`
  的绑定不转发，同名块级绑定被外层那个抢先；`fields-*-class-name-binding-eval`）。`test/staging`
  **1252 → 1265/1384**（+13 / −0），两个主套件仍
  **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、上游差分仍 **91/97**；
  字节码格式版本 **11 → 12**、promised 4173 → **4185**，所以是 minor。类体计算属性名 /
  基类表达式的严格赋值（`strictExecution`）与 `superPropOrdering` 仍在，理由见 CHANGELOG。
- 📌 **v0.28.7**（patch）—— **`ToPropertyDescriptor` 按规范走 `HasProperty` + `Get`；模式里
  计算属性名之后的属性不再读到 `undefined`。** §6.2.6.5 每一条都是 `If HasProperty(Obj, "value"),
  then set desc.[[Value]] to Get(Obj, "value")`，而旧代码只跑了 `Get`、起点还从 `get` 开始——
  proxy 上两半都可观察，`staging/sm/object/defineProperty-proxy.js` 数的就是调用序列。trap 收到
  的描述符也多带一个 `get`：accessor 分支无条件写 `get`/`set`，可部分描述符只该命名它自己那几项
  （`{configurable:true, set:f}` 应当是 `["set","configurable"]`）。第三处是解构：源要读两次，
  `nested` 是「省掉 `dup`、让读取指令自己留一份」的情形——字面量键用 `get_field2` 做到了，
  计算键却用 `get_array_el` 把源吃掉了，于是 `[k]: x` 之后的所有属性都读自 `undefined`。
  `test/staging` **1248 → 1252/1384**（+4 / −0），两个主套件仍 **18406/18406** 与
  **23740/23740**、`intl402` 仍 **3386/3394**、上游差分仍 **91/97**；patch。
- 📌 **v0.28.6**（patch）—— **`RegExp.prototype.source` 把 `/…/` 里放不下的字符转义成能
  重新解析的形式。** §22.2.6.13 的 `EncodeCompileTimeString` 要求 `eval("/" + source + "/")`
  还能解析，但三处不满足：U+2028/U+2029 是 `LineTerminator` 却被原样输出（参考也一样，
  `staging/sm/RegExp/source.js`、`toString.js` 断言的是转义形式）、字符类里的 `/` 不需要
  转义却被加了反斜杠（`[/]` 的 source 变成 `[\\/]`）、以及模式里已有的反斜杠本身就是那个
  转义（`RegExp("\\\n")` 应当答 `\n` 而不是 `\\n`）。`escaped_source` 因此改成状态机：
  记住上一个字符是不是反斜杠、以及是否在字符类里。`test/staging` **1245 → 1248/1384**
  （+3 / −0），两个主套件仍 **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、
  上游差分仍 **91/97**；patch。
- 📌 **v0.28.5**（patch）—— **`super.x` 现在可以当解构 / `for-of` 的赋值目标。**
  `super.x = v` 走的是 `put_super_value`（基是 home object 的原型、receiver 是 `this`），
  但**模式目标**那条路径只认 `put_field`/`put_array_el`：`[super.x] = [5]` 报
  `this expression form is not supported by the compiler yet`。`for (super.x of it)` 又是
  另一个形状——值**已经在栈上**（`for_of_next` 压的），而 `put_super_value` 要
  `receiver proto key value`，需要把最底下那个值转到顶上，正好是 `rot4l` 的语义；而
  `Rot4l`/`Rot5l` **在 opcode 表里声明了却从来没有解释器分支**。补上两个旋转、给
  `prepare_member_target`/`store_member_value`/`destructure` 加 `super` 分支即可。
  `test/staging` **1243 → 1245/1384**（+2 / −0），两个主套件仍 **18406/18406** 与
  **23740/23740**、`intl402` 仍 **3386/3394**、上游差分仍 **91/97**；patch。
  细节见 [`docs/test262-status.md`](docs/test262-status.md) §4.72h。
- 📌 **v0.28.4**（patch）—— **`with` 里声明的函数丢了那个对象，直接 `eval` 拿到的是假的
  `arguments`，外加 `Function.prototype` 上的四处偏差。** `with (o) { function h(){ return x } }`
  改后 `h()` 是 `ReferenceError`：函数**声明**的体是延后编译的（hoisting 先把名字声明完再回头
  编函数体），那时记录当前 `with` 局部名的列表已经弹掉，于是 `x` 解析成全局；函数**表达式**
  就地编译所以一直是对的，这个不对称就是线索。同一条路径上的 `return g()` 又是另一个：尾调用
  `tail_call` 不带 receiver，`this` 就成了 `undefined`，而 `with` 里的 `g` 按 §13.3.6.1 的
  `WithBaseObject` 应当是 `o.g`。`eval("arguments")` 则是照实参**重新拼了个数组**：
  `===` 不成立、类名是 `[object Array]`、写入只改到副本（严格模式 `arguments[0] = 17` 必须让
  调用者那个对象真的变）——改成读调用环境里那个 `arguments` 绑定，没有时（顶层 eval）按参考
  抛 `'arguments' is not defined`。改这里时撞出一个更老的 bug：`prepend_binding` 往指令流头部
  插指令却**没同步位置表**，位置表又是 `eval_sites` 判断「直接/间接 eval」的依据，错位让直接
  eval 认成间接的——它一度把 `test/language` 从 23740 打到 23709（31 条），修好后复原。
  `Function.prototype` 一侧：绑定函数 `toString` 印成 `function bound unbound()`（两个标识符，
  不合法，省略名字即可）、`apply` 内联的副本用 `Value::to_number` 读 `length`（对对象答 `NaN`
  而不是走 `ToPrimitive`，`valueOf` 从没跑）、`Function` 构造器让 `new` 先建实例再解析源码
  （§20.2.1.1 是先解析、第 7 步才读 `new.target.prototype`）。`test/staging`
  **1217 → 1243/1384**（+26 / −0），两个主套件仍 **18406/18406** 与 **23740/23740**、
  `intl402` 仍 **3386/3394**、上游差分仍 **91/97**；字节码格式与 promised 都没动，所以是 patch。
  细节见 [`docs/test262-status.md`](docs/test262-status.md) §4.72g。
- 📌 **v0.28.3**（patch）—— **数组元素的「可写」和「可配置」拆成两个标志，外加
  `Array.from`/`concat` 的读序。** `Object.seal([3,1,2]).sort()` 改前抛 `TypeError`：一个
  `elements_writable` 标志同时表示 `Object.seal` 与 `Object.freeze`，而 §7.3.3 里两者差的正是
  这一步（seal 只关 `[[Configurable]]`）。`element_is_locked` 又要求「既不可写又不可配置」，
  于是 `{writable:false}` 的元素被普通 store 覆盖、`sort` 把描述符改回可写；收缩 `length`
  用的是**最低**的阻挡下标而不是 `ArraySetLength` 要的**最高**那个。另外 `defineProperty`
  把值搬进属性表后，`array_set` 只写向量，读和 `getOwnPropertyDescriptor` 因此给出两个答案。
  `Array.from`/`concat` 一侧是五条顺序错误：构造必须发生在「读 `length`」与「读元素」之间、
  `@@iterator` 只能读一次、超长 `length` 要抛 `RangeError` 而不是截断、`concat` 要边读边写
  且洞也让目标下标前进、写洞要走原型链上的 setter。`test/staging` **1217 → 1229/1384**
  （+12 / −0），两个主套件仍 **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、
  上游差分仍 **91/97**；字节码格式与 promised 都没动，所以是 patch。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.72f。
- 📌 **v0.28.2**（patch）—— **`eval` 自己声明的 `var` 现在对它造出来的闭包可见。**
  `var g = 1; (function(){ var c = eval("var g = 5; (function(){ return g })"); return [c(), g] })()`
  改前是 `[null,null]`，参考是 `[5,5]`。原因是同一件事存了**两张不互通的表**：eval 运行期间它的
  `var` 在 `Interp::eval_scope`（`BTreeMap<String, Value>`，**值**的映射），逃出去的闭包却靠
  `ClosureEnv::eval_scope`（`EvalScope`，**cell** 的映射）回查。修法是让 `EvalScope` 成为唯一的
  那张表——`names` 改成 `RefCell<Vec<…>>`（eval 在运行中要往里声明，而它已是一个 `Gc` 共享值），
  加 `parent: Option<Gc<EvalScope>>` 构成链：外层是调用者的绑定，再往外交给闭包自己继承的那张，
  所以嵌套 eval 的内层闭包也看得到外层的 `var`。`test/staging` **1206 → 1217/1384**（+11 / −0），
  两个主套件仍 **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、上游差分仍 **91/97**；
  字节码格式与 promised 都没动，所以是 patch。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.72e。
- 📌 **v0.28.1**（patch）—— **`eval` 造出来的闭包写捕获变量时不再在 `globalThis` 上另造一个。**
  读走 `get_global`，写走 `resolve_binding` → `global_reference`，后者按 §9.1.1.4 查了本帧
  eval 的局部、转发来的 `EvalBinding` cell、正在跑的 eval 的 `eval_scope` 栈，**唯独漏了
  `ClosureEnv::eval_scope`**（闭包从创建它的那次 eval 继承的绑定表，`get_global`/`put_global`
  都在查）。于是 `function t(){ var x = 4; eval("(function(){ eval(''); x = 9 })")() }` 里
  `x` 停在 4 而 `globalThis.x` 变成 9。`global_reference` 在 eval 栈之后、词法全局之前补上
  这一段就对齐了。`test/staging` **1205 → 1206/1384**（+1 / −0），两个主套件仍
  **18406/18406** 与 **23740/23740**、`intl402` 仍 **3386/3394**、上游差分仍 **91/97**；
  字节码格式与 promised 都没动，所以是 patch。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.72d。
- 📌 **v0.28.0**（minor）—— **逃出定义函数的闭包终于能用 `eval` 读到它捕获的变量。**
  `EvalSite` 记的 `owner`（往外数几帧）在调用链活着时是对的，闭包逃出去之后**恰好就是它
  错的地方**。改法是不在运行时猜，在编译期把名字**转发进**含 `eval` 的那个函数的闭包表
  （`forward_eval_captures`），走的正是普通自由变量那条 `resolve_slot` →`ensure_closure`
  的路：声明帧标 `is_captured`，中间每层加一条 `Arg`/`Local`（第一跳）与 `Ref`（之后每跳）
  的闭包项，site 绑定改成 `captured`。运行时读 `frame.env.cells[index]`，寿命是闭包的。
  顺带修掉**命名函数表达式的自名对嵌套 `eval` 不可见**（自名本来靠「第一次查不到才创建」，
  字符串来的 eval 永远没有那一次查找）。`test/staging` **1200 → 1205/1384**（+5 / −0）、
  上游差分 `test_eval` 从 GAP 变 PASS（**90 → 91/97**），两个主套件仍 **18406/18406** 与
  **23740/23740**、`intl402` 仍 **3386/3394**。字节码格式版本 **10 → 11**、promised
  4169 → **4173**，所以是 minor。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.72c。
- 📌 **v0.27.1**（patch）—— **第一次跑 `test/staging`：跑器漏读一半测试元数据，外加两个真
  bug。** `test/staging` 之前**从来没被全量跑过**。第一遍 **1091/1385（78.8%）**，修完
  **1200/1384（86.7%）**，逐用例 **+109 / −0**。三个根因：① 跑器只认**流式** YAML 序列
  （`flags: [noStrict]`），**块式**（`flags:` 换行 + `  - noStrict`）读成空列表且**静默**——
  360 个 staging 文件用块式，其中 26 条带 `with` 的用例因此按严格模式跑、抛
  `SyntaxError: invalid keyword: with`，被记成**引擎失败**；② `RegExp.prototype.toString` /
  `test` 多了「必须有内部槽」的检查（规范里两者都只要求接收者是对象）；③ `eval` 里的
  `new.target` 越界给了 eval 声明的函数，于是 `eval("class D extends C { constructor(){ super() } }")`
  拿 `undefined` 当 new target 去构造父类。两个主套件仍 **18406/18406** 与 **23740/23740**，
  `intl402` 仍 **3386/3394**。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.72 / §4.72b。
- 📌 **v0.27.0**（minor）—— **NFR-2：把 `dispatch:empty-loop` 每迭代的 208 条指令数清了，
  并把「槽位是否被捕获」搬到编译期。** 用带调试信息的 release 构建做**静态 trace**（`perf
  annotate` 的样本有 skid，分支指令被抬高到 6 倍，不能用于数次数）：每迭代 **208 条 =
  52.0 条/记录**（对 `perf stat` 的 52.11 差 0.2%），其中**槽位解析 47 条（22.6%）**里
  「捕获表查表」三项（`loc_cell.get` 边界检查 + 装载 + `-1` 比较，每个被碰槽位 5 条）是
  **编译期就定死的答案**，每迭代却问了三遍。改法：`predecode_with_capture` 让融合拒绝捕获
  槽位、臂体改用 `plain_loc`/`plain_loc_mut`/`plain_arg` 直接读（契约由 `debug_assert!` 与
  三条新单元测试守着，其中一条逐条核六种循环形状里每条融合记录的每个槽位）。改后
  **166 条/迭代 = 41.61 条指令 / 8.68 周期 / IPC 4.80** 每条记录（参考 38.86 / 7.97 / 4.88）
  → **1.07× 指令**、周期 1.09×、墙钟 1.09×；`bench.sh --assert` 的
  `dispatch:empty-loop` **0.68 → 0.90×**（191 ms 对参考 170 ms；**发布树**的数字——同一天量到过
  1.04×，那是包版本号改掉 crate 哈希、链接布局变了带来的，已写进文档，不当基线记）。两个主
  套件仍 **18406/18406** 与 **23740/23740**，逐用例 +0 / −0。判据一条没下调（仍有 3 条在地板
  下，② 的门槛随最快那条抬到 0.45）；下一刀仍是**平帧**。数字、量法与
  分桶见 [`docs/m12-plan.md`](docs/m12-plan.md) 指纹 D 续 6 / 续 7、
  [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md) §29、
  [`docs/spikes/README.md`](docs/spikes/README.md)。
- 📌 **v0.26.0**（minor）—— **NFR-2：把「每条记录 2.3×」在 Linux 上拆成指令数与 IPC，并修掉
  那两半的病根。** `perf stat`（钉核 + 3 次取中位数 + 减启动）量同一条 `dispatch:empty-loop`
  循环：改前 **81.15 条指令 / 22.15 周期 / IPC 3.65** 每条记录（参考 38.86 / 7.96 / 4.85）——
  **2.09× 指令 × 0.75× IPC**；`perf report` 的 19.8% 周期压在 `read_loc` 与 `to_number` 两个
  **出圈调用**上（合计只占 2.0% 的指令），`put_loc` 又占 26.4% 的指令。三个融合臂改成按引用
  读槽位（`loc_ref`/`arg_ref`）、就地读改写（`AddImmLoc`）、自己比四种数字组合
  （`numbers_lt`，混合 `Int`/`Float` 才是常态——上界常来自 `scriptArgs`/`JSON.parse`/除法），
  **分派形状一条没改**。改后 **52.11 指令 / 11.03 周期 / IPC 4.69**、墙钟 0.4755 → **0.2367 s**
  （指令 −36%、周期 −50%），相对参考 **1.34× 指令 × IPC 0.97**；`bench.sh --assert` 的
  `dispatch:empty-loop` **0.37 → 0.68×**。两个主套件仍 **18406/18406** 与 **23740/23740**，
  逐用例 +0 / −0。数字、量法与布局不确定性见 [`docs/m12-plan.md`](docs/m12-plan.md) 指纹 D
  续 4 / 续 5、[`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md) §28、
  [`docs/spikes/README.md`](docs/spikes/README.md)。
- 📌 **v0.25.0**（minor）—— **M14 F 期：`Intl.Locale-info` 的七个 `getX` 落地，余下的
  零散 `intl402` 修掉 12 条。** `intl402` 逐用例差分 **+76 / −0**（3310 → **3386/3394**，
  99.8%）：`Locale-info` 的 `getWeekInfo`/`getTextInfo`/`getHourCycles`/
  `getNumberingSystems`/`getCalendars`/`getCollations`/`getTimeZones` **67 → 64 过**，
  `intl402/Locale` **121 → 186/189**；零散 17 条修掉 **12**（`Array`/`TypedArray
  .toLocaleString` 转发 `locales`/`options` 3 条、`String.prototype.localeCompare` 改走
  `Intl.Collator` 3 条、`Date.prototype.toLocale*String` 对非有限时间值答 `Invalid Date`
  1 条、`Intl.supportedValuesOf` 的两条交叉校验 2 条、`-t-` 扩展的 BCP 47 语法与
  `m0-names`→`m0-prprname` 2 条、重复单例子标签 1 条）。**还红着 8 条**，四条都是 ICU4X
  2.4 没有的 CLDR 数据（数字区间模式 3、时间区间模式丢秒 2、日历多项列表 1、区域→时区表 2）。
  顺带补上 `--memory-limit` 在按元素个数循环的 builtin 里的检查（`Array`/`TypedArray`/
  `String` 十几个方法）与分配失败走 `InternalError`（`try_vec_with_capacity`/`try_push`）。
  两个主套件仍 **18406/18406** 与 **23740/23740**，逐用例 +0 / −0；`docs/api-surface.txt`
  4157 → **4169** promised。见 [`CHANGELOG.md`](CHANGELOG.md)。
- **v0.24.0**（minor）—— **M14 E 期：`Intl.Segmenter` / `Intl.DisplayNames` /
  `Intl.DurationFormat` 三个构造器一次落地。** `intl402` 逐用例差分 **+239 / −0**
  （3071 → **3310/3394**，97.5%）：`Segmenter` **77/77**、`DisplayNames` **56/56**、
  `DurationFormat` **110/110**。`DurationFormat` 到位之后 M13 最后一条也兑现了
  （`Temporal.Duration.prototype.toLocaleString` 走它），于是 **`intl402/Temporal`
  2051/2051**，两个 Temporal 套件合起来 **6677/6677**——与 test262 的用例总数相等
  （参考实现 6664）。`DurationFormat` 不是查 CLDR 的 duration 模式，而是按 §1.1.14 用
  **自己的** `NumberFormat` + `ListFormat` 组合（test262 的参考实现也这么算）；`Segmenter`
  把 ICU4X 的字节偏移换成 UTF-16 码元；`DisplayNames` 收 `calendar`/`dateTimeField`
  （v2 提案），`fallback: "none"` 自己实现。顺带修掉三个真缺陷：**含未配对代理项的串互相
  判等**（`"\ud800" === "\udc00"` 答 `true`）、**`NumberFormat.formatToParts` 对字符串参数
  丢精度**、**单位名没有复数**（`1 days`）。两个主套件仍 **18406/18406** 与 **23740/23740**。
  余 84 条 `intl402`：`Locale-info` 七个 `getX` 67、其余 17。见
  [`CHANGELOG.md`](CHANGELOG.md)。
- **v0.23.0**（minor）—— **M13 收口：`Temporal` 全量落地（A–F 六期）。**
  `test/built-ins/Temporal` **4626/4626**、`test/intl402/Temporal` **2050/2051**；两个套件合起来
  **6676/6677**——参考实现自己不过的那 13 条我们**全部通过**，自己只差
  `Duration.prototype.toLocaleString` 一条（要 `Intl.DurationFormat`，属 M14 E 期）。
  期 D 是 `ZonedDateTime` 全量绑定（`+811 / −1`，906 条里 905）；期 C 收尾把 `Duration`
  推到 **545/545** 并重写 `ToRelativeTemporalObject`（71 → 0 条 `relativeTo` 失败）；
  期 E 把 `Instant`/`ZonedDateTime`/五个 `Plain*` 的 `toLocaleString` 接上
  `Intl.DateTimeFormat`（`intl402/Temporal` 1304 → 2050，整个 `intl402` 991 → **3071/3394**）；
  期 F 逐条复跑参考确认那 13 条缺陷，并把 `JS_AddIntrinsicTemporal`/`JS_AddIntrinsicIntl`
  从「恒答 −1」改成按 `temporal`/`intl` feature 答 `0`/`−1`（223 个 C ABI 符号
  **196 行为一致 / 17 部分 / 10 在位但拒绝**）。计划与逐期记录见
  [`docs/m13-plan.md`](docs/m13-plan.md) §11。两个主套件仍 **18406/18406** 与 **23740/23740**。
- **v0.22.0**（minor）—— **M14 期 C 与 D：`Intl` 六个构造器全部落地。**
  期 C：`intl402/DateTimeFormat` **138/180 → 179/180**（65 条 Temporal 用例依 M13 跳过，
  1 条要 `$262.createRealm`），`intl402/Intl/supportedValuesOf` **0/25 → 21/25**。期 D：
  `Collator` **64/64**、`PluralRules` 49/52 → **52/52**、`ListFormat` 1/80 → **80/80**、
  `RelativeTimeFormat` 0/79 → **79/79**，新增 **275** 条；整个 `intl402` 通过数
  464 → **958**，余 314 条集中在该期范围外的五处（`DurationFormat` 104、`Segmenter` 77、
  `Locale-info` 67、`DisplayNames` 52、其余 14）。期 C 的弹性日段（`dayPeriod:"long"` 的
  `in the morning`/`noon`/`at night`）按 CLDR 的规则表与名字表宽度算出来（`en` 无规则数据，
  用内置表，先例同 `digits.rs`）；
  `de` 的 `{weekday:"short", month:"long"}` 改回 `Sa.`；`dateStyle:"short"` 的 `en-US` 收成
  `5/1/86`；`formatRangeToParts` 的 `source` 按 §11.5.8 逐字段比较改成真
  `shared`/`startRange`/`endRange`（判别最大差模式与回退模式用整串文本，两者只有这一条
  能分开），农历 `relatedYear` 的 part 类型按历法而非模式定；CLDR 44 的 `U+202F` 在
  literal 里换成 `U+0020`。`Intl.supportedValuesOf` 六个键里三个读真数据、三个写表
  （货币/单位 provider 按模式与量纲索引，迭代不出标识符）。期 D 唯一一处自己求值的是
  复数规则：ICU4X 用无符号的 `c` 表示指数，写不出 `fr` 的 `e != 0..5`，且它按 UTS 35
  顺序试类别而非 CLDR 字母序，`5E-1` 会答 `one`。两个主套件仍
  `18406/18406` 与 `23740/23740`。
- **v0.21.0**（minor）—— **M14 期 B：`Intl.NumberFormat` 从占位变成可用。**
  `intl402/NumberFormat` **195/250 → 246/250**，`intl402/Number` 7/7、`intl402/BigInt` 11/11，
  整个 `intl402` 通过数 412 → **464**。单位名按 CLDR 的 `Core`/`Extended`/`Outlier` 三套
  marker 选宽度（`en` long 因此从 `km per hour` 变成 `kilometers per hour`），复合单位取
  分子所请求宽度 + 分母同宽度，affix 拆成**两侧各一个**（`ja` 的 `时速 -987 キロメートル`，
  符号落在前缀之后）；没有数据的数字单位回退到 unit identifier；`formatToParts` 的空格与
  符号槽按 CLDR 分段；`Intl` 遗留构造器的 `[[FallbackSymbol]]` 链与 `UnwrapNumberFormat`
  也接上了。余 4 条：3 条 `formatRange`（真算法）与 1 条要 `Intl.Collator`。
  `test/built-ins`/`test/language` 无回归。
- **v0.20.1**（patch）—— **A 期清单里漏掉的两项补上，外加两个真 bug。**
  ① **`BigInt.prototype.toLocaleString` 把第一个参数当 `radix`**——它直接复用了
  `to_string`，于是 `(123n).toLocaleString("de-DE")` 抛 `RangeError`。`toLocaleString`
  的参数是 `locales`/`options`，即便在没有 `Intl` 的构建里也不是 radix。
  ② **`toLocaleLowerCase`/`toLocaleUpperCase` 被当成 locale 无关**，别名到了
  `toLowerCase`/`toUpperCase`。那两条是 locale *无关*的（§22.1.3.24），而 `toLocale*` 走
  `DefaultCaseConversion`，要读 `SpecialCasing.txt` 的**条件映射**：`tr`/`az` 的
  `I`→`ı`、`İ`→`i`，`lt` 的组合点插入。改接 `icu::casemap` 的
  `CaseMapper`（文档写明 context and language sensitive），三个单测逐条对上 test262。
  `intl402/String` **8/19 → 16/19**，余下 3 条都要真 `Intl.Collator`。两个主套件仍
  `18406/18406` 与 `23740/23740`。
- **v0.20.0**（minor）—— **M14 期 A：`Intl` 与 `Intl.Locale` 真正可用。**
  `qjs --experimental` 下 `typeof Intl === "object"`；`Intl.getCanonicalLocales`、
  `new Intl.Locale(...)` 的全部访问器、`maximize`/`minimize`、选项解析落地。实测
  `intl402/Locale` **121/189**（余 68 条全是 `Intl.Locale-info` 的七个 `getX` 方法，
  需 CLDR 周/时区/文字数据）、`intl402/Intl/getCanonicalLocales` **34/38**；两个主套件
  仍 `18406/18406` 与 `23740/23740`，零回归。
  三处只有实测才会发现的坑：① **`numeric` 用 `ToString` 判真值不是 `ToBoolean`**
  （`{numeric: "false"}` 与 `{numeric: 0.5}` 都是 **true**）；② **ICU4X 的
  `maximize("und")` 不变**，而 ECMA-402 要求 `und` 恒被替换——只对残留的 `und` 用 `en` 重试，
  顺序反了会把 ICU4X 已答对的 `und-AT`→`de-Latn-AT` 弄坏；③ `LocaleExpander::new_common()`
  的数据不够，`jbo`→`jbo-Latn-001` 需要 `new_extended()`（也是 canonicalizer 的同一份数据）。
  另外删掉了 `LocaleError::Unsupported`——它表达的「`und` 良构但不可规范化」这条规则
  **不存在**，而 `unicode-ext-canonicalize-*.js` 全部以 `und` 起头。
  计划见 [`docs/m14-plan.md`](docs/m14-plan.md)。
- **v0.19.0**（minor）—— **M14 期 0：`Intl` 进入范围，落的是地基。MSRV 1.85→1.100。**
  零条 test262 变化（`typeof Intl` 在两个构建里仍是 `undefined`），四个改动都是为后面
  五个期铺路：① **MSRV 升到 1.100**（`icu` 2.4 要求 ≥1.88，是下限；再按项目统一口径抬到
  1.100，与作者其它项目一致，只维护一个 MSRV），连带 30+ 处嵌套 `if`、`chunks_exact`、
  `NonNull::new_unchecked(Box::into_raw(..))` 因 clippy 判断基准随 MSRV 上移而变成 lint
  错误——其中最后一条换 `Box::into_non_null` 顺带**少了一个 `unsafe` 块**；
  ② 新建 [`crates/quickjs-intl`](crates/quickjs-intl) 骨架，`intl`（ICU4X）/`temporal`
  （`temporal_rs`）两个 feature **默认关**，无 feature 时是空 rlib、空依赖树。里面先落了
  两个**真实**操作而不是空模块：`CanonicalizeUnicodeLocaleId`（ECMA-402 每个入口的第一步，
  `de-de`→`de-DE`、`und` 是良构但不可规范化）与 `Instant` 的纳秒/毫秒转换与 IXDTF 输出
  （`Temporal` 的纯 UTC 算术，M13 A 期 533 条的地基）；
  ③ **NFR-7 改判据**——「引擎零依赖」换成分别可验的三条，其中「引擎侧传递闭包里不得出现
  `cc`/`bindgen`/`*-sys`/`libc`」**比原规则更强**（原规则只看顶层），并做了反证；
  ④ **`--experimental` 从死代码接线**（它被解析、被写进 `--help`、被存进 `Opts`，然后
  没有任何人读它），拆成「编译进来了吗」与「打开了吗」两个问题——正是参考实现的形状
  （`CONFIG_TEMPORAL_INTL=y` 编进去，运行时开关才让它可见）。
  顺带更正一条**事实错误**：过去「不做 Intl」的理由是「C 版默认也没有」，实际
  `Makefile:47` 是 `CONFIG_TEMPORAL_INTL=y`，参考实现完整带 Intl，`--experimental` 只是
  运行期开关。`test/built-ins` 仍 18406/18406，`test/language` 仍 23740/23740。
  计划见 [`docs/m14-plan.md`](docs/m14-plan.md) / [`docs/m13-plan.md`](docs/m13-plan.md)。
- **v0.18.1**（patch）—— **不可变 `ArrayBuffer` 提案整族实现，`test/built-ins` 到 18406/18406。**
  `ArrayBuffer.prototype.immutable`、`sliceToImmutable`、`transferToImmutable` 三个属性补上，
  `IsImmutableBuffer` 的拒绝补到**每一条写入路径**：TypedArray 元素存储、view 的
  `[[Set]]`/`[[DefineOwnProperty]]`/`[[GetOwnProperty]]`、`DataView` setter、
  `setFromBase64`/`setFromHex`、`TypedArraySpeciesCreate` 与 `from`/`of` 的目标校验。
  难的不是加拒绝，是**每个拒绝点相对 `ToIndex`/`ToNumber` 的位置**——`resize` 与
  `DataView.setInt8` 要在参数转换**之前**拒绝（用例断言日志是 `[]`），`transfer` 一族要在
  转换**之后**（`valueOf` 里 detach 源仍然要跑）。顺带修出四条真缺陷：`from` 的 array-like
  路径把元素读在了构造**之前**、`@@iterator` 被读两次、`ToNumber` 与 `String.prototype.trim`
  各用一份空白集（`U+FEFF` 没被裁掉，`"\ufeff 1 "` 解析成 `0`）、C ABI 的
  `JS_IsImmutableArrayBuffer`/`JS_SetImmutableArrayBuffer` 是恒答 `0`/`-1` 的占位。
  跳过表里删掉 `feature:immutable-arraybuffer`（55 条从"不支持"变成"通过"），
  同时把被它顺带挡住的 `import-bytes` 单列——那是另一个提案。`test/language` 仍 23740/23740。
- 📌 **v0.18.0**（minor）—— **发布面第一次被量出来，并且被闸门守住。**
  `docs/compatibility.md` 曾写着「六个 1.0 crate 共一千三百多个 pub 项」，而那个数恰好是
  **另外五个**之和：`quickjs-pure` 整个不在里面——它与 `quickjs-capi` 的 lib 都叫 `quickjs`（C ABI 要
  `libquickjs.so`），`cargo rustdoc` 后一次把前一次的输出盖掉了。一个没有东西去算它的数字，
  一次就错，错法还正好指向最该被数到的那个 crate。
  新增 `scripts/api-surface.py` + `docs/api-surface.txt`：按**包名**逐 crate 导出 rustdoc
  JSON、沿 `use` 走 re-export（记「调用者真能写出的路径」），并由 `check.sh` 的 `--check` 双向
  拦（实测加一个 `pub fn` 会立刻 stale，撤掉后逐字节还原）。随后把承诺面策展成
  **2768 promised / 1109 internal**：机制用 `#[doc(hidden)]` 收回承诺而**不是** `pub(crate)`
  ——它们出现在必须保留的签名里，降私有会把那些方法一起逼成私有。再给 32 个 enum 加
  `#[non_exhaustive]`，14 个故意不加：变体是**报告**就加，是**指令**（`Turn` 是宿主事件循环
  契约、`Signal`/`EvalError` 变成不同异常、`CFunctionEnum` 的判别值就是 C ABI、
  `OpFormat`/`Atom` 被字节码解码器穷尽匹配）就不加——把属性铺满 43 个定义后编译器报了 6 处
  穷尽匹配，判据是它逼出来的。`js_parse::ast`（318 项）进 internal：算进 semver 等于承诺
  ECMAScript 不再增加语法。两个套件仍是 23740/23740 与 18351/18351。
- 📌 **v0.17.49**（patch）—— **建 realm 的开销：两个 JavaScript 内建改成 build 时预编译。**
  `qjs -e '1+1'` 要 32.8M 条指令（参考 3.2M），可 `qjs -q`（不建 realm）我们反而更快（2.3M 对
  3.2M）——差距全在建 realm，其中最大一块是：`Array.fromAsync` 和 async-from-sync 包装器是
  **用 JavaScript 写的**，每次启动都现跑一遍词法、解析、编译，一个只算 `1+1` 的进程在跑词法器。
  现在源码在 `builtins/*.js`，`scripts/gen-builtin-bytecode.py` 用 `qjsc` 那条路在 build 时编成
  字节码签入，启动只 `deserialize`；`scripts/check.sh` 用 `--check` 保证签入的 blob 不过期
  （字节码带格式版本，过期是响亮的运行时错误）。`-e '1+1'`：**32.8M → 8.0M** 条指令、
  **6.5 → 1.47 ms**、**42K → 9.7K** 次 `malloc`（参考 3.2M / 0.76 ms / 62 次）。
  同时否掉一条顺路想改的：属性缓存 4096 项改按需分配**反而多 1% 指令**——任何读属性的程序第一
  次未命中就会填满它（`property:monomorphic` 命中率实测 100.0%），已回退，教训写在
  `docs/m12-plan.md` 指纹 D 续 3。
  `test/language` 23740/23740、`test/built-ins` 18351/18351 不变（逐用例差分一致）。
- 📌 **v0.17.48**（patch）—— **NFR-9 的最后一项：`qjs --dump-bytecode`。**
  `quickjs-compile::disassemble` 从 M2 起就存在，但只有 Rust 测试用得到它——想看一眼某个脚本编译
  成什么，只能写一个 `#[test]`。现在 `qjs --dump-bytecode file.js`（或 `-e '…'`）编译并打印，
  **不执行**；文本就是参考实现 `js_dump_function_bytecode` 的格式，`qjs --dump-bytecode` 与
  `qjsc-dump` 对同一文件逐字节相同（CLI 测试直接比）。dump 在**建 runtime 之前**做：它是对
  编译器的问题，不需要堆也不需要 realm，所以 `--memory-limit 1` 也能 dump。与 `--module-name`
  一样**不写进 `--help`**（那段文本与参考逐字节一致），文档在 `docs/compatibility.md`。
  工具当天就抓到一条真 bug：参考实现在进入 `catch` 块时会把隐藏的完成值槽重置为 `undefined`，
  我们没有——`eval("try { 1; throw 2 } catch (e) { }")` 因此答 **1** 而不是 `undefined`
  （test262 没覆盖这条，100% 也没发现）。修好后该用例进了 `disasm_diff.rs`。
  `test/language` 23740/23740、`test/built-ins` 18351/18351 不变（逐用例差分一致）。
- 📌 **v0.17.47**（patch）—— **`object:allocate` 剩下的 13% 是「读的命中率」，不是「读太慢」。**
  上一版把症状缩到「造一个三字段字面量再读一个字段，比 v0.14.2 慢 39 ms/百万」。这一版量出来
  真因：属性内联缓存的槽由 `(接收者地址, 名字, site)` 混出来，而字面量每轮都是**新对象**、
  地址每轮都不同——于是每次都未命中、都走完整条原型链、再记一条下一个地址不会再用的记录。
  改法是把 entry 拆成两种**候选**装在一起：**own** = `(index, key)`（「这张表在这个下标上有
  这个名字的普通数据属性」，对任何这样布局的对象都成立，所以不需要接收者身份，也不需要表长），
  **inherited** = 照旧带接收者身份与每一环的表长。两者同一 entry，因为它们是同一个 site。
  结果 `object:allocate` **0.16× → 0.30×**（342 ms，v0.14.2 是 556 ms，**不再是回归**）；
  `property:monomorphic` 0.15× → 0.16×。顺带修了三个坑，都写进了注释：① 旧候选要按「是不是
  这个接收者」淘汰，否则「每轮换一个数组再 push」会 6M 次 push 走 6M 次链（指令数 +35%，
  只有多轮新建接收者的探针才抓得到）；② `Interp::execute` 是巨型 `match`，`fast_field_get`
  内联进去会拖慢**别的**用例（`global:write` 490 → 508 ms，而它一次属性读都不做），改成
  `#[inline(never)]` 后回来；③ `bench.sh` 把 17 ms 的 `string:concat` 重复到 50 ms 再相加
  （不是加大迭代数——那会变成 10 MB 字符串的内存测试，读数 0.93 偏袒我们），量化噪声不再让 ③ 乱跳。
  `test/language` 23740/23740、`test/built-ins` 18351/18351 不变。
- 📌 **v0.17.46**（patch）—— **NFR-2 的闸门一直在报警，而报警是真的。**
  `array:push` 比 v0.14.2 慢 **2.0 倍**、`object:allocate` 慢 **1.5 倍**，都是 v0.17.x 的
  「修正确性」顺手放进热路径的开销：① §10.4.4.3 的 `Set` 写洞前要查原型链，于是**每次 push
  都扫两遍 `Array.prototype`/`Object.prototype` 的整张属性表**——原型对象几乎不变，改成按
  每对象 epoch 记忆化（debug 构建每次命中重扫比对，所以两条路都被测到）；② 类字段语义被搬进
  和对象字面量共用的 `define_field`，每个字段多一次 `[[GetOwnProperty]]` + 一次完整
  `[[DefineOwnProperty]]`——可扩展普通对象 + 键不存在时走 `CreateDataProperty` 直插；
  ③ `push` 收尾那次 `Set(O,"length")` 在快路成立时跳过（`array_set` 已维护 length，唯一不能
  跳的是 length 只读）。结果 `array:push` 0.09× → **0.18×**、`object:allocate` 0.12× → **0.16×**。
  顺带 `Property` 64 → 56 字节（`DescriptorFields` 收进一个 `NonZeroU8`，**这条没测出收益**）。
  `bench.sh` 的基线标记现在可带机器键（`uname -s`-`uname -m`），本机表优先；记录值取
  「旧记录」与「今天实测」较高者，所以一次重测不会把曾经达到的高度抹掉。`object:allocate`
  仍差 13%，症状已缩到「造完再读一个字段」，写进了 `m12-plan.md` 指纹 D。
  `test/language` 23740/23740、`test/built-ins` 18351/18351 不变。
- 📌 **v0.17.45**（patch）—— **`-T`/`--trace` 真的开始跟踪分配了。**
  这个选项从第一天起就被解析、存下、再没读过：`qjs -T` 什么都不打印。现在
  `Heap::set_trace` 逐次上报 `AllocEvent`，CLI 按参考的 `A <size> -> H<offset>.<size>` /
  `F H<offset>.<size>` 打印，并且与脚本输出**按程序顺序交错**（轨迹走 64 KiB 缓冲、`print`
  逐行 flush，所以脚本一输出就先把轨迹冲出去；否则所有轨迹行都会排在所有 `print` 之后，
  一条读不出「这段在做什么」的轨迹）。轨迹在 `Runtime::new` 之后装上，所以建 realm 的分配也在里面。
  两条不变量各有测试：**按地址**一一配对（不漏、不重复）；**按字节不对账**——
  `Free` 报释放那一刻的载荷，`a.push(x)` 长出来的部分只在去程出现（`AllocEvent` 文档写明）。
  回调在 `Gc::new` 与 drop 里跑，重入的事件被丢掉而不是 panic。`test/language` 23740/23740、
  `test/built-ins` 18351/18351 不变。
- 📌 **v0.17.44**（patch）—— **`test/language` 到 100%。**
  `test/language` **23681 → 23740（100%）**，失败 **64 → 0**，**回归 0**（逐用例比过：
  老基线里 PASS 的一条都没有变成非 PASS）。`test/built-ins` 仍 **18351/18351（100%）**。
  59 条修好、5 条作为引擎能力缺口记入跳过表（4 条正则字面量里的孤立代理项 —— 源码在引擎里
  是 `&str`；1 条 `import source` 提案语法，参考实现同样拒绝）。
  ① **`import.meta` 是每个模块一个对象**，藏在模块体的隐藏绑定里，函数通过闭包读到自己模块
  的那一个。② **生成器方法保留 `prototype`**（`MakeMethod` 不收回 §27.3.3 给的那个）。
  ③ **`for await` / `AsyncGenerator.return` 的 await 只等一次**，`then` 与 `constructor`
  的读取次数和次序都对上 tick 用例。④ **`with`**：`with (o) { f() }` 的 `this` 是 `o`；
  `{k: v = d}` 绑定先解析引用再读值；对象表达式在外层 `with` 里求值；每个 `with` 一个槽。
  ⑤ **`PutValue` 之前先求值左边**（严格模式未声明名字、右边删掉绑定、`??=` 的栈形状）。
  ⑥ **`let` 死区对固定引用也要检查**。⑦ 早期错误：函数名的 `await`/`yield` 按声明/表达式
  分开、`for (async of …)`、`using` 的 lookahead、`#x in … << 0`、`new tag\`x\``、
  `import from from "m"`、匿名的 `export default function(){}` 在实例化时就建好。
  ⑧ **模块图两趟**（先载入再链接），`export *` 不提供 `default`，命名空间先发布再填充，
  `Object.freeze(ns)` 会抛。
- 📌 **v0.17.43**（patch）—— **求值次序与位置：十一个根因，五十五个用例。**
  `test/language` **23626 → 23681（99.7%）**，失败 119 → 64，回归 0；
  `test/built-ins` **18351/18351（100%）**。逐用例 **+55 / −0**。
  ① **构造函数也有 `[[HomeObject]]`**，而且是类原型——`super.x` 在构造函数里不再是
  `value is not an object`；构造函数**不是**方法，所以走新加的
  `set_constructor_home_object`（用 `set_home_object` 会清掉 `[[Construct]]`）。
  ② **私有名在类体求值之前就位**：`class C { [self.#f] = 1; #f = 2 }` 该是 `TypeError`。
  ③ **解构赋值的目标引用先于取值**（§13.15.5.6 的第 1 步），三种形状的栈顺序写在注释里。
  ④ **参数列表里的 `eval` 有自己的变量环境**，且在**任何默认值之前**建立——参数里创建的
  闭包会捕获它（15 条 `scope-param-*-var-open`）。⑤ **重名参数只有最后一个有名字**，
  `arguments` 也映射到那个。⑥ **`with` 的对象表达式在外层 `with` 里求值**，且每个
  `with` 一个隐藏槽。⑦ **`for-in`/`for-of` 头的 TDZ 环境永不初始化**；`for-in` 走到每个键
  时重新问一次对象（删掉的键不再访问）。⑧ **生成器对象在参数绑定之后创建**。
  ⑨ **函数名的 `yield`/`await` 语境按声明/表达式分开**。⑩ `subclass-Function` 补上
  `GetPrototypeFromConstructor`。⑪ 派生构造函数里 `() => this` 不再被编译成全局写。
- 📌 **v0.17.42**（patch）—— **作用域与声明：六个根因，二十八个用例。**
  `test/language` **23604 → 23626（99.5%）**，失败 141 → 119，回归 0；
  `test/built-ins` **18351/18351（100%）**。逐用例 **+28 / −0**。
  ① **严格模式下块里的函数声明是块级绑定**，不是 `var`——`{ function f(){} } f` 必须
  `ReferenceError`；而且它**由块入口初始化**（`VarKind::FunctionDecl` 的
  `is_hoisted_declaration`），否则 `{ function f(){} f() }` 在自己的块里读不到。
  ② **B.3.3 的 `var` 提升只管普通函数**：`switch(0){default: function* x(){}} x` 在 sloppy
  下也是 `ReferenceError`。③ **`if` 的单一语句位置不许带标签的函数声明**（§14.6.1），
  裸的那条仍按 Annex B 放行。④ **间接 eval 的环境是全局的**——调用者的帧、`with` 对象、
  外层直接 eval 的 `eval_scope` 都看不见（`global-env-rec*` 五条）。⑤ **脚本级
  `let` 撞上已存在的 `var`/函数是 `SyntaxError`**，且是**全有或全无**：检查完所有名字才建
  绑定，否则被拒的脚本会留下 `var`。⑥ **`hoist_target` 按名字找槽**——两个兄弟 `for`
  循环各有一个 `function Coll(){}` 时，第二个的 `Fclosure` 写进了第一个的槽。这是
  handoff §6.5b(3) 记的同一族错误的第五次出现。
- 📌 **v0.17.41**（patch）—— **二元运算的求值次序，以及两条「同一规则写了两遍」。**
  `test/language` **23589 → 23604（99.4%）**，失败 156 → 141，回归 0；
  `test/built-ins` **18350 → 18351（100%）**，`Array` 到 **3067/3067**。
  三处：① 非 `+` 的算术 §13.15.3 只要两次 `ToNumeric`，实现里却先对**两边**跑了
  `ToPrimitive`，于是 `Symbol() - {valueOf(){throw}}` 让右侧 `valueOf` 跑了一次（trace
  `1234` 应为 `123`）并且**答错了哪一个异常**；② `**` 与 `Math.pow` 是同一条 IEEE 754
  `pow`，`Math.pow` 早就修了 `(-1) ** Infinity === NaN` 而运算符没修，抽 `js_pow` 共用；
  ③ bigint 的 `<<`/`>>` 负移位量是**反方向**不是错误（`5n >> -1n` 是 `10n`），唯一的界是
  分配——补上 `MAX_BITS` 后 `1n << (2n**40n)` 从申请 137 GB 并 abort 变成 `RangeError`。
  另修 `ARRAY_ELEMENT_LIMIT` 比 runner 的 512 MiB 地址空间上限还大（1 GiB），那是
  `Array/S15.4_A1.1_T10` 一直 abort 的根因，也是文档里长期当作「macOS 比 Linux 多 1 条」
  记下的那条**环境差异**——它不是差异，是两个 bug 互相掩盖。界改为 `2^24`（256 MiB）后
  又暴露出第三个缺口：越界的写入落进属性表（不计入堆），而 `fill` 是纯 Rust 循环、
  从不返回解释器，内存上限两头都看不见——补上 `fill` 每轮的 `check_memory_limit()`
  之后 `new Array(64<<20).fill(0)` 从卡死变成 7 毫秒答 `out of memory`。
- 📌 **v0.17.40**（patch）—— **块级 `let` 不再被外层看见，类名对 heritage 可见。**
  `test/language` **23578 → 23589（99.3%）**，失败 167 → 156，回归 0。
  `resolve_slot` 走出当前函数找绑定时有四段分支，最后那条"按名字扫整个 `vars`"的兜底
  **没筛作用域**，于是任何块里的 `let` 都成了外层可见：`var x; var p=()=>x; { let x = 1 }`
  里 `p()` 答的是块里的值。改成只认函数作用域与创建点那条链上的块，`scope-lex-*` 一族
  的 10 条一并清掉。另外 §15.7.14 的 heritage 本来就该在 classEnv **内**求值（绑定此时在
  死区，直接读仍抛，但在那儿创建的函数闭包能捕获它）——实现里为了"看不到类名"退回了父块，
  修了作用域判断后这两条先红后绿。
- 📌 **v0.17.39**（patch）—— **顶层 `await` 的模块求值改成真的异步。**
  `test/language` **23566 → 23578（99.3%）**，失败 179 → 167。`module-code/top-level-await`
  到 **251/251**，`import/import-defer` 到 **103/103**。上一版 import defer 剩的 4 条卡在
  同一件事：本引擎同步跑完每个模块体，所以挂起时没有可观察的 `~evaluating-async~`。
  这次搬来完整的 §16.2.1.5.3.1：`ModuleStatus::EvaluatingAsync` 加六个 `[[AsyncEvaluation]]`
  相关字段，有 TLA 的模块只**启动** body 再由 `AsyncModuleExecutionFulfilled` 接手；就绪的
  祖先按 `[[AsyncEvaluationOrder]]` 升序执行（`fulfillment-order` 断言这个）。停止条件问的是
  `IsModuleSCCEvaluated`（**cycle root** 的状态，不是自己的），`EvaluateSync` 是另一个不看
  `[[PendingAsyncDependencies]]` 的入口。顺带 eval 创建的绑定改成 deletable。
- 📌 **v0.17.38**（patch）—— **`import defer`：命名空间可以推迟求值。**
  `test/language` **23323 → 23566（99.2%）**，失败 176 → 179 —— 但分母同时从 23499 涨到
  23745，因为 246 条 `import-defer`／`source-phase-imports` 提案用例不再被跳过，其中 242 条
  现在真的通过。跳过数 333 → 87。
  相位是**请求**的属性而不是绑定的（§16.2.1.5 去重比 `[[Specifier]]` 和 `[[Phase]]` 两者），
  于是同一个模块可以同时有急切和推迟两个命名空间对象——它们是两个对象，`toStringTag`
  分别是 `"Module"` 和 `"Deferred Module"`。读它会先跑模块：`[[Get]]`／`[[GetOwnProperty]]`／
  `[[HasProperty]]`／`[[DefineOwnProperty]]`／`[[Delete]]`／`[[OwnPropertyKeys]]` 都经过
  `GetModuleExportsList`，而 `@@…` 与 `"then"` 永不触发（后者是为了让 promise 的 thenable
  检查不去跑一个模块）。
  `ReadyForSyncExecution` 需要 `~evaluating~` 与 `~evaluated~` 是**两个**状态，所以
  `ModuleStatus` 多了一个 `Evaluating`；模块抛错后异常被记在记录上并按规范算"已求值"，
  否则第二次读会重跑模块体、抛出一个**相等但不同一**的对象。`defer` 请求的异步传递依赖
  仍按 `GatherAsynchronousTransitiveDependencies` 先跑完。**动态 `import.defer()` 也顺带
  把 `import.source()` 的语法收下了**：源码文本模块的 `GetModuleSource` 按 §16.2.1.7.2
  一律抛 `SyntaxError`。剩 4 条要真正的 `[[AsyncEvaluation]]` 排序，本引擎还没有。
- 📌 **v0.17.37**（patch）—— **直接 `eval` 的变量环境。**
  `test/language` **23289 → 23323（99.3%）**，失败 210 → 176。`eval-code/direct`
  265 → 280、`indirect` 44 → 51。eval 的顶层 `let`/`const`/`class` 有自己的环境
  （§19.2.1.3）；`var` 撞上调用者词法绑定是 `SyntaxError`（间接 eval 不算）；
  严格 eval 的 `var` 排在调用者绑定之前，`eval_scope` 从单值变成栈以支持嵌套；
  `eval("function NaN(){}")` 走 `CanDeclareGlobalFunction` 而非 `var` 规则；
  顶层 `eval("new.target")` 是 `SyntaxError`。`$262.evalScript` 改用 `std.evalScript`。
- 📌 **v0.17.36**（patch）—— **左值只解析一次。**
  `test/language` **23276 → 23289（99.1%）**，失败 223 → 210。
  `expressions/compound-assignment` 到 **455/455**。`x *= (eval("var x = 2"), 4)` 的
  `lref` 必须在右值**之前**钉住（§13.15.3 第 1 步对第 7 步），而右值里的直接 eval 会给
  调用者加一个同名绑定。做法是 `ObjectKind::Reference(RefTarget)` ——一个操作数栈上的值，
  形状与参考的 `[obj, atom]` 一致只是合成一个。只在解析器标了「本函数有 `eval(`」的函数里
  才这么编译，其他赋值一个字节没变。**参考实现也答错这一簇。**
- 📌 **v0.17.35**（patch）—— **逻辑赋值也算 `NamedEvaluation`，模块命名空间的死区要抛。**
  `test/language` **23260 → 23276（99.1%）**，失败 239 → 223。
  `expressions/logical-assignment` 到 **81/81**：`x ||= function(){}` 里那个函数该叫 `x`，
  普通 `=` 的路径一直对、逻辑赋值那条漏了 `set_name`。另外命名空间里未初始化的绑定读取
  必须报 `ReferenceError`（循环依赖时可见），`for…in` 还要单独补，因为它不经过
  `[[GetOwnProperty]]`。
- 📌 **v0.17.34**（patch）—— **`finally` 正常结束时它的值不算数。**
  `test/language` **23253 → 23260（99.0%）**，失败 246 → 239。完成正常的 finalizer 被
  丢弃（§14.15.3 step 7），突然结束才顶替；`EvalError(1)` 不带 `new` 时叫 `"Error"`，
  因为 `current_callee` 问的是 `frames.last()`，而 native 没有自己的帧——但只在 native
  是最内层时才算它，否则 native 驱动用户代码时会串。
- 📌 **v0.17.33**（patch）—— **`using` 一条声明可以有好几个资源，而它们都必须被释放。**
  `test/language` **23228 → 23253（99.0%）**，失败 271 → 246。`using` 只认第一个声明符；
  `await using` 的 `asyncDispose` rejection 没人接（"本运行时没有 `Promise`"这句注释早就
  过期了）；`using` 绑定可赋值（该像 `const` 一样抛）；`for (using …)` 的头判定问的是规范
  lookahead **禁止**的那个形状；模块顶层 `using` 不能导出（参考也拒绝，但 spec 和 test262
  说可以）。
- 📌 **v0.17.32**（patch）—— **模板对象要有身份，属性定义要真的"定义"。**
  `test/language` **23215 → 23228（98.8%）**，失败 284 → 271。模板对象按调用点缓存
  （`[[TemplateMap]]`，键是编译期发出的站点编号，因为本引擎每次建闭包都新建
  `CompiledCode`）并真的冻结；`define_array_el` 走的是 `[[Set]]` 而不是
  `CreateDataProperty`，于是 `{ ['__proto__']: v }` 会改原型；`{ __proto__: 1 }` 把原始值
  当成了"没有原型"；`{* foo}`/`{async foo}` 缺 body 是解析期错误；BigInt 可以作属性名。
- 📌 **v0.17.31**（patch）—— **class 的早期错误和 `this` 的初始状态。**
  `test/language` **23192 → 23215（98.8%）**，失败 307 → 284。派生构造函数返回
  `undefined` 时拿到的是 `construct` 的占位对象而不是 `super()` 造的那个；`super()`
  写在箭头里能重复初始化 `this`（`put_var_ref_check_init` 操作码在表里但没有实现）；
  字段初始化器没做 `NamedEvaluation`（`static #f = () => 1` 该叫 `"#f"`）；`OP_set_class_name`
  是编译期补名字的操作数补丁，不做它就看不见 `this.name`；`DefineMethod` 是
  `CreateDataPropertyOrThrow`，`static ['prototype'](){}` must throw；`new.target` 复用了
  「能不能写 `return`」的标记，于是箭头把间接 eval 里的它放过了。
- 📌 **v0.17.30**（patch）—— **正则的 `.source` 一套三处各错一样。**
  `test/language` **23184 → 23192（98.7%）**，失败 315 → 307。`EscapeRegExpPattern`
  对每个 `/` 都加反斜杠（`\/` 变 `\/`）；`toString` 用内部槽而不是 `source` getter
  （`String(new RegExp("/"))` 答 `"///"`）；`print(/x/)` 答 `{  }`（第二份打印器没有
  RegExp 分支）。孤代理一路被 `String` 换成 U+FFFD，`RegExpData.source` 改成 `Wtf8`。
  `(?<a\uD83D\uDF12>.)` 曾被读成叫 `a` 的组、转义静默丢掉；`(?<=a)*` 在任何 flag 下
  都该是 `SyntaxError`（Annex B 只放宽 lookahead）。
- 📌 **v0.17.29**（patch）—— **模板的转义规则两个方向都反了。**
  `test/language` **23153 → 23184（98.7%）**，失败 346 → 315。`literals/string` 到
  **73/73**。无标签模板必须报非法转义、**带标签必须接受**（`cooked` 为 `undefined`，
  oracle 在这条上也是错的，不能靠 diff 验证）；字符串里的裸 U+2028/U+2029 合法
  （`json-superset` 已并入），而模板里它们不该被归一化成 `\n`；`directive_value`
  见到含反斜杠的字面量就结束序言，于是 `function f(){ "\1"; "use strict" }` 一路 sloppy
  ——`"\1"` 本身是合法指令，只是不等于 `use strict`。
- 📌 **v0.17.28**（patch）—— **模块序言缺了四条早期错误，BigInt 的比较全都走了浮点。**
  `test/language` **23121 → 23153（98.5%）**，失败 378 → 346。重复导出从未检查过
  （`export * from` 天然不贡献名字，不需要特判）；`import { x as eval }` 被接受；
  `export default function F(){}` 的 `F` 没进模块作用域；`export { "foo" as "bar" }`
  无 `from` 也通过。BigInt 比较三处都先折成浮点：×String 该走 `StringToBigInt`、
  ×Number 该精确缩放比较（256 位的十六进制字面量由 2^971 处一位决定）、×Symbol 该抛。
  另有字符串 `<` 用了 `to_string_lossy`，孤立代理处两边都变 U+FFFD 而判等。
- 📌 **v0.17.27**（patch）—— **间接 `eval` 继承了调用者的严格模式。**
  `test/language` **23105 → 23121（98.4%）**，失败 394 → 378。§19.2.1.1 第 4 步要求
  「调用者严格**且**是直接 eval」两个条件，`compile_global_script` 只判了前者，于是
  `"use strict"; var s = eval; s('var eval;')` 被拒（间接 eval 是 sloppy）。
  判据本来就在手边：`eval_site_at_cursor()` 返回 `Some` 才是直接调用。
- 📌 **v0.17.26**（patch）—— **`ToNumeric` 做成了 `ToNumber`，算术的求值顺序反了。**
  `test/language` **23087 → 23105（98.3%）**，失败 412 → 394。`-Object(5n)`/`~Object(5n)`
  抛「cannot convert bigint to number」——一元 `-`/`~` 定义在 Numeric 上，兜底却用了
  `ToNumber`。另：二元算术先跑右操作数的 `ToPrimitive`（日志读到 `b,a`），且按栈上的原始值
  而不是 `ToPrimitive` 之后的值判断 bigint 分支，于是 `Object(5n) & Object(3n)` 失败而
  `Object(5n) & 3n` 正常。
- 📌 **v0.17.25**（patch）—— **`instanceof` 绕过了它自己的协议，提案测试被算成了失败。**
  `test/language` **23071/23745（97.2%）→ 23087/23499（98.2%）**，失败 674 → 412。
  `Instanceof` 指令调的是 `OrdinaryHasInstance`，跳过了 §13.10.2 的
  `Symbol.hasInstance` 查找和两步 `TypeError`。另：`import-defer`/`source-phase` 的 248 条
  正例从 FAIL 改判 unsupported（判定挪到拿到 stderr 之后，条件是「真的解析不进去」，
  所以 242 条负例和 4 条能解析的正例照跑）；`for-of` 右侧是 `AssignmentExpression` 而
  `for-in` 是 `Expression`；Annex B 不延伸到生成器声明。
- 📌 **v0.17.24**（patch）—— **一个只会看一半的检查，报了一整年的绿。**
  源码与测试没有变化（`test/language` 仍 23071/23745，`test/built-ins` 仍 18351/18351）；
  这一版修发布链。`[workspace.dependencies]` 的五个精确 pin 是「每次发布必须一起改」的
  那五个，而 `check-versions.py` 只扫 `crates/*/Cargo.toml`——那里写的是
  `.workspace = true`，没有 `path =`，一条也扫不到。于是 v0.17.23 的 tarball 去 registry
  拿 0.17.19 的 `quickjs-compile` 编译，报 `unresolved import WithHasVar`，看起来像源码
  错误。检查器现在先扫根 manifest，并验过它会 FAIL。
  因 pin 缺失，**crates.io 从 0.17.19 直接到 0.17.24**，v0.17.20/21/22 保留为
  GitHub-only（不改写已发布的 tag）。另修 `release.sh` 在 bash 3.2 下 `$tag（` 的
  unbound variable。细节见 [`docs/test262-status.md`](docs/test262-status.md) §4.67。
- 📌 **v0.17.23**（patch）—— **常量折叠删掉了别人要跳进去的那条指令。**
  `test/language` **23034 → 23071（97.2%）**，逐用例 **+37 / −0**；`test/built-ins` 仍是
  18351/18351。`if (a && false) then else` 会走错分支：`&&` 的链末尾有标签，而折叠把
  「常量 + 条件跳转」两条都删了，空槽位解析到跳转的另一侧。加上「标签处不折」的守卫。
  另外 `class extends` 要 `IsConstructor` 而不是 `IsCallable`。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.66。
- 📌 **v0.17.22**（patch）—— **`GetBindingValue` 的第二次 `HasProperty`。**
  `test/language` **23024 → 23034**，逐用例 **+10 / −0**；`test/built-ins` 仍是 18351/18351。
  `statements/with` **181/181（100%）**。`HasBinding`、`GetBindingValue`、
  `SetMutableBinding` 是三个各自独立问 `[[HasProperty]]` 的操作，§4.64 只做了第一个，所以
  代理看到的 `has` 少一次、`unscopables` getter 删掉属性后 strict 代码也不抛
  `ReferenceError`。补上 `with_get_var`/`with_put_var` 两个指令（`opcode.rs` 里早已声明、
  运行时一行没有）。顺带把「解析必须先于右值」修对——`NaN = (delete env.NaN, 0)` 那个
  顺序，以及删掉 §4.64 里「只在 sloppy 下走拆分」的妥协。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.65。
- 📌 **v0.17.21**（patch）—— **`with` 里的引用：一次求值，不是两次。**
  `test/language` **22822 → 23024（97.0%）**，逐用例 **+202 / −0**；`test/built-ins` 仍是
  18351/18351、0 失败。`statements/with` 122 → 174。三件事：`HasBinding` 不是
  `HasProperty`（还要看 `Symbol.unscopables`，新增 `with_has_var` 指令）；
  `delete p` 删的是 with 对象的属性而不是全局；以及 `x += 1`/`x++`/`x ||= v` 必须把对象
  求值**一次**——`with (scope) { x++ }` 里 getter 顺手删掉属性时，写守卫重新 `has` 就找不到
  了，写会落到外层。做法是把名字编译成 with 对象的成员（`get_field2`/`put_field` 本来
  就只求值一次），而不是实现参考那套 `with_make_ref` 引用对象。细节见
  [`docs/test262-status.md`](docs/test262-status.md) §4.64。
- 📌 **v0.17.20**（patch）—— **十一条各自独立的规则。**
  `test/language` **22629 → 22822（96.1%）**，逐用例 **+193 / −0**；`test/built-ins` 仍是
  18351/18351、0 失败。没有一条是大规则，共同形态是「我们写了一句自认的近似，语言里没有
  这回事」：标识符改用真 UCD 表（`char::is_alphabetic()` 是近似，60 条 `part-unicode-*`
  全红）、`get 0.0000001(){}` 不再被编译器自己拒绝、`(y)++` 是普通自增、符号键的方法名是
  `[desc]` 而不是 `Symbol(desc)`、async 函数的 coroutine 帧补上 `callee`（自名绑定）、
  生成器里的 `return f()` 不再是尾调用（`tail_call` 把 `return_async` 顶掉，值凭空消失）、
  类字段走 `CreateDataPropertyOrThrow`（冻结对象抛、Proxy 陷阱跑）、以及 §7.1.1 里读和写
  相反的转换顺序。细节见 [`docs/test262-status.md`](docs/test262-status.md) §4.63。
- 📌 **v0.17.19**（patch）—— **迭代器关闭的四条规则，和 TDZ 写入的缺失。**
  `test/language` **22537 → 22629（95.3%）**，逐用例 **+92 / −0**；`test/built-ins` 仍是
  18351/18351、0 失败。四个 `dstr` 目录全部清零。起点是 `catch_here` 把枚举器标记
  `CatchOffset(0)` 当空标记跳过 —— 于是**任何函数体抛异常退出的 `for of` 都不关闭迭代器**，
  而我们一个测试都没发现。另外：`next()` 抛出时不该关、`next` 不可调用是 step 的错不是
  `GetIterator` 的错、`for await` 的标记要跨 await 禁用再恢复、成员目标要在取值前求引用。
  以及 `x = 1; let x` 不抛异常 —— `PutLocCheck` 检查的是要存的值而不是槽位；
  以及 `{...o}` 丢掉全部符号键。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.18（patch）—— **私有名词法作用域 + 解构的运行时排除表。**
  `test/language` **22434 → 22537（94.9%）**，逐用例 **+103 / −0**；`test/built-ins` 仍是
  18351/18351、0 失败。`statements/class/elements` 60 → 14，`dstr` 系列 83 → 65。直接 eval
  现在能看见调用点所在类的私有名（名字随 `EvalSite` 走）；顺带修掉私有名**前向引用**被拒、
  eval 里箭头读 `new.target` 被编成全局查找、间接 eval 该什么都不继承。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.17（patch）—— **两个结构性缺口：`import()` 与直接 eval。**
  `test/language` **22099 → 22434（94.5%）**，逐用例 **+335 / −0**；`test/built-ins` 仍是
  18351/18351、0 失败。`dynamic-import` 300 → 2 条（余下是 import-text 提案与循环错误传播），
  `eval-code/direct` 161 → 21 条。七个独立根因 + 一个宿主能力：`new import()` 的成员链早期
  错误、`import(x, options)` 的求值与校验、`ToString` 失败要**拒绝 promise**、`ResolveExport`
  的歧义规则、命名空间对象的五个内部方法、`delete` 非引用返回 `true`、`export default
  class Foo{}`；以及 `qjs --module-name`（test262 runner 的自引用问题）。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.16（patch）—— **发布面诚实化**：六份 README 改成生成、`quickjs-capi` 补上
  `quickjs.h`、兼容目标钉到提交 `3d5e064`。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 **v0.17.15**（patch）—— **批次 T：后行断言真的往左走、case folding 用表、`localeCompare` 用 NFC。**
  `test/built-ins` **18351/18351（100%）**，逐用例 **+5 / −0**；**RegExp 1854/1854、String
  1218/1218 全部 100%**。后行断言按 §22.2.2.1 的 direction 反向匹配（一个方向参数替掉三处
  特例）；`Canonicalize` 查 UCD 生成的简单折叠表而不是 `to_lowercase`；`localeCompare` 只做
  规范硬要求的「规范等价则相等」。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.14（patch）—— **批次 S：Iterator 的 `zip` 状态机、Promise 的一次性、`%AsyncFromSyncIteratorPrototype%`。**
  `test/built-ins` **18293 → 18346（99.97%）**，逐用例 **+53 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.13（patch）—— **批次 R：把「转换」和「观察顺序」放回规范的位置。**
  `test/built-ins` **18235 → 18293（99.7%）**，逐用例 **+58 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.12（patch）—— **模块 BigInt / Number / Math。**
  `test/built-ins` **18212 → 18235**，**RegExp/String 100%**。
  `asIntN/asUintN` 的 `bits` 走 `ToIndex`、`toString` 的 `radix` 走 `ToIntegerOrInfinity`；
  `Math.pow` 跟着 `**` 的 IEEE 754-2019 语义（`1 ** NaN` 是 `NaN`，C 的 `powf` 答 1）；
  `Math.round` 不是 `floor(x+0.5)`（边界差一个单位，负数舍入到零要给 `-0`）；
  `Math.max/min` 要把每个参数都 `ToNumber`。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.11（patch）—— **模块 Map/Set 与两个 Stack：接口是分开的。**
  全量 test262 **18169 → 18212（99.2%）**，逐用例 **+43 / −0**。**Map/Set/WeakMap/WeakSet
  与 DisposableStack 全部 100%**。`new Map(iterable)` 走 `Get(map,"set")` + 逐条
  `Call(set, …)` + `IteratorClose`（不是快照）；两个 Stack 共用一个内部槽，所以「用 A 的方法
  操作 B」要靠**方法自己属于哪个接口**来拒（函数对象上的隐藏槽）；`Symbol.dispose` 就是
  `dispose`；已处置时 `defer` 是 `ReferenceError`。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.10（patch）—— **模块 Array：`ArraySetLength` 的两次转换。**
  全量 test262 **18160 → 18169（99.0%）**，逐用例 **+9 / −0**，Array 15 → 6 条。
  §10.4.2.4 把值转换**两次**（`ToUint32` 与 `ToNumber`），于是「`valueOf` 第一次跑完就把
  `length` 设成不可写」会让写入被拒绝（严格模式 `TypeError`、`Reflect.set` 答 `false`）；
  只转换一次时这类用例静默成功。另有 `Array.of` 的尾部 `Set(length)`、`Array.isArray` 对
  已撤销代理抛错。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.9（patch）—— **模块 RegExp（二）：`u` 模式没有 Annex B 的自由。**
  全量 test262 **18150 → 18160（98.9%）**，逐用例 **+10 / −0**，RegExp 28 → 18 条。
  `u`/`v` 文法去掉了 Annex B 的每一条宽松读法：`\A` 之类的 IdentityEscape 只允许
  `SyntaxCharacter` 与 `/`、`\c` 必须是 `c ControlLetter`、组数不足的 `\1` 是 `SyntaxError`、
  `\0` 只在后面不是数字时是 NUL、断言不可被量词修饰。`RegExp(re)` 要返回 `re` 自己。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.8（patch）—— **模块 TypedArray + DataView：先转换，再查范围。**
  全量 test262 **18101 → 18150（98.9%）**，逐用例 **+49 / −0**。**DataView 100%**、
  **TypedArrayConstructors 100%**。`setXxx(offset, value)` 的 `ToNumber(value)` 在范围检查
  **之前**（越界时中毒的 `valueOf` 仍要跑；它分离掉 buffer 时 `TypeError` 要赢过
  `RangeError`）；构造器与 `from` 用 `ToIndex` 而不是 `ToLength`（`{length: Symbol()}` 是
  `TypeError`）；`includes` 对无效索引读作 `undefined`。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.7（patch）—— **模块 Promise：共享的还是每个一个。**
  全量 test262 **18081 → 18101（98.6%）**，逐用例 **+20 / −0**，Promise 23 → 3 条。
  `all` 传每元素的 `onFulfilled` 但**共享** `reject`（`any` 是镜像，`allSettled` 两侧都每元素，
  `race` 两侧都共享）——测试拿函数身份直接比；`then` 的 getter 抛错要**拒绝**而不是抛给调用方，
  自解析同理（但 `Promise.resolve` 里用户 resolve 的异常要传播）。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.6（patch）—— **模块 String：`ToNumber` 而不是 `to_number`。**
  全量 test262 **18042 → 18081（98.5%）**，逐用例 **+39 / −0**，String 目录 33 → 1 条。
  `Value::to_number` 是**总函数**（不跑用户代码），拿它当规范的 `ToNumber` 用，于是「抛错的
  `valueOf` 该让调用失败」「`Symbol` 该是 `TypeError`」全丢了——`substring(0, new Boolean(2))`
  得空串、`fromCharCode(Infinity)` 饱和成 65535（`ToUint16` 该给 0）。另有 `IsRegExp` 守卫、
  模板 `raw` 的行终止符规范化、`[]` 是空字符类、`\k` 的 Annex B 退路。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.5（patch）—— **模块 Iterator：`IteratorClose` 的三件事。**
  全量 test262 **18023 → 18042（98.3%）**，逐用例 **+19 / −0**。`close()` 此前把「`return`
  不可调用 / 结果不是对象 / 自己抛错」全当成功（前两类该抛 `TypeError`），多迭代器关闭还要
  **关完并让第一个异常赢**；`zip`/`zipKeyed` 的源存在 `_list` 里而 `close_helper` 只看
  `_source`/`_inner`，`return()` 一个都不关；`reduce`/`join` 少了 `IfAbruptCloseIterator`。
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.4（patch）—— **模块 Function：`toString` 的源码区间。**
  全量 test262 **17971 → 18023（98.2%）**，逐用例 **+52 / −0**，Function 目录 494/496。
  严格函数的 `caller`/`arguments` 要看**函数体自己的**模式（`function f(){"use strict";}` 在
  sloppy 顶层也是严格的）；`"use strict"` 会**追溯式**地让参数表严格（`function(eval){…}` 是
  SyntaxError）；`toString` 的方法文本不含 `static`、类是构造函数对象本身（报整个类定义）、
  动态函数报拼出来的文本且 `)`/`}` 前必须有换行。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.3（patch）—— **模块 Object：`ToObject` 到处都在。**
  全量 test262 **17910 → 17971（97.9%）**，逐用例 **+61 / −0**，Object 目录 **100%**。
  七个静态方法都对手写的原始值快捷分支让步，`ToObject` 该抛的错与该给的包装原型全丢了；
  `EnumerableOwnProperties` 的键列表是快照、可枚举性要**逐个当场**问；`defineProperty` 里
  「有 `[[Get]]`」是存在性判断、`arguments` 的映射要先写回再断开、拒绝截断时仍要锁 `length`。
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.2（patch）—— **按模块推进 RegExp，挖出两个与正则无关的通用 bug。**
  全量 test262 **17872 → 17910（97.6%）**，逐用例 **+38 / −0**。① `(function(){ let s =
  \`${1}\`; })()` 这类**括号里的模板字面量**整份解析失败——`arrow_follows_paren` 的 token
  走查不认识 `${…}`；② `f(x = 1)` 在函数体里报 `undefined is not a function`——语句级
  「丢弃值」标志被嵌套赋值吃掉，`call` 于是把被调用者当参数。另有 `\k<name>` 命名反向引用
  （含前向引用）、组名里的 `\u` 转义要先解码再校验 `ID_Start`、`$<name>` 按模板取值、后行
  断言按反向匹配对齐。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.1（patch）—— **数组方法的「不物化」：`length` 是索引空间，不是缓冲区。**
  全量 test262 **17844 → 17872（97.4%）**，逐用例 **+28 / −0**。合法的数组型对象可以是
  「长度九千万亿、只放了三个元素」，规范里没有「先物化」这一步：`slice` 只碰
  `start..end`，`splice` 的移位只跑 `|deleteCount − insertCount|` 次，`reverse` 从两端各走
  一步。另外：`HasProperty` 曾有第二份实现（对代理跑错陷阱）、元素快路径没问「原型上有没有
  下标」、`Array.prototype.toString` 不是 `join`。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.17.0（minor）—— **「活」的集合与迭代器，以及「槽」不是「属性」。**
  全量 test262 **17761 → 17844（97.2%）**，逐用例 **+83 / −0**。迭代器的状态必须是
  **内部槽**（`next.call({})` 与 `Object.create(it).next()` 都该抛错），集合与 `forEach`
  必须是**活**的（删一个元素后下标不能跳过下一个——`[[MapData]]` 的删除是把槽置空，
  不是压紧）。另外：`Iterator` 计数参数的两条上界与关闭顺序、`Promise.prototype.finally`
  的 `Invoke(then)`、`ArrayBuffer.prototype.slice` 的 species。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.9**（minor）—— **「内部槽」和「脚本可见的操作」是两回事。**
  全量 test262 **17591 → 17761（96.8%）**，逐用例 **+170 / −0**。规范说要调用一个能跑
  脚本的操作（`LengthOfArrayLike`、`IsArray`、`ToObject`、`[[GetPrototypeOf]]`、包装对象的
  `ToNumber`），我们直接读了内部槽——在普通对象上答案一模一样，差别只在**代理**、
  **用户 getter** 和**包装对象**。同一个形状在八处重复（JSON 的 reviver/replacer/space、
  `__proto__` 的读写、`Object.prototype.valueOf`、`isNaN`/`isFinite`、`parseInt`）。
  另外：`Object.prototype.toString` 的两个半句顺序、迭代器原型的三个对象、
  字符串与 URI 函数全程 `Wtf8`、`new.target` 在原生函数里会漏。见
  [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.16.8（minor）—— **生成器的原型链少一层，`%AsyncIteratorPrototype%` 根本不存在。**
  `GeneratorPrototype` 14→0、`GeneratorFunction` 5→0、`AsyncGeneratorPrototype` 23→0、
  `AsyncGeneratorFunction` 6→0、`AsyncIteratorPrototype` 13→0。全量 test262
  **17530 → 17591（95.8%）**，逐用例 **+61 / −0**。test262 取 `%AsyncIteratorPrototype%` 的
  写法是 `Object.getPrototypeOf(Object.getPrototypeOf(generator.prototype))`——两个
  `getPrototypeOf` 就说明每个生成器函数有自己的 `prototype` 对象，我们这一层根本没有。
  顺带修掉：异步生成器方法的 `this` 校验要 `reject` 而不是 `throw`；拆开的状态机把请求队列
  弄丢了（体里重入的 `next()` 永不 settle）；`PromiseResolve` 会读 `constructor`；
  `yield`/`await` 出现在形参表里是早期错误。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 v0.16.7（minor）—— **代理的「穿透」：`target.[[X]]` 是内部方法，不是属性表。**
  `Proxy` 目录 **230/274 → 274/274**，全量 test262 **17472 → 17530（95.5%）**，
  逐用例 **+58 / −0**。没有 trap 时规范说 `target.[[X]](…)`，实现做成"读 target 的属性表"；
  代理自己的表是空的，所以对 proxy target 永远答 `undefined`，不变量检查也全部空转。
  九个内部方法各错一次，`[[GetPrototypeOf]]` 最狠（proxy 的 `proto()` 恒为 `None`，链在那里断掉）。
  同一条规则还藏在 `propertyIsEnumerable`、原型链回退 `lookup_key`、数组写入的内联快路径里。
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.6**（minor）—— **`Array` 的三个「顺序」错误：`splice` 的三阶段、`reverse` 的 `Get`、`toReversed` 的降序读。**
  `splice` 写成"先设 length 再写元素"，于是缩短时旧尾巴还在（`length` 把第 2 步隐藏了）。
  `padded_elements` 读密集向量而不走 `HasProperty`+`Get`，于是 `Array.prototype[1] = 1;
  [0].reverse()` 看不到原型链上的元素。`toReversed` 必须**降序**读、升序写，且 `ArrayCreate`
  在**读任何索引之前**（超长 `length` 是 `RangeError`）。test262
  **17399 → 17406（94.8%）**，逐用例 **+7 / −0**；`toReversed` 现在 17/17。
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.5**（minor）—— **`v` 模式此前只是"`unicode = true` 的别名"，而它的类语法有两组早期错误。**
  `( ) { } / |` 在类内必须转义；保留标点的**双写**（`[!!]`/`[##]`/`[a^^]`）是未来运算符占位，必须报错——
  但 `[^^]` 合法（那是取反加一个 `^`），`[&]` 合法而 `[&&]` 非法。顺带查出 `RegExp.prototype` 不是
  `RegExp`：十个访问器全错，flag getter 该答 `undefined`、`source` 该答 `"(?:)"`。`source` 还要转义
  `/`→`\/`、换行、回车；`u` 模式下 `\ud834\udf06` 要合并成一个码点。`exec` 的 `lastIndex` 是
  `ToLength`（钳位）而不是范围检查。test262 **17343 → 17399（94.5% → 94.8%）**，
  逐用例 **+56 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.4**（minor）—— **`Set` 七个 set-like 方法的两条路都是可观察的，`Iterator` helper 的两条关闭规则方向相反。**
  `intersection`/`difference`/`isDisjointFrom` 的 `size` 比较不是优化：一条路从不调 `other.keys()`，
  另一条从不调 `other.has`，走错就报错。而 `GetSetRecord` 之后必须**重读** `this`——这些方法都在和
  用户代码交错。`symmetricDifference` 的形状也和直觉相反（不是"两个差集的并集"）。`Iterator` 那边：
  回调抛错**要**转发源的 `return`，源的 `next` 抛错**不要**（helper 是 generator，完成态的
  `return()` 是 no-op）——一个标志表达不了两件事。计数参数也不是 `ToIntegerOrInfinity`：
  `NaN`/`undefined` 要 `RangeError`，`Infinity` 要接受。test262
  **17284 → 17343（94.2% → 94.5%）**，逐用例 **+59 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.3**（minor）—— **`Object.freeze` 手写版三处都不是规范的动作，`%ThrowTypeError%` 只有一个入口而我们没有。**
  13 条用例靠 `Object.getOwnPropertyDescriptor(function(){"use strict";return arguments;}(),
  "callee").get` 找 `%ThrowTypeError%`——严格模式 arguments 根本没有 `callee` 访问器。补上后
  发现那个函数也不冻结（`length`/`name` 必须全 false）。而 `freeze`/`seal`/`isFrozen`/`isSealed`
  全都用 `own_keys()`（只返回字符串键），所以 `Object.freeze(o); o[sym] = 2` 存进去了；
  手写版还绕开了代理的三个陷阱、数组元素的描述符、以及"非对象一律冻结"（`isFrozen(null)`
  是 `true`）。顺带修 `ArraySpeciesCreate` 把非对象 `constructor` 当默认、`concat`/`flat`
  在物种创建**之后**才读 `@@isConcatSpreadable`、`slice`/`receiver_copy` 的 `ToIntegerOrInfinity`
  跳过 `ToPrimitive`、`splice` 对非数组 receiver 改不动 `length`。test262
  **17233 → 17284（93.9% → 94.2%）**，逐用例 **+51 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.2**（minor）—— **TypedArray 的整数索引不是属性，我们却按属性处理了六个内部方法全缺。**
  §10.4.5 的 `integer-indexed exotic object` 在引擎里一条都没实现：索引掉进普通路径，于是
  `Reflect.defineProperty(ta, "0", {get})` 装上了访问器、`ta["-0"] = 1` 造出一个叫 `"-0"` 的
  属性、`delete ta[0]` 真去删、`"1.5" in ta` 走原型链、`getOwnPropertyDescriptor(ta, "0")`
  答 `undefined`。抽出 `IsValidIntegerIndex` 一个谓词收口六个方法（键的判据必须是
  `CanonicalNumericIndexString`——`"-1"`/`"1.5"`/`"-0"` 是**数字但无效**，所以原型链不查）。
  顺带撞出两处真实协议错误：`OrdinarySet` 的第 2 步是**派发**到原型 `[[Set]]` 而不是自己查找，
  以及 `Reflect.set` 的返回值被丢掉（只读属性答 `true`）。test262 **17000 → 17233
  （92.6% → 93.9%）**，逐用例 **+233 / −0**；六个 internals 子目录全部 100%。
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.16.1**（minor）—— **四个「一个属性、一个方法」的缺口，以及它们照出来的四个既有缺陷。**
  `Math.f16round` 缺失而它要舍入的 `Float16Array` 早就有了；`Set.groupBy` 是 `Map.groupBy`
  的孪生；`RegExp.prototype[@@search]` 是 `@@replace`/`@@split` 之后同一族里最后一个还在直接
  扫编译好的匹配器的;`Error.prototype.stack` 在参考里是**访问器**而我们是构造时就装好的数据
  属性。顺带撞出：`f64_to_f16` 把 65505–65519 编成 Infinity、`Reflect.get` 丢掉第三个
  receiver 参数、`setter` 要的 `SetterThatIgnoresPrototypeProperties`（§7.3.40）引擎里根本
  没有、以及引擎自己抛的错误 `Error.isError` 答 `false`。test262 **+59 / −1**（−1 是
  macOS 基线上 `ulimit -v` 静默失效留下的差异，见 §4.32），内建面门禁 9 → 4。
- 📌 **v0.16.0**（minor）—— **引擎的内建面从来没跟参考逐属性比过，三个「整个属性不存在」因此各自活过至少一个发布。**
  `String.prototype.toLocaleLowerCase` 不存在时，52 条 test262 全部以 `undefined is not a
  function` 报出——看着像调用方的 bug。新门禁 `scripts/builtin-surface.py` 把两边的每个内建
  对象、每个自有属性连同描述符形状逐条 diff，进 `check.sh`；快照从参考二进制录，`KNOWN`
  补上了不删就报 `STALE`。这一版补掉 31 条内建属性、两个被 skip 表盖住的提案
  （`Promise.allKeyed`、`Uint8Array` 的 base64/hex）、`JSON.rawJSON` 与 reviver 的
  `context.source`。test262 **16581 → 17000（92.6%）**，可运行分母 18232 → 18357，
  见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.15.3**（patch）—— **`done` 为真之后还去读 `value`：终局那一步的属性 getter 被多跑一次。**
  §7.4.3 只在 `done` 为假时读 `value`。多读的这一次让 `new AggregateError(三步迭代器)`
  收集到三个值而不是两个；更要命的是 `value` getter 若抛错，本来正常的遍历会在收尾时
  炸掉。整个 `Iterator.prototype` 家族共用这条路径，**一处修完同时清掉 19 个用例**，
  `Iterator/concat`、`zip`、`zipKeyed` 一并带好。**+19 / −0**，见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.15.2**（patch）—— **`Array.from` 的求值顺序反了：先收集完再映射，于是遇到不结束的迭代器就挂死。**
  规范 §23.1.2.1 是 `next`/映射/写属性**三步交错**。旧实现读干迭代器再跑映射，所以
  `Array.from(永不结束, () => { throw x })` 不会抛 `x`，而是永不返回——这是本轮之前
  唯一剩下的 hang。同一个顺序错误还让 `IteratorClose` 从不被调用（`closeCount` 恒为 0）、
  mapper 的下标参数不对。顺带修了「mapper 非可调用时静默通过」和「`Construct` 多传一个长度参数」。
  `Array/from` 从 35/46 到 **46/46**，**+20 / −0**。见 [`CHANGELOG.md`](CHANGELOG.md)
- 📌 上一版 **v0.15.1**（patch）—— **`Array` 的整数限制（2^53-1）检查整族缺失：3 个方法挂死，2 个静默写坏 length。**
  `var a = []; a.length = 2**32 - 1; a.unshift(1)` 让调用**永不返回**。`push` 不抛错，
  直接把 `length` 写成 `2^53`——一个不再精确可表示的整数。规范在 §23.1.3.34 等处的
  `len + argCount > 2^53 - 1` 检查一条都没有，`splice` 抛的还是 `RangeError` 而非 `TypeError`。
  **test262 的 3 个 hang 全在这里**，修后清零；另 4 个方法（`fill`/`indexOf`/`lastIndexOf`/
  `copyWithin`）的循环上界是 `length`，同样挂死，按既有 `MAX_ARRAY_LIKE` 惯例加界。
  这里踩过一个坑值得记：第一版按**区间大小**拒绝，把 `{0:0, length:Infinity}` 这种
  「索引 0 就命中」的合法用例也拦了，**−9 回归**；改成按**迭代次数**计界才既保住早期退出、
  又拦住真挂死。**+10 / −0**，见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.15.1 段
- 📌 上一版 **v0.15.0**（minor）—— **一个会让宿主进程 abort 的缺陷：`JSON.stringify` 遇到循环引用时栈溢出。**
  `var a = {}; a.self = a; JSON.stringify(a)` 让**宿主进程** `fatal runtime error: stack
  overflow, aborting`。沙箱的三道配额（CPU、64 MB 内存、JS 栈）一道也拦不住——递归发生在
  Rust 侧，根本还没轮到 JS 栈。现在按 §25.5.2 抛 `TypeError: circular reference`，用对象身份
  比对，共享引用与同形对象不受影响。
  同批修掉四个规范缺口：**`Error.cause`**（ES2022 §20.5.1.1，此前静默丢弃，错误链无声断开）、
  **`Map.groupBy`**（ES2024，有 `Object.groupBy` 而独缺它）、**`arguments` 映射形参**
  （§10.4.4，文档自认的唯一一条「错答案」：`(function(a){arguments[0]=2;return a})(1)` 答 1）、
  **`Function.prototype.toString`**（§20.2.3.5，脚本函数此前一律答 `[native code]`）。
  **test262 90.6% → 90.8%，逐用例 +29 / −0**，`arguments-object` 226/263 → **256/263**。
  见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.15.0 段
- 📌 上一版 **v0.14.4**（patch）—— **`RegExp.prototype[Symbol.split]` 从不克隆、从不调 `RegExpExec`；顺带查出 `ToString(Symbol)` 在七个地方没抛 `TypeError`。**
  `var r = /a/; r.exec = () => null; "abc".split(r)` 答案是对的（`["abc"]`），但 `exec`
  一次都没被调用。按 §22.2.6.14 重写：`SpeciesConstructor` 造 sticky 克隆，对克隆逐次
  `RegExpExec`。三处细节写错就是错答案：`limit` 是 `ToUint32`（`-1` 保留全部、`2**32` 才是空）、
  克隆的 `flags` 要补 `y`、扫描位置回到 `p` 而不是 `e`。
  **一个只有探针设计对才看得见的 bug**：`Construct(C, …)` 的 `newTarget` 最初传了
  `%RegExp%`，克隆便永远是普通 `RegExp`，子类原型上的 `exec` 走不到——而**结果看起来是对的**。
  第一版探针观察 receiver 上的 `exec`（那个本来就不会被复制，什么也看不见），改成观察子类
  原型上的 `exec` 后立刻变红，并用反向验证确认它真会红。
  同族第二个 bug：`flags` 为 Symbol 时应抛 `TypeError`，我们有的抛 `SyntaxError`、有的**不抛**；
  7 处 `ToString(Get(rx, "flags"))` 统一换成 `checked_to_string`。
  **`Symbol.split` 一族 44/44 通过**（剩 2 条 SKIP 是 runner 缺 `$262.createRealm`），
  **test262 90.4% → 90.6%，逐用例 +34 / −0**，`regexp-dispatch.py` 53 must + **0 gaps**。
  见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.14.4 段
- 📌 上一版 **v0.14.3**（patch）—— **写全局变量每次都线性扫描装着全部内建的全局属性表。**
  用计数器量出来热点不是 `o.x` 读：`s` 是**全局** `var` 时 `own_property_key` 被调
  **20,000,036** 次，改成局部变量后是 **32** 次——读全局早有按 slot 的缓存（M12b），
  **写全局没有对应物**。修法是把读侧镜像到写侧：**`global:write` 1958 ms → 466 ms（4.2 倍）**。
- 📌 上一版 **v0.14.2**（patch）—— **`RegExp.prototype[Symbol.replace]` 从不调用 `exec`。**
  `var r = /a/; r.exec = () => null; "abc".replace(r, "X")` 答案是对的（`"abc"`），
  但那个 `exec` 一次都没被调用。上一版的 `@@matchAll` 是**属性不存在**（响亮失败），
  这一版是**属性在、行为错**（安静答错）：`symbol_replace` 用编译好的 matcher 直接扫描，
  于是 `exec` 从不被调用、`lastIndex` 从不写回、`global`/`unicode` 读编译时的 flags 而非
  属性。重写后按规范的字面步序读属性（`ToString(string)` → 替换值强制 → `flags` →
  `global` → 仅全局分支读 `unicode`），因为用例就在断言这个顺序。
  顺带修掉两个同源错答案——**不是想出来的，是全量差分逼出来的**（第一版 −2 回归）：捕获
  要来自 `LengthOfArrayLike` 而非内部数组长度；未参与的命名组展开成空串而非 `"undefined"`
  （写错让 `"abcd"` 变成 `"undefinedcd"`）。**test262 90.2% → 90.4%（16453 → 16488），
  逐用例 +35 / −0。** 门禁 `scripts/regexp-dispatch.py` 28 → 49 条并新增 `GAPS`；
  `@@split` 同类问题**如实登记为已知缺口**（27/44 失败），不假装没有。
  见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.14.2 段与
  [`docs/test262-status.md`](docs/test262-status.md) §4.40
- 📌 上一版 **v0.14.1**（patch）—— **`RegExp.prototype[Symbol.matchAll]` 整个属性不存在。**
  而 `[...s.matchAll(/x/g)]` 抛出的 `TypeError` 说的是「regexp must have the 'g' flag」，
  把责任指向调用者，尽管那个正则就是 global 的。顺着这一个入口挖出五个安静出错的地方：
  `String.prototype.{match,matchAll,search}` 各有字面匹配快速路径（规范要
  `RegExpCreate(P, flags)` 后 `Invoke(@@which)`），于是 `"a.b".match(".")` 把 `.` 当字面量、
  `"ab".match("[")` 返回 `null` 而不是 `SyntaxError`、`"abc".match()` 返回 `null` 而不是
  `[""]`；全局分支 push 整个 exec 数组（规范要 `ToString(result[0])`），于是
  `"aa".match(/a/g)` 成了 `[["a"],["a"]]`；`flags` 读内部槽而非逐个 `Get(R, name)`，
  绕过用户定义的 `global` getter；`new RegExp` 用内部槽判 `IsRegExp`，不跑 `@@match` getter。
  **test262 89.6% → 90.2%（16330 → 16453），逐用例 +123 / -0。**
  同一版补上门禁 `scripts/regexp-dispatch.py`（28 条探针，进 `check.sh`）——这一族能活这么
  久不是偶然，三个 runner 都恰好绕开它。**期望值不是手抄的**：每条探针的答案是参考实现自己
  的输出，有参考构建时每次运行都重新求一遍并比对。它当场抓到 test262 **没抓到**的一个 bug：
  `"𠮷".match(/./g)` 的两个半代理对被压成 U+FFFD（`charCodeAt` 是 `65533,65533` 而不是
  `55362,57271`），因为 `ToString(result[0])` 走了 lossy 的 `String` 路径——test262 那几条
  只比 `length` 和 `===`，看不出码元被换了内容。
  见 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.14.1 段与
  [`docs/test262-status.md`](docs/test262-status.md) §4.39
- 📌 上一版 **v0.14.0**（minor）—— **M16 完成：宿主层在 Windows 上有门禁了。** 更早的
  `quickjs-host` 在 Windows 上是 **40 个编译错误**，`os` 模块整个不存在；这一版它在 MSVC 上
  编得过、跑得过，CI 的 `host (windows-latest)` 从 `continue-on-error` 变成真门禁。做法不是
  「把 `rustix` 换成 Windows API」，是**把平台差异收到三个点**（`sys.rs`：`errno`、`Handle`、
  `oflag`），上面全部只写一次；`os`/`std` 的导出面按参考的 `_WIN32` 分支**逐函数** `cfg`，
  不再让整模块消失——模块级 `cfg` 让「缺什么」不可见，而它已经不可见了两轮。
  同一版修掉两处「编译得挺好、行为是错的」：`std.popen` 硬写 `sh -c`（出厂 Windows 的 `PATH`
  里没有 `sh`，每次调用 `ENOENT` 却返回 `null`、把错推给脚本）、以及 `os.setReadHandler` 在
  Windows 上接受非 stdin 的 fd（handler 永不触发，而事件循环只等 stdin）。
  另外 `-d`/`--dump` 从「被解析、存进 `Options`、没有任何一处读它」（输出零字节）变成输出参考
  形状的内存报告：`quickjs-gc` 多一个 `visit_fn`、`Heap::for_each_live` 把每个活动盒子以
  `&dyn Any` 交出来（参考的 `JS_ComputeMemoryUsage` 同样是遍历 `gc_obj_list` 再按类型分派），
  `JS_ComputeMemoryUsage` 因此从「填两个字段、其余为 0」变成填全部——**这是新增 `pub` 面加一处
  行为变更（`malloc_limit` 的「没设」从 `0` 改成参考的 `-1`），所以是 minor 不是 patch**。
  **test262 这一版自身没有重测**：它发布时仍是 **89.6%（16330/18232）**，基线文件与
  v0.13.1 是同一份——那一版的价值在「让缺口显形」，不在「多通过了几条用例」。+123 例是
  紧随其后的 v0.14.1 带来的。
  原因与取舍写在 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.14.0 段，缺口诊断在
  [`docs/test262-status.md`](docs/test262-status.md) §4.37/§4.38 与
  [`docs/m16-plan.md`](docs/m16-plan.md)
- 📌 上一版 **v0.13.1**（patch）—— 无 API 变化，只修一致性。test262 可运行通过率
  **88.2% → 89.6%（15720 → 16330 / 18232）**，逐用例 **+612 / -2**（那 2 条在
  v0.13.0 的 HEAD 上同样失败，见下）。**通过率不能与 88.2% 直接相减**：分母从 17823
  涨到 18232，因为 `resizable-arraybuffer` 不再按 feature 跳过，409 条原本「跑不通」的用例
  进入了可运行集合；可比的是逐用例差分。三批改动是同一个根因家族：
  **`TypedArray` 是缓冲区上的一扇窗，而代码把它当普通数组**。
  第一批补上 resizable `ArrayBuffer` 的**视图语义**（长度跟随缓冲区、放不下即越界、
  `ValidateTypedArray` 对越界视图抛 `TypeError`、`transfer`/`transferToFixedLength`/`detached`，
  M8 最后一个挂着的缺口）、**非 `u` 正则按 UTF-16 码元匹配**（`/^.$/` 不再匹配 U+10300，
  case folding 按方言分叉，`regexp-modifiers` 70/70 全绿），以及一个被「RAB 缺口」藏起来的
  **编译 bug**：`{ function g(){} }` 的函数声明被外层作用域的 scope-enter 丢掉（Annex B.3.3），
  test262 里 `for (const ctor of ctors) { function f(){} … }` 这一整族用例因此从未跑对过。
  第二批是它的续集：`TypedArray` 的方法**每一次参数转换都会跑脚本**，而脚本可以 resize 缓冲区
  ——九个读参数的 `to_number()` 换成真正的 `ToIntegerOrInfinity`，六个方法「转换后还认不认旧长度」
  各有规定（`slice` 复制的是**字节**、`copyWithin` 的源端用新长度而目标端用旧长度）。
  顺带修掉 `Object.prototype.toLocaleString`（它答 `this.toString()`，此前是 `toString` 的别名）、
  `Reflect.set` 丢掉 receiver、以及整数索引对象的 `in`/`ownKeys`/`[[Set]]` 三条规则。
  第三批接着补 `Array.prototype` 在 typed array 上的两种语义：`reverse`/`splice`/`sort`
  的**写回目标是 receiver**（原来写在一个马上丢掉的副本上，`Array.prototype.reverse.call(ta)`
  因此什么也没改），以及迭代方法逐步先 `HasProperty` 再 `[[Get]]`——缓冲区收缩后消失的
  索引在 `[[HasProperty]]` 下是 absent、在 `[[Get]]` 下是 `undefined`，`every` 必须跳过它；
  `reduce` 顺带改成惰性取值，回调里的 `resize` 从此可见。
  原因与取舍写在 [`CHANGELOG.md`](CHANGELOG.md) 的 v0.13.1 段
- 📌 上一版 **v0.13.0** —— **一致性上了一个台阶**：test262 可运行通过率
  **88.2%（15720/17823）**，逐用例与上一份基线相比 **+547 / -0**。这一轮六个根因：
  `Symbol.species` 全家桶与 `ArraySpeciesCreate`（`class A extends Array` 的派生实例终于是 `A`）、
  `NewPromiseCapability(C)`（`Promise.all.call(Sub, …)` 由 `Sub` 决定 capability；
  `Promise.all(false)` reject 而不是同步抛）、`ArrayBuffer.isView`、五处被吞掉的 abrupt completion
  （`HasProperty` 写成 `[[Get]] != undefined`、`push`/`fill` 改的是拷贝）、ES2025 的
  `(?ims-ims:…)` 正则修饰符（63 条用例 54 条转正）、以及
  `for (const x of …)` 每次迭代的新绑定（闭包此前捕获到最后一个值）。
  顺带修掉一个"接受了但被忽略"的选项 `--no-unhandled-rejection`，并纠正了尺子的口径
  ——原因写在 [`CHANGELOG.md`](CHANGELOG.md) 与 [`docs/test262-status.md`](docs/test262-status.md) §4.33。
  性能：14 个用例 **0.09×–0.61× C 版**（换机器后按**指纹 C** 重测并重记基线，见
  [`docs/m12-plan.md`](docs/m12-plan.md) 最后一节；`array:push` 因为改写接收者掉到 0.07×，
  补了元素向量快路径后回到 0.21×）。**NFR-2 的 0.5× 整体仍未达标**，且判据不下调：
  低于 0.15× 地板的是 `property:polymorphic` 0.14、`property:method-call` 0.14、
  `global:write` 0.14、`call:recursion` 0.09（实测下限口径）
- 📌 上一版 **v0.10.1** —— **限制真的会停住**：`--memory-limit` / `--stack-size` 不再是
  帮助里的谎话。`var a = []; for(;;) a.push(1.5)` 现在抛可 `catch` 的 `InternalError: out of
  memory`，深递归抛 `InternalError: stack overflow`（参考的错误形状，不是 V8 的字符串）。
  顺带修掉两个**合法程序拿错答案**的稀疏数组错误。性能（v0.10.1 时、指纹 B 记录）：
  13 个用例 0.12×–0.47× C 版
  （`string:concat` 0.52、`dispatch:empty-loop` 0.39 最快；`call:recursion` 0.10 最慢），
  **NFR-2 的 0.5× 整体未达标**，差距是通用调用路径（每次调用 1852 条指令对参考的 138 条），见 [`docs/m12-plan.md`](docs/m12-plan.md) §4
  与 [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md)
- 📌 上一版 **v0.9.0** —— **能交付成品了**：JS 编译成**不依赖源码的可执行文件**
  （`qjsc` 等价），脚本与模块都行——`-m` 把整张 `import` 图连同数据模块一起打包，产物启动时
  按名字注册，运行期不读文件、不带解析器。产物与 `qjs`/`qjs -m` 的 stdout、stderr、退出码
  逐字节一致（10 组整进程对拍）。此前已到位：语言（私有类元素 `#x`、两个变量环境、
  async generator 请求队列，`language` 可运行通过率 **91.0%**）、`std`/`os` 宿主 API 与
  `qjs -i` 的 `repl.js`、class（含 `static { }`）、解构、generator、`Proxy`、`Promise`/async、
  `for await`、ES 模块（`import`/`export`、循环导入、`import()`、JSON/text 模块）、`RegExp`、
  `Symbol`、`Map`/`Set`、`BigInt`、TypedArray（`DataView`、29 个数组方法中的 28 个）、
  `Iterator` helpers、`Array.fromAsync`
- 🚧 当前进度：**M0–M6、M9、M10a/M10b、M11、M12a 已完成，M12b 进行中（十一轮，0.09×–0.40×）**；
  M7/M8 各有残留，M10c 早期错误是按批推进的长尾。下一步见
  [`docs/m12-plan.md`](docs/m12-plan.md) §5——按“收益 × 可验证性”排，不是按“看起来像优化”排
- 🔁 换一台机器接手：先跑 `./scripts/setup-oracle.sh`——**否则差分与基准只会打印 SKIPPED
  而不是失败**。开箱步骤见 [`handoff.md`](handoff.md) §5
- 📄 变更记录：[`CHANGELOG.md`](CHANGELOG.md)

## 已确认决策

| 决策点 | 结论 |
|---|---|
| API 形态 | 惯用 Rust API 为主；C ABI 兼容层做独立 crate（M15） |
| 功能范围 | 全量：核心 ES2025 + Temporal + Intl（ECMA-402/CLDR，独立 feature） |
| 字节码 | 自有稳定格式，不与 C 版二进制互通；保留 qjsc AOT |
| GC | `Rc` + 循环回收（引用计数 + trial-deletion），确定性释放 |

## 里程碑状态

| 里程碑 | 内容 | 状态 |
|---|---|---|
| M0 | 工作区骨架、`quickjs-gc`（Gc/WeakGc/循环回收）、差分测试框架、`qjs` 选项面 | ✅ |
| M1a | 词法分析器（ES2025 全量词法） | ✅ |
| M1b | AST + 解析器 + early errors + 作用域分析 | ✅ |
| M2 | 字节码编译器 + 作用域解析 + 序列化 | ✅ 逐 opcode 差分通过 |
| M3 | VM 核心（调用/对象/异常/闭包/原型） | ✅ `qjs` 能执行 JS |
| M4 | 内建库第一波（Object/Function/Array/String/Number/Math/JSON/Error/Reflect） | ✅ `test_builtin.js` 的 M4 部分 229/237 语句通过 |
| M5 | ES6+ 运行期（class/generator/async/迭代/解构/模板/Proxy） | ✅ 私有类元素 `#x` 已在 M10a 补齐 |
| M6 | 模块系统 + 动态 `import()` + JSON/text 模块 | ✅ `hello_module.js` 与参考逐字节一致 |
| M7 | 正则引擎 + Unicode 表 | 🟡 `RegExp` 可用；Unicode 属性表（`\p{…}`）**613/613**，含 `v` 模式 emoji 字符串属性（`\p{RGI_Emoji}` 等 7 个，`RGI_Emoji` 按规范实现为其余 6 个的并集）；`v` 模式集合运算（差/交/`\q{}`）、**lookbehind（含变长）**、**命名捕获组**（`m.groups` / `$<name>`）、**`RegExp.escape`** 均已补；**`\uXXXX` 字符串字面量现已保留孤立代理**（`Wtf8` 下沉到 `quickjs-parse`，字面量/AST/常量池/运行时同一表示）。Unicode 归一化（`String.prototype.{normalize,isWellFormed,toWellFormed}`）已实现，四种形式对 `NormalizationTest.txt` 全量一致，见 `scripts/normalize-conformance.py`。`String.prototype.replaceAll` 与 `$` 展开的共用实现 `GetSubstitution` 已补（`replaceAll` 45/45、`replace` 55/55，全部按 UTF-16 码元），正则子类的 `@@replace` 也因此可达。**ES2025 的 `(?ims-ims:…)` 修饰符已实现**（匹配器把"生效 flags"作为递归参数传下去；63 条用例 54 条转正），`\b` 的 `WordCharacters` 也按规范收成 ASCII 加折叠 orbit。**非 `u` 模式现按 UTF-16 码元匹配**（匹配单位由 flags 决定；case folding 按方言分叉，`\u017F`/`U+212A` 两个 ASCII 跨越就是完整的表），`regexp-modifiers` 70/70，逐条记在 [`docs/test262-status.md`](docs/test262-status.md) §4.34。 |
| M8 | BigInt / TypedArray / ArrayBuffer / WeakRef | 🟡 BigInt/TypedArray/DataView 可用，`WeakMap`/`WeakSet`/`WeakRef`/`FinalizationRegistry` 已补；resizable `ArrayBuffer` 的构造/`maxByteLength`/`resizable`/`resize` 已补（M15 S5 需要），`ArrayBuffer.isView` 也已补（且按规范**拒绝代理**），缺的是 resizable 的视图语义与 `TypedArray` 个别方法 |
| ~~M8.5~~ | ~~`Atomics` / `SharedArrayBuffer`~~ | ❌ **不做**（见下） |
| ~~M9.5~~ | ~~`os.setReadHandler`/`setWriteHandler`~~ | ❌ **不做**（见下） |
| **M9** | **`std`/`os` 宿主模块 + 事件循环（timer）+ CLI + REPL** | ✅ 拆解与验收见 [`docs/m9-plan.md`](docs/m9-plan.md) |
| **M10** | **语言收尾：私有类元素 `#x`、test262 尺子、早期错误收口** | ✅ M10a/M10b 完成（`language` +6468）；M10c 早期错误是长尾，按批推进、不设完成日 |
| **M11** | **字节码 AOT（qjsc 等价）** | ✅ 脚本与模块都出可执行文件，产物与 `qjs script.js`/`qjs -m script.js` 的 stdout/stderr/退出码逐字节一致（10 组整进程对拍）。BJSON 划归 M15（它是 C API 能力，见 [`docs/m11-plan.md`](docs/m11-plan.md) §5） |
| M12 | 性能优化（内联缓存、NaN boxing、字符串就地追加、peephole）+ 资源限制（`--memory-limit`/`--stack-size`） | 🟡 **资源限制已完成**（M12a）：两个选项真正生效，溢出与超限都是可 `catch` 的 `InternalError`。性能（M12b）十三轮后 **0.10×–0.58×**（指纹 C；换机器前的指纹 B 记的是 0.12×–0.47×；**2026-12-21 Linux 指纹 D 上 v0.29.6 实测为 0.14×–0.92×**，① 的 0.10× 地板 14/14 达标，② 已放弃）（预解码 + 超指令 + 寄存器化 pc + 帧回收 + 全局缓存 + cell 检查内联 + 字符串就地追加 + 属性内联缓存 + 数组元素快路 + 原型命中缓存 + 写路径捷径 + `Call` 接回快循环 + `pop_frame` 原地回收），**NFR-2 ① 的地板 2026-12-21 下调为 0.10×；v0.29.6 实测 14/14 达标；② 离散度已于 2026-12-21 放弃（最慢/最快仍作诊断）；v0.29.18 的 P4 S1 把 `global:write` 从 0.14× 抬到 0.20×，0.15× 阶段目标 14/14 完成（最慢 0.15×），0.25× 仍为 3/14；v0.29.19 的 P4 S2 测量 11 条低于 0.25× 的用例并判 no-go，S3 未授权（见 `docs/p4-plan.md`；NFR-2 ③ 于 2026-12-23 正式豁免为 1.0 门禁、仅作诊断）**；M17 平帧把帧缩到 160 字节并取消普通调用的值缓冲分配（见下方 M17 行），离散度 ② 虽已放弃，其 profile 记录仍保留：`call:recursion` 的自耗 39.5% 是 `execute` 这个符号（含内联的臂体）——2026-12-16 的两个 spike 把「换分派形状」的四条假设全部否掉，还留下每条记录 **2.3×** 未归因——**v0.26.0 把它拆开了**：2.09× 指令 × 0.75× IPC，都在三个融合臂的出圈调用上，修掉后是 **1.34× 指令 × IPC 0.97**、`dispatch:empty-loop` 0.37 → **0.68×**；**v0.27.0 又把剩下的 208 条指令按桶数清**（静态 trace），把「槽位是否被捕获」这个编译期答案搬到预解码，**52.11 → 41.61 条/记录**（对参考 **1.07×**），`dispatch:empty-loop` **0.90×**（见 [`docs/spikes/`](docs/spikes/README.md)、[`docs/m12-plan.md`](docs/m12-plan.md) 指纹 D 续 4–续 8）。帧缓存与 `unsafe` 操作数栈两条路线均已实测否决（见 [`docs/requirements.md`](docs/requirements.md) §4「NFR-2 的已知缺口」、[`docs/m12-plan.md`](docs/m12-plan.md) 第九至十二步、[`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md) §26） |
| M15 | C ABI 层 | ✅ M15 完成（S1–S7）：**三个验收驱动 `test_fib.js`/`test_point.js`/`test_bjson.js` 全部与参考实现逐字节一致**；**参考实现的 211 个 `JS_*` 导出符号全部导出**，加上 11 个 `js_*` 分配器入口和 1 个 `JS_IsException` 共 223 个，逐个写在 `crates/quickjs-capi/tests/symbols.rs` 的 223 行表里——196 个行为一致、17 个部分实现、10 个在位但拒绝（SharedArrayBuffer/自定义分配器等引擎没有的东西，逐条给理由；`Intl`/`Temporal` 两条随 M14/M13 转为「行为一致」，要 `intl`/`temporal` feature 编进来才答 `0`）；另外 `crates/quickjs-capi/tests/c/embed.c` 是**不经过 qjs、自己建 runtime/限额/中断**的 C 宿主，`--embed` 用两套库各编一遍、输出逐字节相同：计划见 [`docs/m15-plan.md`](docs/m15-plan.md)（编号跳过 M13/M14：那是当时已取消、现在已重新排期的 Temporal/Intl；M15 不依赖它们，编号不复用） |
| **M16** | **Windows 宿主层（方案 C）** | ✅ **完成（2026-12-03 验收闭环）**：`quickjs-host` 的 `_WIN32` 分支对齐 C 版 `quickjs-libc.c`——`os`/`std` 逐函数 `cfg`（不再整模块消失）、`sys.rs` 收三处平台差异（`errno`/`Handle`/`oflag`）、`os.setReadHandler` 的 stdin-only 语义；10 个 crate 在 Windows 上零错误零警告，CI 的 `host (windows-latest)` 是真门禁。`Worker`/`exec`/`pipe`/`lstat` 等与参考的 `_WIN32` 分支同样不做。**Windows 的验收口径是「文件面等价」而不是「与参考逐字相同」**（参考解释器是 Unix C 构建，在 Windows 上编它会把 MinGW 与 ucrt 的差异混进逐字比较里）：`test_std.js` 里不需要 oracle 的断言全部搬成两边都跑的 Rust 用例，27 条在 windows-latest 上执行。见 [`docs/m16-plan.md`](docs/m16-plan.md) §9 / §9.1 |
| **M13** | **`Temporal`** | ✅ **完成（v0.23.0 的 A–F 六期 + v0.24.0 补上最后一条）**：接到 [`temporal_rs`](https://crates.io/crates/temporal_rs) 上（Boa 与 V8 都在用），自己做绑定层。规模 6677 条（`built-ins` 4626 + `intl402` 2051），参考过 6664；**我们 6677/6677（100%）**——`test/built-ins/Temporal` **4626/4626**、`test/intl402/Temporal` **2051/2051**（最后那条 `Duration.prototype.toLocaleString` 随 v0.24.0 的 `Intl.DurationFormat` 转绿），参考自己不过的那 13 条**全过**。A 期 537/538 → B+C 3565 → **D**（`ZonedDateTime`，+811/−1）4375 → **C 收尾**（`Duration` 545/545、`relativeTo`）4624 → **E**（`toLocaleString` 接 Intl）4626；**F** 逐条复跑参考确认那 13 条，并把 `JS_AddIntrinsicTemporal` 改成按 feature 答 `0`/`−1`。两个主套件 18406/18406 与 23740/23740 无回归。计划与逐期记录见 [`docs/m13-plan.md`](docs/m13-plan.md) §11 |
| **M17** | **性能第二阶段：平帧（flat frame）** | ✅ **M17.1–M17.3 完成（v0.29.6，计划见 [`docs/m17-plan.md`](docs/m17-plan.md)）**：每个活跃帧的参数、局部槽与操作数栈改为 `Interp.values` 上连续的区间（`values_base`/`operand_base`），`Frame` 224 → **160 字节**，普通调用不再分配三个 `Vec`；生成器挂起帧改用 `DetachedFrame`，挂起/恢复时拷贝槽位；同期落地单 `Gc<BytecodeFunction>`、lazy sloppy `this`、dead-slot 方法调用与 `LtArgImmJump` 融合。`BENCH_REPEAT=3 --assert`：`call:recursion` **0.20×**（v0.29.2 0.11×）、`property:method-call` 0.16×、`dispatch:empty-loop` 0.92×；① 14/14、③ 无回归，② 已放弃（最慢 `global:write` 0.14× 对最快 0.92×，仅作诊断），④ 到 v0.29.6 只差 `global:write` 一条（v0.29.18 的 P4 S1 已补上，0.15× 阶段完成）。两个主套件逐用例 −0，`test/staging` 1270/1384 与 78 条 parity gap 不变 |
| **M14** | **`Intl`**（ECMA-402） | ✅ **期 0/A/B/C/D/E/F 全部完成（v0.20.0–v0.25.0）**：`Intl` 十个构造器（`Locale`/`NumberFormat`/`DateTimeFormat`/`Collator`/`PluralRules`/`ListFormat`/`RelativeTimeFormat` + E 期的 `Segmenter`/`DisplayNames`/`DurationFormat`）全部可用，`Intl.Locale` 的七个 `Locale-info` 方法在 F 期落地。E 期（v0.24.0）把 `intl402` 从 **3071** 推到 **3310/3394**，差分 **+239 / −0**（`Segmenter` **77/77**、`DisplayNames` **56/56**、`DurationFormat` **110/110**）；F 期（v0.25.0）再推到 **3386/3394（99.8%）**，差分 **+76 / −0**：`Locale-info` 的七个 `getX` **67 → 64 过**（`intl402/Locale` 121 → 186/189）、零散 17 条修掉 12（`toLocaleString` 转发 3、`localeCompare` 走 `Collator` 3、`Date` 非有限值 1、`supportedValuesOf` 交叉校验 2、`-t-` 扩展 2、重复单例 1）。余 **8** 条全部是 ICU4X 2.4 没运的 CLDR 数据（数字区间模式 3、时间区间模式丢秒 2、日历多项列表 1、区域→时区表 2），逐条见 [`docs/test262-status.md`](docs/test262-status.md) §2.1。逐期记录见 [`docs/m14-plan.md`](docs/m14-plan.md) §5.6–§5.7。期 0 落了四件事：MSRV 1.85→1.100、新建 [`crates/quickjs-intl`](crates/quickjs-intl)、NFR-7 改判据并加断言、`--experimental` 从死代码接线。计划见 [`docs/m14-plan.md`](docs/m14-plan.md) |

**两项明确不做，理由不是"难"，而是"做了也不是真的"。**

- **`Atomics` / `SharedArrayBuffer`**：本引擎单线程，没有 Worker。`Atomics.wait` 无法真的
  阻塞，`Atomics.notify` 没有等待者——实现出来的会是一个永不执行其语义的 API 外壳。这正是
  本项目一直在修的那类问题（"接受即忽略，等于假的安全"）。487 条用例继续按 feature 跳过。
  **这里原先写的理由是「单线程引擎，`wait` 无法真阻塞」，那句话是错的**：C 版用的是真
  pthread（`quickjs.c:65431` 的 `pthread_cond_wait`），真线程本来就能阻塞。不做的真正理由是
  「`Runtime` 单线程 + Worker 隔离 + SAB 显式共享」这套模型要在引擎外再开一层线程与共享内存，
  与「零依赖、可嵌入」冲突；而 C 版自己在 Windows 上也是靠 MinGW 的 winpthreads 才编得过
  （`quickjs-libc.c:69` 无条件 `#include <pthread.h>`），MSVC 上编不过。
- ~~**`Temporal`**~~ / ~~**`Intl`**~~：**2026-12-09 推翻，改为要做**，见 M13/M14 两行。

  **推翻的是一条事实错误，不是一个判断。** 原来的理由是「C 版默认构建里 `Intl`/`Temporal` 也是
  `undefined`，所以不构成与默认 `qjs` 的差距」。这句当年没跑过：`Makefile:47` 是
  `CONFIG_TEMPORAL_INTL=y`，`intl/` 目录 51515 行 C，**参考实现是完整带 Intl 的**，
  `--experimental` 只是运行期开关。实测：

  ```
  $ qjs -e 'print(typeof Intl)'
  undefined
  $ qjs --experimental -e 'print(new Intl.NumberFormat("de-DE").format(1234.5))'
  1.234,5
  ```

  于是「差距」不但存在，而且一直被算错了——`test/intl402` 的 3405 条从来没进过基线
  （本地 checkout 是 sparse 的，只拉了 `test/built-ins` 与 `test/language`）。

  **代价也没有原来估的那么大。** 「纯 Rust 零依赖」确实不成立，但只对**一个** crate 不成立：
  `quickjs-intl`（`icu` + `temporal_rs`，都是纯 Rust），且 **feature 默认关**、另有
  `--experimental` 运行期开关。NFR-7 因此从「引擎零依赖」改判成三条可分别验证的规则，其中
  「引擎侧传递闭包里不得出现 `cc`/`bindgen`/`*-sys`/`libc`」**比原规则更强**（原规则只看顶层）。

**fd 多路复用（`os.setReadHandler`/`setWriteHandler`）改为要做**，但依赖分层：引擎
（`quickjs-pure` 及其闭包）仍然零第三方依赖，`rustix` + `libc` 只进宿主层
（`quickjs-host`/`quickjs-cli`），相当于参考实现的 `quickjs-libc.c` 之于 `quickjs.c`。
（这里原先写的是 `tokio`：它从 M9 起就声明在 `quickjs-host` 里，**一次都没被调用过**——
就绪等待最终是 `rustix::event::poll`，即 `poll(2)` 本身。v0.14.0 把它连同
`bytes`/`mio`/`socket2`/`pin-project-lite` 一起删了。）
NFR-7 已据此改写，`scripts/check.sh` 有断言守着引擎那一侧。详见
[`docs/m9-plan.md`](docs/m9-plan.md) 第 2.2 节。

**顺序也改了。** 原先 M9 排在 M8 之后、M8 又以 `Atomics` 收尾，于是"能嵌入当脚本引擎用"
（读文件、定时器、事件循环）一直被一件做不真的东西挡着。现在 M9 提前到 M8 收尾之后。

## 已交付的结构

```
crates/quickjs-gc/           引用计数 + 循环回收（16 个测试）           lib: js_gc
crates/quickjs-parse/        词法 + AST + 解析器 + 差分测试            lib: js_parse
crates/quickjs-compile/      字节码编译器 + 反汇编 + 序列化            lib: js_compile
crates/quickjs-pure/         VM + 对象模型 + Value + 公共 API        lib: quickjs
crates/quickjs-cli/          CLI：选项面与上游逐字节一致，且真正执行   bin: qjs
crates/quickjs-aot/          字节码 AOT（qjsc 等价）                   bin: qjsc
crates/quickjs-capi/         C ABI 兼容层（M15）                       lib: quickjs
crates/quickjs-conformance/  差分测试 harness（候选 vs C 参考实现）
scripts/setup-oracle.sh      下载并构建 C 参考实现（oracle）
scripts/check.sh             提交前的门禁：fmt + clippy -D warnings + test
```

包名带 `quickjs-` 前缀是因为 `quickjs` / `qjs` / `quickjs-rs` 在 crates.io 上
已被他人占用；lib 名与二进制名保持短名，`use quickjs::…` 与 `qjs` 命令不变。
### AOT：把脚本编译成不依赖源码的可执行文件

```sh
cargo run --release -p quickjs-aot -- hello.js -o hello   # 一个可执行文件，内嵌字节码
./hello
cargo run --release -p quickjs-aot -- -m main.js -o main  # 模块：整张 import 图一起打包
cargo run --release -p quickjs-aot -- -c hello.js         # 只出字节码（hello.rs 里的 &[u8]）
cargo run --release -p quickjs-aot -- -e hello.js         # 字节码 + main()
```

产物与 `qjs hello.js` / `qjs -m main.js` 的 stdout、stderr、退出码逐字节一致（10 组整进程
对拍）；它不读源码、不带解析器、**也不读依赖文件**——`-m` 会把每个能静态到达的模块编译成
blob 并在启动时按名字注册，`-D <file>` 追加没有静态 import、运行时按名字要用的模块（名字即
路径，与参考同形；名字与 import 解析结果不一致时构建期给 warning）。数据模块（`with { type:
"json"/"text"/"bytes" }`）也打包——参考在这里不行（实测报 `could not load module filename`），
这是有意的偏离。

**没有**的：`std`/`os` 与事件循环；动态 `import()` 里非字面量的 specifier（要程序先跑才知道）。
开发期若本树的引擎比已发布版本新，产物要加 `--lib-path crates/quickjs-pure` 才能解析到它。

**已发布到 crates.io（v0.14.4）**：`quickjs-pure` 是门面
crate（lib 名仍是 `quickjs`），`quickjs-gc`/`quickjs-parse`/`quickjs-regexp`/
`quickjs-compile` 是其依赖。`quickjs-host`（`std`/`os`/事件循环）、`quickjs-cli`、
`quickjs-aot`、`quickjs-capi`（C ABI 层，库名 `libquickjs`）与 `quickjs-conformance`
标了 `publish = false`：宿主层依赖 `rustix`/`libc`（Windows 上是 `windows-sys`），
不该被"零依赖引擎"的使用者连带拉进来；另外三个分别因为会跟 C 版 `qjs`/`qjsc` 抢命令名、以及
只是 dev-dependency。用法：

```toml
[dependencies]
quickjs = { package = "quickjs-pure", version = "0.14" }
```

语言与标准库：`Object`、`Function`、`Array`、`String`、`Number`、`Boolean`、`Math`、
`JSON`、`Reflect`、`Date`、`RegExp`、`Symbol`、`Map`/`Set`、`BigInt`、TypedArray、
错误类，以及 class/解构/generator/`Proxy`/`Promise`/async/`for await` 与 ES 模块。
`error.stack` 精确到 `file:line:column`。

**已知缺口**（都是响亮失败，不会给错答案）：

| 缺口 | 行为 |
|---|---|
| 早期错误长尾（M10c） | 约 470 条本该抛 `SyntaxError` 的程序被接受。安静的那种错，按"类"分批收 |
| `import.source` / `import.defer` / import attributes | 三个提案特性，约 290 条用例；`import(x, { with: … })` 报「takes exactly one argument」 |
| mapped `arguments` | `function f(a){ a = 2; return arguments[0] }` 得 7，应为 2（映射未实现；有参数表达式时恒为 unmapped，那部分正确） |
| AOT 的动态 `import()`（参数不是字面量） | 无法打包（要程序先跑才知道导什么）；运行时按 `could not load module filename` 报错 |
| BJSON（M15） | 是 C API 能力（参考靠 `tests/bjson.c` 编出的 `bjson.so`），随 C ABI 层一起做 |
| AOT 产物的 `std`/`os` 与事件循环 | 没有：宿主层是独立的不可发布 crate，产物里摸到 `os.setTimeout` 会响亮失败 |
| `Atomics`/`SharedArrayBuffer`（M8） | `undefined`；相关用例按 feature 跳过 |
| resizable `ArrayBuffer` 的视图语义 | 构造/`maxByteLength`/`resizable`/`resize` 已有；缺长度跟随缓冲区的视图、收缩即分离、`transferToFixedLength`（解除 feature 跳过实测 +91/0/仍 370 失败） |
| `Uint8Array.prototype.toSpliced`  等个别方法 | 为 `undefined`（TypedArray 的 29 个数组方法里已有 28 个） |
| `Function.prototype.toString` | 用户函数返回 `[native code]` 而不是源码文本 |

`std`/`os` 宿主模块、事件循环、REPL、class 静态块、语法错措辞与位置、`error.stack` 的
位置都已到位——它们不在上表里。

`Iterator` helpers、`Array.fromAsync`、`DataView`、TypedArray 的数组方法与迭代
都已可用——它们不在上表里。

完整清单（含每条的排期）见 `docs/requirements.md` 的「已知缺口」与
`CHANGELOG.md`；发布计划见 `docs/requirements.md` 的「发布策略」。

## 开发

```sh
./scripts/setup-oracle.sh     # 一次性：构建 C 参考实现到 oracle/（已 gitignore，需网络 + C 工具链）
./scripts/check.sh            # fmt + clippy + test + 上游差分（提交前必跑）
cargo run -p qjs -- --help    # 与上游 qjs --help 逐字节一致
```

差分测试自动寻找 `$QJS_ORACLE`、`oracle/quickjs-master/qjs` 等路径；找不到参考实现时
相关用例打印 `skipping:` 而不是失败。查找以仓库根为锚（`CARGO_MANIFEST_DIR`），所以从任意
目录 `cargo test` 都能找到，不受 CWD 影响。引擎尚未能执行 JS 时，`qjs` 以退出码 2 + stderr
`not implemented yet` 表示“待实现”，harness 记为 *pending* 而非失败。

## 与 C 版的一致性验证

| 层面 | 差分手段 | 结果（2026-11-26 实测） |
|---|---|---|
| CLI | `qjs --help` / 用法错误 | stdout+stderr+退出码**逐字节一致** |
| `scriptArgs` | `-e`／脚本／`-m` 三种形态 | 数组内容一致（含 `-e` 后裸参数不当作脚本） |
| 数值字面量 | `DataView` 取 f64 两半 | **36** 个字面量**逐位相同** |
| 字符串字面量 | `JSON.stringify` 往返 | 13 个字面量解码一致 |
| 语法接受性 | `qjsc -c`（编译不执行）退出码 | 104 有效 + **56** 无效 + **38** 模块用例一致 |
| 声明冲突 | 同上 | **55** 条作用域冲突用例一致（27 拒绝 + 28 接受，标签本身也被校验） |
| 重复声明/重复参数 | 同上 + `SyntaxError` 的位置 | **41** 条重复声明用例一致（脚本 + 模块各一遍，共 82 项检查，消息与位置全对）+ **24** 条重复参数用例一致（同样比消息与位置） |
| 上游语料 | 同上 | `tests/` 的 **8** 个文件 + `examples/` 的 **1** 个一致（见下） |
| 字节码 | `qjsc-dump`（`-DDUMP_BYTECODE=1`）逐 opcode 反汇编 | **427** 条用例逐字节比较，0 差异 |
| TDZ/作用域 | 同上 + **27** 条不变量测试 | 作用域链、check 操作码、捕获与关闭全部对齐 |
| break/continue/标签 | 同上 | **20** 条用例一致；跳转目标栈、多层标签、do-while 的 test 与 for 的 update 全对 |
| switch | 同上 | 18 条用例一致；fallthrough、`default` 任意位置、空 `case` 链全对 |
| try/catch/finally | 同上 | 30 条用例一致；异常链、三个作用域、空 finally 消除、跨 try 的 return/break/continue 全对，以及顶层 `catch` 块重置完成值那两条 |
| for-in / for-of | 同上 | **24** 条用例一致；迭代器关闭、穿越循环时的记录释放、跨层 break/continue 全对 |
| 对象与数组字面量 | 同上 | **55** 条用例一致；方法/取值器/计算键/`__proto__`/spread、数组三阶段与索引原子全对 |
| 赋值 | 同上 | 36 条用例一致；标识符/成员/计算键 × 普通/复合/逻辑三类，含"值是否被丢弃"的 `insert2` 差异 |
| 方法调用 | 同上 | 16 条用例一致；`get_field2`/`get_array_el2` + `call_method` 保住 `this` |
| `??` 与可选链 | 同上 | **20** 条用例一致；`?.` 短路整条链、`??` 不走真值跳转、同算符链共用 end 标签 |

这张表此前有 6 个数字是错的（旧值：35 / 55 / 39 / 41 / 365 / 14 / 20 / 56 / 21）。
它们是**写在文档里的常量，没有任何机制校验**，于是一路漂移。现在每个数字都能用
`./scripts/check.sh` 复现，上表由实测填充。

两处口径必须说清，否则数字会骗人：

- **"一致"只算真正比较过的用例。** `disasm_diff` 的 `compare()` 在参考实现自己也
  编译不过时会静默 `continue`，于是 3 条用例从未被比较（`[1,...,,]`、
  `continue` 到非迭代标签、`??` 与 `||` 混用）——三条都是非法输入，我们同样拒绝，
  结论不受影响，但上表按**实际比较数**写（所以是 55/20/24 而不是 56/21/24）。
  这类静默跳过本身就是隐患：若哪天我们开始接受它们，测试不会报错。
- **`constant_conditions_and_dead_jumps_match_the_reference` 是 `#[ignore]` 的**
  （缺 `fold_constants` 与 `resolve_labels`），单独跑会失败（21 条全比、全不一致）。
  它不计入上表。

### 上游语料的真实范围

旧文案写"`tests/` + `examples/` 全部 `.js` 一致"，实际是：

| 来源 | 总数 | 被测 | 未测原因 |
|---|---|---|---|
| `tests/*.js` | 15 | 9 | `assert.js`/`fixture_*` 是夹具；`microbench` 是基准；`test_intl`/`test_rw_handler`/`test_worker*` 依赖未实现的 Intl／Worker。`test_std.js` **已从排除表移入**（11/12，余下一条参考自己也失败）：它是 `m9-plan.md` 的验收基准，此前被 `lang-diff.py` 以「需要 `std`/`os`」为由排除，而那个理由正是它要测的东西 |
| `examples/*.js` | 6 | **全部 6** | —（原先只有 `hello_module.js` 被测，本轮补齐并修好两处差异） |

补齐 `examples/` 时抓到两个真实缺陷：

1. **`scriptArgs` 从未安装。** CLI 把位置参数存进 `opts.script_args`，赋值两处、
   读取零处，于是这个全局变量根本不存在。任何按
   `if (typeof scriptArgs != "undefined")` 取参数的脚本都会静默走进 fallback 分支：
   `examples/pi_bigint.js` 我们打印了一千位 π，参考打印 `usage: pi n_digits`。
2. **`.so` 导入的报错缺后缀。** 参考对原生模块报
   `could not load module filename '…' as shared library`，我们少了后半句——
   而这句正是"缺的不是文件、是 C 模块"的唯一提示。

仍有一处**已知的表层差异**：模块加载失败时参考多打一个空行（`…txt'\n\n`）。
运行期错误与语法错误都没有这个空行，它只出现在加载失败路径上；为此按消息字符串
嗅探不值得，记录在此。

### M2 尚未实现

以下语法都返回明确的 `SyntaxError`，不会静默生成错误字节码：
解构、类、生成器与 async（需要状态机）、`for await`、`with`、模块。

### 已知优化差距

有一个 `#[ignore]` 的差分测试列出了 15 个**语义正确但字节码不同**的用例，全部来自
参考实现的优化层，与本项目的功能无关：

- `fold_constants`：常量条件（`while(1)`、`if(0)`）应删除测试指令
- `skip_dead_code`：跳转之后的连续死跳转应删除
- `tail_call`：`return f()`、`return o.m()` 应编译为 `tail_call` / `tail_call_method`
- `get_length`：`a.length` 应改用专门的操作码

这些用例被单独列出而不是混在通过列表里，是为了让差距可见且不会悄悄扩大。

## 许可证

本项目采用 [MIT 许可证](LICENSE)。

上游归因：本项目是对 [bellard/quickjs](https://github.com/bellard/quickjs) 的 Rust 重写，
原实现同样以 MIT 许可发布，版权归 Fabrice Bellard 与 Charlie Gordon 所有。
`scripts/setup-oracle.sh` 会把上游源码下载到 `/tmp` 用作差分测试的对照实现，
该副本仅用于测试，不进入本仓库、也不参与构建。

## 提交约定

每个里程碑（M0、M1、…）单独提交，提交前必须 `./scripts/check.sh` 全绿；
提交信息用 `feat(module): 中文摘要 (Mx)`，正文写清验收证据（测试数、与 C 版对比结论）。

**提交信息里不得出现 `Co-Authored-By:` 之类的 AI 署名 trailer**（以及 `noreply@anthropic.com`
这一类机器人邮箱）：作者只写 committer，没有第二个。历史里 v0.18.0–v0.24.0 之间那 7 条已经
改写干净（v0.23.0、v0.24.0 的 tag 也重打了，逐字节内容没变），四道闸门让它不再长回来：

| 闸门 | 拦什么 | 绕不过什么 / 绕得过什么 |
|---|---|---|
| `AGENTS.md` | 一开始就不写 | 靠 agent 读；提示不是强制 |
| `.githooks/commit-msg` | 本地 `git commit` 直接拒收 | `git commit --no-verify` 绕得过 |
| `./scripts/check.sh` 末段 | 提交前扫**全历史**（分支 + tag 消息） | 要有人跑它 |
| `.github/workflows/commit-msg.yml` | 每次推送和 PR 上自己跑，红在 GitHub 上 | 不阻止推送；设成必需检查 + 走 PR 才拦得住 |

`core.hooksPath` 是本地配置不进仓库，所以 `./scripts/check.sh` 每次都幂等地跑
`./scripts/install-hooks.sh` 把钩子接上——跑过一次闸门，新 clone 也就有了。手动装：
`./scripts/install-hooks.sh`（就是 `git config core.hooksPath .githooks`）。

**天花板**：repository owner 在 GitHub 上没有可用的服务端 commit-msg 钩子。直推 `main`
的流程里没有任何东西能阻止一个有推送权的人写入一条 trailer —— 能保证的是它一定被看见、
且被闸门判红。

## 一致性测量

三个量具，回答三个不同的问题。都要求先跑一次 `./scripts/setup-oracle.sh`（构建 C 参考
实现；不构建时差分套件会打印 `SKIPPED`，也就是什么也没测）。

| 问题 | 命令 |
|---|---|
| 字节码／行为与参考实现是否一致 | `./scripts/check.sh`（内含 `scripts/lang-diff.py`） |
| README 公布的每个数字是否仍然成立 | `./scripts/check.sh`（内含 `scripts/verify-claims.py`） |
| 语言覆盖面有多少 | `TEST262_OUTCOMES=/tmp/now.txt ./scripts/test262.sh` |
| 比 C 版快还是慢 | `./scripts/bench.sh`（13 个用例，两引擎同跑，出比值；checksum 不一致即失败）；`--assert` 再对"每个用例不掉到自己记录值以下"退出非零 |
| 这次改动是净修还是净退 | `python3 ./scripts/test262-diff.py /tmp/now.txt` |

第三个输出 `+N fixed / -M regressed`，按**用例名**求集合差而不是比总数——总数相同的
两次运行完全可能是一次回归加一次修好互相抵消。基线已入库
（`docs/test262-baseline.txt.gz`，24008 行逐用例结果 + 首行的 test262 提交号 `3bdf15a6e2`；`language` 那份 23987 行），遇到任何回归脚本返回非零。

```sh
TEST262_GROUP=1 ./scripts/test262.sh        # 按部件看失败分布
TEST262_SIGNATURES=1 ./scripts/test262.sh   # 失败形态聚类
```

当前基线与已知缺陷见 [`docs/test262-status.md`](docs/test262-status.md)。
