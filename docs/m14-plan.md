# M14 计划：Intl / ECMA-402

> 状态：**计划中**。写下 2026-12-09。本文所有「现状」与「上限」数字都是当天实测的，命令附在
> 各节里，可复现。前置阅读：[`requirements.md`](requirements.md) FR-9 / §8 决策 2、
> [`m13-plan.md`](m13-plan.md)（同一轮的 Temporal）、[`test262-status.md`](test262-status.md)。
>
> **本文推翻 2026-11-28 的「M14 不做」决定**，理由见 §1。

## 0. 一句话结论

**M14 = 用 [`icu`](https://crates.io/crates/icu) 2.4 元 crate（`compiled_data`）做数据与算法，
自己只写 ECMA-402 的绑定层与选项验证。**

数据不再需要自己生成 CLDR 子集——`compiled_data` 把数据静态编进二进制，
**零运行期文件、零 C 依赖**（已实测：全部 pure Rust）。

**依赖单位是 [`icu`](https://crates.io/crates/icu) 这一个元 crate，不是一群 `icu_*`。**
元 crate 把 `icu::decimal` / `icu::datetime` / `icu::collator` / `icu::segmenter` /
`icu::plurals` / `icu::list` / `icu::locale` / `icu::calendar` 都作为 `pub mod` 再导出，
`compiled_data` 一个 feature 全开。体积上也**没有代价**——DCE 按实际调用的 API 裁数据，
实测两者几乎逐字节相同：只调 decimal 时元 crate **424584** 字节、逐 crate **424440**；
全量时元 crate **2887800**、逐 crate **2889984**（元 crate 反而略小）。

## 1. 为什么推翻「不做」

2026-11-28 不做的理由有两条，**一条是事实错误，一条已被 ICU4X（发布为 `icu` crate）消解**：

| 当年写的理由 | 实测 |
|---|---|
| 「C 版默认构建里 `Intl`/`Temporal` 也是 `undefined`（要 `--experimental`），所以不构成与默认 `qjs` 的差距」 | **错**。`Makefile:47` 是 `CONFIG_TEMPORAL_INTL=y`，x86_64 默认开；`qjs --experimental` 就有完整 Intl（`intl/` 目录 51515 行 C）。参考实现**有** Intl，所以它在差距里 |
| 「需要 CLDR 数据与 ICU 级别的区域设置支持，纯 Rust 零依赖的前提不成立」 | **已被消解**。ICU4X 在 crates.io 上就是 `icu` 元 crate：纯 Rust、无 C 依赖、`compiled_data` 静态编入。用户已明确「可以加外部 crate，只要是 pure Rust」 |

第一条当年只是没跑过：

```sh
$ ./oracle/quickjs-master/qjs --experimental -e 'print(new Intl.NumberFormat("de-DE").format(1234.5))'
1.234,5
```

## 2. 规模：1354 条，参考过 1332（98.4%），`icu` 能补掉剩下的 11 条

`test/intl402` 共 3405 条，其中 **Temporal 2051 条属于 M13**，Intl 本体 **1354 条**：

| 部件 | 条数 | | 部件 | 条数 |
|---|---|---|---|---|
| NumberFormat | 251 | | ListFormat | 81 |
| DateTimeFormat | 246 | | RelativeTimeFormat | 80 |
| Locale | 190 | | Segmenter | 79 |
| DurationFormat | 110 | | Intl（root） | 66+22 |
| Collator | 65 | | DisplayNames | 57 |
| PluralRules | 53 | | String/Date/Number/BigInt | 49 |
| 其它（Array/TypedArray/FallbackSymbol） | 5 | | | |

### 2.1 参考实现的 1332 是下限，不是上限

按 test262 harness 规则（`sta.js` + `assert.js` + 用例的 `includes`）逐条跑参考：

```
1354 files
{'pass': 1332, '$262': 11, 'fail': 11}
```

- **11 条 `$262`**：`proto-from-ctor-realm.js` 一族，要 `$262.createRealm`，是 runner 能力
  不是引擎能力（与 `test/language` 里那批同源）。
- **11 条真失败，全在 `DateTimeFormat`**，都是**参考实现的 locale 数据不够**：

| 用例 | 参考答的 | 应该 |
|---|---|---|
| `dayPeriod-{long,narrow,short}-en.js`（3 条） | 没有 `in the morning` 一族 | `dayPeriod` 支持 |
| `german-weekday-no-year.js` | 没有 `Sa.,` | `MD`+weekday 场 |
| `numbering-system.js` | 缺 `fractionalSecondDigits` | 选项面 |
| `formatRange/en-US.js`、`formatRangeToParts/en-US.js` | 不支持 `formatRange` 的完整面 | — |
| `argument-tonumber-throws.js`（2 条）、`return-abrupt-tonumber-date.js` | 转换顺序 | — |
| `timezone-case-insensitive.js` | 时区名大小写不敏感 | — |

**`icu` 逐条能补。** 已实测（下面的输出全部来自 `icu` 元 crate）：

```
de YMD long : 24. Dezember 2022
de MD  long : 24. Dezember          ← german-weekday 那类需要 MD 场，`icu::datetime` 有
en MD  long : December 24
de: 1.234,567,89 / fr: 1 234 567,89 / en-IN: 12,34,567.89 / ar-EG: ١٬٢٣٤٬٥٦٧٫٨٩
list de: a, b und c
plural de 1: One
```

所以 **M14 的天花板是 1354 − 11（`$262`）= 1343**，比参考高 11 条。

### 2.2 只有 13 条真的需要「硬编码 locale 期望值」

我扫了全部 `assert.sameValue(…, "字面量")`，期望值是**特定 locale 格式**的只有 **13 个文件**，
全在 `NumberFormat`，只涉及 **6 个 locale**（`en-US de-DE ja-JP zh-TW ko-KR pt-PT`）：

```
NumberFormat/prototype/format/{signDisplay-negative-*,notation-compact-*,unit-de-DE,formatRange/*}.js
```

其余 1341 条的断言是**结构性**的：`resolvedOptions()` 字段、异常类型、`options` 读取顺序、
`@@toStringTag`、`supportedLocalesOf` 形状、以及 `formatToParts` 的分段拼回来等于 `format`
（不依赖 locale 的判据）。

**这决定了 M14 不是「先买一份 CLDR 才能开工」**：`icu` 一接上，那 13 条也自动对——
实测 `de: 1.234,5`、`en-IN: 12,34,567.89`、`ja: 1,234.5` 与参考逐字符相同。

## 3. `icu` 实测：数据、算法、体积、依赖

### 3.1 全部 pure Rust，零 C 依赖

`icu` 元 crate 的依赖树（39 个包，与 `temporal_rs` 那棵高度重合）：

```
$ grep -E "^(cc|bindgen|libc)" deps.txt
(空)
```

没有 `cc`、`bindgen`、`libc`、`*-sys`。**引擎侧「零 C 依赖」这条能保持。**

> 这是 **Linux 上**量到的树。macOS 上 `temporal_rs` 默认的 `sys-local` 会经 `iana-time-zone`
> 拉进 `core-foundation-sys`（apple 专属的 FFI 声明，不编 C、不 vendor）；linux 与 windows
> 目标的闭包里仍然什么都没有。NFR-7 ② 因此按目标平台判，见 §4.2。

### 3.2 体积必须按部件分期（这是唯一真实成本）

实测各部件 strip 后的二进制增量（空 baseline 332 KB）。**行名是 `icu` 元 crate 里的 `pub mod`**，
依赖声明只有一行 `icu = { version = "2.4", features = ["compiled_data"] }`：

| 实际调用的模块 | strip 后 | **增量** |
|---|---|---|
| 空 baseline | 332 KB | — |
| `icu::decimal` + `icu::locale` | 424 KB | **+92 KB** |
| + `icu::datetime` + `icu::calendar` | 1.52 MB | **+1.19 MB** |
| + `icu::collator` | 2.77 MB | **+2.43 MB** |
| + `icu::segmenter`/`plurals`/`list`（全量） | 2.89 MB | **+2.56 MB** |
| `temporal_rs`（M13 用，独立 crate） | 790 KB | **+458 KB** |

`icu::datetime` 一步就 +1.19 MB，因为它把日历、时区、模式、`dayPeriod` 全带进来了。
`icu::collator` 再 +1.24 MB（UCA 表）。

**这是体积上限，不是必然值**：因为 `compiled_data` 是按「实际被引用到的构造函数」裁数据的。
所以分期的意义不只是排期，**还是体积控制**——A 期只调 decimal/locale 就只付 92 KB。

**结论：`qjs` 现在 strip 后 6.5 MB，全量 Intl+Temporal 后约 10 MB**——与参考
（未 strip 9.6 MB）同量级，可接受，但**默认关**（`--experimental` + feature）。

### 3.3 grapheme 切分实测正确

`Segmenter` 需要的 grapheme 边界，`icu::segmenter` 直接给：

```
"e\u{301}x"              -> 2 clusters  ← e+组合符是一个
"abc"                    -> 3 clusters
"👨‍👩‍👧‍👦"                  -> 1 cluster   ← ZWJ 家庭 emoji
```

我们自己不必写 UAX #29。**注意**：我们已有的 `unicode_tables.rs`（697 KB）是正则的
script/property 表，与 UAX #29 的 `Grapheme_Cluster_Break` 不是同一张表，**不要复用**。

## 4. 与既有约束的关系

### 4.1 MSRV 必须抬：1.85 → 1.88

实测：

```
icu 2.4（元 crate）      rust-version = "1.88"   edition 2024
icu_datetime 2.4        rust-version = "1.88"
icu_decimal  2.4        rust-version = "1.88"
temporal_rs  0.2        rust-version = "1.86.0"
我们的 Cargo.toml        rust-version = "1.85"
```

`icu` 2.4 是 **edition 2024 + rustc 1.88**。NFR-12 的 1.85 是我们自己定的，抬到 **1.88**
即可（本机 stable 1.100、另外装了 1.96）。

**这是 M14 的第一个动作，不是最后一件事**：`cargo +1.88 check --workspace` 先过，
再谈接了谁。否则做完发现 MSRV 不成立，返工的是整个 feature 设计。

### 4.2 NFR-7 必须改（与 M13 同一处改动）

见 [`m13-plan.md`](m13-plan.md) §4.1。判据从「引擎零依赖」换成三条可分别验证的规则：

1. `quickjs-gc`/`parse`/`compile`/`regexp` 依赖树为空（**不变**）；
2. **新**：引擎侧任何依赖树里不得出现 `cc`/`bindgen`/`libc`；`*-sys` 按目标平台判——跨**多于一个**
   目标跟随引擎的算违规，只在一个目标出现的（`core-foundation-sys ← iana-time-zone ←
   temporal_rs`，apple 专属）是平台自己的 FFI 声明，**报 note 不报错**。这处收窄是
   v0.22.0 之后在 macOS 上撞出来的：同几棵树在 Linux 上绿、macOS 上红（见
   `handoff.md` §6.5g 与 `docs/requirements.md` NFR-7 ②）；
3. 可选 feature **默认关**，无 feature 构建的依赖树与今天逐包一致。

### 4.3 新增 crate：`quickjs-intl`

M14 与 M13 共用一个数据/算法层 crate，`quickjs-pure` 通过 feature 引用它：

```
crates/quickjs-intl/         ← 新的；唯一允许 icu / temporal_rs 的地方
  Cargo.toml                 icu = { version = "2.4", features = ["compiled_data"] }
                             temporal_rs = { version = "0.2", features = ["compiled_data"] }
  src/locale.rs              BCP-47（CanonicalizeUnicodeLocaleId）、Locale 记录
  src/number.rs              NumberFormat 的 pattern/rounding/notation 算法
  src/datetime.rs            DateTimeFormat 的 pattern/skeleton 算法
  src/collate.rs             Collator
  src/segment.rs             Segmenter
  src/plural.rs / list.rs / reltime.rs / displaynames.rs / durationfmt.rs
```

`quickjs-pure` 里新增 `crates/quickjs-pure/src/builtins/intl/*.rs`，那些文件只做
**ECMA-402 的绑定**（参数转换、`options` 读取顺序、`resolvedOptions`、`formatToParts` 分段），
**不碰算法**。

### 4.4 绑定层的核心映射：ECMA `options` → ICU fieldset

`DateTimeFormat` 的整个 `options` 面（`{year, month, day, weekday, hour, minute, …}`）在
`icu` 里对应 `FieldSetBuilder` 的**六个 `pub` 字段**，这是绑定层唯一需要设计的映射：

```rust
use icu::datetime::fieldsets::builder::{FieldSetBuilder, DateFields};
use icu::datetime::options::Length;

let mut b = FieldSetBuilder::new();
b.date_fields     = Some(DateFields::YMD);   // 由 {year,month,day} 的取值组合决定
b.length          = Some(Length::Long);      // dateStyle/timeStyle
b.time_precision  = Some(TimePrecision::Minute);
b.zone_style      = Some(ZoneStyle::…);
b.year_style      = Some(…);                 // era
let fs = b.build_date().unwrap();            // 不合法的组合在这里给出 BuilderError
let f  = DateTimeFormatter::try_new(locale.into(), fs).unwrap();
```

实测（同一段代码换 locale，`TextStyle`/字段组合不变）：

```
en YMD long: March 15, 2024
de YMD long: 15. März 2024
ja YMD long: 2024年3月15日
en MDE long: Friday, March 15
```

`formatToParts` 也在这里：`icu` 的输出是 `FormattedPart` 序列，需要一次到规范
`Intl.DateTimeFormatPart` 类型枚举（`"year"`/`"month"`/`"literal"`/…）的映射。
**C 期开工前先打样这一段**，它是整个 M14 里唯一「ICU 的输出模型与规范不完全同构」的地方。

同理，`NumberFormat` 的 `notation`/`compactDisplay`/`unit`/`currency` 对应
`icu::decimal::options::{Notation, RoundingMode, GroupingStrategy, SignDisplay}`。

## 5. 分期

| 期 | 内容 | 覆盖（估） | 体积增量 |
|---|---|---|---|
| **0** | MSRV → 1.88；`quickjs-intl` 骨架；NFR-7 三条断言；`--experimental` 接线 | 0 | 0 |
| **A** | `Intl` 命名空间 + `Locale` + `getCanonicalLocales` + `supportedLocalesOf` + `Intl.@@toStringTag` + `FallbackSymbol` + `String/Date/Number/BigInt` 的 `toLocale*`/`localeCompare` 转接 | ~330 | +92 KB |
| **B** | `NumberFormat` 全量（notation/compact/unit/currency/roundingMode/signDisplay/`formatToParts`/`formatRange`） | +251 | 0（已含） |
| **C** | `DateTimeFormat`（dateStyle/timeStyle/字段组合/`dayPeriod`/`formatRange`/`timeZone`） | +246 | +1.19 MB |
| **D** | `Collator` + `PluralRules` + `ListFormat` + `RelativeTimeFormat` | +279 | +1.24 MB（collator） |
| **E** | `Segmenter` + `DisplayNames` + `DurationFormat` | +246 | +0.13 MB |
| **F** | 收口：13 条参考失败的用例（`icu` 白拿）、C ABI `JS_AddIntrinsicIntl` 答 `0` | +11 | 0 |

### 5.1 A 期就有 330 条门禁

`Locale`（190）+ `Intl` root（66+22）+ `String/Date/Number/BigInt`（49）+ `FallbackSymbol`（2）
= **329 条**，且**只需要 `+92 KB`**（实际只调 `icu::decimal` + `icu::locale`）。

**A 期跑不到 90% 就停**，说明绑定层设计有问题——这是本项目在 `test/built-ins` 上验过
两百遍的形状（`docs/test262-status.md` §4.53），不是新工作。

### 5.2 `DurationFormat` 放最后

110 条，要 `icu` 的 `unstable` feature（`icu::experimental`，内部依赖 `icu_experimental 0.7`）。
放 E 期，若 API 不稳就整块记成
「已知缺口」——不做假承诺。

> **B 期更新**：`unstable` 实际上在 B 期就为 **compact notation** 打开了——compact 的除数和后缀
> 是 CLDR 数据而不是算法，自己按 `icu_decimal` 的 symbols 重推会成为第二份会漂移的数据。
> 已验证它只拉入 `icu_experimental`，**不会**带入 `cc`/`bindgen`/`libc`/`*-sys`，NFR-7 的三条
> 断言照旧通过，所以 `DurationFormat` 到时不必再单独开一次。

### 5.3 顺带省下的两件事（元 crate 里有，不用自己做）

| 我们现有的 | `icu` 里的对应 | 用在哪 |
|---|---|---|
| `crates/quickjs-pure/src/normalize.rs` + `normalize_tables.rs`（201 KB，UCD 生成） | `icu::normalizer`（`Compose`/`Decompose`） | `String.prototype.normalize` 与 `localeCompare` 的规范等价 |
| `crates/quickjs-regexp/src/casefolding_tables.rs`（35 KB） | `icu::casemap` | `\p{…}` 的 case folding |

**这两项 M14 不换掉**——它们是 `test/built-ins` 100% 的既有基础设施，换掉是拿 18406 条
去赌一个等价性证明，收益是 236 KB 体积。**记在这里是为了将来体积真的成为问题时知道
有一条现成的路**，而不是现在动。

真实能省的是 `localeCompare`：`string.rs:587` 现在只做 NFC 再比码元，注释里写明
「no locale data, because there is no locale here to have data for」。M14 之后这句注释
不成立了，**A 期就把 `localeCompare` 接到 `icu::collator`**（它本来就在 A 期的转接清单里）。

### 5.4 `Collator`：参考实现完全没有 locale tailoring，`icu` 有

参考的 `Collator` 按**裸码点**比较，与 locale **完全无关**——六个 locale 给同一个答案：

```js
["sv","de","cs","en","tr","lt"].forEach(l => {
  const c = new Intl.Collator(l);
  print(l, c.compare("ä","z"), c.compare("ch","h"));   // 全部 -25 -5
});
```

`icu::collator` 则真的按 locale 定制：

| locale | 输入 | 参考 | `icu::collator` | 谁对 |
|---|---|---|---|---|
| `sv` | `ä` vs `z` | `-25`（`<`） | `1`（`>`） | **`icu`**——瑞典语 `ä` 排在 `z` 之后 |
| `de` | `ä` vs `z` | `-25` | `-1` | 一致 |
| `cs` | `ch` vs `h` | `-5` | `1` | **`icu`**——捷克语 `ch` 是独立字母，在 `h` 之后 |
| `de` primary | `ö` vs `o` | `1` | `0` | **`icu`**——`sensitivity:"base"` 下必须相等 |

（最后一行是 `icu` 按 `Strength::Primary` 建的 collator；参考的 `resolvedOptions().sensitivity`
报 `"base"` 但答案没变，即**报告的选项与实际行为不一致**。）

**test262 测不出来**：`Collator` 那 65 条里没有一条断言具体 locale 的排序结果。相关的两条是
`canonically-equivalent-strings.js`（只要求规范等价对得 `0`）与 `bound-to-collator-instance.js`
（**自相对**：`.sort` 用绑定函数的顺序必须等于直接用 `collator.compare` 的顺序）。
所以这块是**「参考错、我们对，分数一样」**——但用户拿它排瑞典语名字时能看出区别。

记在这里有三个用途：
1. §2.1 的「参考的 1332 是下限」在 `Collator` 上同样成立；
2. **不要**拿「和参考比排序结果」当验收判据——`scripts/lang-diff.py` 那种对拍在这里会
   把我们的正确答案报成 diff；
3. 这是 M14 里唯一一处**引擎行为会超过参考**的地方，值得写进 README 而不只是 CHANGELOG。

### 5.5 B 期实测：`intl402/NumberFormat` 246/250，以及「哪几条规则必须问数据」

`QJS_EXPERIMENTAL=1`、`--features intl`、test262 `380d42b7` 上逐个目录跑出来的：

| 目录 | 通过 | 余下 |
|---|---|---|
| `intl402/NumberFormat` | **246/250** | 3 条 `formatRange*` + 1 条要 `Collator` |
| `intl402/Number` | 7/7 | — |
| `intl402/BigInt` | 11/11 | — |
| 整个 `intl402` | **464** 通过 / 808 失败 / 2133 跳过 | `Temporal` 2051 条属 M13 |
| `test/built-ins` | **18406/18406** | 无回归 |
| `test/language` | **23740/23740** | 无回归 |

#### 三条规则数据里有、算法里推不出

§2.2 说过「只有 13 条要 locale 期望值」。B 期走完发现真正要问数据的是**宽度选择**，而
`icu` 的 measure 数据把它拆成了 `Core`/`Extended`/`Outlier` 三套 marker：

| 宽度 | 规则 |
|---|---|
| `short` | 第一个有该单位的 marker（`Core` 优先）。`en` 要 `"fl oz"` 而不是 `Extended` 的 `"fl oz US"` |
| `narrow` | 优先与数字紧贴（无分隔符）的那个：narrow 数据不写空格，还带空格的是 short 名 |
| `long` | **拒绝**与 short 拼写相同的那个：`en` 的 `long-kilometer` `Core` 就是 `"km"`，真名 `"kilometers"` 在 `Extended` |

第三条修掉了 B 期第一轮记的「`en-US long` 输出 `km per hour`」，也说明「上游数据不全」这个
结论下得太早：`Extended` 里那一份一直是完整的，只是没被读。

复合单位同样是数据对齐问题而不是拼装问题：**分子取所请求宽度、分母取同一宽度**
（`short`/`narrow` 是 `"km/h"`，`long` 是 `"kilometers per hour"`），且 affix 是
**两侧各一个**（`ja` `"時速 987 キロメートル"`、`zh-TW` `"每小時 987 公里"`），不是
「文本 + 前后标志」——后者写不出这种形态，也解释不了负数时符号插在前缀**之后**。

#### 三处确实得写表（都是「数据没编进表」而不是「算法不会」）

| 位置 | 表 | 依据 |
|---|---|---|
| 速度长写前缀 | `ja`/`ko` 的 `時速`/`秒速`、`시속`/`초속` | CLDR 有 `speed-*` 显式条目，`icu` 没有 `per` 组合的语序数据 |
| `ko` 复合分母 | `hour → "h"`、`second → "s"` | `speed-kilometer-per-hour` 显式写 `"{0}km/h"`，而 `duration-hour` 的 narrow 名是 `"시간"` |
| `percent` 长写 | `en`/`de`/`ja` 三个词 | CLDR 把它放 `percentPatterns`（当符号）；长写单词没有随包数据 |

第二、三行都是**已知缺口**而非完备实现：`percent` 的其它 locale 会回退到符号（`fr` 长写应为
`"pour cent"`），而 sanctioned 单位里只有 ja/ko 的速度条目需要覆盖语序。判定标准是
`test/intl402/NumberFormat/prototype/format/unit-*.js` 那批逐字符断言——它们点名了具体
wording，其余 1341 条是结构性的（§2.2 的老结论依然成立）。

#### 站在 B 期门口的三件事

1. **`formatRange`（3 条）**：不是 locale 数据问题，是要按 CLDR `rangePatterns` 合并两端
   affix（`$3 – $5` 的 `$` 只写一次、`~$3`、`+$2.90–3.10`），`formatToParts` 还要
   `source: "startRange"/"endRange"/"shared"`。这是 `NumberFormat` 里最后一块真算法。
2. **`this-value-ignored`（1 条）**：遍历全部 Intl 构造器，`Collator` 不在就是 `TypeError`。
   它随 D 期自动转绿，不是 `NumberFormat` 的欠账。
3. **`Intl.Locale-info`**：`supportedLocalesOf` 修对之后，
   `Locale/prototype/getNumberingSystems/unsupported-defaults-to-latn.js` 从「假绿」变成
   真失败（它靠 `supportedLocalesOf` 筛 locale，筛不动就整段跳过）。这条记在 Locale 上，
   与 D 期的 `Collator`/`Locale-info` 数据同批。

### 5.6 C/D 期实测：`intl402` 991/3394，C 期余下的 64 条**全部**是 Temporal

`QJS_EXPERIMENTAL=1`、test262 `380d42b7` 上逐个目录跑出来的（v0.22.0 之后、M13 A 期
之后各跑过一次，两次的 C/D 四个 area 数字完全相同）：

| 目录 | 通过 | 余下 |
|---|---|---|
| `intl402/Collator` | **64/64** | — |
| `intl402/PluralRules` | **52/52** | — |
| `intl402/ListFormat` | **80/80** | — |
| `intl402/RelativeTimeFormat` | **79/79** | — |
| **D 期合计** | **275/275** | 0 |
| `intl402/DateTimeFormat` | **181/245** | 64，**全部带 `features: [Temporal]`** |
| `intl402/Intl/supportedValuesOf` | 22/25 | 2 条要 `DisplayNames` 的货币/日历数据、1 条要 `Collator` 的 collation 标识符 |

#### 分母为什么从 1272 变成了 3394

v0.22.0 发布时写的是「`intl402` 958/1272」。1272 不是 `intl402` 的规模，是**当时可运行的那部分**：
`Temporal` 还是「引擎没这个功能」，2051 条按 feature 跳过。M13 A 期接上 `temporal` 编译期
feature 之后它们立刻变成可运行（`MISSING_FEATURES` 里 `Temporal`/`Intl` 早已改成按本次
构建是否带该 feature 决定，见 `crates/quickjs-conformance/src/bin/test262.rs:295`）。所以：

| | 可运行 | 通过 | 失败 |
|---|---|---|---|
| 整个 `intl402`（现在） | 3394 | **991** | 2403 |
| 其中 `intl402/Temporal/` 目录 | 2051 | 32 | 2019 |
| 其中目录外（M14 的范围） | 1343 | **959** | 384 |

**目录分不干净，按用例头部的 `features:` 分才准**：`DateTimeFormat` 的 64 条失败在
`intl402/DateTimeFormat/` 里，但它们是 Temporal 的用例；反过来 `intl402/Temporal/` 里也有
不带该 feature 的。按 feature 分是：带 `Temporal` 的 2121 条可运行（33 通过），不带的
1273 条（958 通过、315 失败）。两种口径的差额全部来自这 64 条，所以**把它们算成 M13
的欠账还是 M14 的欠账，会直接改变两边的百分比**。判定标准取规范的归属：这 64 条测的是
`FormatDateTime` 对 `IsTemporalObject` 的分支（`ToDateTimeFormattable` 返回对象本身、
`SameTemporalType` 不一致要抛、`PlainDate` 不能做 `TimeClip`），要的是**Temporal 的类型**
而不是 `DateTimeFormat` 的格式化——`temporal-objects-format-with-era.js` 之类在引擎没有
`Temporal.PlainDate` 之前无法通过，**如实记在 M13 的 B/D 期**，不在这里凑数。

三条「名字里没有 temporal」的失败同样核实过，头部都有 `features: [Temporal]`：
`formatToParts/dangi-calendar-dates.js`（构造 `new Temporal.PlainDate(1, 1, 1, "dangi")`
只为读 `dangiYearOffset`）、`formatRange{,ToParts}/to-datetime-formattable-with-different-arg-kinds.js`
（`SameTemporalType` 的六种对象）。

#### 目录外余下 384 条的归属

| 数量 | 位置 | 归属 |
|---|---|---|
| 110 | `DurationFormat` | M14 E 期（计划内，未做） |
| 75 | `Segmenter` | M14 E 期 |
| 67 | `Locale` 的七个 `getX`（`Locale-info`） | M14 A 期遗留，要 CLDR 的周/时区/文字数据 |
| 64 | `DateTimeFormat`（Temporal 用例） | **M13 B/D** |
| 52 | `DisplayNames` | M14 E 期 |
| 5 | `Intl`（2 条 `getCanonicalLocales` 的 `t-` 扩展规范化、3 条 `supportedValuesOf`） | A 期/E 期遗留 |
| 3 | `NumberFormat` 的 `formatRange*` | B 期遗留（真算法） |
| 3 | `String.prototype.localeCompare` | 要 `Intl.Collator` 的异常面，A 期遗留 |
| 5 | `Array`/`TypedArray`/`Date` 的 `toLocaleString` 与 1 条 root | A 期遗留 |

**E 期（`Segmenter` + `DisplayNames` + `DurationFormat`）是 M14 最后一个分期**，
不在 C/D 的验收里，所以 v0.22.0 的「六个构造器全部可用」不带它。

#### E 期实测（v0.24.0）：+239 / −0，`intl402` 3310/3394

`Intl.Segmenter` **77/77**、`Intl.DisplayNames` **56/56**、`Intl.DurationFormat`
**110/110**（计划估 246，实际 239 是这三个目录的可运行数）。逐用例差分 **+239 / −0**。
`DurationFormat` 落地后 `Duration.prototype.toLocaleString` 也能走它了，于是
`intl402/Temporal` 2051/2051 —— 两个 Temporal 套件合起来 **6677/6677**。

余下 84 条：`Locale-info` 的七个 `getX` **67**（要 CLDR 的周/时区/文字数据，仍开着），
其余 17。三条与这三个构造器有关的顺带修复记在 `CHANGELOG` v0.24.0：
`Value::strict_equals` 把含未配对代理项的串一律判等、`NumberFormat.formatToParts`
对字符串参数丢精度、单位名没有复数（`1 days`）。

**三处「ICU4X 没有、规范要」的边界**，全部按 spec 的 `fallback: "code"` 语义，
不是编一个名字出来：

| 位置 | ICU4X 的回答 | 我们的回答 |
|---|---|---|
| `DisplayNames` 的 `currency` / `calendar` / `dateTimeField` | 没有显示名数据（`CurrencyDisplaynameV1` 是数词格式用的复数串，不是单数名） | 回原码；`fallback: "none"` 时回 `undefined` |
| `DisplayNames` 的 `fallback` 选项 | `of()` 源码里是 `TODO: Respect options.fallback` | 我们实现 |
| `DurationFormat` 的整条算法 | `icu::experimental::duration` 是另一套行文 | 按 §1.1.14 用**自己的** `NumberFormat` + `ListFormat` 组合（test262 的参考实现也是这么算的） |

#### C/D 两期各自的门禁数字

| 期 | 计划（§5） | 实测 | 判据 |
|---|---|---|---|
| C | +246 | `DateTimeFormat` 138 → **181**（可运行 245），`supportedValuesOf` 0 → 22 | 计划写 +246 是按整个目录算的；245 是本次 test262 的可运行数，1 条 `$262.createRealm` 跳过 |
| D | +279 | **+275**（64+52+80+79），四个 area 全部 100% | 计划的 279 含 `supportedValuesOf` 与 `NumberFormat` 的连带条目，实际连带修掉 4 条，净 275 |

两个主套件在两次测量里都是 `test/built-ins` **18406/18406**、`test/language`
**23740/23740**，`scripts/test262-diff.py` 对基线逐用例差分 **+0 / −0**。

### 5.7 F 期实测（v0.25.0）：`intl402` 3310 → 3386/3394，余 8

E 期把三个构造器做完之后余 84 条，账是两笔：`Locale-info` 的七个 `getX` **67**、其余 **17**。
F 期把前者做到 64/67、后者修掉 12，逐用例差分 **+76 / −0**。

| 做完 | 条数 | 怎么做的 |
|---|---|---|
| `Locale-info` 六个 `getX` | 64 | `getWeekInfo` 走 `icu::calendar::week::WeekInformation`；`getTextInfo` 走 `LocaleDirectionality`；`getHourCycles` 走 `locale_hour_cycle`（区域按 `rg` > 区域 > `sd` > likely > `001` 取，`001` 用 `und-001`）；`getNumberingSystems` 走 `decimal/symbols/v1`；`getCalendars` 走 `calendar/preferred/v1` 的**首选项**；`getCollations` 走「本 build 的 `Collator` 真能解出的那些」，空则回根 `["emoji","eor"]` |
| 零散 17 条里的 12 条 | 12 | `Array`/`TypedArray.toLocaleString` 转发参数（只在 `Intl` 已安装时）、`localeCompare` 改走 `Collator`、`Date.toLocale*String` 的非有限时间值答 `Invalid Date`、`supportedValuesOf` 的两条交叉校验（`AVAILABLE_COLLATIONS` 改成引用 `AVAILABLE_COLLATION_TYPES`，去掉 ICU4X 没有数据的 `dict`/`phonetic`/`searchjl`）、`DisplayNames` 的 `currency` 只在 `AVAILABLE_CURRENCIES` 里答名字、`-t-` 扩展的 BCP 47 语法校验与 `m0-names` → `m0-prprname`、重复单例子标签 |

**余 8 条，四条都是 ICU4X 2.4 没运那份 CLDR 数据**（逐条见
[`test262-status.md`](test262-status.md) §2.1）：`NumberFormat.formatRange*` 3（没有
number-range patterns）、`DateTimeFormat.formatRange*` 的时间区间模式丢 `second` 2、
`getCalendars/region-priority` 1（只有首选项）、`getTimeZones` 2（没有区域→时区表）。

**两条实测行为修正**：
- `dict`/`phonetic`/`searchjl` 三个 collation 在 ICU4X 的 collator 数据里**任何 locale
  都没有**（探了 60 个 locale），所以 `supportedValuesOf("collation")` 从 12 项变 **9** 项。
  之前那 12 项里 `dict` 是第二张表自己加的、`phonetic`/`searchjl` 是从 CLDR 的
  `bcp47/collation.xml` 抄的——三张表互相不认识，`collations-accepted-by-Collator.js`
  两个方向一起校验才发现。
- 时间区间模式：ICU4X 在「只差小时」时选 `h:mm a – h:mm a`，V8/Node 选
  `h:mm:ss a – h:mm:ss a`。请求里有 `second` 也拿不到，改不动上游。

## 6. 不做清单（**写死，免得被当成"待做"**）

| 不做 | 理由 |
|---|---|
| 自己生成 CLDR 子集（`gen-locale-data.py` 那条路） | `icu` 的 `compiled_data` 免掉；生成表是参考实现当年的权宜 |
| 自己实现 UCA / grapheme | `icu::collator` / `icu::segmenter` 有；我们已有的正则 Unicode 表**不是** UAX #29 的那张 |
| `Intl` 默认开启 | 与参考一致：`--experimental` 才有 |
| 全 locale 的 `supportedLocalesOf` 造假 | `icu::locale` 的数据是诚实的；报什么就是什么 |
| `icu` 元 crate `unstable` feature 之外的不稳定 API | 只用 `2.4` 稳定面；`unstable` 在 B 期因 **compact notation**（`icu_experimental` 的 `CompactDecimalFormatter`）与 **measure unit** 打开，`DurationFormat` 复用同一开关 |

## 6.5 `temporal_rs` 与 `icu` 的关系：**分层，不是竞争**

这是 M13/M14 分家时最容易搞错的一点，单独记一节。

### 结论

**`temporal_rs` 是「日期/时间的语义层」，`icu` 是「locale 数据与格式化层」。两者互为上下游，
不是二选一。**

| | `icu` | `temporal_rs` |
|---|---|---|
| 管什么 | locale 数据、格式化、排序、切分 | Temporal 的**语义**：历法换算、时区转换、舍入、差值 |
| 版本 | 2.4 | 0.2.6（内部依赖 **同一版** `icu_calendar` / `icu_locale_core` 等 6 个 `icu_*`） |
| 体积增量 | +2.56 MB（全量） | **+458 KB**（因为 ICU 那部分**已经算过了**） |
| 需要的 feature | `compiled_data` | `compiled_data`（`tzdb` 走 `jiff-tzdb`） |

### 证据一：`temporal_rs` 自己就站在 `icu` 上

```
$ cargo tree -e normal | grep '^icu'    # temporal_rs 的树
icu_calendar v2.4.0      icu_locale_core v2.4.0     icu_locale_fallback v2.4.0
icu_calendar_data v2.4.0 icu_locale_fallback_data v2.4.0  icu_provider v2.4.0
```

两者一起声明时 **`Cargo.lock` 里 `icu_calendar` 只出现一次**（2.4.0），不重复编译。

### 证据二：体积是「相加减重叠」，几乎不重复付费

| | strip 后 | 增量 |
|---|---|---|
| 空 baseline | 332,408 | — |
| 只 `temporal_rs` | 790,784 | +458,376 |
| 只 `icu` 全量 | 2,887,800 | +2,555,392 |
| 朴素相加 | 3,346,176 | |
| **两者同时用** | **3,304,392** | 重叠只省 **41,784** |

重叠只有 42 KB——说明 **`temporal_rs` 那 458 KB 里绝大部分是它自己的代码，不是 ICU 的重复**。
换句话说：**接了 Intl 之后，Temporal 的边际成本仍然是 ~458 KB，不是 0**。

### 证据三：能力不重叠，各缺一块

| 能力 | `icu` 有 | `temporal_rs` 有 | 谁做 |
|---|---|---|---|
| 历法换算（ISO ⇄ Japanese 等） | ✅ `icu::calendar` | ✅ 封装好的 `PlainDate::with_calendar` | **`temporal_rs`**（Temporal 的历法语义是规范行为，不是数据） |
| 时区转换 + 完整 IANA | ❌ | ✅ `tzdb` | **`temporal_rs`** |
| `Duration`/`until`/`since`/舍入 | ❌ | ✅ | **`temporal_rs`** |
| `toLocaleString` 的数字/日期格式化 | ✅ | ❌（源码里零 `toLocale`、零 `icu_datetime` 引用） | **`icu`** |
| `DurationFormat`/数字格式化 | ✅ | ❌ | **`icu`** |

实测同一个能力在两边的形状：

```rust
// icu::calendar —— 数据层，给你 era/year
iso.to_calendar(Japanese::new()).era_year()
// EraYear { year: 6, extended_year: 2024, era: "reiwa", era_index: Some(6), ambiguity: CenturyRequired }

// temporal_rs —— 语义层，已经是 Temporal 需要的形状
PlainDate::from_str("2024-03-15")?.with_calendar(Calendar::JAPANESE)
// era_year() = Some(6), era() = Some("reiwa"), month() = 3
```

**Temporal 的 `toLocaleString` 就是两者的接缝**：`temporal_rs` 算出「2024-03-15 是令和 6 年 3 月」，
`icu::datetime` 把它按 locale 排版成 `"令和6年3月15日"`。`intl402/Temporal` 那 2051 条里
`toLocaleString` 相关的部分，**正是这条接缝**——所以 M13 的 E 期必须等 M14 的 C 期。

### 由此得到的两条排期约束

1. **M14 先做不只是「依赖方向」，还是体积上的次序**：先接 `icu`（+2.56 MB），再叠
   `temporal_rs`（**+458 KB**）。反过来先接 Temporal 也不亏，但 `toLocaleString` 会缺角。
2. **两者必须在同一个 crate（`quickjs-intl`）里声明**，否则 `icu_calendar` 的
   `compiled_data` 会被两份 feature 解析拉进两份数据。已实测同一 crate 内声明时
   `Cargo.lock` 只有一个 `icu_calendar`。

## 7. 顺序：M14 先，M13 后

理由见 [`m13-plan.md`](m13-plan.md) §7：`intl402/Temporal` 的 2051 条里有一批 `toLocaleString`
**必须有 Intl**；反过来 Intl 一条都不需要 Temporal。顺序反了要在 M13 留尾巴。

## 8. 验收口径

| 项 | 判据 |
|---|---|
| `test/intl402`（不含 Temporal） | 1354 条，目标 **≥ 1343**（`$262` 那 11 条除外） |
| **原有套件** | `test/built-ins` 18406/18406 与 `test/language` 23740/23740 **一条都不能掉** |
| 差分 | 每个 `--outcomes` 集合差分 `+N / −0` |
| 体积 | 默认构建（无 `--experimental`）**字节数不变**；`--features intl` 的增量写进 README |
| 依赖 | §4.2 三条断言全过；`cargo +1.88 check --workspace` 过 |
| C ABI | `JS_AddIntrinsicIntl` 答 `0`，`symbols.rs` 对应那行从「在位但拒绝」改为「行为一致」 |

## 9. 风险

| 风险 | 缓解 |
|---|---|
| **MSRV 1.85 → 1.88 是公开承诺的变更** | 放在期 0，CHANGELOG 明写；这是 NFR-12 我们自己定的数，不是外部约束 |
| `icu` 体积失控 | §3.2 已按实际调用的模块量过；`compiled_data` 按引用裁剪，默认关 |
| `icu` 2.4 → 3.0 破坏性变更 | 写死精确版本（本项目已有此习惯）；升级是显式行为 |
| `formatToParts` 的分段与 `icu` 的输出模型不一致 | 这是绑定层的主要设计点。`Intl.NumberFormat`/`DateTimeFormat` 的 part 类型是规范枚举，`icu::decimal`/`icu::datetime` 给的是 `FormattedPart`，需要一次映射——**A 期就要打样，不要留到 B/C** |
| `--experimental` 开关在 CLI 里已解析但**从未使用**（`crates/quickjs-cli/src/main.rs:408` 赋值后无人读） | 期 0 顺手接线：这个开关现在是死代码，接了 Intl 才有意义 |
