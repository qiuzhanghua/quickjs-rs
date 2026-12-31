# P5：1.0.0 发布门与 1.0 后的可靠性批次（S0–S4）

## 定义与状态

本文写于 2026-12-23。**2026-12-23 用户明确授权了 S0 的完整发布**，S0 已完成；同日稍后
又明确授权 **P5 S1.1–S1.2**，这两项已完成；随后授权 **S1.3 按类修复**，C2、C3、C4、C5、
C6、C7、C8、C9、C10 已完成，**S1 整批验收于 2026-12-25 通过并随 v1.0.2 发布**。
**2026-12-28 用户授权“按计划依次做”：S1.4 spike 完成（结论见
[`s1.4-gc-spike.md`](s1.4-gc-spike.md) 与 [`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md)：
需要新增公开 `Gc::try_new`），随后 S1.4 按提案批准落地（`Gc::try_new` + `GcAllocError`，
`docs/api-surface.txt` 重录为 4197 promised / 1230 internal）；S2 已完成，S4 试跑与分类
完成（不换 pin），S3.1 与 S3.2 已完成（2026-12-29）。S4 试跑里发现的 7 条真失败已修。
**2026-12-29 用户单独决定换 test262 pin：`380d42b7` → `3bdf15a6`，整套基线重录**
（`built-ins` 18497/18506、`language` 23893/23895，逐用例 0 回退；没有改引擎、跳过判据
一条没动，见 [`test262-status.md`](test262-status.md) §4.73）。
换 pin 之后它带来的失败也修完了：`intl402` 的 15 条（§4.74，3416/3425、`intl402/Temporal`
2071/2071）与 `built-ins/Temporal` 的 14 条（§4.75，4617/4628，余 11 条是参考同败的
`[Bad/IANA/00]`）。
**S0–S4 到此全部完成；S1.4、S2、S3、S4 的改动随 v1.1.0 发布（2026-12-29，P5 收尾
minor）**——取 minor 因为只新增公开项，兼容承诺只禁止删除、改名或收紧，见
[`compatibility.md`](compatibility.md)。**换 pin 与它带来的 29 条失败修复随 v1.1.1
发布（2026-12-30，patch）**——promised 仍 4197、C ABI 仍 223 个导出，新增的 13 项都是
`#[doc(hidden)]` 内部助手（internal 1230 → 1243），所以是 patch 不是 minor。**
它把 1.0.0 发布（关闭条件 5）和发布后的首批开发放在同一条线上，因为后者应当等发布门关上
之后再做。

- 发布提交 `0345967` 把版本升到 `1.0.0`；annotated tag `v1.0.0`、GitHub release、七个
  crate 的 1.0.0 与干净安装冒烟均已完成验证。
- API 已冻结：1.0.0 时的基线是 **4194 个 promised items**（SHA-256
  `b7028bf1091abe7ea5bd18208090774b736b20665dcc4171284a38bff2c5e2b4`）；S1.4 按单独的
  API 提案新增 `Gc::try_new` 与 `GcAllocError` 并重录快照，为 **4197 promised / 1230
  internal**（SHA-256 `2ead051333b1e3d087488d379d393186c1159a2d163110de8153291b653a6476`）；
  2026-12-29 的 `intl402` 修复又加了 13 个 `#[doc(hidden)]` 跨 crate 助手，现为 **4197 promised
  / 1243 internal**（SHA-256 `401a7a70389ef515392dffda69b562a77ed70c1f8a481818f7a50db29d90d84b`）。
  除此之外本文不修改承诺面：没有删除、改名或收紧任何已承诺项。
- 1.0 的五项关闭条件已全部关闭；**第五项“发布链”于 2026-12-23 获授权并完成**。
- P4 的固定清单已经结束：S1 于 v0.29.18 完成，S2 于 v0.29.19 判定 no-go，**S3 未授权**；
  `0.25×` 仍为 **3/14**。P5 不重开 P4。
- NFR-2 ③ 自 2026-12-23 起仅作诊断。它**仍未通过**；失败记录保留，不能写成“无回退”。
- **1.0.1（2026-12-23）是文档修正 patch**：只把 1.0.0 之后的 crate README 与 bench 文档
  更正装进发布包（发布提交 `8147aae`，annotated tag `v1.0.1`，七个 crate 与干净安装均已
  验证）；它不改引擎、API 或 C ABI，**不属于 S1–S4**。
- **S1.1–S1.2 于 2026-12-23 获授权并完成**：分配点清单、测试注入器与保留边界见
  `docs/s1-allocation-inventory.md`。**S1.3 随后获授权，C2 稠密数组元素、C3 属性表、C4 `Map`/`Set`、
  C5 字符串、C6 词法/解析、C7 编译、C8 RegExp、C9 批量临时数组与 C10 调用帧/参数已完成；
  S1 整批验收于 2026-12-25 通过并随 v1.0.2 发布；S1.4 spike 于 2026-12-28 完成，随后
  S1.4 按 `api-proposal-gc-try-new.md` 批准落地（`Gc::try_new` + `GcAllocError`，
  promised 4194 → 4197、internal 1180 → 1230），见下文 S1.4 实施记录。**

**S0 与 S1.1–S1.2 已于 2026-12-23 获授权并完成，S1.3 已获授权并完成，S1 整批验收已通过
（2026-12-25，随 v1.0.2 发布）。S1.4 spike 于 2026-12-28 完成（结论见
[`s1.4-gc-spike.md`](s1.4-gc-spike.md)），S1.4 实施与 S2 于同日完成，S4 试跑与分类于同日
完成（当时不换 pin），S3.1 与 S3.2 于 2026-12-29 完成；同日换 pin 到 `3bdf15a6` 并重录基线。**

## 当前基线（2026-12-29）

这些是用来判断“有没有回退”的底座，不是百分比的总和。

**2026-12-29 换 pin 之后（test262 `3bdf15a6`，现在的口径）**：

| 口径 | 当前数字 |
|---|---|
| 默认构建，`test/built-ins` | **18497/18506**（9 FAIL，全在新文件、参考实现同败） |
| 默认构建，`test/language` | **23893/23895**（2 FAIL，参考实现同败） |
| 默认构建，`test/staging` | **1348/1384**，parity gap 0（与旧 pin 逐用例相同） |
| feature 全开 + `--experimental`，`test/built-ins` | **23122/23142**（20 FAIL、866 skip；其中 `built-ins/Temporal` 4617/4628）——换 pin 首测 23108/23142、34 FAIL（`Temporal` 4603/4628），其后修掉 14 条（§4.75） |
| feature 全开 + `--experimental`，`test/staging` | **1350/1387**（37 fail：36 wrong + 1 hang；100 skip），parity gap 0 |
| feature 全开 + `--experimental`，`test/intl402` | **3416/3425**（9 FAIL、11 skip；`intl402/Temporal` **2071/2071**）——换 pin 首测 3402/3425（23 FAIL），其后修掉 15 条（§4.74） |

逐条分类见 [`docs/test262-status.md`](test262-status.md) §4.73。下面是换 pin 之前
（`380d42b7`，2026-12-23 口径）的基线，保留作为历史：

| 口径 | 当前数字 |
|---|---|
| 默认构建，`test/built-ins` | **18406/18406** |
| 默认构建，`test/language` | **23740/23740** |
| 默认构建，`test/staging` | **1348/1384**，parity gap 0 |
| feature 全开 + `--experimental`，`test/built-ins` | **23040/23040** |
| feature 全开 + `--experimental`，`test/staging` | **1350/1387**（37 fail：36 wrong + 1 hang；100 skip），parity gap 0 |
| feature 全开 + `--experimental`，`test/intl402` | **3386/3394**，余 8 条是已知 CLDR 数据缺口 |

`intl402` 与实验模式的数字不进入默认发布口径。C ABI 的 223 个导出仍属于兼容承诺，
既有语义验收也仍然有效；任何一批都不能拿“test262 没有失败”替代这两个面。

## 总览

| 阶段 | 主题 | 建议状态 |
|---|---|---|
| S0 | 关闭 1.0 条件 5：把已冻结的候选发布为 **1.0.0** | **已完成 2026-12-23** |
| S1 | 分配失败边界：把脚本可控分配的系统性 abort 窗口缩到我方明确列出的范围 | **S1.1–S1.3 已完成，整批验收 2026-12-25 通过，随 v1.0.2 发布**；S1.4 spike 与实施已完成（2026-12-28 按 [`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md) 落地公开 `Gc::try_new` / `GcAllocError`，api-surface 4197 promised / 1230 internal；记录见本节 S1.4 实施记录） |
| S2 | 大索引数组：超限索引的溢出表示与内存记账，先测后改 | **已完成 2026-12-28**（S2.1–S2.4，记录见本节 S2 完成记录与 [`s2-overflow-design.md`](s2-overflow-design.md)） |
| S3 | 两个工程门禁：可选 feature 的 clippy，以及 `Interp::execute` 体积守卫 | **已完成 2026-12-29**（S3.1 四组合 clippy + CI 矩阵 job；S3.2 `scripts/execute-size.py` 体积门禁与基线，见本节 S3 完成记录） |
| S4 | test262 重钉：先在隔离 checkout 试跑和分类，再决定是否修、是否换 pin | **试跑与分类已完成 2026-12-28（当时决定不换 pin）**；**7 条真失败已于 2026-12-29 修复**（四处改动 + `tests/s4_fixes.rs`）；**同日用户单独决定换 pin：`380d42b7` → `3bdf15a6`，整套基线重录**（`built-ins` 18497/18506、`language` 23893/23895，逐用例 0 回退；没有改引擎、跳过判据一条没动）。记录见本文 S4 记录、[`s4-test262-repin-trial.md`](s4-test262-repin-trial.md) 与 [`test262-status.md`](test262-status.md) §4.73 |

S1、S2、S3 相互独立，可按授权顺序调整。S4 依赖一次完整的试跑，放在 S3 之后更稳妥：
S3 的 feature 门禁会先让可选构建的检查可信。S0 是它们共同建议的起点，但不是技术依赖；
如果要在发布前启动 S1–S3，必须另开候选并重新验证，不能把开发混进 1.0.0。

### 每批的共同要求

- `./scripts/check.sh` exit 0；`git diff --check` 干净。改到引擎的批次要重跑默认两个主套件，
  并做逐用例差分，不能只看百分比。
- 默认 `test/staging` 对参考实现的 parity gap 保持 0；`test/intl402` 的 8 条已知数据缺口
  不变。改到 `intl`/`temporal` 的批次还要重跑 feature 全开的实验模式。
- 改到引擎的批次跑 `BENCH_REPEAT=3 ./scripts/bench.sh --assert`：NFR-2 ① 必须通过；
  ③ 按诊断记录，脚本可能仍因历史记录基线 exit 4。**豁免不等于通过，不得写成通过。**
- 不新增 `unsafe`；确有必要时按 NFR-6 的白名单逐处写 `SAFETY` 和依据。
- 不改 `docs/api-surface.txt`。如果某批确实需要新增公开 API，要单独列出、重新录指纹并
  说明为什么不能用内部路径解决；不能在补丁版本里夹带。S1.4 的 `Gc::try_new` 按这条走：
  提案单独批准、指纹重录，随 **v1.1.0（minor）** 发布而不是 1.0.x 补丁。
- 已知缺口不靠放宽跳过判据或改分母来处理。新数字只能来自同一 checkout、同一运行方式下
  的逐用例差分。

## S0 — 1.0.0 发布（条件 5）

**目标只有一个：把已经冻结的候选变成 1.0.0。** 这一阶段不改语言语义，不顺手做 P5 的
任何开发；版本号、CHANGELOG 和“已发布”状态是例外，但必须是发布所必需的改动。

### 步骤

1. **拿到明确授权。** 确认授权覆盖“提交并推送 main、打 `v1.0.0` tag、创建 GitHub release、
   向 crates.io 发布七个 crate”，而不只是“可以做发布计划”。授权前保持条件 5 为 open。
2. **冻住候选。** 核对工作树是否仍是已验收的 1.0 候选；除修复门禁失败外不再改引擎源码。
   把这批改动与验收数字记入 CHANGELOG。发布后不再移动这个 tag 指向的提交。
3. **版本与条目标成 1.0.0。** 把 workspace 版本和内部依赖 pin 从 `0.29.19` 升到 `1.0.0`；
   CHANGELOG 顶部新增 1.0.0 条目；README、`docs/compatibility.md`、`handoff.md` 的当前状态
   与版本号一致。此时先写“候选”，**验证完成后再把条件 5 改成 closed**。
4. **跑发布前门禁。** 在提交前的最终树上运行 `./scripts/check.sh`、`./scripts/api-surface.py --check`、
   `./scripts/verify-claims.py`、`git diff --check`，并保留默认套件与目标 feature 套件的
   逐用例结果。`bench.sh --assert` 的 ① 必须是绿的，③ 只按诊断记录。
5. **提交并推送。** 提交信息按仓库规则写“为什么 + 验收证据”，不加任何 AI 署名 trailer。
   第一次推 `main` 只推提交，不推 tag。
6. **先 dry-run。** 在干净、与远端齐平的 `main` 上运行 `./scripts/release.sh --dry-run`。
   `release.sh` 自己会检查树、分支、CHANGELOG、tag 和已发布状态；dry-run 失败就不发布。
7. **正式发布。** 运行 `./scripts/release.sh`。它按 tag → push → GitHub release → crates.io
   的顺序执行，并且是可重入的。中断后先看它报告的状态再决定重跑，不手工补 tag 或重复上传。
8. **验证而不是假定。** 核对 `v1.0.0` tag 指向发布提交、GitHub release 存在、七个 crate 的
   1.0.0 都能从 crates.io 取到；在一个干净临时目录里用发布包做一次最小的 Rust 嵌入编译与
   运行冒烟。验证完成后，用**单独的文档提交**关闭条件 5、更新交接状态，不移动 tag。
9. **失败就停。** 任一门禁失败、API surface 有不期望的变化、版本不一致、工作树不干净或
   干净安装冒烟失败，都不发布。已经上传到 registry 的版本不能覆盖；需要修复时走新的补丁
   版本，不重打已发布版本号的 tag。是否 yank 只针对明确错误，并要单独决定。

### 验收

- `v1.0.0` 的 tag、GitHub release、七个 crate 的 1.0.0 与干净安装冒烟均核实。
- 条件 5 在 `docs/compatibility.md`、README 和 `handoff.md` 中一致关闭，并记录验证日期。
- 发布没有改变 4194 个 promised items，也没有删除或放宽既有的兼容承诺。
- NFR-2 ③ 的历史失败记录仍在，不被发布说明覆盖。

### S0 完成记录（2026-12-23）

- 发布提交：`03459673f408797b82b232355f43d40acd335c1c`；annotated tag `v1.0.0`
  （对象 `037d6d890cd85cab4f4a7707cc181506e0e67bd3`）指向该提交。
- GitHub release：<https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.0>。
- crates.io：`quickjs-gc`、`quickjs-parse`、`quickjs-regexp`、`quickjs-compile`、
  `quickjs-intl`、`quickjs-pure`、`quickjs-capi` 七个 crate 均为 `1.0.0`、未 yank。
- 干净安装冒烟：在独立临时项目、独立 `CARGO_HOME` 中只依赖 crates.io 的 `=1.0.0` 包
  （无 path 依赖），`quickjs-pure` 编译并运行通过，`quickjs-capi` 与 `quickjs-intl`
  编译通过；cargo metadata 确认七个包来源均为 crates.io。
- 发布中断与恢复：首次运行在 `quickjs-compile` 验证阶段因 `CARGO_HOME` 位于工作区外、沙箱
  拒绝写入缓存而失败（已发布 `quickjs-gc` / `quickjs-parse` / `quickjs-regexp`）；获得
  `danger-full-access` 后重跑，脚本识别已发布的三个 crate 并跳过，其余四个继续发布成功，
  未重复上传；`v1.0.0` tag 未移动或重建。
- 最终 bench：① 14/14 至少 0.10×，最慢 `property:polymorphic` 0.14×；③ exit 4，两条低于
  记录值（`dispatch:empty-loop` 0.76× / 记录 0.92×，`string:concat` 0.55× / 记录 0.76×）。
  ③ 已豁免为 1.0 门禁、仅作诊断；失败记录保留。
- 已发布包与 tag 内的旧 README、源码注释及 bench 表述不可修改，只能在 `main` 修正；
  GitHub release notes 中的 bench 错误已更正。

## S1 — 分配失败边界（S1.1–S1.3 已完成，整批验收通过；S1.4 spike 已完成，未实施）

### 问题

现在已经有一条可失败路径：`Interp::reserve` 按 heap 预算拒绝，`try_vec_with_capacity` /
`try_push` 把 `try_reserve` 的失败变成可 catch 的 `InternalError`。但它不是全部：

- `quickjs-gc` 的 `Gc::new` 仍是 `Box::new`，分配失败会走 Rust 的分配失败处理；
- 没有接这些 helper 的 `Vec`/`String`/`Box` 增长仍可能 abort；
- handoff §10 记着另一类长尾：不是按元素个数循环、但一次分配很大的 builtin（例如
  `String.prototype.replace` 的展开和 `JSON.stringify` 的产物）。有些入口已被
  `Interp::reserve`/`try_vec_with_capacity` 覆盖，但没有逐个证明。

Rust 的分配失败不是 panic，`catch_unwind` 抓不到；`--memory-limit` 也只在记账覆盖的地方
有效。因此现在能说的是“已有部分路径”，不能说“不会 abort”。

### 工作

1. **先做清单（S1.1）。** 枚举从 JavaScript 可达的分配点，按“脚本可控 / 固定大小”、
   “当前失败行为：可 catch / abort / 未验证”、“是否经过 heap 记账”分类。产出放在
   `docs/requirements.md` 或本文的后续记录里，作为这一批的范围声明。没有进清单的路径
   不得默默算作已修复。
2. **证明手段先于修复（S1.2）。** 建一个只用于测试的分配失败注入：能在指定操作开始后让
   分配失败。因为 abort 可能直接杀死测试进程，用例要在**子进程**里运行，以“子进程存活并
   返回可 catch 的 `InternalError`”为通过判据。先验证库测试自身的分配不会污染注入窗口；
   若做不到，就退回为“逐个路径审计 + 只覆盖能隔离的类”，不做一个假装完整的注入器。
   生产构建不引入全局分配器、不新增运行期开关。
3. **按类修复（S1.3）。** 优先处理脚本能一次放大、且能变成错误而不是 abort 的类：数组
   元素与长度、字符串构造/拼接/重复、`Array`/`Map`/`Set` 的批量操作、对象属性表的增长、
   源码长度驱动的解析/编译缓冲。每修一类，加入上一步的回归。已有 `try_*` helper 的
   路径能复用就复用，不重复造一套分配层。
4. **对象图分配单独过门（S1.4）。** `Gc::new` 的 `Box` 不能只靠“先查预算”变成可失败。
   先限时做一个 spike：评估构造 `GcBox` 时使用可失败分配、或在对象图构造前预留是否可行，
   以及失败后能否保持引用计数与 `Heap` 不变量。若必须新增公开的 `try_new` 一类入口，
   单独提出 API 变更，不在这一批里偷偷加；若无法覆盖，就把 `Gc` 列为明确的保留 abort
   边界。

### 验收

- 清单、测试注入器与保留边界都写清楚；文档明确“哪些分配可保证被 catch、哪些仍
  依赖宿主的内存环境”，不再使用笼统的“不会因 OOM abort”。
- 每个列为已修的类都有注入回归；用例证明成功路径不改变，且失败返回
  `InternalError: out of memory`。
- 默认两个主套件、`test/staging`、`intl402` 与实验模式无新增差异。
- `./scripts/check.sh` exit 0；引擎改动后的 bench ① 通过、③ 只作诊断。
- 不新增公开 API，除非另有经批准的 API 提案。

### 停止条件

- 注入器无法稳定隔离测试自身的分配，或代理分配器会改变被测行为：保留审计结果，停止
  注入器路线，不强推一个不可信的门。
- 对象图修复需要大范围改变 `unsafe` 边界或引用计数不变量：只记录设计与成本，不落地。
- 任何“修完这类就绝对不会 OOM”的表述都超出验收；不写这种结论。

### S1.1–S1.2 完成记录（2026-12-23）

**本次授权范围只有 S1.1（清单）与 S1.2（测试注入），不包含 S1.3 修复或 S1.4 `Gc` spike。**

- 清单在 [`s1-allocation-inventory.md`](s1-allocation-inventory.md)。按“脚本可控 / 固定大小”、
  “当前失败行为（可 catch / abort / 未验证）”、“是否经过 heap 记账”列出 C1–C12。默认引擎
  里显式可失败的分配入口只有 14 个（6 个 `try_vec_with_capacity`、5 个 `try_push`、3 个
  `try_reserve_exact`）；`Gc::new`、稠密数组、属性表、`Map`/`Set`、字符串、解析/编译等仍是
  未覆盖或保留 abort。
- 注入器在 [`crates/quickjs-pure/tests/alloc_failure.rs`](../crates/quickjs-pure/tests/alloc_failure.rs)。
  这是测试二进制私有的 `#[global_allocator]`：父子进程，子进程用 `--exact child_case_driver
  --nocapture --test-threads=1` 单独运行；arm 只围绕一次 `Context::call`，只对 1 MiB 及以上
  的请求失败一次。`scripts/check-unsafe.sh` 单独列出该测试例外并说明生产库不链接它。
- 验证：`cargo test -p quickjs-pure --test alloc_failure -- --nocapture` 当时通过 3 个测试；
  `padStart` 的第一个大 `Vec<u16>` 失败被脚本 catch 为 `InternalError: out of memory`，另一个
  只做小分配的调用不会消耗注入窗口。
- 生产库/API：没有新增全局分配器、运行期开关或公开 API，没有修改引擎语义、
  `ARRAY_ELEMENT_LIMIT`、heap 记账或 test262 skip；`./scripts/check.sh` exit 0。
- **S1 整批验收仍未完成**（S1.1–S1.2 完成当时的状态）：S1.3 仍在进行，C1 的 `Gc::new` 仍是
  明确的保留 abort 边界。当时只有 padStart 的第一个 buffer 经过注入实测，其余分类是代码
  审计。S1.3 与整批验收见下方记录。

### S1.3 完成记录（C2–C10 已完成）

用户已授权“依次进行 S1.3 按类修复”。当前完成：

- **C2 稠密数组元素（2026-12-24）**：`JsObject` 新增内部 fallible 的
  `try_array_set` / `try_array_store` / `try_array_push` / `try_array_push_hole`，
  `Interp::array_alloc` 把失败映射为可 catch 的 `InternalError: out of memory`；JS 可达调用点
  已全部转换，`fast_array_set` 也改为返回 `JsResult<bool>`；`Interp::new_array` 直接移入
  `Vec`。公开 API 签名不变，外部直接调用仍保留 abort 兼容行为。
- 注入回归：`alloc_failure` 增加 `array_element_growth_failure_is_catchable`，共 4 个测试；
  `a[131072] = 1` 失败被 catch，且 `length` 不变、后续写入正常。
- **C4 `Map`/`Set` entries（2026-12-24，完成）**：`JsObject` 新增内部 fallible 的
  `try_collection_entries` / `try_collection_slots` / `try_set_collection`；Map/Set 的
  `set`/`add`/`delete`/`get`/`has`/`size`、`getOrInsert*`、`forEach`、迭代器 `next`、
  `groupBy` 与集合运算都改为可失败快照或增长，失败映射为可 catch 的
  `InternalError: out of memory`。公开 `collection_*` / `set_collection` 保留 total 兼容
  语义。`alloc_failure` 增加 `collection_growth_failure_is_catchable`（当前共 20 个测试）；
  test262 定向 `Map` 203/203、`Set` 382/382（各 1 条 unsupported 为
  `$262.createRealm`）。打印路径与 `Gc::new` 等保留边界见 C4 记录。
- **C5 字符串（2026-12-24，完成）**：`JsString::concat` 扁平路径与 rope flatten、字符串
  `+`、repeat/pad、slice/replace/split/case/normalize、fromCharCode/fromCodePoint/raw、
  JSON.stringify 与 rawJSON、Base64、RegExp substitution、Array/TypedArray join 成品串、
  escape/URI 编码与解码全部走 fallible helper；失败在 JS 可达调用处映射为可 catch 的
  `InternalError`。C5 完成时 `alloc_failure` 共 19 个测试，其中 15 个直接注入 C5 路径；
  C2 的一个用例和注入器自身对照也在同一文件（C4 加入后当前为 20 个）。运行时 parser、
  源码编译、RegExp 编译、批量数组、
  非字符串 total 转换与 `Gc::new` 是明确的保留边界，见
  [`docs/s1-allocation-inventory.md`](s1-allocation-inventory.md) 的 C5 记录，不由本类覆盖。
- **C3 对象属性表（2026-12-24，完成）**：`JsObject` 新增内部 fallible 的 `try_define_key` /
  `try_define_data_key` / `try_create_data_key_fallible` / `try_create_data_property_key`，
  满容量时先 `try_reserve(1)`；`Interp::prop_alloc` 把失败映射为可 catch 的
  `InternalError: out of memory`。脚本可达的属性插入——赋值（`OrdinarySet`、数组超限索引）、
  `Object.defineProperty`/`Object.defineProperties`、对象字面量与类字段、方法定义、
  私有字段、字符串封装对象的索引、`Object.groupBy`/`fromEntries`/`getOwnPropertyDescriptors`、
  对象展开与 rest、`for…in` 记录对象、`arguments` 对象、稀疏 `push`、keyed `zip` 结果对象
  ——全部走 fallible 入口。公开 `define_key`/`define_data_key`/`try_create_data_key`/
  `create_data_property_key` 签名不变，仍保留 abort 兼容行为；引擎初始化安装内建方法的
  路径不转换，见 C3 保留边界。`alloc_failure` 增加
  `property_table_growth_failure_is_catchable`（两个子进程用例：赋值与 `defineProperty`，
  当前共 21 个测试）；`builtins` 238 passed / 1 ignored。属性表不计入 heap 记账这一点未改。
- **C6 词法/解析（2026-12-25，完成）**：lexer/parser 改为内部可失败的 `ParseFail` /
  `PResult` 路径，token 克隆、错误文案、字符串/模板/数字缓冲、AST 节点（`Node<T>` 取代
  子节点的 `Box<T>`）、标签/私有名/作用域表与回溯 `Snapshot` 深拷贝全部在增长前
  `try_reserve`；公开 `parse_*`/`Lexer` 入口保持 `SyntaxError` 签名与历史 abort 行为，引擎的
  `eval`/`Function`/generator 构造器/模块编译/`evalScript` 路径改走 `*_fallible`，失败映射为
  可 catch 的 `InternalError: out of memory`。`quickjs-compile` 只做 `Node<T>` 类型适配；
  `alloc_failure` 增加 `parse_source_failure_is_catchable`（`parse-eval` 子进程用例，当前
  共 22 个测试）。`ParseFail::Syntax` 装箱后 debug 解析深度回到 150、release 1672（基线
  112/1548），`DEFAULT_MAX_DEPTH` 不变。保留边界（公开 total 入口、C12 文案、`quickjs-aot`
  构建期入口、C7 编译缓冲）见清单 C6 记录。
- **C7 编译（2026-12-25，完成）**：`quickjs-compile` 新增内部 `alloc.rs`（`try_push` /
  `tvec!` / `try_collect_result` / `try_format` / `try_string` / `try_map_insert` 等，统一
  报告 `ParseFail::OutOfMemory`），`Compiler` 的指令、常量池、atom、变量/闭包/块/标签/
  eval-site 表、`ClassPlan`、模块 meta、AST 深拷贝（`TryClone`）与名字格式化全部可失败；
  `Function::try_clone` 的 `positions` 也改走 fallible。公开 `compile_*` 与
  `Compiler::compile` 签名不变、分配失败仍 abort；新增 `#[doc(hidden)]` 的 `*_fallible`
  入口，`quickjs-pure` 的 `disassemble_source`/`eval_detailed`/`eval_in`、interp 的三处
  脚本编译、模块编译与 Function/generator 构造器改调它们并映射为可 catch 的
  `InternalError: out of memory`。`alloc_failure` 增加
  `compile_source_failure_is_catchable`（`compile-eval` 子进程用例，当前共 23 个测试；
  解析表峰值 < 3 MiB，编译期向量越过 4 MiB 阈值）。保留边界（每个编译函数的
  `Box<Function>` 单元、`number_to_string` 文案、公开 total 入口、`quickjs-aot` 构建期
  路径）见清单 C7 记录。
- **C8 RegExp（2026-12-25，完成）**：`quickjs-regexp` 新增内部 `alloc.rs` 与
  `#[doc(hidden)]` 的 `RegexFail`/`RResult`；parser 的 chars、`Box<Node>`、分支/区间/类
  原子/组名/错误文案全部可失败，matcher 的 capture 寄存器与复制、`v` 模式 length 列表、
  `property_holds` 候选表改走 fallible/栈数组；公开 `parse`/`Regex::compile`/
  `Regex::exec_at` 签名不变（失败仍 abort），`parse_fallible`/`compile_fallible`/
  `exec_fallible_at` 返回 `RResult`。`quickjs-pure` 的 `RegExp` 构造器、`compile`、
  `exec_on`（`MatchInput`、结果数组、`indices`、`points_to_wtf8`）、`[Symbol.replace]`
  captures 表、`toString`/`escaped_source`、`RegExp.escape` 改走 fallible 并映射为可
  catch 的 `InternalError: out of memory`。`alloc_failure` 增加
  `regexp_compile_failure_is_catchable`（`regexp-compile` 子进程用例，当前共 24 个测试）。
  保留边界（公开 total 入口、`Wtf8` 的 total 转换、C12 文案、最终 `Gc`）见清单 C8 记录。
- **C9 批量临时数组（2026-12-25，完成）**：`Interp` 新增 crate-private 的
  `try_vec_filled` / `try_clone_slice` / `try_array_elements`，`JsObject` 新增
  `try_array_elements` / `try_indexed_data_snapshot`（公开入口签名不变）。`Array` 的
  `from`/`of`/`sort`（键表、归并缓冲、过滤）/`with`/`toSorted`/`toReversed`/`splice`/
  `iterate`，`Iterator` 的 `toArray`/`join`/`concat`/`zip`/`zipKeyed`/`chunks`/`windows`/
  `zip_states`/`write_zip_states`/`pack_records`/`unpack_records`，`TypedArray` 的构造器
  快照、`Elements::to_vec`、`filter`/`reduce`/`find`/`copyWithin`/`with`/`toReversed`/
  `toSorted`/search 索引表与 `ArrayBuffer.prototype.slice`/`transferToImmutable` 的字节
  复制全部改走可失败分配，失败映射为可 catch 的 `InternalError: out of memory`。
  `alloc_failure` 增加 `batch_temporary_array_failure_is_catchable`（四个子进程用例：
  `array-sort-keys`、`array-with`、`iterator-to-array`、`typedarray-filter`，当前共 25 个
  测试）；把 `with` 的 items 临时改回 raw 分配时该用例 SIGABRT，验证注入确实命中新路径。
  保留边界（回调参数表与调用帧属 C10、其它临时 `Vec` 与文案属 C12、公开 total 入口、
  最终 `Gc`）见清单 C9 记录。
- 验收：`./scripts/check.sh` exit 0（verify-claims 47/47、api-surface 4194 promised +
  1180 internal、lang-diff 91/97、realworld 2 passed / 0 differ）。
- **C10 调用帧/参数（2026-12-25，完成）**：`Frame::try_passed` 让 `arguments`/`...rest`
  的传参拷贝可失败；`push_frame` 的 `passed_overflow`/`cells`/`values` 增长与
  `frames.try_reserve(1)`、`take_values` 的复用池增长、`pop_n` 拆栈、`array_like_to_args`/
  `list_from_array_like` 参数表、`Function.prototype.call` 的 rest、闭包 `cells`、生成器
  `DetachedFrame::attach` 与 `slots.try_reserve(2)`、`dispose_async_all` 的 `pairs` 全部
  走可失败分配，失败映射为可 catch 的 `InternalError: out of memory`。调用深度仍由
  `stack_limit` 报 `stack overflow`。`alloc_failure` 增加
  `call_frame_argument_failure_is_catchable`（`apply-args`、`frame-args-overflow`、
  `rest-arguments` 三个子进程用例，当前共 26 个测试）；`builtins` 238 passed / 1 ignored。
  保留边界见清单 C10 记录。
- 验收：`./scripts/check.sh` exit 0（verify-claims 47/47、api-surface 4194 promised +
  1180 internal、lang-diff 91/97、realworld 2 passed / 0 differ）。
- **剩余**：S1.3 列出的 C 类（C2–C10）已全部完成；C1 仍留给 S1.4。

### S1 整批验收记录（2026-12-25）

- **test262（逐用例，无新增差异）**：默认 `test/built-ins` **18406/18406** 对
  `docs/test262-baseline.txt.gz` 差分 +0/−0；`test/language` **23740/23740** 对
  `docs/test262-language-baseline.txt.gz` 差分 +0/−0。`test/staging` **1348/1384**，对参考
  实现（1310/1383）的 parity gap 仍为 0（38 ours ahead、36 both-fail）。feature 全开 +
  `--experimental`：`built-ins` **23040/23040**、`staging` **1350/1387**（37 fail：36 wrong
  + 1 hang）、`intl402` **3386/3394**（8 条已知 CLDR 数据缺口），默认与实验模式的 staging
  失败集只差原有的 `String/internalUsage.js`，无新增差异。outcome 文件保留在
  `/tmp/s1accept/`。
- **bench（`BENCH_REPEAT=3 ./scripts/bench.sh --assert`，Linux 指纹 D）**：① 14/14 至少
  0.10×，最慢 `call:recursion` 0.14×，最快 `dispatch:empty-loop` 0.81×；③ **exit 4**，
  `array:push` 0.16×（记录 0.20）、`call:recursion` 0.14×（记录 0.20）低于记录值，按豁免
  规则仅作诊断，**不写成通过**；记录值表未修改。日志 `/tmp/s1accept/bench.log`。
- **注入回归**：`cargo test -p quickjs-pure --test alloc_failure` 共 26 个测试通过，覆盖
  C2–C10 的命名路径；保留边界（C1 `Gc::new`、C11/C12、公开 total 入口、`quickjs-capi` 的
  bjson 宿主路径）仍是明确的 abort 边界，见 `docs/s1-allocation-inventory.md`。
- 门禁：`./scripts/check.sh` exit 0（日志 `/tmp/v1.0.2-check.log`）；`verify-claims` 47/47、
  `api-surface` 4194 promised + 1180 internal（promised 不变）、`git diff --check` 通过。
- **S1 整批验收通过，随 v1.0.2 发布。** S1.4 spike 随后于 2026-12-28 获授权并完成，见
  [`s1.4-gc-spike.md`](s1.4-gc-spike.md)。

### S1.4 完成记录（2026-12-28）

- **范围**：`Gc::new` 的 `Box` 能否改成可失败分配、能否构造前预留下、失败后引用计数与
  `Heap` 不变量能否保持；不改引擎、不动 API。
- **结论**：技术上可行；失败不变量在模型 spike
  （[`spikes/s1_4_gc_box.rs`](spikes/s1_4_gc_box.rs)）里得到验证（盒分配失败与登记失败都不
  改 `live`/`allocated`/槽位，值被丢弃一次；`alloc+null 检查` 与 `Box::new` 同为 9.63 ns/次）；
  “先查预算”不可行；`Box::try_new` 在 rustc 1.100.1 仍 unstable。引擎里直接 `Gc::new` 44 处、
  经 `.string()`/`.new_object()` 等构造函数间接调用 645 处（共 692 处），要落地必须新增
  公开 `Gc::try_new` 并改构造函数签名或加隐藏 `try_*` 变体。
- **决定**：本批不实施；C1 仍是明确的保留 abort 边界（`--memory-limit` 下对象循环仍可由
  `check_memory` 给可 catch 的 `InternalError`，但分配器真正返回 null 时仍 abort，不写成
  “不会 OOM abort”）。API 提案已单独写成
  [`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md)，未批准、未改
  `docs/api-surface.txt`（promised 4194 不变）。

### S1.4 实施记录（2026-12-28，按 `api-proposal-gc-try-new.md` 批准落地）

- **`quickjs-gc`**：新增公开 `Gc::try_new(heap, value) -> Result<Gc<T>, GcAllocError>` 与
  `#[non_exhaustive] enum GcAllocError { BoxAllocation, HeapRegistry }`；`Heap::register` 改
  为 `try_register -> bool`，`boxes.try_reserve(1)` 先于任何 `header.slot`/`live`/`allocated`
  写入；盒子分配用 `alloc(Layout)` + null 检查（`Box::try_new` 在 rustc 1.100.1 仍 unstable）；
  `Gc::new` 签名不变，委托 `try_new` 并在 `Err` 时 `handle_alloc_error`（保持 total 兼容语义）。
  `tests/try_new.rs`：注入“盒分配拒绝”与“登记拒绝”各一例，断言 `live_count()`、
  `used_bytes()` 不变、值恰好 drop 一次、随后分配/释放正常回到 0；`check-unsafe.sh` 把该
  测试文件加入 test-only `GlobalAlloc` 白名单（理由写在脚本里）。
- **`quickjs-pure`**：按提案加隐藏 `#[doc(hidden)]` `try_*` 构造点（`Value::try_string*`、
  `JsObject::try_{ordinary,array,function,host_object,proxy}`、`Interp::try_{string*,new_object,
  new_array*,new_native*,new_cell,bigint*,builtin_function,new_proxy,new_revoker,
  new_iterator_prototype,make_promise_object}`）；引擎里 `JsResult` 边界内的构造点改走
  `Interp::box_alloc(interp.try_*(...))?`，失败为可 catch 的 `InternalError: out of memory`；
  直接 `Gc::new` 的 34 处也迁到 `Gc::try_new` + `box_alloc`。`out_of_memory` / `array_alloc` /
  `prop_alloc` / 新增 `box_alloc` 改为 `&self`，以便 total `new_native` 等内部调用可失败路径。
- **回归**：`crates/quickjs-pure/tests/alloc_failure.rs` 新增 `object_box_failure_is_catchable`
  与 `a_refused_box_leaves_the_heap_and_the_script_alive`（子进程，`BOX_ALLOCATION = 128`）：
  模板字面量的字符串盒被拒 → catch 到 `InternalError|out of memory|true`，脚本继续运行。
- **残余边界（不写成“不再 OOM abort”）**：引擎初始化/原型安装（各 `builtins::install`）、
  少数 total helper（`Interp::make_error`、`Interp::add_stack_skipping`、`part_object`、
  `iterator_result`/`done_result`/`value_result`、`new_suppressed_error` 等，位于 total 签名
  的函数里）仍走 total `new_object`/`string` → abort；`Drop for Gc` 的 `pending_releases.push`
  与 `Heap::collect` 的快照/标记栈属 C11，未改。清单 C1 行已把这部分写成“已覆盖（按 C1
  范围）+残余”。
- **API/门禁**：`docs/api-surface.txt` 重录——promised **4194 → 4197**（`Gc::try_new`、
  `GcAllocError`、两个 variant），internal **1180 → 1230**（隐藏 `try_*`；另把
  `api-surface.py` 的隐藏判定补成“方法自身的 `#[doc(hidden)]` 也继承”，否则它们会被误记为
  promised）。`compatibility.md` 的计数表同步。`check.sh` 的 clippy 段新增
  `intl`/`temporal`/`intl,temporal` 三个组合，CI 新增 `clippy-features` 矩阵 job（含默认空行，
  四行齐全）。

## S2 — 大索引数组的溢出表示（已完成 2026-12-28）

### 问题

`crates/quickjs-pure/src/object.rs` 的 `ARRAY_ELEMENT_LIMIT` 是 `1 << 24`。低于上界的数组
元素走稠密 `Vec`，超过上界的索引转成普通属性。源码注释已经写出两个后果：

- 普通属性表是线性扫描；大量高位索引写入因此可能退化成 O(n²)；
- 把原本的稠密写入推入普通属性表后，`--memory-limit` 看不到这部分增长。
  这正是之前尝试把上界降到 `2^22` 后回退的原因：64M 元素的 `fill` 从“受预算约束”变成
  “看不到增长的慢循环”。

这不是 test262 失败——主套件没有这样的失败，但它是脚本可以触发的资源行为问题。S2 先
复现和测量，再决定是否值得改内部表示。

### 工作

1. **复现（S2.1）。** 用可重放的微基准写入 `2^24` 上下的索引，分别记录墙钟、分配计数和
   进程 RSS；同时测 `N` 与 `2N` 的写入量，确认增长接近二次而不是线性。测一条
   `--memory-limit` 下的高索引批量写入，确认它现在是报错、变慢还是 abort。没有复现就
   不进入实现。
2. **定表示（S2.2）。** 设计只服务超限索引的溢出存储，要求索引访问不再线性扫描，同时保持
   稠密路径（尤其常见的小数组）不变。候选数据结构的取舍要记录：有序性、删除、属性描述符、
   空洞、`length` 截断、`seal`/`freeze`/`preventExtensions`、`OwnPropertyKeys` 的顺序、
   以及与普通字符串属性的区分。不要为了这一个问题重写整个属性表。
3. **补记账（S2.3）。** 超限索引的存储增长必须进入 heap 记账，使 `--memory-limit` 在它
   变成硬 abort 前能给出可 catch 的 `InternalError`。这与 S1 相邻但不是同一件事：S1
   关心失败转换，S2 关心这部分内存以前根本没有被计入。
4. **实现与回归（S2.4）。** 稠密路径保持原有快速路径；溢出路径上的属性操作、枚举顺序、
   描述符、截断和严格性都要有针对性测试。翻译层（Proxy、`Array.prototype` 方法）不改
   语义，只验证经过它们时仍落到同一个内部规则。

### 验收

- 有改动前后的同机微基准：高索引批量写的墙钟随 `N` 的增长不再呈现线性查找产生的二次
  形状，并记录分配数与 RSS；小数组/稠密数组的关键 bench 没有回归。
- 针对 `length`、空洞、描述符、`OwnPropertyKeys` 顺序、删除、截断、`seal`/`freeze`、
  字符串属性共存的测试通过；默认主套件、`test/staging`、`intl402` 与实验模式无新增差异。
- `--memory-limit` 在高索引写入导致内存超限时返回可 catch 的 `InternalError`，而不是
  因为未被记账而 abort；`-d` 统计能看到这部分。
- 不新增公开 API；不改 `ARRAY_ELEMENT_LIMIT` 来掩盖问题。
- `./scripts/check.sh` exit 0；bench ① 通过，③ 按诊断记录。

### 停止条件

- 复现不出来，或改变表示后会显著拖慢普通对象的属性访问：记录测量，停止实现。
- 不能在保持属性顺序、描述符和数组语义的前提下完成：回到设计，不先合一半。
- 降低 `ARRAY_ELEMENT_LIMIT`、把溢出条目塞进另一个同样线性扫描的表，都是已经知道会
  重现问题或只是改名的路线，不采用。

### S2 完成记录（2026-12-28，S2.1–S2.4）

**范围：只改超限索引（`>= ARRAY_ELEMENT_LIMIT = 1 << 24`）的数组存储与记账；稠密路径、
`ARRAY_ELEMENT_LIMIT`、普通对象属性表、`props` 的类型与公开 API 均未改。**

- **S2.1 复现**（见 [`s2-overflow-design.md`](s2-overflow-design.md) §S2.1）：
  `a[(1<<24)+1+i] = i`，N=2000/4000/8000/16000 墙钟 39/124/459/1816 ms（3.2×–4.0×）；
  `--memory-limit 2M` 下 15000 次高索引写入完整跑完、exit 0，`-d` 看不到它；
  N=100000 时 74.66 s。
- **S2.2 设计**（同上 §S2.2）：`ObjectData.overflow: BTreeMap<u32, Property>`（`pub(crate)`，
  不进 promised API）；按索引有序、`range`/`split_off` 为 O(log n)，属性描述符仍是完整
  `Property`，不新增第二套属性类型；与 `props` 同名数值键的兼容规则、`OwnPropertyKeys`
  顺序、`seal`/`freeze`/`preventExtensions`、`length` 截断与字符串属性的区分逐项记录。
- **S2.3 记账**：`OVERFLOW_ENTRY_BYTES = size_of::<(u32, Property)>()` 作为建模槽位大小，
  同时用于 heap 记账与 `-d` 报告（两者不会各说各话）。全部引擎写入口改为带 `&Heap` 的
  `try_define_key` / `try_define_data_key` / `try_create_data_property_key` /
  `define_function_property`（共 24 处调用点），新建溢出条目
  `heap.adjust_payload(+OVERFLOW_ENTRY_BYTES)`；`delete_key_accounted` 删除与
  `array_set_length`/`array_truncate` 的 `drop_overflow_above`（`split_off`）按移除条数退回；
  `JsObject::external_bytes` 的 Array 分支加上 `overflow.len() * OVERFLOW_ENTRY_BYTES`，
  使 register/释放与增量记账对称；`JsObject::props_len` 把溢出条目计入（内联缓存的
  “没有新增属性”守卫不会漏掉它）。**公开的 total 入口**（`define_key`、
  `create_data_property_key`、`delete_key` 等不带 heap 的 API）签名不变且不创建溢出条目
  （`try_define_key_inner` 只在 `heap: Some` 时走溢出表），因此不存在“记账时没加、释放时
  却被减”的条目；脚本可达的全部写/删入口都经带 heap 的入口。`-d` 的 `properties` 行把
  溢出条目计入 `prop_count` 与 `prop_size`，但不加入 `malloc_size` 的 `prop_bytes` 补项
  （它们已在 `heap.allocated_bytes()` 内，不重复计数）。
- **S2.4 实现与回归**：
  - 读/查/枚举/查找全部不线性扫描溢出表：`own_property_key`、`has_own_key`、
    `write_value_key`、`property_entries`、`own_keys`/`own_enumerable_keys`/
    `own_property_keys`/`own_property_keys_in_definition_order`、
    `first/last_present_at_or_above`、`first/last_undeletable_at_or_above`、
    `lowest_table_index_at_or_above`、`scan_indexed_own_property`。
  - 修掉两处随溢出条目出现的二次形状：`property_entries` 追加时扫 `out`（改扫 `props`）、
    `object_own_property_keys` 的 `numeric.contains`（改 `sort + dedup`）。
  - 新增 [`crates/quickjs-pure/tests/overflow_array.rs`](../crates/quickjs-pure/tests/overflow_array.rs)
    10 个测试（2026-12-31 增到 12 个，见下面「S2 后续」）：`OwnPropertyKeys`/`Object.keys`/`for…in`/`JSON` 顺序、空洞与 `delete`、
    `length` 截断、访问器与属性描述符、`seal`/`freeze`/`preventExtensions`、非规范数字串
    与字符串属性共存、写入与枚举的非二次增长（N=2000 vs 8000）、`--memory-limit 4M` 下
    200000 次高索引写入被 catch 为 `InternalError: out of memory` 且脚本存活、`-d`
    `prop_count` 精确 +100 且 `properties` 行不超过总计、反复写入/删除/截断后报告仍自洽。
  - 同机前后微基准（`/tmp/s21_bench.js`，`--release` 的 `qjs`，`Date.now()`）：
    N=2000/4000/8000/16000 墙钟 **3 / 6 / 9 / 23 ms**（改前 39 / 124 / 459 / 1816 ms），
    RSS 9060/9360/9808/10700 KB（改前 12064/12952/14032 KB）；`Object.keys` N=2000→32000
    为 2/2/3/6/11 ms；`malloc` 次数 N=2000→16000 为 22618→108949（近似线性，改前
    23342→107342，同为线性；瓶颈原是线性查找）。`--memory-limit 4M` 下 20 万次写入在
    16,837,052 长度处抛出可 catch 的 `InternalError: out of memory`、exit 0，改前 15 万次
    就完整跑完且 exit 0。
  - 验收：`./scripts/check.sh` exit 0（日志 `/tmp/s2-check.log`）；`api-surface.py --check`
    4194 promised + 1180 internal 不变；`verify-claims.py` 47/47；`git diff --check` 干净。
    默认 `test/built-ins` 18406/18406、`test/language` 23740/23740；`test/staging`
    1348/1384（36 fail，与 v1.0.2 基线相同）；`QJS_EXPERIMENTAL=1` 的 `intl402`
    3386/3394（8 条已知 CLDR 缺口）、`built-ins` 23040/23040、`staging` 1350/1387
    （37 fail，与基线相同）。
  - `BENCH_REPEAT=3 ./scripts/bench.sh --assert`：**① 14/14 通过**（最低
    `property:polymorphic` 0.15×，最高 `dispatch:empty-loop` 0.76×，`array:indexed`
    0.16×、`array:push` 0.17×、`array:map` 0.16×、`object:allocate` 0.32×）；**③ exit 4**
    （2 条低于记录值：`dispatch:empty-loop` 0.76× / 记录 0.92×、`string:concat` 0.62× /
    记录 0.76×，与 1.0.0 验收时记录的同样是这两条；③ 已豁免为 1.0 门禁、仅作诊断，**不
    写成通过**）。

### S2 后续（2026-12-31）：`for…in` 枚举溢出数组与稀疏 `length`

溢出存储把读写查降到 O(log n) 之后，`for…in` 仍是 O(N²)：键列表存在 `for_in_record`
自己的属性表里（每步按名查表）、每步重查枚举性又全表扫、`visited` 是 `Vec::contains`；
另外 `a.length = 4294967295` 的数组会按 `length` 而不是 `array_allocated()` 扫四十亿个
空槽。提交 `b243a55` 修掉这四处（键列表改数组、槽位 + `props_epoch` 守卫的 O(1) 枚举性
重查、`HashSet`、稠密前缀按 `array_allocated()` 截断），**没有公开 API 增量**（三个新
`JsObject` 助手都是 `pub(crate)`，promised 4197 / internal 1243 不变），`overflow_array.rs`
的计时测试同时改成 min-of-reps + N=4000/16000 + 8× 界并计时 `for…in`，另加 2 条回归
（共 12 个测试）。实测 `for…in` 8k/16k/32k：普通对象 92/317/1525 → **5/10/21 ms**、溢出
数组 **7/14/30 ms**、稀疏 `length` 7.95 s → 0 ms。`test262` 相关 area 逐用例不变。
**仍未修**：`Object.keys`/`values`/`entries` 对普通对象的 N 个字符串键还是 O(N²)
（见 `handoff.md` §11），不在 S2 范围内。
**2026-12-31 续**：这一条也已修——`PropertySnapshot`（`object.rs`）+ `interp.rs` 三个
`object_snapshot_*` 助手，把 `[[OwnPropertyKeys]]` 后逐键 `[[GetOwnProperty]]` 的十几个
内建（`Object.keys`/`values`/`entries`/`assign`/spread/`JSON.stringify`/
`getOwnPropertyDescriptors`/`defineProperties`/`freeze`/`seal`/`groupBy`/`allSettled` keyed/
import attributes）改走快照；8k/16k/32k 的 `Object.keys` 73/260/1306 → **1/2/4 ms**，
`JSON.stringify` 146/529/2598 → **2/5/10 ms**，无公开 API 增量（promised 4197 /
internal 1243），新测试 `crates/quickjs-pure/tests/object_enumeration.rs`（7 个）。
**仍在**：属性表**插入**侧（`props: Vec` + `try_define_key` 按名线性找已有键）的 O(N²)——
赋值 324/1208/6686 ms、`Object.assign` 目标端 241/875/4916 ms、`Object.freeze`
380/1433/7888 ms（每键改表 → epoch 变 → 回退）；见 `handoff.md` §6.5i 与 §11。
**2026-12-31 再续**：插入侧也修了——`ObjectData.prop_index: Option<PropIndex>`（表到 32
个属性才建；字符串按 WTF-8、symbol 按 identity 的两张 `HashMap`，项数与表长一致才信任，
命中复核槽位，**索引有效时未命中即"不在表里"**，这才让插入 O(1)）；删除原地重排槽号，
`retain`/数组截断/`with_mut` 清索引，`prop_index_bytes` 计入 `-d` 的 `properties` 行；
`props_slots_at` 改为直接查表索引。8k/16k/32k：赋值 **7/13/26 ms**、`Object.assign`
**4/8/18**、spread **2/5/11**、`Object.freeze` **2/4/9**、`getOwnPropertyDescriptors`
**4/8/18**；没有公开 API 增量（promised 4197 / internal 1243），`object_enumeration.rs`
10 个测试（+3），`test262` Object 3413/3413、JSON 164/164、Proxy 274/274、Reflect 153/153；
教训见 `handoff.md` §6.5j。**仍未修**：`delete` 全部 N 个键的 `Vec::remove` 位移（32k
2121 ms），见 §11。

## S3 — 可选 feature 门禁与 `Interp::execute` 体积守卫（已完成 2026-12-29）

这一批不改变引擎行为，目标是把两个已经出现过的“看不到”变成能失败的检查。

### S3.1 可选 feature 的 clippy

`quickjs-pure` 的 `intl`、`temporal` 默认关闭，现有的
`cargo clippy --workspace --all-targets -- -D warnings` 只看到一个 feature 组合。默认组合
之外还有已知的告警（例如 `temporal/plain.rs` 和关闭 `intl` 时的 `toLocaleString` 分支）。
这一批：

- 修掉这些告警，不改变运行期行为；
- 为 `cargo clippy` 增加至少四个组合：无 feature、仅 `intl`、仅 `temporal`、两者同时；
  保持 workspace/all-targets 的现有检查；
- 把这些组合放进 CI 的对应 job。若构建时长明显增加，先测量再决定是否只在 nightly/独立
  job 跑，不要静默删掉其中某个组合。

验收：四个组合 `clippy -D warnings` 均为零告警；默认与实验模式仍用原来的运行测试；
门禁至少在 CI 里真的执行，而不是只写在脚本文档里。

### S3.2 `Interp::execute` 体积守卫

`Interp::execute` 是一个巨大的 `match`，臂体里再加东西会改变整块热路径的布局；v0.17.47
有过只改这一处、连不做属性访问的用例也慢 3–6% 的记录。handoff §10 明确记着它没有测试
守着，现在“不相干的用例慢 5%”只是 bench ③ 的偶发信号，而 ③ 已豁免。

这一批先评估一个可自动失败的体积判据：

1. 在固定工具链、固定 profile 的构建上取 `Interp::execute` 的符号字节数，或用编译器
   IR/对象文件得到等价指标；记录重复构建以及工具链升级时的稳定性。
2. 只有跨重复构建稳定、且能区分“往循环体加代码”的指标才入门禁。基线连同工具链版本
   入库，超限报错时打印旧值、新值和如何更新基线。
3. 如果指标会随布局抖动、无法给出可信阈值，就保留测量脚本并记录为什么不做硬门禁；不要
   为了有测试而引入一个经常误报的检查。

验收：要么有在门禁中运行、并且能对超额增长失败的检查；要么有可重放的测量和“不设硬门禁”
的书面理由。无论哪种，后续修改循环体时都要留下实际测量的说明。

### S3 完成记录（2026-12-29）

**S3.1 可选 feature clippy 矩阵——完成。** 先修掉只在非默认 feature 组合下出现的告警
（`temporal/plain.rs` 的 dead code、只在 `intl` 或只在 `temporal` 下用到的字段/分支、
`quickjs-intl` 的 `from_str` trait lint 等），不改运行期行为。门禁两处：

- `scripts/check.sh` 的 clippy 段在默认 `cargo clippy --all-targets --offline -- -D warnings`
  之后循环 `intl`、`temporal`、`intl,temporal` 三个组合（`--workspace --all-targets`），
  四个组合全覆盖；
- `.github/workflows/ci.yml` 新增 `clippy-features` job（ubuntu，矩阵 `""` / `intl` /
  `temporal` / `intl,temporal`），CI 每次真的执行，不是只写在脚本文档里。

验收：四个组合 clippy `-D warnings` 零告警；默认与实验模式的运行测试不变。

**S3.2 `Interp::execute` 体积守卫——完成，硬门禁已入库。**

- **指标**：release `qjs` 二进制里四个热路径函数的 ELF 符号字节数（`nm -C -S
  --defined-only`）：`Interp::execute_instruction`（dispatch 的巨大 `match`）、
  `execute_bytecode`（包着它的循环与 fused 快路径）、`execute_fused`、`execute`（入口）。
- **稳定性**（rustc 1.100.1，`--release -p quickjs-cli`）：同一棵树重复构建 3 次（每次
  touch `interp.rs` 重编）四个数字**逐字节相同**：**471 / 10406 / 2766 / 44163**。
  工具链升级到 `1.102.0-nightly` 时为 471 / 10314 / 2743 / 44163（≈ −0.8% / −0.9%），
  所以基线文件记下 `rustc --version`，容差取 **+2%**：容得下工具链漂移，又抓得住真增长。
- **灵敏度**：把 `fast_field_get` 临时改成 `#[inline(always)]`，`execute_bytecode`
  10406 → 11135（**+729，+7.0%**，正是 v0.17.47 那次回退的形状）；往 `Nop` 臂体加一段
  现实大小的代码，`execute_instruction` 44163 → 44216（+53）；8 次 `black_box` 循环 +25；
  与热路径无关的改动是 0。指标不是饱和的。
- **入口**：`scripts/execute-size.py`（`--record` 重录；`--tolerance` 默认 2.0）+
  基线 `scripts/execute-size.txt`（含 rustc 版本、四个数字、profile 说明），已加入
  `scripts/check.sh`（在 `check-unsafe.sh` 之前，`cargo build --release` 只需编译 release
  目标，增量时很快）。超限时退出 1，逐函数打印旧值、新值、差值、百分比，并说明先把新增
  工作移出循环臂（通常是非内联 helper）；确认增长是有意且已用 `bench.sh ①` 量过的，再
  `--record` 并在提交里写明。`nm` 缺失 / 二进制被 strip / 非 ELF 时**大声跳过**并 exit 0
  （与仓库其它依赖工具链的门禁一致：不测开发者的环境）。
- **验收**：把基线里 `execute_instruction` 临时改小 1163（`scripts/execute-size.py` 报
  OVER、exit 1）后恢复即通过；`scripts/execute-size.py` exit 0。
- **S3.2 续（2026-12-31）：用 rustc 1.101.0 重录基线。** CI 的 clippy 用
  `dtolnay/rust-toolchain@stable`、已解析到 1.101.0（本机默认工具链现为
  `rustc 1.101.0 (4fe83d837 2026-12-22)`，见 handoff §6.3）；1.101.0 的代码生成让四个符号全**变小**：`execute_instruction`
  44181 → **44120**、`execute_bytecode` 10406 → **10314**、`execute_fused` 2766 → **2743**、
  `execute` 471 → **471**（−0.14% / −0.88% / −0.83% / 0%，在 +2% 容差内，不是增长）。按
  “基线要记下量它的编译器”的口径 `scripts/execute-size.py --record` 重录
  `scripts/execute-size.txt`（`# rustc: rustc 1.101.0 (4fe83d837 2026-12-22)`），
  重录后 `scripts/execute-size.py` 逐项 `+0.00%` 通过。没有引擎改动。

## S4 — test262 重钉试验（试跑与分类已完成 2026-12-28；不换 pin）

现在的 100% 是**对钉住的 test262 提交** `380d42b73e` 的 100%。新测试、新的提案和新的
规范文字不在里面。S4 不是立即换 pin，更不是追着把每个新提案都实现；它只回答“从旧 pin
到当前上游，我们多了什么、哪些是真 bug”。

### 试跑

1. 在**隔离的 checkout**里取一个新的上游提交，记录精确 SHA；用 `TEST262_ROOT` 指向它，
   不改现有基线 checkout，也不改 pin。
2. 用当前 runner 跑 `test/built-ins`、`test/language`，需要时加 `test/staging`、
   `test/intl402`；保留 `--outcomes` 的逐用例结果。当前 pin 的对照也按同一方式保留。
3. 把新增差异分类：真失败（旧 pin 通过或可运行、新 pin 失败）、新文件里我们跳过的、
   runner 尚不能识别的新 feature/新语法、纯规范改名或测试自身变化、以及参考实现也不通过
   的项。不要只统计总数。
4. 执行一次有时限的判定：
   - 真失败集中在已承诺的语言语义、且可以按失败签名成组修：提出后续修复批次，不在这
     一次试验里顺手改。
   - 真失败主要来自未承诺的新提案、线程/共享内存或未实现的 runner 能力：记录，不换 pin。
   - 需要先修改跳过判据才能表达新分类：先审查判据，不能为了换 pin 放宽。
5. 只有在新 checkout 上的结果已经逐条分类、剩余项有明确且已批准的跳过理由，才提出新的
   pin 和基线。换 pin 是一个单独的决定，必须同时更新 `docs/test262-status.md`、基线
   文件、README/handoff 中的数字与验证声明；旧数字保留在 CHANGELOG 里。

### 不预承诺的事

- 不承诺换到某个日期或某个提交；不在试验前承诺把新失败清零。
- 不因为新测试出现就自动实现 `decorators`、tail-call、source-phase imports、
  Atomics/SharedArrayBuffer 或新的 host 能力；这些需要独立立项。
- 不把“新 pin 下有失败”写成旧 pin 的 100% 失效；两者是不同口径，按日期和 SHA 记录。

验收：若换 pin，必须同时满足新 checkout 的逐用例分类完整、没有偷偷放宽跳过判据、文档
与基线一致、全部门禁通过。若不换，也必须留下分类结果、决定和理由，避免下一次重新做
同样的试跑。

### S4 完成记录（2026-12-28，不换 pin）

逐条分类与决定见 [`s4-test262-repin-trial.md`](s4-test262-repin-trial.md)。摘要：

- 隔离 checkout `/tmp/test262-new` @ `3bdf15a6e251c469fea90cc613486b84272785a7`
  （2026-12-20 提交），现有基线 checkout（`380d42b7`）与 pin 未动。
- 新 pin：`test/built-ins` **18490/18506**（16 FAIL、5502 SKIP）——新增 112 个文件：
  84 PASS / 16 FAIL / 12 SKIP；`test/language` **23893/23895**（2 FAIL、92 SKIP）——
  新增 155 个文件：153 PASS / 2 FAIL / 0 SKIP。**逐用例对比 0 回退**，无文件删除。
- 分类：**真失败 7 条**（参考实现通过）——
  `Array/length/set-index-non-extensible.js`（不可扩展数组 `Reflect.set` 应返回 `false`）、
  `Iterator/prototype/drop/does-not-get-value-of-dropped-results.js`（`drop` 读取了被丢弃
  结果的 `value`）、`Map|Object/groupBy/*` 3 条（回调抛错 / `ToPropertyKey` 抛错时未关闭
  迭代器）、`String/prototype/substr/{length-to-int-err,start-and-length-as-numbers}.js`
  （老 bug：未用 `ToIntegerOrInfinity(length)`，负数/小数 `length` 会在
  `builtins/string.rs:733` 的 `text[start..end]` **panic**）；**两边都失败 11 条**——
  `Array/prototype/sort/precise-length-1-no-access.js`、8 条
  `RegExp/buffer-boundaries/*`（新提案 `regexp-buffer-boundaries`，runner 无 feature 标签
  故记 FAIL）、2 条 `language/statements/continue/labeled-continue-label-set*.js`（新规范
  label-set 检查，参考实现同样报 SyntaxError）；**新增 SKIP 12 条**（9 条
  `Atomics/*/revalidate-range.js`、`SharedArrayBuffer/prototype/slice/zero-length-buffer.js`、
  2 条 `Temporal/*`，均为未承诺 feature）。
- **决定：不换 pin。** 理由：7 条真失败尚未修（含 1 个脚本可触发的 panic，均不是本轮
  S1.4/S2 引入）、新测试含未承诺新提案且要表达为跳过需先审查 runner 判据。修复这 7 条是
  后续单独的决定/批次；旧 pin 的数字与 `docs/test262-status.md`、基线文件保持不变。

### S4 真失败修复（2026-12-29，7 条，不换 pin）

用户在同日决定顺手修掉这 7 条真失败；**仍然不换 pin**（基线 checkout、`380d42b7`、
`docs/test262-baseline.txt.gz` / `docs/test262-language-baseline.txt.gz`、
`docs/test262-status.md` 与跳过判据都不改）。四处改动、四组签名：

- **`String.prototype.substr` 的 `length` 转换**（`builtins/string.rs`）：`count` 改为
  `arg_integer_or(interp, args, 1, 0.0)?`（`ToIntegerOrInfinity`，经解释器，所以
  `valueOf` 会跑、抛异常会传播、`Symbol` 是 `TypeError`），再按 `[0, size - start]`
  夹取——`NaN`/负数 → 0、`Infinity` → `size - start`。旧代码对原始值做
  `to_number().max(0.0) as usize`：`''.substr(0, {valueOf(){throw …}})` 不调用
  `valueOf`（`length-to-int-err.js`），`Infinity` 饱和到 `usize::MAX` 后 `start + count`
  回绕，`&text[start..end]` 在 `'abc'.substr(1, Infinity)` 上 **panic**
  （`start-and-length-as-numbers.js`）。这是脚本可触发的崩溃，改动前就存在。
- **`Reflect.set` 对不可扩展数组的返回值**（`interp.rs`）：
  `set_property_with_key_receiver_aware` 改为 `JsResult<bool>`，把 `[[Set]]` 的拒绝
  真的报出来（`DeleteFailure::Ignore` 分支返回 `false`；模块命名空间/代理/宿主类/
  不可写/只读长度/不可扩展/不可扩展上的空洞/数组越界表分支都按规范答 `false`）。
  它的三个调用者（`set_property_with_key` 的 total 包装 `.map(|_| ())`、typed array
  同 receiver 转发、`ordinary_set_with_receiver` 的同 receiver 分支）都改成传回布尔，
  因此 `Reflect.set(Object.preventExtensions([]), 0, 0)` 现在答 `false`、`length` 不变
  （`Array/length/set-index-non-extensible.js`）；extensible 数组仍答 `true`。
- **`groupBy` 的 `IteratorClose`**（`builtins/object.rs`、`builtins/map.rs`）：`GroupBy`
  的回调调用与 `Object.groupBy` 的 `ToPropertyKey` 都包进 `IfAbruptCloseIterator`，
  抛错时先 `close_iterator_after_throw`（正在传播的原错误优先于 `return` 抛的错）。
  修复 `Map/groupBy/callback-throws-closes-iterator.js`、
  `Object/groupBy/callback-throws-closes-iterator.js`、
  `Object/groupBy/invalid-property-key-closes-iterator.js`。
- **`Iterator.prototype.drop` 的取值时机**（`interp.rs` 新增
  `iterator_step_without_value`；`builtins/iterator.rs` 的 `KIND_DROP`）：被丢弃的结果
  按 §27.1.5.2 走 `IteratorStep` 而不是 `IteratorStepValue`，**不读 `value`**；源 `next`
  抛错仍原样传播并标记 helper done。修复
  `Iterator/prototype/drop/does-not-get-value-of-dropped-results.js`。

回归：新增 `crates/quickjs-pure/tests/s4_fixes.rs`（4 个测试，分别覆盖以上四处，含
`'abc'.substr(1, Infinity)` 不再 panic 与 `valueOf` 调用次数）。

验收（2026-12-29）：

- 新 checkout `/tmp/test262-new` 重跑：`test/built-ins` **18497/18506**（9 FAIL：8 条
  `RegExp/buffer-boundaries` + `Array/prototype/sort/precise-length-1-no-access`，全是
  “两边都失败”的 11 条里那 9 条；真失败 7 → 0）、`test/language` **23893/23895**（2 FAIL
  仍是 reference 同败的 label-set 两条）。逐用例 diff 只有那 7 条从 `FAIL` 变 `PASS`，
  其余 0 变化（`/tmp/s4-fixed-builtins.txt`、`/tmp/s4-fixed-language.txt`）。
- 旧 pin `380d42b7`：两个主套件逐用例与基线 +0/−0（见本文末验收记录）。
- `scripts/execute-size.py`：`execute_instruction` 44163 → **44181**（+18，+0.04%，在
  2% 容差内）；其余三个不变。基线已用 `--record` 重录为该值（`44181 / 10406 / 2766 /
  471`，仍为 rustc 1.100.1）。
- `BENCH_REPEAT=3 ./scripts/bench.sh --assert`：**① 14/14 通过**（最低
  `property:polymorphic` 0.15×，最高 `dispatch:empty-loop` 0.74×）；**③ exit 4**（2 条低于
  记录值：`dispatch:empty-loop` 0.74× / 记录 0.92×、`array:push` 0.16× / 记录 0.20×，
  与 1.0 验收时记录的同为这两条；③ 已豁免为 1.0 门禁、仅作诊断，**不写成通过**）。
  日志 `/tmp/bench-final.log`。
- `./scripts/check.sh` exit 0（日志 `/tmp/check-final.log`，含新的 `execute-size.py`
  门禁）；`verify-claims.py` 47/47；`api-surface.py --check` 4197 promised + 1230 internal；
  `git diff --check` 干净；`cargo fmt --all -- --check` 通过。

### S4 换 pin 落地（2026-12-29，test262 `380d42b7` → `3bdf15a6`）

试跑时（2026-12-28）决定不换 pin，7 条真失败修掉之后用户在 2026-12-29 **单独决定换**，
并整套基线重录。**没有引擎改动**：变化的全部来自上游测试集。

- 仓库里的 `tc39/test262` 切到 `3bdf15a6e251c469fea90cc613486b84272785a7`（完整克隆，
  `harness/` 43 个 `.js`、`test/built-ins` 24011、`test/language` 24271、`test/staging` 1495、
  `test/intl402` 3436 全在）。
- 默认构建：`test/built-ins` **18497/18506**（9 FAIL、5502 SKIP、24008 总）、
  `test/language` **23893/23895**（2 FAIL、92 SKIP、23987 总）；对旧基线的逐用例差分为
  **+0 / −0**（`scripts/test262-diff.py`：只有 112 / 155 条“only in current”）。11 条 FAIL
  全在新文件、参考实现同败：8 条 `RegExp/buffer-boundaries`（新提案
  `regexp-buffer-boundaries`）、`Array/prototype/sort/precise-length-1-no-access.js`、
  2 条 `language/statements/continue/labeled-continue-label-set{,-nested}.js`。
- 不进基线的那几块（同次实测）：`test/staging` 默认 **1348/1384**（parity gap 0，与旧 pin
  逐用例相同）；`QJS_EXPERIMENTAL=1` 下 `test/built-ins` **23108/23142**（34 FAIL、866 skip，
  其中 `built-ins/Temporal` 4603/4628；其后 §4.75 修掉 14 条，现 23122/23142、`Temporal` 4617/4628）、
  `test/staging` **1350/1387**、`test/intl402`
  3402/3425（23 FAIL、11 skip；`intl402/Temporal` 2063/2071）——**随后 §4.74 修掉 15 条，
  现为 3416/3425、`intl402/Temporal` 2071/2071**。
- 跳过判据一条没动（`regexp-buffer-boundaries` 不在 `MISSING_FEATURES` 里，所以那 8 条记
  FAIL 而不是 SKIP）；`docs/test262-baseline.txt.gz` /
  `docs/test262-language-baseline.txt.gz` 首行 `# test262 3bdf15a6e2`，`mtime=0` 重压；
  `docs/capability-report.md` 与五个 crate README 重新生成（百分比改为两位小数）。
- 逐条分类与全部数字见 [`docs/test262-status.md`](test262-status.md) §4.73；决定与试跑
  过程的记录见 [`s4-test262-repin-trial.md`](s4-test262-repin-trial.md)。

## P5 明确不排期的事

| 项目 | 为什么不在 P5 |
|---|---|
| P4 S3、`0.25×`、`0.5×`、任何新的分派/帧/槽位实验 | P4 S2 已判 no-go，S3 未授权；没有新的可复现 go 证据就不开始。P5 不把 0.5× 当前提。 |
| `Atomics` / `SharedArrayBuffer` / Worker | 需要线程与共享内存模型，当前是明确的非承诺；不在这个计划里凭测试数量立项。 |
| `decorators`、tail-call optimization、source-phase imports | 不是当前承诺；参考实现也不都支持。语言扩展要另立计划。 |
| 正则字面量的 4 条孤立代理项、runner 的 `$262.createRealm`/`$262.agent` 等 | 涉及源码表示或 host 层，成本高于收益；属于已知缺口，不是 P5 的可靠性批次。 |
| `intl402` 余下 8 条 | 全部是 ICU4X 2.4 缺失的 CLDR 数据；M14 已明确不自造 CLDR 子集。只接受上游数据更新，且要另测。 |
| 为了“更完整”而改默认 feature、改主套件分母或放宽跳过判据 | 会改变发布口径，不能作为附带改动。 |

## 建议的下一步

1. **P5 S0–S4 已全部完成**：S0 发布门（v1.0.0）、S1.1–S1.3（随 v1.0.2 发布）、S1.4
   （公开 `Gc::try_new` 按提案落地，4197 promised）、S2（大索引数组溢出表）、
   S3.1/S3.2（clippy 四组合 + `Interp::execute` 体积门禁）、S4（试跑分类、7 条真失败已修、
   **2026-12-29 换 pin 到 `3bdf15a6` 并整套基线重录**，见 [`test262-status.md`](test262-status.md) §4.73）。
2. 仍开着的单独决定：`regexp-buffer-boundaries`/label-set 这类新提案要不要立项（换 pin 后
   它们是 8 + 2 条可运行失败、参考实现同样失败，没有进跳过表）；`intl402` 在 `3bdf15a6`
   上余 9 条（8 条老 CLDR 缺口 + 1 条参考同败 `getNumberingSystems/selected-outputs`，
   §4.74 修掉另外 15 条）、`built-ins/Temporal` 余 11 条（全是参考同败的 `[Bad/IANA/00]`，
   §4.75 修掉另外 14 条）要不要动——前者要自己造 CLDR 子集（`m14-plan.md` §6 写死不做），
   后者要改 `ixdtf` 的 IANA 名文法；版本号与发布动作。都不自动开始。
3. 保持 `docs/api-surface.txt`、test262 跳过判据和 NFR-2 的历史记录，除非单独决定。
