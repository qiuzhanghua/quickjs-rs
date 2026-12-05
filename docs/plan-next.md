# 下一轮开发计划（2026-12-04 定）

起点：`main` @ `f7df7ce`，v0.16.6 已发布（六个 crate 都在 crates.io 上），tag 已推。
**交接文档只有一份**：仓库根的 [`handoff.md`](../handoff.md)（`docs/handoff.md` 已在 v0.16.9
合并删除）。

## 0. 进度

| 批次 | 状态 | 实测 |
|---|---|---|
| A 五个局部根因 | ✅ 完成（`a4ab910`） | **+66 / −0**，test262 17407 → 17472（95.2%） |
| B Proxy 穿透 | ✅ 完成（v0.16.7） | **+58 / −0**，`Proxy` 目录 230/274 → **274/274**，全量 17530（95.5%） |
| C Generator 原型链 | ✅ 完成（v0.16.8） | **+61 / −0**，生成器五族 61 → **0**，全量 17591（95.8%） |
| D TypedArray.set / split / Date / toString | ✅ 完成（v0.16.9） | **+170 / −0**，全量 17761（96.8%） |
| E 迭代器内部槽 / 活集合 / 计数参数 / finally / AB.slice | ✅ 完成（v0.17.0） | **+83 / −0**，全量 17844（97.2%） |
| F 数组方法不物化（索引空间） | ✅ 完成（v0.17.1） | **+28 / −0**，全量 17872（97.4%） |
| G RegExp 模块（模板/赋值/命名组/后行断言） | ✅ 完成（v0.17.2） | **+38 / −0**，全量 17910（97.6%） |
| H Object 模块 | ✅ 完成（v0.17.3） | **+61 / −0**，全量 17971（97.9%），Object 100% |
| I Function 模块 | ✅ 完成（v0.17.4） | **+52 / −0**，全量 18023（98.2%），Function 494/496 |
| J Iterator 模块（部分） | ✅ 完成（v0.17.5） | **+19 / −0**，全量 18042（98.3%），41 → 22 条 |
| K String 模块 | ✅ 完成（v0.17.6） | **+39 / −0**，全量 18081（98.5%），33 → 1 条 |
| L Promise 模块 | ✅ 完成（v0.17.7） | **+20 / −0**，全量 18101（98.6%），23 → 3 条 |
| M TypedArray + DataView 模块 | ✅ 完成（v0.17.8） | **+49 / −0**，全量 18150（98.9%），DataView/TAConstructors 100% |
| N RegExp 第二轮 | ✅ 完成（v0.17.9） | **+10 / −0**，全量 18160（98.9%），28 → 18 条 |
| O Array 模块 | ✅ 完成（v0.17.10） | **+9 / −0**，全量 18169（99.0%），15 → 6 条 |
| P Map/Set/两个 Stack | ✅ 完成（v0.17.11） | **+43 / −0**，全量 18212（99.2%），Map/Set/Weak/DisposableStack 100% |
| Q BigInt/Number/Math | ✅ 完成（v0.17.12） | **+23 / −0**，全量 18235（99.3%），BigInt 100% |
| R 转换与观察顺序（Number/JSON/Error/Array/Reflect/Math/Symbol） | ✅ 完成（v0.17.13） | **+58 / −0**，全量 18293（99.7%），Number/JSON/Reflect/Error/Array/Symbol/Math 100% |
| T 后行断言的反向匹配、case folding 表、localeCompare | ✅ 完成（v0.17.15） | **+5 / −0**，全量 18351（99.99%），RegExp/String 100% |
| S Iterator zip / Promise / AsyncFromSyncIterator | ✅ 完成（v0.17.14） | **+53 / −0**，全量 18346（99.97%），Iterator/Promise/TypedArray/AsyncDisposableStack 100% |

批次 C 的排期判的是「回归风险最高」，**实际 −0**：会翻红的只有「依赖链形状」的用例，而这类
用例本批全红。计划里的两条判断被事实推翻，都写进
[`test262-status.md`](test262-status.md) §4.52 了：`%GeneratorFunction.prototype%.prototype`
接的是 `%GeneratorPrototype%`（不是 per-function 对象），per-function `prototype` 没有
`constructor`（§27.3.3.1 不调 `MakeConstructor`）。

剩下最值得做的四簇（都是「一处代码 + 一族用例」，不是四处独立 bug）：

批次 D 的收获在 [`test262-status.md`](test262-status.md) §4.53：不是四簇独立的错，而是
**同一个形状在八处重复** —— 规范要调用一个能跑脚本的操作，我们读了内部槽。

剩下最值得做的四簇：

```
  10  Function/prototype/toString      源码格式（函数序列化）
  10  ArrayBuffer/prototype/slice      与 Array.prototype.splice 同源：SpeciesCreate + 移动
  10  Array/prototype/splice
   9  Promise/prototype/finally        NewPromiseCapability + then 的顺序
   6  TypedArray/prototype/includes    SameValueZero vs ===
   5  Iterator/prototype/windows / AsyncDisposableStack/move
```

还有一块结构性的：**迭代器的内部槽**。`ArrayIteratorPrototype/next/iteration-mutable`、
`MapIteratorPrototype/next/does-not-have-mapiterator-internal-slots`、
`StringIteratorPrototype/next/next-missing-internal-slots` 都在要求迭代器把状态放在
**内部槽**里而不是 `_source`/`_index` 这些可见属性上，并且 Map/Set 的迭代器要**活**
（不能先快照）。这是十来条用例共用一个改造，比逐条修划算。

批次 B 的教训值得记一笔：那 44 条失败**不是一个功能缺失，而是九个内部方法里同一条规则的
九次违反**（"`target.[[X]]` 是内部方法，不是属性表"）。同一条规则还在三处 schema 之外的地方
藏着（`propertyIsEnumerable`、原型链回退、数组写入的内联快路径）。详见
[`test262-status.md`](test262-status.md) §4.51。

批次 A 实际比计划的 62 条多 4 条，而且多出来的部分不是计划的功劳 —— 是**顺手照出来的**：
`Symbol.prototype[Symbol.toPrimitive]` 当初用**字符串键**定义（`ToPrimitive` 看不见它，
功能靠 `toString` 兜底"碰巧"能用），以及 `String.prototype.concat` 不走 `ToString`。

## 1. 实测现状（本机重跑，不是抄来的）

```
test262  18351/18352 runnable pass (99.99%), 1 fail, 5544 unsupported of 23896 total
```

（批次 A 之前是 `17407/18357 (94.8%)`。）

本机（macOS）比基线多 1 条 —— `Array/S15.4_A1.1_T10`，是 `ulimit -v` 在 macOS 上静默失效，
基线在 Linux 上测的，这是老账不是修复（`test262-status.md` §2 末尾有同一条说明）。

差分：**+1 / −0**，即代码没动，只有环境差异。

## 2. 这一轮的方法：先把根因探明，再排期

上一轮的经验是**按失败签名聚类**（`handoff.md` §4.1）。这一轮我先用探针对 950 条失败里
最大的几簇做了**定性**，结论如下 —— 每一行都有实际跑出来的证据，不是读代码猜的。

| # | 根因（已证实） | 证据（探针输出） | 覆盖 | 风险 |
|---|---|---|---|---|
| 1 | **Proxy 的 `null` trap 被当成「有但不可调用」** | `new Proxy(t,{get:null}).a` 抛 `TypeError: proxy trap 'get' is not a function`，参考返回 `1`。规范走 `GetMethod`：**`null` 与 `undefined` 等同「没有这个 trap」**，只有「存在且既非 null 也非函数」才抛 | 15 | 低 |
| 2 | **穿透到 proxy target 时不再重新派发** | `Object.keys(new Proxy(new Proxy({a:1},{}),{}))` 给 `[]`，参考给 `["a"]`（`ownKeys`/`getOwnPropertyDescriptor` 的穿透丢了 enumerable 过滤） | 18 | 中 |
| 3 | **Map 与 Set 共用一个表示，但方法不查自己是哪一个** | 九条全都不抛：`Map.prototype.get.call(new Set(),1)`、`Set.prototype.add.call(new Map(),1)`、`Map.prototype.size` 的 getter……参考九条全抛 `TypeError` | 15 | 低 |
| 4 | **Generator 的实例原型链比规范少一层** | 探针逐层 dump：我们在 `level0` 就有 `next/return/throw`，参考 `level0` 是空对象（`%Generator%`）、`level1` 才是 `%GeneratorPrototype%`。链形不对，`Object.getPrototypeOf(Object.getPrototypeOf(g))` 拿到的是迭代器助手 | ~30 | 中 |
| 5 | **`@@toStringTag` 一族**：Map/Set/Symbol/BigInt/StringIterator 等原型上**没有**这个属性；Promise 上有但 `configurable: false` | `Object.getOwnPropertyDescriptor(Map.prototype, Symbol.toStringTag)` 是 `undefined`，参考是 `{value:"Map", w:false, e:false, c:true}` | 12 | 低 |
| 6 | **`Function.prototype[Symbol.hasInstance]` 根本不存在** | `Function.prototype[Symbol.hasInstance].call(f,{})` → `TypeError: cannot read property 'call' of undefined`，参考 `false` | 10 | 低 |
| 7 | **`trim` 用了 Rust 的空白集合，不是 ECMAScript 的** | `"\uFEFFx".trim()` 我们不裁（参考裁）；`"\u0085x".trim()` 我们裁掉了（参考保留）。两个方向都错 | 10 | 低 |
| 8 | **`TypedArray.prototype.set` 的参数转换与越界判定** | `new Uint8Array(4).set([1,2],3)` 我们抛 `RangeError: source is too large`，参考抛 `RangeError: invalid array length`（先 `ToLength` 再比较，不是先比较） | 25 | 中 |
| 9 | **`String.prototype.split`** | 待细查（15 条） | 15 | 中 |
| 10 | **`Date` 的 `@@toPrimitive` / `toJSON`** | `@@toPrimitive` 存在但错误路径不对（`invalid hint` vs 我们 `undefined is not a function`），14 + 8 条 | 22 | 中 |

第 1/3/5/6/7 条是我**逐条跑过探针确认**的，改动都在局部，可以一批做完。
第 2/4/8 条是结构性的，要动 dispatch 与原型安装，需要单独一批。

## 3. 排期

每批 = 一个 commit，顺序是「先小后大、先确定后探索」，每批都要求 **−0 回归**。

### 批次 A：五个局部根因（≈ 62 条）

1. `proxy_trap`：`Value::Null` 归到「没有 trap」分支（`interp.rs` `proxy_trap`）。
2. `Map`/`Set`：加 `map_entries_of` / `set_entries_of`，九个方法 + 两个 `size` getter 各自校验
   —— 参照上一轮 `getOrInsert` 已经做过的 `map_entries_of`。
3. `@@toStringTag`：给缺的八个原型补上，并把 `Promise` 的 `configurable` 改成 `true`
   （`install_tag` 是对的，缺的是没人调用它）。
4. `Function.prototype[Symbol.hasInstance]`：`OrdinaryHasInstance` 的入口，`length` 1、`name` `[Symbol.hasInstance]`。
5. `trim`/`trimStart`/`trimEnd`：换成一个显式的 `is_js_whitespace` 谓词
   （`WhiteSpace ∪ LineTerminator`：TAB/LF/VT/FF/CR/SP/NBSP/ZWNBSP + Zs 全体 + LS/PS），
   **不要**用 `char::is_whitespace`。

验收：`Proxy` 目录 −15、`Map`+`Set` −15、`@@toStringTag` −12、`hasInstance` −10、`trim` −10；
全量差分 −0 回归。

### 批次 B：Proxy 穿透（≈ 18 条）

`ownKeys`/`getOwnPropertyDescriptor` 在「没有 trap」时走 target，而 **target 本身是 proxy 时
必须重新派发**（走 target 自己的 trap），而不是直接读它的属性表。同时补
`get`/`set`/`has`/`deleteProperty`/`getPrototypeOf`/`setPrototypeOf` 的同一条规则。

验收：`Proxy` 目录 52 → 34 以下；`Proxy/ownKeys`、`Proxy/getOwnPropertyDescriptor` 子目录清零。

### 批次 C：Generator 原型链（≈ 30 条）

把 `%Generator%`（实例的直接原型，空对象，只有 `constructor`）与 `%GeneratorPrototype%`
（`next`/`return`/`throw`/`constructor`/`@@toStringTag`）分成两层，async generator 同样，
并让 `%AsyncIteratorPrototype%` 只有 `@@asyncIterator`/`@@asyncDispose`。

**风险最高的地方**：`Object.getPrototypeOf(Object.getPrototypeOf(gen))` 是 test262 取
`%GeneratorPrototype%` 的标准写法，改动会让一批现在「因为链一样错而恰好通过」的用例翻红。
做法是改完立刻全量跑，看 −0 是否守得住；守不住就先记录再回退。

验收：`GeneratorPrototype`+`AsyncGeneratorPrototype`+`AsyncIteratorPrototype` 从 50 → 20 以下。

### 批次 D：TypedArray.set / split / Date（≈ 60 条，需要逐条探针）

这三族都要先写穷举探针（`oracle` 两边跑）再动代码，因为它们的差异是**转换顺序**，
读规范容易读反（上一轮 `Iterator` 的计数参数就是这么错了两次）。

## 4. 纪律（沿用，不重复解释）

1. 每批：改代码 → `cargo fmt --all` → 全量 test262 差分 **−0 回归** → `./scripts/check.sh` exit 0。
2. 数字**只写实测**；`verify-claims.py` 会核对 README 里的 26 个数字。
3. 新增门禁优先于新增功能：这一轮批次 A 的每一条都该在 `scripts/` 里留下一条探针，
   否则下一轮它们会悄悄退化（`builtin-surface.py` 只文件面，管不到语义）。
4. 交接文档只有根 `handoff.md` 一份，改它，别新建第二份。

## 5. 顺手要还的债

- [x] ~~`docs/handoff.md` 与根 `handoff.md` 两份并存~~ —— **v0.16.9 已合并**：根 `handoff.md`
      是唯一一份，`docs/handoff.md` 删除，README 与三处测试注释的引用一并改到它。这一条曾是
      本轮第一个踩到的坑（我按 `docs/handoff.md` 找批次编号，而它根本没有 §4.45+）。
- [x] ~~`handoff.md` §8 的「push 五个 tag」~~ —— 已完成（远端 `v0.16.2`–`v0.16.9` 都在）。
- [x] ~~`handoff.md` 里的仓库路径写的是 `/home/q/...`~~ —— 已改为 `/Users/q/...`。
