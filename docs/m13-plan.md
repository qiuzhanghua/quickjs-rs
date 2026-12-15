# M13 计划：Temporal

> 状态：**A–F 六期全部完成（2026-12-15，v0.23.0；最后一条随 v0.24.0 的 `Intl.DurationFormat` 转绿）**：
> `test/built-ins/Temporal` **4626/4626**、`test/intl402/Temporal` **2051/2051** —— **6677/6677**，
> 两个主套件 18406/18406 与 23740/23740 无回归。逐期记录见 §11。写下 2026-12-09；本文所有「现状」与「上限」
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

## 11. D/E/F 期记录（2026-12-15，v0.23.0）

**收口在 `test/built-ins/Temporal` 4626/4626、`test/intl402/Temporal` 2050/2051。**
两个套件合起来 **6676/6677**——比参考的 6664/6677 多 12 条：§2.1 那 13 条参考自己不过的
用例我们**全部通过**，自己只差 `Duration.prototype.toLocaleString/returns-same-results-as-DurationFormat.js`
一条，它要 `Intl.DurationFormat`（[`m14-plan.md`](m14-plan.md) E 期，不在 M13 的范围里）。

| 期 | 做完时的 `test/built-ins/Temporal` | 这一期的差分 |
|---|---|---|
| A | 1097/4626 | +537（A 期门禁 537/538） |
| B + C 前段 | 3565/4626（D 期开工时的实测） | — |
| **D** | 4375/4626 | **+811 / −1** |
| **C 收尾** | 4624/4626 | **+249 / −0** |
| **E** | **4626/4626** | +2（那两条 `toLocaleString`） |

`test/intl402/Temporal` 1304/2051 → **2050/2051**（E 期，**+746**）；整个 `intl402`
991/3394 → **3071/3394**。两个主套件 `test/built-ins` **18406/18406**、
`test/language` **23740/23740**，逐用例差分 +0 / −0。

### 11.1 D 期：`ZonedDateTime` 全量绑定（906 条 → 905/906）

唯一剩下的那条是 `prototype/toLocaleString`——**它此前是被 `Object.prototype.toLocaleString`
顺带答对的**，装上真的方法之后就必须做完，所以 D 期是 **+811 / −1** 的那 −1。它也说明
D 期的真实分母是 906 而不是「107 已经过了的 799」。

`quickjs-intl` 新增 `temporal::zoned`（628 行）——`ZonedDateTime` 的薄包装：构造、解析、
`from_partial`、`with`、`round`、`until`/`since`、`startOfDay`、`getTimeZoneTransition`、
`toString`、`toInstant`/`toPlain*`、全部访问器，以及 `ParsedZoned`（解析与解释拆开，因为
`from(string, options)` 的规范顺序是「先解析、再读 options、再解释」）。绑定层
`builtins/temporal/zoned.rs` **1312 行**：构造、`from`/`compare`、28 个访问器、20 个方法。

三个槽：`epochNanoseconds`（BigInt，也是字牌）、`timeZoneId`（字符串，**参数怎么拼就存
什么**——`"africa/abidjan"` 原样留着，等访问器按规范去规范）、`calendarId`，外加九个本地
ISO 字段的缓存数组。**`year` 是日历年**，所以日历访问器一律走重建的值，ISO 槽只喂
`toPlainDate` 与 `Intl.DateTimeFormat`（B 期在 `Plain*` 上踩过这个坑：`iso_fields()` 误用
日历 getter，`2050-01-01[u-ca=buddhist]` 的槽位存成 2593，纪元偏移被加了第二遍）。

被测试钉死的读序（每一条都对应一批失败的 `order-of-operations` 用例）：

| 入口 | 读序 |
|---|---|
| `from(bag)` | `calendar` → 字段（**`offset` 在它自己的读位上就解析**，`timeZone` 只读不解析）→ 再 `options`（`disambiguation`/`offset`/`overflow`） |
| `from(string)` | 先解析，读 `options`，再解释 |
| `with` | `RejectObjectWithCalendarOrTimeZone` → 字段 → `options` |
| `toString` | `calendarName`/`fractionalSecondDigits`/`offset`/`roundingMode`/`smallestUnit`/`timeZoneName` 的**字母序**，且 `smallestUnit` 的单位组校验放在 `timeZoneName` 读完**之后** |
| `round` | 参数必填；字符串是 `smallestUnit` 简写（`round("hour")`） |
| `getTimeZoneTransition` | `undefined` 是 `TypeError`，字符串直取，其余走 `GetOptionsObject` + `direction` |

`offset` 字段是 `ToPrimitive` 后**要求是字符串**（数字/布尔/null/BigInt/Symbol 是
`TypeError`，字符串但不是 offset 才是 `RangeError`）。`to_time_zone` 现在接受
`ZonedDateTime`（取它的 `[[TimeZone]]` 槽），构造器另走 identifier-only 的
`to_time_zone_identifier`。

### 11.2 C 期收尾：`Duration` 545/545 与 `relativeTo` 属性袋

D 期之后，剩下的 251 条失败里 **249 条是 `Duration`**、2 条是 `relativeTo`。

- **`Duration`（249 → 0）**：`round`（`largestUnit`/`relativeTo`/`roundingIncrement`/
  `roundingMode`/`smallestUnit`，字母序，参数必填、字符串是 `smallestUnit` 简写）、`with`
  （十字段字母序，**未定义的字段不覆盖**）、`toString` 选项（`fractionalSecondDigits`/
  `roundingMode`/`smallestUnit`，单位组只到 `second`）、`total` 的字符串简写与「先
  `relativeTo` 后 `unit`」、`compare` 的 `options`（两个 duration 先转完才
  `GetOptionsObject`，再读 `relativeTo`）。
- `Duration.from`/`add`/`subtract` 的十个字段全部 `ToIntegerIfIntegral`；**只有**
  `Instant.prototype.add`/`subtract` 保留「日期字段只 `Get` 不转换」那条（用例记录
  `valueOf` 不被调用）。`new_duration` 用 `new_ctor_instance`——`subclass.js` 要求实例的
  原型是子类。
- **`ToRelativeTemporalObject` 重写（71 → 0 条 `relativeTo` 失败）**：三种对象走槽位、
  不调任何 getter；属性袋在 `calendar` 之后**按字母序**读字段，`timeZone` 可选（有则
  zoned、无则 plain），`constrain`；`offset` 要求与 zone 一致（否则 reject）；字符串里
  **带方括号 zone 的才是 zoned**，单个 offset 仍是 plain。

`Duration.prototype.toLocaleString` 此时回 `toString()`——它是 E 期唯一那条遗留失败。

### 11.3 E 期：`toLocaleString` 接上 Intl（`intl402/Temporal` 1304 → 2050/2051）

- **`Instant`**：等于 `Date.prototype.toLocaleString`（`ToDateTimeOptions` + `FormatDateTime`）。
- **`ZonedDateTime`**：用实例自己的时区；`timeZone` 选项是 `TypeError`（`HasProperty`，
  所以 `{timeZone: undefined}` 也抛）；`timeZoneName` 属**默认值**（`"short"`）而不是附加：
  单独要 `{year}` 时不带时区名，无选项时才带。
- **五个 `Plain*`**：走各自的 `TemporalKind` 记录（Date/Time/DateTime/YearMonth/MonthDay），
  没有交集的请求是 `TypeError`；未覆盖时 `to_date_time_options` 的默认值按类型区分
  （Date→date、DateTime→all、YearMonth→year+month、MonthDay→month+day）。
- **日历不匹配**：值自己的日历既不是 `iso8601` 又和格式器的不同 → `RangeError`；
  YearMonth/MonthDay **没有 `iso8601` 豁免**。
- `toLocaleString` 的 `dateStyle`/`timeStyle` 组合按类型互斥（`PlainDate` 带 `timeStyle`
  抛、`PlainTime` 带 `dateStyle` 抛），而 `format()` 仍按老样子收窄。
- offset 时区：`+00:00` 走 `Etc/GMT`（打 `GMT` 而不是 `GMT+0`）。

同一期顺带修掉的 Intl 欠账（这些住在 `intl402/DateTimeFormat` 里）：

| 缺陷 | 修法 |
|---|---|
| `DTF.format(instant)` 的默认**含时间**（和 `Date` 不同） | `TemporalKind::Instant` 分支 |
| `formatRange` 没把 `ZonedDateTime`/`Instant` 当 Temporal | `IsTemporalObject` 是**七种**类型，`SameTemporalType` 先于任何格式化 |
| `h24` 周期 ICU4X 没有 | 午夜按 ECMA-402 改写成 `24` |
| `Intl.supportedValuesOf("timeZone")` 多四个 tzdb **link** | 去掉 `CST6CDT`/`EST5EDT`/`MST7MDT`/`PST8PDT`：CLDR 当它们是独立 zone，`temporal_rs` 的 tzdb 当它们是 link，于是 `ZonedDateTime.equals` 把 `America/Chicago` 和 `CST6CDT` 判成同一个 |

其它语义：`ToTemporalCalendarIdentifier` 拒绝 `"islamic"`（Intl 的 alias，Temporal 不认）；
`chinese`/`dangi` 没有 era（`era`/`eraYear` 在有 `year` 时忽略、只有 `era` 时 `TypeError`）；
`ZonedDateTime.with` 的 `offset` 选项默认 `"prefer"`（不是 reject）；
`PlainYearMonth`/`PlainMonthDay.toPlainDate` 按**日历字段**合并（以前按 ISO 字段，
`hebrew 5783-M01.toPlainDate({day:1})` 会答 2022-09-01 而不是 2022-09-26）。

### 11.4 F 期：13 条参考缺陷，我们全过（6676/6677 > 参考 6664/6677）

按 harness 规则（`sta.js` + `assert.js` + 用例声明的 `includes`）逐条复跑参考
`oracle/quickjs-master/qjs --experimental`，**6677 条里 13 条 error**——与 §2.1 一致，
名单如下（之前那张表只写了短名，`timezone-case-insensitive` 与 `etc-timezone` 各有两条同名
用例，这里给全路径）：

| 参考答的 | 用例 |
|---|---|
| `Etc/GMT-24` 不抛 | `test/intl402/Temporal/ZonedDateTime/etc-timezone.js` |
| `"africa/abidjan"` 原样返回 | `test/intl402/Temporal/ZonedDateTime/from/timezone-case-insensitive.js` |
| `"eTc/gMt+1"` 原样返回 | `test/intl402/Temporal/ZonedDateTime/timezone-case-insensitive.js` |
| `Africa/CAIRO` 原样返回 | `test/intl402/Temporal/ZonedDateTime/timezone-ids-basic.js` |
| `+00:00` 而非 `Africa/Bissau` | `test/intl402/Temporal/ZonedDateTime/from/argument-valid.js` |
| `Europe/Nicosia !== Asia/Nicosia` | `test/intl402/Temporal/ZonedDateTime/links.js` |
| `Pacific/Truk` 不规范成 `Pacific/Chuuk` | `test/intl402/Temporal/ZonedDateTime/prototype/equals/canonicalize-timezone.js` |
| `Etc/GMT !== UTC` | `test/intl402/Temporal/ZonedDateTime/prototype/equals/canonicalize-utc-timezone.js` |
| `Duration.from` 不抛 | `test/built-ins/Temporal/Duration/from/argument-string-invalid.js` |
| `since`/`until` 顶到纪元边界不抛 | `test/built-ins/Temporal/ZonedDateTime/prototype/{since,until}/rounding-at-limits.js`（2 条） |
| `"11 AM"` 而非 `"3 AM"` | `test/intl402/Temporal/Plain{DateTime,Time}/prototype/toLocaleString/lone-options-accepted.js`（2 条） |

**这 13 条在我们的实现里全过**——`temporal_rs` 的 tzdb 是全量 IANA、时区 id 走
canonicalization，这一批是白拿的；两条 `lone-options-accepted` 是 E 期的 `toLocaleString`
顺带兑现的。剩余的唯一失败 `Duration.prototype.toLocaleString/returns-same-results-as-DurationFormat.js`
要 `Intl.DurationFormat`（M14 E 期）。

### 11.5 F 期：C ABI 的 `JS_AddIntrinsicTemporal` 不再恒答 −1

参考实现是**两段开关**：编译期 `CONFIG_TEMPORAL_INTL=y`，运行期 `--experimental`。
`JS_AddIntrinsicIntl`/`JS_AddIntrinsicTemporal` 因此是「把这个命名空间在本 context 上打开」，
不是「这个引擎有没有」。之前两条都恒答 −1 并把 verdict 记成「在位但拒绝」——**那是把
构建配置当成了能力缺口**。

- `quickjs-capi` 新增 `intl` / `temporal` 两个 feature（转给 engine），默认关。
- 两个函数：**编进来了就答 `0` 并把该命名空间在这个 context 上打开，没编进来答 `−1`**。
  已经 eval 过的 context 答 `−1`——realm 建好之后无法追装，与参考同。
- 引擎侧把 `Context` 的单个 `experimental` 拆成 `intl`/`temporal` 两个开关
  （`set_intl`/`set_temporal`/`is_intl_enabled`/`is_temporal_enabled`，
  `Interp::with_namespaces(heap, intl, temporal)`）；`--experimental` 仍两个一起开。
- 顺带修好 `--features temporal` 单开**编不过**：`plain.rs` 里三个 Intl 专用的条目
  （`RangeFormattable`/`range_formattable`/`plain_millis`/`temporal_kind`）缺 `intl` gate。
- `symbols.rs` 两行从「在位但拒绝」改成「行为一致」，223 个符号的分布从
  194/17/12 变成 **196/17/10**；新增 `the_feature_intrinsics_switch_the_namespace_on`
  覆盖开/关/追装三种情形。

**没有为 Temporal 导出 C 函数**——参考也没有，§6 的不做清单里写着。
