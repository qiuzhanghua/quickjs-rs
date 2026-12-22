# P2：`test/staging` parity gap 的 C1–C7 批次

## 定义来源

`docs/m17-plan.md` 与 `handoff.md` 从 v0.29.4 起引用「P2 的 C1–C7 批次」，但仓库里此前
**没有**这七个批次的定义。本文件在 v0.29.7（2026-12-21）按 78 条 parity gap 的**实际失败
签名**做聚类，把定义固定下来；之后每轮只按这里的清单推进，不再另起批次名。

- 范围：`test/staging` 中**参考实现 PASS、我们不是 PASS** 的用例（`scripts/staging-parity.py`
  的 parity gap）。参考实现也失败的 both-fail 和我们已经领先的用例不进 P2。
- 分批原则：同一批共享根因、规范章节或验证手段，便于一次改一处并做全量差分。
- 完成判据：清单内每个用例都 PASS，且 `test/built-ins`、`test/language` 逐用例无回退。
  批次内允许拆成多个提交/版本；一个批次没做完时，下一批不开工。
- 失败签名是当前的，不是承诺：修复一条可能暴露同一用例的下一条断言，所以以用例为单位
  记账，不按断言数量记账。

## 总览

78 条 gap 分成 7 批（v0.29.7 完成 C1 后剩 69 条，v0.29.8 完成 C2 后剩 62 条，
v0.29.9 完成 C3 后剩 56 条，v0.29.10 完成 C4 后剩 48 条，v0.29.11 完成 C5 后剩 44 条，
v0.29.12 完成 C6 后剩 30 条，v0.29.13 完成 C7 中的 26 条后剩 4 条，v0.29.14 完成
C7 最后 4 条后清零）：

| 批次 | 主题 | 条数 | 状态 |
|---|---|---:|---|
| C1 | 内建转换、数值格式与描述符 | 9 | **完成（v0.29.7）** |
| C2 | Object / Proxy / Reflect 的属性不变式与 receiver | 7 | **完成（v0.29.8）** |
| C3 | BigInt、Date、String 的数值/文本边界 | 6 | **完成（v0.29.9）** |
| C4 | RegExp 匹配、替换与 Unicode 编译 | 8 | **完成（v0.29.10）** |
| C5 | Set 的四个集合方法 | 4 | **完成（v0.29.11）** |
| C6 | 迭代器关闭、Iterator helpers、TypedArray、显式资源管理 | 13 | **完成（v0.29.12）** |
| C7 | 语法/早期错误、函数/生成器/async/eval/词法环境长尾 | 31 | **完成（v0.29.14，31/31）** |

## C1 — 内建转换、数值格式与描述符（完成，v0.29.7）

根因全部落在内建函数的转换或属性描述符，逐条修复：

- `parseInt` / `parseFloat`：`ToString` 改成严格形式（Symbol 抛 `TypeError`），空白用
  ECMAScript 的 `StrWhiteSpace`（含 U+FEFF、不含 NEL）；修 `parseInt-01.js` 两条。
- `Number.prototype.toExponential`：无 digits 且值为零时输出 `0e+0`，不泄漏 `-0` 的符号。
- `Symbol.for`：缺省键走 `ToString(undefined)`，即 `"undefined"`，不是空串。
- `Array.prototype.join`：分隔符和元素走严格 `ToString`，Symbol 元素/分隔符抛 `TypeError`；
  覆盖 `Symbol/conversions.js` 的 `[1, 2, sym]` 路径。
- `Promise.prototype.constructor`：改成 writable、不可枚举；`Object.keys(Promise.prototype)`
  回到 `[]`。
- `JSON.stringify`：规范 `SerializeJSONProperty` 对包装对象只对 Number/String 走
  `ToNumber`/`ToString`，Boolean/BigInt 用内部槽；删除脚本改掉包装器 `valueOf` 后仍读内部槽
  的旧路径。
- `ToPrimitive`：删除 `hint == default` 时对 Date 的特判；默认 hint 由
  `Date.prototype[@@toPrimitive]` 自己转成 `"string"`，删掉该方法后 `0 + d` 必须走普通
  `valueOf`/`toString`。
- `Math.atanh`：`|x| >= 0.5` 用 `0.5*ln((1+x)/(1-x))`，`|x| < 0.5` 保留直接实现；原来
  `f64::atanh` 在 -0.9999983310699463 处比期望差 392 ULP，而测试容差只有 2 ULP。

清单：

- `test/staging/sm/JSON/stringify-boxed-primitives.js`
- `test/staging/sm/Math/atanh-approx.js`
- `test/staging/sm/Number/parseInt-01.js`
- `test/staging/sm/Number/toExponential-values.js`
- `test/staging/sm/Promise/methods-non-enumerable.js`
- `test/staging/sm/Symbol/conversions.js`
- `test/staging/sm/Symbol/for.js`
- `test/staging/sm/global/parseInt-01.js`
- `test/staging/sm/object/toPrimitive.js`

复跑：`test/staging` 从 1270/1384 到 **1279/1384**（+9 / −0），parity gap 78 → **69**；
`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例 +0 / −0，`intl402`
**3386/3394** 逐用例 +0 / −0。证据见 `CHANGELOG` 的 v0.29.7 段。

## C2 — Object / Proxy / Reflect 的属性不变式与 receiver（完成，v0.29.8）

对象描述符维护、Proxy trap 的 receiver 与撤销语义、Reflect 参数表检查。清单：

- `test/staging/sm/Proxy/global-receiver.js`
- `test/staging/sm/Proxy/revoke-as-side-effect.js`
- `test/staging/sm/Proxy/revoked-get-function-realm-typeerror.js`
- `test/staging/sm/Reflect/argumentsList.js`
- `test/staging/sm/object/propertyIsEnumerable.js`
- `test/staging/sm/object/proto-property-change-writability-set.js`
- `test/staging/sm/regress/regress-1383630.js`

根因与修复：

- 非严格代码对**不可解析引用**的赋值改为 `Set(globalObject, name, value, false)`，而不是直接
  在全局对象上定义自有属性；原型 setter 和全局 proxy 的 `set`/拒绝语义因此可见。修
  `global-receiver.js`、`proto-property-change-writability-set.js`。
- `ToPropertyKey(V)` 必须在 `ToObject(this)` 之前：任一侧抛异常时，规范先看键的转换。
  修 `object/propertyIsEnumerable.js`。
- Proxy 无 `defineProperty` trap 时，直接对 trap 查找前捕获的 target 执行
  `[[DefineOwnProperty]]`，不重新读取代理槽；代理在 trap 查找时被撤销也不会改成抛错。
  修 `revoke-as-side-effect.js`。
- `GetFunctionRealm` 解包 proxy（已撤销则抛 `TypeError`）与 bound function，并在
  `GetPrototypeFromConstructor` 的原型回退和 Promise 构造函数回退中调用。修
  `revoked-get-function-realm-typeerror.js`。
- `Reflect.apply` / `Reflect.construct` 的 array-like 长度使用可观察的 `ToNumber`（不是
  固有数值转换），`argumentsList` 为 `null`/`undefined` 时抛 `TypeError`。修
  `Reflect/argumentsList.js`。
- 补全 Proxy `getOwnPropertyDescriptor`/`defineProperty` 在 target 属性不可配置时的
  `enumerable`、属性类型（data/accessor）与 getter/setter 同一性不变式。修
  `regress-1383630.js`。

复跑：`test/staging` 从 1279/1384 到 **1286/1384**（+7 / −0），parity gap 69 → **62**；
`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例 +0 / −0，`intl402`
**3386/3394** 逐用例 +0 / −0。

## C3 — BigInt、Date、String 的数值/文本边界（完成，v0.29.9）

BigInt 与 Number/属性键的边界、非 ISO 日期解析、String 替换/大小写映射。逐条修复：

- `BigInt` 转 `f64` 改为完整的 round-to-nearest-even（最高 53 位 + guard/sticky，进位到
  `2^53` 时调整指数，溢出返回 `Infinity`）；旧实现按 word 在浮点里累加，舍入点不对。
  修 `BigInt/Number-conversion-rounding.js`。
- `BigInt.asIntN` / `asUintN` 在宽度超过 `MAX_BITS` 时无分配地判断：已经能精确表示的值
  原样返回，否则抛可捕获的 `RangeError("BigInt is too large")`。修
  `BigInt/large-bit-length.js`。
- 属性键解析接受 BigInt 字面量并转成十进制属性名，访问器 `get 5n()` / `set 6n(v)` 可用。
  修 `BigInt/property-name.js`。
- 非 ISO 日期只有在已经出现时间字段之后才把前导 `+`/`-` 当数字时区偏移。修
  `Date/non-iso.js`。
- 替换模板用无分配的 `substitution_len` 预测量，`RegExp` 与字符串 `replace`/`replaceAll`
  在分配前按 `JS_STRING_LEN_MAX` 抛 `RangeError`，不再让超大展开把进程 abort。修
  `String/replace-math.js`。
- 大小写映射把连续合法 scalar 整段交给 Rust 的上下文映射（保留 `Final_Sigma`），孤立代理项
  原样输出，并对 Unicode 18 工具链与 Unicode 17 目标的 8 个差异码点保持 identity；
  编译器的 atom 去重改成 `HashMap`，65,536 条映射的初始化从约 27 秒降到 0.28 秒。修
  `String/string-upper-lower-mapping.js`，同时保持 built-ins 的 `Final_Sigma_U180E.js` 与
  `special_casing_conditional.js` 通过。

复跑：`test/staging` 从 1286/1384 到 **1292/1384**（+6 / −0），parity gap 62 → **56**；
`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例 +0 / −0，`intl402`
**3386/3394** 逐用例 +0 / −0。

清单：

- `test/staging/sm/BigInt/Number-conversion-rounding.js`
- `test/staging/sm/BigInt/large-bit-length.js`
- `test/staging/sm/BigInt/property-name.js`
- `test/staging/sm/Date/non-iso.js`
- `test/staging/sm/String/replace-math.js`
- `test/staging/sm/String/string-upper-lower-mapping.js`

## C4 — RegExp 匹配、替换与 Unicode 编译（完成，v0.29.10）

构造器/`Symbol.match`/`Symbol.replace` 的读取顺序，`lastIndex` 缺失时的重新编译，
`replace` trace 的调用序列，以及 Unicode 转义和 character class 的解析。清单：

- `test/staging/sm/RegExp/constructor-ordering.js`
- `test/staging/sm/RegExp/match-local-tolength-recompilation.js`
- `test/staging/sm/RegExp/replace-local-tolength-recompilation.js`
- `test/staging/sm/RegExp/replace-trace.js`
- `test/staging/sm/RegExp/unicode-braced.js`
- `test/staging/sm/RegExp/unicode-class-raw.js`
- `test/staging/sm/RegExp/unicode-disallow-extended.js`
- `test/staging/sm/RegExp/unicode-raw.js`

构造器只做一次 `IsRegExp`；已有内部槽的 pattern 在 `RegExpAlloc` 前快照内部
source/flags，其他对象先 Get 原始值，`ToString` 留到 `RegExpInitialize`。`exec` 在
`lastIndex` 转换后重新取内部 matcher；`Symbol.replace` 按规范顺序读取并在空匹配时推进。
parser 接受代理项码点的 `\u{...}` 与严格模式字符类里的 `-`；`u`/`v` 模式编译时和 `eval`
的源文本转换都把原始孤立代理项写成 braced escape，避免和相邻转义意外配成代理对。
除清单 8 条外，同根因的 `constructor-ordering-2.js` 也通过；`sm/RegExp` 现在 87/87。

复跑：`test/staging` 从 1292/1384 到 **1300/1384**（+8 / −0），parity gap 56 → **48**；
`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例 +0 / −0，`intl402`
**3386/3394** 逐用例 +0 / −0。

## C5 — Set 的四个集合方法（完成，v0.29.11）

`union` / `intersection` / `isSubsetOf` / `symmetricDifference` 的完整提案语义和代理日志
顺序；这四个不能只补方法名，必须把 `GetSetRecord`、迭代器和日志顺序一起对齐。清单：

- `test/staging/sm/Set/intersection.js`
- `test/staging/sm/Set/is-subset-of.js`
- `test/staging/sm/Set/symmetric-difference.js`
- `test/staging/sm/Set/union.js`

`union` / `symmetricDifference` 先调用 other 的 `keys()` 并读取其 `next`，再复制 receiver
作为结果初值；`next` getter 对 receiver 的清空/重填因此进入结果。`intersection` 与
`isSubsetOf` 改为按实时 `[[SetData]]` 槽位遍历 receiver：每次回调前重新读内容，跳过删除
留下的 tombstone，看到追加或重加后的键；`intersection` 对 after-`has` 仍存在的键用
`contains_key` 去重，`isSubsetOf` 在 `has` 返回 false 时提前停止。取得迭代器与逐项遍历拆成
`set_record_keys_iter` / `record_keys_iter_until`，提前停止时仍走 `IteratorClose`。

复跑：`test/staging` 从 1300/1384 到 **1304/1384**（+4 / −0），parity gap 48 → **44**；
`sm/Set` 7/7 runnable pass；`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例
+0 / −0，`intl402` **3386/3394** 逐用例 +0 / −0。

## C6 — 迭代器关闭、Iterator helpers、TypedArray、显式资源管理（完成，v0.29.12）

迭代器关闭在构造失败路径上的顺序，`Iterator.from` 对代理的包装与
`getPrototypeOf: undefined` 访问，Iterator helper 对生成器的拒绝，TypedArray 的 detached
buffer / BigInt 错误类型，以及 `using` / `Dispose` 的异步路径。清单：

- `test/staging/explicit-resource-management/async-disposal-from-sync-method-returning-a-promise.js`
- `test/staging/explicit-resource-management/call-dispose-methods.js`
- `test/staging/sm/Array/from-iterator-close.js`
- `test/staging/sm/Iterator/from/proxy-not-wrapped.js`
- `test/staging/sm/Iterator/from/proxy-wrap-next.js`
- `test/staging/sm/Iterator/from/proxy-wrap-return.js`
- `test/staging/sm/Iterator/prototype/iterator-helper-methods-throw-on-generators.js`
- `test/staging/sm/Iterator/prototype/map/proxy-accesses.js`
- `test/staging/sm/Map/constructor-iterator-close.js`
- `test/staging/sm/TypedArray/from_string.js`
- `test/staging/sm/TypedArray/prototype-constructor-identity.js`
- `test/staging/sm/TypedArray/set-detached-bigint.js`
- `test/staging/sm/TypedArray/set-detached.js`

复跑：`test/staging` 从 1304/1384 到 **1318/1384**（+14 / −0），parity gap 44 → **30**；
`built-ins` **18406/18406**、`language` **23740/23740** 均逐用例 +0 / −0，
`intl402` **3386/3394** 逐用例 +0 / −0。

C7 清单里的 `test/staging/sm/extensions/TypedArray-set-object-funky-length-detaches.js`
与 C6 的 TypedArray `set` detached 检查同根，本批一并修掉，因此 v0.29.12 时 C7 余 30 条（v0.29.13 的复跑见本节末尾）。

## C7 — 语法/早期错误、函数/生成器/async/eval/词法环境长尾（完成，v0.29.14）

这一批是剩余的长尾：解析器接受/拒绝的边角（私有名、解构、指数运算、`for await`、
保留字、访问器 rest 参数）、函数名推导与参数重复检查、生成器/async 的
`create-function-parse-before-getprototype`、`eval` 直接/间接调用与词法环境。它们多数不是
一个共同根因，批内按子签名处理。清单：

- `test/staging/sm/AsyncGenerators/create-function-parse-before-getprototype.js`
- `test/staging/sm/AsyncGenerators/for-await-bad-syntax.js`
- `test/staging/sm/Function/function-name-for.js`
- `test/staging/sm/Function/parameter-redeclaration.js`
- `test/staging/sm/PrivateName/illegal-in-class-context.js`
- `test/staging/sm/async-functions/await-in-parameters-of-async-func.js`
- `test/staging/sm/async-functions/create-function-parse-before-getprototype.js`
- `test/staging/sm/class/boundFunctionSubclassing.js`
- `test/staging/sm/destructuring/bug1396261.js`
- `test/staging/sm/destructuring/order-super.js`
- `test/staging/sm/expressions/destructuring-pattern-parenthesized.js`
- `test/staging/sm/expressions/exponentiation-unparenthesised-unary.js`
- `test/staging/sm/expressions/optional-chain.js`
- `test/staging/sm/expressions/short-circuit-compound-assignment-anon-fns.js`
- `test/staging/sm/extensions/TypedArray-set-object-funky-length-detaches.js`
- `test/staging/sm/extensions/newer-type-functions-caller-arguments.js`
- `test/staging/sm/extensions/string-literal-getter-setter-decompilation.js`
- `test/staging/sm/generators/create-function-parse-before-getprototype.js`
- `test/staging/sm/generators/runtime.js`
- `test/staging/sm/generators/syntax.js`
- `test/staging/sm/global/eval-01.js`
- `test/staging/sm/global/eval-02.js`
- `test/staging/sm/global/eval-native-callback-is-indirect.js`
- `test/staging/sm/lexical-environment/block-scoped-functions-annex-b-parameter.js`
- `test/staging/sm/lexical-environment/block-scoped-functions-annex-b-with.js`
- `test/staging/sm/lexical-environment/for-loop.js`
- `test/staging/sm/misc/future-reserved-words.js`
- `test/staging/sm/object/accessor-arguments-rest.js`
- `test/staging/sm/regress/regress-610026.js`
- `test/staging/sm/regress/regress-699682.js`
- `test/staging/sm/strict/directive-prologue-01.js`

**v0.29.13 复跑**：C7 的 31 条中 27 条 PASS（C6 已修 TypedArray 1 条，本轮修 26 条），
`test/staging` **1318 → 1344/1384**（+26 / −0），parity gap **30 → 4**。仍 FAIL 的 4 条：

- `test/staging/sm/destructuring/order-super.js`：解构里的 `super` 形式尚未被编译器支持。
- `test/staging/sm/lexical-environment/block-scoped-functions-annex-b-parameter.js`：Annex B
  块级函数在参数作用域里的绑定与复制。
- `test/staging/sm/lexical-environment/block-scoped-functions-annex-b-with.js`：同一根因，
  `with` 环境里看不到声明点复制的绑定。
- `test/staging/sm/regress/regress-610026.js`：2^21 层嵌套块的 `eval` 挂起。

**v0.29.14 复跑**：最后 4 条全部 PASS，`test/staging` **1344 → 1348/1384**（+4 / −0），
parity gap **4 → 0**，ours ahead 38，both fail 36（剩下的失败全部是参考实现也失败的
both-fail）。C7 的 31 条至此 **31/31**，P2 完成。`test/built-ins` 与 `test/language`
均为逐用例 +0 / −0，`intl402` 同样 +0 / −0（数字见 `CHANGELOG.md` 的 v0.29.14 段）。

## 执行约定

1. 开工前先跑 `./scripts/staging-parity.py` 核对当前 gap 清单；清单漂移时先更新本文件。
2. 每批完成后跑完整 `test/staging` 的 `--outcomes` 做逐用例差分，确认只有目标用例
   FAIL → PASS，没有 PASS → FAIL。
3. 每轮发布前跑 `./scripts/check.sh`，并用 `scripts/test262-diff.py` 对两个主套件确认
   `+0 / −0`。数字写入 `CHANGELOG`、`handoff.md` 与 `docs/compatibility.md`（若承诺面变化）。
4. P2 已在 v0.29.14 完成（parity gap 0）。Goal 仍 active；下一轮开始 P3 前先按 goal
   与需求文档核对稳定性范围，并保持 P2 的 staging parity 与两个主套件零回归。
