# M13 计划：Temporal

> 状态：**进行中（A 期）**，2026-12-15 开工。写下 2026-12-09。本文所有「现状」与「上限」
> 数字都是当天实测的，命令附在各节里，可复现。前置阅读：[`requirements.md`](requirements.md)
> FR-9 / §8 决策 2、[`m14-plan.md`](m14-plan.md)（同一轮的 Intl）、[`test262-status.md`](test262-status.md)。
> A 期开工时的四项决策见 §10，其中「`Now` 的时间来源」是本轮唯一新增的事实。
>
> **本文推翻 2026-11-28 的「M13 不做」决定**，理由见 §1。

## 0. 一句话结论

**M13 = 把 `Temporal` 命名空间接到 [`temporal_rs`](https://crates.io/crates/temporal_rs) 上，
而不是自己写 22k 行日期历法。**

`temporal_rs` 是 Boa 团队的实现，**V8 也在用它**，自称「aims to be 100% test compliant」。
它把 Temporal 的**全部语义**（ISO 日历、其它日历、时区转换、舍入、解析、差值）都做完了，
且**全部纯 Rust**（39 个依赖、零 `cc`/`bindgen`/`libc`）。

留给我们的工作是**绑定层**：`Temporal.PlainDate.prototype.add` 这样的 JS 函数对象、
参数转换顺序、`options` 读取顺序、`TypeError`/`RangeError` 的判别、属性描述符。
test262 里这一类占 **43%（1983/4626 是 `assert.throws` 用例）**，是真正的工作量。

## 1. 为什么推翻「不做」

2026-11-28 不做的理由是这三条，**现在逐条都不成立了**：

| 当年写的理由 | 实测 |
|---|---|
| 「独立于引擎核心的巨型 API」 | 语义部分**已经有人做完了**，我们只写绑定层 |
| 「需要内置 tzdata」 | `temporal_rs` 的 `tzdb` feature 自带**完整 IANA 数据**（`jiff-tzdb`），不是 59 个时区的子集 |
| 「C 版默认构建里 `Temporal` 也是 `undefined`」 | **错**。`Makefile:47` 是 `CONFIG_TEMPORAL_INTL=y`，x86_64 默认开；`qjs --experimental` 就有完整 Temporal |

第三条是**事实性错误**，当年只是没跑过：

```sh
$ ./oracle/quickjs-master/qjs --experimental -e 'print(typeof Temporal)'
object
```

参考实现**有** Temporal，所以这项本来就在「与参考的差距」里。

## 2. 规模：6677 条，参考过 6664（99.8%）

Temporal 的用例分在两处，**必须合起来算**（锚点里记的 4624 只算了 `built-ins`）：

| 目录 | 条数 |
|---|---|
| `test/built-ins/Temporal` | 4626 |
| `test/intl402/Temporal` | 2051 |
| **合计** | **6677** |

`built-ins/Temporal` 按类型分布：

| 类型 | 条数 | | 类型 | 条数 |
|---|---|---|---|---|
| ZonedDateTime | 906 | | Instant | 467 |
| PlainDateTime | 778 | | PlainMonthDay | 199 |
| PlainDate | 656 | | Now | 66 |
| Duration | 545 | | root（`keys`/`prop-desc`） | 5 |
| PlainYearMonth | 511 | | toStringTag | 2 |
| PlainTime | 493 | | | |

### 2.1 上限由参考实现确定，不由猜测确定

按 test262 的 harness 规则（前置 `sta.js` + `assert.js` + 用例声明的 `includes`）逐条跑参考
`qjs --experimental`：

```
6677 temporal files
{'pass': 6664, 'error': 13}
```

**6664/6677 = 99.8%。** 剩下 13 条全部是**参考实现自己的缺陷**，不是规范歧义：

| 用例 | 参考实现答的 | 应该 |
|---|---|---|
| `ZonedDateTime/links.js` | `Europe/Nicosia !== Asia/Nicosia` | 同一个 zone（IANA link） |
| `equals/canonicalize-timezone.js` | `Pacific/Truk` 不规范成 `Pacific/Chuuk` | 规范化到 primary id |
| `equals/canonicalize-utc-timezone.js` | `Etc/GMT !== UTC` | 相等 |
| `timezone-case-insensitive.js` | `"eTc/gMt+1"` 原样返回 | 规范成 `Etc/GMT+1` |
| `timezone-ids-basic.js` | `Africa/CAIRO` 原样返回 | 规范成 `Africa/Cairo` |
| `etc-timezone.js` | `Etc/GMT-24` 不抛 | `RangeError` |
| `from/argument-valid.js` | `+00:00` 而非 `Africa/Bissau` | 保留 IANA id |
| `Duration/from/argument-string-invalid.js`、`since|until/rounding-at-limits.js`（2 条） | 不抛 | `RangeError` |
| `intl402` 的 `toLocaleString/lone-options-accepted.js`（2 条） | `"11 AM"` | 依赖 Intl，见 M14 |

**`temporal_rs` 在这 13 条上是对的。** 实测：

```
africa/abidjan       -> identifier "Africa/Abidjan"     ← 大小写规范
Africa/CAIRO         -> identifier "Africa/Cairo"       ← 同上
eTc/gMt+1            -> identifier "Etc/GMT+1"          ← 同上
Etc/GMT-24           -> Err(Range "Not a valid time zone string")
Africa/Cairo   offset +03:00                            ← 参考答 +00:00（错）
Australia/Sydney offset +10:00                          ← 参考答 +00:00（错）
Asia/Kathmandu offset +05:45                            ← 参考没有、返回 +00:00
```

所以**用 `temporal_rs` 的天花板不是 6664，是 6677 减去需要 Intl 的那 2 条 = 6675**。

### 2.2 时区数据：参考只有 59 个 zone，temporal_rs 是全量

这个差别直接决定能过多少条：

```sh
$ ls /usr/share/zoneinfo -R | grep -v ... | wc -l     # 全域 448
$ grep -o 'tz_trans_\w*' oracle/quickjs-master/temporal/tzdata_generated.c | sort -u | wc -l
59
```

用例里引用 IANA 名的有 **233 个文件**，其中 **453 个 zone 名参考没有内置**。
参考把这些静默当成 UTC——这既让一部分用例**假通过**（只比较 id 不比较 offset 的），
也让一部分**真失败**。

`temporal_rs` 的 `tzdb` 走 `jiff-tzdb`，是**完整 IANA 数据库**，含历史转换
（实测 `America/New_York` 1883 年的 `-04:56:02` 都对）。这条差距是白拿的。

## 3. 绑定层才是工作量：43% 的用例只测「抛不抛」

`built-ins/Temporal` 的 4626 条按「测什么」分类（一个用例可命中多类）：

| 类别 | 条数 | 占比 |
|---|---|---|
| `assert.throws(…)`（参数/选项验证） | 1983 | 43% |
| 属性描述符 / `verifyProperty` / `toStringTag` | 629 | 14% |
| `arguments` / `length` / `name` | 275 | 6% |
| `options` 读取顺序 | 569 | 12% |

典型的一条（`PlainDate/prototype/add/argument-not-object.js`）：

```js
const instance = new Temporal.PlainDate(2000, 5, 2);
assert.throws(TypeError,  () => instance.add(undefined), "undefined");
assert.throws(TypeError,  () => instance.add(null),      "null");
assert.throws(TypeError,  () => instance.add(Symbol()),  "Symbol");
assert.throws(RangeError, () => instance.add(""),        "empty string");
```

它一行都没碰历法，测的全是**转换顺序**——这正是本项目在 `test/built-ins` 上已经做过
两百遍的事（`docs/test262-status.md` §4.53「读内部槽代替规范操作」那批）。

**所以 M13 的形状是「一个已经成熟的能力 × 一个新 API 表面」**，不是「一个没人做过的工程」。

## 4. 与既有约束的关系

| 约束 | 影响 | 处理 |
|---|---|---|
| **NFR-7**：引擎 crate 零第三方依赖 | 冲突 | 见下 |
| 包体积 | 冲突 | 见下 |
| MSRV 1.85 / edition 2024 | 探针用 1.100 编过 | 需确认 `temporal_rs` 的 MSRV；不满足就抬 MSRV（NFR-12 本来就是我们自己写的） |
| `--experimental` 运行期开关 | 参考就是这样 | 照抄：默认不带 Temporal，`--experimental` 才建 |
| C ABI `JS_AddIntrinsicTemporal` | 现在恒答 `-1` | 有 Temporal 后答 `0` |

### 4.1 NFR-7 必须改，但改法是唯一合理的那种

NFR-7 现在的原话是「**引擎 crate 零第三方依赖**」。接了 `temporal_rs` 就不成立了。

**建议的改法：把「零依赖」从「引擎」收窄到「引擎核心」，新增一条明确的例外层。**

| 层 | crate | 允许依赖 |
|---|---|---|
| 核心 | `quickjs-gc` / `parse` / `compile` / `regexp` | **仍然零依赖**（`check.sh` 继续断言） |
| 引擎 | `quickjs-pure` | 新增例外：可选 feature 可以引 pure-Rust crate |
| 数据层 | **新增 `quickjs-intl`**（见 M14） | 允许 `icu`（元 crate）、`temporal_rs` 等 pure-Rust crate |
| 宿主层 | `quickjs-host` / `cli` | 现状不变（`rustix`/`libc`/`windows-sys`） |

**`temporal_rs` 与 `icu` 是分层关系，不是二选一**——`temporal_rs` 自己就依赖同一版 6 个
`icu_*`，两者同时在同一个 crate 里声明时 `Cargo.lock` 里 `icu_calendar` 只有一份。
体积上重叠只有 42 KB，所以接了 Intl 之后 Temporal 的边际成本仍是 **+458 KB**。
详见 [`m14-plan.md`](m14-plan.md) §6.5。

**判据从「零依赖」变成「零 C 依赖 + 核心零依赖 + 可选 feature 默认关」。** 这不是放宽，
是把一条太粗的规则换成三条能分别验证的规则：

1. `cargo tree -p quickjs-gc -p quickjs-parse -p quickjs-compile -p quickjs-regexp` 必须为空（不变）；
2. **新**：`scripts/check-no-engine-deps.sh` 增加一条断言——任何依赖树里不得出现
   `cc`、`bindgen`、`*-sys`、`libc`（引擎侧）。这条比原来"零依赖"更强，因为它连传递依赖都管；
3. 可选 feature 必须**默认关**，且 `cargo build -p quickjs-pure`（无 feature）的依赖树与今天一致。

### 4.2 体积

| 构建 | strip 后 | 增量 |
|---|---|---|
| 空 baseline | 332,408 | — |
| 只 `temporal_rs`（只用了几行 API，DCE 后的下限） | 790,784 | **+458,376** |
| 只 `icu` 全量（M14） | 2,887,800 | +2,555,392 |
| **两者合并** | **3,304,392** | 重叠只省 41,784 |

**接了 Intl 之后，Temporal 的边际成本仍是 +458 KB**——`temporal_rs` 那 458 KB 绝大部分是它
自己的语义代码，不是 ICU 的重复（`temporal_rs` 已依赖同一版 6 个 `icu_*`，不重复编译）。

真接进引擎后（所有 API 都被引用，DCE 失效）会更大，量级估计 Intl **+2.6 → 3 MB**、
Temporal **+0.46 → 1.0 MB**。`qjs` 现在 strip 后 6.5 MB，全量后约 **10 MB**
（参考未 strip 9.6 MB）。

处理：**Temporal 与 Intl 同在 `--experimental` 后面，走独立 feature**。默认构建体积不变。

## 5. 分期

| 期 | 内容 | 覆盖（估） | 依赖 |
|---|---|---|---|
| **A** | `quickjs-intl` crate 骨架 + `temporal_rs` 接线 + `Temporal` 命名空间 + 属性描述符 + `Now`(66) + `Instant`(467) + root/`toStringTag`(7) | **~540** | `temporal_rs` |
| **B** | `PlainDate` / `PlainTime` / `PlainDateTime` / `PlainYearMonth` / `PlainMonthDay` / `Duration` 的构造与字段访问 | ~2000 | A |
| **C** | 各类型的 `add`/`subtract`/`until`/`since`/`with`/`round`/`compare` —— 绑定层的大头 | ~1800 | B |
| **D** | `ZonedDateTime`（906 + intl402 的一部分）：时区解析、disambiguation、offset 显示 | ~1100 | C |
| **E** | `intl402/Temporal` 的非 Intl 部分（`toString`/解析细节）；**依赖 M14 的部分留到 M14 之后** | ~800 | D |
| **F** | 收口：13 条参考自己的缺陷（`temporal_rs` 已经对，白拿）+ C ABI 开关 | +13 | E |

**A–F 的判据都是同一句话：`test/built-ins/Temporal` 与 `test/intl402/Temporal` 的
逐用例差分 `+N / −0`，且两个原有套件的数字不变。**

### 5.1 A 期就能量的东西（避免"开发三个月才知道对不对"）

A 期结束必须能跑：

```sh
./target/release/test262 --root $T262 --dir test/built-ins/Temporal/Instant --show-failures 5
./target/release/test262 --root $T262 --dir test/built-ins/Temporal/Now --show-failures 5
```

`Instant`（467）与 `Now`（66）合计 533 条，是**最小的完整闭环**——含解析、舍入、比较、
`toString`、纪元纳秒边界。如果 A 期在这 533 条上达不到 95%，说明绑定层的设计有问题，
**必须在继续之前重做**，而不是往下堆 B/C。

## 6. 不做清单（**明确写死，免得被当成"待做"**）

| 不做 | 理由 |
|---|---|
| 自研历法算法 | `temporal_rs`（内部用 `icu_calendar`）已有；自己写只会更差 |
| 自研 tzdata 生成 | `jiff-tzdb` 是全量 IANA，`scripts/gen-tzdata.py` 这条路不用走 |
| `Temporal` 的 `--experimental` 之外默认开启 | 与参考一致：默认 `undefined` |
| C ABI 里 Temporal 的完整面 | `JS_AddIntrinsicTemporal` 只答成功/失败，不导出 Temporal 的 C 函数（参考也没有） |

## 7. 与 M14 的顺序

**M14（Intl）先做，M13（Temporal）后做。** 理由不是重要性，是**依赖方向**：

- `intl402/Temporal` 的 **2051 条**里，有一批是 `toLocaleString` 相关，**必须有 Intl 才能过**；
- 反过来，Intl 一条都不需要 Temporal。

先做 Intl，M13 的 E 期才能一次做完；顺序反了要在 E 期留一个「等 Intl」的尾巴。

## 8. 验收口径

| 项 | 判据 |
|---|---|
| `test/built-ins/Temporal` | 4626 条，目标 ≥ 4600（参考 4626−13 里减去需 Intl 的） |
| `test/intl402/Temporal` | 2051 条，目标见 M14 之后的分期 |
| **原有套件** | `test/built-ins` 18406/18406 与 `test/language` 23740/23740 **一条都不能掉** |
| 差分 | 每个 `--outcomes` 集合差分 `+N / −0` |
| 体积 | 默认构建（无 `--experimental`）字节数不变 |
| 依赖 | §4.1 那三条断言全过 |

## 9. 风险

| 风险 | 缓解 |
|---|---|
| `temporal_rs` 的 API 与 0.2.x 有破坏性变更 | 写死精确版本（本项目已有这个习惯），升级是**显式行为** |
| 绑定层比估计大 | §5.1 的 A 期 533 条门禁：**达不到就停** |
| `temporal_rs` 拉进一整棵 ICU 树 | 已实测 39 个依赖全 pure Rust；ICU 数据走 `compiled_data`，无运行期文件 |
| MSRV 不兼容 | 探针未用 MSRV 编译。**A 期第一件事是 `cargo +1.85 check`**；不行就抬 MSRV 并在 NFR-12 写清楚 |

## 10. A 期开工记录（2026-12-15）

四项决策，都是动手前必须先定、定错要重做的，按「影响面」排序。

### 10.1 `Now` 的时间来源：`temporal_rs` 的 `sys-local`，不是自己接 `HostHooks`

`temporal_rs` 0.2.6 的 `default = ["sys-local"]` 已经带了 `web-time` 与
`iana-time-zone`，`Temporal::local_now()` 读系统时钟、系统时区，**全是纯 Rust**：

```sh
$ cargo tree -p quickjs-intl --features temporal -e normal --prefix none \
    | grep -E "iana-time-zone|web-time|libc|winapi|core-foundation"
iana-time-zone
web-time
$ sh scripts/check-no-engine-deps.sh | tail -5
NFR-7 ok: no cc/bindgen/*-sys/libc in quickjs-pure (any feature set)
NFR-7 ok: quickjs-intl is pure Rust with intl/temporal on
```

所以**不需要**自己实现 `HostHooks`。曾经设想的「接 `quickjs-host` 的两个函数」
是多余的一层：`quickjs-pure` 自己的 `Date.now`（`builtins/date.rs:346`）就是直接读
`std::time::SystemTime`，`Temporal.Now` 走 `temporal_rs` 的同一条路，两者对
`Date.now()` 与 `Temporal.Now.instant()` 的一致性没有额外成本。

这一条同时也是 §4.1 第 2 条断言的证据：`iana-time-zone` 在 Linux 上读
`/etc/localtime` 与 `TZ`，不链 `libc`。

**代价**：`--features temporal` 的依赖闭包从 39 个多两个（`web-time`、
`iana-time-zone`）。两者都已在 `Cargo.lock` 里，无新增下载。

### 10.2 `temporal_enabled` 与 `intl_enabled` 分开，`any_compiled_in` 不变

`Realm` 现在只有 `intl_enabled`（`interp.rs:219`），由 `intl && has_intl()` 赋值。
加一个 `temporal_enabled: bool`，由 `intl && has_temporal()` 赋值——**共用一个
`--experimental` 开关**，两个 feature 各自决定自己有东西可开。理由是参考实现的行为：

```sh
$ ./oracle/quickjs-master/qjs -e 'print(typeof Temporal)'
undefined
$ ./oracle/quickjs-master/qjs --experimental -e 'print(typeof Temporal)'
object
```

一个运行期开关、两个编译期 feature，正好对上 §10.3 的「只开 `intl` 不装 `Temporal`」。

`crates/quickjs-pure/src/lib.rs:388` 的 `experimental && any_compiled_in()` 不变：
它问的是「这个 build 有没有东西可开」，不是「开的是哪一个」。

### 10.3 只编译 `intl` 时，`Temporal` 必须是 `undefined`（不是空对象）

`quickjs-pure` 的两个 feature 独立（`Cargo.toml:36-37`），四种组合都要正确：

| `intl` | `temporal` | `typeof Intl` | `typeof Temporal` |
|---|---|---|---|
| 关 | 关 | `undefined` | `undefined` |
| 开 | 关 | `object` | `undefined` ← 这一格最容易写错 |
| 关 | 开 | `undefined` | `object` |
| 开 | 开 | `object` | `object` |

第三、四行是 `built-ins/Temporal` 的 4626 条要的：它们只要 `temporal`，不装 `Intl`。
所以 `builtins/mod.rs` 的安装块要拆成两个独立的 `if`，不是一个 `if` 里套两个 `install`。

### 10.4 A 期的顺序：命名空间壳先于 `Now`，`Duration` 先于 `Instant.prototype`

三处依赖是硬的，顺序不能换：

1. **`Temporal` 命名空间壳 + 9 个属性**先做。它让 root 的 5 条（`prop-desc`、
   `keys`、`getOwnPropertyNames`、`toStringTag` 两条）立即可测，也是后面每一个
   构造器的安置点。
2. **`Now` 的 6 个方法**（实测参考导出的 `getOwnPropertyNames(Temporal.Now)` 是
   `instant,plainDateISO,plainDateTimeISO,plainTimeISO,zonedDateTimeISO,timeZoneId`，
   6 个不是 7 —— §5 表里的 66 条含 2 条 `toStringTag` 与若干 `prop-desc`）在
   `Instant` 之前做：`Now.instant()` 是 `Instant` 的第一个真实生产者，
   写它的时候 `Instant` 的内部槽格式才第一次被确定下来。
3. **`Duration` 的最小可构造面**在 `Instant.prototype.add/subtract/since/until`
   之前。这四个方法（28+27+71+70 = 196 条，占 `Instant` 的 42%）的签名里有
   `Duration`，先做 `Instant` 的 `toString`/`epochMilliseconds` 那一批（`round`/
   `equals`/`toZonedDateTimeISO`/`toJSON`/`valueOf`），再做 `Duration`，最后回头补
   这四个。

`toZonedDateTimeISO`（19 条）要 `ZonedDateTime`，那是 D 期。A 期先让它抛
`TypeError`（`"not implemented"`）还是先做一个最小 `ZonedDateTime`？**先不做**：
19 条里 12 条测的是参数校验（时区字符串能不能解析），这些可以用
`temporal_rs::TimeZone` 单独验；剩下的本来就要等 D 期，不占 A 期的 533 分母预算。

### 10.5 门禁怎么算

§5.1 说 533 条、95%。开工时按文件数重算一遍（`find … -name '*.js' | wc -l`）：

| 目录 | 条数 |
|---|---|---|
| `Temporal/Instant` | 467 |
| `Temporal/Now` | 66 |
| `Temporal` root（`prop-desc`/`keys`/`getOwnPropertyNames`） | 3 |
| `Temporal/toStringTag` | 2 |
| **合计** | **538** |

95% 即 **511 条**。其中 19 条 `toZonedDateTimeISO` 与 2 条 `toLocaleString`（要
`Intl` 的 `toLocaleString`，`intl402/Temporal` 那批）按 §10.4 排除后，分母
517、目标 491。

### 10.6 A 期实测：537/538，以及 B–F 期的入口数字

`QJS_EXPERIMENTAL=1 TEST262_OUTCOMES=/tmp/temporal.txt ./scripts/test262.sh Temporal`
（test262 `380d42b7`）的结果：

| 目录 | 通过 | 计划期 |
|---|---|---|
| `Temporal` root（`prop-desc`/`keys`/`getOwnPropertyNames`） | **3/3** | A |
| `Temporal/Now` | **66/66** | A |
| `Temporal/toStringTag` | **2/2** | A |
| `Temporal/Instant` | **466/467** | A |
| **A 期合计** | **537/538 = 99.8%** | 门禁 95%（§10.5），**过** |

唯一那条 `Instant` 失败是 `prototype/toLocaleString/return-string.js`——`Instant.prototype.toLocaleString`
在 A 期诚实地抛 `TypeError`（`ToDateTimeFormattable` 对 `Instant` 的分支要 `DateTimeFormat`，
属 E 期）。**`toZonedDateTimeISO` 的 19 条反而全过了**，与 §10.4 的预判相反：只做参数校验
（时区字符串能不能解析）就够了，不需要真的构造 `ZonedDateTime`。

整个 `test/built-ins/Temporal` 现在 **1097/4626**，剩下的按目录正好对上 §5 的分期：

| 目录 | 通过 | 余下 | 归到 |
|---|---|---|---|
| `Duration` | 273/545 | 272 | **B**（构造/字段）+ **C**（`round`/`total`/`with`/`compare`） |
| `PlainDate` | 35/656 | 621 | B + C |
| `PlainTime` | 36/493 | 457 | B + C |
| `PlainDateTime` | 47/778 | 731 | B + C |
| `PlainYearMonth` | 33/511 | 478 | B + C |
| `PlainMonthDay` | 29/199 | 170 | B + C |
| `ZonedDateTime` | 107/906 | 799 | **D** |

**3528 条失败的分布**（按用例所在子目录归类，实测）：

| 失败数 | 形态 | 归到 |
|---|---|---|
| 2619 | `prototype/add`/`subtract`/`until`/`since`/`round`/`with`/`toString`/`equals`/`toPlain*` | **C**（D 期的 `toZonedDateTime`/`withTimeZone` 76+ 条混在里面） |
| 616 | 各类型的 `from`、`compare` 与根文件（`basic.js`/`limits.js`/`subclass.js`） | **B** |
| 206 | `prototype/calendarId`/`year`/`month`/`day`/`dayOfWeek`/`daysInMonth`/`weekOfYear`… 字段访问 | **B** |
| 87 | 其它（`subclass.js`、参数转换） | B |

所以 B 期（构造 + `from` + `compare` + 字段访问）是 **909 条**，C 期是 **约 2400 条**——
与 §5 的估计（B ~2000、C ~1800）方向相反：**C 期才是大头**，因为每个 `prototype` 方法的
用例都有 `roundingmode-*`/`smallestunit-*`/`order-of-operations`/`relativeto-*` 一整套矩阵。
B 期做完能到 `(1097+909)/4626 ≈ 43%`，C 期才把它推到 90% 以上。

前者的失败签名是 `TypeError: constructing this Temporal type is phase B`（`temporal.rs:1498`
一条 `Err`），后者是「方法存在但算法没接线」。**先做 B 的好处是它一次性消掉 909 条
里最机械的部分**，且做完之后 `DateTimeFormat` 那 64 条会有一半跟着转绿。

`intl402/DateTimeFormat` 的那 64 条 Temporal 用例（M14 的欠账）会随 B/D 期的
`PlainDate`/`PlainDateTime`/`PlainTime`/`PlainYearMonth`/`PlainMonthDay`/`ZonedDateTime`
依次转绿，**不需要单独安排**——它们每一个都只是 `new Temporal.X(...)` 加一次
`formatToParts` 的比较。
