# P5 S4：test262 重钉试验的分类结果与决定（2026-12-28）

> **后记（2026-12-29）**：7 条真失败修掉之后，用户单独决定**换 pin**（`380d42b7` →
> `3bdf15a6`）并整套基线重录。本页下面的“不换 pin”决定与试跑数字保留为当时的历史；
> 换 pin 的结果见本页末节与 [`test262-status.md`](test262-status.md) §4.73。

**决定：不换 pin。** 现有基线仍是 test262 `380d42b73e`；本轮只在隔离 checkout 里试跑了
新上游提交、逐条分类，没有改动现有 checkout、基线文件、`docs/test262-status.md`、
`docs/test262-baseline.txt.gz` / `docs/test262-language-baseline.txt.gz`、runner 的跳过判据
或任何测试数字。旧口径的数字（`built-ins` 18406/18406、`language` 23740/23740、`staging`
1348/1384、`intl402` 3386/3394）保持原样。

## 试跑设置

- 新增 checkout：`/tmp/test262-new`，HEAD
  `3bdf15a6e251c469fea90cc613486b84272785a7`（提交日期 2026-12-20，2026-12-28 取的上游
  HEAD；harness 与 `test/built-ins`、`test/language` 完整）。现有基线 checkout
  （`380d42b7`）未改动，pin 未改动。
- 对照：同一构建对旧 pin 的逐用例结果（`/tmp/s2-builtins.txt`、`/tmp/s2-language.txt`、
  `/tmp/s2-staging.txt`）。
- 新 pin 逐用例结果：`/tmp/s4-new-builtins.txt`（24008 行）、`/tmp/s4-new-language.txt`
  （23987 行），均由当前 release runner 以 `TEST262_ROOT=/tmp/test262-new` 生成；
  对参考实现 `oracle/quickjs-master/qjs` 的判定沿用同一批用例的手工复核。

## 总量对比

| 套件 | 旧 pin `380d42b7` | 新 pin `3bdf15a6` | 新增文件 | 其中 PASS / FAIL / SKIP |
|---|---|---|---|---|
| `test/built-ins` | 18406 PASS / 5490 SKIP / 0 FAIL | **18490 PASS / 16 FAIL / 5502 SKIP** | 112 | 84 / 16 / 12 |
| `test/language` | 23740 PASS / 92 SKIP / 0 FAIL | **23893 PASS / 2 FAIL / 92 SKIP** | 155 | 153 / 2 / 0 |

- 逐用例对比：**0 条回退**（旧 pin 通过且仍存在的用例，在新 pin 下全部仍通过）；
  built-ins 无删除，language 无删除。
- 16 条 built-ins FAIL 与 2 条 language FAIL 全部来自新增文件，其中 8 条 built-ins 和
  2 条 language 参考实现也失败（见下），**真正属于我们的失败是 7 条**。

## 分类（逐条）

### A. 真失败（我们的失败；参考实现 `oracle/quickjs-master/qjs` 通过）—— 7 条

| # | 用例 | 失败签名 |
|---:|---|---|
| 1 | `test/built-ins/Array/length/set-index-non-extensible.js` | 对不可扩展数组，用 `Reflect.set` 写 `index >= length` 应返回 `false`（严格模式写抛 `TypeError`），现在返回 `true` |
| 2 | `test/built-ins/Iterator/prototype/drop/does-not-get-value-of-dropped-results.js` | `Iterator.prototype.drop` 会读取被丢弃结果的 `value`，规范要求不读 |
| 3 | `test/built-ins/Map/groupBy/callback-throws-closes-iterator.js` | 回调抛异常时 `Map.groupBy` 没有按 `IteratorClose` 关闭迭代器 |
| 4 | `test/built-ins/Object/groupBy/callback-throws-closes-iterator.js` | 同上，`Object.groupBy` |
| 5 | `test/built-ins/Object/groupBy/invalid-property-key-closes-iterator.js` | `ToPropertyKey` 抛异常时 `Object.groupBy` 没有关闭迭代器 |
| 6 | `test/built-ins/String/prototype/substr/length-to-int-err.js` | `String.prototype.substr` 未按 `ToIntegerOrInfinity(length)` 转换：会抛的 `valueOf` 没有被调用（异常未传播） |
| 7 | `test/built-ins/String/prototype/substr/start-and-length-as-numbers.js` | 同一 `length` 转换缺陷；负数/小数 `length`（如 `'abc'.substr(1, -0.5)`）会走到 `crates/quickjs-pure/src/builtins/string.rs:733` 的 `text[start..end]` 并 **panic**（"slice index starts at 1 but ends at 0"） |

- 6–7 是**改动前就已存在的 bug**（老 pin 的测试集没有覆盖这两个用例，不是本轮 S2/S1.4
  引入）；其中 panic 是脚本可触发的引擎崩溃，优先级最高，应作为单独的修复批次。
- 1–5 是已承诺的内建语义（Array 索引描述符、Iterator helpers、`groupBy` 的迭代器关闭），
  可按失败签名分成 3 组修：Array `Reflect.set` 不可扩展分支、`Iterator.prototype.drop`
  的取值时机、`groupBy` 的异常路径 `IteratorClose`。
- 按 S4 规则，**不在这次试跑里顺手改**；是否立项修复是后续单独的决定。修完后若要换 pin，
  仍需同时更新 `docs/test262-status.md`、基线文件与 README/handoff 数字。

### B. 两边都失败（参考实现同样失败）—— 11 条

| 用例 | 原因 |
|---|---|
| `test/built-ins/Array/prototype/sort/precise-length-1-no-access.js` | 参考实现也失败；新测试对 `length == 1` 精确排序的访问行为要求更严 |
| `test/built-ins/RegExp/buffer-boundaries/*`（8 条：`syntax` u/v 模式、`\A \z \Z` 各 4 条） | 新提案 `regexp-buffer-boundaries`（`\A`、`\z`、`\Z`）；runner 尚未有该 feature 标签，所以记为 FAIL 而不是 SKIP，参考实现也报语法错误 |
| `test/language/statements/continue/labeled-continue-label-set{,-nested}.js`（2 条） | 新规范的 label-set 检查；参考实现同样报 `SyntaxError: break/continue label not found` |

### C. 新增的 SKIP（feature 不支持，计入 unsupported）—— 12 条

- `test/built-ins/Atomics/*/revalidate-range.js` 9 条（`feature:Atomics`）；
- `test/built-ins/SharedArrayBuffer/prototype/slice/zero-length-buffer.js` 1 条；
- `test/built-ins/Temporal/Duration/prototype/toString/skip-balance.js`、
  `test/built-ins/Temporal/PlainDateTime/from/argument-plaindate-limits.js` 2 条
  （默认构建不带 `temporal` feature，与现有 Temporal 跳过同一原因）。

## 为什么不换 pin

1. **7 条真失败尚未修**，其中 2 条来自 `substr` 的 `length` 转换缺陷并含一个脚本可触发的
   panic、3 条是 `groupBy` 的 `IteratorClose`、1 条是 `Iterator.prototype.drop` 的取值
   时机、1 条是 Array `Reflect.set` 对不可扩展数组的返回值。换 pin 会把 0 FAIL 的两个主
   套件变成有 7 条真实失败（再加 11 条与参考实现同败的项）。
2. **新测试里有未承诺的新提案 / 新规范项**（`regexp-buffer-boundaries`、label-set），
   要表达它们为“跳过”需要先改 runner 的 feature 判据；S4 的规则是先审查判据，不能为了
   换 pin 放宽，本轮不动。
3. 本轮的目标是“回答多了什么、哪些是真 bug”，答案已经完整（上表逐条）。等 7 条真失败
   的修复批次决定并落地后，再单独提出换 pin 与新基线。

## 后续：7 条真失败已修（2026-12-29，仍不换 pin）

用户决定顺手修掉这 7 条；四处改动（`substr` 的 `length` 转换与 panic、`Reflect.set` 对
不可扩展数组的拒绝、`groupBy` 两处的 `IfAbruptCloseIterator`、`Iterator.prototype.drop`
不读被丢弃结果的 `value`）与回归测试
`crates/quickjs-pure/tests/s4_fixes.rs` 的细节见
[`p5-plan.md`](p5-plan.md) §“S4 真失败修复”。同一隔离 checkout `3bdf15a6` 重跑：
`test/built-ins` **18497/18506**（9 FAIL，全是“两边都失败”的 9 条；真失败 7 → 0）、
`test/language` **23893/23895**（2 FAIL，仍是参考实现同败的 label-set 两条），逐用例
diff 只有那 7 条 `FAIL → PASS`。**pin 仍为 `380d42b73e`**，本文件上面两节记录的试跑
数字（18490/18506、23893/23895）按当时日期保留；是否换 pin 仍是单独的决定。

## 后续：2026-12-29 决定换 pin 并重录整套基线

**用户在同日单独决定换 pin**：仓库里的 `tc39/test262` 从 `380d42b73e` 切到
`3bdf15a6e251c469fea90cc613486b84272785a7`，`docs/test262-baseline.txt.gz` 与
`docs/test262-language-baseline.txt.gz` 按新 checkout 重录（首行 `# test262 3bdf15a6e2`），
`docs/test262-status.md` §4.73、`docs/capability-report.md`、README 与 handoff 的数字一并实测
更新。**没有引擎改动，跳过判据一条没动**（`regexp-buffer-boundaries` 仍不在
`MISSING_FEATURES` 里，那 8 条记 FAIL 而不是 SKIP）；本文件上面记录的“不换 pin”决定与试跑
数字保留为当时的历史。

- 默认构建：`test/built-ins` **18497/18506**（9 FAIL）、`test/language` **23893/23895**
  （2 FAIL），逐用例对旧 pin 的基线 **+0 / −0**（0 回退），11 条 FAIL 全是参考实现同败的
  新文件。
- 不进基线：`staging` 1348/1384（parity gap 0，逐用例与旧 pin 相同）；`QJS_EXPERIMENTAL=1`
  下 `built-ins` 23108/23142、`staging` 1350/1387、`intl402` 3402/3425（其后修掉 15 条，
  现 3416/3425、`intl402/Temporal` 2071/2071，见 `test262-status.md` §4.74）、
  `built-ins/Temporal` 4603/4628（其后 §4.75 修掉 14 条，现 4617/4628）、`intl402/Temporal` 2063/2071。
- 完整的逐条分类、按 feature 的跳过表与重录清单见 [`test262-status.md`](test262-status.md)
  §4.73。

## 复现

```sh
# 新 pin 的隔离 checkout（不改基线）
git clone https://github.com/tc39/test262 /tmp/test262-new
git -C /tmp/test262-new sparse-checkout set harness test/built-ins test/language
git -C /tmp/test262-new checkout 3bdf15a6e251c469fea90cc613486b84272785a7

# 用当前 release 构建跑新 checkout（不改 pin、不改基线文件）
TEST262_ROOT=/tmp/test262-new ./target/release/test262 \
  --root /tmp/test262-new --dir test/built-ins --show-failures 0 --outcomes /tmp/s4-new-builtins.txt
TEST262_ROOT=/tmp/test262-new ./target/release/test262 \
  --root /tmp/test262-new --dir test/language --show-failures 0 --outcomes /tmp/s4-new-language.txt
```
