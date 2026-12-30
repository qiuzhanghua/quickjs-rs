# test262 现状（基线测量）

测量时间：**换 pin 后的整套基线重录（2026-12-29，test262 `3bdf15a6`）**；上一版是
2026-12-03 的 v0.14.1 冻结（test262 `380d42b7`），v0.14.0 那一版不测 test262

> 第 2 节的数字与入库的 `docs/test262-baseline.txt.gz` 是**同一份测量**，`scripts/verify-claims.py`
> 拿它们俩互相校验，所以两者必须一起改。
>
> 历史是分轮记的：第 4 节起是 v0.2–v0.6 那一串修复的账。v0.7.0 之后（M10b 尺子、私有类元素、
> 异步生成器、模式绑定、参数作用域）的逐轮数字在 `CHANGELOG.md` 与 `docs/m10-plan.md`，不在这里
> 重复——这里只维护「现在是多少」和「这一条是怎么量出来的」。

原基线：2026-11-22（提交 `4a30079`，最后一轮修复到 `93ecc32`，均在 v0.4.0 之后）

**可复现**：逐用例结果已入库为 `docs/test262-baseline.txt.gz`（首行是 test262 提交号，其后
24008 行 `PASS`/`FAIL`/`SKIP` + 用例名 + 跳过原因）。任何一次新跑都能和它做集合差分：

```sh
TEST262_OUTCOMES=/tmp/now.txt ./scripts/test262.sh
python3 ./scripts/test262-diff.py /tmp/now.txt     # +N fixed / -M regressed
```

差分按**用例名**求，不按总数。这一点不是洁癖：下面第 7 节里"修好 978 例、回归 0 例"
这类结论，全部靠这个比较得出；而总数相同的两次运行，完全可能是一次回归加一次修好
互相抵消。`test262-diff.py` 遇到任何回归就返回非零。

**当前可运行通过率 90.2%（16453/18232），逐用例与 v0.13.0 的基线相比 +734 / -2**
（RAB 视图语义 §4.34 +411、`TypedArray` 的参数转换 §4.35 +153、`Array.prototype`
的写回与迭代 §4.36 +48、`@@matchAll` 与三个被它遮住的错答案 §4.39 +123；那 2 条
「回归」是 `push` 的稠密快路径不查原型链 setter，**在 v0.13.0 的 HEAD 上同样失败**，
见 §4.34 末）。
分母仍是 18232：这一批没有动跳过表。

**v0.14.0 没动这个数字**：那一版全是宿主层与门禁（Windows 分支、`-d` 内存报告、
`std` 的导出面），test262 只跑 `test/built-ins`，看不见这些；基线文件因此与 v0.13.1 是
同一份。`verify-claims.py` 拿入库基线互校的 26 个数字也一个没变。
**v0.14.1 重新冻结了**：90.2%（16453/18232），逐用例 +123 / -0。
每一节的数字都是逐用例差分得来的。

> 分母从 17823 涨到 18232 不是新加了用例：`resizable-arraybuffer` 不再按 feature 跳过，
> 409 条原本「跑不通」的用例进入了可运行集合。**分母变了，所以 88.2% 与 88.5% 之间不能直接
> 相减**——逐用例差分（+411 / -2）才是可比的那个数。

复现：

```sh
./scripts/test262.sh                      # 全部 test/built-ins
TEST262_GROUP=1 ./scripts/test262.sh      # 按部件分组
TEST262_SIGNATURES=1 ./scripts/test262.sh # 失败形态聚类
```

---

## 1. 为什么要先测这个

项目原有的差分套件（`scripts/lang-diff.py`）跑的是上游自己的 `tests/*.js`——七个文件，切片 runner 实际只看五个。它是个合格的回归网，却是个不合格的覆盖率度量：整个语料里 TypedArray 只出现约五次，私有类字段一次都没有。于是"80/85 通过、无已知缺口"这句话在 `[...new Uint8Array([1])]` 抛异常、`#x` 编译不了的时候依然成立。

**窄样本上的绿色数字，对被样本未触及的部分不构成任何证据。**

test262 是标准自己的套件，`requirements.md` 本来就把"test262 对应用例通过"写成了 FR-3／FR-5 的验收口径。所以无论如何都要接；先测的意义在于，让之后"我们修好了"这句话可被检验。

## 2. 数字

两个套件，分开报，从不相加：

| | `test/built-ins`（标准库） | `test/language`（语言本身） |
|---|---|---|
| 用例总数 | 24008 | 23987 |
| **可运行中通过** | **18497（99.95%）** | **23893（99.99%）** |
| 可运行中失败 | **9** | **2** |
| 跳过——引擎没这个功能 | 5214 | 70 |
| 跳过——runner 没这个能力 | 287 | 22 |
| 跳过——用例与它自己引的规范矛盾 | 1 | 0 |

> **这 9 条与 2 条都在换 pin 带来的新文件里，而且参考实现 `oracle/quickjs-master/qjs`
> 在同一条上同样失败**（`3bdf15a6` 上逐条复核过）：8 条是 `RegExp/buffer-boundaries` 的新提案
> `regexp-buffer-boundaries`（`\A` `\z` `\Z`，runner 还没有这个 feature 标签，所以记 FAIL
> 而不是 SKIP）、1 条 `Array/prototype/sort/precise-length-1-no-access.js`（`length == 1` 的
> 精确排序不得读下标 0）；language 的 2 条是 `labeled-continue-label-set{,-nested}.js`
> （新规范的 label set，参考同样报 `SyntaxError: break/continue label not found`）。
> **没有一条是我们单独失败**；旧 pin 的 18406 + 23740 条在 pin 换过之后逐条仍是 PASS
> （0 回退）。下表的“100%”是上一版（`380d42b7`）的口径，原文保留在下面作为历史。

> **这一节以前只报 `test/built-ins`，却把结论写成「全量 test262 99.99%」。** 那不是数字错，
> 是口径错：`test/language` 有 24115 个文件，一个都没跑过，而 `test/built-ins` 的 100% 读起来
> 像语言也实现了。实测之后它是 94.5%（1311 条失败）。两个数字现在都在页面上，且都不许
> 单独引用——相加会让强的一半替弱的一半背书，这正是上一版做过的事。

> 这一版的数字在 **Linux**、test262 `3bdf15a6` 上重测（pin 从 `380d42b7` 换过来，换 pin 的整套基线重录见 §4.73）。
>
> **那条长期存在的「macOS 恒比 Linux 多 1 条」没有了。** 它记的是
> `Array/S15.4_A1.1_T10`：macOS 上 `ulimit -v` 静默失效，那条用例本来就 PASS，Linux 上限制
> 真生效就 abort。两版都把它写成"环境差异"是对的，但把它当成差异记下来之后就没人再问
> 「为什么一个合法程序会耗尽 512 MiB」。根因是我们自己的两个常量互相矛盾——
> `ARRAY_ELEMENT_LIMIT` 是 `2^26` 个元素，16 字节一个，合 **1 GiB**，而 runner 给每个引擎
> 进程的地址空间是 **512 MiB**：守卫的界比它保护的进程还大，于是进程先 abort，守卫永远
> 来不及说 `false`。降到 `2^24`（256 MiB，runner 上限的一半）后这条用例在 Linux 上也通过，
> 两个平台的分母终于一致（见 4.61）。**"某台机器上少一条"这种解释，本身就是一条待查的缺陷。**
>
> `scripts/verify-claims.py` 会拿这张表和基线文件对账，所以两者必须同源。

与上一次记录（10845/17665）相比净 +371 例、回归 0 例，但那一次 6220 条跳过里有 822 条
是被过期的跳过表挡住的（`flag:async` 与 `explicit-resource-management`），解锁后分母
变大，通过率因此从 61.4% 降到 60.7%。百分比下降与引擎变好同时成立。

在那之后再修掉可构造性（4.12）又得 +332 例、再修 `Math`/`Number` 的 `ToNumber`（4.13）
得 +7 例，两次回归都是 0，通过率回到 62.5%。补上 Iterator helpers（4.16）再得 +523 例，
再把 helper 的关闭语义与 `zip`/`zipKeyed` 对齐（4.17）得 +405 例，两次回归都是 0，
到 67.5%。再补 `Array` 的缺件与两处语义（4.21）得 +475 例，回归 1 例——那 1 例经查是
**此前的假通过**，见 4.21 末尾，所以真回归是 0，通过率到 71.1%（13152/18487）。
再补 `Array.fromAsync`（4.23）得 +219 例、回归 0，到 72.3%（13371/18487）。之后四轮：
`ToBigInt`（4.24）得 +219、`String.prototype` 的 `ToString`（4.25）得 +358、
B 批的三个整块（4.26）得 +567、弱引用一族（4.27）得 +324、Unicode 属性转义（4.28）
得 +648，回归都是 0，
到 80.7%（14910/18487）。之后三轮：`normalize`/well-formedness 与 `pad` 四缺陷、
数组元素描述符（见 `CHANGELOG` 的 v0.11.0 段）到 84.5%（15072/17823），
`replaceAll` + `GetSubstitution`（4.32）再 +101 例到 **85.1%（15173/17823）**。

**基线绑定了 test262 的提交。** `docs/test262-baseline.txt.gz` 首行现在是
`# test262 <commit>`。没有这一行时，检出被清掉后重新克隆会落到新的 HEAD，
分母悄悄变化（实测从 23885 变成 23888，再变成 23896），存下来的数字就对不上了。

跳过不是"通过"，所以它单列。按原因：

按原因的 **built-ins** 那一列（test262 `3bdf15a6`，2026-12-29）：

| 原因 | 数量 |
|---|---|
| `feature:Temporal` | 4636 |
| `feature:SharedArrayBuffer` | 216 |
| `runner: $262.createRealm` 未实现 | 167 |
| `runner: $262.agent` 未实现 | 112 |
| `feature:Atomics`（含 `.waitAsync` 48、`.pause` 5） | 286 |
| `feature:ShadowRealm` | 61 |
| `feature:regexp-duplicate-named-groups` | 15 |
| `runner: $262` 在模块用例中不可用（`AbstractModuleSource`） | 8 |
| 用例与它自己引的规范矛盾（`test262-defect`，§4.69） | 1 |

`language` 那 70 条 feature 跳过是 `tail-call-optimization` 34、`decorators` 24、
`import-bytes` 5、`lone-surrogate-in-source-text` 4、`SharedArrayBuffer` 2、
`source-phase-imports` 1；runner 22 条是 `$262.createRealm` 19 + `AbstractModuleSource` 3。

`runner:` 那 287 条是**本 runner 的缺口，不是引擎的**。Temporal（4636，含 8 条 Date）
占了跳过的 84%，这些用例需要编译期 `temporal` feature 与运行期 `--experimental`，默认构建
不开启；M13 实现了 Temporal 命名空间，本轮补上 Date 方法，但默认门禁仍不解锁。这只是把
"被 feature 挡住的"与"做了但坏了"分开。

**跳过表曾经过期，代价是 822 条用例从未被测量。** 两张表原先还各有一条：

| 已移除的跳过理由 | 实际情况 |
|---|---|
| `flag:async`（`$DONE` 未接线）632 条 | Promise 与微任务队列在 M5 就绪，跳过理由停在"M5 之前"。runner 按 INTERPRETING.md 补上 `doneprintHandle.js` 与 `$DONE` 判定后，这批用例立刻可跑 |
| `feature:explicit-resource-management` 202 条 | `using`、`DisposableStack`、`AsyncDisposableStack`、`SuppressedError` 早已可用。解锁后 `DisposableStack` 单目录即 **75/92（81.5%）** 通过 |

两张表与 `MISSING_FEATURES` 常量一样，是**写死的字符串**。它们的失效没有机制提醒，
所以"跳过"从"暂时不算"悄悄变成了"永久不算"。解锁后净 +371 例、回归 0 例
（`DisposableStack` 75/92、`AsyncDisposableStack` 81/103、`SuppressedError` 16/21）；
同时可运行分母从 17665 涨到 18487，于是通过率反而从 61.4% 降到 60.7% ——
**数字变低而引擎变强**，这是聚合指标会骗人的又一个例子。

### 2.1 不进基线的两个套件：`intl402` 与 Temporal

基线文件只覆盖 `test/built-ins` 与 `test/language`，因为另外两块**要靠编译期 feature 才跑得起来**
（`QJS_EXPERIMENTAL=1 ./scripts/test262.sh intl402`），而门禁用的默认构建里 `Intl`/`Temporal`
都是 `undefined`。它们的数字记在这里，基线不动。

`intl402`（M14 的范围，test262 `3bdf15a6`，2026-12-29；`QJS_EXPERIMENTAL=1`）：

| | 可运行 | 通过 | 失败 |
|---|---|---|---|
| 整个 `intl402` | 3425（+11 skip） | **3416** | 9 |
| `intl402/Temporal/` 目录（M13 的范围） | 2071 | **2071** | 0 |
| 目录外（M14 的范围） | 1354（+11 skip） | **1345** | 9 |

**2026-12-29 已修掉换 pin 带来的 15 条**（记录在 §4.74）：分母不变，通过数 3402 → **3416**，
`intl402/Temporal` **2071/2071**（参考实现是 2058/2071）；余下 **9** 条 = 8 条 ICU4X 2.4 缺的
CLDR 数据（下面那张表）+ 1 条 `Locale.getNumberingSystems/selected-outputs`（参考实现同败）。

换 pin 之前（`380d42b7`）是 3386/3394，余 8 条全是 ICU4X 2.4 缺的 CLDR 数据。换 pin 之后
分母从 3394 涨到 3425（`intl402` 新增 31 个文件，21 PASS / 10 FAIL），失败从 8 条变成
23 条，按来源分成三组（**三组都已在 §4.74 修掉**）：

- **旧文件 + 新断言（5 条，`M`）**：`intl402/Temporal/{PlainDate,PlainDateTime,PlainMonthDay,
  PlainYearMonth,ZonedDateTime}/from/islamic.js` 各加了一条 `Temporal.X.from("1500-01-01[u-ca=islamic]")`
  应抛 `RangeError` 的断言。我们答的是 `Temporal` 接受 `islamic` 的字符串式日历标注（旧断言
  用属性袋，那个路径是对的）；参考实现同样失败（`islamic-rgsa` 的姊妹测试它倒过了）。
- **新文件里的失败（10 条）**：`NumberFormat/prototype/format/{intl-mathematical-bounds,
  bound-format-stored-in-instance}.js`、`DateTimeFormat/prototype/format/bound-format-stored-in-instance.js`、
  `Locale/prototype/getNumberingSystems/selected-outputs.js`、`PluralRules/prototype/select/{bigint,
  string-rounding-mode}.js`、`selectRange/bigint.js`、`Temporal/ZonedDateTime/prototype/{equals,
  since,until}/equal-time-zones-matching-*.js`。其中 **6 条参考实现同样失败**
  （`DateTimeFormat/.../bound-format-stored-in-instance`、`getNumberingSystems/selected-outputs`、
  `intl-mathematical-bounds`、`PluralRules/select/{bigint,string-rounding-mode}`、
  `selectRange/bigint`），真正只有我们失败的 **4 条**是 `NumberFormat/.../bound-format-stored-in-instance`
  与 3 条 `ZonedDateTime` 等时区分支。
- **只有我们失败的 4 条**（`NumberFormat/.../bound-format-stored-in-instance` 与 3 条
  `ZonedDateTime` 等时区分支）已修。
- **旧的 8 条 CLDR 缺口原样保留**（见下面的表），另加 `getNumberingSystems/selected-outputs`
  1 条（`ar` 的默认编号系统；参考实现同败）——这 9 条就是当前余下的全部。

对参考实现逐条分类（同一 `3bdf15a6`、`QJS_EXPERIMENTAL=1`；数字是修前的）：参考 **31 fail**、
我们 23 fail，**两边都失败 6 条**（都在新文件里），**只有我们失败（parity gap）17 条** = 换
pin 前就记着的 8 条 CLDR 缺口（`NumberFormat.formatRange{,ToParts}` 3、
`DateTimeFormat.formatRange{,ToParts}` 2、`Locale.getCalendars/region-priority` 1、
`Locale.getTimeZones{,Sorted}` 2）+ 5 条 `islamic`（新增的字符串式日历断言）+ 3 条
`ZonedDateTime/equal-time-zones` + 1 条 `NumberFormat/.../bound-format-stored-in-instance`
（format getter 每次返回同一个绑定函数）。修掉 15 条之后（§4.74）：我们 **9 fail** = 8 条
CLDR 缺口（parity gap）+ 1 条两边同败的 `getNumberingSystems/selected-outputs`，参考实现仍是
31 fail，即我们比参考多过 **22** 条。**这些是 pin 换了以后才看见的，不是新的引擎回退**：旧
pin 的 3386 条逐条仍 PASS。

**M14 F 期在 v0.25.0 收口**：`Intl.Locale-info` 的七个 `getX` 落地
（`getWeekInfo` / `getTextInfo` / `getHourCycles` / `getNumberingSystems` / `getCalendars` /
`getCollations` / `getTimeZones`），`intl402` 逐用例差分 **+76 / −0**（3310 → 3386）。
`intl402/Locale` 121 → **186/189**、`intl402/Intl` **66/66**、
`intl402/String/prototype/localeCompare` **10/10**、`intl402/Array` 2/2、
`intl402/TypedArray` 1/1、`intl402/Date` 12/12。两个 Temporal 套件仍 **6677/6677**
（`built-ins/Temporal` 4626 + `intl402/Temporal` 2051）。

**M14 E 期在 v0.24.0 收口**：`Intl.Segmenter` **77/77**、`Intl.DisplayNames` **56/56**、
`Intl.DurationFormat` **110/110**，`intl402` 逐用例差分 **+239 / −0**（3071 → 3310）。
`DurationFormat` 落地之后 M13 的最后一条也跟着绿了——`Temporal.Duration.prototype.
toLocaleString` 走它——于是 **`intl402/Temporal` 2051/2051**，两个 Temporal 套件合起来
**6677/6677**，与 test262 的用例总数相等（参考实现是 6664）。

换 pin 之前余下的 **8** 条（`380d42b7` 口径），每一条都指向 ICU4X 2.4 没有的那份
CLDR 数据，不是算法写错；`3bdf15a6` 上这 8 条原样保留，另加的 15 条（上面三组）已全部修掉：

| 数量 | 用例 | 真因 |
|---|---|---|
| 3 | `NumberFormat/prototype/formatRange{,ToParts}` | CLDR 的**数字区间模式**（区间分隔符 `–` / ` - `、约等 `~{0}`、前后缀折叠）——ICU4X 2.4 没有 `NumberRangeFormatter`，这份数据也不在 `icu_decimal` 里 |
| 2 | `DateTimeFormat/prototype/formatRange{,ToParts}/temporal-objects-resolved-time-zone.js` | ICU4X 的时间区间模式在「只差小时」时丢掉 `second`（给 `1:30 AM – 2:30 PM`，V8 给 `1:30:45 AM – 2:30:45 AM`） |
| 1 | `Locale/prototype/getCalendars/region-priority.js` | 要 `calendarPreferenceData` 的**多项列表**：ICU4X 只运首选项，`fa-IN` 与 `fa-JP` 都成了 `["gregory"]`，五级优先级无法逐级区分 |
| 2 | `Locale/prototype/getTimeZones/output-array{,-sorted}.js` | 要 CLDR/IANA 的**区域→时区**表；`icu_time` 有区名与偏移，但都按时区键、从不按区域 |
| 1 | `Locale/prototype/getNumberingSystems/selected-outputs.js` | 要 CLDR 的 `defaultNumberingSystem` 逐语言表：`ar` 的默认被答成 `latn`，CLDR 是 `arab`；参考实现（Node v26.13.1 / ICU 78.3）同一条上也失败 |

`Locale-info` 的七个方法里，`getCalendars` 只答首选项、`getCollations` 只答本 build 的
`Collator` 真能解出的那些、`getTimeZones` 恒答 `undefined`——三个都是**答案比 CLDR 短**，
不是答案错，理由逐条写在 `quickjs_intl::intl::locale_info` 的模块文档里。

**分母在 M13 A 期前后跳变过一次，读历史数字时要当心。** v0.22.0 记的是「958/1272」，
那是 `Temporal` 还按 feature 跳过时的数；A 期接上 `temporal` feature 之后那 2051 条立刻
进入可运行集（现在 `3bdf15a6` 上是 3425）。**通过数只从 958 涨到 991（+1 `Instant` 的
`toLocaleString`、+32 条带 Temporal feature 的），分母却涨了近三倍**——百分比从 75% 掉到
29%，而引擎没变差。这是「解锁跳过条目」第三次以这种方式改变聚合指标（前两次见下面的
跳过表段），所以这两个套件的数字**按 area 报，不报总百分比**。

**基线文件仍只记默认构建**：它记的是没有 `intl`/`temporal` feature 的 `test/built-ins`
与 `test/language`，Temporal 那 4636 条在那边仍然是 `feature:Temporal` 跳过。所以
`docs/test262-baseline.txt.gz` 与上面这张表**不同源**，`scripts/verify-claims.py` 只把
§2 那两行和基线互校。

M14 的四个 D 期 area 都是 100%（`Collator` 64/64、`PluralRules` 52/52、`ListFormat` 80/80、
`RelativeTimeFormat` 79/79）；`DateTimeFormat` 已经是 243/245（那 64 条带
`features: [Temporal]` 的用例随 M13 B/D/E 期转绿了）。

**实验模式（`QJS_EXPERIMENTAL=1`）下的同一把尺子**：换 pin 后（`3bdf15a6`，2026-12-29）
实测 `built-ins` **23122/23142**（20 fail、866 unsupported；修 §4.75 的 14 条之后）。修前 23108/23142（34 fail）。换 pin 前（`380d42b7`，
2026-12-23）是 23040/23040，此前 `Date/prototype/toTemporalInstant/*` 的 8 条已全部通过；
`Date.prototype.toTemporalInstant` 在安装 `Temporal` 全局后定义到 `Date.prototype`，arity 为 0。
`staging` 换 pin 后同次实测 **1350/1387**（37 fail：36 wrong + 1 hang，100 skip），与
`380d42b7` 上逐用例完全相同，parity gap 仍是 **0**。
换 pin 后的 34 条 fail 由三块组成：9 条 `RegExp/buffer-boundaries` + `Array/prototype/sort/
precise-length-1-no-access`（默认构建同样失败，参考实现同样失败）、以及 **`Temporal` 的 25 条**
（§4.75 修掉 14 条，剩 11 条，都是非法 IANA 时区标注、参考同败）。
`built-ins/Temporal` 的分母 4626 → 4628（2 个新文件），另有 **11 个旧文件加了新断言**，25 条
fail 全在这 11 个里：13 条只有我们失败（字符串里非法 IANA 时区标注 `[Bad/IANA/00]` / `[?]`
没被拒绝、`rounding` 的字符串边界、missing-month 先于 out-of-range 的 TypeError/RangeError
顺序、`MonthDay` 与时间的消歧），12 条我们与参考都失败；参考实现（`QJS_EXPERIMENTAL=1`）在
同一目录 **4614/4628**（14 fail）。修掉 §4.75 的 14 条之前参考比我们多过 2 条
（`ZonedDateTime/prototype/{since,until}/rounding-at-limits.js`），修完之后我们 **4617/4628**
（11 fail）比参考多过 3 条。
`intl402/Temporal` 换 pin 后首测 **2063/2071**（8 fail，换 pin 前 2051/2051）；修掉 §4.74 的 15
条之后是 **2071/2071**（参考实现 2058/2071，13 fail）。
这些数字同样不进默认基线；该方法只在 `temporal` feature 编译且运行期加 `--experimental` 时
存在，默认构建和默认运行期（即使编译了 feature 但不加 `--experimental`）下仍然没有它。


## 3. 失败面在哪

按部件（仅可运行，取自 `docs/test262-baseline.txt.gz`，与第 2 节同一份测量）：

**失败面只有换 pin 带进来的 11 条**（`3bdf15a6`，参考实现同败，见 §2 的边框说明）：
`test/built-ins` 9 条 = 8 条 `RegExp/buffer-boundaries` + 1 条 `Array/prototype/sort/
precise-length-1-no-access.js`；`test/language` 2 条 = `labeled-continue-label-set{,-nested}.js`。
其余 18497 + 23893 条可运行用例全过。`380d42b7` 上是 18406/18406 与 23740/23740、无失败面。

下面两张表是**历史记录**，写的是失败面曾经的样子；它们在 v0.18.1 归零之后就只作参照，
不再描述当前状态。要判断某个形态是否还在，重跑 `TEST262_SIGNATURES=1`。

合计当时 1 条，对上那时的「可运行中失败」。现在是 0。

**这张表曾经整整落后两轮**，而且落后得很难看：它写着 `Promise` 372、`Array` 276、
`TypedArray` 210，实际是 46、147、74。原因正是它上面那句话——表是手抄的，没有机制逼它
跟着基线一起改。现在表里加了「可运行」一列，乘一下就能和第 2 节的 18352 对账，抄错会立刻
显形（`scripts/verify-claims.py` 目前只校第 2 节的数字，这一列是给人看的自查把手）。

`Promise` 从 372 降到 46 是 v0.13.0 的 `NewPromiseCapability(C)`；`Array` 从 912 降到 116
是 4.21/4.23/4.36 三轮之和；`TypedArray` 从 210 降到 74 是 4.34–4.36；`String` 从 222 降到
120 是 4.42 的 `toLocale*` 一族（52 条）；`Math` 整组出榜（58 → 16，8 个超越函数补上），
`Map` 从 67 到 31 是 `getOrInsert*`（23 条）加 `-0` 归一化。
`RegExp` 那时是最大的一簇（132 条），集中在 `v` 模式的语法边角（`unicodeSets` 29 条）与
`Object` 的 `toString`/`valueOf` 一族（129 条）。两簇现在都是 0。

按失败形态（同一缺陷会聚成一类；`TEST262_SIGNATURES=1` 的实测输出）：

| 数量 | 形态 | 等价于 |
|---|---|---|
| 222 | 期望抛 `TypeError` 却没抛 | 缺参数/类型校验 |
| 218 | `SameValue` 不符 | 逐条语义 |
| 147 | `TypeError: undefined is not a function` | 缺失方法（部分 TypedArray 方法、`Symbol.species` 一族） |
| 91 | 期望抛 `Test262Error` 却没抛 | 断言本身没被触发，即被测行为没有发生 |
| 75 | async 用例：期望 reject 却抛出 | Promise/async 语义 |
| 70 | 正则 `invalid group` | `v` 模式的语法边角 |
| 58 | `cannot read property 'get' of undefined` | 缺失访问器（`Symbol.species`、`RegExp` 协议方法） |
| 56 | `target is not an object` | `Proxy`/`Reflect` 参数校验 |
| 29 | `method called on a non-RegExp` | `RegExp.prototype` 方法对非正则接收者过严 |
| 27 | 期望 parse 期 `SyntaxError` 却执行了 | 早期错误检查缺失（M10c） |
| 26 | `cannot read property 'set' of undefined` | 同上，缺失访问器 |
| 17 | `memory allocation of 536870912 bytes failed` | 见 4.32：稠密数组 + runner 的 512MiB `ulimit` |

**这张表会过期，而且没有机制提醒**——上一版里"lookbehind 不支持""`WeakRef` 一族未实现"
"缺 `ASCII_Hex_Digit`"三条在写下的那天之后就被修掉了，却继续挂在表上充当"失败面"。
所以它现在只作**当时**的分布参考：要判断某个形态是否还在，重跑 `TEST262_SIGNATURES=1`。

## 4. 已确认的引擎缺陷（有最小复现）

### 4.1 函数的 `name`/`length` 不可配置（约 520 条）— ✅ 已修

```js
Object.getOwnPropertyDescriptor(function f(a){}, "name").configurable  // 应为 true，实为 false
```

两个属性都按 ES 规范应为 `configurable: true`。影响 `Object.assign`、`Function`、每个内建方法的 `length.js`／`name.js` 用例——这类用例每个部件都有几个，所以它是**唯一一条横跨所有部件的缺陷**，修一次收益最广。

根因不是漏写某个属性，而是 `Property::with_attributes(value, writable, enumerable)` 把
`configurable` 绑死在 `writable` 上。这个推导对"内建方法"（`writable:true, configurable:true`）
成立，而对函数上另外两种形态都不成立：

| 属性 | 规范 | 旧推导 |
|---|---|---|
| 内建方法 | `writable:true, enumerable:false, configurable:true` | 对 |
| `name` / `length` | `writable:false, enumerable:false, configurable:true` | 错（两个方向里的第一个） |
| 函数 `prototype` | `writable:{用户函数 true, 内建 false}, enumerable:false, configurable:false` | 错（第二个） |

已新增 `Property::name_or_length` 与 `Property::prototype_of` 把这两个例外收进一处，
并在 `with_attributes` 的文档里写明它只对第一种成立。

连带修掉的三处（同一类错误的其它出口）：
- 匿名函数／箭头函数的 `name` 属性**根本不存在**，应为存在且为 `""`；
- 类构造器的 `length` 被写成 `enumerable: true`（应为 `false`）；
- 用户函数的 `prototype` 被写成 `configurable: true`（应为 `false`）。

### 4.7 匿名类表达式求值为 `undefined` — ✅ 已修

```js
var x = class {}; print(x)          // 实为 undefined
print(typeof (class {}))            // 实为 TypeError: undefined is not a function
```

编译器在类作用域里用 `name.unwrap_or_default()` 去 `SetInit` 一个绑定，匿名类没有这个绑定，
于是对空字符串名字发出一条全局存储指令。修法是只在确实有类名时才初始化该绑定。

修好后 NamedEvaluation 也随之正确：`var x = class {}` 的 `x.name === "x"`，而 `(class {}).name === ""`。

### 4.2 原始值接收者未装箱（ToObject）+ 数组方法快照接收者 — ✅ 已修

```js
Array.prototype.map.call(false, function(v, i, o){ return o instanceof Boolean })
// 应为 true（接收者被装箱成 Boolean 对象），实为 false
Object.assign(1, {a: 1})   // TypeError: Object.assign target is not an object，应成功
```

`Array.prototype.map`／`Object.assign` 等泛型方法必须先 `ToObject(this)`，不能把原始值直接当对象或直接拒绝。

修的过程中查出同一个病根下的三件更大的事：

1. **`ToObject` 有两份实现。** `interp::object_from` 是对的，`builtins::this_object`
   是个只写 `_value` 的残缺副本 —— 装箱后的字符串因此没有 `length` 也没有索引属性，
   `map.call("ab", f)` 读不到任何元素。现在只有一份。
2. **数组方法把接收者复制成快照。** 回调的第三个参数拿到的是副本（`o === 原对象` 为
   false），而且回调里删掉的元素照样被访问 —— 规范要求每次读 `Get(O, k)`。对真数组
   也一样错，6 条探针里 5 条答错。
3. **`map` 丢掉空洞。** `[1,,3].map(f)` 返回 2 个元素，应为 `[f(1), <hole>, f(3)]`；
   连带 `includes` 漏掉空洞（应以 `undefined` 命中）、`find`/`findIndex` 不访问空洞。

修法：`receiver` 不再复制；新增 `receiver_element`（逐次 `[[Get]]`，`None` 与
`Some(undefined)` 区分空洞与真值）；8 个改写方法保留旧的复制路径并**明确记为已知缺口**
（见 4.9），因为它们有第二个更大的问题。

`a.length` 上限（4.4）随之修好：`ArrayCreate` 的 `2^32-1` 校验补上，44 条挂起消失。

### 4.3 TypedArray 只是骨架（1365/1453 条）— ✅ 已修（仍失败 643）

```js
var t = new Uint8Array([1,2,3]);
[...t]                  // TypeError: [object Object] is not iterable —— 没有迭代器
t.at                    // undefined
t.map, t.filter         // undefined
typeof BigInt64Array    // undefined
typeof DataView         // undefined
```

**实际缺的比"骨架"更多**，按修的顺序：

1. `BigInt64Array`／`BigUint64Array` 整个不存在（490 条只是 `ReferenceError`）。
   元素读写要按 BigInt 语义：读回 `0n` 且 `typeof` 是 `"bigint"`，写 Number 是
   `TypeError`，写入值按 `2^64` 取模环绕（`BigUint64Array(1)[0] = -1n` 得 `2^64-1n`）。
   这逼出两处架构变动：`ElementType::write` 变成可失败，`read` 需要堆来分配 BigInt
   （从缓冲区自己的 `Gc` 取 `heap()`，不必给每个调用者加参数）。
2. 迭代族（`map`/`filter`/`forEach`/`some`/`every`/`reduce`/`find*`/`indexOf`/
   `lastIndexOf`/`includes`/`at`/`reverse`/`sort`/`copyWithin`/`with`/`toReversed`/
   `toSorted`/`values`/`keys`/`entries`）一个都没有。注意 `map`/`filter`/`slice` 要返回
   **同类型视图**而不是数组。
3. `%TypedArray%` 这个内建本身不存在——`Object.getPrototypeOf(Int8Array)` 是
   `Function.prototype`，所以 `from`/`of`/`Symbol.species` 无处安放。
4. 构造函数只走 array-like 路径，不消费 `Symbol.iterator`；而原始值应该走 `ToIndex`
   而不是迭代（`new Int32Array("3")` 是三个 0，不是三个字符）。
5. `TypedArraySpeciesCreate` 缺失：`map`/`filter`/`slice`/`with`/`toReversed` 必须读
   `constructor[Symbol.species]`，否则子类重定向和抛错都无法观察。
6. 分离缓冲区（detached buffer）的视图没在方法入口 `ValidateTypedArray`，于是静默
   当成空视图而不是抛 `TypeError`。

`length`/`byteLength`/`byteOffset`/`set`/`subarray`/`slice`/`join` 有，其余大面积缺失。这直接推翻了"FR-3 的 TypedArray 部分已完成"的说法。

### 4.4 无长度上限校验导致挂起（44 条）— ✅ 已修

```js
Array.prototype.map.call(new Proxy([], {get: (_, k) => k === 'length' ? 2**32 : undefined}), f)
// 应抛 RangeError（ArrayCreate 的 2^32-1 上限），实则循环 2^32 次
```

这也是 runner 必须每用例一个进程的原因：进程内跑，第一个这类用例就吞掉整轮测量。

### 4.5 正则文法不完整（约 130 条）— ✅ 已修

> **2026-12-03 补记**：本节此前没有 ✅ 标记，正文四条全部已实现并实测通过：
> `RegExp.escape` 是 `function`，`/(?<=a)b/.test("ab")` 为 `true`，
> `/(?<y>\d{4})/.exec("2026").groups.y` 为 `"2026"`，`/(?i:abc)/.test("ABC")` 为 `true`。
> 原文四句留作历史。

（原文）`RegExp.escape` 不存在；lookbehind、命名捕获组、`(?i:...)` modifiers 报 `invalid group`。

### 4.8 `Object.defineProperties` 根本不存在 — ✅ 已修（连带修出 5 组规范规则）

它没有被安装，所以一切"预期抛 TypeError"的用例都**因为报错而通过** ——
"undefined is not a function" 恰好也是 TypeError。把方法补上之后，126 条用例从
假通过变成真失败，其中 121 条暴露的是真正的语义缺失：

- 描述符省略的属性应**继承**而非默认 `false`（`{value: 5}` 不该把属性锁死）；
- 非可配置属性不可重定义，但**同值重定义不算变更**（`SameValue`，所以 `NaN` 可以）；
- 数据属性描述符不可同时带 `get`/`set`；
- 不可扩展对象不可新增属性；
- 数组 `length` 是异类全局属性：不可配置、不可枚举、不可变访问器、可单独关闭可写性，
  关闭后不可再打开、不可新增索引，截断时遇到不可删除的元素要失败。

### 4.9 数组下标有两个真相源（**部分已修**，仍有真缺口）

> **2026-12-03 核实**：本节举的两个例子里，**第一个已经修好**
> （`Array.prototype.push.call(1, 2)` 现在返回 `1`，不再抛 `TypeError`）；
> **第二个仍然是错的**：`Array.prototype.splice.call({length:2,0:"a",1:"b"}, 0, 1)`
> 得到 `{"0":"b","1":"b","length":2}`，参考是 `{"0":"b","length":1}`——长度没截断，
> 残留的槽没删。所以本节不能整节标 ✅，缺口本身仍然成立。

`Object.defineProperty(a, "0", {get})` 现在能生效了（访问器进属性表、元素槽置空洞），
但架构上是"元素向量 + 属性表"两套存储，凡是要修改**接收者本身**的数组方法
（`push`/`pop`/`shift`/`unshift`/`fill`/`splice`/`reverse`/`sort`）仍在写那份快照副本：

```js
Array.prototype.push.call(1, 2)                          // 应返回 1 —— ✅ 已修，现在就是 1
var o = {length: 2, 0: "a", 1: "b"}; splice.call(o,0,1)  // o 应变成 {0:"b",length:1} —— ❌ 仍是 {0:"b",1:"b",length:2}
```

读路径（`map`/`filter`/`forEach`/`some`/`every`/`reduce`/`find`/`indexOf`/`includes`/
`join`/`slice`/`concat`/`flat`/`flatMap`/`at`）已按规范逐次 `[[Get]]`，不受影响。

真正的修法是让 `[[Get]]`/`[[Set]]` 都只认属性表、元素向量退化为缓存，或让 8 个改写
方法走 `set_property` 而不是 `array_set`。两种都是跨模块改动，单独排期。

### 4.10 `DataView` 完全不存在（0/520）— ✅ 已修（423/520）

`typeof DataView === "undefined"`，520 条全部以 `ReferenceError` 失败。它与 TypedArray
共享 `ArrayBuffer`，但方法集独立：宽度与字节偏移**每次访问时才指定**，所以对齐无关，
端序也是逐次决定。

复用了 `ElementType::read`/`write`（它们本来就按字节偏移工作），22 个访问器用宏生成——
`NativeFn` 是裸函数指针，宽度只能烘进函数里而不能捕获。

修的顺序里有三件事超出"补一个类"：

1. **`Reflect.construct` 把第三个参数丢了。** `new.target` 从不生效，
   `Object.getPrototypeOf(Reflect.construct(C, [], D))` 返回 `C.prototype`。这是预存在
   的引擎 bug，被 DataView 的 `custom-proto-*` 用例逮到。
2. **修好它之后又暴露一层：原生构造器先建实例、后校验参数。** 规范要求先校验
   （`new Promise(非法executor)` 要在读 `new.target.prototype` 之前抛 TypeError）。
   让所有原生构造器自建实例代价太大（date/number/string 都用"`this` 是对象"判断 `new`），
   所以只在真正有校验的三个上加 `Callable::Native { own_instance }` 标志：
   `Promise`、typed array 各构造器、`DataView`。**这一步第一次尝试是全改，数字掉到 50.4%**，
   靠全量对比才发现代价，改成按需。
3. **`install_tag` 忽略了自己的 `tag` 参数**，永远返回 `"ArrayBuffer"`，
   于是 `Object.prototype.toString.call(dataView)` 报错类型。顺带修掉。
   同时发现 `Symbol.toStringTag` 被装成了访问器，规范是数据属性。

### 4.12 可构造性被写成了可调用（✅ 已修，+332 例）

解锁 `$DONE` 之后浮出来的，影响面比 ERM 本身大得多：

```js
function isCtor(f) { try { Reflect.construct(function(){}, [], f); return true }
                     catch (e) { return false } }
isCtor(Array.prototype.map)        // 应为 false，实为 true
isCtor(Object.keys)                // 应为 false，实为 true
isCtor(JSON.stringify)             // 应为 false，实为 true
isCtor(Math.max)                   // 应为 false，实为 true
```

参考实现全部返回 `false`。根因是**可构造性被写成了"可调用"**：
`Reflect.construct` 读 `is_callable()`，而 `JsObject::is_constructor()` 虽然存在，
却**没有任何调用点**，并且它自己的判据（`ObjectKind::Function(_) => true`）
与 `is_callable` 一样宽松。

修法是给对象加一个真正的 `[[Construct]]` 标志（`ObjectData::constructible`），
在三个地方落位：

| 什么 | 何时定 | 依据 |
|---|---|---|
| 字节码函数 | 建闭包时 | §10.2.1：普通函数有，生成器/async/箭头函数没有 |
| 方法 | 挂 `[[HomeObject]]` 时 | 成为方法的那一刻就失去 `[[Construct]]`，所以清标志放在 `set_home_object` 里，而不是让每个 `define_method` 调用点自己记得 |
| 内建 | 安装时 | `new_native` 造方法（不可构造），新增的 `new_native_constructor` 造构造器；`new_native_ctor` 三个"自建实例"的照旧 |

过程里三次自我纠正，都是全量对比报出来的：

1. **第一次 +332 / −23。** 23 条回归全是 `prototype-from-newtarget` 一族。原因是
   绑定函数（`function(){}.bind(null)`）从未被标成可构造，而它作为 `newTarget` 必须
   是。按 §10.4.1.3，绑定函数的 `[[Construct]]` 跟随其目标：`new (f.bind())()` 可以，
   `new (()=>{}.bind())()` 不行。修好后 −23 → −2。
2. **剩下 2 条是 `Symbol/is-constructor` 与 `BigInt/is-constructor`。** 它们断言
   `isConstructor(Symbol) === true` —— 规范里 Symbol 与 BigInt **有** `[[Construct]]`，
   只是真的去构造时抛 `TypeError`。引擎把"有 [[Construct]]"与"构造会抛错"混成了一件
   事（`_not_a_constructor` 属性）。现在两者都标成可构造，`_not_a_constructor` 继续
   负责在那之后抛错，报错文本与参考逐字节一致。
3. 最终 **+332 / −0**，通过率 60.7% → 62.5%。

`not-a-constructor.js` 在 test262 里是 515 个文件，每个内建都有，所以这一条比 ERM
本身值钱。两个新回归测试（`only_constructors_have_a_construct_method`、
`new_on_a_non_constructor_names_it`）已验证在旧判据下失败。

顺带记两处**与本条无关的既有缺陷**（查证过改动前后都错，故不在本轮处理）：

- `var a = () => 1; a.name` 应为 `"a"`（NamedEvaluation），实为 `""`。匿名箭头函数的
  `name` 属性本身存在且为 `""`，缺的是赋值时的名字推导。
- `new String("ab").length` 应为 `2`，实为 `undefined`（包装器对象没有 `length`
  与索引属性）。

### 4.13 `Math` 与 `Number` 绕过了 `ToNumber`（✅ 已修，+7 例）

`Math.max(1n)` 答 `NaN`，应为 `TypeError`。同一根因下还有两处：

```js
Number(Symbol())          // 应为 TypeError，实为 NaN（静默）
Number(Object(Symbol()))  // 同上
Math.imul(1n, 2)          // 应为 TypeError，实为 0
```

`Interp::to_js_number` 早就拒绝 BigInt 与 Symbol —— 之前修 `new Int32Array(1n)` 时
改的 12 处调用点都走它。`Math` 漏掉是因为它有自己的一套 coercion（直接
`Value::to_number()`，而后者为了"总是有答案"对 BigInt 返回 `NaN`）；
`Number` 漏掉是因为它的构造器显式特判了 BigInt（这是对的，§21.1.1.1 要求
`Number(1n) === 1`），于是顺手把 Symbol 也放过去了。

修法是 `Math` 里加一个 `to_number` 包装转调 `to_js_number`，13 处 coercion 全部改走它；
`Number` 的构造器只保留 BigInt 特判，其余交给 `to_js_number`。

顺带把两条错误消息的文本对齐参考实现（`cannot convert bigint to number`、
`cannot convert symbol to number`，此前是 `cannot convert a BigInt to a number`）。
文本差异本身不影响判定，但这是本项目"以 C 版实测输出为准"的一部分。

### 4.14 三个"接受即忽略"的命令行选项（✅ 已改成响亮失败）

`--std`、`--memory-limit`、`--stack-size` 三个选项此前**解析、写进 `--help`、存进
`Runtime` 字段，然后什么都不做**：

```sh
qjs --std -e 'typeof std'              # undefined，应为 object
qjs --memory-limit 64M -e '...'        # 限额完全不生效
```

`--memory-limit` 是最危险的一个：用户以为脚本会被拦住，实际一路吃到内核 OOM
（第 8 节那次把会话跑掉，直接原因就是它）。按本项目"响亮失败、不给错答案"的尺子，
这三个都应该报错而不是假装。

现在三个都以退出码 2 + `qjs: not implemented yet: … (milestone M9)` 结束，
与 `interactive REPL` 的处理一致。`qjs --help` 的文本不变，仍与参考逐字节一致。

### 4.15 私有类字段 `#x`：✅ 已修（本节保留的是当时的勘明与理由）

> **2026-12-03 补记**：这一节此前**整节没有 ✅ 标记**，正文还写着"未实施"、"至今报
> `private class fields are not supported`"，而私有字段在 v0.10 前后就已完成——同一份仓库
> 里 `requirements.md` 的两处（能做）与这一节（不能做）互相矛盾。实测确认整套都已可用：
> 实例字段、私有方法、静态字段、`#x in o` 品牌检查、缺品牌时抛 `TypeError`。
> 下表与理由留作历史，不再是待办。

这是本项目唯一一处"编译器明确报错"的语言特性，也是真实代码的硬阻断
（**当时**；`class A { #x = 1 }` 现在正常工作）。

**为什么当时没做。** 它的实测收益极小：`test/built-ins` 里只有 **7 个**用例使用私有名
（私有字段的用例主要在 `test/language/class/`，而当前基线只跑 `test/built-ins`）。
真正的价值在真实代码，不在这个数字上。而它的成本是跨编译器与 VM 的一整套改动，
半途而废会产出"能编译但语义不对"的结果——正是本项目最不该有的东西。

**已勘明的部分**（用 `qjsc-dump` 反汇编参考实现得到，可直接照做）：

解析器与 AST 侧**已经齐备**：`PropName::Private`、`MemberProp::Private`、
`Expr::PrivateIn` 都在，私有名重复声明的 early error 也已实现。
缺的是编译器与 VM。

参考实现的栈纪律与 opcode 序列：

| opcode | 栈 | 用途 |
|---|---|---|
| `private_symbol "#x"` | `-> sym` | 每次类求值产生**全新** symbol，存入类作用域的局部变量 `#x` |
| `define_private_field` | `obj sym value -> obj` | 实例字段初始化 |
| `get_private_field` | `obj sym -> value` | 读，缺品牌时 `TypeError` |
| `put_private_field` | `obj value sym ->` | 写（编译器用 `insert2` 重排到 `[obj value sym]`） |
| `private_in` | `obj sym -> bool` | `#x in o` |
| `add_brand` | `obj brand ->` | 类求值时给原型加方法品牌；静态侧是 `dup; null; swap; add_brand` |
| `check_brand` | `obj sym -> obj sym` | 私有**方法**调用前校验品牌 |

类定义的完整序列（`class A { #x; #m(){} }`）：

```
define_class A,0
private_symbol "#x"      ; put_loc2            — 私有字段名
fclosure8 0 ; set_home_object ; set_name "#m" ; put_loc3   — 私有方法
… define_method 各公开成员 …
dup ; null ; swap ; add_brand                              — 静态品牌
fclosure8 <class_fields_init> ; set_home_object ; put_loc4
```

构造函数里是 `get_loc0 this ; get_loc1 <home_object> ; add_brand`，
即把**方法品牌**加到原型上；字段初始化走 `define_private_field`。
构造函数的 `check_ctor` 之后调 `<class_fields_init>`。

实现要点：`private_symbol` 可以复用已有的 `Value::Symbol`（符号已是真正的属性键），
但要保证**每次类求值一个新 symbol**，否则两个类各自的 `#x` 会撞成同一个键 ——
这正是"看起来对、结果是错答案"的那类陷阱。

同一批里另一个未做的：`static { }` 静态块，编译器同样明确报错。

### 4.16 Iterator helpers（✅ 新增，+523 例）

`Iterator` 全局对象此前完全不存在：`typeof Iterator === "undefined"`，683 条
`test/built-ins/Iterator` 用例全灭。现在：

| 部分 | 内容 |
|---|---|
| `Iterator` 本体 | 抽象类：`new Iterator()` 抛 `abstract class not constructable`，无 `new` 抛 `constructor requires 'new'`，但**可被继承**（`class Sub extends Iterator {}` 后 `new Sub()` 成立） |
| 原型方法 | `map` `filter` `take` `drop` `flatMap` `reduce` `toArray` `forEach` `some` `every` `find` `join` `includes` `chunks` `windows` |
| 协议 | `Iterator.prototype[Symbol.iterator]` 返回 `this`，`[Symbol.dispose]` 关闭，`@@toStringTag` = `Iterator` |
| 静态 | `Iterator.from` `Iterator.concat` `Iterator.zip` `Iterator.zipKeyed` |

实测 `test/built-ins/Iterator`：**0 → 517/683（75.7%）**，全量 **+523 / −0**。
`Iterator` 相关目录之外也修好了 `ArrayIteratorPrototype` 一族（此前数组迭代器的原型
直接挂在 `Object.prototype` 上，`[object Object]`、没有 `Symbol.iterator` 继承、
`.map` 为 `undefined`）。

实现要点，两处都是"看起来对、结果错"的陷阱：

1. **helper 必须按需执行。** 状态放在返回对象的隐藏属性里，一个共享的 `next` 按
   `kind` 分派 —— 因为 `NativeFn` 是裸函数指针，捕获不了任何东西。这让
   `(function*(){ while(true) yield i++ })().take(3)` 能终止。
2. **`GetIteratorFlattenable` 的第 3 步。** 对象**没有** `@@iterator` 时，对象自己就是
   迭代器记录。`Iterator.from({next(){...}})` 靠的是这一条；漏掉它就会去读
   `Symbol.iterator` 然后报 `not iterable`。字符串是唯一被特批的非对象
   （`iterate-strings` 模式），所以 `Iterator.from("ab")` 迭代字符而
   `Iterator.from(1)` 抛 `not an object`。

顺带修的三个真缺陷：

- **`parse_switch` 从不 `pop_scope`。** 每遇到一个 `switch` 就往作用域栈上漏一层，
  之后所有声明都落在过期的作用域里：`function f(value){ switch(value){} } let value=9`
  被判 `identifier 'value' has already been declared`，冲突对象是函数自己的形参。
  这是**拒绝合法程序**，而且只在顶层 `let` 恰好重用了前面某个 `switch` 里出现过的
  名字时才现形。真正的冲突仍全部拦下，与参考逐条一致。
- **数组迭代器没有 `%ArrayIteratorPrototype%`。** 见上。
- **`chunks`/`windows` 不做 `ToNumber`。** `chunks("2")` 是 `TypeError` 而不是
  `chunks(2)`——一个"看起来像数字"的字符串是错误而不是待猜的意图。

**仍然是缺口的**（166 条 Iterator 用例失败，均为细粒度顺序语义）：
迭代器关闭的**逆序**（`close third, close second, close first`）、
`zipKeyed` 只用**可枚举**自有键、以及若干 `Reflect.ownKeys` 级别的结果对象形状差异。

### 4.17 helper 的关闭语义，与 `zip`/`zipKeyed` 的顺序细节（✅ 已修，+405 例）

4.16 把 helper 建起来时，"什么时候关闭下层迭代器"是猜的。全量对比一次报出 26 条回归，
方向还相反，逼出了规范里真正分开的三种情况：

| 情形 | 规范 | 我一开始做的 |
|---|---|---|
| 回调抛错 | 关闭（`IfAbruptCloseIterator`） | 关闭 ✓ |
| **迭代器自己的 `next`/`done`/`value` 抛错** | **不关闭**，原样上抛 | 关闭 ✗（26 条回归） |
| 提前结束（`some`/`find` 命中） | 关闭 | 关闭 ✓ |

`underlying-iterator-not-closed-when-step-throws` 这一族用例名就是在说这件事。
修法是把"关闭"收进**回调调用**那一层，`step()` 的错误走 `?` 直接上抛。

顺带纠正两处我之前写错的协议细节：

- **`GetIteratorDirect` 不校验 `next` 是否可调用。** 我加了校验，"修好"了
  `this-non-callable-next`，代价是把 `Iterator.from({return(){}})`（没有 `next` 的对象）
  判成非法。规范把校验放在**调用**时，所以 `next` 缺失/不可调用要到第一次 `next` 才抛。
- **`Iterator.zipKeyed` 的结果对象原型是 `null`。** 继承 `Object.prototype` 会让一个
  来自数据的键（比如 `toString`）与继承来的方法相撞。

`zipKeyed` 的键枚举还有三条一起修的语义：

1. **只取可枚举自有键，且逐键重查。** 键列表快照一次，但每个键的可枚举性在**轮到时**
   重读 —— 测试就在 `b` 的 getter 里把 `c` 改成不可枚举，并期望 `c` 被跳过。
2. **值为 `undefined` 的属性跳过**（不是报错），`null` 才是 `TypeError`。
3. **symbol 键保留为 symbol。** 我先把键转成字符串，结果 `zipKeyed({[sym]: xs})`
   把属性整个丢了。

关闭顺序也是逆序的，而且三种模式不一样：`shortest` 关闭**除报告 done 之外的全部**，
`strict` 只关闭**它之后**的，`longest` 全做完时**什么都不关**。

### 4.18 顺带挖出来的四个通用缺陷（✅ 已修）

修 Iterator 时撞到的，都不在 Iterator 里，影响面反而更大：

| 缺陷 | 症状 | 影响 |
|---|---|---|
| `Object.create` 丢掉第二个参数 | `Object.create(null, {a:{value:1}})` 出来是空对象 | 5 条以上用例，全部因属性表为空而失败 |
| `defineProperty` 把访问器降级成数据属性 | 只改 `enumerable` 就丢了 getter，值变 `undefined` | `Object` 目录 +33 例 |
| `NamedEvaluation` 应用到任意对象 | `({value: someObject})` 把 `someObject.name` 改成 `"value"` | **篡改无关对象**；`zipKeyed` 结果多出的 `name` 就是这个 |
| `Reflect.get/set/has` 把键 `ToString` | `Reflect.get(o, sym)` 读的是 `""`；`has` 不看原型链 | Proxy 的 `get` trap 对 symbol 看起来返回 `undefined`，因为 `proxy_get` 正是转发到 `Reflect.get` |

第三条值得单独说：它不是"少了个功能"，而是**改了别人的数据**。`zipKeyed` 的结果对象
多出一个 `name: "value"`，我先后怀疑过结果对象的构造、`Reflect.ownKeys`、
`zipKeyed` 自己的属性写入，最后靠一行 Rust 调试打印确认我们创建的对象是干净的 ——
`name` 是在那之后被 `SetFunctionName` 加上去的，而触发它的是
`Object.defineProperty(result, "value", {value: entry})`。

第四条解释了为什么 Proxy 的 trap 明明跑了却没生效：trap 里写的是
`Reflect.get(target, key, receiver)`，而 `Reflect.get` 把 symbol 键转成了 `""`。

### 4.19 `Object` 的缺件与 `length` 的 `ToUint32`（✅ 已修，+195 例）

`Object` 目录从 89.9% 到 **94.3%**。最大一簇是 94 条 `undefined is not a function` ——
五个 API 根本不存在，而参考实现都有：

| 缺失 | 说明 |
|---|---|
| `Object.hasOwn` | `[[GetOwnProperty]]` on `ToObject(target)`，不是 `o.hasOwnProperty(k)`：它对原语、对被遮蔽的 `hasOwnProperty` 都成立 |
| `Object.getOwnPropertyDescriptors` | 全部自有描述符，键按 `[[OwnPropertyKeys]]` 的顺序 |
| `Object.groupBy` | 分桶，结果对象原型为 `null` |
| `Object.prototype.__lookupGetter__` / `__lookupSetter__` / `__defineGetter__` / `__defineSetter__` | Annex B，被弃用但仍在参考里 |

另外三处不是缺件而是**做错**：

- **`Object.fromEntries` 只是按索引遍历数组。** 非可迭代参数答 `{}`（应 `TypeError`）、
  非对象条目被跳过（应拒绝）、条目键值抛错时迭代器从不关闭。现在走
  `IteratorStep` + `IfAbruptCloseIterator`，和 4.17 建立的那套一致。
- **`Object.prototype.toString` 的 tag 不完整。** 函数只报 `Function`，不看种类；
  BigInt 报 `Object`；arguments 报 `Object`；Proxy 一律 `Function`。
- **数组 `length` 的赋值走 `ToNumber` 而非 `ToUint32`。** 差别是可观察的：
  `{toString: () => "0x00B"}` 是合法的 11，`{valueOf: () => 2.5}` 是 `RangeError`，
  `null` 是 0。

`length` 那条还有一半：缩短到某个索引时若该索引不可删除，`[[Length]]` 要停在**被阻止的
索引 + 1**，而不是原值或目标值。`[0,1,2]` 固定索引 1 后把 `length` 改成 0，结果是 2。

### 4.20 `%GeneratorFunction%` 这一层原型（✅ 已补）

`Object.prototype.toString.call(function*(){})` 报 `[object Function]` 的根因不是分类写错，
而是**缺了一层对象**：`%GeneratorFunction.prototype%` 不存在，于是生成器函数直接继承
`Function.prototype`，`g.constructor` 也就是 `Function`。

补上之后有三处连带收益：`g.constructor` 是真正的 `%GeneratorFunction%`；
`function*(){} instanceof GeneratorFunction` 成立；`new %GeneratorFunction%("a","yield a")`
真的编译出生成器函数（`%AsyncFunction%`／`%AsyncGeneratorFunction%` 同理）。

`Symbol.toStringTag` 是这三层原型上唯一的可观察属性，而且必须 `configurable: true` ——
`symbol-tag-non-str-proxy-function` 靠 `delete g.constructor.prototype[Symbol.toStringTag]`
把它去掉再断言 tag 变回 `Function`。我一开始写成不可配置，`delete` 静默返回 `false`，
测试才暴露出来。

### 4.21 `Array` 的两个根因与七个缺件（✅ 已修，+475 例）

`test/built-ins/Array` 从 2155/3067（70.3%）到 **2602/3067（84.8%）**，全量从 68.6% 到
**71.1%**（13152/18487；逐用例差分全局 +475 / -1，其中 `Array` 目录内 +448 / -1，
余下的在 `String`/`Object`/`Number` 等——两个根因各自都散在 `Array` 之外）。
失败按形态聚成六类，前两类是**一个缺陷各自散在十几个方法里**：

| 数量 | 形态 | 根因 |
|---|---|---|
| 159 | 回调里 `this !== thisArg` | **所有**回调方法把 `undefined` 传给 `[[Call]]` |
| 157 | `undefined is not a function` | 七个方法整个不存在 |
| 95 | `Array.fromAsync is not a function` | 整块没做（4.23 已补，95/95） |
| 54 | `resizable ArrayBuffer` | 未实现（见下） |
| 16 | `memory allocation of … failed` | 数组上限校验只在部分路径上 |
| 其余 | 逐条语义 | — |

**第一个根因：`thisArg` 被静默丢弃。** `forEach`/`map`/`filter`/`some`/`every`/`find`/
`findIndex`/`flatMap` 都写死了 `interp.call_value(callback, Value::Undefined, …)`。
在 `arr.map(f)` 这个最常见形状里看不出差别，在 `arr.map(f, x)` 里就全错——而 test262 里
有 159 个文件除了 `assert(this === thisArg)` 什么都不做。修法是加一个 `callback_this(args)`
读**第二个**参数，八个方法统一走它。

`reduce`/`reduceRight` 是例外且必须保持例外：它们的第二个参数是**初始累加值**，规范里
没有 `thisArg`，所以回调的 `this` 就该是 `undefined`。这类"看起来同族、其实不是"的
地方是批量修改最容易批量改错的地方。

**第二个根因：`new String(x)` 只填了 `_value`。** 盒装字符串应当是 String exotic
object，`length` 与索引属性都在它自己身上（§10.4.3.4）。`ToObject` 对**原语**字符串
建得是对的，构造器却另有一套、只写 `_value`，于是 `new String("ab").length` 是
`undefined`、`[0]` 是 `undefined`，而一切 `Array.prototype` 方法对这个盒子看到的
array-like 长度是 0。两条路径合流成 `Interp::init_string_wrapper` 一处。

**七个缺件**：`copyWithin`、`toReversed`、`toSorted`、`toSpliced`、`with`、`findLast`、
`findLastIndex`，外加 `Array.prototype[@@unscopables]`（一个原型为 `null` 的对象，
每个条目三个属性全 `true`，`with` 故意**不在**列表里）。

`copyWithin` 与其余六个不同，它**写回接收者**，所以不能走 `receiver_copy`：
`Array.prototype.copyWithin.call(true)` 必须答那个盒装 Boolean，
`copyWithin.call({length: 4, …})` 必须真的改参数对象。写入走 `[[Set]]`，而被复制的
**空洞要变成删除**而不是 `undefined`——`[0,1,,,1].copyWithin(0,1,4)` 之后
`hasOwnProperty(1)` 是 `false`。反过来，"change array by copy" 家族**不保留空洞**
（§23.1.3.24 用的是 `CreateDataProperty`），所以它们各自把空洞填成 `undefined`。

`toSorted` 还有一个顺序细节：§23.1.3.29 第 1 步先校验 comparator 再读 `length`，
所以 comparator 不可调用时，`get length` 那个会抛的 getter **不得运行**。

**`lastIndexOf` 的 `fromIndex` 从来没被读过。** 它把起点写死成最后一个元素，于是
`[1,2,3].lastIndexOf(3, 1)` 答 `2`（应 `-1`）。同时 `indexOf`/`lastIndexOf` 走的是
`arg_int_or`，对对象参数直接 `NaN`，而规范要 `ToNumber`（经 `ToPrimitive`）——
`[0,1,1].lastIndexOf(1, "1")` 是 `1`，`"one"` 是 `-1`。另外显式传 `undefined` 与
**不传**是两件事：`ToIntegerOrInfinity(undefined)` 是 0，不是 `len-1`。
还有一处顺序：长度为 0 时 `indexOf` 要在**强制转换 `fromIndex` 之前**答 `-1`。

**为什么 `Math`/`JSON`/`Reflect` 的 `@@toStringTag` 算在这里。** 14 条
`map`/`filter`/`every`/`some`/`reduce`/`reduceRight` 失败，是回调里断言
`Object.prototype.toString.call(o) === "[object Math]"`——`Array` 一个 bug 都没有，
错的是那三个命名空间对象没有 tag。顺手把 `install_tag` 从 `typedarray.rs` 提到
`builtins/mod.rs`，四处共用，并记下它必须是**数据**属性（访问器没有 `writable`，
`verifyProperty` 会失败）。

**那 1 条"回归"是此前的假通过。**
`Array/prototype/indexOf/coerced-searchelement-fromindex-grow.js` 在基线里是 `PASS`，
现在 `FAIL`。查下去：它要 `resizable-arraybuffer` 的 `rab.resize()`，而我们的
`ArrayBuffer` 没有 `resize`，harness 里的 `evil.valueOf` 一调用就抛——**旧代码之所以
"通过"，是因为 `indexOf` 根本没把 `fromIndex` 交给 `ToNumber`**，那个会抛的
`valueOf` 因此从未运行。修正 `ToNumber` 之后它开始真的抛错，用例才终于诚实。
这正是"报错被当成通过"的同一类：`assert` 通过不是因为行为对，而是因为路上少走了一步。
残留的 202 条 `resizable-arraybuffer` 失败（TypedArray 85、Array 54、ArrayBuffer 28、
DataView 26 等）是**真缺口**，登记在 `docs/requirements.md` 的 FR-8 里，不列进跳过表——
跳过表只该装"没打算做"，不该装"做了但坏了"。

**`Array.fromAsync`（95 条）本轮没做。** 它不是"再补一个方法"：规范要求它在
同步迭代器上 `Await` 每个值，中途出错要 `AsyncIteratorClose`，还要支持
`@@asyncIterator`。用现有原语拼一个近似实现会在异步与错误路径上**静默错答案**，
而错答案比缺失更贵。按本项目的尺子，它现在响亮地报 `undefined is not a function`，
这是可接受的状态；下一轮单独排期。**→ 见 4.23，已修，95/95。**

回归保护：`crates/quickjs-pure/tests/builtins.rs` 的三条新测试
`array_callbacks_receive_their_this_arg_and_wrapped_strings_have_length`、
`array_search_and_change_by_copy_follow_their_index_rules`、
`namespaced_builtins_carry_their_tostring_tag`。已验证三条在修复前**全部失败**。

### 4.22 数组的 `length` 与存储解耦（✅ 已修，内存事故的根因）

追查 4.21 里那 16 条 `memory allocation of 68719476720 bytes failed` 时挖出来的：

**`a.length` 曾被截断成 `i32`。** `Value::Int` 只装得下 `i32`，而数组的 `length`
合法上限是 `2^32-1`，于是 `a[2**32-2] = 1; a.length` 答 `-1`。更糟的是**索引**也这么
截断：`Array.prototype.indexOf.call(arrayLike, x)` 在 `2^32-2` 处命中时答 `-2`。
三处独立的地方各写了一遍 `length as i32`（`ordinary_own_property`、
`own_property_including_array`、`GetLength` 指令），现在统一走
`object::length_value` / `object::index_value`。

**然后发现 `length` 本身是存储的派生量。** 修好截断之后
`a = []; a.length = 4294967295` 变成了真事——而元素是稠密 `Vec<Value>`，
`resize(4294967295)` 就是 **62 GB / 24 秒**；参考实现是 0.00 秒 / 3.6 MB。这是
panics-and-OOM 级的缺陷，不是覆盖率问题。

修法是把 `length` 从 `elements.len()` 里**拿出来**，成为 `ObjectKind::Array` 的独立字段：

- 不变式只剩 `elements.len() <= length`，差额是**尾部空洞**，不占存储；
- `array_set_length` 变大是 O(1)（原来会 `resize` 出一整片 `Hole`）；
- `array_set` 越过 `length` 时仍要真的填出中间的空洞（那是稠密存储的代价），所以
  加了 `ARRAY_ELEMENT_LIMIT`（`2^26`）兜底，拒绝而不是 abort 整个进程。

代价是**每个"用稠密向量当元素列表"的方法都得改成用逻辑长度**。这一批漏掉就会静默
丢数据，实测抓到的三个：

| 表达式 | 修前 | 修后 |
|---|---|---|
| `new Array(3).reverse()` | 长度 0 | 长度 3（三个空洞） |
| `new Array(3).splice(0,1)` | 长度 0/0 | 返回 1 个空洞、接收者剩 2 |
| `new Array(2).pop()` | `undefined`，长度仍是 2 | `undefined`，长度 1 |
| `new Array(3).fill(1)` | 一个元素都没写 | `[1,1,1]` |

`fill` 那条是 `scripts/lang-diff.py` 抓到的（`Math.sumPrecise(new Array(300).fill(…))`
答 `-0`）；`reverse`/`splice`/`pop`/`shift` 是照着同一模式手查出来的。这类"改了底层表示、
上层还有 N 处假设"的收尾，靠的就是差分套件——它当场从 80/85 掉到 79/85。

`reverse`/`sort`/`splice`/`shift`/`unshift` 用 `padded_elements`（逻辑长度补齐空洞），
因为它们本来就要写回、允许分配；`fill` 用 `receiver_length` 但要逐格 `[[Set]]`；
`pop`/`shift` 的返回值要把 `Hole` 折成 `undefined`。

### 4.23 `Array.fromAsync`，以及它顺带挖出的七个引擎 bug（✅ 已修，+219 例）

`Array.fromAsync` 的 95 条用例上一轮留成了单独的排期项，理由是"要在同步迭代器上
`Await` 每个值、出错要 `AsyncIteratorClose`、要支持 `@@asyncIterator`，用现有原语拼
近似实现会在异步与错误路径上静默错答案"。这个判断是对的：**拼 Rust 原生实现会错**。
但结论选错了——它不该是 `NativeFn`。

它是规范里的 async 函数，而引擎已经会把 async 函数体跑成协程。于是实现写成
`builtins/from_async.rs` 里的一段 JS，install 期编译成函数对象，`Await`、时序、
`async` 标志全部由引擎自己处理。Rust 侧只负责编译、检查产物、按属性装上去。

95 条用例从 0 到 95。而真正有价值的不是这 95 条，是它们逼出来的七个 bug——
每一个都影响 `fromAsync` 之外：

**1. `return g()` 让 generator 体继承调用者的帧**（`TailCall`）

`tail_call` 优化只判断了"是不是字节码函数"，漏了 generator/async 分支。而调用
generator 并不执行函数体，只创建对象，所以它不该复用当前帧：

| 表达式 | 修前 | 修后 |
|---|---|---|
| `function f(){ return g() }` 其中 `g` 是 generator | `InternalError: a generator body ran as an ordinary call` | 正常 |
| `async function f(){ return a() }` 其中 `a` 是 async | 同上 | 正常 |

**2. `generator.return()` 不跑 `finally`**

`it.return()` 从 `yield` 恢复后，编译器直接发 `return_async` 结束，没走
`return_stmt` 的清理链。于是 `try { yield 1 } finally { cleanup() }` 的 `finally`
在 `return()` 时被完全跳过——资源清理、`for…of` 的收尾都指望它。修法是把清理链抽成
`emit_unwind_for_return`，`return` 与 `yield` 的 `return(v)` 两处共用。

**3. test262 runner 的 strict 指令位置错了（不是引擎的 bug）**

`INTERPRETING.md` §Strict Mode 要求 `"use strict";` 是**文件的初始字符序列**，
"must precede any additional text modifications"。runner 把它放在 harness **之后**，
那段文字就成了普通表达式语句，指令序言从未生效——**所有 `onlyStrict` 用例此前都在
sloppy 模式下跑**。修好后 4 条用例从"通过"变"失败"，逐个查下来无一是引擎退化：

- 两条是 `for (x in obj)` 里的隐式全局，strict 下本就该 `ReferenceError`；
- 两条会去写 `Error` 实例的 `_class`（见第 4 条）。

所以这 4 条不是回归，是假通过的结束。

**4. 内部槽泄漏成可枚举的用户属性**

引擎把 `[[Value]]`、`[[Class]]`、`[[DateValue]]` 存成 `"_value"`/`"_class"`/
`"_date_value"` 字符串属性，于是：

```
Object.getOwnPropertyNames(new Number(1))   // 修前 ["_value"]，修后 []
Object.getOwnPropertyNames(new Error("t"))  // 修前 ["message","_class","stack"]
```

`Object.create(null, props)` 那条用例正是遍历 `getOwnPropertyNames(new Error())`
再逐个赋值，撞上不可写的 `_class` 就抛。改成**符号键**：对
`getOwnPropertyNames`/`Object.keys`/`for…in`/`JSON.stringify` 都不可见，
但仍是收集器追踪的普通属性。

**5. 三个原型对象不是各自的包装器**

`Boolean.prototype.valueOf()` 应为 `false`、`Number.prototype` 为 `0`、
`String.prototype` 为 `""`——规范让这三个原型**本身**是空盒子。此前它们是普通对象，
于是调用自己原型上的方法就抛 `not a boolean`。

顺带修掉两处把 brand check 写成强制转换的地方：`Boolean.prototype.valueOf` 接受任何
带 `_value` 的对象（`new String()` 也能过），`Number.prototype.valueOf` 同理。这也是
内部槽从字符串改成符号之后才暴露出来的——修第 4 条时不得不逐个看清每个读取点。

**6. `Function.prototype` 缺 `length`/`name`，`toPrecision` 等静默接受 Symbol**

`delete f.length` 之后读 `f.length` 要回落到 `Function.prototype.length`（`0`），
但那个属性根本不存在，于是 `eval.length` 删完变 `undefined` 而不是 `0`。

`Number.prototype.toString/toFixed/toExponential/toPrecision` 用无错的 `to_number()`
读参数，Symbol/BigInt 被换成 `NaN`，于是 `(1.5).toPrecision(Symbol())` 报的是
`RangeError`（精度越界）而不是 `TypeError`（转换失败）。

**7. `Function.prototype` 上的 `fileName`/`lineNumber`/`columnNumber` 可枚举**

它们是参考实现的自有扩展，而 `Property::accessor` 的默认 `enumerable` 是 `true`。
每个函数都继承它们，于是 `for (k in Boolean)` 列出三个本不该出现的键——
`for…in` 一个函数的行为就这样被带偏了。

### 关于"用 JS 写内建"这个决定

值得写下来，因为它是本项目第一次这么做，也可能是最后一次：只有当**规范本身要求一个
语言层语义**（这里是"是 async 函数"）而 Rust 侧实现那层语义要重造协程时，才划算。
`fromAsync` 的 95 条用例里有 12 条直接测 `Await` 的时钟行为（`…-awaits-once.js`
数 `then` 被调用几次），手写状态机等于把这些时序一条条对出来。反过来，任何没有这个
性质的都该继续用 `NativeFn`：`fromAsync` 的源码是**字符串**，编译器不检查它，
只有 install 期的一次成功编译在兜底。

### 4.24 `ToBigInt` 被写成了 `BigInt(value)`（✅ 已修，+219 例）

三个缺陷，第一个会让进程 abort：

**1. `BigInt(Symbol())` 无限递归。** `constructor` 的兜底分支对任何非原始值调
`to_primitive`，而 `to_primitive` 对 Symbol 原样返回，于是同一个值再次进入兜底分支，
直到栈溢出。不是抛 `TypeError`，是 `fatal runtime error: stack overflow`。

**2. `ToBigInt` 与 `BigInt()` 在 Number 上不同。** §7.1.14 的 `ToBigInt` 接受
BigInt／String／Boolean／对象，**拒绝 Number**；`BigInt(1)` 之所以是 `1n`，是因为它是
显式转换。把两者接成一条路径，于是 `BigInt.asIntN(8, 1)` 返回 `1n` 而参考抛错——
同一个替换也让 `new BigInt64Array([1])` 看起来"该能用"。

**3. 元素写入把原始 `Value` 直接存进缓冲区。** 于是
`new Uint8Array([{valueOf(){return 5}}])` 得到 `0` 而不是 `5`：`ToNumber` 从未运行。
`ToNumber`/`ToBigInt` 都是可观察脚本（`valueOf`），必须在借用 `RefCell` **之前**跑，
否则就是借着重入。抽出 `Interp::element_value`，构造函数初始化表、`fill`/`set`/`sort`
写回、`DataView` 的 setter、以及 `a[i] = v` 四条路径共用。

顺带把 `StringToBigInt` 的文法收严：`StrNonDecimalIntegerLiteral` 没有符号，所以
`"-0x10"` 和 `" +0x10 "` 是 `SyntaxError` 而不是 `-16`/`16`。

### 4.25 `String.prototype` 把 `ToString` 写成了 brand check（✅ 已修，+358 例）

§22.1 的每个方法都是 `RequireObjectCoercible` + `ToString`：

```js
String.prototype.trim.call(123)                          // "123"
String.prototype.trim.call({toString(){return " a "}})   // "a"
```

只有 `toString`/`valueOf` 走 `thisStringValue`——它们拒绝任何非字符串接收者。此前所有
方法共用同一个判据，116 条 test262 直接命中 `String method on a non-string` 这条签名。

`toString`/`valueOf` 保持 brand check 不只是为了符合规范，还有一个机械原因：它们是
boxed String 上 `ToPrimitive` 的落点。若它们自己也走 `ToString`，就等于在
`ToPrimitive` 内部再要一次 `ToPrimitive`——**无界递归**，第一次跑就 abort 了。

顺带发现 `split` 对非字符串分隔符直接返回整串，从不做 `ToString(separator)`。修好接收者
转换之后，`transferred-to-number-separator-override-tostring-returns-regexp` 从"通过"
变成失败：它此前是靠**接收者先被拒绝**蒙对的，而用例真正断言的是分隔符的 `toString`
返回对象时由 `ToPrimitive` 抛 `TypeError`。

### 4.26 `Set` 的七个集合方法、四个 URI 全局、`AggregateError`（✅ 已补，+567 例）

**`Set.prototype.{union,intersection,difference,symmetricDifference,isSubsetOf,
isSupersetOf,isDisjointFrom}`。** 它们的参数是 `SetRecord`——任何带数字 `size`、
可调用 `has`、可调用 `keys` 的对象——不是"另一个 Set"。所以不能按
`Set.prototype.has` 层叠实现。三个易错点：

| 点 | 后果 |
|---|---|
| `GetSetRecord` 一次读全 `size`/`has`/`keys` 并校验 | `difference` 不用 `keys`，但 `keys: undefined` 仍须 `TypeError` |
| `keys()` 的 `this` 是**参数对象** | 传 `undefined` 让 `Set.prototype.keys` 报 "method called on a non-collection" |
| 读取顺序 `size` → `keys` | 顺序可观察，测试会记录每次访问 |

**`encodeURI`/`decodeURI`/`escape`/`unescape`。** 前两个与 `…Component` 只差一个保留字符
集合：`encodeURI` 保留 `;/?:@&=+$,#`，`decodeURI` 把已解码的保留字符**重新编码**回去
（`decodeURI("%2F")` 是 `"%2F"`）。后两个是 Annex B，且 `escape` 按**码元**工作——`"ÿ"`
是单字节 `%FF`，不是 UTF-8 对；`unescape` 遇到无效转义时保留 `%` 原样而不是抛错。

**`AggregateError`。** 它有独立构造器，因为参数是 `(errors, message, options)`：先
`IteratorToList(errors)`、再 `ToString(message)`、最后 `InstallErrorCause`，顺序可观察。
`errors` 是实例自身的不可枚举数据属性；`cause` 的存在性用 `in` 判断，所以
`{cause: undefined}` 会装上该属性。

### 4.27 弱引用一族：`WeakMap`/`WeakSet`/`WeakRef`/`FinalizationRegistry`（✅ 已补，+324 例）

四个目录从「全局不存在」到 298/298 可运行用例里 **297 条通过**（唯一未过的一条是需要真实
GC 时序的 skip）。

**为什么在这里便宜。** 引擎按引用计数释放，最后一个强句柄消失的瞬间就回收，所以
`WeakGc`（本来就有，为这一刻准备的）已经具备这两件事：不持有强引用、不参与环检测。
于是 `WeakMap` 的条目**恰好在键死亡时消失**，不需要第二遍"清扫死亡条目"，也不需要
追踪式收集器。`WeakCollection` 在 `Trace` 里不访问键——这一处缺失就是"弱"的全部实现。

**四个非显然之处**

| 点 | 后果 |
|---|---|
| 构造器必须调用 `Get(instance, "set")` 再逐条 `Call` | 否则 `WeakMap.prototype.set = null` 时 `new WeakMap([])` 不抛错，且替换 `set` 看不到构造器的调用（4 条用例） |
| `unregisterToken` 可以是 target，held value 不行 | 我曾把两者都禁止，`unregisterToken-same-as-target` 失败 |
| `getOrInsertComputed` 回调后**无条件**覆盖 | 我加了二次查找，`overwrites-mutation-from-callbackfn` 失败（参考要 `3`，我给 `0`） |
| `CanBeHeldWeakly`：对象 / 非注册 Symbol | `Symbol.for('k')` 拒绝（它永不死亡），`Symbol()` 与 well-known 允许；`unregister` 用同一规则而非"任意 Symbol" |

**顺手修掉一个 use-after-free。** 写 gc 测试时撞到 SIGSEGV：`release()` 先调 `drop_fn`
再读 header，而丢弃值的过程中可能放掉指向**本盒**的最后一个 `WeakGc`——`WeakMap` 的
弱边正是这个形状——于是 header 被释放、后续读取越界。修法是丢弃期间假装还有一个强引用
（收集器的步骤 4 早就这么做了，引用计数这条路径漏了）。

**关于"何时"跑回调。** 引用计数能精确知道死亡时刻，但 gc crate 没有钩子，而在 `Drop`
里跑脚本是最坏的重入场景（可能在任意 `RefCell` 借用中）。所以改为在**安全点**排空：
`drain_jobs` 的每个任务边界。可观察差别只有"下一轮事件循环"而非"不可预测的稍后"，
在 §9.10 允许范围内，也正是 test262 的 `$262.gc` 钩子模拟的东西。

**交付的额外能力**：`__gc` 全局（不可枚举）+ `$262.gc` 现在真的触发回收。此前 harness
声称"宿主不提供垃圾回收"直接抛错——那是个谎言，而且全 test262 零处使用 `$262.gc`，
所以这只是把一个假话改成了真话，没有用例收益。

### 4.28 Unicode 属性转义 `\p{…}`：从「编译器一句话报错」到 606/613（✅ 已补，+648 例）

原本 `PropertyKind` 只有 `Lower`/`Upper` 两个变体，`\p{Lu}` 直接报"unsupported property
name"。这个目录 613 条用例里 **0 条通过**，是 RegExp（1081 条失败）的主体。

**数据从哪来。** 用 `scripts/gen-unicode-tables.py` 直接读 UCD 的 `.txt`：
`UnicodeData.txt`（General_Category）、`Scripts.txt`、`ScriptExtensions.txt`、
`PropList.txt`、`DerivedCoreProperties.txt`、`DerivedNormalizationProps.txt`、
`extracted/DerivedBinaryProperties.txt`、`emoji/emoji-data.txt`。
**不从 test262 的期望值反推**——那样表与用例会按构造一致，什么也没证明。
最终 38 个 GC 值、175 个 Script、175 个 scx、53 个二进制属性、约 24500 个区间，生成
文件 500 KB 左右。

**四处非显然之处**

| 点 | 后果 |
|---|---|
| 名字的三种形状不能互换 | 裸名只查二进制属性、再查 GC 值；**永远不是** Script。所以 `\p{Greek}` 必须报错，`\p{ASCII=Yes}` 也必须报错（二进制属性没有值） |
| 二进制属性是**封闭列表** | 把 UCD 里所有二进制属性都收进来，会让 `Expands_On_NFC`/`Hyphen`/`Prepended_Concatenation_Mark` 通过——它们是废弃或 JS 不暴露的，正好 34 条用例要求拒绝 |
| `scx` 是逐码点回退到 `sc` | 有 `ScriptExtensions.txt` 条目时用条目，**没有时**才回退。写成"条目 ∪ Script"会把 `·` 同时算进 `Common` 和它真正的脚本，2 条用例失败；而只给出现在该文件里的脚本建表，让 `\p{scx=Balinese}` 匹配不到任何东西 |
| `Script` 与 `Script_Extensions` 键名不同 | `Scripts.txt` 写 `Balinese`，`ScriptExtensions.txt` 写 `Bali`，别名表必须统一到长名，否则两张表互为孤儿 |

**两个引擎层面的真 bug，不是数据问题**

1. **正则字面量在运行期才编译。** 规范要求 `/…/u` 不合法是 *early error*，实测
   `print(1); /\p{Nope}/u;` 会先打印 `1`。163 条用例专门测这个。修法是让
   `quickjs-compile` 在编译字面量时调 `quickjs_regexp::parse`——但 `quickjs-pure` 依赖
   `quickjs-compile`，反向依赖是循环。于是把正则引擎**下沉成独立 crate
   `quickjs-regexp`**（零依赖），两侧都能用。顺带发现编译错误一直不带 `SyntaxError:`
   前缀，而 runner 正是靠这个词判定 phase，补上后一批用例自然通过。

2. **单字符无界重复会栈爆。** 回溯器每重复一次递归一层；
   `/^\p{ASCII}+$/u` 撞上 harness 用约 110 万码点拼出的串，直接
   `thread 'main' has overflowed its stack`。修法是把"单字符体、无捕获组"的重复走循环
   快路径（无回溯决策可做），其余仍走递归并加按输入长度计的预算。

**代理码点。** 匹配单位从 `char` 改成 `u32`：孤立代理项是合法 JS 字符串内容，
`\p{Cs}` 必须能匹配它，而 `char` 装不下。`Wtf8` 早就存得下（引擎本就用 WTF-8），
新加 `code_point_values()` 按码点给出输入，匹配结果再经 UTF-16 转回字符串，所以
`exec()[0]`、`replace` 的替换文本都不会把孤立代理项变成 U+FFFD。

**结果**：0/613 → **606/613**（98.9%）。剩余 7 条是 `v` 模式的 emoji **字符串**属性
（`Basic_Emoji`、`RGI_Emoji` 系列）：它们表示码点*序列*而非单码点集合，需要另一套表示
和匹配路径，已在生成器里显式排除而不是假装支持。

全量：14262 → **14910/18487（77.1% → 80.7%）**，逐用例差分 **+648 / -0**。

### 4.29 跳过表把"跑不通"算成了"答错"（✅ 已修，+真实 25 条，剔除 550 条假失败）

上一节结束时账上是 14910/18487（80.7%）。但这个分母里混着一批**根本跑不起来**的用例：
它们标着 `features: [resizable-arraybuffer]`，而引擎没有 `ArrayBuffer.prototype.resize`，
于是 test262 自己的辅助函数 `CreateResizableArrayBuffer` 是 `undefined`，用例在第一条语句就
死在 `TypeError: undefined is not a function` 上。

这类失败统计里最大的单项正是 `TypeError: undefined is not a function`（375 条）。**它不是
一个引擎 bug，而是跳过表漏了六个 feature。**

| feature | 用例 | 引擎的实际状态 |
|---|---|---|
| `resizable-arraybuffer` | 461 | `resize`/`detached`/`transferToFixedLength` 都是 `undefined` |
| `regexp-modifiers` | 147 | **不该跳过**，见下 |
| `await-dictionary` | 89 | `using` 声明编译器没有分支 |
| `uint8array-base64` | 70 | `fromBase64`/`toBase64`/`fromHex`/`toHex` 全缺 |
| `json-parse-with-source` | 21 | reviver 的第三个参数 `context` 不存在 |
| `regexp-duplicate-named-groups` | 15 | 跨分支重名组被拒绝 |
| `ShadowRealm` | 61 | 单 realm 引擎，没有这个全局 |

补上之后：分母 18487 → 17822，失败 3577 → 2915。**通过率从 80.7% 涨到 83.6%，但通过数
只涨了 25**——因为剔掉的大部分本来就没在通过。

**`regexp-modifiers` 是个反例，值得单独说。** 我一开始也把它跳过了，结果差分立刻报 77 条
回归：那些用例是**负向**的（`early-err-modifiers-*`、`syntax-err-arithmetic-modifiers-*`），
期望一个 `SyntaxError`，而引擎"不支持修饰符所以一律拒绝"恰好就是期望的答案。跳过它们
等于把 77 条**真实的**通过抹掉。"引擎拒绝"和"引擎答对"在负向用例上是同一件事，跳过表
分不开这两者。

这条口径也决定了剩下 29 条 `PASS → SKIP`：它们在 v0.6.0 里"通过"，但通过的原因是
harness 的 `CreateResizableArrayBuffer` 接受了 `maxByteLength` 参数却忽略它，用例的
断言侥幸成立。那是**假通过**，跳过比留着诚实。

### 4.30 `JSON` 的 replacer、reviver 与控制字符（✅ 已修，+13 例）

三件事此前都是"参数被静默忽略"：

| 忽略的东西 | 后果 |
|---|---|
| `JSON.stringify` 的 replacer | `JSON.stringify({a:1,b:2}, ["a"])` 输出两个键 |
| `JSON.parse` 的 reviver | `JSON.parse('{"a":1}', (k,v) => v*2).a` 是 `1` |
| JSON 字符串里的原始控制字符 | `JSON.parse('"a<TAB>b"')` 成功，而语法要求 `SyntaxError` |

replacer 的两种形态（函数 / 键名数组）语义不同，不能合并：数组按**键名**过滤且只作用于
对象（数组元素永远全留），函数按**值**改写且每个键都调用一次，`this` 是 holder。写成一个
`Replacer` 枚举，两条路径各自 `keeps` / `apply`。

reviver 是 `InternalizeJSONProperty`：自底向上遍历，**回调返回 `undefined` 就删除该属性**，
根节点最后处理。删除用 `delete_property`，写回用 `CreateDataProperty` 的语义——一个被前面
分支冻结成不可配置的属性，后面分支不能覆盖它（`reviver-*-non-configurable-prop-create`
两条用例专门测这个，我第一版用 `Set` 写就成了 22 而不是 2）。

### 4.31 `Array.prototype.sort` 把空洞弄丢了（✅ 已修，+2 类用例）

`sort` 把 `padded_elements` 返回的空洞也塞进排序，排完再按顺序写回，于是空洞被换成了
`undefined`、位置也跟着变。规范要求空洞**排在所有元素之后**，且从不传给比较函数
（`SortCompare` 只对已定义的值调用）。

```js
var x = new Array(2); x[1] = 1; x.sort((a,b) => a-b);
0 in x   // 参考：true  修复前：false
```

修法是把空洞数出来、只排有值的部分、再把空洞写回尾部（尾部空洞在存储里就是"截断"）。

### 4.32 `String.prototype.replaceAll`，与一份共用的 `GetSubstitution`（✅ 已补，+101 例）

`replaceAll` 此前整个不存在（`String.prototype` 上没有这个属性），45 条全红，现在 45/45。
`String/prototype/replace` 由 41/55 到 55/55。两件事必须一起做，因为它们的规则是同一套：

- `$` 展开原先有两份实现，两份都残：字符串一侧只认 `$&`，正则一侧把"指向不存在组的 `$n`"丢掉
  而不是原样复制。现在只有一份（`builtins/substitution.rs`），三个调用方（`replace`、
  `replaceAll`、`RegExp.prototype[@@replace]`）都走它。
- **`$n` 无名是字面、"`$<name>` 无名是空串"** ——方向相反的两条规则，唯一判据是"模式有没有
  命名组"：完全没有命名组时 `$<` 是两个普通字符（`names: None`），有命名组但名字匹配不上才是空串
  （`names: Some(&[])` 或非空列表里查不到）。
- **全部按 UTF-16 码元。** 空模式在每个**码元**位置插入一次，所以 `"🐱".replaceAll("", "-")` 是
  `"-\uD83D-\uDC31-"`（5 个）而不是 3 个；函数替换收到的 `position` 也是码元偏移。正则一侧原先按
  码点算，两处一起改。

`replace` 还有一处**顺序**错误，与 `$` 无关：它第一步就 `ToString(this)`，然后才查 `@@replace`；
规范是 `RequireObjectCoercible` → `IsRegExp`+`g` 检查 → `GetMethod(@@replace)` → 之后才三次
`ToString`。顺序可观测（`searchValue-tostring-abrupt`、`searchValue-replacer-before-tostring`），
毒化接收者时抛出的错来自错误的那一步。两个方法现在共用一个函数，`every` 只决定"无 `g` 抛错"与
"循环"。

**四个顺带修掉的缺陷**，都是这个方法的用例逼出来的：

| 缺陷 | 症状 | 根因 |
|---|---|---|
| 类的计算键方法 | `class C { [k](){} }` 让 `C` 自己变成 `undefined` | 编译器先 `fclosure` 再 `Swap` 后求键；`define_method_computed` 弹 `function, key, object`，于是原型落到闭包下面、成员定义到了构造函数上 |
| 计算键方法的 `[[HomeObject]]` | `[k](){ super.m() }` 抛 "cannot read property of null" | 解释器里 `DefineMethodComputed` 漏了 `DefineMethod` 有的 `set_home_object` |
| 尾位置的展开调用 | `return super.m(...a)` 编译期报 "this expression form is not supported" | `tail_call` 逐个从栈上取实参，而 `f(...xs)` 先建数组再 `apply`——尾位置没有展开形式，得在发指令前就退回普通调用 |
| `RegExp(pattern, flags)` 的 flags | `new RegExp(undefined, "g")` 丢掉 flags，`replace` 只替换一次 | `Value::Undefined` 分支把 flags 也清空了 |

顺着最后一条还发现 `RegExpAlloc` 用的是**固定**的 `%RegExp.prototype%`，而不是
`new.target.prototype`：`class RE extends RegExp` 的 `super()` 造出的是普通 `RegExp`，子类覆写的
`@@replace` 永远不被调用——这正是 `replaceAll` 最后两条用例的根因。拆成 `allocate`
（`OrdinaryCreateFromConstructor`）+ `initialise` 后二者皆绿。

**一条环境性"回归"，与本轮改动无关。** `Array/S15.4_A1.1_T10` 在 Linux 上 abort：

```
memory allocation of 536870912 bytes failed
```

它把下标 `2^i - 2`（i 从 1 到 32）逐个存进数组，第 25 次要 512MiB 的稠密元素向量，而 runner 给每个
进程 `ulimit -v 512MiB`。用 worktree 在基线提交 `f4c95f9` 上跑同一测试，**同样 abort**；入库基线里
这条是 PASS，因为那台机器是 macOS，`ulimit -v` 不支持、`2>/dev/null || true` 把失败吞了，限制根本
没生效。根因是本文件早已登记的表示层缺口（数组没有稀疏表示，`2^26` 以内一律稠密），不是新问题。
教训与 4.29 同源：**一条门禁在某台机器上"通过"，不等于它执行过。**

## 5. 对里程碑结论的修正

- FR-3 中 `TypedArray`／`DataView`／`BigInt64Array` 不能记为完成（4.3）。
- FR-3／FR-4 中"Promise 未实现"已单独记录：`typeof Promise === "undefined"`，async/await 运行期直接抛 `InternalError`。251 条 Promise 失败不是"实现有 bug"，是**根本没实现**，只是 `Promise` 目录的用例大多不经过 async 语法才被判成 runnable。
- v0.4.0 文档里"完成"的措辞已按上述收紧。

## 6. 下一步的排序依据

优先级按"修一条能清掉多少条失败"排，而不是按里程碑顺序：

1. ~~`name`/`length` 可配置（4.1）~~——已修，实测 +561 例。
2. ~~`ToObject` 装箱与数组接收者（4.2）~~——已修，连同 4.4、4.7、4.8 共 +704 例。
3. ~~`TypedArray` 补全（4.3）~~——已修，实测 +978 例。
4. ~~`DataView`（4.10）~~——已修，实测 +496 例（0→423）。
4. `Iterator` helpers（664/684 条）——`Iterator` 全局对象整个没有。
5. `Promise`（真做）——229 条 Promise，另加 `flag:async` 632 条跳过的前置条件。
6. 正则文法（4.5）——1092 条，受 Unicode 表依赖，和 FR-8 一起做。
7. 数组下标双真相源（4.9）——8 个改写方法的 array-like 语义。

前两项是小改动大杠杆，也正好是"静默错答案"而非"报错"的那一类，风险高于数字所示。

## 7. 修复记录

### 4.1 + 4.7：函数属性与匿名类表达式

| | 修前 | 修后 |
|---|---|---|
| 可运行通过 | 7536（42.7%） | **8097（45.8%）** |
| 可运行失败 | 10129 | 9568 |
| 新引入失败 | — | **0** |

逐用例对比（前后各跑一次全集，按用例名求差集）：修好 561 例，回归 0 例。改进分布：
`Date/prototype` 85、`Array/prototype` 62、`String/prototype` 55、`RegExp/prototype` 23、
`Map/prototype` 20、`Set/prototype` 16、`Function/prototype` 15、`Object/prototype` 14。

回归保护：`crates/quickjs-pure/tests/builtins.rs` 的
`function_name_length_and_prototype_have_the_spec_attributes`。已验证该测试在修复前
会失败（`left: "false,false,false"`），不是装饰。

### 4.2 + 4.4 + 4.7 + 4.8：数组接收者、长度上限、定义属性

| | 修前 | 修后 |
|---|---|---|
| 可运行通过 | 8097（45.8%） | **9362（53.0%）** |
| 可运行失败 | 9568 | 8303 |
| 新引入失败 | — | **0** |

逐用例对比：修好 1265 例，回归 0 例。改进分布：`TypedArray`（接收者现在能读到元素）、
`Array` 的 `map`/`filter`/`forEach`/`some`/`every`/`reduce`/`indexOf` 全族、
`Object.defineProperty`/`defineProperties`、`String`（装箱后的字符串有了 `length` 与索引）。

过程中有三次"数字变好但其实是变差"，都在同一轮里查了出来：

1. **把 126 条假通过变成了真失败。** 补上 `Object.defineProperties` 后，原先靠
   "undefined is not a function 也是 TypeError"混过去的用例开始真正失败。
2. **`receiver_element` 每次克隆整个元素向量**，把 100 万长度的稀疏数组变成 O(n²)，
   6 条用例从通过变成挂起。改成原地读。
3. **`isConcatSpreadable` 显式 `undefined` 被当成 false**，导致普通数组不再展开。

三处都不是"顺带发现"，而是每次全量对比（按用例名求差集）报出来的。

回归保护：`crates/quickjs-pure/tests/builtins.rs` 的
`array_methods_are_generic_over_array_likes_and_read_the_receiver_lazily` 与
`define_property_follows_validate_and_apply`。已验证两者在修复前都失败。

### 4.3 TypedArray：从骨架到可用

| | 修前 | 修后 |
|---|---|---|
| `TypedArray` | 84/1446 | **800/1446** |
| `TypedArrayConstructors` | 291/666 | **448/666** |
| 全量可运行通过 | 9362（53.0%） | **10340（58.5%）** |

修好 978 例，回归 0 例（逐用例名字求差集）。

过程中的两次自我修正，都是全量对比报出来的：

1. **`Array.from({length: 2})` 返回空数组。** 这是预存在的 bug（改动前后都是空），
   但它是 typed-array 用例构造源数据的必经之路：`makeArray` 用它建数组，于是所有
   `new TA(Array.from({length: n}, …))` 拿到的视图长度都是 0。根因是缺失的索引被
   *跳过* 而不是填 `undefined`。不修它，TypedArray 的修法看起来对、数字上不去。
2. **`ToNumber` 对 BigInt 静默返回 `NaN`。** `new Int32Array(1n)` 因此得到长度 0 而不是
   `TypeError`。修在 `Interp::to_js_number`（12 处调用点全是规范要求抛错的地方）。
   `Math.max(1n)` 仍答 `NaN`——`Math` 走的是自己的 `to_number()`，记为已知缺口。

回归保护：`crates/quickjs-pure/tests/builtins.rs` 的
`typed_arrays_are_complete_enough_to_iterate_and_transform` 与
`array_from_and_array_index_search_honour_their_arguments`，已验证在修复前都失败。

### 仍未做（同一批里明确留下的）

- **`Iterator` helpers**：664/684 失败，`Iterator` 全局对象整个没有。
- **`Math` 缺 `ToNumber` 的 BigInt 拒绝**：`Math.max(1n)` 应抛 `TypeError`。
- **`DataView`**：当时 0/520 完全缺失，随后在同一轮里修掉，见 4.10。

### 4.10 DataView

| | 修前 | 修后 |
|---|---|---|
| `DataView` | 0/520 | **423/520** |
| 全量可运行通过 | 10340（58.5%） | **10836（61.3%）** |

修好 496 例，回归 0 例。

最值得记的一次误判：为了让"先校验参数、再读 `new.target.prototype`"成立，我一开始把
**所有**原生构造器都改成自建实例（`this = undefined`），整体从 61% 掉到 **50.4%**。
原因是 date/number/string 等构造器一直用"`this` 是不是对象"来区分 `new C()` 与 `C()`，
`this` 变成 `undefined` 后它们把两者都当普通调用。全量对比立刻报出 722 条回归，
才把改动收窄成"只有带参数校验的三个构造器自建实例"。

如果只看那两个 `custom-proto` 用例是否变绿，这个代价完全看不见。

### 仍未做（同一批里明确留下的）

- **`Iterator` helpers**：664/684 失败，`Iterator` 全局对象整个没有。
- **`RegExp`**：1091 失败，受 Unicode 表依赖，和 FR-8 绑在一起。
- **`Math` 缺 `ToNumber` 的 BigInt 拒绝**：`Math.max(1n)` 应抛 `TypeError`。
- **`DataView` 的 resizable ArrayBuffer**：97 条剩余里 22 条是它，需要
  `ArrayBuffer.prototype.resize` 整套。

## 8. 让全量跑变得安全（与 4.11 同批）

接上 oracle 之后第一次跑全量，**把用户的会话跑掉了**：机器被登出。原因不是测试崩了，
是测试把整机内存吃光。

### 三个叠加的原因

1. **并发数跟着核数走。** runner 原本用 `available_parallelism()`，
   在 28 核机器上就是 28 个并发引擎，每个跑一个 test262 用例。
2. **单进程没有内存上限。** `qjs --memory-limit 64M` **是装饰**：
   `Runtime::set_memory_limit` 只把值存进字段，引擎里没有任何一处读它。
   实测 `qjs --memory-limit 64M -e 'var a=[];for(;;)a.push(new Array(1e5))'`
   一直吃到外部 `ulimit` 的 2 GB 才 abort，而不是在 64 MB 处停下。
   `--stack-size` 同理。这两个都是 CLI 接受、帮助文本宣传、实际空转的选项。
3. **内存耗尽时是 panic 而不是报错。** 分配失败直接
   `memory allocation of N bytes failed` + 核心转储，`Error::OutOfMemory` 那条路径
   从未被执行到。

三者相乘：一个故意申请大数组的用例，在一个不设限的进程里，复制 28 份。

### 修法（先止血，不是根治）

- runner 改为用 `sh -c 'ulimit -v 512MiB; exec "$0" "$@"'` 起引擎，
  上限加在**子进程**上，所以即使引擎自己的限额是装饰也照样成立。
- 默认并发封顶 `min(核数, 8)`，可用 `TEST262_JOBS` 覆盖。

改完后同一个"无限申请"用例变成一个普通 `FAIL`（`memory allocation ... failed`），
机器内存全程稳定，全量跑 3 分半结束。

### 4.33 `Symbol.species` 与 `NewPromiseCapability`：一个根因、十来个症状（✅ 已修，+547 例）

一次运行的失败聚类（`TEST262_SIGNATURES=1`）把 2649 条失败的前几名摆在一起看，其中五条是同一个
东西的两面：内建对象「派生实例」的协议没实现。

| 症状 | 条数 | 根因 |
|---|---|---|
| `TypeError: cannot read property 'get' of undefined` | 84 | 八个内建构造器上**没有 `Symbol.species` 访问器** |
| `Promise.all(x)` 同步抛出而不是 reject | 282 | `NewPromiseCapability(C)` 不存在，组合器用引擎自己的 promise |
| `ArrayBuffer.isView` 不存在 | 94 | 缺一个静态方法，而且它必须**拒绝代理** |
| 「应抛 Test262Error 却没抛」 | ~164 | 存在性判据写成「`[[Get]]` 不是 undefined」 |
| `(?i:…)` 是 `SyntaxError` | 70 | 匹配器没有「生效 flags」这个概念 |

具体做的：

- **`Symbol.species` 访问器**：`Array`/`Map`/`Set`/`Promise`/`RegExp`/`ArrayBuffer`/`%TypedArray%`
  各一个，都答 `this`（`builtins/mod.rs::install_species_accessor`）。是访问器而不是数据属性，
  子类才能继承「我被用哪个构造器调用的」。
- **`ArraySpeciesCreate`**（`interp.rs`）：`slice`/`splice`/`concat`/`map`/`filter`/`flat`/`flatMap`
  都走它，`Array.from`/`of` 走 `this`。两处容易做反：
  - species 必须在回调循环**之前**建（`create-species-abrupt` 断言 `callCount === 0`）；
  - 写元素用 `CreateDataPropertyOrThrow` 而不是 `Set`（否则 `target-array-with-non-writable-property`
    一族反向失败）。
  - 而 `toReversed`/`toSorted`/`toSpliced`/`with` **不看** species —— 它们是 `ArrayCreate`。
- **`NewPromiseCapability(C)`**：组合器、`resolve`/`reject`/`then`/`finally`/`try` 全部走 `this`。
  `then` 的用户 handler 不能直接交给 `perform_then`（那会去结算引擎自己的 derived promise，
  链子永远不落定），要挂在 capability 的 shim 上。
- **`ArrayBuffer.isView`** 放在 `JsObject::is_array_buffer_view`：它必须对「代理了类型化数组的
  代理」答 `false`，因为代理没有 `[[ViewedArrayBuffer]]` 槽。
- **`(?ims-ims:…)`**：匹配器把「生效 flags」作为递归参数传下去，而不是读 `self.flags`。continuation
  由外层构建、捕获外层 flags，所以「不影响组外的分支」自然成立。63 例里 54 例转正。

**另外三个真缺陷**，都是被这批用例顺带逼出来的：

- `OrdinaryDefineOwnProperty` 没查可扩展性（§10.1.6.3 step 2.a）。`Object.defineProperty` 入口查了，
  但内部走 `CreateDataPropertyOrThrow` 的路径（`filter` 的 species 结果）没查。
- `Array.prototype.push/pop/shift/unshift` 是「拷一份再改拷贝」，于是 `push.call({length:0}, 1)`
  什么也没写；`length` 超过拷贝上限时抛的还是 `RangeError`（规范是 `TypeError`）。四个都改成按
  `Get`/`Set`/`DeletePropertyOrThrow` 直接改接收者。
- `entries`/`keys`/`values` 把 `ToObject(this)` 推迟到第一次 `next`，于是
  `Array.prototype.entries.call(undefined)` 返回了一个能用的迭代器。

**`` 的 `WordCharacters`** 也在这轮对齐：它是 63 个 ASCII 字符加它们在 `i` 下的折叠 orbit，
不是 `char::is_alphanumeric()`。原来 `//.test("é")` 我们答 true、参考答 false，而且和同文件里
按 ASCII 实现的 `\w` 自相矛盾。

**一条测量口径的纠正**：test262 的 runner 现在用 `--no-unhandled-rejection` 跑。
INTERPRETING.md 判的是「代码有没有抛异常」，不是宿主怎么报告游离的 rejection（`d8` 根本不报告）。
不纠正的话，`Promise` 实现越正确分数越低：正确的 `IfAbruptRejectPromise` 真的会留下没人接的
rejection（`capability-resolve-throws-no-close` 就是这种）——我们修好 capability 的当天，
全量分数因为这个口径掉了 2 条。CLI 默认值保持与参考一致（同一个脚本两边退出码相同），
只有尺子关掉它。

**顺带修掉一个「接受了但被忽略」的选项**：`--no-unhandled-rejection` 从 CLI 存在起就只被解析、
从没被读过（`track_unhandled_rejection` 是死字段）。参考实现把它当 **context** 属性，因为
`eval` 自己就把未处理的 rejection 变成错误——在事件循环里判断已经太晚。

### 4.34 resizable `ArrayBuffer` 的视图语义、码元级正则、以及一个被藏起来的编译 bug（✅ 已修，+411 例）

三件事各自独立，但都是「失败聚类里排最前面」的形状。

| 缺口 | 分母变化 | 根因 |
|---|---|---|
| resizable `ArrayBuffer` 的视图 | 17823 → **18232** | 视图是构造时钉死的字节区间，不跟随缓冲区 |
| 非 `u` 正则按码点匹配 | — | 匹配器只有一种单位（码点），没有「这是码元模式」的概念 |
| 嵌套块里的函数声明丢失 | — | `emit_scope_enter` 取空了整张 hoisted 列表 |

#### resizable `ArrayBuffer`：视图每次重新问缓冲区

上一版只补到 `test_bjson.js` 需要的那一层（构造、`maxByteLength`、`resizable`、`resize`），
视图仍是一个构造时钉死的字节区间，所以 `resizable-arraybuffer` 只能按 feature 跳过。

现在「视图多长」是视图自己每次重新算的量：

- `ViewLength::{Fixed(n), Tracking}` 挂在 `TypedArray`/`DataView` 上。**没有长度参数**且缓冲区
  可调 → `Tracking`，长度 = `floor((byteLength - offset)/unit)`，每次读取都算；给了长度、或者
  缓冲区本来不可调 → `Fixed`。
- `view_geometry` 是 `IsTypedArrayOutOfBounds`／`TypedArrayLength`／`TypedArrayByteOffset`
  的唯一实现，typed array 与 `DataView` 只差一个 unit（元素 / 字节）。越界一律答 `(0, 0, true)`
  —— `ta.byteOffset` 在缓冲区缩到放不下它之后是 **0**，不是构造时那个数。
- `ValidateTypedArray` 现在也拒绝**越界**视图，而不只是分离的。这一条必须靠 geometry 的
  `out_of_bounds` 位而不是 `length == 0`：`new Uint8Array(rab, 40)` 在 40 字节缓冲区上是
  合法空视图，同一个视图在 `rab.resize(8)` 之后越界必须抛——两者都报 0。
- **`Elements` 让迭代方法逐步 `Get`**：`len` 在开头取一次，元素走到哪读到哪。
  快照会让 `every/callbackfn-resize` 看到 `[0,0,0]`，而参考给 `[0,0,undefined]`。
  `indexOf`/`lastIndexOf`/`includes` 另走 `HasProperty`（`Elements::has`），越界即跳过——
  这正是 `detached-buffer-during-fromIndex-returns-minus-one-for-undefined` 与它的 `-for-zero`
  兄弟的分界：两条都要求答 `-1`，而「拿不到就当 undefined 比」会答 0。
- `subarray`：源是 `Tracking` **且 `end` 省略**才继续 `Tracking`（§23.2.3.30），
  `ta.subarray(2, 6)` 钉住 4 个元素。
- `DataView`：无长度参数 → `Tracking`；`get`/`set` 先把 `ToIndex` 做掉，再取
  `MakeDataViewWithBufferWitnessRecord`。**越界是 `TypeError`，索引超范围才是 `RangeError`**，
  两个顺序都被用例钉着（`custom-proto-access-resizes-buffer-*`）。
- `transfer(newLength)` 保留可调性（超过 `maxByteLength` 是 `RangeError`）；新增
  `transferToFixedLength`；新增 `ArrayBuffer.prototype.detached`。
- `ArrayBuffer` 构造器改用 `new_native_ctor`（自己建实例）。顺序是有观测性的，而且**两个方向
  各有一条用例**：`maxByteLength < byteLength` 的比较必须在 `OrdinaryCreateFromConstructor`
  之前（`options-maxbytelength-compared-before-object-creation`），数据块的分配必须在它之后
  （`data-allocation-after-object-creation`）。所以只有分配那一步挪，比较那一步不动。
- `maxByteLength` 本身也要**能**分配出来：`new ArrayBuffer(0, {maxByteLength: 7 PiB})` 是
  `RangeError`。这条规范里没有对应步骤，是参考实现的实测行为，用一次 `try_reserve_exact`
  探一下就够（不写页）。
- `resizable` 只看 `[[ArrayBufferMaxByteLength]]` 槽，所以**分离之后仍然答 `true`**；
  只有 `byteLength`/`maxByteLength` 归零。

剩下 20 条 `resizable-arraybuffer` 失败集中在 `with`/`slice` 的索引在校验之后再被 resize
（需要在每个可观测步骤后重新取长度）与 `TypedArray.from` 的 mapper 让结果越界，够不上
「一个根因」，留作下一批。

#### 非 `u` 正则：匹配单位成为一个显式概念

匹配器的输入是 `&[u32]`，但那既可以是码点也可以是码元，而**由 flags 决定**：

- 没有 `u`/`v` → 模式是 UTF-16 **码元**序列。`/^.$/` 不匹配 U+10300（两个码元），
  `/(?:😀)+/` 的 `+` 绑在**低代理项**上，`[😀]` 是两码元字符类，`/[😀-😁]/` 是
  `SyntaxError`（`\uDE00-\uD83D` 逆序）。
- 有 `u`/`v` → 码点。同一个 `/^.$/u` 匹配 U+10300。

修法不是再写一条码元路径，而是把这个单位**定义清楚**，两侧一起换：

- **模式侧**：`Regex::compile` 在非 Unicode 时先把星面字符展开成 `\uXXXX` 转义
  （`code_unit_source`），因为量词绑定和字符类成员都是**解析期**决定的。`\😀` 是一个
  identity escape 覆盖两个码元，所以保留分组 `(?:\uD83D\uDE00)`。
- **输入侧**：`Regex::per_code_unit()` 告诉调用方该喂什么；`builtins/regexp.rs` 用一个
  `MatchInput` 承载「匹配单位 + 码元偏移映射」。非 `u` 时映射是恒等，于是 `lastIndex`、
  `index`、`d` 的 pair 全都不用换算；`u` 模式仍按码点算。四个调用点（`exec`、
  `[Symbol.match]`、`[Symbol.split]`、`[Symbol.replace]`）原来各有一份映射，`split` 的那份
  还整个缺了。

**case folding 按方言分叉**（§22.2.2.9 `Canonicalize`）：

- 非 Unicode：按**大写**折叠，并拒绝「非 ASCII 折进 ASCII」。所以 `/\u017F/i` **不**匹配 `s`，
  `/k/i` **不**匹配 U+212A KELVIN。
- Unicode：按**简单 case fold**。ASCII 跨越只有 `ſ→s` 与 `K→k` 两个码点，所以那张表
  （而不是整份 Unicode 数据）就是完整的。`ß` upper-case 成两个字符、`İ` lower-case 成两个
  码点，两者都没有**简单**折叠，正确答自己。
- `\b` 的 `WordCharacters` orbit 原来是这里第二份折叠规则的拷贝（试字符/大写/小写），
  `fold` 统一之后这份拷贝既多余又错：`İ`.to_lowercase() 是两个字符，取第一个让 `\b/i`
  把 U+0130 当词字符。

顺带一个**不是新缺口**的 bug：`.` 的递归路径只排除了 `\n`，而重复快路径用的是
`is_line_terminator`，于是 `/^.$/` 和 `/./` 对 U+2028/U+2029 给出不同答案。

`regexp-modifiers` 因此 **70/70** 全绿（`dotall/with-dotall`、`without-dotall`、
`without-dotall-unicode` 与 `Symbol.match/builtin-infer-unicode` 一并转正）。

**解析器前瞻**：`(/😀/)` 曾报 `unexpected character '😀'`——`arrow_follows_paren` 用
`next_token` 扫到匹配的 `)`，把正则里的 `/` 当成了除法，模式里的字符被当成标识符。
现在在 `/` 处先试 `re_scan_regex`，失败再当除法继续；猜错也无害，它只是「要不要试箭头函数头」
的启发式。

#### 嵌套块里的函数声明被丢掉

`{ function g(){} }` 里的 `g` 在块内也是 `undefined`。Annex B.3.3 的实现本来在（块内函数同时
是外层函数的 `var`），但 `emit_scope_enter` 用 `std::mem::take` 把整张 `hoisted` 列表取空，
只保留 `owner == 本块` 的条目，**其余全部丢弃**。于是任何「先进入外层作用域、再进入内层块」
的形状都会静默丢掉内层的函数声明。

test262 里最典型的形状是 `for (const ctor of ctors) { function f(){} … }`：一整族
`resizable-arraybuffer` 用例都因为块内 helper 是 `undefined` 而在第一条语句就死在
`callback is not a function` 上。换句话说，**这个编译 bug 一直藏在「RAB 缺口」后面**——
上一版把它记成「视图语义缺失」，其实有一半是编译器的。

#### 那 2 条「回归」

`Array/prototype/push/set-length-array-is-frozen.js` 与 `set-length-array-length-is-non-writable.js`
在差分里显示 PASS → FAIL，但它们**在 HEAD 上同样失败**（把工作区 stash 掉重编译验证过）。
原因是 `push` 的稠密快路径（`array_set`）不查原型链上的元素 setter：用例在
`Array.prototype[0]` 的 setter 里 `Object.freeze(array)`，而快路径根本没调用那个 setter。
这是既有缺陷，不是这一批引入的；差分为何把它记成回归，说明冻结基线的那一刻与 HEAD
在这条路径上已经不一致了——记在这里，免得下次再花一次时间重查。修它要把快路径的判断
从「接收者自己能不能写」扩到「链上没人能拦截」，与 `array:push` 的性能判据（0.19×）冲突，
留给单独一次带测量的改动。

### 4.35 「参数转换会跑脚本」这件事，在 `TypedArray` 的每个方法里都要当真（✅ 已修，+153 例）

这一批没有新特性，全是同一类错误的不同面：**方法自己的参数转换可以执行任意脚本**，
而那个脚本可以把视图脚下的缓冲区改小、改大或者搬走。§4.34 补上了「视图会跟着缓冲区变」，
但相当多的方法仍然

- 用 `Value::to_number()` 读参数（对对象答 `NaN`，**根本不调用 `valueOf`**），
- 或者先按旧长度拍一张元素快照，再让回调去改缓冲区。

前者的后果是「转换从来没跑过」，于是所有「转换时 resize」的用例都在测一个没发生的事件；
后者让 `every/callbackfn-resize` 看到 `[0,0,0]` 而不是 `[0,0,undefined]`。

#### 一次性换掉 `to_number()`（-26 个失败形态）

`at`/`fill`/`with`/`slice`/`subarray`/`copyWithin` 里共九处读参数的 `to_number()` 全部换成
`to_integer_or_infinity()`（真正的 `ToIntegerOrInfinity`：`Symbol`/`BigInt` 是 `TypeError`、
对象走 `valueOf`）。这一条单独就救活了 `fill/coerced-*`、`fill/BigInt/return-abrupt-from-*`、
`at/index-argument-tointeger` 等一整族用例——它们此前失败的原因与 resizable buffer 无关，
只是「参数转换没跑」。

#### 方法之间真正不同的是「转换之后还认不认旧长度」

把六个方法放在一起对照，注释里逐条写清了，因为它们互相矛盾且都正确：

| 方法 | 转换后的长度 | 视图越界时 | 元素读取 |
|---|---|---|---|
| `at` | 旧（`len` 定下标） | 不抛，答 `undefined` | 转换后按 `[[Get]]` |
| `with` | 旧（结果长度 = 旧 `len`） | 按下标有效性决定 `RangeError` | 转换后按 `[[Get]]` |
| `fill` | 旧 | **`TypeError`** | 写入，越界即丢 |
| `copyWithin` | 目标端用旧、源端用**新** | **`TypeError`** | 写入，越界即丢 |
| `slice` | 旧 | **`TypeError`**（`count > 0` 时） | **按字节复制** |
| `subarray` | 旧（`srcLength` 钳位） | 不抛，长度 0 | 由构造函数校验 |
| `map` | 旧 | 不抛，回调收到 `undefined` | 先建结果再循环 |

`copyWithin` 那一行最反直觉：`count = min(final - from, len - to)` 的两半来自**不同的记录**。
`copyWithin/coerced-target-start-grow` 的两段用例从相反方向把这件事钉死——
`copyWithin(evil, 2)` 在缓冲区**变大**时拷 2 个元素（4 − 2，源端按旧长度），
`copyWithin(2, evil)` 在变大时也只拷 2 个（目标端按旧长度），
而 `copyWithin(0, evil)` 在**变小**时只拷 1 个（源端按新长度）。

`slice` 那一行的「按字节复制」不是实现细节：`TypedArrayCreateSameType` 的结果块是零填充的，
复制不到的元素保持 **0**。若改成逐元素 `Get`+`Set`，`undefined` 会经元素类型转换变成
`NaN`（float 视图）或 `0`（整型视图）——`slice/resize-count-bytes-to-zero` 的期望是
`[0,0,0,0]`，浮点也一样，所以只能按字节。

`subarray` 则改为**通过构造函数**生成（`species_construct`），因为「按旧长度算出的长度
对新缓冲区来说过长」必须由构造函数报 `RangeError`（`subarray/coerced-begin-end-shrink`）。
它的字节偏移取 `[[ByteOffset]]` **槽**而不是生效偏移：越界视图的 `byteOffset` 访问器答 0，
但槽里还是原值，`subarray/result-byteOffset-from-out-of-bounds` 靠这一条。

#### 「零长度时不检查」是个真实的分支

`slice` 与 `copyWithin` 的重新校验都带 `count > 0` 守卫。这不是省事：一个已经分离的视图
上做 `slice(1, 1)` 必须答空结果而不是抛（`detached-buffer-zero-count-custom-ctor-*`）。
把守卫去掉会让那 4 条反过来失败，而它们是**同一批 differential 里**被抓到的。

#### 顺带修掉的四处，都不在 `TypedArray` 里

失败聚类把几个「看着像 RAB、其实是别的」的东西顶了上来：

- **`Object.prototype.toLocaleString` 被装成了 `toString` 的第二个名字。** 规范说它答
  `this.toString()`，所以 `"".toLocaleString()` 是 `""`、`({toString(){return "x"}})` 是 `"x"`；
  我们答 `[object String]` / `[object Object]`。它经由 `Array.prototype.toLocaleString`
  一路影响到 `TypedArray.prototype.toLocaleString` 的期望值（那个用例用
  `['',''].toLocaleString()` 当分隔符），所以四类用例同时转正。
- **`Reflect.set` 把第四个参数（receiver）丢了。** 那个参数不是装饰：`[[Set]]` 把它交给找到的
  setter，也传给 `OrdinarySet`。丢掉它之后 `Reflect.set(ta, 100, v, "not an object")`
  被当成直接写入。
- **`in` 与 `[[OwnPropertyKeys]]` 没有走整数索引对象的规则。** §10.4.5.4 说整数索引对象对
  规范数字索引**只看 `IsValidIntegerIndex`，不走原型链**；§10.4.5.9 说自己的键先是
  `0..len-1` 再是其余。前者让越界视图的 `2 in view` 答 `true`（原型链上有），后者让
  `Reflect.ownKeys(ta)` 答空数组。
- **`TypedArray` 的索引写入不区分 receiver。** §10.4.5.5 step 1.b 分两支：receiver 就是自己时
  先转换再问有效性（`Set/resized-out-of-bounds-to-in-bounds-index`：`valueOf` 把 0 字节缓冲区
  撑到 1 之后 `ta[0] = value` 要真的存进去），receiver 是别人时无效索引直接答 `true` 且
  不转换。而且这条路径**不经过 `OrdinarySet`**，所以原型链上的 setter 不能跑
  （`Set/indexed-value` 在那里装了个会抛的 setter）。

### 仍然是缺口的（这一批之后还剩 45 条）

> 这一节写于 4.35，其中前两条（typed array 的迭代器、`Array.prototype` 迭代看不到
> 中途 resize）已在 §4.36 修掉。保留原文是为了让每一条缺口都有出处；当前仍然成立的是
> `set` 的 typed-array 源路径、`sort`/`includes` 的转换后重取、`immutable ArrayBuffer`，
> 以及 `Object.freeze`/`defineProperty` 作用在 resizable 视图上。

- ~~**`TypedArray` 的迭代器不是迭代器。**~~ 已由 §4.36 修掉：`keys`/`values`/`entries`
  现在在每次 `next` 跑 `ValidateTypedArray`，耗尽后还会清空源，使缓冲区之后再放大不会
  复活迭代器。
- ~~**`Array.prototype.{every,map,filter,reduce,…}` 看不到中途 resize。**~~ 已由 §4.36 修掉。
- **`set` 的 typed-array 源路径缺失。** `set(source)` 现在一律走 array-like 路径（逐元素
  `Get`+转换），而规范对 typed array 源用 `SetTypedArrayFromTypedArray`：源要过
  witness record（越界即 `TypeError`），目标长度在读源之前快照。
  `set/target-shrink-*`、`set/typedarray-arg-*` 三条因此失败。
- **`sort` 的比较器与 `includes` 的 fromIndex** 在转换后没有重取长度，各 1–2 条。
- **`immutable ArrayBuffer`**（`sliceToImmutable`、`ArrayBuffer.prototype.immutable`，
  `resize` 对不可变缓冲区抛错）整个不存在，3 条。这是独立 feature，不是 resizable 的缺口。
- **`Object.freeze`/`defineProperty` 作用在 resizable 视图上**（4 条）：它们的键列表
  与索引有效性判定还没有跟着视图走。

### 4.36 `Array.prototype` 的写回落到 receiver、迭代逐步 `HasProperty`（✅ 已修，+48 例）

4.34／4.35 把「视图跟着缓冲区变」和「参数转换会跑脚本」都补上了，但 `Array.prototype`
那一批方法仍然把**自己的副本**当成写回目标，而且迭代时只问 `[[Get]]`、不问
`[[HasProperty]]`。两件事在普通数组上看不出差别，在 typed array 上都是静默错答案。

#### 写回的是 receiver，不是副本

`reverse`/`splice`/`sort` 原来先 `receiver_copy(&this)` 再对那个副本读写。对普通数组
`receiver_copy` 恰好返回接收者本身，所以看不出问题；对 typed array 它返回一个新数组，
于是 `Array.prototype.reverse.call(new Uint8Array([1,2,3,4]))` **改的是一个马上就丢掉的
临时数组**，答案还是 `[1,2,3,4]`。

现在读仍走副本（它保留了两条既有语义：`length` 过大的 array-like 会被拒，字符串接收者
变成只读数组好让 `sort.call("aa")` 抛错），写走 `this_object(&this)`。

**光改这个还不够。** `store_or_throw` 走的是 `array_store`，那只是往稠密向量里塞值，
对 typed array 根本不存在那条向量——它会「成功」而什么也没写。所以 `store_or_throw` 现在
先看对象是不是异质对象（typed array、字符串索引、host class）或代理，是就走真正的
`[[Set]]`，否则才用稠密快路。顺带把 `Value::Hole` 从「一个要写进去的值」改成
「一个要 `[[Delete]]` 的索引」——`sort`/`reverse` 尾部空位本来就是这么表示的。

#### 迭代方法：`HasProperty` 先，`[[Get]]` 后

`every`/`some`/`map`/`filter`/`reduce`/`reduceRight` 各自手写循环，都直接调
`receiver_element`。而 §23.1.3.x 都是 `HasProperty(O, k)` 之后才 `Get(O, k)`。

这两件事在 typed array 上是分叉的：一个缓冲区收缩后再也覆盖不到的规范数字索引，
`[[HasProperty]]` 答 **absent**（§10.4.5.4 只看 `IsValidIntegerIndex`，不走原型链），
而 `[[Get]]` 答 **`undefined`**（§10.4.5.8）。所以 `every` 应当**跳过**它，而不是把
`undefined` 交给回调——`every/callbackfn-resize-arraybuffer` 期望的就是 `[0,0]` 而不是
`[0,0,undefined]`。

`receiver_has_index` 就是干这个的，加在 `for_each`/`map`/`filter`/`some`/`every`/
`reduce`/`reduceRight` 的循环头上（`iterate` 早已有）。**`includes` 与 `find` 故意不加**：
规范对它们说的是 `Get`，索引消失后读到的就是 `undefined`，加了会让
`[,,].includes(undefined)` 从 `true` 变 `false`。

`reduce` 还有一层：它原来是**先把所有存在的元素收集成 `Vec` 再开始回调**。于是回调里
那次 `resize` 对这次遍历完全不可见——它读的是 resize 之前的快照。改成逐个索引取，
上一个回调返回之后才问下一个。

#### 这一批修好的 48 条

| 类别 | 条数 |
|---|---|
| `Array/prototype/{every,some,map,filter}/…resize-arraybuffer` 与 `…-shrink-mid-iteration` | 12 |
| `Array/prototype/{reduce,reduceRight}` 的 `15.4.4.2x-9-*`（空位与惰性取值） | 17 |
| `Array/prototype/{reverse,splice,sort}` 写回 receiver | 8 |
| `Array/prototype/{keys,values,entries}` 与 `ArrayIteratorPrototype/next` 的 typed array 分支 | 9 |
| 其余（`sort/comparefn-grow`、`call-with-*` 等） | 2 |

数字：`Array` 2876 → **2920/3067（95.2%）**，`TypedArray` 1369 → **1372/1446（94.9%）**，
全量 16282 → **16330/18232（89.6%）**，逐用例 **+48 / -0**。

#### 仍然是缺口的（这一批之后）

- **`immutable ArrayBuffer`** 整个不存在（`sliceToImmutable`、`ArrayBuffer.prototype.immutable`、
  `resize`/`transfer` 对不可变缓冲区抛错、`DataView.prototype.set*` 对它的 11 条写入）。
  这是独立 feature，不是 resizable 的缺口。
- **`set` 的 typed-array 源路径**：`set(source)` 一律走 array-like 路径，规范用
  `SetTypedArrayFromTypedArray`（源要过 witness record，越界即 `TypeError`）。
- **`Object.freeze`/`defineProperty` 作用在 resizable 视图上**：键列表与索引有效性判定
  还没有跟着视图走。
- **`sort` 的比较器与 `includes` 的 fromIndex** 在转换后没有重取长度，各 1–2 条。

### 4.37 宿主层：`import 'std'`/`'os'` 不存在、`std` 缺导出、`-d` 没接线（✅ 已修，+11 条上游用例）

这一节记的是**发布 v0.13.1 时顺手查出来的**宿主层缺口，2026-12-03 全部修好（随 v0.14.0
一起发）；诊断部分
保留原文（它记录了「为什么一直没显形」），修法在「#### 修法」一节，数字勘误在「#### 量错了一处」。它们不在 test262 的视野里（那套件只跑
`test/built-ins`，不碰宿主模块），所以从上面的通过率里完全看不出来，但对着 C 版 `qjs` 的
FR-1/FR-8/FR-10/NFR-3 验收口径逐条比，每一条都是实打实的。

**其一：`std`/`os` 只是全局变量，不是内建模块名。**

```sh
$ ./target/release/qjs -m -e 'import * as os from "os"'     # 我们
ReferenceError: could not load module filename 'os' as shared library
$ ./oracle/quickjs-master/qjs -m -e 'import * as os from "os"'   # 参考
（正常，os 有 72 个导出）
```

`quickjs-cli` 里只有 `ctx.set_global("os", os)` / `ctx.set_global("std", std)`，没有往模块解析器
注册这两个名字。于是 `--std` 之后 `os.now()` 能用，而 `import * as os from "os"` 走的是通用
「按路径加载共享库」那条路，必然失败。参考实现的两个名字是 `js_init_module_os` /
`js_init_module_std` 注册的**内建模块**，与全局变量是两条独立入口。

**为什么一直没被发现**：上游自己的 `tests/test_std.js` 第 2–3 行就是
`import * as std from "std"` / `import * as os from "os"`，而 `scripts/lang-diff.py` 的
`EXCLUDED_FILES` 把整个文件排除了，理由写的是「needs the `std`/`os` host modules」——
**`docs/m9-plan.md` 的验收基准正是「`tests/test_std.js` 通过」**。一边立验收，一边把验收对象
排除掉，这个组合让缺口一直没显形。

把两行 import 注释掉、用 `--std` 全局变量跑，能跑到 `test_os` 的 `os.seek` 才失败；参考在同一份
改造过的文件上失败在 `test_print_value`（它自己那条用例本来就 fail）。也就是说模块名补上之后
这个文件大体能跑。

**其二：`os.seek` 忽略 `BigInt` 偏移量。**

```js
os.seek(fd, BigInt(6), 0)    // 参考 → 6n，我们 → 0
os.seek(fd, 6, 0)            // 两边都 → 6
```

`test_std.js:191` 抓的正是这一条（`assert(os.seek(fd, BigInt(6), std.SEEK_SET), BigInt(6))`，
背后是 `String.prototype` 那套 `ToBigInt64`）。同一个 `ToNumber` 家族的老毛病：参数走
`to_number()` 时 `BigInt` 被折成 0 而不是被保留成 `BigInt` 原路返回。

**其三：`-d`/`--dump` 解析了但没有任何输出。**

```sh
$ ./target/release/qjs -d /dev/null      # 无输出
$ ./oracle/quickjs-master/qjs -d /dev/null   # 内存统计表
```

`crates/quickjs-cli/src/main.rs` 里 `dump_memory` 出现三次：结构体字段、`--dump` 分支、`-d`
短选项——**没有任何一处读它**。这条不只是「少个调试开关」：`docs/requirements.md` 的
NFR-3（内存「`-d` 统计对比」）与 NFR-9（可调试，`--dump`）都把验收挂在这个选项上，而 FR-8 要求
`-d` 与 `qjs` 行为一致。目前这三条验收**都无法执行**。

**其四：`std` 少导出。**

同一份测量，`std` 我方 **23** 个键、参考 **28** 个（**这个数是错的，见「量错了一处」**）：

| 缺的 | 参考里的形状 | 用在哪 |
|---|---|---|
| `err` | 标准错误输出 | 写 stderr 的正路；`test_std.js` 的 `test_printf` |
| `Error` | `std` 错误的构造器 | 错误处理的公共面 |
| `in` | stdin 的 `FILE` 封装 | `test_getline` |
| `out` | stdout 的 `FILE` 封装 | 同上 |
| `urlGet` | 取网络资源 | 唯一带网络的导出 |

对照一下 `os`：我方 **74** / 参考 **72**，差集实测只有「我方无 `Worker`」一项
（`SEEK_CUR`/`SEEK_END`/`SEEK_SET` 两边都在 `std` 里，不在 `os` 里）。
**所以宿主层的缺口全在 `std`，`os` 的导出面在 Unix 上已经等价。**

#### 量错了一处：`std` 缺的不是 5 个

上面「其四」是用 `Object.keys(std)` 数的：我方 23、参考 28。这个比较是**拿两件不同的
东西在比**——参考的 `--std` 把 `globalThis.std` 设成**模块命名空间**（`import * as std`），
命名空间的导出全部可枚举；我方的 `std` 是手搭的普通对象，其中 `in`/`out`/`err` 三个
FILE 对象是用 `define_hidden` 装的（因为 `Object.keys(std.out)` 该是 `[]` —— 那是 FILE
**实例**该有的样子，不是 `std` **成员**该有的样子）。

用 `Object.getOwnPropertyNames` 数，我方 26 / 参考 28，**真正缺的只有 `Error` 和
`urlGet`**，外加「`in`/`out`/`err` 该可枚举」。`docs/m16-plan.md` §2.2b 与
`requirements.md` 的 FR-10 引用了那个 5，已一并订正。

教训与 §5 第 6 条同族：**两条测量路径（`keys` vs `getOwnPropertyNames`）会给出两个答案，
而只有一条是对的**。这次的判别依据是参考那边的形状（命名空间 vs 普通对象），不是数的大小。

#### 修法（2026-12-03）

四条缺口有同一个结构性原因：**宿主模块只有「装到全局对象上」这一种投递方式**。参考有两
种（`js_std_add_helpers` 装全局、`JS_AddModuleExportList` 注册成模块），所以它两个入口
天然一致；我们只有一种，于是第二个入口干脆不存在。

* **一份成员列表，两个消费者。** `quickjs_host::{std,os}::exports(host, fds)` 返回
  `Vec<(String, Value)>`；`install` 是「把列表灌进对象」，模块加载器是「把列表交给
  `register_native_module`」。`os` 的 `setTimeout`/`clearTimeout` 本来由 `timers::install`
  单独装，这也是同一种分叉，现已并入同一份列表。
* **`--std` 与 `import` 走同一条路。** 参考的 `--std` 其实是
  `import * as std from 'std'; globalThis.std = std;`，我们照抄不了那四行（它需要一个
  specifier 不是文件的模块），所以 `--std` 用同一份列表搭普通对象。**残留差异只有**：
  `globalThis.std` 是普通对象而不是模块命名空间，`Object.getPrototypeOf(std)` 是
  `Object.prototype` 而不是 `null`、对象可写。成员与可枚举性一致。
* **引擎里新增 `HostSurface`。** 模块加载器拿到的是 `&mut Interp`，而装模块需要
  `new_host_function_value`/`define_hidden`/`global` 这些原本只有 `Context` 有的操作
  （`Context` 拥有 `Interp`，反向构造不出来）。trait 把这五个操作命名出来，两边各实现一次。
* **`os.seek` 的 BigInt。** `js_os_seek` 先 `JS_IsBigInt` 记住方向，再 `JS_ToInt64Ext`
  读值，**返回类型跟着输入走**；我们原来走 `to_number()`，BigInt 折成 0、类型也丢。
  顺带两处：失败值也要保持类型（`-22n` 而不是 `-22`），以及 `whence` 不在 0/1/2 时
  `lseek` 报 `EINVAL` ——原来一律当 `SEEK_END`，那是个**错答案**而不是错误。
* **`std.Error` / `std.urlGet`。** `Error` 是 errno 常量对象（不是构造器，名字是参考的），
  值取自 `rustix`，因为 `ENOSYS` 在 macOS 是 78、Linux 是 38。`urlGet` 照参考的做法
  **跑 `curl -s -i --`**，然后自己解状态行与响应头——参考根本没有 HTTP 客户端，抄它的
  形状比塞一个 TLS 依赖便宜，也保持 NFR-7。两处刻意的差异：curl 用参数向量而不是 shell
  （URL 碰不到 shell 解析器）、用 `-g` 代替 C 版手写 `[`/`]`/`{`/`}`/`\` 的反斜杠转义。
* **`os` 少三个多余的导出。** 参考的 `SEEK_*` 只存在于 `std`；我们 `os` 也导出了，
  这是 74 vs 72 那条差的另一半。已删。`crates/quickjs-host/tests/os_diff.rs` 里那条
  「`os.SEEK_SET` 是 0」的断言因此改成「`std` 是 0，`os` 是 `undefined`」——它原来
  声称「已对 `qjs --std` 核对过」，而 `qjs --std` 说 `undefined`。

**验收不再靠人眼**：

* `scripts/host-gaps.py` 进 `check.sh`（上一个提交）。修前 6 条登记为 gap；
  2026-12-03 第 2 批做完 `-d` 之后是 **10 条 `must`、0 条 gap**（多出来的两条是
  `--memory-limit` 的两个分歧，见下）。
* `scripts/lang-diff.py` 把 `tests/test_std.js` 从 `EXCLUDED_FILES` 挪进 `FILES`：
  **11/12 通过**，剩下那条 `test_print_value` 是**参考自己失败**的（它断言栈里带着
  `tests/` 前缀，换个工作目录就跑不过），runner 按既有规则忽略它。
* 缺口修完之前，这项 M9 验收（`docs/m9-plan.md`「验收基准：`tests/test_std.js` 通过」）
  一个字都没被验证过五年——这就是把被验收对象同时写进排除表的代价。

#### 修前 / 修后

| 项 | 参考 | 修前 | 修后 |
|---|---|---|---|
| `import * as std from "std"` | ✅ | ❌ `could not load module filename` | ✅ 28 个导出 |
| `import * as os from "os"` | ✅ 72（含 `Worker`） | ❌ 同上 | ✅ 71（不含 `Worker`，M8.5 的决定） |
| `os.seek(fd, BigInt(6), 0)` | `6n` | `0` | `6n` |
| `std.Error` / `std.urlGet` | ✅ | ❌ | ✅（`Error` 的 errno 值取平台，`urlGet` 跑 `curl`） |
| `std.in`/`out`/`err` 可枚举 | ✅ | ❌ 不可枚举 | ✅ |
| `os.SEEK_SET` 等三个 | `undefined` | `0`/`1`/`2` | `undefined` |
| `-d` / `--dump` | 内存统计表 | 无输出 | ✅ 参考形状的表（见「其三的修法」） |

#### 其三的修法（2026-12-03，第 2 批）

原计划是「要有 objects/properties/shapes/C functions 这些计数器才谈得上对齐」。实际做法
**一个计数器都没加**，因为那需要在两百个「定义属性」「压入元素」的地方各写一句，而漏一句
就是静默错数——这正是 `Heap::measure_used` 当初拒绝维护运行总量的理由。改成**量**：

* `quickjs-gc` 的 `Header` 增加一个 `visit_fn`（每盒 8 字节），`Heap::for_each_live` 因此
  能把每个活动盒子以 `&dyn Any` 交出来；
* `quickjs-pure/src/memory.rs` 走一遍、downcast、累加，得到 `MemoryUsage`（字段名与 C 头文件
  的 `JSMemoryUsage` 一一对应）；
* `memory::dump` 按参考的表形渲染，CLI 的 `-d` 与 C 的 `JS_DumpMemoryUsage` **共用这一个
  渲染函数**，两边不可能漂。

参考的 `JS_ComputeMemoryUsage` 也是遍历（`gc_obj_list` + 按 `gc_obj_type` 分派），所以这是
同一个设计，不是替代品——差别只在它数的是 C 结构体的 `sizeof`，我们数的是 Rust 类型。

真/假逐行：

| 行 | 真假 |
|---|---|
| `memory allocated` | 真：活动盒子数与总字节（含每盒 header） |
| `strings` / `objects` / `  properties` | 真：字符串按字节，属性按**槽位容量**（这才是占着的内存） |
| `  shapes` | **恒 0**，渲染成 `(not modelled)`：本引擎没有隐藏类共享 |
| `bytecode functions` / `  bytecode` / `  pc2line` | 真 |
| `C functions` | 真：`Callable::Native` 与 `Callable::Host` |
| `arrays` / `  fast arrays` / `  elements` | 真。本引擎没有字典表示，所以「fast」在这里只等于「非空」——两行都印，因为 `elements` 才是内存所在 |
| `binary objects` | 真。**视图不重复计字节**：字节归 buffer，视图记 0 |
| `atoms` | 不印：属性键就是普通字符串，没有 atom 表。报告末尾一行说明 |

**同时修掉两条 `--memory-limit` 的 CLI 分歧**——`-d` 与限额一碰就露出来：

* `--memory-limit 100000 -e 1` 原来 **panic，退出码 101**：`from_async::install` 里有一句
  「装不上就是引擎 bug」的 `panic!`，而「限额太小装不下 realm」不是 bug，是配置。
  现在按 `qjs.c` 的 `JS_NewCustomContext` 返回 NULL 那条路走：`qjs: cannot allocate JS context`，
  退出 2。判据是 `Heap::over_limit()`（引擎把拒绝折成可捕获的 `InternalError`，没有 NULL 可看）。
* `--memory-limit 0` 原来等于「一个字节都不给」。C API 那边 0 确实是这个意思
  （`m15-plan.md` 专门讲过），但 `qjs.c` 用 `if (memory_limit != 0)` 把 0 挡在 setter 之外，
  即「不改默认值」。现在 CLI 照 `qjs.c`，C API 照 C API，两个意思各自归位，报告表头
  也就把「没设」印成 `-1`、「设成 0」印成 `0`。
* `--stack-size 0` 同一条守卫，一并改了。

`-q -d` 的 instantiation 计时（参考 `qjs.c` 里 `empty_run && dump_memory` 那段，100 次取最优）
也实现了。**必须先 `ctx.global()` 把 realm 逼出来**：`Context::new` 是惰性的而参考的
`JS_NewContext` 是急的，不逼就是四个空操作。实测 **1.31 ms**（参考 0.069 ms），那是建一个
realm 的真实成本差，[`../handoff.md`](../handoff.md) §5 记了。

**第一次能做的对比**（`-q -d`，两边都是「刚建好一个 realm、一行脚本都没跑」）：

| | 我方 | 参考 | 比 |
|---|---|---|---|
| `memory allocated`（字节） | 518737 | 175872 | 2.95× |
| `objects` | 571（152 B/个） | 176（64 B/个） | 3.2× 数量 |
| `  properties` | 1779 个属性 / 248320 字节 | 939 个属性 / 8400 字节 | **29.6× 字节** |
| `  shapes` | 0（无此概念） | 120 个 / 19392 字节 | — |
| `C functions` | 501 | 113 | 4.4× |
| instantiation | 1.319 ms | 0.061 ms | 22× |

**结论一句话：属性表占了总内存的 48%，而它正是 `shapes` 缺位造成的。** 一个属性槽在这里是
80 字节（`PropertyKey` 24 + `Property` 56），参考约 9 字节——因为它把 176 个对象的 939 个属性
塞进 120 个**共享的 shape** 里，多付 19 KB 换来属性表小 30 倍，净赚。这条不是「顺手优化」，
是要动对象模型，属于 M16 之后的架构级工作，NFR-2 里已按已知缺口归档。`NFR-3` 的
「空 Runtime < 1 MB」两个口径都满足（519 KB / 176 KB）。

**这里也修掉一个报告自身的 bug**：第一版把 `properties` 那一行算成 248 KB，却只报 270 KB
的总量——因为 `Heap` 的记账**故意不含属性表**（`impl Trace for JsObject` 上报的 payload 里
没有属性向量：一处「增长时不记账」的 payload 会在释放时被减两次，那条注释记的就是当初那个
`subtract with overflow`）。但参考的 `malloc_size` 数的是每一次 `js_malloc`，属性数组在里面，
所以报告把属性表**加回**总量，否则会印出一行比它所在总量还大的数字——那种算术一旦出现，
整张表就没人信了。`the_rows_add_up_to_the_total` 这条测试钉住的就是这个。

测试（`crates/quickjs-pure/tests/memory.rs`，10 条）断言的是**精确增量**而不是「大于零」：
两个对象就必须多 2，三个属性就必须多 3，`new ArrayBuffer(1024)` 就必须多 1024 字节。
写这条测试时量出一个语言事实并顺手钉住：脚本顶层的 `var a = {}` 会在**全局对象**上建属性
（于是「三个属性」变成五个），`let` 不会——两条现在都有断言。

### 4.38 Windows：`quickjs-host` 在 Windows 上编译不过（✅ 已修，2026-12-03）

> 诊断部分保留原文，它记录了「为什么两轮都以为做了」；修法在「#### 修法」。

`requirements.md` NFR-8 写的是「平台：macOS / Linux / **Windows(msvc)**，验收：**CI 矩阵**」。
实测（`cargo check --target x86_64-pc-windows-gnullvm`）：

| crate | 结果 |
|---|---|
| `quickjs-gc`/`parse`/`regexp`/`compile`/`pure`/`aot` | ✅ 通过（引擎零依赖、真跨平台） |
| `quickjs-host` | ❌ **40 错**（21× `rustix`、7× `libc`、3× `std::os::fd`、6× `as_fd`、2× 模块缺失、2× 函数缺失） |
| `quickjs-cli` / `quickjs-capi` | ❌（依赖 host） |

对照 macOS(arm64)：host/cli 均 0 错。**所以不是「跨平台没做好」，是「Windows 这一支从来没写过」。**

两处「看起来做了」的证据：

- `quickjs-host/Cargo.toml` 已声明 `[target.'cfg(windows)'.dependencies] windows-sys`（3 个 feature），
  但整个 `crates/` 树下对它的引用是 **0 处**；
- `lib.rs` 是 `#[cfg(unix)] pub mod os;` —— 模块级 `cfg`，整个 `os` 在 Windows 上不存在。

顺带一条对 C 版的观察，影响我们的目标设定：**上游自己也不是 MSVC**。`Makefile:92` 指定
`CROSS_PREFIX?=x86_64-w64-mingw32-`，而 `quickjs-libc.c:69` 无条件 `#define USE_WORKER` 并
`#include <pthread.h>`——靠 MinGW 的 winpthreads 才编得过。所以 NFR-8 的「msvc」比上游还严格，
我们要做到就得自己填 `Worker` 的坑。方案 C 的口径是：**MSVC 上 `os`/`std` 等价，`Worker` 不做**。

三处必须照抄 C 版语义而不是照抄 POSIX（详见 `m16-plan.md` §2.3）：`os.open` 必须
`flags |= O_BINARY`（否则 CRLF 折叠让 `os.read` 字节数失真）、`os.seek` 必须 64 位、
`os.setReadHandler` 在 Windows 上只认 fd 0（上游 `js_os_poll` 的 `WaitForMultipleObjects`
列表里只放 stdin，`Makefile:477` 因此把 `test_rw_handler.js` 整个排除）。

#### 修法（2026-12-03）

40 个错误修完，`cargo check --target x86_64-pc-windows-gnullvm --workspace --all-targets`
零错误零警告，CI 的 `host (windows-latest)` 从 `continue-on-error` 变成真门禁。

**做法不是「把 rustix 换成 Windows API」，是「把平台差异收到三个点，上面全部写一次」。**
新文件 `quickjs-host/src/sys.rs` 是唯一知道「平台」这件事的地方：

| 点 | 为什么非收不可 |
|---|---|
| `errno` | Unix 用 `rustix` 的真值（`ENOSYS` macOS 78 / Linux 38），Windows 用 **CRT 的**值 —— 参考调 `_open`/`_read`/`_close` 读 `errno`，而 Rust 的 `raw_os_error` 在 Windows 上给 Win32 码（`ACCESS_DENIED`=5 而非 `EACCES`=13）。一张 `win32_to_crt` 翻译表，否则脚本拿 `std.Error.EACCES` 永远匹配不上 |
| `Handle` | `std::fs::File` 就是 Unix 的 `OwnedFd`、Windows 的 `OwnedHandle`，两边都实现 `Read`/`Write`/`Seek`。于是读/写/seek 一行平台代码都没有，而要的 64 位 seek 是白送的（`SetFilePointerEx`） |
| `oflag` | `O_CREAT` 在 POSIX 是 0o100、Windows CRT 是 0x100；`O_APPEND` 0o2000 对 0x8。照抄 POSIX 的值会让每个传 `os.O_CREAT` 的 Windows 脚本开错东西，**静默地** |

`sys.rs` 之上只有一份代码：`fdtable` 的值类型从 `OwnedFd` 变成 `Handle`，`stdio` 的
`Kind::Fd(OwnedFd)` 同理，`os` 的四十个函数里只有九处 `#[cfg]`。

**Windows 上真正没有的东西按参考裁剪**，而且是**逐函数** `cfg`：`lib.rs` 从
`#[cfg(unix)] pub mod os;` 改成 `#[cfg(any(unix, windows))]`。这一点是重点——
模块级 `cfg` 让「缺什么」不可见，而它已经不可见了两轮。不做（与参考的 `_WIN32` 分支一致）：
`exec`/`waitpid`/`getpid`/`kill`/`pipe`/`dup`/`dup2`、`lstat`/`symlink`/`readlink`、
`SIG*` 从 17 个收成 CRT 认的 6 个、`S_IF*` 收成 MinGW 有的 5 个。

#### 三个在 Windows 上写错会静默的地方

1. **`os.setReadHandler` 不能用 `WaitForMultipleObjects`。** 参考用它，是因为
   `_get_osfhandle(0)` 在 MinGW 下是个真句柄；而**控制台句柄不是可等待对象**，后者在它上面
   立刻返回且永远返回。改用 `GetNumberOfConsoleInputEvents`：有待处理事件即"可读"，1 ms
   轮询界定按键延迟。
2. **读只写句柄必须答 `EBADF`。** `std::fs::File` 不知道自己为什么打开，`ReadFile` 在
   `GENERIC_WRITE` 句柄上失败于 `ERROR_ACCESS_DENIED`，会经翻译成 `EACCES`；参考的
   `_read` 先查自己的 `_IOREAD` 位，答 `EBADF`。所以 `Handle::File` 带上打开方向
   （`Caps { read, write }`），`pipe`/`popen` 各按自己的方向填。
3. **`Handle` 的错误类型是 `Result<_, i32>`（errno），不是 `io::Result`。** 中间借道
   `io::Error` 会让**已经翻译过的** errno 被二次翻译：`EBADF`(9) 在 Windows 是
   `ERROR_INVALID_HANDLE`，翻译表里没有，落进 `_ => EIO`。这不是假想——CI 上实测报出
   `read-write-only -5`（参考答 `-9`），而这是修第 2 条时自己引入的。

#### 两处「能编译、但答错话」的（第三轮补）

上面 §4.38 的 40 个错误是**编译期**的。修完之后做「逐函数对着参考的 `_WIN32` 分支走一遍」
时，又找到两个**编译得挺好、行为是错的**：

1. **`std.popen` 硬写 `sh -c`。** 参考调 `popen(3)`，Windows CRT 的 `_popen` 走
   `cmd.exe /c`。而出厂 Windows 的 `PATH` 里没有 `sh`，所以每次调用都 `ENOENT` —— 函数
   类型检查通过、返回值是 `null`、`.errno` 把错推给脚本。现在按平台选 shell。
   `sh -c` 与 `cmd /c` 在引号、`&&`、变量语法上都不同，这里**不假装相同**：命令文本
   原样传递，跟参考在各平台上做的就是同一件事。
2. **`os.setReadHandler` 在 Windows 上接受非 stdin 的 fd。** `crates/quickjs-host/src/fds.rs`
   里有个 `ARBITRARY_FDS: bool = cfg!(unix)`，注释写着「调用方会检查这个常量」——
   而 **`crates/` 下没有任何代码读它**。于是 `os.setReadHandler(3, fn)` 在 Windows 上
   成功返回，而事件循环只等 stdin，handler **永不触发**。现在非 stdin 直接 `TypeError`。
   这一条是**故意偏离参考**：参考的 `_WIN32` 分支也接受任意 fd 然后永不触发（它的
   `WaitForMultipleObjects` 列表里只放 `fd == 0`）。依赖这一点的脚本在两个引擎上都是坏的，
   区别只在于它能不能知道。`fs_portable.rs` 新加的那条测试按 `ARBITRARY_FDS` 本身
   决定期望值，所以这个常量终于有了读者。

**共同点：这两处都过得了 `check-windows.sh`。** 编译期门禁抓不到「答错话」，只有
「对着参考逐函数走一遍」和「跑一条真的调用它的测试」能抓到。这也是 `fs_portable.rs`
从 13 条变成 15 条的原因 —— 那两条新测试不是覆盖率，是这两个 bug 的回归测试。

#### 门禁：三处新增，全为「下次别靠人眼」

* `scripts/check-windows.sh`（新，进 `check.sh`）：对已安装的 Windows target 跑
  **clippy + `cargo check -D warnings`**，`--all-targets`。没有 target 时**响亮跳过**
  （和 `m15-capi.sh` 同一策略：「没检查」和「检查过且没问题」是两件事）。
  两遍而非一遍，是因为 CI 抓到的第一个错误（`transmute from a type to itself`）在
  `cargo check` 下**根本不出现** —— 宿主平台从不编译 `#[cfg(windows)]` 的代码。
* `crates/quickjs-host/tests/fs_portable.rs`（新，15 条）：`quickjs-host` 原有 8 个集成
  测试**全部**是 `#![cfg(unix)]`，所以 `cargo test -p quickjs-host` 在 windows-latest 上
  等于什么都没证明。这个文件是补集，两边都跑：二进制往返（CRLF 不能被折成单字节）、
  3 GB 的 seek、描述符号往返（Windows 上 `os.open` 给的是本 host 分配的槽位，因为
  `HANDLE` 没有 `int`）、errno **常量**而非数字、`stat`/`mkdir`/`readdir`/`rename`/
  `cwd`/`utimes`、`std.open`/`std.fdopen` 的所有权转移。
  **它抓到两个真 bug**：读只写句柄答 `EACCES`（上面第 2 条）、`lstat` 对符号链接答
  `S_IFREG`（`stat_mode` 只区分「目录/非目录」，顺带丢了权限位与 `S_ISUID`/`S_ISGID`）。
* `crates/quickjs-host/tests/std_file.rs`（10 条，**8 条两边都跑**）：原来是
  `#![cfg(unix)]`，而理由只有 `popen` 和 `os.pipe` 两条。整文件 gating 因此把
  `std.tmpfile`/`puts`/`getByte`/`getline`/`readAsString` 一起藏了起来——与 `lib.rs` 的
  模块级 `#[cfg(unix)]` 是同一类错，只是小一号。现在逐测试 `cfg`：`test_file1`/
  `test_file2`/`test_getline`、`FILE` 的可观测形状、`RangeError` 边界、`std.out` 的 sink
  在两边都跑，`popen` 与 `fdopen(os.pipe())` 留 Unix（命令文本是 `sh` 语法，能力本身不缺）。
* `crates/quickjs-host/tests/std_portable.rs`（新，4 条）：`test_printf` 的 15 个格式串
  （含 `%e`/`%g`/负 `*` 宽度/`%5.2s`）与 `test_ext_json` 的扩展方言，外加一条
  「扩展方言不污染 `JSON.parse`」。这两处此前只有 `lang-diff.py` 在测，也就是只在有参考
  解释器的机器上测；而 `printf.rs` 是 `printf(3)` 的重实现，`parseExtJSON` 是引擎 JSON
  解析器的一个 flag——都不含任何平台代码，没理由只在 Unix 上验。
* `sys.rs` 的两条单元测试：18 个 errno 非零且两两不同（手写表只有这两种错法，`0` 尤其
  致命因为它和成功撞车）；`win32_to_crt` 里脚本真能触发的 7 个码（**只跑 Windows**——
  这张表是 Windows-only 代码，此前没有任何机器执行过它）。

#### NFR-6：`unsafe` 从两个宿主例外变成四个

`sys.rs` 6 处、`fds.rs` 2 处，全部 `#[cfg(windows)]`，每处 SAFETY 注释说明句柄来源。
**Unix 构建里这两个文件一个 `unsafe` 都没有。** 值得这个例外：替代方案是把 Windows API
调用塞进 `os.rs`，那会把 `unsafe` 从 8 行摊到四十个函数里。

#### 修前 / 修后

| 项 | 参考 | 修前 | 修后 |
|---|---|---|---|
| `cargo check --target x86_64-pc-windows-gnullvm`（workspace） | — | 40 错（host）+ 1（capi） | ✅ 0 错 0 警告 |
| CI `host (windows-latest)` | — | `continue-on-error`，每次都红 | ✅ clippy + `cargo test` 真门禁 |
| `os.platform` | `"win32"` | — | `"win32"` |
| `os.platform` 在 Linux/macOS | `"linux"`/`"darwin"` | 同 | 同（未变） |
| Windows 上跑得到的宿主测试 | — | **0 条** | 27 条：`fs_portable.rs` 15 + `std_file.rs` 8（另 2 条 Unix）+ `std_portable.rs` 4 |

**「跑得到」不等于「和参考逐字相同」（2026-12-03 收尾补）**：`lang-diff.py` 的判据是
与参考解释器逐字相同，而参考是 Unix C 构建，在 Windows 上编它（MinGW + winpthreads）会把
MinGW 与 ucrt 的差异混进比较里，**判据本身就不可信**。所以 Windows 上的验收口径定为
**文件面等价**：`test_std.js` 里不需要 oracle 的每一条断言都搬成了上面那三个文件里的 Rust
用例，期望值用参考的答案（记录在测试里，不在运行时再算一次）。留在 Unix 的只有命令文本
本身是 `sh` 语法的 `test_popen` 与 `test_os_exec`。理由与分拣表在
[`m16-plan.md`](m16-plan.md) §9.1。

### 4.39 `Symbol.matchAll` 根本不存在，以及三个被它遮住的错答案（✅ 已修，+123 例）

这一批的入口是一条**能复现的用户可见 bug**：

```sh
$ qjs -e 'print([..."a1b2".matchAll(/\d/g)].map(m=>m[0]))'
TypeError: matchAll needs a global RegExp     # 正则明明是 global
```

`RegExp.prototype[Symbol.matchAll]` **整个属性都不存在**（`typeof` 是 `undefined`），
而 `String.prototype.matchAll` 的实现在派发失败后硬编码抛了这句话——错误信息把责任
指向调用者的正则，真正的缺口在后面。参考实现的报错是 `regexp must have the 'g' flag`，
说的是真判据。

修这一条时挖出四个同源的静默错答案，都不在这次任务的名字里：

| 症状 | 实际行为 | 用例数 |
|---|---|---|
| `"a.b".match(".")` | 字符串**字面**匹配 → `["."]`、`index 1` | 23 |
| `"ab".match("[")` | 返回 `null` 而不是 `SyntaxError` | ↑ |
| `"abc".match()` | `null` 而不是 `[""]`（空模式） | ↑ |
| `"aa".match(/a/g)` | `[["a"],["a"]]`——**把 exec 数组整个塞进结果** | 20 |
| `RegExp.prototype.flags` | 读内部槽，绕过用户定义的 `global` getter | 4 |
| `new RegExp(obj, "")` | 读内部槽判断是不是正则，不跑 `IsRegExp` | 5 |

**共同根因**：`String.prototype.{match,matchAll,search}` 有各自的字符串快速路径，而规范里
它们是 `RegExpCreate(P, flags)` 之后 `Invoke(@@which)`——**先把字符串编译成正则**。
字面匹配把 `.`、`[`、`\d` 全当普通字符，于是「看起来对、比较起来全错」。

`match` 的全局分支还有第二个错：`Symbol.match` push 的是 `exec` 返回的**整个数组**，
规范要求 `ToString(result[0])`。`"aa".match(/a/g)` 等于 `[["a"],["a"]]`，任何 `===` 比
字符串的断言都会挂——`S15.5.4.10_A2_*` 那一族全中。

`flags` 和构造函数两处是同一个洞的两面：都在读内部槽而不是走属性查找。§22.2.4.8 的
`flags` 是逐个 `Get(R, name)`，所以 `Object.defineProperty(re, "global", {value:false})`
必须让 `re[Symbol.match]` 变成非全局；`new RegExp` 的 step 2 是 `IsRegExp(pattern)`，所以
`@@match` getter 必须被调用（`isregexp-this-throws` 就靠这一点）。

**新实现的 `@@matchAll`** 照 §22.2.7.3 + §22.2.9 写，三处细节有对应用例：

- `lastIndex` 在**创建时读一次**，`ToLength` 后写到克隆体上——之后改原 regexp 的
  `lastIndex` 不影响迭代（`this-lastindex-cached`）。
- `g`/`u`/`v` 从**强制转换后的 flags 字符串**解析，不去读克隆体的 `global`/`unicode`
  属性（`species-regexp-get-global-throws` 断言那个 getter 不许跑）。
- 空匹配按 `AdvanceStringIndex` 前进：默认一个**码元**，`u` 下一个**码点**。这条错了会让
  `[...str.matchAll(/(?:)/gu)]` 停在代理对中间（`u-advance-after-empty`）。

`%RegExpStringIteratorPrototype%` 一并补上：`next`、`@@iterator`、`@@toStringTag`
（后者是 `{writable:false, enumerable:false, configurable:true}`——`with_attributes`
把 `configurable` 绑在 `writable` 上，表达不了这个组合，新增了 `Property::configurable_only`）。
迭代器状态放在非枚举的 `_`-前缀属性里，`next` 校验的是**自有**属性，所以
`Object.create(iterator).next()` 是 `TypeError` 而不是偷偷用父对象的槽。
`unicodeSets` 的 getter 之前也缺，`flags` 改成逐个读属性之后必须补上，否则 `v` 会从
`flags` 里消失。

**实测**：全量 16330 → 16453（89.6% → 90.2%），**+123 修复 / 0 回归**。逐用例差分
（`test262-diff.py`）报的是集合差，不是总数差。

**这一族现在有门禁了。** 它能活这么久，是因为三个 runner 都恰好绕开它：test262 覆盖得到
但要好几分钟、且刻意不在 `check.sh` 里；`lang-diff.py` 跑的是上游 `tests/` 里的文件，没有
一个把**字符串**传给 `match`；Rust 单测则只覆盖「修 bug 的那个人当时想到的」。

新增 `scripts/regexp-dispatch.py`：28 条探针，进 `check.sh`，几秒钟。两条设计上的取舍值得记：

- **期望值不是手抄的。** 每条探针的答案是参考实现**自己的输出**，用 `--record` 录进脚本；
  有参考构建时每次运行都重新求一遍并比对，对不上就报 `harness:` 错。手写期望值是给 bug
  准备的第二个住处——`bench.sh` 的「记录值」读到文件里第一张表、于是对所有用例都通过，
  就是同一类事故（[`../handoff.md`](../handoff.md) §6.5 的教训：「一个永远绿的检查比没有检查更糟」）。
- **门禁本身被反向验证过。** 故意把 `matchAll:property-exists` 的记录改成 `undefined`，
  结果是红的（`exit=1`）；恢复后绿。一个没被反向验证过的断言，只是「跑起来了」而已。

它当场就抓到了本轮**唯一一个没被 test262 抓到**的 bug：`Symbol.match` 的 `ToString(result[0])`
走了 lossy 的 `String` 路径，于是 `"𠮷".match(/./g)` 的两个半代理对子都变成了 U+FFFD
（`charCodeAt` 是 `65533,65533` 而不是 `55362,57271`）。test262 里那几条只比 `length` 和
`===` 到字符串，看不出码元被换了内容。改走 `checked_to_wtf8` 之后全量 **+1 / -0**。

### 4.40 `@@replace` 自己扫描，`RegExpExec` 从未被调用（✅ 已修，+35 例）

上一节的 `@@matchAll` 修完，同一张表里的 `@@replace` 仍是全表最大的一块：
**70 条用例里 40 条失败**。根因和 `@@matchAll` 是同一个家族，但表现方式相反——
`@@matchAll` 是**属性不存在**（响亮失败），`@@replace` 是**属性在、行为错**（安静答错）：

```js
var r = /a/; r.exec = () => null;
"abc".replace(r, "X")      // 答案对（"abc"），但 exec 一次都没被调用
```

`symbol_replace` 用编译好的 matcher 直接扫描，于是三件事同时错：

| 症状 | 规范要求 |
|---|---|
| 用户的 `exec` 从不被调用 | §22.2.6.11 步 11.a 是 `RegExpExec(rx, S)`，它读 `exec` **属性** |
| `lastIndex` 从不写回 | 步 11.c.iii.2.c 对空匹配写 `Set(rx, "lastIndex", nextIndex)` |
| `global`/`unicode` 读编译时的 flags | 步 10 / 11.c 是 `Get(rx, "global")` / `Get(rx, "unicode")` |

重写后按规范的**字面步序**读属性，因为用例就在断言这个顺序：
`ToString(string)`(3) → 替换值的 `IsCallable`+`ToString`(5–7，所以坏的替换值在触碰正则任何
属性之前就抛) → `flags`(9) → `global`(10) → 仅全局分支读 `unicode`(11.c)。
最后一条是真语义而非优化：非全局正则配一个抛异常的 `unicode` getter **不该抛**。

顺带修掉两个同源错答案：

- **捕获来自 `LengthOfArrayLike`**，不是内部数组长度。手工 `exec` 返回的是普通对象，
  `array_length()` 答 `None`，于是所有捕获消失、该抛的 `toString` 也不抛了。
- **未参与的命名组展开成空串**，不是 `"undefined"`。`groups` 上属性**存在**但值是
  `undefined`，这是值判断不是存在判断；写错让 `"abcd"` 变成 `"undefinedcd"`。
  这两条是我在修完后跑全量差分才发现的（**-2 回归**），不是想出来的。

门禁 `scripts/regexp-dispatch.py` 从 28 条扩到 **49 条**（+21 条 `@@replace`），并新增
`GAPS` 机制：`@@split` 当时仍是**已知缺口**（27/44 失败）。**2026-12-03 它已修完，`GAPS` 现在是
空表**——见下一节。

### 4.42 一整批「属性根本不存在」，以及一个让它们显形的门禁（✅ 已修，+150 例）

这一批不是「修 bug」，是**把从来没有过的内建属性补上**，而它们能活到今天的原因值得单独记：
`scripts/host-gaps.py` 只对账 `std`/`os` 的导出面，**引擎自己的内建面从来没有跟参考比过**。
于是三个同形的缺口各自活过至少一个发布：

| 缺口 | 形态 | 后果 |
|---|---|---|
| `RegExp.prototype[Symbol.matchAll]`（§4.39） | 整个属性不存在 | `TypeError`，看着像调用方写错 |
| `Promise.allKeyed` / `allSettledKeyed` | 同上 | 89 条 test262 **被 runner 记成 skipped**，不进失败数 |
| `String.prototype.toLocaleLowerCase` | 同上 | 52 条 test262 变成 `undefined is not a function` |

新门禁 `scripts/builtin-surface.py`（进 `check.sh`）把它变成机械问题：枚举两边每个内建
对象的每个自有属性 + 描述符形状，diff。三部分：**从参考录的快照**（`--record`，不手抄）、
**`KNOWN`**（今天确实没有的，带理由，补上了不删就报 `STALE`）、**`EXCLUDED`**（宿主全局
与 M8.5 决定不做的 `Atomics`/`SharedArrayBuffer`，带理由）。它第一次跑就列出 48 条缺失 +
2 条描述符形状不同，其中 31 条这一批就补掉了。

**补的东西**（每条都跟参考对拍过，不看代码推断）：

| 补的 | test262 | 细节 |
|---|---|---|
| `Math` 的 8 个超越函数 | +42 | 全是 `ToNumber` + 一次 libm。200 条探针里**只有 `atanh(-0.5)` 差 1 ULP**（Rust 算 `0.5*ln((1+x)/(1-x))`，参考调平台 `atanh`）。规范说这些是 implementation-approximated —— **这句话后来在 CI 上被自己打了一次脸**，见本节末尾 |
| `String.prototype.toLocaleLowerCase/UpperCase` | +52 | 规范要求**locale-insensitive**，参数是被忽略的（`"I".toLocaleLowerCase("tr")` 是 `"i"`，参考也如此）。Final_Sigma 条件映射已经由 `toLowerCase` 处理 |
| `Map.prototype.getOrInsert/getOrInsertComputed` | +23 | 三个顺序各有一条用例：`IsCallable` 在查表**之前**、键先归一化再交给回调、回调自己 `set` 了同一个键要**重新扫描后原地覆盖**而不是追加 |
| `Error.isError` | +10 | `[[ErrorData]]` 与 `_class` 必须分开：构造器身上也有 `_class`（一个函数服务八个类靠它），所以 `Error.isError(Error)` 会误答 `true` |
| `Number.parseInt/parseFloat` | +2 | §21.1.2.13 要求是**同一个函数对象**（`===`），所以从 `Number` 上取来装到全局，而不是定义两遍 |
| 内建错误构造器的 `[[Prototype]]` | +? | `Object.getPrototypeOf(TypeError) === Error` 原本是 `false`（挂在 `Function.prototype` 上）。顺带 `AggregateError`/`SuppressedError` 也是 |
| `String.prototype` 自有 `length`、`trimLeft`/`trimRight`、13 个 Annex B HTML 方法 | 0 | 无 test262 覆盖，纯对齐面。`trimLeft` 是 `trimStart` 的**同一个函数对象**（`define_method` 默认会给两个不同对象，`===` 就假） |

两个顺手发现、**属于「答错而不报错」**的：

1. **集合的键不归一化 `-0`。** 查表早就是 `SameValueZero`，所以错的只有*存储*：
   `new Set([-0])` 迭代出 `-0`，`Object.is` 能看见。`getOrInsert` 的用例
   （`returns-value-normalized-zero-key.js`）把这条抓了出来。
2. **`Map.prototype.getOrInsert.call(new Set(), …)` 不抛。** `Set`/`Map` 在这里共用一套表示，
   所以 `RequireInternalSlot(M, [[MapData]])` 得显式查。这两条用例在方法存在**之前**是
   *空过*的——`undefined` 也抛 `TypeError`。这是「断言在缺失实现上恰好成立」的又一个实例。

#### 反向验证

门禁的三条通路都故意弄坏过一次：删一个 `KNOWN` 条目 → `FAIL`；声明一个其实存在的成员 →
`STALE`；删快照一行 → `harness:` 报快照与参考不一致。没被反向验证过的断言只是「跑起来了」
（`regexp-dispatch.py` 那次留下的判据）。

#### 一条被 CI 打回来的教训：不要给超越函数钉最后一位

这一批的 Rust 断言第一次写成了「与参考逐位相等」，而在 macOS 上测的参考输出拿去当期望值。
CI 的 `engine (ubuntu-latest)` 当场报 `Math.acosh(2)`：glibc 给 `1.3169578969248168`，
macOS 给 `…66`。**规范 §21.3.2 把这一族定为 implementation-approximated，一位之差完全
合规**，把它们钉死等于把测试绑在某一个 libm 上——正是同一节前面刚写过的那句话。

改法是分层：**在每个 libm 上都精确的值照旧精确断言**（`acosh(1)` 是 `0`、`cosh(0)` 是 `1`、
`atanh(±1)` 是 `±Infinity`），其余按**相对误差 1e-15**（这几个量级上约 4 ULP）。这个容差
是反向验证过的：把 `tanh` 换成 `tan` 会红，差 1 ULP 仍绿，差 1e-13 会红——**既能抓住写错
的公式，又不会因为平台换了个 libm 就红。**

`log1p`/`expm1` 同理：断言的不再是具体数字，而是「`log1p(1e-10)` 明显大于 0 且与 `1e-10`
相差不到 1e-20」——`log(1+x)` 那条错路会把参数先舍入成 1、答出精确的 0，这个断言抓得住。

#### 这一批**没有**做的，以及为什么

`KNOWN` 里还剩 17 条，全是有理由的：`Promise.allKeyed`（89 条跳过）、`Uint8Array` 的
base64/hex 一族（70 条跳过）、`JSON.rawJSON`（21 条跳过）属于**提案**，要读规范、工作量
另算；`Error.prototype.stack` 是访问器而我们是实例数据属性，动它要碰打印格式化；
`ArrayBuffer` 的 immutable 一族与 `Math.f16round` 是没进要求的提案；`Set.groupBy`、
`RegExp.prototype.compile` 是 Annex B。**「登记」与「不做」的区别是前者有理由并且会变红**，
这也是 `KNOWN` 存在的意义。

### 4.44 `json-parse-with-source`：一条 skip 里装着两个不同的缺口（✅ 已补，+25 例）

跳过表里那一条的理由写的是「**reviver 只被传两个参数**」——那不是「引擎没有这个功能」，
那是**一个 bug 的描述被登记成了功能缺口**。同一条 skip 同时盖住了两件不相干的事：

| 缺的 | 形态 |
|---|---|
| `JSON.rawJSON` / `JSON.isRawJSON` | 两个属性都不存在（接口级） |
| reviver 的第三个参数 `context.source` | 参数根本没传（**行为级**） |

前者是「没有」，后者是「答错」，而 skip 让两者都从分母里消失了 21 条。

#### `rawJSON`

`JSON.stringify(JSON.rawJSON("9007199254740993"))` 原样吐那串数字——这才是提案的用处：
JS 的 number 存不住它，字符串化会得到 `…992`。

三处容易做错：

* 参数必须是**恰好一个 JSON 原始值**。`"[1]"`、`"{}"`、`"1 2"` 都是 `SyntaxError`——
  「解析器认了」比规范弱，规范要的是**一个** primitive 节点。实现里复用真正的解析器，
  所以 `"1e"`、`"01"`、`"\u12"` 被拒绝的理由与 `JSON.parse` 一致。
* `Symbol` 走 `ToString` 抛 `TypeError`（不是 `SyntaxError`），顺序不能反。
* `[[IsRawJSON]]` 必须是**槽**而不是属性，否则 `JSON.isRawJSON({rawJSON: "1"})` 会说 true。

`stringify` 一侧：`toJSON` 与 replacer 都要**先**跑，rawJSON 只是最后的输出格式
（`JSON.stringify({toJSON: () => JSON.rawJSON(3)})` 是 `"3"`）。

#### `context.source`

只有**原始值**带 `source`，对象/数组的 context 没有这个属性；属性本身是
`CreateDataProperty` 的三真描述符；`source` 是**原文**——`1.0` 解析成 `1`，但 source 是 `"1.0"`。

记录只在有 reviver 时开启：没有 reviver 就没人能看见，而 `std.parseExtJSON` 也没有 reviver。
span 由解析器在**解析时**截取，不是事后重扫——重扫就得猜 `1.0` 和 `1` 哪个是原文。

#### 被这一批暴露出来的三个既有缺陷

1. **内部槽泄漏到 `Object.getOwnPropertySymbols`。** 为了让 source 表对脚本不可见，它被放进
   一个隐藏槽——而隐藏槽当时用的是**普通 symbol**，于是
   `Object.getOwnPropertySymbols(new Error("x"))` 列出两个引擎自己的记账符号，参考是 0 个。
   这不是 JSON 的问题，是 `internal_set` 的问题：现在用 `JsSymbol::hidden`
   （`private` 标记，`[[OwnPropertyKeys]]` 就按它过滤）。**顺手修掉了一个全引擎的可见泄漏。**
2. **`JSON.parse` 不对参数跑 `ToString`。** 用了不会失败的 `Value::to_js_string`，于是
   `JSON.parse({toString: () => '"s"'})` 是 `SyntaxError`（对象自己的拼法是
   `[object Object]`，没有解析器接受），`JSON.parse(Symbol())` 也不抛 `TypeError`。
3. **`JSON.parse` 比 RFC 8259 宽松。** 扫描是「字符类连续串」+ `f64::from_str`，而后者接受
   `01`、`1.`、`-01`。`JSON.parse("01")` 一直答 `1`。现在严格方言按 RFC 的 `number`
   产生式校验，扩展方言（`std.parseExtJSON`）保持宽松——它本来就要 `+1` 和 `.5`。

第 2、3 条是**自己的探针抓到的**，test262 没有用例覆盖它们；第 1 条是新代码撞出来的。
这三条正是「补一个提案顺手量了旁边」的典型收益。

#### 剩下的 26 条 JSON 失败不是这一批的

`reviver-array-{define-prop,delete,length-*}-err` 四条依赖 reviver 内部的
`Array.prototype` 覆写时序，`stringify/replacer-array-*` 四条依赖 replacer 数组的元素读取
顺序，都还在。

### 4.43 两个「被 skip 认成缺功能」的提案（✅ 已补，+100 例）

`skip` 表里挂着 `await-dictionary` 与 `uint8array-base64` 两条，理由写的是「引擎完全没这
功能」。实际缺的是**方法**，不是提案：

| 跳过理由 | 真实情况 |
|---|---|
| `await-dictionary`：`using`/`await using` 没编译 | **早就编译了**（v0.14 起）；缺的是 `Promise.allKeyed`/`allSettledKeyed` |
| `uint8array-base64`：四个方法全是 `undefined` | 确实缺，但那是六个方法、70 条用例，而 `skip` 让它们不计入分母 |

**这是 `skip` 表最坏的一种用法**：一条写着「没有这个功能」的跳过，会把它盖住的缺失从
通过率里彻底删掉。89 + 70 = 159 条用例，报出来的是「跳过」，读起来像「与本题无关」。
判据也写在这里备用：**跳过的理由必须回答「本引擎缺什么原语」，不能回答「本引擎缺这个
接口」**——后者就该是红色的失败。

#### `Promise.allKeyed` / `allSettledKeyed`

输入是**对象**而不是 iterable，结果是一个 null 原型的普通对象。四件事各自有用例：

* 只有自有**可枚举**键算数，且 `[[GetOwnProperty]]` 在 `Get` **之前**走一遍
  （`getownproperty-not-enumerable`、`get-value-not-called-for-non-enumerable`）；
* 键的顺序是输入顺序，不是 settle 顺序（`key-order-preserved`）；
* `Promise.allKeyed.call(eval)` 同步 `TypeError`（capability 先建），而参数不是对象是
  **reject**（`ctx-non-ctor` vs `arg-not-object-reject`）；
* 结果对象是 `OrdinaryObjectCreate(null)` + `CreateDataPropertyOrThrow`。

#### 被它遮住的三处错答案（比提案本身值钱）

补 `allKeyed` 时这三条才显形，各自都影响**既有**的 `all`/`allSettled`/`any`/`race`：

1. **`remainingElementsCount` 少一个基数。** 参考从 **1** 起（那个 1 是「循环还在跑」的
   标记，循环末尾才减掉），每个元素 attach 前 +1；本引擎从 0 起、按 `index+1` 赋值。
   只有「`then` 同步回调」才显形：自定义构造器的 `resolve` 返回的 thenable 可以立刻
   `onFulfilled`，第一个元素 settle 就把计数压到 0，**用部分结果提前 resolve**。
   `all/resolve-before-loop-exit.js` 一直是红的，这一批连带 `allSettled`/`any`/`race`
   各一条同形用例一起转绿。修好之后「元素 i attach 前计数是几」不再能由 i 算出来，
   所以有了 `bump_remaining`。
2. **`any` 全部同步拒绝时 `AggregateError.errors` 是空的。** 那条路径原本只被「空迭代」
   走到，写的是 `Vec::new()`；计数修好后同步路径也到这里，
   `any/call-reject-element-after-return.js` 当场报 `errorArray` 是 `undefined`。
3. **`NewPromiseCapability` 的 executor `length` 是 1，规范是 2。** 只有自定义构造器
   能看见，且只有 `allKeyed/ctx-ctor-constructed.js` 断言了它。

#### `Uint8Array` 的 base64/hex 六件套

手写了一个状态机而不是调库（`quickjs-pure` 的依赖闭包必须为空，NFR-7），因为
`setFromBase64` 的 `{read, written}` 与「出错前写进去的字节要留下」都是**循环的性质**，
不是某个库函数的返回值的性质：

| 细节 | 错法 | 后果 |
|---|---|---|
| 容量检查在**提交这一位之前**（`remaining==1 && seen==2`、`remaining==2 && seen==3`） | 交给循环末尾判 | 会写半个量子，`target-size` 的 `read` 差 1 |
| `lastChunkHandling` 三档 | 只做 loose | `stop-before-partial` 与 `strict` 各 5 条用例 |
| 空目标 `max_len == 0` 时 `read` 是 0 | 用 `src_len` | `trailing-garbage-empty` |
| hex 的**奇数长度**先报错、一个字节都不写 | 逐字节循环里才发现 | `throws-when-string-length-is-odd` 检查目标没被动过 |
| options 读完才查 detached | 先查 | `toBase64/detached-buffer` 用 getter 在中间 detach，`getter` 还应恰好跑 1 次 |

`alphabet`/`lastChunkHandling` 都要**原始字符串**：`Object("base64")` 是 `TypeError`，
且它的 `toString` 一次都不许被调用（`option-coercion` 数了次数）。

#### 一条被正确删掉的「通过」

加 `immutable-arraybuffer` 到跳过表之后，`ArrayBuffer/prototype/sliceToImmutable/
this-is-not-detached.js` 从 `PASS` 变成 `SKIP`，差分报 **−1**。查过：那条测试在方法
**不存在**时也是通过的——`detached.sliceToImmutable(...)` 是
`undefined is not a function`，抛的正是 `TypeError`，而 `assert.compareArray(calls, [])`
也成立。**它一直是空过的**，`skip` 只是把这个空过收走了。这和 §4.42 里那两个
`getOrInsert` 用例是同一个形态，值得记成一条通用判据：**「断言某些东西会抛」的用例，
在被测功能缺失时几乎总是空过**。

### 4.41 `@@split` 也是自己扫描，且 `newTarget` 传错了（✅ 已修，+34 例）

上一节登记的最后一个 `Symbol.*` 缺口。根因与 `@@replace` 同源：`symbol_split` 直接用编译好的
matcher 扫描，从不克隆、也从不调用 `RegExpExec`。规范 §22.2.6.14 要求先用
`SpeciesConstructor` 造一个 sticky 克隆，再对这个克隆逐次 `RegExpExec`：

```js
var r = /a/; r.exec = () => null;
"abc".split(r)             // ["abc"]，且 exec 至少被调用一次
```

按参考 `js_regexp_Symbol_split` 的字面步序重写。三处容易写错、且各自都有用例：

| 细节 | 错法 | 后果 |
|---|---|---|
| `limit` 是 `ToUint32` | 当成「负数归零」 | `split(re, -1)` 应保留全部（`ToUint32(-1)` = 4294967295），`split(re, 2**32)` 才是空数组——两个方向都反 |
| 克隆的 `flags` 要补 `y` | 直接用 `flags` | 克隆不 sticky，非 `g` 模式从任意位置匹配，切片边界全错 |
| 扫描位置回到 `p`（上一个匹配的末尾），不是 `e` | `q = e` | 空匹配情况下死循环或漏片 |

**还有一个只有在探针被设计成能看见时才暴露的 bug**：`Construct(C, ...)` 的 `newTarget` 我一开始
传的是 `%RegExp%`（照抄了 `@@matchAll` 的写法），于是克隆永远是一个普通 `RegExp`——子类原型上的
`exec` 根本走不到。讽刺的是**结果看起来是对的**：内置 matcher 照样把 `"abc"` 切成 `["a","c"]`。
两个探针因此先写成「观察 receiver 上的 `exec`」（那个本来就不会被复制，观测不到任何东西），
改成观察**子类原型上**的 `exec` 后它立刻变红：

```
split:lastindex-is-written-through-the-clone: want '["a","c"]|0,1,2', got '["a","c"]|'
```

拿它做反向验证（把 `newTarget` 改回 `%RegExp%`）确认探针确实会红——没被反向验证过的断言只是
「跑起来了」，这条经验是 v0.14.1 记下的，这次又救了一次。

顺带挖出**同族第二个 bug**：`flags` 是 Symbol 时应当抛 `TypeError`（`ToString(Symbol)`），
但 `Interp::to_js_string` 对 Symbol 走的是「描述性字符串」而不是抛错，于是答案取决于是谁在读：

| 方法 | 修前 | 参考 |
|---|---|---|
| `@@split` / `@@matchAll` | `SyntaxError`（把 `"Symbol(split)"` 当 flags 去编译） | `TypeError` |
| `@@match` / `@@replace` | **不抛**（`"Symbol(split)"` 里含 `g`？不含，于是安静走错分支） | `TypeError` |

7 处 `ToString(Get(rx, "flags"))` 全部换成 `Interp::checked_to_string`（它本来就是为这件事写的）。

**结果**：`Symbol.split` 一族 **44/44 通过**（剩 2 条 SKIP 是 runner 缺 `$262.createRealm`，
与实现无关）；全量 test262 **+34 / -0**，90.4% → 90.6%。门禁探针 49 → **53**，`GAPS` 清空。
探针数不只是加，是**换掉了两条看不见东西的**——一条坏的探针和一个没有探针的角落一样安静。

**同族还剩一个**：`@@search` 也是用 `exec_on` 而非 `RegExpExec`，普通对象当接收者会抛
`method called on a non-RegExp`（参考返回 `-1`），该族 11/25 失败。它不在本轮范围内，登记在此。

### 仍然是缺口的

- **分配失败应走 `Error::OutOfMemory`**，而不是让 Rust 的分配器 abort。
  没有 `set_error_hook` 式的兜底，任何 OOM 都会变成核心转储。这需要把
  `Vec` 的分配点收进一个可控的分配器，属于跨模块改动。
- **稠密数组仍有一个 O(index) 的存储代价。** 4.22 把 `length` 解耦之后，
  `a.length = 2**32-1` 是 O(1)，但 `a[2**32-2] = 1` 仍然要真的填出 68 GB 的空洞——
  参考实现用哈希表，所以那里也是 O(1)。现在至少不会拖垮整机：越过
  `ARRAY_ELEMENT_LIMIT`（`2^26`）的 `array_set` 返回 `false`，由调用方转成 `RangeError`。
  少数「在 `2^32` 附近存一个元素」的用例仍会失败，这是已登记的表示层缺口，
  不是静默错答案。

### 4.45 TypedArray 的整数索引根本不是属性，而我们把它们当成了属性（✅ 已修，+233 例）

这一节是「按失败信息聚类」的产物。1329 条失败按签名归堆，最大的一堆是
**`TypedArrayConstructors/internals/` 六个子目录**：`DefineOwnProperty`、`GetOwnProperty`、
`Set`、`Delete`、`Get`、`HasProperty`。它们测的是同一件事——§10.4.5 的
**integer-indexed exotic object** 六个内部方法——而这六个方法在引擎里**一条都没有**。

具体表现是**所有索引操作都掉进了普通路径**：索引被当作属性表里的键，于是

```js
var a = new Float64Array([42, 42]);
Reflect.defineProperty(a, "0", {get(){ return 1; }});  // 装上了访问器（应为 false）
a["-0"] = 1;                                           // 造出一个叫 "-0" 的属性
delete a[0];                                           // 真去删了属性表（应为 false）
"1.5" in a;                                            // 走原型链（应为 false）
Object.getOwnPropertyDescriptor(a, "0");               // undefined
```

关键认识：**一个 typed array 的索引不是属性**，它是缓冲区里的字节。`[[GetOwnProperty]]`
当场合成描述符，而合成的那个描述符的形状是**固定**的——可写、可枚举、可配置——所以
`[[DefineOwnProperty]]` 只能改值，任何别的描述符都得拒绝。把它当属性表处理，就要为每个索引
维护一份永远不会被读到的 Property，而且形状还随时可能和缓冲区不一致。

#### 一个谓词，四个调用点

`IsValidIntegerIndex(O, index)` 是这六个方法的公共判据，抽成
`typed_array_index_is_valid`：

```rust
numeric.is_finite()
    && numeric.fract() == 0.0
    && !(numeric == 0.0 && numeric.is_sign_negative())
    && numeric >= 0.0
    && length > numeric as usize
```

`-0` 的**符号**判断不是洁癖：`-0.0 == 0.0` 且 `-0.0.fract() == 0.0`，少这一条，
`a["-0"]` 就会读写 0 号元素。test262 对 `-0` 的读、写、`in`、`delete`、`defineProperty`
**各有一条用例**，就是防这个。

而键的判据是 `CanonicalNumericIndexString` 而不是 `array_index`。区别是**整族用例的分界**：
`"-1"`、`"1.5"`、`"-0"` 都不是「非数字键」，它们是**数字键但无效**，所以 §10.4.5 直接作答，
**原型链根本不查**。用 `array_index`（只认十进制无符号整数）判断会让它们落到普通查找，
于是 `Object.defineProperty(TypedArray.prototype, "-1", {get(){throw 1}})` 会在
`a["-1"]` 上跑起来——`Get/key-is-out-of-bounds` 装的正是这个陷阱。

#### `[[Set]]` 揭示的两个真 bug

`Set/` 那一半的失败不是「索引语义不对」，而是**赋值协议本身错了**，而且两处都在普通路径上：

1. **`OrdinarySet` 的第 2 步是派发，不是查找。** 旧代码自己沿原型链找一遍再套用结果，
   对普通原型等价，对 exotic 原型完全不是一回事。`var p = new Uint8Array(1); var o =
   Object.create(p); o[0] = v` 必须问**那个 view** 要存 0 号，而 view 答「receiver 不是我，
   不是我的事」并且不碰缓冲区。旧代码找不到属性，于是给 `o` 建了 `o[0]`——值没被转换，
   `o[0]` 是原始对象。这正是 `key-is-valid-index-prototype-chain-set` 和
   `key-is-canonical-invalid-index-prototype-chain-set` 断言的东西。
   连带修的是 §10.1.9 第 3 步：创建发生在 **Receiver** 上，不是 `O` 上。
2. **`Reflect.set` 的返回值被丢掉。** `Reflect.set(sample, "foo", 42)` 对只读属性答 `true`。
   `[[Set]]` 与赋值语句的唯一区别就在这里——它**报告**成功与否——而实现里
   `set_property_with_key_receiver` 的 `bool` 被 `Ok(Value::Bool(true))` 覆盖掉了。

`IntegerIndexedElementSet` 的顺序也踩过一次：先查索引再转换 **和** 先转换再查索引都错，
正确答案是「转换，然后查，无效则静默不存」。`Set/tonumber-value-throws` 往 `a["1.1"]`、
`a["-0"]`、`a["-1"]` 写对象，要求 `valueOf` **跑起来并抛出**；而
`resized-out-of-bounds-to-in-bounds-index` 要求 `valueOf` 把缓冲区改回范围内之后**存进去**。
两者都只有「先转换」才同时成立。

#### 顺带撞出来的三条

- **`Object.getOwnPropertyDescriptor(ta, "0")` 答 `undefined`**（`ordinary_own_property`
  没有 typed array 分支）。`key-is-numericindex` 的副作用检查就卡在这。
- **代理没有 `set` 陷阱时写到了代理自己身上。** `object_define_own_property` 在
  `proxy_define_property` 返回 `None` 时继续走普通路径，于属性被定义在代理对象上，
  target 从未见过它。§10.5.4 说没有陷阱就转给 `target.[[DefineOwnProperty]]`。
- **`a.length = 4294967297` 不抛 `RangeError`。** 普通赋值路径只查了「有限且非负」，
  然后截断，于是造出一个数组装不下的长度。`Array/length/S15.4.5.1_A1.1_T1` 六条一起挂。
  同一处还发现 `new Number(6)` 因为 `to_number` 跳过 `ToPrimitive` 而变 `NaN`
  （`S15.4.5.2_A3_T2`）。

**实测**：17000 → **17233/18357（92.6% → 93.9%）**，逐用例 **+233 / −0**。六个子目录
现在全部 100%：

| 子目录 | 之前 | 之后 |
|---|---|---|
| `DefineOwnProperty` | 30/52 | **52/52** |
| `GetOwnProperty` | 20/22 | **22/22** |
| `Set` | 25/51 | **51/51** |
| `Delete` | 21/33 | **33/33** |
| `Get` | 18/24 | **24/24** |
| `HasProperty` | 24/30 | **30/30** |

分母仍是 18357：这一批没有动跳过表。88 条来自 `internals/`，其余 145 条是同一批根因在
别处的投影（`String/prototype` 52、`Array/prototype` 34、`Function/prototype` 27、
`Proxy/set` 9、`Array/length` 6、`Reflect/set` 5、`Object/defineProperty` 3 …）。

### 4.46 `Object.freeze` 不是 `SetIntegrityLevel`，`%ThrowTypeError%` 只有一个入口（✅ 已修，+51 例）

上一节修完 typed array，按失败签名继续往下走，第一条是
`TypeError: cannot read property 'get' of undefined` × 13 —— 全部来自
`test/built-ins/ThrowTypeError/`。

#### 一个"读不到"背后是两个缺失的内建

那 13 条用例都用同一行找到被测对象：

```js
var ThrowTypeError = Object.getOwnPropertyDescriptor(function() {
  "use strict";
  return arguments;
}(), "callee").get;
```

这是规范里**唯一**的入口（§10.4.4.6：严格模式的 arguments 对象有一个 `callee`
访问器，getter/setter 都是 `%ThrowTypeError%`）。引擎里严格模式的 arguments 干脆没有
`callee`——注释还写着"这个毒丸在本引擎里不可达，因为 `arguments.callee` 是编译期错误"。
那句话对**语法**成立，对**反射**不成立。

补上之后暴露出第二层：`%ThrowTypeError%` 本身必须是一个**冻结**函数，`length` 和
`name` 都是 `{writable:false, enumerable:false, configurable:false}`，而 `new_native`
装的是可配置的 `name_or_length`。`ThrowTypeError/{length,name,frozen,extensible}` 四条测的
正是这个。加了 `Property::frozen`，并把那个对象存进 `Realm`（§10.2.4 要求每 realm 一个，
`Function.prototype.caller` 和 `arguments.callee` 必须拿到**同一个**）。

#### `Object.freeze` 三处都不是规范的动作

`17/53` 之后查出来它根本没用 `SetIntegrityLevel`，手写的版本三条都错：

| 规范 | 手写版 | 后果 |
|---|---|---|
| 先 `[[PreventExtensions]]` | 直接 `set_extensible(false)` | 代理的 `preventExtensions` 陷阱不跑（`abrupt-completion`） |
| 再 `[[OwnPropertyKeys]]` | `own_keys()` 读属性表 | 代理的 `ownKeys` 陷阱不跑，symbol 键也漏（`proxy-no-ownkeys-returned-keys-order`） |
| 逐键 `[[DefineOwnProperty]]` | `define_key` 直接改表 | 代理的 `defineProperty` 陷阱不跑；数组元素描述符不变（`15.2.3.9-2-a-14`） |

`own_keys()` 只返回**字符串**键这一点尤其贵：`Object.freeze(o); o[sym] = 2` 存进去了 2，
因为 symbol 键换完还是 writable + configurable。`freeze`/`seal`/`isFrozen`/`isSealed`
四个函数全都用了它，于是一个 bug 是四个。

`SetIntegrityLevel` 还要求描述符是**部分**的：`{ [[Configurable]]: false }`，`Frozen` 时加
`{ [[Writable]]: false }` 且只对数据属性加。`proxy-with-defineProperty-handler` 断言陷阱收到的
`descriptor.value === undefined`，所以传整份属性（含继承来的 `value`/`enumerable`）是错的。
`Property` 表达不了"字段缺席"，加了 `descriptor_fields: Option<DescriptorFields>`——
`None` 是"全都在"，只有这一个调用者用 `Some`。

#### `isFrozen(null)` 是 `true`

两条独立的小错，都在这一个函数里：

- 非对象一律冻结（含 `null`），代码把 `null` 排除了（`15.2.3.12-1-2`）。
- `§7.3.14 step 2.b` 对每个自有键查 `[[GetOwnProperty]]`，而 `own_keys()` 读的是属性表——
  数组的 `length` 和元素不在表里，所以 `Object.isFrozen(frozenFunction)` 永远 `false`
  （函数有一份不可写的 `prototype`，同样不在表里）。`ThrowTypeError/frozen` 才让人发现。

#### `Reflect.defineProperty` 把 symbol 键折成了字符串

`Object.freeze` 修好之后仍有一条 symbol 用例失败，追下去是：

```rust
if !object.is_extensible() && !object.has_own(&arg(args, 1).to_js_string())
```

`to_js_string()` 对 symbol 得到 `"Symbol()"`，于是 symbol 键属性读成"不存在"，每个
不可扩展对象上的定义都答 `false`——这正好是 `SetIntegrityLevel` 的第二步。改成先
`property_key()`，`Reflect/defineProperty` 与 `Object/freeze` 一起好。

#### 顺手：`Array` 的四个方法把物种创建挪后了

`concat`/`flat`/`flatMap`/`slice` 的失败签名是"调用顺序不对"：

- `concat` 先收集元素、最后才 `ArraySpeciesCreate`。规范是**先**建结果、再逐项
  `@@isConcatSpreadable`、再 `CreateDataPropertyOrThrow` 落盘——`is-concat-spreadable-get-order`
  装了两个 getter 断言顺序是 `["constructor", "isConcatSpreadable"]`。重写成增量写入，
  顺带发现 `concat` 对数组 receiver 也**必须**读 `@@isConcatSpreadable`（原本短路了）。
- `flat` 同理（`proxy-access-count`）。
- `ArraySpeciesCreate` 把非对象、非 `undefined` 的 `constructor` 当"默认"：`[].constructor =
  null; [].flat()` 答 `[]`，规范是 `TypeError`（§23.1.3.1.1 step 5）。一条改好，`concat`/
  `flat`/`flatMap`/`filter` 各修一条。
- `slice(0, {valueOf(){return 3}})` 返回空数组：`end` 走的是 `Value::to_number`，对对象
  直接答 `NaN`，`ToPrimitive` 从没跑。`receiver_copy` 读 `{length: new Number(9)}` 是同一个错。
- `splice` 对非数组 receiver 用 `array_set_length`，改不动普通对象的 `length`
  （`{0:0,1:1,length:2}.splice(-2,-1,2,3)` 停在 `length === 2`）。

### 4.47 `Set` 的七个 set-like 方法：「大小决定分支」和「实时重读接收者」（✅ 已修，+31 例）

`Set/prototype` 的七个方法（`intersection`/`union`/`difference`/
`symmetricDifference`/`isSubsetOf`/`isSupersetOf`/`isDisjointFrom`）此前是 31 条失败，
而且失败签名看起来毫不相干（"should not call `keys`"、"结果顺序不对"、
"`has` 不该被调用"）。它们其实是同一个结构的两个侧面。

#### 一、`size` 比较决定**可观察**的分支

这些方法的规范不是"写一个循环"，而是 `this.size` 与 `other.size` 的大小关系决定走哪条路：

| 方法 | `this.size ≤ other.size` | `this.size > other.size` |
|---|---|---|
| `intersection` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，留下接收者持有的 |
| `difference` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，从副本里**删**命中的 |
| `isDisjointFrom` | 遍历接收者，问 `other.has` | 迭代 `other.keys()`，查接收者 |

两条路不只是快慢差别：一条**从不调用** `other.keys()`，另一条**从不调用**
`other.has`。所以 `set-like-array` 让 `keys` 抛异常、`difference/set-like-class-mutation`
让 `has` 抛异常，都是在断言"你走错了分支"。原来的实现一律走 `has` 循环，六条用例因此全红。

#### 二、接收者必须**实时**重读

`GetSetRecord(other)` 读 `size`/`has`/`keys`，而这些可以是 getter，可以改 `this`。
规范先读 record、**再**重读 `this` 的条目，之后每一步再查一次：

* 顺序反过来（先读 `this`）→ `union` 从过期快照作答；
* 快照 `this` 的条目再循环 → `symmetricDifference` 丢掉 `next` 里才出现的键；
* 查一次不复查 → `isDisjointFrom` 会把 `has` 刚删掉的键再问一次，
  `isSubsetOf` 则会漏掉"`has` 删了它，所以不该再问"这条规则。

`set-like-class-mutation` 七个方法各一份，全都在验证这一点。

#### 三、`symmetricDifference` 的形状和直觉相反

不是"两个差集的并集"，而是：

```text
1. 用接收者的条目做初始结果（保持接收者顺序）
2. 对 other.keys() 的每个 key：
     接收者此刻持有它 → 从结果里删掉
     否则             → 追加
```

`add-not-called`/`delete-not-called` 还额外要求不能用 `Set.prototype.add`/`delete` 做这件事。

**另外两处**：`Set.add(-0)` 存的是 `-0`（构造器走 `set_entry`→`normalize_key` 归一成 `+0`，
`add` 忘了调用它）；`GetSetRecord` 不校验 `size` 是 `NaN` 或负数。

**实测**：七个方法 186 条用例现在全部 100%，逐用例 **+31 / −0**。

### 4.48 `Iterator` helper：两条"关闭"规则方向相反（✅ 已修，+28 例）

`Iterator/prototype/{take,drop,chunks,windows}` 的失败签名有三个，全都是规范里
**方向相反**的两条关闭规则。

#### 一、`next` 里的异常：来自回调要转发 `return`，来自源不转发

迭代器 helper 的实体是 generator。所以：

* **回调抛错**（mapper/predicate）→ `IteratorClose` 跑，源的 `return` 调用一次
  （`map/mapper-throws` 断言 `returnCalls === 1`）；
* **源的 `next` 抛错** → 异常穿过 generator 的完成流程，helper 就此完成，
  之后 `return()` 是**完成态 generator 的 no-op**，不再转发
  （`take/completed-after-abrupt-completion` 断言 `retCalls === 0`）。

一个 `DONE` 标志没法同时表达这两件事——第一版把两者都当"已完成"，`return` 不转发，
于是 `mapper-throws` 系列 6 条回归；第二版都转发，`completed-after-abrupt-completion`
系列失败。最终由 `step_source`（源抛错时置 `DONE`）和 `helper_next`（回调抛错时调
`close_helper`）分工，两者互斥。

#### 二、`ToIntegerOrInfinity` 在这里不是 `ToIntegerOrInfinity`

`take`/`drop`/`chunks`/`windows` 的计数参数，规范要求的检查是
**`ToNumber` → 截断 → `>= 0` 且 `≤ 2^53 - 1`**，而不是 `ToIntegerOrInfinity` 之后的范围检查。
差别在三个值上，`limit-rangeerror` 逐一列出：

| 输入 | `ToIntegerOrInfinity` | 规范要求 |
|---|---|---|
| `NaN` | `0`（于是接受） | **`RangeError`** |
| `undefined` | `NaN` → `0`（接受） | **`RangeError`** |
| `Infinity` | `+∞` | **接受**（表示无上限） |

所以 `is_nan()` 必须单独判，而且上界只对**有限**值生效。

#### 三、helper 是 generator，所以重入是 `TypeError`

源 `next` 里再调 helper 自己的 `next`——`throws-typeerror-when-generator-is-running`
对每个 helper 都测一遍。加了 `RUNNING` 标志。

### 4.49 `v` 模式从"当 `u` 用"到真有早期错误（✅ 已修，+49 例）

`RegExp/prototype/unicodeSets` 29 条失败，其中 26 条是 `breaking-change-from-u-to-v-NN.js`，
每个文件一行：`/[(]/v`、`/[)]/v`、`/[&&]/v`……全部 `$DONOTEVALUATE()` + 期望 **parse 期**
`SyntaxError`。

#### 两条独立的规则，之前一条都没有

`v` 模式此前只是"`unicode = true` 的别名"，字符类用的是 `u` 的语法。而 `v` 的类语法有两组
必须转义/禁止的形状：

| 规则 | 内容 | 用例 |
|---|---|---|
| `ClassSetSyntaxCharacter` | `( ) { } / \|` 在类内**必须转义**（`[` 和 `-` 另有含义） | 01–08 |
| `ClassSetReservedDoublePunctuator` | 保留标点的**双写**是未来运算符占位，必须报错 | 09–28 |

第二个集合容易被想错：`[^^]` 是合法的，但那是因为它是「取反 + 一个 `^`」。真正的探针是
`[a^^]`，它必须报错。用 oracle 穷举确认后集合是
`! % * + , . : ; < = > ? @ \` ~ # $ ^`——**不含** `&`（`&&` 已是运算符）、`-`（`--` 同理）、
`_`（不是标点）。`[&]` 合法而 `[&&]` 非法，因为单独的 `&` 是普通成员。

#### `RegExp.prototype` 不是 RegExp，所有访问器都要特判

`this-val-regexp-prototype` 要求 `get unicodeSets.call(RegExp.prototype)` 答 `undefined`。
查下去发现**十个**访问器全错：flag getter 一律 `TypeError`，`source` 也 `TypeError`，
`flags` 连带错误。§22.2.6 的每一条都有一个前置步骤——`RegExp.prototype` 没有
`[[OriginalSource]]`/`[[OriginalFlags]]`，所以答"无模式"值而不是抛：

- flag getter → `undefined`
- `source` → `"(?:)"`
- `flags` → `""`（它逐项读那些 getter，因此自动修好）

顺带发现 getter 的 `name` 少了 `get ` 前缀（`name.js` 断言 `"get unicodeSets"`）。

#### `source` 要转义，`u` 模式要合并代理对

`EscapeRegExpPattern`（§22.2.6.13）只转义三个字符：`/` → `\/`、换行 → `\n`、回车 → `\r`。
其余**原样输出**，非 ASCII 也是。我们之前直接回显原串，于是 `new RegExp('/').source`
给出 `"/"`，`eval('/' + source + '/')` 就解析坏了。

`source/value-u` 是另一层：`/\ud834\udf06/u` 的两个 `\uXXXX` 转义是**一个码点** U+1D306，
解析时要合并（源文本保留两个转义，节点里是合并后的 `char`）。

#### `exec` 的 `lastIndex` 是 `ToLength`，不是范围检查

`lastIndex = undefined` 在全局 regexp 上此前返回 `null`：`to_js_number(undefined)` 是 `NaN`，
而代码把「非有限」一律当越界。规范是 `ToLength`，它**钳位**而不拒绝：`NaN` → 0、
负数 → 0、小数截断，只有 `+Infinity` 才是"越界"。

### 4.50 `splice`/`reverse`/`toReversed` 的三个「顺序」错误（✅ 已修，+7 例）

`Array/prototype` 的剩余失败里，最大的三条都不是算错值，而是**动作顺序**。

#### `splice` 的三个阶段必须按序

§23.1.3.29 是 `Set` 元素 → `Delete` 尾部多余索引 → `Set length`，而我们写成了
"先设 length、再写元素"。于是缩短的 `splice` 留下了旧尾巴：

```js
var obj = {0:0,1:1,2:2,3:3}; obj.length = 4;
obj.splice(0, 3, 4, 5);   // length 变 3，但 obj[3] 还是 3
```

先设 length 之后，第 2 步根本无从观察——`length` 已经把它隐藏了。

#### `reverse`/`splice` 读元素必须走 `Get`

`padded_elements` 读的是密集元素向量，不查原型链。而这三个方法在规范里是通用的，
每一步都是 `HasProperty` + `Get`：

```js
Array.prototype[1] = 1;
var x = [0]; x.length = 2; x.reverse();   // x[0] 必须是 1
```

读向量答 `undefined` 并留下一个洞。

#### `toReversed` 是**降序**读、**升序**写，而且 `ArrayCreate` 在最前

§23.1.3.34 里 `k` 从 `len-1` 降到 0，写到 `len-k-1`。所以 `a[2]` 的 getter 先跑，
`result[0]` 先写。原来升序读再反转向量，值对了顺序错了（`get-descending-order`），
也把接收者快照了（`length-decreased-while-iterating` 的 getter 会中途缩短数组）。

而 `ArrayCreate(len)` 在**读任何索引之前**，所以超长 `length` 是 `RangeError` 且那些
会抛异常的 getter 一次都不跑。

**实测**：`splice` 65/79 → **69/79**，`reverse` 13/18 → **15/18**，`toReversed` 15/17 → **17/17**，
逐用例 **+7 / −0**。

**实测**：`RegExp/prototype` 64 → **16**，`unicodeSets` 8/37 → **35/37**，`exec` 69/77 → **75/77**，
逐用例 **+56 / −0**。

**实测**：`take` 27/35 → **33/35**，`drop` 30/36 → **36/36**，`chunks` 35/40 → **38/40**，
`windows` 34/42 → **37/42**，`flatMap`/`map`/`filter` 各 +1～2，逐用例 **+28 / −0**。

**实测**：17233 → **17284/18357（93.9% → 94.2%）**，逐用例 **+51 / −0**。
`ThrowTypeError` 13/13、`Object/seal` 93/93、`Object/isFrozen` 59/59、
`Object/isSealed` 33/33、`Object/preventExtensions` 40/40。

### 4.51 代理的「穿透」：`target.[[X]]` 是内部方法，不是属性表（✅ 已修，+58 例）

`Proxy` 目录 **230/274 → 274/274**，逐用例 **+58 / −0**（全量 17472 → 17530）。

这一批的失败看着分散（`trap-is-{missing,null,undefined}-target-is-proxy`、`targetdesc-*`、
`resultdesc-*`、`set/trap-is-missing-receiver-multiple-calls`……），其实是同一个错误：
**没有 trap 时，规范说 `target.[[X]](…)`，我们做成了读 target 的属性表。**

代理对象自己的属性表是**空的**（属性在 target 上），所以"读表"这个动作对 proxy target
永远答 `undefined`，而所有基于它的不变量检查也就全部空转。同一条规则在九个内部方法里各错
一次：

| 内部方法 | 原来 | 现在 |
|---|---|---|
| `[[GetOwnProperty]]` | `ordinary_own_property(target)` | `object_get_own_property` |
| `[[GetPrototypeOf]]` | `target.proto()`（proxy 的 proto 恒为 `None`） | `object_prototype_of` |
| `[[SetPrototypeOf]]` | `target.set_proto(…)` | `object_set_prototype_of` |
| `[[IsExtensible]]` | `target.is_extensible()` | `object_is_extensible` |
| `[[PreventExtensions]]` | `target.set_extensible(false)` | `object_prevent_extensions` |
| `[[DefineOwnProperty]]` 的不变量 | `ordinary_own_property` | `object_get_own_property` |
| `[[Delete]]` / `[[HasProperty]]` 的不变量 | 同上 | 同上 |
| `[[OwnPropertyKeys]]` 的不变量 | `target.property_entries()` | `object_own_property_keys` |

顺带把 `is_fixed_property` 从自由函数改成方法（它要 `[[GetOwnProperty]]` 而不是表）。

#### 三处「属性表读」在 schema 之外

同一类错误在其它地方各露了一次头，每处都是一批失败：

* `Object.prototype.propertyIsEnumerable` 读表 → 经代理的每个属性都答 `false`。
  `verifyProperty` 用它交叉验证 `enumerable`，所以 **整个**
  `Proxy/getOwnPropertyDescriptor/trap-is-*` 家族都在"描述符明明是对的"上翻红。
* `get_property_key_for` 的原型链回退用静态 `lookup_key`，它顺着 `proto()` 走并在代理处
  直接停下。于是 `Object.create(proxy)` 之后的**每一次读**都答 `undefined`。
  修法是新的 `walk_get`：每一环都是真正的 `[[Get]]`（代理答自己的、host class 答自己的、
  普通对象答 `[[GetOwnProperty]]`），并且**报告给 receiver**。
* `fast_array_set`（`a[i] = v` 的内联快路径）在 `i` 是**洞**时直接写向量。洞不是自有属性，
  `[[Set]]` 必须交给原型链 —— `new Array(1)` 配代理原型时 `set` trap 一次都不跑。

#### `[[DefineOwnProperty]]` 的五个不变量

§10.5.4 的关键是「Desc **has** [[Writable]]」：`{writable: false}` 与省略 `writable` 是同一个
`Property`，被当成一样就放过了四个用例。所以 `DescriptorFields` 学会了两件事：

1. 值**是否被指名**（`value`/`writable`/`enumerable`/`configurable` 本来就有）；
2. 新加的 `get`/`set` 两位，用来知道描述符是**访问器**的。

第 2 点还顺手修了一个更基础的错误：`Object.defineProperty(new Proxy(fn, {}), "prototype",
{set: f})` 必须像直接在 `fn` 上那样**失败**（`fn.prototype` 是不可配置数据属性）。原来合并
时把访问器那一半整个丢了，于是"成功"了。

同一处的另一个错误：合并发生在**代理自己**的表上（永远是空），所以省略的属性一律落成
`false`，`Object.defineProperty(new Proxy({a:1},{}), "a", {value:2})` 把 `a` **锁死**了。
现在代理拿到的是**原样的部分描述符**，合并交给它最终落到的那个对象（没有 trap 时就是 target）。

#### 两个「本来就该对」的错，被这批用例照出来

* `RegExp` 的 `lastIndex` 用 `with_attributes(v, true, false)`，那个 helper 把
  `configurable` 绑在 `writable` 上 → `lastIndex` 可配置、可删除。§22.2.5 要求
  `{writable: true, enumerable: false, configurable: false}`。
* `Reflect.setPrototypeOf(Object.preventExtensions({}), null)` 答 `true` 并真的改了原型；
  `OrdinarySetPrototypeOf` 步骤 2 要求非扩展对象答 `false`。数组的 `length` 同理：
  `Reflect.deleteProperty([1], "length")` 答 `true`。

#### 还有一条：`indexOf` 先问 `HasProperty`

修好 `walk_get` 之后，`Array/prototype/indexOf/calls-only-has-on-prototype-after-length-zeroed`
从绿变红 —— 因为 `indexOf` 原来只做 `[[Get]]`，靠"代理从来不派发"才碰巧没跑 trap。
§23.1.3.15 步骤 8.e 是先 `HasProperty` 再 `[[Get]]`。这条回归是**上一批的正确答案**照出来的，
不是新错误。

### 4.66 模块 BigInt / Number / Math（✅ 已修，+23 例）

全量 **18212 → 18235（99.3%）**，逐用例 **+23 / −0**。**BigInt 76/76**。

#### `ToIndex` 与 `ToIntegerOrInfinity` 又一次

* `BigInt.asIntN/asUintN` 的 `bits` 走 `ToIndex`（Symbol → `TypeError`、包装对象要跑
  `valueOf`、`NaN` → 0），此前用 `to_number` 全吞掉；
* `BigInt.prototype.toString` 的 `radix` 走 `ToIntegerOrInfinity`（Symbol/BigInt → `TypeError`，
  而不是 `RangeError`）。

#### `Math.pow` 跟着 `**` 走，不跟着 C 的 `pow`

ES2016 起 `**` 是 IEEE 754-2019 的取幂：`1 ** NaN`、`(-1) ** ±Infinity` 都是 **NaN**，
而 C 的 `powf` 答 `1`。

#### `Math.max`/`min` 先把每个参数都转换

NaN **不是**短路条件：§21.3.2.24 对每个参数都跑 `ToNumber`，之后才问有没有 NaN。

#### `Math.round` 不是 `floor(x + 0.5)`

规范说的是「最接近的整数，正好一半时取大者」。两者在边界上差一个单位：`0.5 - 2^-54` 应该进位，
而 `(0.5 - 2^-54) + 0.5` 不可表示、变成 `1`，floor 也是 `1`。另外负数舍入到零要给 **`-0`**
（`-1 + 1` 给的是 `+0`）。

#### `Math.sumPrecise` 要真迭代器

`GetIterator(items)`，所以生成器和**覆写过 `@@iterator` 的数组**都算；此前直接读元素向量。

### 4.69 批次 T：后行断言真的往左走、case folding 用表、localeCompare 用 NFC（✅ 已修，+5 例）

全量 **18346 → 18351（99.99%）**，逐用例 **+5 / −0**，剩 **1** 条（见下，是 test262 自己的矛盾）。
**RegExp 1854/1854**、**String 1218/1218** 全部 100%。

#### 后行断言：方向是编译参数，不是「从哪个起点正向跑」

`(?<=(b+))c` 在 `"abbbbbbc"` 上该留下 `"bbbbbb"`，我们留下 `"b"`。原因不是贪婪，而是
**方向**：§22.2.2.1 的 `CompilePattern` 带一个 direction，后行断言体用 `-1` 编译。整段文本
从右往左读，贪婪的 `b+` 于是先吃到最左端。

我们原来把后行断言模拟成「从每个候选起点**正向**跑，要求正好结束在当前位置」，再用两条补丁
凑规范结果：候选起点按「贪婪无界则最远优先」排序、断言体内捕获「先写先赢」。这两条补丁对
例子的**交替**分支成立，对贪婪量词不成立 —— `lookBehind/greedy-loop` 三条全是这个形状。

这次把方向做成 `node`/`seq`/`repeat` 的参数（`FORWARD`/`BACKWARD`），后行断言就是用
`BACKWARD` 跑它的体，于是：

* 匹配一个字符是看 `position - 1` 并往左退一格；
* `seq` 在 `BACKWARD` 下 **从右往左**连接 —— 这正好解释了
  `(?<=\1(\w+))c` 为什么能匹配：`(\w+)` 先跑，`\1` 后跑，所以反向引用比的是它左边
  还没"读过"的那段文本（`back-references-to-captures` 第 3、4、6 条）；
* `repeat` 的快速路径沿方向数连续字符，`available` 个之后从最长往短试；
* 捕获寄存器一律记成 `(min, max)`，因为 `BACKWARD` 下 `end` 是更小的那个下标。

两条补丁随之删掉：`lookbehind_starts` 这个候选起点枚举函数整个不存在了，
`in_lookbehind` 这个 `Cell<bool>`（及其"先写先赢"和"repeat 不重置内部捕获"两个特例）也删了。
**一个方向参数替掉了三处特例**，`lookBehind` 目录 17/17。

#### `Canonicalize` 要的是 CaseFolding.txt，不是 Rust 的 `to_lowercase`

`/\u0390/iu.test("\u1fd3")` 该为真：两者是同一字符的两种写法（`U+0390` 与 `U+1FD3` 互为
simple case folding）。我们原来用 `char::to_lowercase` 当折叠，它有两个方向的错：

* 它是 **lowercase** 映射，不是 case folding。`İ`（`U+0130`）lowercase 成两个码位，取第一个
  就让 `\b/i` 把 `U+0130` 当单词字符；
* `U+1FD3` 的 lowercase 是它自己，于是它和 `U+0390` 不相等。

改成查表：`scripts/gen-case-folding.py` 从 UCD 的 `CaseFolding.txt` 生成
`crates/quickjs-regexp/src/casefolding_tables.rs`，只取 `C`（common）与 `S`（simple）两个
status，共 1533 条，二分查找，查不到就原样返回 —— 这正是 §22.2.2.9 step 2 的两句话。
`F`（full，可能多字符）不取：取它会让 `/ß/iu` 匹配 `"ss"`，而规范的 `Canonicalize` 是
一字对一字。`T` 是土耳其语变体，与语言无关的引擎不该用。

顺带说明为什么这件事不能"顺手用标准库"：`to_uppercase` 也不行 —— 非 `u` 模式确实按大写折叠
（并且拒绝跨进 ASCII 的映射），但 `u` 模式要的是一张**数据表**，两者是不同的规则。

#### `localeCompare` 的唯一硬性要求是「规范等价则相等」

§22.1.3.10 把排序留给实现，却硬性规定：按 Unicode 规范等价的字符串必须比较为相等。后者可
测，前者不可测。所以实现就做后者 —— 两边各做一次 NFC，再按码元比较：

```js
"o\u0308".localeCompare("ö")   // 0
```

这不需要区域数据（这里也没有区域可言），需要的是**规范化数据**，而引擎已经有
（`normalize_tables.rs`，`String.prototype.normalize` 用同一份）。`15.5.4.9_CE` 的 24 对
例子全过。

#### 剩下的 1 条不是引擎的缺陷

```
test/built-ins/TypedArray/prototype/sort/sort-tonumber.js
```

这个用例自己和自己矛盾：`info` 里抄的规范步骤是

```
a. Let v be ? ToNumber(? Call(comparefn, undefined, « x, y »)).
b. If IsDetachedBuffer(buffer) is true, throw a TypeError exception.
```

而正文断言「比较器里分离缓冲区**不会**让 sort 抛错」，只检查 `@@toPrimitive` 被调用过：

```js
ta.sort(function (a, b) { $DETACHBUFFER(ab); return { [Symbol.toPrimitive]() { called = true; } }; });
assert.sameValue(true, called);
```

按 a→b 的顺序，`ToNumber` 跑完（`called` 为真）就该抛 `TypeError`，于是 `ta.sort(...)` 抛出，
断言永远到不了。实测三方一致：

| 实现 | 结果 |
|---|---|
| 本引擎 | `TypeError: ArrayBuffer has already been detached`，`toPrimitive` 已调用 |
| Node（V8） | `TypeError`，`toPrimitive` 已调用 |
| 参考实现 QuickJS | `TypeError: ArrayBuffer is detached` |

我们本来因为 `$DETACHBUFFER` 第二次调用 `transfer()` 才抛错（也就是抛错时机偶然正确），
现在按规范在 `ToNumber` 之后显式检查 `IsDetachedBuffer`，错误来源和行为都与 V8 一致。
这一条留着红着，因为它说的是 test262 的错，不是引擎的错。

### 4.68 批次 S：Iterator 的 zip 状态机、Promise 的一次性、AsyncFromSyncIterator（✅ 已修，+53 例）

全量 **18293 → 18346（99.97%）**，逐用例 **+53 / −0**，剩余 **6** 条。
**Iterator 683/683**、**Promise 731/731**、**AsyncFromSyncIteratorPrototype 38/38**、
**AsyncDisposableStack 103/103**、**TypedArray 1438/1438**、AsyncFunction 100%。

#### `Iterator.zip` 是状态机，不是三个标志

`IteratorZip` 的闭包对每个源维护三态：**open**（随时会被关）、**closed**、
**exhausted**（已结束，但 `longest` 模式在这个位置继续产出 padding 值）。三条规则都靠它：

* 某个源结束时，`strict` 在**位置 0** 去步进其余源判断长度是否一致，在别的位置直接
  判长度不一致——两条路径都先把还开着的源逆序关掉；
* **抛错的源自己不关**（它的完成已经是 abrupt），它后面开着的都关；
* `exhausted` 的源不再参与关闭，这正是 `longest` 模式下「第四个源已经结束，`return`
  不该找它」的那条断言。

`padding` 是**先收集完所有源之后**才取的（`GetIterator(paddingOption)` 排在源之后），
取到 `count` 个就把它关掉。所以 `padding[@@iterator]` 抛错时三个源都已经被关了——顺序反过
来只能关掉零个。外层 iterables 迭代器自己抛错时**不关它**。

#### `@AsyncFromSyncIteratorPrototype` 之前根本不存在

`GetIterator(obj, async)` 回退到 `@@iterator` 时，规范要求把同步迭代器**包**进
`CreateAsyncFromSyncIterator`。我们原样返回，于是 `for await` 和 async 生成器的 `yield*`
直接对着同步迭代器取值，少了整整两步：

* 每个结果的 `value` 要过 `PromiseResolve(%Promise%, value)` —— 那个读
  `value.constructor` 的步骤，所以被毒化的包装对象**不会**被拒绝；
* 拒绝时先 `IteratorClose` 同步迭代器（`closeOnRejection`），于是 `finally` 会跑。

包装器用 JavaScript 写（`builtins/async_from_sync.rs`），因为它需要的状态机——promise
capability 在 `then` 回调里结算、同步 `IteratorClose` 折进拒绝——正是引擎自己的 async 函数
在跑的机器。三个方法按 §27.1.4.2 实现：`next` 用记录里的 `next`；`return` 走
`GetMethod(iterator, "return")`（没有就是 `{value, done: true}`，且**无参调用不传参**）；
`throw` 在没有 `throw` 方法时先关再用新建的 `TypeError` 拒绝，而关闭本身抛错时那个错优先。

#### `[[AlreadyResolved]]` 是解析函数对的，不是 promise 的状态

`resolve(thenable)` 之后 promise 仍是 `Pending`（采用是排队的作业），但同一对解析函数的
`reject` 必须已经无声无息。用 promise 状态当判据就会在「已 resolve 的 executor 再抛错」上
把 promise 反过来拒绝掉。记录挂在 promise 上、由 `NewPromiseResolveThenableJob` 重开：作业
发的是**新的一对**函数，记录重新开始。

#### `Math.sumPrecise` 之后的又一次「精确」教训

`toReversed` 用 `TypedArrayCreateSameType` 而不是 `TypedArraySpeciesCreate`（不读
`constructor`/`@@species`），`toString` 就是 `Array.prototype.toString` 那个函数对象本身，
写回时按**当前几何**逐元素判断——缓冲区缩小后视图没有合法下标，保留原内容而不是把能塞的
塞进去。

#### 还剩 6 条

```
 3  RegExp/lookBehind         `(?<=(b+))c` 该取最左起点；回溯方向与贪婪的交互
 1  RegExp/unicode_full_case_folding  需要完整的 case folding 表
 1  String/localeCompare      需要区域数据
 1  TypedArray/sort           分离缓冲区与 ToNumber 的顺序
```

### 4.67 批次 R：把「转换」和「观察顺序」放回规范的位置（✅ 已修，+58 例）

全量 **18235 → 18293（99.3% → 99.7%）**，逐用例 **+58 / −0**，剩余 59 条。
七簇各自独立，但反复出现同一个形状：**规范里有一个「能跑脚本的转换」，我们走了一条
不跑脚本的捷径**（`to_js_string` 而不是 `ToString`、读内部槽而不是 `ToPrimitive`、
读元素向量而不是 `HasProperty`+`Get`），于是异常不抛、`valueOf` 不跑、顺序不对。

| 模块 | 前 → 后 | 根因 |
|---|---|---|
| Number | 9 → **0** | `toFixed`/`toExponential`/`toPrecision` 在 `f64` 上做十进制舍入 |
| JSON | 7 → **0** | `toJSON` 不查 BigInt；`IsArray`/`HasProperty` 缺失；`context.source` 无「值是否被改过」 |
| Error 一族 | 14 → **0** | `message` 该走 `ToString`；`cause` 该走 `HasProperty`，且次序在 `message` 之后 |
| Array | 6 → **0** | `flat`/`flatMap` 先物化再递归；`sort` 写回绕过继承的访问器 |
| Reflect | 14 → **0** | 非对象 `target` 是 `TypeError`；环路返回 `false` 而不是抛 |
| Math | 2 → **0** | `sumPrecise` 的三项展开不够精确 |
| Symbol | 3 → **0** | 宽松模式下给原语属性赋值静默无操作；关系比较末尾的 `ToNumeric` |
| global / Function / runner | 3 → **0** | `globalThis` 可枚举；`GetFunctionRealm`；frontmatter 只按 `\n` 分列 |

#### `toFixed`/`toExponential`/`toPrecision`：在精确十进制上舍入

三个转换共用一条规则：对 double 的**精确十进制展开**按四舍五入（远离零）保留指定位数。
在 `f64` 上算到 16 位以后就是错的：

```js
(123.456).toExponential(17)   // 1.23456000000000003e+2（该 double 是 123.456000000000003069…）
(1e-21).toPrecision(16)       // 9.999999999999999e-22（不是 1.000000000000000e-21）
```

Rust 的浮点格式化对任意精度都是**精确展开**（内部退化成大整数），所以取 780 位（double
最坏 767 位，次正规）就是精确值加零；再在十进制字符串上舍入，丢弃部分首位 `>= 5` 即进位
（恰好一半也进位，因为符号已提出）。顺带修了三处**顺序**：`ToIntegerOrInfinity` 在非有限值
检查之前（`NaN.toExponential(Symbol())` 是 `TypeError`），`toPrecision` 的非有限值在范围检查
之前（`(Infinity).toPrecision(1000)` 是 `"Infinity"`），`toFixed` 在 `10^21` 以上改用
`ToString`（`(1e21).toFixed()` 是 `"1e+21"`）。

#### `Math.sumPrecise`：精确求和就是定点大整数

每个有限 double 都是 `mantissa × 2^e` 且 `e >= -1074`，所以**整个和**也可以用「`2^-1074`
为单位」的整数表示 —— 一个 `BigInt` 就精确够了，最后一次舍入（半偶数；次正规按当时的可用
位数舍入，否则会舍两次）。这不是性能选择而是正确性选择：三项展开只带 ~159 位，`1e308` 与
`1e-1` 一碰就得放弃；纯 `f64` 的 Shewchuk 展开虽然精确，却会**中间溢出**：

```js
Math.sumPrecise([1e308, 1e308, 0.1, 0.1, 1e30, 0.1, -1e30, -1e308, -1e308])  // 0.30000000000000004
```

顺带得到 `-0` 的正负规则（空表与 `[-0,-0]` 是 `-0`，`[-0,0]` 是 `0`）。

#### `flat`/`flatMap`：`FlattenIntoArray` 是惰性的

`HasProperty` 后 `Get`，可展开的元素**先递归**再碰下一个下标；`length` 也先于 `constructor` 读。
一次读完全部元素再递归会改变可观察顺序（`flat/proxy-access-count` 用 proxy 记录十条 get）。
结果也不再显式写 `length`：`CreateDataPropertyOrThrow` 自己会撑大真数组，而 `Symbol.species`
自定义构造器的对象不该多出一个 `length`。

#### `sort` 写回：继承来的下标也走 `[[Set]]`

`Object.prototype[2]` 的 setter 必须跑。`sort` 的写回此前只在**自有**访问器时走 `[[Set]]`，
否则直接写元素向量 —— 于是原型链上的访问器被绕过，`precise-prototype-accessors` 只看到
第一个观测。

#### 错误类：`message` 的 `ToString`，`cause` 的 `HasProperty`，以及次序

`new Error(Symbol())` 必须是 `TypeError`（`ToString` 拒绝符号），`new Error({toString:
undefined, valueOf: undefined})` 也是。`InstallErrorCause` 用 `HasProperty`（`in`）判存在，
所以 proxy 的 `has` 陷阱会跑、其 abrupt 会传播；而它**排在 `message` 之后**
（`constructor` 把两个副作用推进同一个数组来验证次序）。`AggregateError` 的
`ToString(message)` 在 `IteratorToList(errors)` 之前，`SuppressedError` 的 `message` 最先定义
且三个属性都不可枚举。

#### `reflect` 的两条：非对象 `target`、环路 `false`

`isExtensible`/`setPrototypeOf`/`preventExtensions` 对非对象 `target` 是 `TypeError`，不是
`false`。`[[SetPrototypeOf]]` 的环路按 §10.1.2.1 step 5.a 返回 **`false`**（由
`Object.setPrototypeOf` 转成 `TypeError`，`Reflect.setPrototypeOf` 如实回报）—— 这条改动让
C API 的 `JS_SetPrototype` 必须自己把 `false` 转成 `TypeError`，因为它是**抛异常**那种形式，
否则调用方只拿到一个没有异常说明的 `-1`。

#### JSON：`context.source` 属于「那个被解析的值」

`reviver` 的第三个参数只有在**键上仍是解析时那个值**时才带 `source`：前置修改过的键没有
（`reviver-forward-modifies-object`）。实现上把「解析值」和「源文本」一起记下，`SameValue`
比较后再给。另外 `IsArray`/`IsArray(element)` 对已撤销 proxy 抛 `TypeError`（`JSON.stringify`
的 replacer 数组、`concat` 的可展开判断、`flat` 的展开判断三处同源）。

#### 还剩什么（59 条）

```
 16  Iterator/zip + zipKeyed   `zip` 不是真生成器，padding 与 close 语义重写
  7  AsyncFromSyncIteratorPrototype  `GetIterator(async)` 的回退要包成
                                      %AsyncFromSyncIteratorPrototype%，现在直接原样返回
 10  RegExp                     长尾（闭包捕获、`quantifier-integer-limit`、大小写折叠表）
  5  Iterator/concat + from     协议细节：`@@iterator` 只读一次、brand 检查
  4  TypedArray/prototype        sort 收缩缓冲区、`toReversed` 的 species、`toString` 身份
  3  AsyncDisposableStack        作业次序、子类 `move()`
  3  Promise                     executor 之后的忽略异常、`GetPrototype` abrupt
  其余 11                        单点
```

### 4.65 模块 Map/Set 与两个 Stack：接口是分开的（✅ 已修，+43 例）

全量 **18169 → 18212（99.2%）**，逐用例 **+43 / −0**。**Map/Set/WeakMap/WeakSet 全部 100%**、
**DisposableStack 100%**，AsyncDisposableStack 24 → 3。

#### `new Map(iterable)` 走的是 `set`，不是快照

构造器原本把 iterable 快照成数组再塞。规范要的是：`Get(map, "set")` **读一次**、方法不可调用
是 `TypeError`、每个条目 `Call(set, map, «k, v»)`（所以子类覆盖会跑、抛错会传播）、途中任何
abrupt 都要 `IteratorClose`、条目不是对象也是 `TypeError`。20 条用例。

#### 两个 Stack 共享一个内部槽，接口却是分开的

`DisposableStack` 与 `AsyncDisposableStack` 在这里共用一个内部槽，于是「用 A 的方法操作 B」
（`this-does-not-have-internal-*-state-throws`）看不出区别。判据是**被调方法属于哪个接口**——
在函数对象上盖一个隐藏槽（和 `Map`/`Set` 同一套办法）。顺带：

* `Symbol.dispose` **就是** `dispose`（同一函数对象），`Symbol.asyncDispose` 同理；
* 已处置的 stack 上 `defer`/`adopt`/`use`/`move` 是 **`ReferenceError`**；
* `move()` 要把**旧** stack 标记为已处置；
* `disposeAsync` 是 async 函数：坏接收者/已处置都是**拒绝的 promise**，不是同步抛出；
* 两个构造器不带 `new` 是 `TypeError`。

### 4.64 模块 Array：`ArraySetLength` 的两次转换（✅ 已修，+9 例）

全量 **18160 → 18169（99.0%）**，逐用例 **+9 / −0**。Array 15 → 6 条。

#### `ArraySetLength` 把值转换**两次**

§10.4.2.4 步骤 3–5 是 `ToUint32(Desc.[[Value]])`、`ToNumber(Desc.[[Value]])`、再比较——
**两次** `ToNumber`。这不是笔误：`valueOf` 第一次跑完可以把 `length` 设成不可写，于是第二次
转换之后的可写性检查就失败了，`array.length = length` 变成「被拒绝的写入」（严格模式
`TypeError`、`Reflect.set` 答 `false`）。我们只转换一次，于是这类用例静默成功。

顺带修了那次转换对**包装对象**的处理：`new Boolean(false)` 回退成 `ToNumber("false")` = `NaN`，
`x.length = new Boolean(false)` 因此抛 `RangeError`。

#### 顺带的两个

* `Array.of.call(C, …)` 末尾还有一次 `Set(A, "length", len, true)`——要能被看到、被拒绝
  （`of/sets-length`、`of/return-abrupt-from-setting-length`）；
* `Array.isArray` 对**已撤销的代理**要 `TypeError`（`§7.2.2` 跟着 `[[ProxyTarget]]` 走，
  而撤销后没有目标可跟）；`flat(depth)` 的 depth 走 `ToIntegerOrInfinity`，Symbol 是 `TypeError`。

### 4.63 模块 RegExp（二）：`u` 模式没有 Annex B 的自由（✅ 已修，+10 例）

全量 **18150 → 18160（98.9%）**。RegExp 28 → 18 条失败。

`u`/`v` 模式的文法去掉了 Annex B 的每一条「宽松读法」，而我们的词法层此前一律按宽松读：

| 输入（`u` 模式） | 规定 |
|---|---|
| `\A`、`\-` 等 | IdentityEscape 只允许 `SyntaxCharacter` 与 `/`，其余 `SyntaxError` |
| `\c`、`\c1` | 必须是 `c ControlLetter` |
| `\1`（组数不足） | 没有 DecimalEscape 这回事 → `SyntaxError` |
| `\00` | `\0` 只在**后面不是数字**时是 NUL |
| `(?=.)*` | 断言不可被量词修饰（`QuantifiableAssertion` 只在 Annex B 里） |

另外 `RegExp(re)`（作为**函数**调用、无 flags、`@@match` 为真、`constructor` 是内在
`%RegExp%`）要返回 `re` **自己**，不是副本——`S15.10.3.1_A1_T1` 靠 `re.indicator` 验证。

### 4.67 一个只会看一半的检查（发布链修复，源码无变化）

`test/language` **23071/23745（97.2%）**，`test/built-ins` **18351/18351、0 失败**——
和 §4.66 结束时**完全一样**。这一节记的是发布链上的一个洞，因为它比测试数字更容易
再犯。

#### pins 住在哪

`Cargo.toml` 的 `[workspace.dependencies]` 里，五个内部 crate 各有一条精确版本 pin：

```toml
quickjs-compile = { path = "crates/quickjs-compile", version = "0.17.24" }
```

`crates/quickjs-pure/Cargo.toml` 里只有一行：

```toml
quickjs-compile.workspace = true
```

**没有 `path = `**。而 `scripts/check-versions.py` 是这么写的：

```python
for manifest in sorted(REPO.glob("crates/*/Cargo.toml")):
    ...
    if "path" not in fields:
        continue
```

于是它每次只看到 `quickjs-capi` 里那两条改名的依赖（`engine`、`js-gc`——capi 不能继承，
因为要把 import 改名），打印 `every internal dependency names the workspace version`，
而五个 pin 全部停在 `0.17.19`。**零失败，零信息。**

脚本自己的 docstring 引用了 `Cargo.toml` 里那段「漏改的后果」的注释，然后没有检查注释
所说的那张表。这就是「检查」最容易退化成的东西：一个恰好通过的空壳。

#### 失败长什么样

`cargo publish` 把 path 去掉、只留版本约束，于是 `quickjs-pure` 的 tarball 去 registry
解析 `quickjs-compile = "0.17.19"` —— **能解析**，0.17.19 真的在。然后拿那个旧 crate 编
本版源码：

```
error[E0432]: unresolved import `js_compile::Opcode::WithHasVar`
   --> src/interp.rs:11507:13
```

`WithHasVar` 是 0.17.21 才加的。`publish.sh` 的 `dependency_not_published` 豁免也拦不住，
因为它判的是「依赖尚未发布」，而 0.17.19 已发布。**失败信息指向一个自身完全正确的
crate**，搜索起点从一开始就在错的文件里。

#### 修法

1. 根 `Cargo.toml` 的五个 pin 与 `workspace.package.version` 一起改。
2. `check-versions.py` **先扫根 manifest**：`[workspace.dependencies]` 里每个带 `path =`
   的项（含 `package = "…"` 改名的）都要等于本版版本号；并且五个内部 crate 一条都不能缺
   （删掉整条条目原本也是隐形的）。

验过它会报错，不是又写了一个恰好通过的东西：

```
$ sed -i '' 's/quickjs-compile … version = "0.17.24"/… "0.17.19"/' Cargo.toml
$ python3 scripts/check-versions.py ; echo $?
  FAIL Cargo.toml [workspace.dependencies] quickjs-compile:
       version is 0.17.19, workspace is 0.17.24
1
```

#### 为什么 crates.io 跳过了 0.17.20–0.17.22

那三个 commit 的 pins 同样停在 0.17.19，而 **0.17.21/0.17.22 必然发不出去**：它们的
`quickjs-pure` 源码用了当期才加的 `WithHasVar` / `with_get_var` / `with_put_var`，
拿 0.17.19 的依赖编译必然失败。要发就得改写已推送的 commit 或移动已发布的 tag。

选择是不改写：v0.17.20/21/22 保留为 GitHub-only 的源码历史（tag 指向真实提交，可检出、
可本地构建、`check.sh` 全绿），crates.io 从 0.17.19 直接到 0.17.24（含前三版全部内容）。
**宁可 registry 上的版本号有缺口，也不要让 tag 和它实际发布的字节对不上。**

#### `release.sh` 在 bash 3.2 下第一次发布必炸

```bash
run git tag -a "$tag" -m "release: $tag（${headline:-$tag}）"
#                               ^^^^^ unbound variable
```

bash 3.2（macOS 自带）把紧跟 `$tag` 的 `（` 的 UTF-8 续字节当成变量名的一部分，
`set -u` 下报 `tag\xef\xbc\x88: unbound variable`。只走「tag 尚不存在」这条分支——
也就是**每个版本的第一次发布**。改成 `${tag}（…）`。

### 4.66 常量折叠删掉了别人要跳进去的那条指令（✅ 已修，+37 例）

`test/language` **23034 → 23071（97.2%）**，逐用例 **+37 / −0**；`test/built-ins` 仍是
18351/18351、0 失败。

#### 现象

```js
var d = {};
if (d && d.configurable && false) print("then"); else print("else");
// 参考实现打 "else"，我们打 "then"
```

`&&` 是唯一一个「链尾带标签」的表达式：它把每个非末尾操作数的值 `dup` 出来，
`if_false <end>` 跳走，末尾再 `drop`、`place_label(end)`。所以链的结果那一格**永远是一个
跳转目标**。条件里又恰好有一个常量 `false` 时，语句自己的 `if_false` 就紧贴在它后面。

`fold_constant_conditions` 的职责是「常量 + 条件跳转 → 只留一条 goto / 两条都删」。
它把两条都删了。可那个常量前面正有一个标签指着它（`&&` 链的 `end`），于是：

* 标签槽位空了；
* 空槽位在解析时落到**下一条还存在**的指令；
* 而下一条剩下的指令是跳转的另一侧。

⇒ 链结束处的标签变成了「跳到 then」。

#### 修法

叠加一道守卫，标签处不折：

```rust
if is_label_at(label_at, index + 1) {
    continue;
}
```

保守方向——少做一个优化，不可能生成错误的码。`disasm_diff` 那 27 条逐指令比对仍然全绿，
说明参考实现在同一位置也不折（oracle 的 dump 里该处保留着 `if_false`）。

#### 一次误诊

最初这 32 条的失败信息是：

```
If this test defined an own "caller" property on the inner function,
then it should be accessible and should return the value it was set to.
```

于是判成 `arguments`/`caller` 映射语义的问题，甚至准备去查 `Function.prototype.caller`。
实际那条 `assert` 在 `if (descriptor && descriptor.configurable && false)` 里 ——
**它永远不该被执行**。失败信息描述的是「如果分支跑了会怎样」，而分支本身跑错了。

这 32 条分布在 `forbidden-ext/b2` 的每一种函数形态上（class 方法与静态方法、生成器、
async 方法、async 生成器、对象方法、箭头函数、async 箭头函数），全部同一个成因。
记在这里的理由：**失败信息是观察到的现象，不是诊断**；32 条都指向一个并不存在的功能缺口，
而真正的成因在另一个文件里。

#### `class extends` 要 `IsConstructor`

§15.7.14 第 9 步在**读 `superclass.prototype` 之前**就拒绝没有 `[[Construct]]` 的父类。
箭头函数与生成器都可调用、都不可构造，所以 `class A extends (() => {})` 必须是
`TypeError`，且那个用 `defineProperty` 挂上去的 `prototype` getter **一次都不能跑**——
`subclass/superclass-arrow-function` 正是靠 getter 里 `throw` 来验证的。原先用
`is_callable()`，先读了 `prototype`，getter 抛的 `Test262Error` 盖住了本该有的 `TypeError`。
改成 `is_constructor()`，顺带 `superclass-{arrow,async,async-generator,generator}-function`
5 条归零。

### 4.65 `GetBindingValue` 的第二次 `HasProperty`（✅ 已修，+10 例，`statements/with` 100%）

`test/language` **23024 → 23034**，逐用例 **+10 / −0**；`test/built-ins` 仍是 18351/18351。
`statements/with` **181/181（100%）**——上一节结束时是 174。

#### 为什么同一个问题要问两遍

§9.1.1.2 里，`HasBinding` 与 `GetBindingValue`/`SetMutableBinding` 是**三个**操作，
各自独立地问 `[[HasProperty]]`：

```
HasBinding(N)        → HasProperty(N)          （+ Symbol.unscopables）
GetBindingValue(N,S) → HasProperty(N), 然后 [[Get]]
SetMutableBinding(N,S,V) → HasProperty(N), 然后 [[Set]]
```

所以 `with (proxy) { Object() }` 的陷阱顺序是
`has, get Symbol.unscopables, has, get` —— 两个 `has`。§4.64 只做了 `HasBinding`
那一个（`with_has_var`），读和写直接用 `get_array_el`/`put_field`，于是少了一个 `has`。
代理陷阱顺序用例（`get-binding-value-*-with-proxy-env`、`set-mutable-binding-idref-with-
proxy-env`、…-compound-assign…）数得清清楚楚。

补上的是参考实现的两个指令，`with_get_var`/`with_put_var`。它们在 `opcode.rs` 里早已
声明（113/114），运行时一行都没有。**格式改了**：参考的 `atom_label_u8` 把「找不到就跳
到外层」的标签和 `is_with` 标志烘进指令里，而这一层的守卫已经是独立指令
（`with_has_var`），所以这里只需要「第二次 `HasProperty` + 取/存」这半截——`atom` 5 字节
即可。`n_pop`/`n_push` 也一并改正（声明是 `with_get_var` 压 0 个、`with_put_var` 弹 0 个，
都错；栈深是从这张表算的）。

**栈序按 `put_field` 而不是参考的**：`obj value`（值在顶）。参考是 `value obj`，但
`perm3`/`insert2` 的重排序列和成员表达式那套共用，统一到 `put_field` 能直接复用
`o.x++` 的指令形状——`get_field2` 换成 `dup; with_get_var`，`put_field` 换成
`with_put_var`，中间一模一样。

#### 解析必须先于右值

修好陷阱顺序后还剩下最刁的一条：

```js
var env = Object.create(new Int32Array(10));
Object.defineProperty(env, "NaN", { configurable: true, value: 100 });
with (env) {
  (function(){ "use strict"; NaN = (delete env.NaN, 0); })();
  // 期望 ReferenceError：解析 NaN 时 env 有它，写回时已经被删了
}
```

§13.15.2 的顺序是 `ResolveBinding` → 求 `AssignmentExpression` → `PutValue`。所以那个
`has` 发生在**右值之前**——右值删掉属性正是为了让写回时的 `has` 失败。我们原来的顺序
是「求右值，然后才守卫」，于是守卫看到的是删除之后的状态，落到外层，抛的是
`TypeError`（写 `NaN`）。

`sloppy` 下 §4.64 里那个「把名字编译成 with 对象成员」的临时办法也有同样的问题：成员
表达式是「接收者，然后值」，接收者确实先求值了，但**守卫**不是成员表达式的一部分。
所以那条路径被整个换掉了：现在 `with_assign`/`with_update` 直接按上面两个新指令写，
`with_reference` 的守卫（`has` + `unscopables`）在右值之前，`with_put_var` 里的第二次
`has` 在右值之后——正好是规范的两步。

顺带把 §4.64 里「只在 sloppy 下走拆分」的妥协删掉了：`put_field` 是 `[[Set]]`，缺
`SetMutableBinding` 的第二次 `HasProperty`，所以当时 strict 代码只能退回旧路径；
`with_put_var` 做全了这一步，两种模式现在都对，**−0**。

#### 还顺手修的一处

隐藏局部 `<with>` 原来只豁免「自己那一个」名字的守卫，读外层 `with` 的隐藏局部时会被
**别的** with 对象守卫一遍（问 `o` 有没有叫 `<with>` 的属性，永远是 `false`，白跑一趟
还有陷阱可数）。现在凡是 `with_names` 里的名字都不进守卫链——源码写不出这些名字。

### 4.64 `with` 里的「引用」：一次求值，不是两次（✅ 已修，+202 例）

`test/language` **22822 → 23024（97.0%）**，逐用例 **+202 / −0**；`test/built-ins` 仍是
18351/18351。`statements/with` **122 → 174（181 条）**，`compound-assignment` 389 → 433，
`assignment` 461 → 473，`assignmenttargettype` **324/324**。

#### `HasBinding` 不是 `HasProperty`

`with` 的守卫原来是一句 `in`。§9.1.1.2.1 的 `HasBinding` 有两步：`HasProperty`，**然后**
看对象的 `Symbol.unscopables` 有没有列出这个名字。所以

```js
globalThis[Symbol.unscopables] = { v: true };
with (globalThis) { v; }      // 读到的是**外层**的 v
```

一开始漏掉第二步，`unscopables-with*` 一族（32 条，散在 function / arrow-function /
generator / async-function … 每个目录一份）全红。新指令 `with_has_var`（原子参数，弹对象、
压布尔）把这两步合起来，读、写、`delete` 三处共用——手工展开要十条指令/每名字/每对象，而
且 `unscopables` 的 getter 会被调多次（`with-get-unscopables-once` 就在数这个）。

#### `delete p` 删的是 with 对象的属性

`with (o) { delete p }` 里 `p` 是一个 **Reference**，base 是 `o`，所以删的是 `o.p`——即使
全局有个 `p`。我们直接编译成了 `delete_var p`，删掉了**全局**的 `p`，于是
`statements/with/S12.10_A1.*` 里每一条 `del = delete p3;` 之后所有 `p3` 都成了
`ReferenceError`（29 条）。现在每个 with 对象先 `with_has_var`，命中就
`get obj; push key; delete`，都没命中才落到 `DeleteVar`/`push_false`。

#### 位置决定遮蔽：`with` 在函数外还是内

两条看起来矛盾、其实都是对的：

```js
function f(){ with (o) { var v = 1 } }   // 写 o.v —— with 在 f 体内，比 f 的环境更近
with (o) { function g(){ var v = 1 } }   // 写 g 的局部 v —— with 在 g 之外
```

所以「是不是本函数的局部变量」不能单独决定要不要守卫：得看这个 `with` 是**本函数开的**还是
**创建本函数时就已经开着的**。`FnState::inherited_with_names` 记住后者；局部/参数名只被
本函数开的 `with` 遮蔽。把两者混为一谈时，`S12.10_A1.2`（要写 `myObj.value`）和
`S12.10_A1.7`（要写函数局部）必然有一族红——之前正是如此。

#### 读改写必须把对象求值一次

这是本批最大的一块。`x += 1`、`x++`、`x ||= v` 是「读同一个引用，再写回同一个引用」。
两个独立的守卫在**读会改变答案**时就错了：

```js
var scope = { get x(){ delete this.x; return 2 } };
with (scope) { x++; }
// scope.x 应为 3：读经 getter（顺手删了属性）返回 2，写要写回 scope
```

我们的写守卫重新问了一次 `has`，此时属性已被删掉，于是落到外层 `x`，`scope.x` 永远是
`undefined`（`S11.3.1_A5_T1`）。参考实现为此有 `with_make_ref`/`make_var_ref`/
`get_ref_value`/`put_ref_value` 一整套引用对象，`opcode.rs` 里连指令都抄过来了，但运行
时一行都没实现。

这条路径没走那套机制：把名字编译成 with 对象的**成员**就行——`get_field2`/`put_field`
本来就把接收者求值一次，而隐藏局部 `<with>` 里装的正是守卫刚测过的那个对象。于是

```
get <with>; with_has_var x; if_false 外层
    <按 `<with>.x` 编译 x op= v>          ← 成员表达式，天然一次
    goto done
外层:
    <按普通 x op= v 编译>
done:
```

嵌套 `with` 递归成一条链（最内层先问）。

**只在 sloppy 模式下走这条路。** `put_field` 是 `[[Set]]`，而 §9.1.1.2.2
`SetMutableBinding` 要先问 `HasProperty`、strict 模式下属性没了就抛 `ReferenceError`
（参考的 `put_ref_value` 正是这么写的）。少了这一问，strict 的
`with (o) { x |= 4 }` 会把被删的属性重新造出来而不是抛
（`compound-assignment-operator-calls-putvalue-lref--v--2` 等 15 条——它们**原本通过**，
是因为旧的错误路径恰好落到了一个不存在的全局上抛出了 `ReferenceError`）。sloppy 模式下
两者一致，所以 sloppy 走拆分、strict 保留旧路径：**−0**，而且没有假装做到了没做的事。

#### 四条语法早期错误

* `with ({}) function f(){}`、`while (0) function f(){}`、`do …`、`for (…)` 都是
  `SyntaxError`——单语句位置不接受声明（`if (x) function f(){}` 是 Annex B 的唯一例外，
  而且 `async function` 连这个例外都没有）。新增 `parse_single_statement`，并且
  **穿透标签**：`with ({}) label: function f(){}` 是同一个错误的长写法。
* `var` 反过来是 `Statement` 而不是 `Declaration`：`if (1) var x = 1;`、
  `with ({}) var x = 1;` 都合法。原来只在 `parse_statement_list_item` 里认 `var`，
  于是每个单语句位置都拒绝它（`scope-var-open`/`scope-var-close`）。
* `ExpressionStatement` 的 `[lookahead ∉ { let [ }]`：语句不能以 `let [` 开头，
  换行不改结论（`let-array-with-newline`）。
* `with (e) s` 的完成值是 `UpdateEmpty(s, undefined)`——**空 body 也产出 `undefined`**，
  不继承上一条语句的值。所以 `eval("1; with({}){}")` 是 `undefined`、`eval("1; with({}){2;}")`
  是 `2`。漏掉的是 `reset_value()`，那个 `<ret>` 局部是粘的。
* `await using` 在 `case`/`default` 子句里同样非法（子句没有终止点，资源无处释放）。

#### 顺带：三条不相干的早期错误

* `"use strict"; eval++` —— §13.4 与 §13.15 都把操作数过一遍 `AssignmentTargetType`，
  所以 strict 下 `eval`/`arguments` 的禁令覆盖自增自减，和 `eval = 1` 是同一条。
* `({}) = 1` —— 括号里的对象/数组字面量不是解构目标。`({} = 1)` 仍然合法（括号包住整个
  赋值）。`(a) = 1`、`(a.b) = 1` 也仍然合法：括号不改简单目标。
* strict 下形参名报「argument」而不是「variable」（`function f(eval){}`），并且函数名
  在**体**里才发现是严格时要事后补查（`function eval(){ "use strict" }`）；
  `eval => 1` 这种单标识符箭头形参也要过参数检查。

#### 仍然缺的

`with` 里读/写之前的**第二次 `HasProperty`**（`GetBindingValue`/`SetMutableBinding` 都要
再问一遍）还没做，所以 8 条陷阱顺序用例还红：它们数的是
`has, get unscopables, has, get/set, …` 这一串。要补的话就是参考的
`with_get_var`/`with_put_var` 两个指令。

### 4.63 十一条各自独立的规则，合起来 +193 例（✅ 已修）

`test/language` **22629 → 22822（96.1%）**，逐用例 **+193 / −0**；`test/built-ins` 仍是
18351/18351。这一批没有一条「大规则」，都是**单点**；放在一起是因为它们的共同形态是
「我们写了一句自认的近似/缩写，语言里没有这回事」。

| 修的东西 | 例数 | 一句话 |
|---|---|---|
| 标识符用真 UCD 表 | +60 | `char::is_alphabetic()` 是近似，`ID_Start`/`ID_Continue` 不是 |
| 严格模式下的函数名 | +14 | 名字在**体**里才发现是严格，于是要事后补查 |
| 符号键的方法名 | +12 | `{ [sym](){} }.name` 是 `[desc]` 或 `""`，不是 `Symbol(desc)` |
| 生成器/async 里的 `return f()` 不是尾调用 | +9 | `tail_call` 把 `return_async` 顶掉了，值凭空消失 |
| 严格模式下箭头体的参数检查 | +9 | 四条早期错误规则，箭头体走了另一条代码路径 |
| `eval("var a")` 撞参数作用域 | +9 | §19.2.1.1 第 8 步：运行中的词法环境已绑定该名 → `SyntaxError` |
| 非 canonical 数字属性键 | +8 | 编译器自己拒绝 `get 0.0000001(){}`，规范要求键是 `"1e-7"` |
| 括号里的自增目标 | +8 | `(y)++` 不是「非变量」，括号不改引用 |
| 读写顺序：先 `ToObject` 还是先转键 | +8 | `null[k]` 不转键，`null[k]=v` 转 |
| async 函数的 coroutine 帧没有 `callee` | +7 | `special_object 2` 拿到 `undefined`，自名绑定失效 |
| 类字段用 `CreateDataPropertyOrThrow` | +6 | 冻结对象要 `TypeError`，Proxy 要跑 `defineProperty` 陷阱 |
| async 箭头的参数列表是 async 上下文 | +5 | `async(await) => {}` 是早期错误 |
| 其余（`static constructor;`、hashbang + `"use strict"`、`with` 里的 `name++`） | +9 | 各自一条规则 |

#### 两条「编译器自己承认的缺口」

代码里原来有两条 `… is not supported by the compiler yet`，都是**自行加的保守拒绝**：

* `a numeric property key outside [1e-6, 1e21) is not supported` —— 注释理由是「Rust 和
  JavaScript 在极端值上指数写法不同，所以**拒绝**」。两个前提都对，结论反了：应该调规范的
  算法，而不是拒绝合法输入。修法是把 `Number::toString` 从 `quickjs-pure` **下沉**到
  `quickjs-compile`（编译器在编译期就要它，`get 0.0000001(){}` 绑定的是 `"1e-7"`），由
  `quickjs-pure` 再导出——一份实现，两处调用，不会漂。
* `increment of a non-variable is not supported` —— `(y)++`/`((o.x))++` 被当成非法目标。
  §13.4 的操作数是 `LeftHandSideExpression`，括号不改引用、也不复制值，所以
  `argument.unparen()` 之后就是普通自增。

#### 三处「看起来该省，其实不能省」

1. **尾调用**。`return f(x)` 编译成 `tail_call`，省一个帧；但生成器/async 的 `return` 不是
   回到调用者，而是 `return_async`（把值从栈上取走、结束协程）。`tail_call` 复用帧并把
   被调者的结果直接交给**恢复生成器的人**，于是 `function* g(){ return f(yield) }` 的
   `it.next(42)` 回答 `{done:true, value:undefined}`。参考实现在 suspending body 里根本没有
   尾调用形式（`call1` + `return_async`）。
2. **`callee` 帧字段**。async 函数的 coroutine 帧把 `callee` 写成 `undefined`，而
   `special_object 2`（`SetFunctionName` 用的「当前函数」）正是读它——于是
   `var f = async function Binding(){ return typeof Binding }` 回答 `"undefined"`，赋值
   `Binding = 1` 静默成功。同步函数一直是对的，所以这一条只在 async 上暴露。
3. **`CreateDataPropertyOrThrow`**。类字段用 `define_data_key` 直接写属性表，绕过了
   `[[DefineOwnProperty]]`：冻结对象不抛 `TypeError`，Proxy 的 `defineProperty` 陷阱不跑。
   改走已有的 `object_define_own_property` 并把 `false` 变成 `TypeError`——注意是 `?` 而不是
   `unwrap_or(false)`，因为陷阱**自己抛的**异常才是答案
   （`public-class-field-initialization-is-visible-to-proxy` 抛 `Test262Error` 并期望它）。

#### 一个「读和写顺序相反」的地方

§7.1.1 `GetValue` 第 3 步：先 `ToObject(base)`，再 `ToPropertyKey(name)`。所以
`null[{toString(){throw}}]` 抛的是 `TypeError`（键**根本没转**），而 `null[prop] = v` 先转键
再抛——写入的顺序是反的。`S11.3.1_A6_T1` 的第二个 `assert.throws(TypeError)` 就是这一条。
修在 `GetArrayEl`/`GetArrayEl2`/`GetArrayEl3`，写入路径（`PutArrayEl`）刻意不动；只判
nullish 而不整体装箱，是为了不扔掉字符串索引的快路径。

#### 标识符表：从「近似」到 UCD

`unicode_id.rs` 原来是 `char::is_alphabetic()` 加十几个 `Other_ID_*`，注释写着「覆盖了现实
中会出现的每个标识符」。确实如此，也确实是错的：`test/language/identifiers/part-unicode-*.js`
每一条列出**一整个 Unicode 版本**的 `ID_Continue`，60 条全红。

新表由 `scripts/gen-unicode-id-tables.py` 读 `DerivedCoreProperties.txt` 生成
（`ID_Start`/`ID_Continue` 共 1509 个区间），**不从 test262 的期望值反推**——那样表和用例会
按构造一致，什么也没证明。`$`、`_`、ZWNJ、ZWJ 由文法另外列出，所以留在代码里。
`identifiers` 目录 **268/268**。

#### 测试装置的一个 bug：hashbang 与 `"use strict"`

`#!` 只在源文本**最前两个字符**才是注释。runner 给 strict 运行插 `"use strict";` 时把它插在
最前面，于是 hashbang 不再是注释，`!` 变成语法错误——`comments/hashbang/not-empty` 在 strict
那一遍失败、sloppy 那一遍通过。修法是**把指令插在 hashbang 行之后**：hashbang 仍在最前，
指令仍开在 body 开头（指令序言从那里开始）。四个行终止符都要认（`\n`/`\r`/U+2028/U+2029）。

而 `hashbang/use-strict` 是反过来的：它要证明 hashbang 行**不构成**指令序言，所以那个 `raw`
文件只跑一遍（它的 body 里有个 `with`，真按严格跑就成 `SyntaxError` 了）。

#### 仍然缺的

`with` 里的引用（`x++` 必须把 `x` 求值**一次**成 Reference，而不是守卫读 + 守卫写两次）还
没做——参考实现为此有 `with_make_ref`/`make_var_ref`/`get_ref_value`/`put_ref_value` 四个
指令加一个 `var_ref` 槽，约 68 例。它是这一批之后最大的一块。

### 4.62 模块 TypedArray + DataView：先转换，再查范围（✅ 已修，+49 例）

全量 **18101 → 18150（98.9%）**，逐用例 **+49 / −0**。**DataView 509/509**、
**TypedArrayConstructors 658/658**，TypedArray 21 → 4。

#### `SetViewValue` 的步骤顺序

`DataView.prototype.setXxx(offset, value)` 里 `ToNumber(value)`/`ToBigInt(value)` 在
**范围检查之前**（§25.3.1.11 步骤 5 先于 6）。两件事都因此可观察：偏移越界时中毒的
`valueOf` 仍要被调到；而 `valueOf` 把 buffer 分离掉时，**分离的 `TypeError` 要赢过
范围 `RangeError`**。这一条修掉 20 条。

#### `ToIndex`，不是 `ToLength`

类型化数组构造器与 `from` 的 array-like 分支用 `ToIndex`：`{length: Symbol()}` 是
`TypeError`、`{length: 2**53}` 是 `RangeError`。`ToLength` 把两者都变成 0，于是构造出空视图。
新增 `Interp::to_index`。

顺带：`new Uint8Array(Symbol())` 落在原语分支（Symbol 之前漏在列表外，掉进 iterable 分支
变空视图）；分离的 buffer 作参数要 `TypeError`；`byteOffset`/`length` 的转换把 buffer 分离掉
时要在建视图**之前**再查一次。

#### 三个「转换要先跑」的同类

* `subarray(begin, end)`：分离后两个 `valueOf` 仍要被调到，`TypeError` 推迟到它们之后；
* `lastIndexOf(s, undefined)`：`undefined` 要按 `ToIntegerOrInfinity` 变成 0，只有**没传**
  才是「从末尾找」；
* `includes` 对**无效索引**读作 `undefined`（`indexOf`/`lastIndexOf` 是跳过），所以一个被
  分离/缩小的视图「包含 `undefined`」。

#### 其余

`TypedArray.prototype.sort` 的默认比较是 `SortCompare`：`NaN` 排最后、`-0` 在 `+0` 前、比较器
返回值要 `ToNumber`；`reduce(fn, undefined)` 的初始值是「**传了**」；`join` 的 separator 走
`ToString`（Symbol → `TypeError`）。

### 4.71 不可变 `ArrayBuffer` 提案：三个属性、九个拒绝点（✅ 已修，+55 例）

全量 `test/built-ins` **18351 → 18406（100%）**，`test/language` 仍 **23740/23740**，
逐用例 **+55 / −0**，无回归。跳过表里的 `immutable-arraybuffer` 随之删除；同时把
`import-bytes` 单独列进跳过表——它此前只是被这条 feature 顺带挡住，见末尾。

#### （a）提案缺失被记成了一整条「未实现的提案」

`ArrayBuffer.prototype.immutable`、`sliceToImmutable`、`transferToImmutable` 三个属性
不存在，`IsImmutableBuffer` 的九处拒绝也全不存在，但跳过表里只有一行
`feature:immutable-arraybuffer`。于是 55 条用例既不算通过也不算失败，读起来像"一个我们
不做的提案"。这和 `uint8array-base64`（§4.43）、`await-dictionary` 是同一种错：
**一个缺失的属性被记成一条缺失的提案，通过率就永远看不见它。**

#### （b）「检查在转换之前」和「检查在转换之后」是两件事，必须逐条对规范

这一族里最难的不是加拒绝，而是**每个拒绝点相对 `ToIndex`/`ToNumber` 的位置**，而位置
本身可观察：

| 调用 | 拒绝必须在 | 用例怎么看见 |
|---|---|---|
| `DataView.prototype.setInt8` | `ToIndex(offset)` **之前** | 断言参数读取日志是 `[]` |
| `resize(newLength)` | `ToIndex(newLength)` **之前** | 同上，`calls` 必须是 `[]` |
| `transfer`/`transferToImmutable` | 转换**之后** | `valueOf` 里 detach 源仍然要跑 |
| `sliceToImmutable(start,end)` | 转换**之前**（先查槽） | `this-is-not-detached` 的日志为 `[]` |
| `TypedArray.prototype.set` | 参数转换之前 | `valueOf` 不跑 |
| `setFromBase64`/`setFromHex` | 参数读取之前 | 空串与非空串两个用例都要求 |

把 `resize` 的检查放在 `ToIndex` 后面，`this-is-immutable-arraybuffer-object` 就报
`Actual [newLength.valueOf]`；放在前面，`coerced-new-length-detach` 仍然要求**已 detach**
的 buffer 也先跑 `valueOf`。两条都在同一个函数里，所以那个函数里有且只有一个检查在前。

#### （c）`[[Set]]` 的「拒绝」不是「静默跳过」

`ta[0] = v` 在 detach 的 buffer 上是 no-op，在 immutable 的 buffer 上必须是**失败**：
strict 抛 `TypeError`、`Reflect.set` 答 `false`、sloppy 什么都不发生但也不创建属性。
实现里 `typed_array_set` 返回 `Some(Err(reason))` 正是这个区分，但 `Reflect.set` 走的是
`set_property_with_key_receiver` 的**分派**分支，那条分支早退成 `Ok(true)`，于是
`immutable-buffer-key-is-canonical-prototype-chain-strict` 见到"没有异常"。两处都要加。

#### （d）`[[DefineOwnProperty]]` 与代理共享一个「部分描述符」通道

immutable buffer 上索引自身的描述符是
`{[[Value]]: v, [[Writable]]: false, [[Enumerable]]: true, [[Configurable]]: false}`，
§10.4.5.1 让 `Desc` **对它**做 `ValidateAndApplyPropertyDescriptor`。所以
`{writable: false}` 是成功的空操作，`{}` 也是。第一版把 `define_property_on` 合并后的
完整描述符交下去，合并把 `writable` 补成了 `previous` 的值，`{}` 于是被当成
`{writable: false, value: <当前值>}`——而目标上的 `[[Writable]]` 是 `false`、
`[[Configurable]]` 也是 `false`，那个"完整"描述符就自相矛盾地返回了 `false`。

修法不是再写一套合并，而是复用代理那条已有的通道：`descriptor_fields` 记的是
「`Desc` **命名了**哪些字段」，代理需要它是因为 §10.5.4 的不变量就是这么写的，typed
array 需要它是因为 §10.4.5.1 引用的是同一个 `Desc`。

#### （e）`%TypedArray%.from` 的 array-like：构造在取元素**之前**

`from/custom-ctor-returns-immutable-arraybuffer` 拿 array-like 做源，期望日志是
`[get @@iterator, get length, construct(1)]`。实现里先把所有元素读进 `Vec` 再构造，
于是 `get source[0]` 出现在 `construct(1)` 前面。§23.2.1.2.1 的步骤 8–12 是
「`ToObject` → `LengthOfArrayLike` → **构造** → 循环里逐个 `Get`」，数组元素不能提前取。

同一条用例的 iterable 那一半暴露了第二个错：`has_iterator` 读一次 `@@iterator`，
`collect_iterable` 里 `get_iterator` 又读一次，日志里就有两个 `get @@iterator`。
`GetMethod` 的结果必须传下去（`Interp::iterator_method` + `collect_with_method`）。

#### （f）`String.prototype.trim` 的空白集与 `ToNumber` 共用一份

`transferToImmutable("\ufeff 1 ")` 得到 0 个字节。`string_to_number` 用的是
`str::trim`，它按 Unicode `White_Space` 裁——`U+FEFF` 不在里面，于是
`"\ufeff 1 "` 没被裁干净，数字字面量检查失败答 `NaN`，`ToIntegerOrInfinity(NaN)` 就是 `0`。
空白集的定义原本在 `builtins/string.rs` 里（而且写得很细，`U+0085`/`U+FEFF` 两个方向的差异
都记着），但 `ToNumber` 用的是另一份。现在只有一份，在 `value::is_js_whitespace`。

#### （g）删掉 `immutable-arraybuffer` 会露出 `import-bytes`

那 5 条 `test/language/import/import-bytes/*` 同时带 `immutable-arraybuffer` 和
`import-bytes` 两个 feature，此前被前者挡住。它们要的是 `CreateBytesModule`，是另一个
提案，所以现在按自己的名字进跳过表——**一个 feature 挡住的用例，只有在删掉它的时候才
知道自己还挡着什么。**

#### （h）C ABI 的两个函数从占位变成真的

`JS_IsImmutableArrayBuffer` 原来恒答 `0`，`JS_SetImmutableArrayBuffer` 恒答 `-1`，注释的
理由是"本引擎没有这个扩展"。扩展现在有了，占位就成了**谎**：调用方看到 `0` 会以为 buffer
可写，写进去才被拒。现在按头文件的三态契约答（`-1` 表示不是 ArrayBuffer）、冻结后答
`1`、解冻答 `-1`（提案里没有解冻）。

### 4.70 作用域与声明：六个根因，二十八个用例（✅ 已修，+28 例）

全量 `test/language` **23604 → 23626（99.5%）**，失败 **141 → 119**，逐用例 **+28 / −0**。
`test/built-ins` 仍 **18351/18351**。

#### （a）严格模式下块里的函数声明是块级绑定

`FunctionDeclarationInstantiation` 分三种情形，实现里只认了一种：原来**无条件**
`declare_var`。于是 `"use strict"; (function(){ { function f(){} } f })()` 能读到 `f`，而
§14.1.2 要求块级 + 严格 ⇒ 块级词法绑定（Annex B.3.3.1 的 `var` 提升只对 sloppy 生效）。
`function-code/{block,switch-*}-decl-onlystrict` 与 `global-code/{block,switch-*}-decl-strict`
六条，其中两处在声明前后各读一次，两次都必须 `ReferenceError`。

改对之后冒出第二个错：`{ function f(){} f() }` 在自己的块里也读不到。块入口先
`Fclosure`+`PutLoc` 写入，随后 `block_vars_reversed` 又对每个**词法**绑定发
`SetLocUninitialized`，把它盖成死区标记。函数声明是词法的，但**由块入口初始化**——这正是
`VarKind::FunctionDecl` / `is_hoisted_declaration()` 早就在表达的意思，只是没有调用点用它。

#### （b）B.3.3 的 `var` 提升只管**普通**函数

`switch(0){default: function* x(){}} x` 在 sloppy 下也是 `ReferenceError`。Annex B.3.3.1
替换的是 `FunctionDeclaration` 一条产生式，生成器与 `async` 函数走
`HoistableDeclaration` 的另外两条。解析器早在 `plain_fn_names` 里记着这个区别（B.3.3.4
的重复允许也只管普通函数），编译器没跟着分。

#### （c）`if` 的单一语句位置不许带标签的函数声明

§14.6.1 的早期错误：`if (E) Statement` 在 `IsLabelledFunction(Statement)` 为真时是
`SyntaxError`。裸的 `if (x) function f(){}` 是 Annex B 放行的例外；`if (x) label: function
f(){}` 不是——B.3.3 只替换 `FunctionDeclaration`，带标签的那个到达 `if` 时是
`LabelledStatement`。`parse_single_statement` 早就有这个检查，`parse_if` 却直接调
`parse_statement`。

#### （d）间接 eval 的环境记录**就是**全局环境记录

`eval-code/indirect/global-env-rec*` 五条，实现里三处都以为是「调用者的」：

| 快照 | 原来 | 现在 |
|---|---|---|
| 调用者的帧绑定 | 无条件扫整个 `frames` 栈 | 只有直接 eval 才扫 |
| `with` 对象 | 无条件记录 | 只有直接 eval 才记录 |
| 外层直接 eval 的 `eval_scope` | 仍叠在栈上 | 间接 eval 期间整个拿开 |

第三条最隐蔽：`eval_scope` 是**跨 eval 的栈**，所以「不 push」不够，得把外层已有的那几层
暂时拿开再放回。第一版把它放在 `push` 之后，strict 的间接 eval 连自己的变量都看不见，
`var-env-var-strict` 立刻回归——**顺序在这里就是语义**。

#### （e）脚本级 `let` 撞上已存在的 `var`，且全有或全无

§16.1.7 step 5 的两条检查，解析器管得了同一脚本内，管不了跨脚本。`realm.declared` 原本
只被 `declare_global` 自己填充（即词法名），从不记录 `var`，所以 `var` 那一侧永远空。
补上之后还有第二个问题：检查是**逐名**做的，先检查的先建绑定，被拒的脚本留下了别的名字。
改成两趟：先查所有词法名，全过了再建。

`eval-"var g"` 与脚本的 `var g` 必须分开——前者 configurable，`HasVarDeclaration` 不认它。

#### （f）`hoist_target` 按名字找槽，不看作用域

```js
for (let c of a) { function Coll(){} ... }
for (let c of b) { function Coll(){} ... }   // 第二个 Coll 不是函数
```

`hoist_target` 用 `vars.iter().position(|v| v.name == name)`，两个兄弟循环的同名声明指向
**同一个** slot，第二个的 `Fclosure` 覆盖了第一个的。之前没暴露，是因为块内函数一律是
`var`（一个函数一个槽）；一旦严格模式把它变成块级绑定，两个块就该有两个槽。

这是 handoff §6.5b(3) 那条教训的**第五次**出现。`resolve_slot`（v0.17.40）、
`declare_var`（v0.17.40）、`hoist_target`（本轮）各栽一次——**"按名字找绑定"这个动作，
在任何地方都要带上作用域条件。**

### 4.61 模块 Promise：共享的还是每个一个（✅ 已修，+20 例）

全量 **18081 → 18101（98.6%）**，逐用例 **+20 / −0**；Promise 目录 23 → 3 条失败。

#### 组合器里「共享」与「每元素」的分界

`Promise.all`/`any`/`allSettled` 都要给每个 thenable 的 `then` 传一对函数，但**只有一个**是每元素的：

| 组合器 | `onFulfilled` | `onRejected` |
|---|---|---|
| `all` | 每元素 | **共享** `reject` |
| `any` | **共享** `resolve` | 每元素 |
| `allSettled` | 每元素 | 每元素 |
| `race` | 共享 `resolve` | 共享 `reject` |

测试直接拿**函数身份**比（`all/same-reject-function`、`race/same-resolve-function`），所以两侧
都造新函数就错。另外 `race`/`all`/`any` 的「元素函数」不必走 `PromiseResolve`——`race` 直接用
能力的那对。

#### `then` 的 getter 抛错要**拒绝**，不是抛给调用方

`NewPromiseResolveThenableJob` 第 3 步是 `Completion(Get(resolution, "then"))`，abrupt 时
`RejectPromise`。我们把异常直接抛给了 `Promise.resolve()` 的调用方（`*-poisoned-then` 五条）。

对称的一件事：**自解析**（`resolve` 拿到 promise 自己）是「拒绝」，不是抛出——规范让
`Promise Resolve Functions` 做 `RejectPromise` 并返回 `undefined`；而
`Promise.resolve(C, x)` 里的 `Call(resolve, …)` 本身仍要 `?`（用户 resolve 抛错要传播，
`resolve/capability-invocation-error`）。

#### 三个小的

`Promise.withResolvers` 用 **`this`** 作构造器（`NewPromiseCapability(this)`），早先只认内在
`%Promise%`；`Promise(...)` 不带 `new` 是 `TypeError`；`Promise.try` 的兑现路径走
`PromiseResolve(C, result)`，所以 `Promise.try(() => p) === p`。

### 4.60 模块 String：`ToNumber` 而不是 `to_number`（✅ 已修，+39 例）

全量 **18042 → 18081（98.5%）**，逐用例 **+39 / −0**；String 目录 33 → 1 条失败。

#### `Value::to_number` 是「总函数」，规范要 `ToNumber`

这一批反复出现的形状：参数转换用了**不会跑用户代码**的 `Value::to_number`，于是
「抛错的 `valueOf` 该让调用失败」「`Symbol` 该是 `TypeError`」这两件事全丢：

| 位置 | 后果 |
|---|---|
| `substring(0, new Boolean(2))` | `NaN` → 空串（应 `"a"`） |
| `slice(0, obj)` / `lastIndexOf(s, obj)` | 抛错的 `valueOf` 被吞 |
| `String.fromCharCode(Infinity)` | `as i64` 饱和成 `65535`，`ToUint16` 该给 `0` |
| `String.fromCodePoint(Symbol())` | 该先 `ToNumber` 抛 `TypeError`，而不是 `RangeError` |

同一条规则的第四种表现：`Symbol.prototype[@@toPrimitive]` 返回的是**描述字符串**而不是
Symbol，于是 `String(Object(Symbol()))` 该抛却成功了。

#### `startsWith`/`endsWith`/`includes` 要 `IsRegExp`

三个方法开头都是 `IsRegExp(searchString)`，真则是 `TypeError`。它是 `IsRegExp`（会读
`@@match`）而不是内部槽，所以那个 getter 抛错也要传播。

#### 其余

* `repeat` 的 `count` 走 `ToIntegerOrInfinity`（Symbol → `TypeError`，`Infinity` →
  `RangeError`），并且拒绝造出不可能长的字符串；
* `String.raw` 的 `length` 也要 `ToLength`（Symbol → `TypeError`），拼装按**码元**进行；
* 模板的 `raw` 要**规范化行终止符**：源里的 `\r\n` 与孤立 `\r` 都是 `\n`（V8 一致，原先
  的单测断言是错的，一并改了）；
* `[]` 在非 `u` 模式下是**空**字符类（Annex B），此前被当成「首位的 `]` 是字面量」；
* `\k` 只有在**模式声明过命名组**时才是命名引用，否则是 Annex B 的 identity escape
  （`/\k<x>/` 匹配 `k<x>`）；
* `String(Symbol())` 给描述字符串，但 `new String(Symbol())` 是 `TypeError`。

### 4.61 二元运算的求值次序，以及两条「同一规则写了两遍」（✅ 已修，+16 例）

全量 `test/language` **23589 → 23604（99.4%）**，`test/built-ins` **18350 → 18351（100%）**，
逐用例 **+16 / −0**。

#### （a）非 `+` 的算术只要两次 `ToNumeric`，不是四步

§13.15.3 对 `-`、`*`、`/`、`%`、`**`、`&`、`|`、`^`、`<<`、`>>`、`>>>` 的求值是两句：

```
1. let lnum be ? ToNumeric(lval)
2. let rnum be ? ToNumeric(rval)
```

而实现里先跑了一遍 **`ToPrimitive` 过两边**、再各自 `ToNumber`：

```rust
let left = self.primitive_of(raw_left)?;
let right = self.primitive_of(raw_right)?;   // ← 这一次不该在这里发生
```

`ToNumeric` 自己就会做 `ToPrimitive`（带 number 提示），所以那两行是多余的第 0、1 步。多余的
部分**可观察**，两种方式：

| 断言 | 规范期望 `trace` | 我们答的 |
|---|---|---|
| `?ToNumeric(lhs) throws`（右侧 `valueOf` 也抛） | `123` | `1234` —— 右侧 `valueOf` 跑了 |
| 同上，异常类型 | 左侧的 `TypeError` | 右侧抛的 `Test262Error` |

第二种更值得记：**不是"多跑了一次"，是"答错了哪一个异常"**。改成 `numeric_operand`（
`ToPrimitive(number)` + 保留 bigint）之后一处修复覆盖 11 个目录的 `order-of-evaluation`。

`numeric_operand` 里必须**保留 bigint** 而不是一律折成 `ToNumber`：`Object(5n) & Object(3n)`
在两侧都还没 `ToPrimitive` 时栈上没有 bigint，折成 float 就会走 `ToNumber` 路径并报
"cannot convert bigint to number"（这是 `bigint-non-primitive` 当年修过的同一处）。

#### （b）`**` 和 `Math.pow` 是同一条 IEEE 754 `pow` 规则，只修了一处

`Math.pow` 早在某次修复里就处理了 IEEE 754-2019 与 C `powf` 的两处分歧（`1 ** NaN` 和
`(-1) ** ±Infinity` 都是 `NaN`，`powf` 答 `1`），但 `**` 运算符走的是 `arithmetic_slow` 里
自己的 `a.powf(b)`，**没有那条修正**：

```
(-1) ** Infinity   →  我们 1，参考 NaN
```

§21.3.2.26 原文就是"the result of `base ** exponent`"，所以两处必须同一个函数。抽出
`js_pow`，两个调用点都用它。

#### （c）`<<`/`>>` 的 bigint 移位：负数不是错误，是反方向

`BigInt::leftShift(x, y)` 第 1 步就是「若 `y < 0`，返回 `x / 2^-y` 向下取整」，
而 `signedRightShift(x, y)` 被**定义成** `leftShift(x, -y)`。所以：

```
5n >> -1n  →  10n        -5n << -1n  →  -3n   （向下取整，不是 -2n）
```

实现里对负的移位量直接 `RangeError: BigInt shift count must be non-negative` —— 规范里
没有这条规则。bigint 移位**唯一的界是分配**：参考实现在 `JS_BIGINT_MAX_SIZE`
（`2^20` 位）以上答 `RangeError: BigInt is too large to allocate`。

补上这条界还顺手修了一个 abort：`1n << (2n ** 40n)` 让 `Vec` 申请 **137 GB** 并杀掉进程。
`shl` 现在有 `shl_checked`，解释器在超界时答 `RangeError` 而不是交给分配器。

#### （d）`ARRAY_ELEMENT_LIMIT` 比它保护的进程还大

这是 §2 里「macOS 恒比 Linux 多 1 条」的真正根因，记在 4.32 末尾当"环境差异"已经很久了。

`Array/S15.4_A1.1_T10` 依次存 `x[2^i - 2]`，`i` 到 25 时要 `2^25` 个元素。而
`ARRAY_ELEMENT_LIMIT` 是 `2^26` **元素**× 16 字节 = **1 GiB**，runner 给每个引擎进程的地址
空间是 **512 MiB**。守卫的界比进程上限还大，所以它永远来不及返回 `false`——
"memory allocation of 536870912 bytes failed"。

降到 `2^24`（256 MiB，runner 上限的一半）之后那条用例通过。但**第一版改成了 `2^22`，结果
把一个本该 1.2 秒 OOM 的程序变成了卡死**——这一段值得单独记，因为它是同一个错的第二次。

#### （e）守卫改了之后，`embed.c` 才告诉我少了一个检查点

`m15-capi.sh --embed` 里有一段 `new Array(64 << 20).fill(0)`，配 8 MiB 的
`JS_SetMemoryLimit`，要求它答 `InternalError: out of memory`。把界降到 `2^22` 之后它超时了：

```
FAIL exit 124 vs 0
```

原因是两个缺口叠加：

1. 越过 `ARRAY_ELEMENT_LIMIT` 的写入变成**属性表**条目，而属性表不计入堆
   （`external_bytes` 里为此写过一段注释解释为什么），所以内存上限**看不见它增长**；
2. `fill` 是一个纯 Rust 的 `for` 循环，**从不返回解释器**，所以每指令一次的
   `check_memory` 检查点一次也没跑。它的 `MAX_ARRAY_LIKE` 界恰好等于 `2^26`，而 `64 << 20`
   正好是 `2^26`，`>` 不成立，于是被放行。

改动前它是"1.2 秒 OOM"，因为 6300 万次写入全部走稠密向量，而 `charge_capacity` 会记账。
界一降，同一段代码改走属性表，两条机制同时失效。

修法是给 `fill` 的循环加上 `interp.check_memory_limit()`（把私有的 `check_memory` 开一个
`pub(crate)` 入口）。现在 7 毫秒就答 `out of memory`，比原来快 170 倍。

**三条教训**：

1. **一个界同时被"上限"和"快路径"两种职责用到时，不能只顾一头。** `2^22` 满足了「小于进程
   上限」，却把大量工作推出了快路径。
2. **"容器报告自己的增长"这条机制只覆盖被报告的那几个容器。** 属性表是故意不报的，所以
   任何把它当主要存储的路径都不受内存上限约束。
3. **C 门禁是 Linux 上真跑的那四步之一**（handoff §5.0 写过）。这一轮它第二次抓到
   macOS 上抓不到的东西。

**记住这一条的形状**：一个"守卫常量"和它想保护的资源上限分处两个文件、各自被拍过一次
脑袋，就必然有一天前者大于后者。当时之所以没被发现，是因为 macOS 上 `ulimit -v` 静默失效，
限制根本没生效——**两个 bug 互相掩盖，看起来像一条环境差异**。

### 4.59 模块 Iterator：`IteratorClose` 的三件事（✅ 部分修复，+19 例）

全量 **18023 → 18042（98.3%）**。Iterator 目录 41 → 22 条失败。

#### 关闭时要抛，但不许吞掉原来那个错

`close()`（`IteratorClose`）此前对三类输入一律当成功：`return` **不可调用**、`return` 结果
**不是对象**、以及 `return` 自己抛错。前两类规范要求 `TypeError`。而多迭代器关闭（`zip`
的 `return()`）要求**继续关完**、并让**第一个**异常赢——`zip/…-close-abrupt-completion` 里
`third` 成功、`second` 抛 `ExpectedError`、`first` 抛 `Test262Error`，调用方看到的是
`ExpectedError`，而 `first.return` 仍然必须被调到。

#### `zip`/`zipKeyed` 的 `return()` 什么都不关

它们的源存在一个**列表**里（`_list`），而 `close_helper` 只看 `_source`/`_inner` 两个槽，
于是 `it.return()` 一个源都不关。补上「按逆序关全部」之后 zip 的那一族一起动了。

#### `reduce`/`join` 少了 `IfAbruptCloseIterator`

回调和元素的 `ToString` 抛错时源必须被关掉；而 `join` 的**分隔符**转换抛错要在
`GetIteratorDirect` **之前**发生——所以那时只能关 `return`，绝不能再读 `next`
（`join/closes-on-separator-coercion-exception` 同时断言这两件事）。

#### 三个小的

* `Iterator.concat(...items)` 要**当场**读每个参数的 `@@iterator`（抛错的 getter 与不可调用
  的方法都在这里炸），但**不调用**它（`get-iterator-method-only-once` 数到 1 次读、0 次调用）；
* `Iterator.prototype[@@toStringTag]` 是**访问器**，不是数据属性；
* `flatMap` 的回调返回**字符串原始值**是 `TypeError`（`String` 包装对象则正常展开），
  `reduce` 无初始值时回调的索引从 1 开始。

### 4.58 模块 Function：`toString` 的源码区间（✅ 已修，+52 例）

全量 **17971 → 18023（98.2%）**，逐用例 **+52 / −0**。Function 目录 **345 → 496 中 494 通过**。

#### 严格函数的 `caller`/`arguments`

§10.2.5/§10.2.4：宽泛（sloppy）函数对这两个名字答 `undefined`，**严格**函数落到
`Function.prototype` 上那对 `%ThrowTypeError%` 访问器并抛错。判据是**函数体自己的**模式——
`function f(){"use strict";}` 在 sloppy 脚本顶层也是严格的——所以从编译好的代码里读，
不能从外层上下文推。之前只按「是不是构造器」分类，于是 `Function/15.3.5.4_2-*gs` 那 23 条
（`onlyStrict`，函数全是严格的）全部拿 `undefined`。

#### `"use strict"` 追溯式地让参数表严格

参数表在读到函数体的指令之前就解析完了，那时 `self.strict` 还是外层的值。所以
`function(eval){"use strict"}` / `Function("eval", "\"use strict\";")` 的早期错误漏了。
拿到 `strict_seen` 之后要把参数名重查一遍（`eval`/`arguments`/`let`）。

#### `Function.prototype.toString` 的源码区间

* **`static` 不属于方法的文本**。规范的方法文法包含 `async`/`*`/`get`/`set`，唯独不含
  `static`，所以记录区间时从 `static` **之后**开始。
* **类是构造函数对象本身**，所以 `A.toString()` 报整个类定义，而构造器方法的 `span`
  （行表与 `params_span` 都从它来）保持不动——新增 `Function::source_span` 专门承载
  「报告用区间」。
* **动态创建的函数报的是拼出来的文本**，不是我们编译的那段源码：§20.2.1.1 把它拼成
  `prefix + " anonymous(" + params + "\n) {\n" + body + "\n}"`。那两个换行不是装饰——
  参数或函数体以 `//` 结尾时，不换行会把 `)`/`}` 注释掉（`Function.js` 正是这么传的）。

#### 四个小的

`Function(p, body)` 里**参数先** `ToString`（`A3_T1` 用抛异常的值把顺序钉住），并且用会跑
用户代码的 `interp.to_js_string` 而不是总函数的 `Value::to_js_string`（后者对对象答
`[object Object]`，拼出来的参数表根本没法解析）；`Function().name` 的 `configurable` 是
`true`；`GetIteratorDirect` 的 `next` 不可调用要立刻 `TypeError`；派生构造函数返回
**非 undefined 的原始值**是 `TypeError`（`return;` 仍然合法）。

### 4.57 模块 Object：`ToObject` 到处都在（✅ 已修，+61 例）

全量 **17910 → 17971（97.9%）**，逐用例 **+61 / −0**。Object 目录 **3351 → 3409（100%）**。

#### 一个反复出现的形状：静态方法忘了 `ToObject`

`Object.keys`/`getOwnPropertyNames`/`getOwnPropertyDescriptor`/`getOwnPropertySymbols`/`values`/
`entries`/`getPrototypeOf` 都在最前面做 `ToObject(O)`。旧代码对原始值走了**手写的**快捷分支：

* `Object.keys("ab")` 手写了一串索引（对），但 `Object.keys(null)` 于是**不报错**（错）——
  `ToObject` 该抛的 `TypeError` 没了；
* `Object.getPrototypeOf(0)` 答 `Object.prototype`，规范要 `Number.prototype`（包装对象自己的原型）；
* `Object.getOwnPropertyDescriptor("foo", 0)` 直接拒绝原始值，而它应该答包装对象的索引描述符。

统一改成 `interp.object_from(&arg(args, 0))?` 之后七个方法一起通。

#### `EnumerableOwnProperties` 的键列表是快照，可枚举性是**逐个**问的

§7.3.23 先取 `[[OwnPropertyKeys]]` 的快照，再对每个键**当场** `[[GetOwnProperty]]`、判可枚举、然后
`Get`。旧代码先把可枚举键**全部**筛出来再逐个取值，于是：陷阱顺序变成
`ownKeys, gOPD:a, gOPD:b, gOPD:c, get:a, get:b, get:c`（应为交错）；而一个
让**后面**的键变成不可枚举的 getter 也失效了（`entries/observable-operations`、
`getter-making-future-key-nonenumerable`）。

#### `defineProperty` 的三处「差一步」

| 现象 | 原因 |
|---|---|
| `{get: undefined, set: undefined}` 读回来是数据属性 | 「有 [[Get]]」是**存在性**判断，不是「值不是 undefined」 |
| `Object.defineProperty(arguments, "0", {value:20, writable:false})` 不改参数 | 规范的步骤 4.a（把值写回映射）**在** 4.d（断开映射）**之前** |
| `defineProperty(a, 4294967294, {value:100})` 的 `a.length` 仍是 0 | 稀疏索引的 define 也要 `length = index + 1`，与描述符的属性形状无关 |
| 拒绝截断时 `length` 仍可写 | `ArraySetLength` 步骤 3.i：拒绝时**仍**应用 `[[Writable]]: false` |

#### 数组的 `length` 在键列表里的位置

`length` 是数组出生就有的自有属性，所以 `[[OwnPropertyKeys]]` 里它排在**所有后加的字符串键之前**：
`arr.a = 1; Object.defineProperty(arr, "length", …)` 之后是 `["length", "a"]`。它是合成出来的、
不在属性表里，旧代码于是在末尾补一个。

#### `for…in` 跳过洞

`for…in` 对数组的密集元素补 `"enumerable": true`，但它把**洞**也补了——而「洞」正是「该索引有记录
描述符」的实现方式，于是 `Object.defineProperties(arr, {0: {value: 1001}})`（不可枚举）之后
`for…in` 仍然报 `"0"`。

#### 其余五处

* `Object.assign` 要复制**符号键**（并且决定冻结目标是否抛错）；
* `Object.freeze` 对**可调整大小** `ArrayBuffer` 上的视图一律 `TypeError`（§10.4.5.3：不是
  固定长度就不能 preventExtensions），长度为零也一样；
* `Object.getOwnPropertyDescriptors` 的结果是**普通**对象（有 `Object.prototype`），只有
  `Object.groupBy` 的桶才是 null 原型；
* `GetIteratorDirect` 读到的 `next` 不可调用要**立刻** `TypeError`，不能等到步进（否则
  `return` 先被调到）；
* `new (class O extends Object {})({a:1})` 不带参数：§20.1.1.1 步骤 1 要求
  `new.target` 不是内在 `%Object%` 时走 `OrdinaryCreateFromConstructor`，参数被忽略。

### 4.56 模板里的 `${{…}}`、`f(x = 1)`，以及命名组的三个方向（✅ 已修，+38 例）

全量 **17872 → 17910（97.6%）**，逐用例 **+38 / −0**。这一批按**模块**推进（RegExp），
过程中挖出两个与正则无关的通用 bug。

#### 括号里的模板字面量：`arrow_follows_paren` 不认识 `${`

判断 `( … )` 是不是箭头函数参数表，靠一次**纯 token 走查**（数括号，看配对的 `)` 后面是不是
`=>`）。走查不认识模板字面量：`` `${…}` `` 的 head chunk 是**一个** token，紧跟其后的 token
是替换表达式的第一个 token，所以那个 `}` 被当成「闭括号」把层级减一；更糟的是走查继续把模板
剩余文本当代码来词法分析，遇到结尾的反引号又开一个新模板，最后报
`unexpected end of string`。

于是 **任何**含 `${…}` 的模板字面量只要出现在括号里就炸——`(function(){ let s = \`${1}\`; })()`
是最小复现。影响面远超正则：`harness/deepEqual.js` 整份文件因此无法解析，而它是
`match-indices` 等一批用例的 include。

#### `f(x = 1)` 在函数里调用到 `undefined`

`discard_value`（「这条语句的值丢掉」）被 `assign` 用 `std::mem::take` **无条件**消费，而它的
本意只适用于「语句本身就是那个赋值」。语句是 `f(x = 1)` 时，标志是给**调用**的，嵌套的赋值却
把它吃掉了：于是赋值不 `dup`、不留值，`call` 少一个实参、把**被调用者**当参数吃掉，报
`TypeError: undefined is not a function`。

修法是把「是不是语句自己的表达式」这件事在 `expr()` 入口取走、存到 `Compiler::discard_root`，
只有 `expr_inner` 直接分派到 `ExprKind::Assign` 时才交给 `assign`。顶层脚本一直是对的（脚本的
值要做求值结果），只有函数体内部触发，所以长期没被发现。

#### 命名组：三个方向各差一步

* **`\k<name>` 根本没实现**。`\k` 落进 identity escape，成了字面量 `k`，于是
  `/(?<a>.)\k<a>/` 永远不匹配。规范里它是**命名反向引用**，并且**可以前向引用**
  （`/\k<a>(?<a>x)/` 合法），所以名字必须在真正解析**之前**扫一遍——`scan_group_names`
  按解析器同样的规则数捕获组、跳过转义与 `[…]`。没有命名组时 `\k` 仍是 Annex B 的
  identity escape（`u` 模式下则是 SyntaxError）。
* **组名里的 `\u` 转义**。`(?<\u{1d4d1}>)` 与 `(?<𝓓>)` 是同一个组，但名字是
  `IdentifierName`，转义要**先解码再校验**。先校验源码字符等于放行一切转义（`\`、`u`、数字
  都「像」标识符字符），于是 `(?<\u{1f98a}>)`（狐狸 emoji）被当成合法名字。解码顺带把
  `\ud835\udcd1` 这样的代理对合成一个码点。校验用的是 `ID_Start`/`ID_Continue` 的近似
  （`Other_ID_Start` 加 ZWNJ/ZWJ）——`(?<_\u200C>x)` 是合法的。
* **`groups` 是 `CreateDataProperty`，不是 `Set`**。`Array.prototype.groups` 上装了 setter
  就会被调到；规范里 `exec` 结果的全部命名属性都是 Define。顺带
  `indices.groups` 在无命名组时也**必须**是自有的 `undefined`。

#### 替换模板里的 `$<name>` 要按**模板**取值

`GetSubstitution` 的第 3 步是 `ToObject(namedCaptures)`，第 2.c.iii 步是
`Get(namedCaptures, groupName)`——所以名字来自**模板里写的**，不是 groups 对象的自有键：可以
沿原型链找到（`groups-object-subclass` 把 `b` 放在原型上），也可以作用在**原始值**上
（`groups: "123"` 时 `$<length>` 读到 3），而 `groups: null` 是立刻 `TypeError`（`ToObject`）。

#### 后行断言要按反向匹配来读

规范的后行断言是**从右往左**匹配的，用正向匹配 + 尝试每个起点来模拟时，有三处要分别对齐：

| 现象 | 对齐方式 |
|---|---|
| `(?<=(?<a>\w)+)f` 的捕获是 `a`（最左那一次迭代） | 贪婪无上界的体**从最远起点**试起 |
| `(?<=(..|...|....))` 优先 `..` | 其余情形**从最近起点**试起 |
| `lookBehind/do-not-backtrack`：体匹配成功后不再换起点 | 起点选择是**原子的** |
| `(?<=(?<a>\w){3})` 是 `c` 而非 `e` | 后行断言体内「先写先得」，且不重置内层捕获 |

为此 `Matcher` 多了一个 `in_lookbehind` 标记。

### 4.55 数组方法的「不物化」：`length` 是索引空间，不是缓冲区（✅ 已修，+28 例）

全量 **17844 → 17872（97.4%）**，逐用例 **+28 / −0**。

`LengthOfArrayLike` 把 `length` 钳到 `2^53 - 1`，而从这一头到那一头**没有任何东西**——
合法的数组型对象可以是「长度九千万亿、只放了三个元素」。旧实现把 `length` 当成要分配的
元素个数（`receiver_copy` / `padded_elements`），于是这些用例统一死在
`RangeError: array-like length is too large to copy`。

规范里从来没有「先物化」这一步：`slice` 只碰 `start..end`，`splice` 的移位循环只跑
`|actualDeleteCount − itemCount|` 次，`reverse` 从两端各走一步。改成索引循环之后这些
数字全部成立，而且**没有任何一条用例需要真的遍历 `2^53` 个下标**。

#### 四处「差一格」

| 位置 | 错在哪 | 用例 |
|---|---|---|
| `slice` | 校验了**接收者**的 `length`，而 §23.1.3.28 只造 `end − start` 长的数组 | `length-exceeding-integer-limit` |
| `reverse` | `middle = ⌊len/2⌋`；长度为 1 时循环一次都不该跑，旧代码无条件回写全部元素 | `array-has-one-entry`（冻结的 `[1]`） |
| `splice` | 尾部删除区间取 `len−actualDeleteCount`，应为 `len−actualDeleteCount+itemCount` | `S15.4.4.12_A1.1_T2` 丢了刚移过去的元素 |
| `splice` | `length` 用 `Value::Int(new_length as i32)` 写回，`2^53−1` 变成 `-1` | `clamps-length-to-integer-limit` |

`ArraySpeciesCreate` 的 `ArrayCreate(length)` 上界（`2^32−1`）也是这一批补的：它必须校验，
但**只在「我们自己造数组」时**校验——物种可以是一个完全忽略长度参数的函数
（`splice/create-species-length-exceeding-integer-limit` 的物种返回一个短代理，期望拷贝
循环照跑）。

#### `HasProperty` 有第二份实现

`Interp::has_property_key` 曾是 `has_own_or_inherited` 的手抄副本，用
`[[GetOwnProperty]]` 走链——对**代理**来说那跑的是 `getOwnPropertyDescriptor` 陷阱，
不是 `has` 陷阱。`length-exceeding-integer-limit-with-proxy` 直接把陷阱日志读回来对账，
于是 `Has:0` 的位置上是 `GetOwnPropertyDescriptor:0`。删掉副本、转发给
`has_own_or_inherited` 之后，数组方法看到的代理行为和 `in` 完全一致。

#### 元素快路径必须问一句「原型上有没有下标」

`push`/`reverse` 直接写元素向量，而 `Set` 在**洞**上的第一步是查原型链。所以
`Object.defineProperty(Array.prototype, "0", {set})` 之后 `array.push(1)` 必须调用那个
setter——旧代码写进了向量。判据是 `prototype_chain_has_indexed_property`：沿链找任何
自有下标键（原型上几乎不存在，所以每次调用扫一遍就够）。

#### `Array.prototype.toString` 不是 `join`

§23.1.3.33 是 `Get(O,"join")`，不可调用就退回 **内在的**
`%Object.prototype.toString%`（不是 `Object.prototype.toString` 这个属性——有测试先
`delete` 掉它）。直接调 `join` 让 `toString.call(true)` 答 `""` 而不是
`[object Boolean]`。

#### 剩下几处

* `join`：`len` 在 `ToString(separator)` **之前**读（可调整 `ArrayBuffer` 的副作用）。
* `@@iterator` 的描述符：`Property::data` 让所有属性可枚举，`verifyProperty` 会读回来。
* `reduce`：「有初始值」是 `argCount > 1`，不是「值不是 `undefined`」。
* `toSpliced`：无参数时 `itemCount = 0` ⇒ 一个都不删；两级上界（`2^53−1` 是
  `TypeError`，`2^32−1` 是 `RangeError`）；拷贝用 `Get` 而非 `HasProperty`（洞会变成自有的
  `undefined`）。
* `create_data_property_or_throw` 对代理既不走元素快路也不预查 `gOPD`——两者都会多跑陷阱。

### 4.54 「活」的集合与迭代器，以及「槽」不是「属性」（✅ 已修，+83 例）

全量 **17761 → 17844（97.2%）**，逐用例 **+83 / −0**。

这一批的主线是 §4.53 的另一半：上次修的是「读内部槽代替脚本可见的操作」，
这次是**该是内部槽的地方用了普通属性**，以及**该「活」的地方用了快照**。

#### 属性不是内部槽

`Map`/`Set`/数组的迭代器把状态放在 `_source`/`_index`/`_kind` 三个**普通属性**上。
规范要求它们不可见，两条 test262 各钉一个方向：

* `iterator.next.call({})` 必须是 `TypeError`
  （`MapIteratorPrototype/next/does-not-have-mapiterator-internal-slots`）；
* `Object.create(iterator).next()` 也一样 —— 从原型链上继承来的副本不是状态
  （`ArrayIteratorPrototype/next/non-own-slots`）。

普通属性两种都过不了：空对象上读不到、`Object.create` 却能读到。改成
`internal_get`（只查自有槽）之后两条一起通。三个匿名槽名也顺手对齐了规范的叫法。

#### 迭代器和 `forEach` 必须是「活」的

规范里 `%MapIteratorPrototype%.next` **每一步**都重新读 `[[MapData]]`，所以
`set.add(3)` 在 `next()` 之后是可见的（`SetIteratorPrototype/next/iteration-mutable`）。
我们先快照成数组再遍历，于是加进去的元素永远看不到。

要「活」就绕不开 `[[MapData]]` 的删除语义：**删除是把槽置空，不是把后面的往前挪**。
原有的 `retain` 会把列表压紧，正在跑的下标就会跳过一个元素
（`Map/prototype/forEach/deleted-values-during-foreach`：删掉 `a` 之后 `b` 被跳过）。
所以 `Collection` 的 `entries` 变成 `Vec<Option<(Value, Value)>>`，`delete` 置 `None`，
`set`/`add` **追加**而不是重建（`iterates-values-deleted-then-readded` 要求
删掉再加的元素在**新位置**被访问到）。读取方仍拿过滤后的列表，只有迭代器和 `forEach`
看得到空槽。

#### 计数参数的四个边界

`take`/`drop`/`chunks`/`windows`/`includes` 的参数校验，规范分三档：

| 输入 | `chunks`/`windows`/`includes` | `take`/`drop` |
|---|---|---|
| 字符串 `"2"` | **`TypeError`**（不跑 `ToNumber`） | 接受（跑 `ToNumber`） |
| `NaN` | `TypeError` | `RangeError` |
| `Infinity` | `RangeError` | 接受 |
| `2**32` | `RangeError`（上界是 `ToUint32` 的） | 接受 |
| `2**53` | `RangeError` | `RangeError` |

漏掉的两条是 `chunks`/`windows` 的 **`2^32 - 1` 上界**（`chunks(2**32)` 该抛
`RangeError` 而我们接受了）和 `includes` 的 `2^53 - 1` 上界。另外校验失败时的
`IteratorClose` 如果自己抛错，**原错误要赢**（`argument-validation-failure-close-throws`）——
`close_receiver(...)?` 里的 `?` 把 getter 的异常漏了出来。

`windows` 的第二个参数 `undersized` 之前完全没实现（"任何值都 `TypeError`"），
现在按 §24.5.4.9 认 `"only-full"`（默认）与 `"allow-partial"`，并且校验顺序是
`windowSize` 先、`undersized` 后。

`take` 的关闭时机也错了一格：`take(1)` 的第一 `next` 就调了 `return`，而规范是在
**下一次** `next`（generator 重新检查 `remaining <= 0` 时）才关。
`take/exhaustion-calls-return` 让 `return` 抛错，正好把这两格分开。

#### `Promise.prototype.finally` 走的是 `Invoke(then)`，不是内部捷径

`thenFinally` 的最后一步是 `Invoke(promise, "then", « valueThunk »)`，`promise` 是
`PromiseResolve(C, result)`。我们用的是内部的 `PerformPromiseThen`，于是回调返回一个
**换过 `then` 的** thenable 时，那个 `then` 从未被调用
（`resolved-observable-then-calls` 数到了 0 次而不是 1 次）。

同时补了三个细节：
* 只挂**兑现**处理器。返回一个会拒绝的 promise 必须让整条 `finally` 拒绝，
  而不是被吞掉后放行原值（`seq` 少了 `4,5` 两步）；
* `onFinally` **不可调用**时，传给 `then` 的两个参数就是它本身，不是包一层的 shim；
* 给 thenable 的那对 resolve/reject 用 `JsObject::function` 建的，`length` 是 0，
  规范要求 1（`resolved-observable-then-calls-argument`）。

#### `ArrayBuffer.prototype.slice` 的 species

原来直接 `new_object` 造一个内在 buffer，于是 `SpeciesConstructor` 的六条用例全部
「通过得毫无意义」。现在按 §25.1.5.3 走 `SpeciesConstructor(O, %ArrayBuffer%)` +
`Construct(ctor, «newLen»)`，并补上三个 `TypeError`：物种答案不是 `ArrayBuffer`、
是**同一个** buffer、比要拷贝的区间**短**。默认构造器必须是**内在** `%ArrayBuffer%`——
从 `O.constructor` 读来的话，`@@species` 为 `null`/`undefined` 时回退到的是用户那个对象。

顺带：`ArrayBuffer()` 不带 `new` 是 `TypeError`（§25.1.3.1 步骤 1），
之前它是个能用的普通调用。

#### 五个小的

* `isPrototypeOf` 走的是静态原型槽，代理的 `getPrototypeOf` 陷阱看不到
  （`arg-is-proxy`）—— 和批次 B 那九个内部方法同一个错，只是方向相反；
  而且 §20.1.3.4 的**步骤 1（`V` 不是对象就返回 `false`）在 `ToObject(this)` 之前**，
  所以 `isPrototypeOf.call(null, 10)` 是 `false` 不是 `TypeError`。
* `__defineGetter__`/`__defineSetter__` 的 `[[Enumerable]]` **恒为 `true`**（B.2.2.2），
  而且 `DefinePropertyOrThrow` 的拒绝要抛 `TypeError`。后者暴露了一个更底层的问题：
  传整份 `Property` 会跳过 `ValidateAndApplyPropertyDescriptor`，得传**部分**描述符。
* `__lookupGetter__`/`__lookupSetter__` 碰到自有的**数据**属性就答 `undefined` 并停下，
  不该继续往上找。
* `hasOwnProperty` 是 `ToPropertyKey` **在** `ToObject` 之前。
* `Boolean.prototype` 没有 `toLocaleString`（§20.4.3 只有 `toString`/`valueOf`）——
  我们有，而且指向 `boolean_to_string`，于是 `true.toLocaleString()` 绕过了被覆盖的
  `toString`。

### 4.53 「内部槽」和「脚本可见的操作」是两回事（✅ 已修，+170 例）

全量 **17591 → 17761（96.8%）**，逐用例 **+170 / −0**。

这一批修的是四簇排期里最大的失败（`Object/prototype/toString` 10、`Date` 26、
`String/prototype/split` 15、`TypedArray/prototype/set` 25），但真正的收获是发现
**同一个错误形状在八处重复**：规范说要调用一个**能跑脚本的操作**，我们直接读了**内部槽**。

#### 那个形状

```js
// 规范                        // 我们原来的做法
LengthOfArrayLike(x)            x.array_length().unwrap_or(0)
IsArray(x)                      x 恰好是 ObjectKind::Array
ToObject(this)                  this 已经是对象才继续
[[GetPrototypeOf]]()            x.proto()
ToNumber(wrapper)               wrapper 的 _value 槽
ToString(wrapper)               wrapper 的 _value 槽
[[Delete]] / CreateDataProperty  返回 false 就当没发生
```

读内部槽更快，而且**在普通对象上答案一模一样** —— 差别只在
**代理**（内部槽是空的）、**用户 getter**（不跑）、**取消的代理**（该抛错）和
**包装对象**（`valueOf` 被换掉了）。所以这些用例全是「同一族里那几条特别的」。

| 位置 | 症状 | 用例 |
|---|---|---|
| `JSON.parse` reviver 的数组长度 | 代理的 length 读成 0，整条分支被跳过 | `reviver-array-delete-err` 等 4 |
| `JSON.stringify` 的 replacer 数组 | 代理的 replacer 读成空表，输出 `{}` | `replacer-array-proxy` 等 4 |
| `JSON.stringify` 的数组值 | 代理包着的数组输出 `[]` | `value-array-proxy` |
| `JSON.stringify` 的 `space` 包装对象 | `new Number(1)` 不缩进 | `space-number-object` 等 3 |
| `set __proto__` | 环、不可扩展都静默忽略 | `set-cycle` 等 6 |
| `get __proto__` | 代理的 `getPrototypeOf` 陷阱不跑 | `get-abrupt` |
| `Object.prototype.valueOf` | 原始值原样返回，`typeof` 是 `"boolean"` | `S15.2.4.4_A12` 等 6 |
| `isNaN`/`isFinite` | `valueOf` 不跑，Symbol 不抛 | 18 |
| `parseInt`/`parseFloat` | 包装对象不拆 | 9 |

#### `Object.prototype.toString`：两个半句的顺序就是全部

规范是**先算 `builtinTag`（步骤 4–14）再读 `Get(O, @@toStringTag)`（步骤 15）**，
且 tag 只有是**字符串**时才生效。三条推论各值一族用例：

* `ToObject(this)` 在**读 tag 之前**，所以 `Boolean.prototype[@@toStringTag] = "test262"`
  能让 `toString.call(true)` 答 `[object test262]`。原来只在 `this` 已是对象时读 tag。
* 非字符串的 tag 退回 `builtinTag`，而且**查找在第一个找到的属性处就停**，不会继续往上
  找字符串。所以把 `genFn.prototype` 的 tag 换成返回 `{}` 的 getter 必须答
  `[object Object]`（上面还有 `%GeneratorPrototype%` 的 `"Generator"`）。
* `builtinTag` **先**算，于是 `IsArray` 跑在**还活着的**代理上：
  `proxy-revoked-during-get-call` 在那个 get 陷阱里撤销代理，仍要求 `[object Array]`。

顺手纠了一个自己造的错：`builtinTag` 只认规范列的槽
（Array/Arguments/Function/Error/Boolean/Number/String/Date/RegExp），
`Map`/`Set`/`Promise`/生成器的 `Object` 是**从 `@@toStringTag` 来的**，
删掉 tag 就该是 `[object Object]`。原来把 `ObjectKind` 当成 `builtinTag` 用，
把这个区别抹平了。

#### `%IteratorPrototype%` 的三个下位原型是三个对象

`Map`、`Set`、`String` 的迭代器复用了数组迭代器的机器，而那个函数把 tag 写死成
`"Array Iterator"` —— 于是**每个迭代器的 `Object.getPrototypeOf` 都是同一个对象**，
`new Map().keys()` 报 `[object Array Iterator]`。tag 是原型身份的一部分，
所以这一处也让 `MapIteratorPrototype/Symbol.toStringTag` 之类的用例无解。

顺带修了 `[...str]`：字符串迭代器必须按**码点**走，`[... "𝌆"]` 是
`["𝌆"]` 而不是两个孤立代理项。

#### `Wtf8` 一路到底

`encodeURIComponent("\ud800")` 是 `URIError`，`decodeURIComponent("\ud800")` 原样返回 ——
两条都要求未配对的代理项**活到**需要拒绝/保留它的那一刻。中途过一遍 Rust `String`
会把它折成 U+FFFD，于是前者变成 `%EF%BF%BD`、后者变成替换字符。三个 URI 函数和
`escape`/`unescape` 现在全程 `Wtf8`。

`decodeURI` 还要**原样保留转义的大小写**：`decodeURI("%3b")` 是 `"%3b"`，不是 `"%3B"`
（`S15.1.3.1_A3_T2`）。所以转义连它来自的**源区间**一起记下来。

#### 三个小的

* `Date.prototype[@@toPrimitive]` 是**符号键**的，而 `define_method` 拿的是字符串键 ——
  `"[Symbol.toPrimitive]"` 成了一个普通属性名，`typeof d[Symbol.toPrimitive]` 是
  `undefined`。整个 18 例目录卡在第一条断言上。
* `new.target` **会漏**。`construct` 把 new.target 停在 `pending_new_target` 里等
  `push_frame` 取走，但**原生函数没有栈帧**，那个值就留在那儿 ——
  原生构造函数里再调一个普通的原生函数，后者看到的 `new.target` 是外层 `new` 的。
  加 `active_new_target`：`call_value` 的两个原生分支把停的值取走并换上，调用结束再换回。
  `Reflect.construct(ArrayBuffer, [8], Object)` 的原型、`Proxy` 的「必须 new」都靠它。
* `%TypedArray%.prototype[@@toStringTag]` 是**取值器**且 `name` 必须叫
  `get [Symbol.toStringTag]`；它对任何非对象都答 `undefined` 而不是抛错。

### 4.52 生成器的原型链少一层，`%AsyncIteratorPrototype%` 根本不存在（✅ 已修，+61 例）

`GeneratorPrototype` 14→**0**、`GeneratorFunction` 5→**0**、`AsyncGeneratorPrototype` 23→**0**、
`AsyncGeneratorFunction` 6→**0**、`AsyncIteratorPrototype` 13→**0**，
逐用例 **+61 / −0**（全量 17530 → 17591）。

这批失败在排期里被标成「回归风险最高」，理由是改原型链会让一批「因为链一样错而恰好通过」的
用例翻红。**实际 −0**，原因见最后一节。

#### 正确的链是四层，不是两层

test262 取 `%AsyncIteratorPrototype%` 的标准写法是

```js
const AsyncIteratorPrototype =
  Object.getPrototypeOf(Object.getPrototypeOf(generator.prototype));
```

两个 `getPrototypeOf` 就说明同一件事：**每个生成器函数有自己的 `prototype` 对象**，生成器
实例的 `[[Prototype]]` 是它（`OrdinaryCreateFromConstructor`），而 `%GeneratorPrototype%`
是它的原型。

| 层 | 同步 | 异步 |
|---|---|---|
| 实例 | `g()` | `ag()` |
| ↓ | **`g.prototype`**（每个函数一个，空对象） | **`ag.prototype`** |
| ↓ | `%GeneratorPrototype%`（next/return/throw/constructor/@@toStringTag） | `%AsyncGeneratorPrototype%`（同左） |
| ↓ | `%IteratorPrototype%`（helper 方法） | **`%AsyncIteratorPrototype%`**（只有 `@@asyncIterator` 和 `@@asyncDispose`） |
| ↓ | `Object.prototype` | `Object.prototype` |

我们缺的正是**加粗的那两层**：实例直接挂 `%GeneratorPrototype%`，异步那侧连
`%AsyncIteratorPrototype%` 都没有（`@@asyncIterator` 被塞进了 `%AsyncGeneratorPrototype%`）。
另一个方向也错了一次：`%AsyncGeneratorFunction.prototype%` 的 `[[Prototype]]` 是
`%Function.prototype%`（§27.4.3.1），我们插了一层 `%AsyncFunction.prototype%` ——
一个 `async function*` **不是** async function。

#### 三个「我以为」和一个「spec 说没有」

1. **`%GeneratorFunction.prototype%.prototype` 是 `%GeneratorPrototype%`**，不是
   「每个函数一个的那个对象」。`GeneratorFunction/prototype/prototype.js` 的断言
   `GeneratorFunctionPrototype.prototype === Object.getPrototypeOf(g.prototype)` 只有在这一
   读法下成立 —— 我第一版把它接成了 per-function 对象，两个都错位。
2. **per-function `prototype` 没有 `constructor`**。§27.3.3.1 是
   `OrdinaryObjectCreate` + `DefinePropertyOrThrow("prototype")` 两步，**没有** `MakeConstructor`，
   所以对象是空的。参考实现也一样（`Object.getOwnPropertyNames(g.prototype)` 是 `[]`）。
   沿用普通函数的 `install_function_prototype` 会顺手加一个 `constructor`。
3. **`%GeneratorPrototype%.constructor` 是 `%GeneratorFunction.prototype%`**，不是
   `%GeneratorFunction%`，且属性是 `{w:false, e:false, c:true}`。
4. `%GeneratorPrototype%` **没有**自有 `@@iterator`：它从 `%IteratorPrototype%` 继承，
   那个 `@@iterator` 答 `this`，已经够生成器当自己的迭代器。我们多装了一个（只在
   `getOwnPropertySymbols` 里看得见）。

#### `with_attributes` 第三次咬人

`Property::with_attributes(v, writable, enumerable)` 把 `configurable` 绑在 `writable` 上。
同一个 helper 这一批又错了两次：`%GeneratorFunction%.prototype.constructor` 与
`%AsyncGeneratorFunction%.prototype.constructor`（要求 `{w:false,c:true}`，得到 `{w:false,c:false}`），
以及动态构造函数的 `name`（`GeneratorFunction().name`，要求可配置）。都换成
`Property::name_or_length`。

#### 异步生成器的三个方法：`reject`，不是 `throw`

`%AsyncGeneratorPrototype%.next/return/throw` 的 `this` 校验失败时，规范走
`IfAbruptRejectPromise`：**返回一个已 reject 的 promise**，而不是同步抛。
`this-val-not-object.js`/`this-val-not-async-generator.js` 各三条（三个方法各一份）计的就是这个。

顺带发现**同步与异步生成器共用 `ObjectKind::Generator`**，判别不出彼此：
`%AsyncGeneratorPrototype%.next.call(syncGenerator)` 会去跑同步生成器的函数体。加 `is_async`
字段解决。

#### 拆开的状态机把请求队列弄丢了

为了「把栈帧从对象里取出来」，`resume_generator_detailed` 用 `mem::replace` 把整个
`GeneratorState` 换成一个占位符。于是**函数体执行期间**，对象上的状态是占位符：

* `async_busy` 是 `false`、`phase` 是 `Executing` → 体里再调 `next()` 会当场被当成新请求
  去跑（而帧已经被取走，报错）；
* 即使只排队，请求也进的是占位符的 deque，函数体返回时被
  `data.kind = ObjectKind::Generator(Box::new(state))` 整块覆盖 —— promise 永不 settle。

修法两件：占位符带上 `async_busy: is_async`（于是重入的调用只是排队），以及函数体返回后
把占位符上的 `requests` 折回真实状态。规范的模型里状态始终在对象上，这正是「为了性能拆状态」
丢掉的语义。

#### `PromiseResolve(%Promise%, v)` 会读 `constructor`

`AsyncGeneratorAwaitReturn` 步骤 6 是 `PromiseResolve(%Promise%, completion.[[Value]])`，
而 `PromiseResolve` 在 `IsPromise(v)` 时要先 `Get(v, "constructor")` 并与 `%Promise%` 比较。
我们用的是「已经是 promise 就直接返回」的捷径，于是三个用例把 `constructor` 换成抛异常的
getter 之后什么都没发生：

* `return-state-completed-broken-promise` → 应以该错误 reject；
* `return-suspendedStart-broken-promise` → 同上（且断言函数体**没有**被恢复）；
* `return-suspendedYield-broken-promise-try-catch` → 错误应**抛进函数体**，被 `try { yield } catch`
  接住 —— 这条最刁：`AsyncGeneratorAwaitReturn` 在恢复函数体**之前**求值，所以 abrupt
  的 completion 是被当作 `throw` 传进去的。

修法是窄口子：只在 `return` 且值本身已是 promise 时读一次 `constructor`，abrupt 就用
`throw` completion 去恢复。

#### 最后：`yield`/`await` 不许出现在形参表里

`new GeneratorFunction("x = yield", "")`、`(function*(x = yield){})` 都必须 SyntaxError
（§15.5.1 / §15.8.1：`FormalParameters Contains YieldExpression/AwaitExpression`）。
解析器在解析形参时 `in_generator`/`in_async` 已经置位 —— 这正是 `yield` 在那里是保留字的原因 ——
所以表达式**解析成功**，早期错误一次都没报。加一个 `in_formal_parameters` 标志，
在 `parse_formal_parameters` 里保存/恢复（嵌套函数的函数体因此不受影响）。

#### 为什么这次 −0 而排期说「风险最高」

排期的担心是对的，但判断错了对象：会翻红的只有「依赖链形状错误」的用例，而这类用例本批次
里一条都没有 —— 原来通过的那些生成器用例断言的是**行为**（`next()` 的返回值、`yield` 的顺序、
`finally` 的执行），不是链的形状。链形状的那 61 条本来就全红。

### 4.11 代理的可调用性在撤销后被丢掉（+9 例）

接线之后 `lang-diff.py` 从 SKIPPED 变成 `79/85`，唯一那条 gap 是
`test_builtin.js test_function`，暴露出三处同源的静默错答案：

```js
var p = Proxy.revocable(function f(){}, {}); p.revoke();
typeof p.proxy                              // 应为 "function"，实为 "object"
Function.prototype.toString.call({})        // 应为 TypeError，实为返回 "[native code]"
Function.prototype.toString.call(p.proxy)   // 应为字符串，见上
```

根因是 `is_callable()` 对代理的判据写成了"目标**现在**还在不在"
（`target.as_ref().is_some_and(...)`）。撤销把 `target` 置空，于是撤销后的代理
连带丢掉了 `[[Call]]`——而规范里撤销只影响 trap 转发，不影响代理本身是否可调用。

修法是**创建时记下**可调用性（`ProxyState::callable`），而不是每次从 `target`
重新推导。顺带补上 `Function.prototype.toString` 对非可调用接收者的 `TypeError`
——此前它对任何对象都返回 `[native code]`，这恰好也是"报错被当成通过"的那一类：
`assert_throws(TypeError, ...)` 在实现完全不校验时也能过。

实测 `typeof revoked.proxy === "function"` 与三处 `TypeError` 均与参考一致，
全量 +9 例（10836 → 10845），回归 0 例。

### 4.72 测试运行器只认一种 YAML 写法，26 条 `with` 用例被记成引擎错（✅ 已修，staging +107 / −0）

`test/staging` 第一次全量跑：**1091/1385（78.8%）**，294 fail。分簇之后最大的一簇是
**26 条 `SyntaxError: invalid keyword: with`**，全部集中在 `staging/sm/lexical-environment/
unscopables-*`、`staging/sm/Array/{values,unscopables}.js`、`staging/sm/regress/regress-55*`
——而这些文件**都写着 `flags: - noStrict`**。

**根因在跑器里，不在引擎里。** `Test::parse` 把元数据当「一行一个 `key: value`」读，
`flags`/`features`/`includes` 走 `flow_sequence`（只认 `flags: [noStrict]` 这种流式写法）。
而 test262 允许两种 YAML 序列写法：

```yaml
flags: [noStrict]      # 流式，值在键的那一行
flags:                 # 块式，值在后面的缩进行
  - noStrict
```

块式的键那一行是**空的**，于是 `flow_sequence("")` 给一个空列表——**静默地**。`noStrict`
没被看到，测试按严格模式跑，`with` 就成了 `SyntaxError`，跑器把它记成**引擎失败**。
`with` 一个跑得好的语法（`statements/with` 在 v0.17.13 之后是 100%），所以这条错误
只要有人看失败清单就会跳出来，而 staging 之前**根本没被跑过**——它在
`docs/test262-status.md` §3.3 的「还可以量的东西」里躺了很多版。

规模：`test/staging` 1487 个文件里 **360** 个用块式写序列；`built-ins`/`language`/`intl402`
里 **17** 个（全是 `features:`，只有在 feature 真不支持时才会出错，所以主套件的数字没被
这条污染——重跑确认 **18406/18406、23740/23740** 不变）。

**改法**（`crates/quickjs-conformance/src/bin/test262.rs`）：`sequence(value, &mut lines)`——
值在键那一行就用流式，空就往下读**缩进的** `- item`，遇到第一个不缩进的行（下一个键）停。
不缩进的 `- ` 不接续，因为元数据块里没有嵌套序列。

**一次单元测试钉住四种形状**：流式、块式、空块（后面跟着 `description: |` 的
`  - not a flag` 不能被吞成 flag）、标量值（`features: Symbol` 仍然是一个元素）。

改后 `test/staging` **1091 → 1198/1384（86.6%）**，逐用例 **+107 / −0**（没有一条变红）。
剩下 186 条的形状是 `staging/sm` 的 SpiderMonkey 老测试（`esid: pending`）：107 条
`SameValue` 差异、16 条 `'X' is read-only`、13 条 `ReferenceError`、8 条「严格模式下不许
删直接引用」等——**这是新打开的一片地，不是回归**，按 staging 的定位（提案与引擎边角）
逐簇处理，不进基线。

#### 4.72b 同一遍跑出来的两个引擎错：两个不是 generic 的方法，和一次 `new.target` 越界

同一个 commit 里还有两条真缺陷，都是「同一个模式写了两遍，其中一遍多加了检查」。

**`RegExp.prototype.toString` / `test` 多了「必须有内部槽」的检查。** 规范里两者都只要求
接收者是个对象（§22.2.6.9 是 `ToString(Get(R, "source"))` + `ToString(Get(R, "flags"))`；
§22.2.6.8 是 `RegExpExec`）。多出来的检查把三件合法的事变成 `TypeError`：

| 调用 | 参考 | 修前 |
|---|---|---|
| `RegExp.prototype.toString.call({source:"foo",flags:"bar"})` | `"/foo/bar"` | 抛 |
| `RegExp.prototype.toString()` | `"/(?:)/"` | 抛 |
| `RegExp.prototype.test.call({exec(){return function(){}}}, "")` | `true` | 抛 |

`toString` 现在整条走 `Get`（转义本来就在 `source` getter 里，`escaped_source` 一行没动），
`test` 改叫 `regexp_exec`——`@@match`/`@@replace`/`@@search`/`@@split` 早就在用它，只有
`test` 还直连编译好的匹配器。四条断言（`/a\/b/g`、`/\n\r/`、`/\u2028\u2029/`）逐个复核不变。

**`eval` 里的 `new.target` 越界到了 eval 声明的函数上。** `eval_new_target` 记的是
「eval 的调用者的 new.target」，但它不记**那是哪一帧的**，于是：

```js
class C{}
eval("class D extends C { constructor(){ super(); } } new D();")
// TypeError: class constructors must be invoked with 'new'
```

`super()` 走 `special_object 3` 读到的 `new.target` 是调用者的（这里是 `undefined`），
去构造 `C` 就成了「不带 new 调类构造器」。参考给出 `D`。改成 `Option<(usize, Value)>`，
只在 `frame_index + 1 == frames.len()`（也就是 eval 自己那一帧）时生效——再深一层就有
自己的 `new.target` 了。这条是 `sm/class/*` 与 `sm/expressions/destructuring-*` 那套
`eval` 壳的公共前提。

#### 4.72c 逃出定义函数的闭包用 `eval` 读不到捕获变量（✅ 已修，staging +5 / −0，上游差分 +1）

v0.27.1 在这里留了一条「已定位未修」：

```js
function outer(){ let x = 1; return function(){ return eval("x") } }
outer()()   // 参考 1，改前 ReferenceError
```

`eval` 解析名字靠扫**活着的帧**（`eval_bindings` 里每项是 `frame: usize`），而 `outer` 的帧
早就弹掉了。`ClosureEnv` 上已经有一份按名字的 `eval_scope`，但那是给**在 eval 里创建**的
闭包用的；这里要的是反过来——普通闭包 + 后来才 eval。`test/staging` 里 9 条
`destructuring-array-default-*`（Mozilla 的 `non262-expressions-shell.js` 把每个表达式位置
都套一遍 eval）和一批 `sm/eval` 都卡在这里。

**真因在编译期的 `EvalSite` 表。** 每个可见名字记成 `(owner, is_arg, index)`，`owner` 是
「往外数几帧」。这条算术在调用链活着时完全正确，而闭包逃出定义函数之后**恰好就是它错的
地方**：闭包保住了自己帧的 `env`（那些 cell），保不住**调用者**的帧，于是「按帧号往下走」
走到一个早就弹掉的帧。

**改法是像写出来的引用那样转发**（`forward_eval_captures`，`quickjs-compile`）。不走运行时
推断，而是把这条名字**转发进**含 `eval` 的那个函数的闭包表，走的正是普通自由变量引用走
的那条 `resolve_slot` → `ensure_closure` 路：

| 步 | 做什么 | 为什么是这个位置 |
|---|---|---|
| 1 | 在 `materialize_eval_sites()` **之后**跑 | 要看**最终的** site 表：外层函数体里写在闭包**后面**的 `let` 也得可见 |
| 2 | 在 `capture_everything_for_eval()` **之前**跑 | 转发要先把声明槽标成 `is_captured`，那张计数是后者的产物 |
| 3 | 两趟：先**只读**收集 `Wanted{name, owner_level, index, is_arg, is_const, is_lexical, read_only}`，再统一改 | 一借一改分得开，`&self.stack[owner_level]` 与 `&mut self.stack[level]` 不打架；收集时**校验** `args/vars[index].name` 真的等于 `binding.name`，不等就跳过 |
| 4 | 声明帧标 `is_captured`，从 `owner_level + 1` 到 `current` 逐层 `ensure_closure`：第一跳 `Arg`/`Local`（直接指声明槽），之后每跳 `Ref`（指上一层闭包项） | 一个函数只能摸到它父亲那一帧 |
| 5 | site 绑定改成 `captured = true, owner = 0, index = <闭包下标>` | `owner` 不再有意义；运行时读 `frame.env.cells[index]`，寿命是**闭包的** |

跳过四种情况：已经 `captured` 的；`owner == 0`（本函数自己声明的——`capture_everything_for_eval`
已经全放进 cell 了）；`owner_level == 0`（脚本体的绑定是全局）；`owner_level == current`。
同名只转发一条：同一个函数的不同 site 对外层帧的解析结果一样。

**运行时 `EvalSlot::Captured` 在四处要分开处理，每一处都踩过一次：**

* `run_eval_script` 的 site 循环：只有当 `closure_vars[index].name` 真的等于 `binding.name`
  时才 push，否则**回落到按名字扫帧**。合成函数（类字段初始化器、静态块）的**运行时**父链
  与编译期静态父链不是同一条，硬信下标会读到属于别人的 cell。
* `eval_cells_for`：转发来的绑定本来就是这个帧闭包的 cell，克隆一份塞进 eval 的作用域后
  `continue`，不再查 `arg_cell`/`loc_cell`。
* `eval_binding_value` / `set_eval_binding`：直接读 `env.cells[index]`。后者把「两种只读」
  分开答（见下）。
* `eval_binding_cell`：**这里出过一次真错**——第一版写的是 `owner.cells[index]`，那是
  `arg_cell`/`loc_cell` 指向的**帧内槽位表**，转发绑定永远不在里面。症状是**读**对
  **写**错：`function w(){ var a = 4; function h(b){ eval(b) } h("a = 3"); return a }` 返回
  `4`；严格模式下更糟，直接 `ReferenceError`。原因是这条路径 `cell < 0` 后返回 `None`，
  于是一个已经声明了的名字被判成「没有这个绑定」。
* `declare_eval_local`：跳过 `Captured`，否则 eval 自己的 `var` 会盖掉转发进来的外层 cell。

只读语义得跟着走：运行时看不到声明帧的变量表了，于是 `EvalVisible::read_only` 把两种拒绝
写成两个常量——`READ_ONLY_CONST`（`const`，任何模式都是 `TypeError`）与
`READ_ONLY_FUNCTION_NAME`（命名函数表达式的自名，只有严格模式抛，sloppy 静默丢弃，
§15.2.5 的 `SetMutableBinding` 带 `S = false`）。后者在 `eval_binding_cell` 里从**闭包项**
的 `is_const` 推出（那是**声明**函数的 strictness），不是从 eval 调用者的。

**顺带修掉：命名函数表达式的自名对嵌套 `eval` 不可见。**

```js
var f = function n(){ return function(){ return eval("typeof n") } }
f()()   // 参考 "function"，改前 undefined
```

自名本来不是声明出来的绑定：`resolve_slot` 在**第一次查不到**时才创建它，所以写出来的
`typeof n` 能拿到（那次查找就创建了），而 `eval("typeof n")` 从字符串来、一次查找都没有。
`var a = function n(){ var n; ... }` 的 `undefined` 也正是靠这个「懒惰创建」才对上参考的
（函数体自己的 `var n` 是更近的绑定，§15.2.1 把自名放在包装环境里）。

`resolve_eval_site` 现在**先**给每个**外层**函数补上自名绑定（函数作用域里已有同名非词法
声明就跳过——那才是真正遮住自名的那个），此后它就跟别的变量一样进 site 表，
`provide_self_name` 看到「已经懒惰创建」也照旧发那段 prologue 去初始化它。只用在外层：最内层
还没跑 `provide_self_name`，而那个调用在函数体有直接 `eval` 时本来就会声明。

**结果**：`test/staging` **1200 → 1205/1384（86.7% → 87.1%）**，逐用例 **+5 / −0**，五条全是
`sm/expressions/destructuring-array-default-*`（说明这一簇还剩四条别的形状）；上游差分
**90 → 91/97**（`test_builtin.js` 的 `test_eval` 从 GAP 变 PASS，它是这条 bug 的原始报信人）。
两个主套件与 `intl402` 都是 +0 / −0。

### 4.72d 引用构造漏查闭包自带的 `eval_scope`，写捕获变量变成了造全局（✅ 已修，staging +1 / −0）

v0.28.0 之后，`eval` 造出来的闭包**读**捕获变量已经对了，**写**还不行：

```js
function t(){ var x = 4; var f = eval("function act(){ eval('') ; x = 9 } act") }
t()()        // 参考 9；改前 `x` 仍是 4，而且 globalThis.x === 9
```

两个方向走的是两条路：读是 `get_global`，写是 `resolve_binding` → `global_reference`。
`global_reference` 按 §9.1.1.4 查了「本帧 eval 声明的局部」「`EvalBinding` 转发来的 cell」
「正在跑的 eval 的 `eval_scope` 栈」，**唯独漏了 `ClosureEnv::eval_scope`**——闭包从创建它的
那次 eval 继承到的绑定表。`get_global` / `put_global` 都查这张表，所以同一个名字**从闭包
读、从全局写**，两边都不报错，症状是「值没变，全局多了个同名属性」。

报信人是 `staging/sm/eval/exhaustive-fun-normalcaller-direct-normalcode.js`：它把「调用者
普通/函数 × 直接/间接 eval × 普通/strict 代码」穷举了一遍，只有「普通调用者 + 直接 eval +
普通代码」这一格同时读又写。

改法是 `global_reference` 在 `eval_scope` 栈之后、词法全局之前补一段查
`self.frame().env.eval_scope` 的分支，命中就返回 `RefTarget::Cell`。顺序不能颠倒：**正在跑**
的 eval 自己声明的 `var` 比继承来的表更近（严格 eval 的 `var` 私有性靠这一条），而继承来的表
又比任何全局近。`read_only: false` 与 `get_global` 的对应分支一致——那张表不带 `const`
信息，转发 binding 的只读性走 `EvalBinding::read_only`（§4.72c）。

**结果**：`test/staging` **1205 → 1206/1384**，逐用例 **+1 / −0**；`built-ins`
**18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97**
全部不变。回归测试钉在 `eval_in_a_closure_that_escaped_its_declaring_frame` 之后，四条：
`var` + 嵌套 `eval(String())`（强制走通用路径）、`'use strict'` 下同形状（改前是
`ReferenceError`）、`let` 加一层箭头、以及一个哪儿都不存在的名字仍按 §9.1.1.4.6 造全局。

### 4.72e `eval` 自己的 `var` 存两张表，它造出来的闭包只能查其中一张（✅ 已修，staging +11 / −0）

§4.72d 修好「引用构造漏查闭包自带的 `eval_scope`」之后，同一族里还有一格是坏的，而且更基础：

```js
var g = 1;
(function(){ var c = eval("var g = 5; (function(){ return g })"); return [c(), g] })()
// 参考 [5,5]；改前 [null,null]
```

一个 `eval` 造的闭包**完全读不到** eval 自己声明的 `var`。`test/staging` 的
`sm/eval/exhaustive-{fun,script}-normalcaller-direct-{strict,normal}code` 那组穷举一次
暴露了 11 条。

**真因是同一件事有两张不互通的表。** eval 运行期间，它自己的 `var` 在
`Interp::eval_scope: Vec<BTreeMap<String, Value>>` —— **值**的映射；闭包逃出 eval 之后，
靠 `ClosureEnv::eval_scope: Option<Gc<EvalScope>>` 回查，而 `EvalScope` 是
**cell**（`Vec<(String, Gc<Cell>)>`）的映射。编译期把一条声明拆成两步
（`declare_var_global` 建 cell，`init_global` 写值），只有第二步落在那张值表上；闭包那边
查的却是 cell 表，永远查不到。

**改法：让 `EvalScope` 成为唯一的那张表。**

* `EvalScope::names` 从 `Vec<(String, Gc<Cell>)>` 改成
  `RefCell<Vec<(String, Gc<Cell>)>>` —— eval 在**运行中**要往自己那一层 declare，而它已经是
  一个 `Gc` 共享值，没有内部可变性就没法增长。
* 新增 `EvalScope::parent: Option<Gc<EvalScope>>`，把「eval 自己那一层」与「它能看到的
  其余一切」串成一条链。外层是**调用者**的绑定（就是原来 `active_eval_scope` 的内容，
  由 `eval_cells_for` 算出），再往外交给闭包自己继承的 `ClosureEnv::eval_scope`，
  所以嵌套 eval 的内层闭包仍看得到外层 eval 的 `var`。
* `Interp::eval_scope` 的类型随之从 `Vec<BTreeMap<String, Value>>` 变成
  `Vec<Gc<EvalScope>>`。

于是**闭包取一次句柄就能走完整条链**，而这正是原来缺的那一步。

新加的访问器分两组，不能合并：`get_own` / `contains_own` / `insert` 只看**本层**，
因为解释器的 `eval_scope` 是一个**栈**、它自己会沿栈由内向外走；让 `get` 也走 `parent`
会把名字解析到外面一层去。走链的 `get` 只给闭包用。

顺带两处对齐：

* `init_global` 不再判断 `global_knows`。严格 eval 的 `var` **总是**它自己的绑定，
  与 realm 里有没有同名无所谓 —— `var g = 1; eval("'use strict'; var g = 5")` 必须让全局
  `g` 保持 1。`global_knows` 因此没人调用了，连同它的理由一起删掉。
* `global_reference` 里「名字在 eval 作用域里」那条分支现在直接返回 `RefTarget::Cell`，
  不再返回按 `(栈深, 名字)` 寻址的 `RefTarget::EvalScope`。三条路径（`get_global`、
  `put_global`、`global_reference`）从此指向同一个 cell。那个变体本身保留（它在
  `docs/api-surface.txt` 的 promised 段里，删掉是 breaking）。

**结果**：`test/staging` **1206 → 1217/1384**，逐用例 **+11 / −0**；`built-ins`
**18406/18406**、`language` **23740/23740**、`intl402` **3386/3394**、上游差分 **91/97**
全部不变；`scripts/check.sh` exit 0。内部 API 计数 1112 → 1117（`EvalScope` 的三个新方法与
一个字段），promised 仍是 **4173**，字节码格式仍是 11，所以是 patch。

回归测试是新加的 `a_closure_sees_the_vars_its_eval_declared`，六个用例：sloppy eval 落在
调用者的变量环境（`[5,5]`，不是 `[5,1]`）、strict 调用者下 `var v` 不写外层、cell 共享所以
`++n` 连续三次是 `1,2,3`、strict eval 里的函数声明照常提升、嵌套 eval 的 `o + p`、以及
sloppy eval 不往全局泄漏。

### 4.72f 数组元素的「可写」与「可配置」被并成一个标志，`Array.from`/`concat` 读序错（✅ 已修，staging +12 / −0）

`test/staging` 的 `sm/Array` 一共 9 条失败，8 条最终追到同一片代码：数组的元素属性。
根本原因是 `ObjectData` 只有一个 `elements_writable`，而 §7.3.3 的 `SetIntegrityLevel` 里
`Sealed` 与 `Frozen` 差的正是这一步：

```js
Object.seal([3,1,2]).sort()      // 参考 [1,2,3]；改前 TypeError: '0' is read-only
Object.seal([1,2,3])[0] = 9      // 参考 9；改前 1
Object.seal([1,2,3]).length = 5  // 参考 5；改前 3
```

`Sealed` 只关 `[[Configurable]]`，`Frozen` 才连 `[[Writable]]` 一起关。一个标志表达两件事，
于是 seal 之后数组不能排序、不能填充、不能增长——4 条 `sm/Array` 与 3 条 `sm/strict` 是
这一个原因。

同一片代码里另外三处：

* `element_is_locked` 要求「既不可写**又**不可配置」，而 §10.1.9.2 第 2 步只看
  `[[Writable]]`。于是 `Object.defineProperty(a,0,{writable:false}); a.sort()` 通过，
  写回还顺手把描述符改成 `writable: true`。
* 收缩 `length` 用的是 `first_undeletable_at_or_above`（**最低**那个删不掉的），而
  `ArraySetLength` 从 `oldLen-1` **往下**走、停下来的第一个是**最高**那个：
  `[0,1,2]` 把 1 和 2 都 define 成不可配置之后，`a.length=0` 应当停在 3（参考），改前停在 2。
  同一个规范步骤，`builtins/object.rs` 的 `defineProperty` 路径早就在用正确的
  `last_undeletable_at_or_above`。
* `defineProperty` 给下标加了属性之后值搬进属性表、向量那格清成 `Hole`，此后表遮蔽向量；
  而 `array_set` 只写向量，于是 `a[0]=99` 读回 99、`getOwnPropertyDescriptor(a,"0").value`
  仍是 10。`sort` 走同一个 `array_store`，同样分叉。
* 顺带：`delete a[i]` 先 `delete_key` 再查「能不能删」，非可配置元素的表项被删掉了却报失败。

**剩下的两条是顺序问题，不在元素属性上。**

`Array.from` 的数组式分支先读 `length`、再读全部元素、**最后**才 `Construct(C, len)`。
§23.1.2.1 第 6.b 步是「读 `length` → 构造 → 逐个读元素」，所以 `sm/Array/from_errors` 里那个
记录日志的源期望 `"lC0"`，改前给 `"l0C"`。同一次重写还修掉：

* `@@iterator` 被读了**两遍**（`has_iterator` + `get_iterator`）。proxy 上这是可观察的，
  `sm/Array/from_proxy` 要求恰好一条 `get Symbol.iterator`。
* 超长 `length` 被**截到**工程上界 2^26 而不抛 `RangeError`——`Array.from({length: Infinity})`
  于是安静返回 2^26 个元素（`sm/Array/to-length`）。反过来说，`Array.from({length:3})` 现在
  在构造时就把长度传进去，而不是构造完再补。
* 字符串当数组式对象时按**码点**读，应当按**码元**（§10.4.3 `StringGet`）：
  `@@iterator` 被删掉之后 `Array.from("𝄞")` 是两个孤立代理项
  （`sm/Array/from_string`）。

`concat` 则是「先把 spreadable 的元素攒进 `Vec` 再写」：§23.1.3.2 第 5.c 步是
`HasProperty` → `[[Get]]` → `CreateDataPropertyOrThrow(n, P, …)`，而 `n` **无论元素在不在
都前进**（5.c.iv）。攒起来写有两个后果：`sm/Array/concat-proxy` 里 species 的
`defineProperty` 陷阱在写第 0 个元素时删掉源的第 1 个，改前看不见；`length: 6` 只有 3 个
存在的元素时，洞让目标下标不前进，结果只有 3 格而不是 6 格
（`built-ins/Array/prototype/concat/Array.prototype.concat_sloppy-arguments`，这一族一共
9 条 built-ins 用例因此翻绿）。

**六处顺序/边界修正**，全在 `write_element` 与 `fill` 上：

* `write_element` 的快路径直接写向量，绕过了原型链。§10.1.9.2 第 1.d 步只在「目标没有 own
  属性」时才走链，所以**写洞**要走链（`Array.prototype[0]` 的 setter 必须收到 `shift` 搬下来
  的值）、写已有元素不走（`reverse` 不能惊动那个 setter）。这一处单独 +1
  （`sm/Array/set-with-indexed-property-on-prototype-chain`）。
* 这个「链上有没有索引属性」是**按对象**的答案，所以 `fill` 在循环外算一次传进去：放进循环里
  `new Array(1<<24).fill(0)` 从 285 ms 变成 4300 ms（第一次尝试就撞上了）。
* `fill` 的工程上界原本在循环**之前**判，于是
  `fill.call({length: Infinity, set 0(v){throw 'invoked'}}, 1)` 抛 `RangeError` 而不是用户那个
  `"invoked"`。改成和 `indexOf` 一样放进循环里。
* `Array.prototype.toLocaleString` 读元素方法时用了装箱对象作 receiver，应当用 primitive
  （`GetV`）：`sm/Array/toLocaleString` 里 `String.prototype.toLocaleString` 的 getter 断言
  `typeof this === "string"`。
* `set_result_length` 对「是数组」的对象直接写长度，proxy 的 `set` 陷阱因此不跑
  （`Array.from.call(LoggingProxy, [3,4,5])` 少了 `set length`）。
* `Array.prototype.concat` 结尾补一次 `Set(A, "length", n)`（第 5.g 步）——洞让下标前进之后
  长度才跟得上。

**改法**（按文件）：

1. `object.rs`：`ObjectData` 新增 `elements_configurable`（默认 `true`，`pub(crate)` ——
   内部机制，进承诺面等于给没人调用的函数发承诺）；`SetIntegrityLevel` 里 `Sealed` 只清它，
   `Frozen` 再清 `elements_writable` 与 `length_writable`；`element_is_locked` →
   `!elements_writable() || (有表项 && !is_accessor && !writable)`；`array_set` 成为唯一写
   元素的收口，写完向量后若 `element_descriptors` 为真则把值同步进同一个下标的可写数据表项
   （热路径只多一次 `bool` 判断）；seal/freeze 之后「删不掉」只对**存在**的元素成立
   （`element_is_present` / `last_present_at_or_above`），所以
   `Object.seal(new Array(3))` 可以 `delete a[1]`、可以 `a.length = 2`。
2. `interp.rs`：`[[Set]]` 的截断改用 `last_undeletable_at_or_above`；`delete_property` 先查
   可删性再删；`length` 的赋值只做**两次** `ToNumber`（第三次多出来的那次让
   `[].length = {valueOf(){count++}}` 数到 3，参考是 2）。
3. `builtins/array.rs`：`from` 的数组式分支按「读 `length` → `from_construct` → 逐
   `from_element`」重写，`iterator_method` 只读一次交给 `get_iterator_from_method`，字符串按
   码元切；`concat` 的 `spread_into_concat` 改成边读边写且洞也让下标前进；
   `write_element` / `write_element_with` 拆开让链走向量只算一次；`fill` 的上界入循环。
4. `builtins/object.rs`：`set_integrity_level` 与 `own_keys_unlocked` 按两轴分别读两个标志。

**结果**：`test/staging` **1217 → 1229/1384**，逐用例 **+12 / −0**（`sm/Array` 9 条剩 1、
`sm/strict` 3 条全过）。`built-ins` **18406/18406**、`language` **23740/23740**、
`intl402` **3386/3394**、上游差分 **91/97** 全部不变；`scripts/check.sh` exit 0；
`docs/api-surface.txt` 仍是 **4173 promised / 1117 internal**（新标志是 `pub(crate)`），
字节码格式仍是 11，所以是 patch。

回归测试七条：`a_sealed_array_is_still_writable_but_no_longer_resizable`（10 例）、
`a_non_writable_element_refuses_a_store_even_when_configurable`（2 例）、
`an_element_with_its_own_descriptor_stays_in_step_with_the_vector`（2 例）、
`a_shrinking_length_stops_at_the_highest_element_it_cannot_delete`（2 例）、
`from_and_concat_read_their_source_in_the_specified_order`（5 例）、
`a_store_into_a_hole_reaches_a_setter_on_the_prototype_chain`（2 例）、
`a_fill_work_bound_does_not_preempt_the_first_setter`（1 例）。

**还剩什么**：`sm/Array/from-iterator-close.js`（`IteratorClose` 时 `return` 的 getter 抛
还是 `defineProperty` 的错先报——规范要求原错误优先，我们报的是 `return` 那个），以及
`sm/Array` 之外的 154 条：`sm/class/superProp*`（11 条，`super.x` 的引用语义）、
`sm/Function/*`（12 条，`caller`/`toString`/`bind` 的边角）、
`explicit-resource-management`（2 条）、`sm/Date/non-iso`、`sm/BigInt/*` 各几条。

### 4.72g `with` 里声明的函数看不到那个对象；直接 `eval` 的 `arguments` 是个新建数组（✅ 已修，staging +26 / −0）

四件事，前两件是同一个作用域模型的两个面，第三件是改它们时撞出来的更老的 bug。

#### (1) 延后编译的函数声明拿不到 `with` 的隐藏局部

```js
var o = { x: 7 };
with (o) { function h(){ return x } }
h()                                   // 参考 7，改前 ReferenceError
```

`with` 的对象存在一个 `VarKind::With` 隐藏局部里，块内名字引用编译成「先 `has` 这个对象」。
但函数**声明**的体是**延后**编译的（`FnState::deferred_funcs`）：`hoist` 先把一个作用域里
所有名字声明完，再回头编函数体，这样 `function f(){ return t } var t` 里的 `t` 才解析成
外围的 `var`。延后到那一刻，`with_names` 已经被弹掉，函数体把 `x` 解析成全局。

函数**表达式**不受影响——它在声明处就地编译，所以 `with (o) { var k = function(){ return x } }`
一直是对的。这个不对称就是定位线索。

而且隐藏局部的名字本来是在**发射**时用一个递增序号取的（`<with1>`、`<with2>`…），
hoisting 阶段根本算不出它叫什么。修法是把名字改成**由语句偏移决定**
（`with_local_name(offset)`），两个阶段必然算出同一个；hoisting 里先
`declare_hidden_local` 再把名字压进 `with_names`，`deferred_funcs` 的每一项从
`(owner, func)` 变成 `(owner, func, with_names)`，编函数体前把这份快照装回去。
`pin_with_binding` 的临时局部仍走序号，但拼成 `<pinN>`，与 `<with…>` 不会撞。

#### (2) `return g()` 走尾调用，丢了 `with` 给的 receiver

读取修好之后 `this` 仍然不对：

```js
var o = { g: function(){ return this } };
with (o) { function h(){ return g() } }
h() === o                             // 参考 true，改前 false
```

`expr_if_tail_call` 把裸标识符直接编成 `tail_call`，而 `tail_call` 不带 receiver
（它把 `undefined` 当 `this`，sloppy 下再换成全局对象）。§13.3.6.1 的 `EvaluateCall` 会问
引用要 `WithBaseObject`，`with` 里的 `g` 是 `o.g`，所以这是方法调用。

修法是：裸标识符且 `visible_with_names` 非空时 `return Ok(false)`，把调用交回普通路径——
那里已经有一条写着 `with_reference` + `CallMethod` 的分支（`with-base-obj` 就是为它写的），
只是被尾调用抢在前面。

#### (3) `eval("arguments")` 是照实参重新拼的数组

```js
function f(a){ return eval("arguments") === arguments }        // 参考 true，改前 false
function f(a){ "use strict"; eval("arguments[0] = 17"); return arguments[0] }
                                                               // 参考 17，改前 42
```

`run_eval_script` 给 eval 造 `arguments` 用的是 `Value::Object(self.new_array(passed))`。
三件事因此一起错：`===` 不成立、`Object.prototype.toString.call` 是 `[object Array]` 而不是
`[object Arguments]`、写入只改到副本（严格模式下 `arguments` 本来就不映射参数，所以
`arguments[0] = 17` 必须让调用者那个对象真的变）。

正确模型：eval 看到的是**调用环境里那个 `arguments` 绑定**。有它时取它的值；没有时
（顶层 eval）这个名字真的不在作用域里——参考抛 `'arguments' is not defined`，改前安静地
返回 `[]`。`eval_binding_value` 因此拆出 `read_eval_binding(&EvalBinding)`，让 eval 的前导
阶段在 `eval_bindings` 装好之前也能按 `EvalBinding` 读一次。

配套的一步在编译器：含直接 `eval` 的函数即使源码里没写 `arguments` 也要建这个绑定
（`provide_arguments` 加 `has_direct_eval && !no_arguments_binding`），否则 eval 无从读取。
例外是 `no_arguments_binding` 的场景（类字段初始化器、静态块）：那里的 eval 只要**含有**
`arguments` 就是 `SyntaxError`，§19.2.1.1 第 3 步要的正是「没有这个绑定」——不加这个判断
会让 31 条 `class/elements/*direct-eval*` 用例从「抛 SyntaxError」变成「正常执行」。

#### (4) 前插指令没同步位置表，直接 eval 被认成间接的

(3) 一上线，`test/language` 从 23740 掉到 **23709**（31 条 eval 用例），
`function f(v){ eval("v") }` 报 `'v' is not defined`。看起来像「eval 看不到调用者」，
其实是：

`prepend_binding` / `prepend_initialiser` 往 `insns` 头部插入指令，也把 `labels` 整体
平移了，**唯独没有动 `insn_pos`**。两张表是下标对齐的，插入点之后每条指令记录的位置因此
错一格。而 `run_eval_script` 正是拿**当前指令的位置**去匹配 `eval_sites` 判断「这次 eval
是不是直接的」，错位让直接 eval 认成间接的，于是调用者的绑定全不可见。

修法是三处 `insns.insert` 都跟着 `insn_pos.splice(0..0, repeat_n(None, inserted))`。
这条 bug 和 (3) 没有概念关系——(3) 只是第一批**必然**踩到它的改动：它要求源码里没写
`arguments` 的函数也插两条前导指令，于是位置表错位从「偶尔」变成「每次」。

#### (5) `Function.prototype` 上的三处偏差

* **绑定函数的 `toString` 不是 `NativeFunction`**。`name` 是 `"bound " + target.name`，
  照抄进 `toString` 就是 `function bound unbound() { … }` —— 两个标识符，
  `NativeFunction` 产生式最多一个 `IdentifierName`。参考也是这么印的，但
  `tc39/test262/harness/nativeFunctionMatcher.js` 会拒收，`staging/sm/Function/function-bind.js`
  就用它断言。该标识符是**可选**的，省略即可（V8 的写法）。
* **`apply` 内联的 `CreateListFromArrayLike` 用 `Value::to_number` 读 `length`**。
  那个函数对**对象**直接答 `NaN`（它刻意不走 `ToPrimitive`，为了保持全函数），于是
  `f.apply(null, {length: {valueOf(){…}}})` 以 0 个实参调用、`valueOf` 从没跑。改成走共享的
  `array_like_to_args`，并顺手把它自己那处 `to_number` 也改成 `to_js_number`
  （`Reflect.apply` 与展开语法走同一个函数）。
* **`Function` 构造器让 `new` 先建实例**。它用的是 `new_native_constructor`，而
  §20.2.1.1 是先解析参数与体、**第 7 步**才 `GetPrototypeFromConstructor`，所以
  `Reflect.construct(Function, ["@error"], target)` 里那条 `target.prototype` getter 一次都
  不该被读到。换成 `new_native_ctor`（实现自己建实例）。

**回归测试**：`a_direct_eval_reads_the_callers_own_arguments_object`（4 例）、
`a_bound_function_prints_a_native_function_syntax_string`（2 例）、
`apply_runs_to_primitive_on_an_object_length`（1 例）、
`the_function_constructor_parses_before_it_reads_new_target_prototype`（1 例）。

**还剩什么**：`staging/sm/Function` 剩 6 条。`function-caller-restrictions.js` 期望
`caller.caller === null`，而本仓库**和参考**都答 `undefined`（sloppy 函数在 `interp.rs`
里短路）——记作用例/参考缺陷，不改。其余是 `invalid-parameter-list` /
`parameter-redeclaration`（`Function` 构造器对 `/*`、参数重声明这类早期错误不抛，
参考同样不抛）与 `function-name-for`（for-in 头里的匿名函数取名）。

### 4.72h `super.x` 不是合法的模式目标；`rot4l`/`rot5l` 只有声明没有实现（✅ 已修，staging +2 / −0）

```js
class A { set x(v){ this.got = v } }
class B extends A {
  m(){ [super.x] = [5] }          // 改前 SyntaxError: this expression form is not supported
  n(){ for (super.x of [5]) {} }  // 改前 TypeError: value is not an object
}
```

`super.x = v` 走 `assign_super` → `put_super_value`（基是 home object 的原型，receiver 是
`this`）。但**模式目标**是另一条路径：`[o.p] = it` 要求引用先于取值求值（`array-elem-itr-
thrw-close` 数的就是这个），所以 `destructure_array` 先把引用准备好
（`prepare_member_target`）、`for_of_next` 取值、再 `store_member_value`。这两条都没有
`super` 分支，`destructure` 的 `PatternKind::Member` 分支同样没有。

`for (super.x of …)` 还多一层：值**已经在栈上**（`for_of_next` 推的），而 `put_super_value`
要的是 `receiver proto key value`，得把最底下那个值转到顶上。这正是 `rot4l` 的语义 ——
而 **`Rot4l`/`Rot5l` 在 opcode 表里声明了，解释器里却从来没有分支**（参考的 `OP_rot4l`
就在 `quickjs.c` 里）。走到那里不是错误答案，是内部错误，所以一直没人踩到。

**改法**：`destructure` 的 member 分支加 `super` 处理（`super_base` → key → `rot4l` →
`put_super_value`；用 `rot4l` 而不是 `insert4`，因为模式元素的值不保留，且栈上只有四个值）；
`prepare_member_target` 的 `super` 分支多压一个 key 并返回 3（`put_super_value` 的 key 是栈
值而不是操作数）；`store_member_value` 对上 `put_super_value`；补上 `Rot4l`/`Rot5l`。

**回归测试**：`super_is_a_valid_destructuring_and_for_of_target`（4 例）。

### 4.72i `RegExp.prototype.source` 不保证 `"/" + source + "/"` 还能解析（✅ 已修，staging +3 / −0）

```js
new RegExp("\u2028").source                          // 一个真的 U+2028（参考也是）
eval("/" + new RegExp("\u2028").source + "/")        // 于是这一行解析失败
/[/]/.source                                         // 多了一个反斜杠
RegExp("\\\n").source                                // "\\\\n"，应当是 "\\n"
```

§22.2.6.13 的 `EncodeCompileTimeString` 要求 `source` 拼回 `/` + source + `/` 还能解析。
三条各自独立的规则缺失：

1. U+2028/U+2029 是 `LineTerminator`，原样放进 `/…/` 会在那里断掉，必须写成 `\u2028`。
   参考也报原样，所以是**两边共有**的缺陷。
2. 字符类里的 `/` 不需要转义（`[/]` 重解析本来就对），无条件加反斜杠是多余的。
3. 模式里已有的反斜杠**就是**那个转义：`RegExp("\\\n")` 的文本是 `\` + 换行，末尾那个
   反斜杠已经转义了换行，再加一个就成了 `\\n`（匹配反斜杠 + n）。

**改法**：`escaped_source` 改成状态机——`escaped` 记住上一个字符是不是反斜杠（是则本字符
原样输出，行终止符换成转义字母），`in_class` 由 `[`/`]` 维护（类里的 `/` 不转义）。

**回归测试**：`regexp_source_escapes_what_a_literal_could_not_carry`（4 例）。

### 4.72j `ToPropertyDescriptor` 少了 `HasProperty`；模式里计算键之后的属性读错源（✅ 已修，staging +4 / −0）

三处，前两处同源。

#### (1) 只做了 `Get`，没做 `HasProperty`

```js
Object.defineProperty({}, "x", loggingProxy);
// 参考：has enumerable, get enumerable, has configurable, get configurable,
//       has value, get value, has writable, get writable, has get, has set
// 改前：直接 get value, get writable, … —— 少了每个 has，顺序也不同
```

§6.2.6.5 每一条都是 `If HasProperty(Obj, "value"), then set desc.[[Value]] to
Get(Obj, "value")`。两半在脚本可见的 proxy 上都可观察，而旧代码只跑了 `Get`；起点也从
`get` 开始而不是 `value`。顺带还有「同一字段读两遍」——合并阶段又 `get_property` 了一次，
计数因此翻倍。

**改法**：新增 `descriptor_field`（`HasProperty` 为假答 `None`，为真答 `Some(Get(…))`），
`define_property_on` 按 `enumerable, configurable, value, writable, get, set` 各取一次、
全程复用。

#### (2) trap 收到的描述符多一个 `get`

`descriptor_from_property` 的 accessor 分支无条件写 `get` 和 `set`。可部分描述符只命名它自己
那几项，`Object.getOwnPropertyNames` 按插入序报——于是 `{configurable:true, set:f}` 到手是
`["get","set","configurable"]` 而不是 `["set","configurable"]`。accessor 的判定也从「有没有值」
改成「是否命名了 `get`/`set`」，否则 `{set: f}` 会被当成数据属性。

#### (3) 计算键之后的属性读自 `undefined`

```js
let {[k]: v, b} = {a:1, b:2}        // 参考 b=2，改前 b=undefined
let {[k]: v, b: b2} = {a:1, b:2}    // 改前 TypeError: cannot read property 'b' of undefined
```

解构对象时源要读两次：一次读、一次留给下一个属性。`nested`（`let`/`const`，或嵌套模式）是
「省掉上面那个 `dup`」的情形，前提是读取指令自己保留一份源。字面量键用 `get_field2` 做到了，
**计算键用 `get_array_el`，把源吃掉了**。于是模式里只要出现 `[表达式]: x`，它后面的属性全部读自
`undefined`（`values-entries-lazy-props.js` 的 `for (let {object, [method]: expected} of …)`）。

**改法**：计算键分支在 `nested` 时改用 `get_array_el2`。

**回归测试**：`a_descriptor_is_walked_the_way_to_property_descriptor_says`（4 例）、
`a_property_after_a_computed_key_in_a_pattern_reads_from_the_right_source`（4 例）。

### 4.72k `eval` 的能力是**词法**问题，不能问运行时栈（✅ 已修，staging +13 / −0）

#### (1) `super` / `new.target` / `this` 找错了来源

```js
class C { m() { return () => eval("super.x"); } }
let f = new C().m();
f();                       // §19.2.1：合法，箭头继承了方法的 [[HomeObject]]
```

旧代码用两条**动态**线索回答「这个 eval 能写什么」：`in_method` 取最内层带
`[[HomeObject]]` 的帧，`new_target_allowed` 取最内层非箭头帧的 `is_script_body`。
而 §19.2.1 的提前错误规则问的是「**调用点所在的函数**」。差别恰好出现在三种形状上：
箭头把三项能力从它被写下的函数借走，而那个函数早已返回（上例）；逃出定义函数的闭包
同理；反过来，`with`、回调、从方法内部调用的 getter 会在栈上放一个毫不相干的帧。

**改法**：把答案记在**编译出来的 `Function`** 上——`new_target_allowed`、`super_allowed`、
`super_call_allowed` 三个字段，编译期按 `FnState` 填（箭头三项全继承、普通函数只拿
`new.target`、方法由 `method_pending` 标出、派生类构造函数额外给 `super()`、字段初始化器
与静态块只给 `super.x`）；运行时 `Interp::eval_caller_function` 只读最内层帧那份拷贝。
同一组答案经 `js_compile::EvalCapabilities` 落到 eval **自己**的 `Function` 上，嵌套 eval
因此也能继承（`staging/sm/class/newTargetEval`）。字节码格式版本 **11 → 12**。

派生类构造函数里的 `this` 是同一个问题的另一半：它是构造函数的**局部**（`super()` 之前
处于死区），`run_eval_script` 因此按 `constructor_this_local` 读那个 cell，而不是读
receiver——`eval("this") === this` 才成立，`super()` 之前读也才是
`ReferenceError: this is not initialized`。

#### (2) `eval` 出错时泄漏调用者环境

`run_eval_script` 先装好调用者的 `eval_scope` / `eval_bindings` / `eval_caller`，然后
「声明实例化 + 执行」整段用 `?` 提前返回，恢复调用者的几行被跳过。残留的死环境会被**下一个**
eval 找到：一个严格 eval 还把自己的 scope 留在栈上，之后一段 sloppy 的 `eval("var v = 1")`
就声明进了死 eval 的 scope。拆出 `run_eval_body`，恢复改成无条件执行。

#### (3) 字段初始化器里的 `eval` 找不到自己那个类名

```js
{ class C { static tag = "A" } }
{ class C { static tag = "B"; f = () => eval("C") } }
new C().f().tag            // 参考 "B"，改前 "A"
```

两层原因叠在一起。编译期 `Compiler::forward_eval_captures` 认为最外层帧（脚本 / eval 体）
的绑定都是全局的，于是 `owner_level == 0` 直接跳过——但脚本体里**块内的**
`class`/`let`/`const` 是那一帧的普通局部，跳过它等于让这个 binding 根本不进转发链；
运行时的兜底只能按名字在调用者帧里扫，两个同名块级绑定分不出前后，取到了外层那个。
真正的全局绑定居于 `closure_vars` 而非 `vars`，名字比对会自己滤掉它们，所以把
`owner_level == 0` 的跳过删掉即可，新进入转发链的只有「最外层帧的局部」这一类
（`staging/sm/class/fields-{instance,static}-class-name-binding-eval`）。

**回归测试**：`eval_reads_the_derived_constructors_this_cell`（3 例）、
`eval_sees_the_class_name_of_its_own_scope`（2 例）。

#### 仍然失败的：`strictExecution` / `superPropOrdering`

`staging/sm/class/strictExecution.js` 要求类体里的**计算属性名 / 基类表达式**中的赋值抛
`TypeError`（类总是严格模式，§15.7.1），而运行时属性写入的严格性读的是
`frame().code.code.strict`——**外层函数**的那一份，不是逐条指令的。`class_definition` 里
`state().strict = true` 只改善编译期判定，不改变运行时的赋值。修它要么新增两个 opcode
（`PutFieldStrict` / `PutArrayElStrict`），要么把这两个表达式编译进一个合成的严格箭头函数；
两者都侵入性较大，**上游参考实现同样失败**（Node 通过），所以这轮没有做。
`staging/sm/class/superPropOrdering.js` 同理：`super[ruin()]` 把基对象改成 `null` 之后
应当抛 `TypeError`，本引擎与参考实现都没抛。

### 4.72l `instanceof` 的起点少走了一步（✅ 已修，staging +1 / −0）

§10.3.1 `OrdinaryHasInstance(C, O)` 第 6 步的第一句是

```
Let p be ? O.[[GetPrototypeOf]]().
```

然后才是「沿 `p` 的链找 `C.prototype`」。改前的 `instance_of` 把循环变量初始化成
`Some(target)`，于是 `O` 自己也被当成了「`O` 的原型链上的一员」。差别只在一个对象上可见，
但那恰好是程序里唯一**必须**答 `false` 的对象——它本身就是正在找的 `C.prototype`：

```js
function A(){} class B{}
A.prototype instanceof A                  // 参考 false，改前 true
B.prototype instanceof B                  // 同上
Function.prototype instanceof Function    // 同上
Date.prototype instanceof Date            // 同上
```

`test/language/expressions/instanceof` 的 43 条一条都不问这个：它们问原型链命中、
`Symbol.hasInstance` 覆盖、非对象 `prototype` 抛不抛、`Proxy` 的 `getPrototypeOf` trap 被问
几次。整族只有 `staging/sm/Date/prototype-is-not-a-date.js`（Mozilla bug 861219）写了
`assert.sameValue(Date.prototype instanceof Date, false)`，这也是它直到这一轮才现形的原因。

**改法**：`let mut current = self.object_prototype_of(target)?;`。这不只是「起点差一格」——
`[[GetPrototypeOf]]` 是会走代理 trap 与异质对象钩子的那道门，从它开始意味着链上第一个节点
也按规范取，而不是直接拿 `Gc` 指针比较。

**回归测试**：`a_prototype_is_not_an_instance_of_its_own_constructor`（3 例）——其中第二条
是反向断言（普通实例、`a instanceof Object`、子类实例对基类），钉住改的是**起点**而不是循环。

### 4.72m `nip_catch` 在 `undefined` 上提前收手；`for-in` 没做 `ToObject`；写原始值的属性把装箱对象当 receiver（✅ 已修，staging +4 / −0）

三条各对应一条 staging 失败，都是控制流与引用语义上的旧偏差。

**（1）`nip_catch` 只应认 `catch_offset`。** 从 `for-of` 里 `return` 出去时，finally 的 epilogue
会经 `gosub` 交一个占位的 `undefined`，它就在 `catch_offset` 标记的上面。`NipCatch` 原来遇到
`CatchOffset` **或** `Undefined` 就停；停在那个占位上时，标记和它下面的 `iter next` 对都留在
栈里，后面的 `rot3r; undefined; iterator_close` 于是关闭了循环的 **`next` 方法**而不是迭代器，
迭代器的 `return()` 一次都没被调用。改成只认 `Value::CatchOffset`，并给「编译器没生成
handler」的情况一个 `InternalError` 而不是悄悄把帧栈吃空。修掉
`staging/sm/statements/for-inof-finally.js`。

**（2）`for-in` 的第一步是 `ToObject`。** §14.7.5.6 step 5 对非 nullish 的 `exprValue` 做
`ToObject`，字符串的下标属性在装箱后的 wrapper 上；旧代码直接把原始字符串交给
`for_in_record`，于是 `for (var k in "ab")` 零次迭代而不是产出 `"0"`、`"1"`。改成先
`object_from` 再建记录（nullish 按 step 3 直接返回空循环）。修掉
`staging/sm/statements/for-inof-name-iteration-expression-contains-index-string.js`。

**（3）`PutValue` 的 receiver 是原始值本身，不是装箱对象。** §6.2.5.6 step 6.a.iii 把
`GetThisValue(V)`——即引用里的 `[[Base]]`——作为 receiver 交给 `[[Set]]`。旧代码把临时的
装箱对象当成 receiver，于是原始值原型上一个**可写数据属性**会被 `OrdinarySetWithOwnDescriptor`
当作「receiver 上新建属性」而成功：`"use strict"; (10).x = 1` 本该抛 `TypeError`，却写到了
那个马上丢弃的 wrapper 上并报告成功。改法是在原始值基上走带显式 receiver 的
`set_property_with_key_receiver`，把 `false` 按严格模式转成 `TypeError`；对象基仍走原路径，
因为 proxy 与 host class 的拒绝要带它们自己的 `read-only` 诊断。修掉
`staging/sm/strict/primitive-assignment.js` 与 `staging/sm/Symbol/as-base-value.js`。

**回归测试**：`for_in_converts_a_primitive_string_to_object`、
`returning_from_a_finally_closes_the_for_of_iterator`、
`assigning_to_a_primitive_uses_the_primitive_as_receiver`（均在
`crates/quickjs-pure/tests/builtins.rs`）。

### 4.73 换 pin 的整套基线重录：test262 `380d42b7` → `3bdf15a6`（2026-12-29）

P5 S4 的试跑与分类（[`s4-test262-repin-trial.md`](s4-test262-repin-trial.md)）判定不换 pin，
7 条真失败随后修掉；**换 pin 本身是一个单独的决定，2026-12-29 由用户决定换、并把整套基线
重录**。与 P2 里“清零 parity gap”那种逐条修复不同，这一次**没有改引擎**：所有变化都来自
上游测试集，两组基线文件与文档数字按新的 checkout 重新量。

**换的是哪一个提交。** 仓库里的 `tc39/test262` 从 `380d42b73e`（detached）切到
`3bdf15a6e251c469fea90cc613486b84272785a7`（2026-12-20；上游 HEAD 2026-12-29 取到它）。
checkout 仍是**完整克隆**（不是 sparse），`harness/` 43 个 `.js`、`test/built-ins` 24011
个文件、`test/language` 24271 个、`test/staging` 1495 个、`test/intl402` 3436 个全在。
两次 `qjs`/`test262` 都重新 `cargo build --release`（构建不是从旧二进制拿的）。
`TEST262_PINNED_COMMIT` 未设置（`scripts/test262.sh` 只在显式给出时才校验），`test262.sh`
打印的 `${TEST262_COMMIT}` 现在是 `3bdf15a6e2`。

**跳过判据一条没动。** `MISSING_FEATURES`、`KNOWN_TEST262_DEFECTS`、`runner_gap` 的
needle、`unimplemented_syntax` 的 `PROPOSALS` 都是原样：新提案
`regexp-buffer-boundaries` 不在 `MISSING_FEATURES` 里，所以那 8 条是 **FAIL** 而不是 SKIP；
`decorators`/`tail-call-optimization` 等旧条目原样。**没有为了换 pin 放宽任何一条**。

#### 默认构建（两个主套件，进基线）

| 套件 | `380d42b7` | `3bdf15a6` | 差值 | 新增文件里 PASS / FAIL / SKIP |
|---|---|---|---|---|
| `test/built-ins` | 18406 PASS / 0 FAIL / 5490 SKIP（23896） | **18497 / 9 / 5502（24008）** | +91 PASS / +9 FAIL / +12 SKIP | 112 个新文件：91 / 9 / 12 |
| `test/language` | 23740 PASS / 0 FAIL / 92 SKIP（23832） | **23893 / 2 / 92（23987）** | +153 PASS / +2 FAIL | 155 个新文件：153 / 2 / 0 |

- 上游在两次 checkout 之间改动 365 个文件：built-ins `A 112 / M 23`（另有 15 个从上个位置
  移来的 `R100` 计在 112 里）、language `A 156`、staging `M 8`、intl402 `A 31 / M 14`
  （`-M` 跟随改名）。**没有删除**。
- **逐用例比较：0 回退。** 旧 pin 能跑的 18406 + 23740 条在 `3bdf15a6` 上全部仍是 PASS；
  23 个被改过的 built-ins 老文件（如 `Atomics/exchange/bad-range.js`、`Date/prototype/
  toISOString/*`、`String/prototype/matchAll/regexp-matchAll-not-callable.js`）的结果也没有一条
  变化。`./scripts/test262-diff.py` 对旧基线只报告“112 / 155 only in the current run”，
  `+0 fixed / −0 regressed`。
- **这 11 条 FAIL 没有一条是我们单独失败**——参考实现 `oracle/quickjs-master/qjs` 在同一批
  文件上同样失败：
  - `RegExp/buffer-boundaries` 8 条（`slash-*` 6 + `syntax/u-mode.js`、`syntax/v-mode.js`）：
    新提案 `\A` `\z` `\Z`；我们与参考都报语法错（参考是 `SyntaxError: invalid escape sequence
    in regular expression`，我们是 `invalid regular expression: invalid escape`）；
  - `Array/prototype/sort/precise-length-1-no-access.js` 1 条：`length == 1` 的精确排序不得读
    下标 0，我们与参考都读了两次；
  - `language/statements/continue/labeled-continue-label-set{,-nested}.js` 2 条：新规范的
    label set（`a: b: for(…) { continue a; }`），我们报 `SyntaxError: continue must be inside
    loop (label 'a')`，参考报 `SyntaxError: break/continue label not found`。
- 新增 SKIP 12 条全是引擎侧的旧 feature 桶：`Atomics/*/revalidate-range.js` 9、`SharedArrayBuffer
  /prototype/slice/zero-length-buffer.js` 1、`Temporal/*` 2（默认构建）。注意 `feature:Atomics`
  从 277 涨到 **286**（+9），`SharedArrayBuffer` 215 → **216**，`Temporal` 4634 → **4636**。

#### 不进基线的三块（`QJS_EXPERIMENTAL=1`，仅记录）

| 口径 | `380d42b7` | `3bdf15a6` | 参考实现（`3bdf15a6`） |
|---|---|---|---|
| `test/staging`（默认构建） | 1348/1384（36 fail、103 skip） | **1348/1384**（36 fail、103 skip） | 1310/1383（73 fail），parity gap 0、ours ahead 38、both fail 36 |
| 实验模式 `test/built-ins` | 23040/23040（0 fail、856 skip） | **23122/23142**（20 fail、866 skip；修 §4.75 前 23108/23142、34 fail） | `test/built-ins/Temporal` 4614/4628（14 fail） |
| 实验模式 `test/staging` | 1350/1387（37 fail：36 wrong + 1 hang） | **1350/1387**（同上） | — |
| `test/intl402` | 3386/3394（8 fail） | **3402/3425**（23 fail、11 skip） | 3394/3425（31 fail） |
| ├ `intl402/Temporal` | 2051/2051 | **2063/2071**（8 fail） | 2058/2071（13 fail） |
| └ 目录外 | 1335/1343（8 fail） | **1339/1354**（15 fail、11 skip） | 1336/1354（18 fail） |
| `built-ins/Temporal` | 4626/4626 | **4617/4628**（11 fail；修 §4.75 前 4603/4628、25 fail） | 4614/4628（14 fail） |

- **staging 默认与实验模式两边都逐用例完全相同**（`test262-diff.py` 对 `/tmp/s2-staging.txt`
  与 `/tmp/s2-exp-staging.txt` 均 `+0 / −0`）：上游那 8 个被改的 staged 文件不影响结果。
- 实验模式 `built-ins` 的 34 条（修前）= 上面 9 条两边同败 + **`Temporal` 25 条**（§4.75 修掉 14 条，
  现 20 条 = 9 + `Temporal` 11）。`Temporal` 的 25 条
  全在 11 个被改过的旧文件里（2 个新文件 `skip-balance.js` / `argument-plaindate-limits.js`
  在实验模式下都 **PASS**）。按 `TemporalHelpers` 里新加的字符串（`120000`、`11-18[?]`、
  `1976-11[?]` 等）分三类：`argument-string-invalid` / `fields-string` 的非法 IANA 时区标注
  （12 条，两边同败）、`time-designator-required-for-disambiguation` 的 `MonthDay` 与时间消歧
  （8 条，我们报 `RangeError: Time is ambiguous with MonthDay`，参考通过）、
  `calendarresolvefields-error-ordering` 的 TypeError 先于 RangeError（3 条，参考通过）、
  `Duration/from/argument-duration-out-of-range`（1 条 2^64−1，参考通过）、
  `ZonedDateTime/prototype/{since,until}/rounding-at-limits`（**只有参考失败** 2 条）。
  只有我们失败的 13 条是 pin 带来的、**不是回退**（旧 pin 上 4626 条逐条仍 PASS）。
- `intl402` 的 23 条：8 条老 CLDR 缺口（`NumberFormat.formatRange{,ToParts}` 3、
  `DateTimeFormat.formatRange{,ToParts}/temporal-objects-resolved-time-zone` 2、
  `Locale.getCalendars/region-priority` 1、`Locale.getTimeZones{,output-array-sorted}` 2）
  + 5 条 `Temporal/…/from/islamic.js` 新加字符串式日历断言 + 6 条参考同样失败的新文件
  （`bound-format-stored-in-instance` 2 里的 DateTimeFormat 那个、`getNumberingSystems/
  selected-outputs`、`intl-mathematical-bounds`、`PluralRules` 的 3 条 bigint/rounding）
  + 4 条只有我们失败（`NumberFormat/…/bound-format-stored-in-instance`、
  `ZonedDateTime/prototype/{equals,since,until}/equal-time-zones-matching-*`）。
  17 条 parity gap，31 条参考失败，6 条 both-fail。

#### 换 pin 之后重录了什么

- `docs/test262-baseline.txt.gz`（24008 行 + `# test262 3bdf15a6e2` 首行）与
  `docs/test262-language-baseline.txt.gz`（23987 行 + 同首行），都由 `scripts/test262.sh`
  的 `--outcomes` 直接产出（文件首行由脚本写入 test262 短 SHA），再用 `mtime=0` 的
  `gzip.GzipFile` 重压（否则每次生成都是二进制 diff）。
  - 首行来自 `TEST262_OUTCOMES` 文件的第一行，**不是**手抄；`scripts/test262.sh` 把
    `# test262 <short-sha>` 写进去。
- 旧 pin 的存档没有进仓库（旧基线 gz 被替换；旧数字保留在本文 §2 的边框、`CHANGELOG`
  的 v1.1.0 段与 `docs/s4-test262-repin-trial.md`）。
- `scripts/gen-capability-report.py` 的百分比从一位小数改成**两位**：一位小数会把
  18497/18506 与 23893/23895 都印成 `100.0%`，而实际上各有 9 条和 2 条可运行失败。
  `scripts/verify-claims.py` 对 `docs/compatibility.md` 的通过率也改成按文档公布的小数位
  取整比较（以前固定一位），否则两位小数的 `99.95%` 与 `99.99%` 会被判错。
- 新增的 11 条 FAIL **不**写进 `KNOWN_TEST262_DEFECTS`（那是“用例与规范矛盾”的证据桶，
  这 11 条不是）；它们留在 FAIL 里，逐条原因写在本节。

### 4.74 换 pin 带来的 15 条 `intl402` 失败：五处改动，`intl402` 3416/3425、`intl402/Temporal` 2071/2071（✅ 已修）

换 pin 之后 `intl402` 从 3386/3394 掉到 3402/3425（23 fail）。§2.1 记下的三组一共 15 条与
**上游测试集无关**——它们是 pin 带到引擎面前、一直没被测过的规范要求，本来就是我们答错。
2026-12-29 全部修掉：**分母不变**（3425），通过数 3402 → **3416**，失败 23 → **9**，
`intl402/Temporal` **2071/2071**（参考实现 2058/2071）。逐用例对 `/tmp/repin-intl.txt`：
**+14 / −0 PASS**（第 15 条是同批一起转绿的 `since`/`until` 之一），0 回退。

#### 改了什么

- **`[[BoundFormat]]` 缓存（2 条）**：`NumberFormat/prototype/format/bound-format-stored-in-instance.js`
  与 `DateTimeFormat/…/bound-format-stored-in-instance.js` 要求 `get format` 返回的绑定函数
  存进实例的 `[[BoundFormat]]` 内部槽，第二次读同一个实例拿到的是**同一个函数对象**
  （`nf.format === nf.format`），两个实例之间又不是。`number_format.rs` /
  `date_time_format.rs` 的 `format_getter` 改为命中 `_nf_bound_format` / `_dtf_bound_format`
  槽就复用，未命中才新建 `new_bound` 并把目标（实例本身，而不是 `this` 的临时值）写回槽里；
  接收者检查也顺势抽成 `number_format_instance` / `date_time_format_instance`，好让 legacy
  chained receiver（`%Intl%.[[FallbackSymbol]]`）解析到真正的实例上。
- **`islamic` 日历标注在 IXDTF 字符串路径上也要拒绝（5 条）**：`Temporal.{PlainDate,
  PlainDateTime, PlainMonthDay, PlainYearMonth,ZonedDateTime}.from("…[u-ca=islamic]")`。
  属性袋那条路径早就在 `calendar_like` 里拒绝（`islamic` 是 Intl fallback alias，Temporal
  只认它的 canonical 名 `islamic-civil`），但 `from_str` 直接进 `temporal_rs` 的解析器，
  后者会悄悄把别名改写掉。`quickjs-intl/src/temporal/plain.rs` 新增
  `reject_intl_only_annotation(text)`（扫 IXDTF 的 `[u-ca=…]` 标注、不走大小写），
  `PlainDate`/`PlainTime`/`PlainDateTime`/`PlainYearMonth`/`PlainMonthDay`/`Instant`
  `from_str`、`ZonedDateTime::from_str`、`ParsedZoned::parse` 与
  `relative_to_from_str` 全部先过它；`calendar_like` 里原本那段内联扫描也换成调它。
  `islamic-civil` / `gregory` 这些 canonical 名照旧接受。单测
  `islamic_alias_is_refused_on_every_string_path` 把每个入口钉住。
- **`ZonedDateTime::equals` 对 split legacy zone 按名字比较（3 条）**：
  `intl402/Temporal/ZonedDateTime/prototype/{equals,since,until}/equal-time-zones-matching-*`
  要 `EST5EDT` 与 `America/New_York` **不相等**（1967 年之前两者偏移不同）。`temporal_rs`
  的标识符表是 tzdata 2025c（把四个 US backward-compatibility 名当 link），而二进制解转移
  用的是更新的 `jiff-tzdb`（2026d 里它们是独立 zone）。`zoned.rs` 新增
  `SPLIT_LEGACY_ZONES = ["EST5EDT", "CST6CDT", "MST7MDT", "PST8PDT"]`：`equals` 先问
  `inner.equals`，再对这四个名字改按名字比（大小写不敏感），其余仍要求同一瞬间的偏移一致。
  `since`/`until` 的比较走同一个 `equals`，所以三条一起绿。
- **`PluralRules` 的 BigInt 与精确十进制字符串（3 条）**：
  `PluralRules/prototype/{select/{bigint,string-rounding-mode},selectRange/bigint}.js`。
  `ToIntlMathematicalValue` 必须把字符串当**精确十进制**带进 `PluralRules` 的操作数，
  BigInt 也一样（`123456789012345678901234567890n` 过一遍 `f64` 就丢了低位）。
  新增 `quickjs-pure/src/builtins/intl/mathematical.rs`（`IntlMv` = `NonFinite(f64)` |
  `Decimal { negative, digits }`，`to_intl_mv`：`ToPrimitive(number)`、BigInt→十进制、
  字符串 trim（`is_js_whitespace`）、`Infinity`/`NaN`、进制字面量（`bigint::from_radix`
  精确）、小数/指数归一化、2^1024 中点溢出判 `Infinity`、负零保留、失控指数夹取），
  `quickjs-intl` 的 `plural.rs` 新增 `operands_for_dec`、`operands_for_scaled_notation_dec`、
  `operands_for_compact_dec`、`compact_significand_dec`，`format.rs` 的 `Dec` 加
  `digits`/`exp`/`is_zero`/`decimal_magnitude`/`to_plain_string`/`from_digits_exp`。
  旧的 f64 操作数函数保留为薄封装。
- **`NumberFormat` 的精确十进制与溢出（1 条）**：`NumberFormat/prototype/format/
  intl-mathematical-bounds.js`。`format(string)` / `format(BigInt)` 要走
  `ToIntlMathematicalValue` 的**精确**十进制而不是先 `to_number`：`Dec` 为基础加了
  `rounded_digits_dec`/`rounded_scaled_digits_dec`/`rounded_notation_digits_dec`（带
  `negative` 符号参数，`ceil`/`floor` 在负数幅度上方向相反），`number_format.rs` 的
  `format_mv` 两个入口都从 `to_intl_mv` 取值；超出 `2^1024` 中点的字符串判 `Infinity`，
  非有限值仍走原来的 NaN/Infinity 排版。旧的 f64 包装保持 `RoundingSign::Positive`
  （`relative.rs` 依赖幅度语义）。
- **`quickjs-intl` 的 13 个跨 crate 新函数全部 `#[doc(hidden)]`**，所以 `docs/api-surface.txt`
  里它们是 **internal**，不是承诺面：promised 仍是 **4197**，internal 1230 → **1243**
  （`quickjs-intl` 0 → 13）。`docs/compatibility.md` 的表与总数已同步。

#### 余下 9 条（不动）

8 条 ICU4X 2.4 的 CLDR 数据缺口（`NumberFormat.formatRange{,ToParts}` 3、
`DateTimeFormat.formatRange{,ToParts}/temporal-objects-resolved-time-zone` 2、
`Locale.getCalendars/region-priority` 1、`Locale.getTimeZones{,output-array-sorted}` 2）
加 1 条 `Locale.getNumberingSystems/selected-outputs`（`ar` 的默认编号系统，CLDR 是
`arab`、这里答 `latn`；同一条在参考实现 Node v26.13.1 / ICU 78.3 上也失败）。原因与表
见 §2.1；要动它们只能自己生成 CLDR 子集，而那是 `docs/m14-plan.md` §6 写死不做的。

#### 验收

- `QJS_EXPERIMENTAL=1 TEST262_OUTCOMES=/tmp/intl-final.txt ./scripts/test262.sh intl402`：
  **3416/3425**（9 fail、11 skip），逐用例对换 pin 首测 `/tmp/repin-intl.txt`
  +14 / −0；`intl402/Temporal` **2071/2071**。
- `QJS_EXPERIMENTAL=1 ./scripts/test262.sh Temporal`：`built-ins/Temporal` **4603/4628**
  不变（25 条 FAIL 与 §4.73 逐条相同，这批改动没碰它们）。
- 默认构建两个主套件不受影响：`built-ins` 18497/18506、`language` 23893/23895 基线仍成立
  （`intl`/`temporal` feature 默认关，`docs/test262-baseline.txt.gz` 未改）。
- `cargo check -p quickjs-pure --features intl,temporal` OK；`cargo test --offline
  --features intl,temporal -p quickjs-intl -p quickjs-pure` 全绿（quickjs-intl 136、
  quickjs-pure lib 58、各集成测试全 pass）。
- 新增 `crates/quickjs-pure/tests/intl402_fixes.rs`（`cfg(all(feature = "intl", feature =
  "temporal"))` 的 5 个用例，逐条钉住上面的五处改动——缓存命中与 legacy chained receiver、
  八个 `islamic` 拒绝入口 + 两个 canonical 名照过、`EST5EDT` 按名字比较与 `since`/`until`、
  `PluralRules` 的字符串舍入与 BigInt、`NumberFormat` 的 20 位小数与 `1e±100000`），并把
  `cargo test --offline --features intl,temporal -p quickjs-intl -p quickjs-pure` 加进
  `scripts/check.sh`（`intl` 单个组合会把该文件编译成空壳）。
- `./scripts/check.sh` **exit 0**（含 fmt、四个 feature 组合 clippy `-D warnings`、
  `cargo test`、`--features intl` 与 `--features intl,temporal` 的 test、execute-size、
  api-surface 4197 promised + 1243 internal、verify-claims 47/47）。

### 4.75 换 pin 带来的 25 条 `built-ins/Temporal` 失败：三处改动，`built-ins/Temporal` 4617/4628（✅ 14 条已修，余 11 条参考同败）

§4.73 记下换 pin 后 `built-ins/Temporal` 25 条 fail。逐条分过后是三组，其中 **14 条**是真失败、
2026-12-29 已修；余下 **11 条**是字符串里非法 IANA 时区标注（`[Bad/IANA/00]` / `[?]`）没被拒绝，
**参考实现 `oracle/quickjs-master/qjs` 在同一条上同样失败**，这类不动（见 §4.73 的同一句话）。
修完 `built-ins/Temporal` 25 → **11** fail（4617/4628），参考实现仍是 4614/4628（14 fail）——
我们现在比参考多过 3 条（`ZonedDateTime/prototype/{since,until}/rounding-at-limits` 2，另一条是
`Duration/from/argument-string-invalid`：参考反而把它判过，我们修后是正确拒绝）。

| 条数 | 用例 | 真因 |
|---|---|---|
| 9 | `argument-string-time-designator-required-for-disambiguation`（`PlainTime/{from,compare}`、`PlainTime/prototype/{equals,since,until}`、`PlainDateTime/prototype/withPlainTime`、`ZonedDateTime/prototype/withPlainTime`、`PlainDate/prototype/{toPlainDateTime,toZonedDateTime}`） | `ixdtf` 的时间歧义判定把**不是** `MonthDay`/`YearMonth` 的串也判成歧义：`"1200"`/`"120000"`（`00` 不是合法日）、`"2020-0101"`（年月后面还有尾随数字）——见下 |
| 3 | `calendarresolvefields-error-ordering`（`PlainDateTime/from`、`PlainYearMonth/from`、`ZonedDateTime/from`） | 缺少必需字段应抛 `TypeError`，且要在任何范围检查之前；我们抛 `RangeError`（年先越界）——见下 |
| 2 | `Duration/from/argument-duration-out-of-range`（`2^64−1` 那批） + `Duration/from/argument-string-invalid`（`P1M2M`） | `ixdtf` 的时长分量读成 `u64`、`temporal_rs` 再按 i64 乘符号，`u64::MAX` 绕成 `-1`；且设计符重复（`P1M2M`）被接受——见下 |

#### 改了什么

- **PlainTime 的消歧判定按日期文法复核（9 条）**：`ixdtf` 的 `check_time_ambiguity` 只要
  `parse_month_day` / `parse_year_month` 成功就判「与日期歧义」，而它那两个探针比文法宽：
  接受 `00` 日（`"1200"`、`"120000"` 成了 `MonthDay 12-00`），且不要求游标吃掉整个串
  （`"2020-0101"` 成了 `YearMonth 2020-01` + 尾随 `"01"`）。按 `TemporalHelpers.ISO.
  plainTimeStringsUnambiguous`，这些都是无歧义的**时间**。`quickjs-intl/src/temporal/plain.rs`
  `PlainTime::from_str` 里拦下 `temporal_rs` 的「Time is ambiguous with MonthDay/YearMonth」
  报错（`is_time_ambiguity`，按消息文本匹配，temporal_rs 把 ixdtf 的 `ParseError` 压成
  静态串了），再用自带的小文法判一次（`is_ambiguous_date_spec`：整串 `YYYY-MM`/`YYYYMM`
  或带号 6 位年写法，`MMDD`/`MM-DD`/`--MMDD`，且日要在该月 1..=最大值、二月允许 29；注解
  `[...]` 不参与消歧）。不是真 `MonthDay`/`YearMonth` 就前缀 `T` 重解（`T` 让 `ixdtf` 的
  `parse_month_day` 在 pos 0 看见 `T` 而跳过那次检查），覆盖 `from`/`withPlainTime`/`compare`/
  `equals`/`since`/`until` 全部 9 个入口。单测
  `plain_time_ambiguity_is_decided_by_the_date_grammar` 钉住两串列表。
- **时长字符串的两条前置检查（3 条）**：`quickjs-intl/src/temporal/duration.rs`
  `Duration::from_str` 前先过 `validate_duration_string`：(1) 任一整数分量超 `i64::MAX`
  直接 `RangeError: duration out of range`（前导零不算溢出，小数点后是分数不是整数分量）；
  (2) 同一段内设计符不严格递增（`Y M W D` / `H M S`，`T` 分段）即 `RangeError: invalid
  duration string`。`P1M2M`/`PT1H2H`/`P1M1Y` 这类重复/乱序设计符不再被「第二个值覆盖」，
  `P18446744073709551615D` 不再绕成 `-1` 天。单测 `a_component_over_i64_max_is_out_of_range`
  与集成测 `out_of_range_and_repeated_designator_duration_strings_are_refused`。
- **缺必需字段先抛 `TypeError`（3 条）**：`quickjs-pure/src/builtins/temporal/plain.rs`
  新增 `Presence` + `require_calendar_fields`，放在 `build_from_bag` 把字段送进 `temporal_rs`
  之前（`ZonedDateTime/from` 的 `from_bag` 也调它）。规则：`Date`/`DateTime`/`YearMonth`
  先要年（非 ISO 日历可由 `era`+`eraYear` 代替）再要月/月码、`DateTime` 还要日；
  `MonthDay` 要日再要月/月码；`Time` 无必需字段。`{year: 1e9, day: 1}` 这类年先越界、同时
  缺月的包现在先抛 `TypeError: missing required property: month`，与参考一致；
  `temporal_rs` 的 `ResolvedIsoFields` 里 `check_year_in_safe_arithmetical_range` 排在
  必需字段检查之前，所以不能只靠它。集成测
  `a_missing_required_field_is_a_type_error_before_a_range_error`。
- **余下 11 条不动**：`Instant/from/argument-string-invalid`、`PlainDate/from/…`、
  `PlainDateTime/from/…`、`PlainMonthDay/{from/fields-string,prototype/equals/…}`、
  `PlainTime/from/…`、`PlainYearMonth/{compare,from,prototype/equals,prototype/since,
  prototype/until}/…` 的 `[Bad/IANA/00]`。这些在参考实现上同样不抛——`ixdtf` 接受 IANA 名里
  `Bad/IANA/00` 这样的字符。这是上游数据/语法之争，不是我们的缺口；要修得改 `ixdtf` 的
  IANA 名文法（或消费端自检），代价高于收益，先记着。**不进** `KNOWN_TEST262_DEFECTS`。

#### 验收

- `QJS_EXPERIMENTAL=1 TEST262_OUTCOMES=/tmp/temporal-final.txt ./scripts/test262.sh Temporal`：
  **4617/4628**（11 fail），逐用例对 `/tmp/exp-temp-before.txt`（换 pin 后、修前）
  **+14 / −0**；
  `intl402/Temporal` **2071/2071** 不变。
- `QJS_EXPERIMENTAL=1 ./scripts/test262.sh`（整个 `built-ins`）：**23122/23142**
  （20 fail = 9 条默认构建同败 + `Temporal` 11 条）。
- 默认两个主套件不受影响（`built-ins` 18497/18506、`language` 23893/23895）。
- 新增 `crates/quickjs-pure/tests/temporal_fixes.rs`（`cfg(feature = "temporal")` 的 3 个用例），
  `cargo test --offline --features intl,temporal -p quickjs-intl -p quickjs-pure` 全绿；
  `./scripts/check.sh` **exit 0**。
- 无 API 面变化：`is_ambiguous_date_spec`/`is_time_ambiguity`/`require_calendar_fields` 都是
  `pub(crate)`/`pub(super)`，promised 仍 4197、internal 1243。
