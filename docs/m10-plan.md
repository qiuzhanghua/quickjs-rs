# M10 拆解：语言收尾（私有类元素、早期错误收口），以及为什么 AOT 顺延

状态：**M10a / M10b 已完成，M10c 为长尾**（`language` 63.8% → 91.0%，+6468/-1，v0.8.0 发布）。
本文件的两条结论都来自测量，不是来自里程碑清单的下一行。M10c（§5）按设计**不设完成日期**，
按"类"分批推进；下一项里程碑是 M11。
验收基准：参考实现 `oracle/quickjs-master/qjs`（`VERSION = 2026-06-04`）+ test262 逐用例差分。

---

## 0. 结论先说

M9 之后"能不能被嵌入使用"已经不再是问题：`std`/`os`/事件循环/REPL 都在，`qjs --std` 的
探针脚本与参考逐字节一致。但引擎现在**跑不动现代 JS 库**，因为私有类字段编不过——而这不是
一个小众语法：`language` 8599 条失败里 **3451 条（40%）** 是它一个人。

所以下一步不是清单上的 AOT，是语言收尾。顺序与理由：

| 步 | 内容 | 可量的收益 | 为什么排在这 |
|---|---|---|---|
| **M10a** | 私有类元素（`#x` 字段/方法/访问器/`#x in o`） | `language` **+3451** | 单一最大块，且是真实代码的常见写法 |
| **M10b** | 把尺子修准（module 测试的 harness） | 让 **163+106** 条失败归位 | 在这之前 `language` 的分母是错的，选型会被误导 |
| **M10c** | 早期错误收口（应抛未抛） | `language` **~1180**、`built-ins` **~379** | 长尾，但正是本项目反复栽的那种静默错误 |
| **M11** | AOT（qjsc 等价）+ BJSON | 交付"AOT 编译"这条承诺 | 语言跑不动时，AOT 只是把一个跑不动的引擎打包 |
| **M12** | 性能与资源限制（`--memory-limit`/`--stack-size`） | NFR-3/NFR-5 | 需要先有正确的语言语义才好谈快慢 |
| **M15** | C ABI 层 | 替换现有 quickjs 使用场景 | 最后一块，边界最清楚（编号跳过 M13/M14：已取消的 Temporal/Intl） |

**"下一步做 AOT"这个答案已经被测掉了。** 需求文档把 M10 写成 AOT/BJSON，理由是"可替换
现有 quickjs 使用场景（AOT 编译）"。但只要 `import` 到的库里有 `#priv`，`qjsc` 打出来的
二进制一启动就 SyntaxError——AOT 的价值完全寄生在语言完备度上，而语言完备度现在有一个
40% 的单一缺口。先补它，AOT 顺延一位。

---

## 1. 证据：失败长什么样

`test262` 失败签名（`TEST262_SIGNATURES=1`，附带每个签名的一个例子；那个"例子"是本轮给
`test262.rs` 加的，之前只有计数，看得到 1479 也看不出该打开哪个文件）。

`test/language`，8599 条失败：

| 条数 | 形状 | 例子 |
|---|---|---|
| 1479 | `SyntaxError: private class members are not supported by the compiler yet` | `class/dstr/private-gen-meth-ary-init-iter-close.js` |
| 984 | 同上，异步用例（`$DONE` 未调用） | `class/dstr/async-private-gen-meth-ary-init-iter-close.js` |
| 807 | `private class fields are not supported by the compiler yet` | `class/elements/...-privatename-identifier-semantics-stringvalue.js` |
| 181 | 同上，异步 | — |
| 465 | `Expected a Test262Error to be thrown but no exception was thrown at all` | `assignment/dstr/array-elem-iter-nrml-close-err.js` |
| 372 | 同上，`TypeError` | `arrow-function/ArrowFunction_restricted-properties.js` |
| 303 | `expected a parse-time SyntaxError, got: …` | `arrow-function/array-destructuring-param-strict-body.js` |
| 176 | 同上，`SyntaxError` | — |
| 167 | 同上，`ReferenceError` | `arrow-function/dflt-params-ref-later.js` |
| 163 | `ReferenceError: 'assert' is not defined` | `module-code/ambiguous-export-bindings/…` |
| 106 | `could not load module filename 'module-code_FIXTURE…'` | `dynamic-import/assignment-expression/…` |
| 91 | `destructuring catch parameters are not supported by the compiler yet` | — |
| 84 + 9 | `unexpected token in expression: '*'`（`import defer`） | `import/import-defer/…` |

`test/built-ins`，2901 条失败里最大的几类：`Expected SameValue(` 245、**"应抛未抛"** 224 + 52
（TypeError/Test262Error）、`TypeError: undefined is not a function` 186、正则的
`invalid group`/lookbehind/emoji 属性 70+37+34 = 141。

三件事立刻看得出来：

1. **私有类元素是唯一的巨块。** 后面所有条目加起来才够它的一半。
2. **"应抛未抛"是第二大类**，横跨两个目录（1180 + 379）。这不是缺功能，是缺判定。
3. **163 + 106 条根本不是引擎的问题**，是我们的 test262 runner 太薄（见 M10b）。

---

## 2. M10a 私有类元素

### 2.1 现状

| 层 | 状态 |
|---|---|
| 词法 | ✅ `#x` 是 `PrivateIdentifier` |
| 解析 + 私有名环境 | ✅ `PrivateEnv` 记录声明、查重、`undefined private field '#x'`、`#x in obj` 的 AST（`ExprKind::PrivateIn`） |
| 编译器 | ❌ 三处 `SyntaxError: private class … are not supported by the compiler yet`（字段、方法、`#x in o`） |
| 运行时 | ❌ 10 个 opcode 已定义但落到 `is not implemented yet`：`get/put/define_private_field`、`check_brand`、`add_brand`、`private_in`、`scope_get/put_private_field`、`scope_get_private_field2` |

也就是说**解析器已经全部就位**，缺的是编译发射与 VM 语义——这是个有边界的活。

### 2.2 参考的机制（三件事，各有坑）

**一、私有名是一个"私有 Symbol"。** `JS_NewSymbol(ctx, desc, JS_ATOM_TYPE_PRIVATE)`——普通
symbol 值，但类型标私有。私有字段就是**实例上的自有属性**，键是这个 symbol。所以不需要新的
属性存储：`PropertyKey::Symbol` 已经能装（`object.rs:1276`）。

我们只缺一个标志：`JsSymbol` 现在只有 `description` 和 `registry_key`，加一个 `private: bool`，
并让它对 `Object.getOwnPropertySymbols`/`getOwnPropertyNames`/`Reflect.ownKeys`/`JSON`/
`Object.keys` 全部不可见。**这是 M10a 唯一会碰 `pub` 结构的地方**（加字段，0.x 下按 semver
要抬 minor ——见 §7）。

**二、私有方法/访问器不是属性，是类作用域里的变量。** 参考用
`add_private_class_field(s, fd, name, JS_VAR_PRIVATE_METHOD, is_static)` 把它加进**类作用域**
（`scope_level` 必须是类的），发射 `fclosure … set_home_object … scope_put_var_init <name>`，
读取走 `scope_get_private_field`。所以 `#m(){}` 与 `#f = 1` 是两套机制：
- 字段 → 每实例属性（`define_private_field`）
- 方法 → 类作用域里的一个函数对象（可见性由作用域链保证），加一个 brand 检查

**三、brand 放在 home object 上，靠原型链检查。** `emit_class_init_start` 在实例初始化器
开头插 `this home_object add_brand`（一段可被 patch 为 `if_false` 的空转指令，不需要时跳过）；
`check_brand` 从对象沿原型链找 `#brand` symbol。这就是为什么私有方法的"是否本类实例"判定
能穿透继承，而私有字段仍然是自有属性——两条路径分开。

我们的字段初始化器已经会 `set_home_object`，缺的是 brand 的发射与检查。

### 2.3 拆成可验证的四步

| 步 | 内容 | 验收 |
|---|---|---|
| a1 | `JsSymbol` 的 `private` 标志 + 所有"枚举自有键"的路径过滤它 | 定向测试：`Object.getOwnPropertySymbols(new C)` 不含私有键；`structuredClone`/`JSON` 同 |
| a2 | 私有**字段**：`define_private_field` / 读写 / `#x in o` | `class/elements/**` 中字段相关的 ≈1200 条 |
| a3 | 私有**方法/访问器**：类作用域变量 + `scope_*_private_field` + `add_brand`/`check_brand` | 剩余 ≈2200 条 |
| a4 | 静态私有、`this.#x` 在字段初始化器里、`#x` 在嵌套函数/`eval` 里 | 定向 + 全量差分 |

早期错误已经全对（解析器侧），所以 `#x` 相关的**负向**用例在 a2/a3 之前就已经通过——这也
意味着不能拿"总通过数涨了多少"当唯一判据，得看那 3451 条里逐条翻了多少。

### 2.4 怎么知道做对了

1. **逐用例差分**：3451 条里有 3451 个用例名，`test262-diff.py` 会给出 +N/-0 的集合比较。
2. **字节码对拍**：`disasm_diff.rs` 加一组 `private_elements_match_the_reference`。
   注意 §4 的欠账——`disasm_diff` 目前一条 class 用例都没有（构造函数与字段初始化器在
   常量池里的**先后顺序**与参考相反），所以 M10b 里要先把这件事解决，否则这一组测试写不进。
3. **行为对拍**：`crates/quickjs-cli/tests/` 加 `private_elements.rs`，整进程输出 + 退出码。

---

## 3. M10b 把尺子修准

两个 runner 缺陷让 `language` 的数字偏低，而**选型正在用这个数字**，所以先修。

### 3.1 module 测试拿不到 harness（163 条）

INTERPRETING.md §Test262-Defined Bindings：`harness/assert.js` 与 `harness/sta.js` 必须
"在测试 realm 的全局作用域"里先求值。我们给脚本测试是**拼在源文件前面**（`run_once` 的
`source.push_str(harness)`），给**模块**测试则完全不拼（`if is_module { source.push_str(&test.source) }`），
于是任何用到 `assert` 的模块测试都报 `'assert' is not defined`。

难点在于模块的顶层 `this` 是 `undefined`、且 `var`/`function` 落在模块作用域而非全局——
所以"直接拼进去"不完全等价于"先在全局作用域求值"。三条候选：

| 方案 | 代价 | 风险 |
|---|---|---|
| A. 拼进模块源文件（`harness + test`） | 最小，一处改动 | 若 harness 依赖全局 `this`/`var` 进 `globalThis` 就会失真；需先验证 `sta.js`/`assert.js` 在模块里工作 |
| B. 给 `qjs` 加 `--preload <file>`（可重复） | 新 CLI 面 | 与"CLI 选项矩阵与 `qjs.c` 一致"冲突，得在 README 里说明是测试用 |
| C. 记成 unsupported（`runner: harness in module tests`） | 最小，最诚实 | 分母变小、163 条被藏起来 |

**建议 A，验证不通过再退 C。** 仓库已有 C 的先例（`runner: $262 in module tests`），所以
C 是可接受的降落点；但 163 条能救就该救。判定用探针：随便挑 5 条 `module-code` 用例，
在参考 `qjs` 上应当通过，在本引擎上 A 方案后也应通过。

### 3.2 模块 fixture 解析（106 条）

`could not load module filename 'module-code_FIXTURE…'`：`dynamic-import` 的用例用
`import('./module-code_FIXTURE.js')` 这种**运行时拼出来的路径**，参考的 runner 有一个
"模板块名"映射（`test262/run-test262.c` 里按 `module-code_FIXTURE` 前缀重定向）。我们要么
做同样的重定向，要么记 unsupported。

### 3.3 一件**已确认不该做**的事：跳过 `import-defer` / `source-phase-imports`

这两个提案**参考实现也没有**（探针：`import defer * as ns from "x"` 与
`import source x from "x"` 在 `qjs` 2026-06-04 上都报 `from clause expected`，位置 1:14 / 1:15）。
所以它们没有 oracle，看起来该像 `Atomics` 一样跳掉。**试过了，结论是不跳**：

| 动作 | 通过数 | 说明 |
|---|---|---|
| 不跳（现状） | 15144 | — |
| 跳 `source-phase-imports` | 14901（**−243**） | 243 条全是负向用例：要求"这个语法必须被拒绝"，而整体拒绝正好满足 |
| 再跳 `import-defer` | 15051 附近（再 **−93**） | 同上，252 条里 93 条是负向 |

这正是 `MISSING_FEATURES` 里 `regexp-modifiers` 那条注释讲的事：**"整体拒绝"能满足负向
用例，跳掉特性等于把真阳性一起扔掉**。所以两个特性都不进跳过表，代价是 ≈159 + N 条正向
用例留在失败里——它们对"本引擎能跑什么"是**信息**，对"我们缺什么"也是；跳掉就什么都不是。

这条要写进 `MISSING_FEATURES` 的注释，因为下一个人一定会再想跳一次。

**后续（v0.17.38）**：`import-defer` 已经不是"留在失败里的信息"，它被**实现**了——相位、
延迟命名空间对象、求值触发点都做齐，242 条由负转正，`import/import-defer` 到 99/103。
剩下的 4 条要真正的 `[[AsyncEvaluation]]` 排序。`source-phase-imports` 仍在原地：
静态 `import source x from` 依旧拒绝，那 243 条继续走"正向 + 解析器拒绝 = 不支持"的判定。

---

## 4. M10b-3：`disasm_diff` 的 class 用例（部分完成）

上一轮做静态块时发现的欠账：同一个类的构造函数与字段初始化器在父函数常量池里是**兄弟**，
参考是**惰性**创建初始化器（第一个静态字段/静态块出现时才建），我们在遍历类体之前就把构造
函数编完了，于是两者在 dump 里的**先后顺序相反**，整体文本比较必然失败。

### 4.1 做了什么

**比较方式改成"按函数头配对"**（`compare_by_function` / `functions_by_header`）。函数先后
顺序不再参与比较，函数**内部**仍然逐字节比较：指令流、常量池槽位、`stack_size`、
`var_ref_count`、跳转目标、行号表。

顺带一个必要的规范化：参考对类的构造函数发 `push_const`，操作数是之后才 patch 的池槽，
真正的闭包要等 `JS_DefineClass` 才建立；dump 在这之前拍，所以打印的是 `push_const`。我们直接
发最终形态 `fclosure`。`normalise_function_constants` 只重写 `push_const{,8} N: [bytecode …]`
这种操作数是函数的行，且本编译器从不对函数发 `push_const`，所以它只会碰参考的构造函数。

### 4.2 对拍挖出三个真 bug（都已修）

| bug | 症状 | 性质 |
|---|---|---|
| 类体不是 strict 解析的 | `class C { m() { x = 1 } }` 创建**隐式全局**而不是抛 `ReferenceError`；每个方法的 `mode: strict` 行都对不上 | 静默给错 |
| 基类构造函数的实例字段在**尾部**才装 | `class C { x = 1; constructor(){ print(this.x) } }` 打印 `undefined`（参考 `1`） | 静默给错 |
| 派生构造函数在 `super()` 之后也不装字段 | 同上，`constructor(){ super(); this.x }` 是 `undefined` | 静默给错 |

第三条的修法就是照参考在**每个 `super()` 调用点**发 `emit_class_field_init`（`quickjs.c:28145`），
而不是在函数尾发一次。

顺带对齐的字节码细节：`<class_fields_init>` 是 `const`（`define_var(..., JS_VAR_DEF_CONST)`）
且在 heritage 之后声明（死区标记的位置随之对上）；构造函数的常量池槽位取**成员之后**的下一个
（参考 patch 在类解析结束时，`quickjs.c:26421`）。这两处一改，`close_loc`、`var_ref_count`、
槽位编号全部自动对上。

### 4.3 还没对上的三处（测试标 `#[ignore]`，文档即清单）

| # | 分歧 | 例子 |
|---|---|---|
| 1 | **static** 方法的函数位置：参考指 key（`1:18`），我们指 `static`（`1:11`） | `class C { static m() {} }` |
| 2 | **计算属性**方法的发射顺序：参考 `key; fclosure; define_method_computed`，我们 `fclosure; swap; key; …; drop` | `class C { ['m']() {} }` |
| 3 | 派生构造函数的序言：参考把 `this.active_func`、`new.target` 落成局部，`0: let this` 不带 `[next:-1]`，隐式构造函数尾部用 `get_loc_checkthis` | `class C extends B {}` |

第 3 条需要 `this.active_func` 伪变量与一个 VM opcode，是独立的一块；1、2 是机械对齐。
`cargo test -p quickjs-compile --test disasm_diff -- --ignored` 随时可复现。

**为什么停在这里**：M10a 的收益是 3451 条用例，而这三处都是"字节码不同、行为相同"。继续
抠它们不会让任何一个 test262 用例变绿，而私有元素的编译要动的是同一批代码——留到 M10a 之后
一起收更划算。行为层面没有裸奔：`quickjs-cli/tests/` 的整进程对拍 + test262 都在跑继承路径。

---

## 4bis. M10b-1/M10b-2 的结果

| 项 | 内容 | 结果 |
|---|---|---|
| M10b-1 | 模块测试的 harness | `qjs -I`（参考的 `include_list`）**此前解析后从未使用**，实现它之后模块测试拿到 harness；`language` 那 163 条 `'assert' is not defined` 与 20 条 `$DONE` 消失 |
| M10b-2 | 模块 fixture 路径 | 脚本的 `import()` 也解析相对说明符，于是**带 `import(` 的脚本也写到测试所在目录**；同时挖出引擎 bug：`dynamic_import` 只从模块栈取 referrer，脚本里的 `import('./x.js')` 因此按**进程工作目录**解析 |

顺带修掉的 runner 缺陷：
- 写到 checkout 的副本原先只在 `is_module` 时清理，改成"写在哪就清哪"；再给目录扫描加
  `__qjs_runner_` 前缀过滤——被打断的运行会留下副本，而副本会被当成测试再跑一遍
  （曾出现 `__qjs_runner___qjs_runner_…` 和一条"could not load module filename 'true'"）。
- 模块测试不再跑两遍（模块没有 sloppy 模式，两遍是同一份字节）。
- `negative: runtime` 的**模块**用例改由一个探针模块 `import()` 它并打印构造器名：模块不能包
  `try`（`import`/`export` 不许进块），但 `import()` 的 rejection 就是它抛出的值。

`test/language` 全量：**15144 → 15548（+405，-1）**，那 1 条是
`module-code/source-phase-import/import-source.js`，原来靠"referrer 为空导致加载失败"这条假
通过混过去的，现在失败得有理（参考通过的是一条更细的 graph 遍历顺序：先 Load 全图再 Link，
我们在 Link 时就报了 export 缺失）。记在 §6。

---

## 4ter. M10a 的进展（私有类元素）

### a1 符号模型（完成）

`JsSymbol` 加 `private` 标志（参考的 `JS_ATOM_TYPE_PRIVATE`）。私有名就是对象上的**普通自有
属性**，只是没有枚举路径能看见它——`Object.getOwnPropertySymbols`、`Reflect.ownKeys`、
`JSON.stringify`、spread、`Object.assign` 全部经过 `object_own_property_keys` /
`own_property_keys`，在那里过滤掉即成立。

### a2 私有字段（完成）

编译器给每个 `#name` 一个类作用域 `const` 绑定，`define_class` 之后发
`private_symbol "#x"` + `put_loc` 填上——所以私有名像普通类作用域变量一样解析，包括穿过嵌套
函数的闭包，而在类外无法命名。运行期补了 `private_symbol`、`define_private_field`、
`get_private_field`、`put_private_field`、`private_in`，错误消息与位置照参考。

顺带修掉两个**静默给错值**的既有 bug（都在这条线路上被撞出来）：

| bug | 症状 |
|---|---|
| 计算属性字段的键与值**顺序颠倒** | `class C { ["a"] = 1 }` 得到 `{1: "a"}` |
| 计算属性字段的键**每实例重算** | `class C { [k] = 1 }` 在 `new` 时读 `k`，而参考在类定义时求值一次（`<computed_field>N` 绑定 + `to_propkey`） |

另外三处早期错误对齐：`delete o.#x`（连同括号/调用包裹的形式）报
`cannot delete a private class field`；`# x` 报 `invalid first character of private name`；
`#constructor` 与 `get/async/* constructor` 报 `invalid method name`；`for (#f in v;;)` 报
`unexpected token in expression: '#f'`（`#x` 只在 `in` 可用处才是表达式）。

### a3 私有方法/访问器（完成）

私有方法不是属性。类把每个方法体存进**类作用域绑定**，再给每个实例盖一个 **brand**；使用点
先查 brand 再运行——这就是"类外的对象不能调用它"的全部机制。

| 成员 | 类作用域绑定 | 读 | 写 |
|---|---|---|---|
| `#m(){}` | 函数对象（`fclosure; set_home_object; set_name "#m"; put_loc`） | `obj; #m; check_brand; nip` | `throw_error`（只读） |
| `get #a(){}` / `set #a(v){}` | 两个绑定：`#a` 与 `#a<set>` | `obj; #a; check_brand; call_method 0` | 经 `#a<set>` 的 `check_brand; call_method 1` |
| `#x = v` | 私有 symbol | `obj; #x; get_private_field` | `obj value insert2; #x; put_private_field` |

调用位置不用 `nip`——`obj func` 正是 `call_method`/`apply` 要的形状；赋值则靠 `insert2` 把
表达式的值留在下面。复合赋值与 `++` 的 `rot3r/rot3l/perm3` 顺序都过与参考逐字节对拍。

brand 有**两个**槽，不能合并（第一版合并了，结果是"private method is already present"）：

- `[[PrivateBrand]]` 在 home object 上（每个类一个）——实例方法用原型，静态方法用构造函数；
- brand 的**携带**是对象上的一个集合，不是单个符号：`class D extends C` 两半都有私有方法时，
  一个 D 实例同时带 C 和 D 的 brand。用单槽会让 `add_brand(obj, home)` 在 obj == home 时
  自己把自己判成"已存在"，而那正是静态私有方法的正常形态。

接口层面的其余对齐：

- 私有访问器对必须 `static` 一致（`static get #a` + `set #a` 是 early error），字段/方法后面
  不能再跟任何同名成员——规则是"一个 getter、一个 setter，且不出现在别处"，我们原来漏了
  "第一项不是访问器"这一条；
- `delete o.#x`、`# x`、`#constructor`、`for (#f in v;;)` 已在 a2 收口。

### 顺带修掉的两个非私有 bug

- **`Object.prototype.propertyIsEnumerable` 把符号键字符串化**，于是任何用 `verifyProperty`
  验符号属性的测试都报 "descriptor should be enumerable"——属性明明是可枚举的。
- **异步生成器的 `yield*` 用同步迭代协议**：`@@asyncIterator` 存在但不可调用时必须直接
  TypeError，不能退回 `@@iterator`（`get_async_iterator` 原来会退）。这条改了以后
  `class` 目录里 68 条 async-gen 用例的行为对上了，但 `yield*` 在异步生成器里仍走
  `for_of_start`，所以那批用例还没全绿——记在 §6。

### 本轮数字

- test262 `language`：15548 → **18778（+2346，-0）**
- test262 `built-ins`：14922 → **14926（+4，-0）**
- `crates/quickjs-cli/tests/private_elements.rs`：9 组整进程对拍（字段、方法、访问器、brand、
  可见性、两个类同名、早期错误、与构造器/`super()`/静态块的交互）

### 仍未对上的 class 字节码（4 处，逐函数比较）

`disasm_diff` 的 `classes_match_the_reference` 仍是 `#[ignore]`，27/29 具用例不同，根因只剩
四条，且都与私有元素无关：

| # | 分歧 | 例子 |
|---|---|---|
| 1 | 参考为一个**折叠掉的死分支**留下 `goto8 L; L:`（惰性 patch 的产物），我们的边缘消除把这条冗余跳转去掉了 | 任何带字段的类 |
| 2 | 方法体里的 `this`：参考落成本地（`push_this; put_loc0 this; get_loc0 this`），我们内联 `push_this`；闭包变量同理（`get_var_ref0` vs `get_var_ref_check`） | `class C { m(){ return this } }` |
| 3 | static 成员的函数位置：参考指 key，我们指 `static` 关键字 | `class C { static m(){} }` |
| 4 | 计算属性方法的发射顺序：参考 `key; fclosure; define_method_computed`，我们 `fclosure; swap; key; …` | `class C { ['m']() {} }` |

顺带补上了一条真 bug：`put_loc`/`get_loc`/`set_loc` 的**八位短码形式**（槽位 4–255 用
`put_loc8`）此前从未生成——参考一直用它。这条影响每一个局部变量超过 4 个的函数。

---

## 5. M10c 早期错误收口（长尾，分批）

`language` 1180 条 + `built-ins` 379 条"应抛未抛"，是同一个性质：**我们接受了一个应当被
拒绝的程序**。这类错误的可怕之处在于它是静默的——在本项目的历史上已经出现过三次
（重复声明、重复参数、`ToPropertyKey` 吞异常）。

方法照前几轮：先建差分表，再改判定。

1. **建表**：`crates/quickjs-parse/tests/early_errors.rs`，每条用例 = 源码 + 期望消息 + 期望
   位置，逐个与 `qjsc -c` 对拍。表从 1180 条失败里**按根因聚类**抽，不是逐条抄。
2. **分批修**：按"一次修一类"组织（如：方法简写的 `super` 限制、`arguments` 在
   默认参数里的限制、`let`/`const` 的 TDZ 静态判定……），每批独立一行 CHANGELOG。
3. **不追数量**：`built-ins` 里那 224 条 `TypeError` 分散在几十个内建函数上，逐个改
   `throw` 的成本远高于收益；先做 `language` 侧成族的规则。

这一项**不设完成日期**，它是持续性的：每轮收一类，直到边际收益低于别的方向。

---

## 6. 依赖顺序与并行度

```
M10b（尺子）──┐
              ├─→ M10a a1 → a2 → a3 → a4
M10b（disasm）┘

M10c       与上面全部无关，可并行（不同文件：parse 的判定 vs compile/VM）
M11 AOT    依赖 M10a 完成后才有意义
```

- **M10b 必须先于 M10a**：否则 a2/a3 的收益读数不可信（分母含 163+106 条 runner 假失败）。
- **M10a 内部严格串行**：a2 的 `define_private_field` 是 a3 方法安装的基础。
- **M10c 可并行**：它只动 `quickjs-parse` 的判定与新增测试文件。

## 4quater. 异步生成器与 `yield*`（完成）

异步生成器**不是**一个返回 promise 的函数，它是一个**队列**。每个 `next`/`return`/`throw`
是一个请求，按顺序服务；体内的 `await` 挂起的是**驱动器**，不是当前请求。原来的实现把每条
请求直接打进函数体，于是「先调用三次 next 再等」的语义全错：最后一个参数被投给了任意一个
活着的挂起点。

补上的东西：

| 项 | 内容 |
|---|---|
| 请求队列 | `GeneratorState.requests`（`VecDeque`）+ `async_busy`；队首在它自己的 promise settle 之前一直留在队列里，因为 await 不是请求的结束 |
| 完成态应答 | 已完成的生成器不跑函数体直接应答：`next`→`{undefined,true}`、`return(v)`→**先 await** `v` 再 `{v,true}`、`throw(e)`→拒绝 |
| `yield*` 的异步协议 | `for_await_of_start` + 每步 `await` + `get_field value; async_yield_star`，且返回/抛出路上的每个 `iterator_call` 都跟一个 `await` |
| `yield`/`return` 的 await | 异步生成器的 `yield v` 与 `return v` 都先 settle `v`（`AsyncGeneratorYield` 的 `Await(value)`） |
| 关闭迭代器时才 await | `emit_iterator_close` 的两套形态：同步一条 `iterator_close`，异步内联 `dup; is_undefined; …; call_method 0; await` |

### 顺带修掉的四个静默错

| bug | 症状 |
|---|---|
| `initial_yield` 发在**参数之前** | `function* g(a = sideEffect())` 在被调用时不跑 `sideEffect()`，推迟到第一次 `next()`；`function* g(a = (()=>{throw})())` 根本不抛。29 条 test262 因此「应抛未抛」 |
| `return_async` 不算终止指令 | 生成器体末尾的 `return` 后面又跟了一条隐式 `undefined; return_async` |
| `yield*` 的 `throw` 被体自己的 `catch` 吞掉 | 调用方的 `throw()` 必须转发给内层迭代器的 `throw`。生成器状态原来不区分「停在 `yield`」和「停在 `yield*`」（参考的 `SUSPENDED_YIELD` vs `SUSPENDED_YIELD_STAR`），补上后 `try { yield* xs } catch` 不再劫持异常 |
| `IteratorClose` 是空实现 | `break` 跳出 `for of` 从不调用内层 `return`。补上之后又暴露两个更早的 bug：`for await` 正常结束也去关闭（`iterator_get_value_done` 现在按参考的做法在 done 时清空迭代器槽位）、异步关闭没有 await |

### 顺带修掉的两个 `super` 作用域错

`special_object 2`（`this.active_func`）与 `special_object 3`（`new.target`）原来只看**当前帧的
callee**。箭头函数没有自己的 `this`/`new.target`/`super`，它读的是**书写位置所在函数**的——这是
词法关系，不是栈关系。`iter.return = () => super()` 这种逃出构造器的箭头被回调时，构造器不在
栈上，于是 `super()` 要么「不是构造器」要么「必须用 new 调用」。

照参考的做法给外层函数加 `this.active_func` / `new.target` 两个本地变量，箭头通过闭包读它们。
顺带把这两个本地变量的名字改成参考 dump 里的拼写（`1: var new.target`）。

### 数字（异步生成器那一轮）

- test262 `language`：18778 → **20267（+1489，-0）**
- test262 `built-ins`：14926 → **14947（+21，-0）**
- `crates/quickjs-cli/tests/async_generators.rs`：7 组整进程对拍（yield/return 的 await、请求队列、
  异步委托、throw 转发、完成态应答、`for await` 的关闭时机、逃逸箭头里的 `super`）
- `disasm_diff` 新增 `generators_match_the_reference`（19 条，逐指令一致，未忽略）

## 4quinquies. 模式绑定：名字、作用域、目标（完成）

这一轮不是按计划走的：计划说下一个大块是参数作用域，但先把失败清单按**机制**重新聚了一次类，
发现 3476 条失败里最大的一团（~900）不是作用域而是**名字**——模式里的默认值从不命名。

| 修的东西 | 症状 | 数量级 |
|---|---|---|
| 模式默认值里的匿名函数没有名字 | `var {e = function(){}} = {}` 的 `e.name === ""` | ~910 |
| `catch` 参数不能解构 | `catch ({a})` 报「not supported」 | ~91 |
| 转义拼写被当成关键字 | `({ \u0067et x() {} })` 被当成 getter | ~29 |
| `new import(x)` 只在顶层被拒 | `() => new import('')` 不报错 | ~42 |
| 模式里的成员目标 | `[o.y = 42]` 报「invalid destructuring target」 | ~16 |

### 名字：`NamedEvaluation` 有两处而不是一处

`var f = function(){}` 早就会命名，模式默认值不会。ES2018 起 `DestructuringAssignmentEvaluation`
也做 `NamedEvaluation`，所以 `[f = () => {}] = []` 同样得到 `f.name === "f"`——赋值模式和
绑定模式**都要**，第一版只做了绑定模式，`expressions/assignment/dstr` 那 70 条立刻回退。

### `catch` 的参数是 `let`，但不是 TDZ

参考的 dump 很直白：`catch (e)` 是 `0: catch e`，`catch ({e})` 是 `0: let e`。所以解构出来的
名字是名副其实的 `let`（块作用域、可被闭包捕获），却**不**进 TDZ——因为 store 在进入 handler 时
就跑了。为此给 `VarKind` 加了一档 `LexicalCatch`：标签是 `let`，`needs_check()` 返回 false。
原来只加 `is_lexical: true` 会让写入变成 `put_loc_check`，参考是 `put_loc`。

### 转义拼写是否定式，不是肯定式

第一版在词法层直接拒绝「转义后拼成保留字」。错了 246 条：`({ \u0062reak: 1 })` 合法——
属性名是 `IdentifierName`，允许任何保留字和转义。正确做法是**否定**：转义过的词不是关键字
（所以 `\u0067et` 不是 getter），词法层照常产出标识符 + `Token::escaped`，由 `check_identifier`
在「当名字用」的位置拒绝它。

### 剩下的形状差异（记下来，不改）

对象解构的**外层**形状仍是我们的：参考把初始化器排到模式代码之后（`undefined / dup /
is_undefined / if_true / … / label_assign: to_object … / label_parse: <initialiser> / goto`），
所以 `var {e} = o` 的字节码是一个回环形状。行为一致，字节码不一致；同一套 label 机器也决定
`try/catch` 的外层形状（我们的 `catch` 偏移与 `<ret>` 存储位置都不同）。改它要重写 `var` 声明
与模式的交织方式，收益是纯字节码匹配，风险是真实的——留给需要它的那一轮。

### 4sexies. 参数作用域（完成）

有默认值的函数有两个变量环境：参数列表自己一个，函数体另一个。参考把它们做成两个作用域级别
（`fd->scope_level = -1` 后 `push_scope` 得到级别 0，参数结束后再 `push_scope` 得到函数体的
级别 1），并在参数列表末尾把前者拷进后者。

补上的东西：

| 项 | 内容 |
|---|---|
| `args:` 的命名 | 普通名字（含带默认值、带 `...`）的槽按名字建；只有模式是 `<null>` |
| 参数作用域 | 每个绑定一个 `let`，带 `[next:-2]` 链尾（`ARG_SCOPE_END`），进列表时逐个 `set_loc_uninitialized`（新的在前） |
| 默认值 | `get_arg; dup; is_undefined; if_false; drop; <expr>; set_arg; (label:) put_loc` —— 写回**参数槽**，因为函数体读槽 |
| 拷贝 | 只对模式绑定的名字：`get_loc_check <参数>; put_loc <函数体 var>`。普通名字不拷，函数体直接读槽 |
| `arguments` | 有参数表达式时恒为 unmapped（`special_object 0`） |
| 函数体作用域 | `emit_scope_enter` 移到参数之后——默认值跑的时候函数体的 `let` 还不存在 |

**这一条才是 TDZ**：`function f(a = a){}`、`function f(x = y, y){}` 现在抛 `ReferenceError`。
之前两个环境都退化成「两个普通本地」，读到的永远是 `undefined`。

顺带修掉三个与「名字」有关的错（都是 `NamedEvaluation` 的边界）：括号要被看穿
（`[f = (function(){})]`），自带 `static name` 的匿名类不能改名，以及 `define_field` 在**运行时**
给每个函数值命名的老做法——命名是编译期决定，只有 `NamedEvaluation` 的形态才该有。

以及两个作用域错：块的 `let` 没盖住参数（`function f(a){ { let a = 2 } }` 写进了参数槽，因为
`resolve_slot` 在走块链之前就返回了 `Slot::Arg`），`export`/`import` 声明在非模块顶层被接受
（一路编译到 `module_meta()` panic，34 条）。

### 数字（参数作用域那一轮）

- test262 `language`：21046 → **21612（+566，-0）**
- `crates/quickjs-cli/tests/parameters.rs`：5 组整进程对拍（参数作用域的 TDZ、`.length`、
  块遮蔽、unmapped `arguments`、默认值命名）
- `disasm_diff` 新增 `parameter_scopes_match_the_reference`（19 条，逐指令一致，未忽略）

### 排在后面的三个大头（按收益排序）

1. **早期错误长尾**（约 560 条）：`eval-code/direct` 137 条「应抛 SyntaxError 却没抛」（`eval` 的
   直接调用里 `let` 与参数重名、`var arguments` 之类）、`with` 64 条、`block-scope/syntax` 与
   各目录 `syntax/` 下的负例。它们没有共同根因，是一条条语法规则的缺失，适合单独开一轮。
2. **解构时的迭代器关闭**：`dstr/*` 里剩下的几十条都是「元素赋值抛出时必须关闭迭代器」——
   我们的 `iterator_close` 只在正常路径上，缺的是参考那套 `catch` 包裹。
3. **`class` 字节码的四条分歧**（§4ter 末表）：冗余 `goto`、方法体的 `this` 本地、
   static 成员的函数位置、计算属性方法的发射顺序。都是"字节码不同、行为相同"。

### 已知但没做

- **对象/数组解构的外层形状**：参考把初始化器排到模式代码**之后**（`undefined / dup /
  is_undefined / if_true <parse> … <assign>`），形成回环；我们把初始化器内联在默认值分支里。
  行为一致，字节码不一致。改它要重写 `var` 声明与模式的交织方式（见 §4quinquies）。
- **mapped `arguments`**：sloppy 模式下 `function f(a){ a = 2; return arguments[0] }` 应得 2，
  我们得 7。映射本身没实现，与参数作用域无关（有参数表达式时 `arguments` 恒为 unmapped，
  这部分现在是对的）。
- **直接 `eval` 里能看到私有名**（19 条）：`eval` 在字段初始化器里求值时，`private_scopes` 是
  编译器状态，而 `eval` 走的是新编译单元。

---

## 7. 验收清单

M10a：
- [ ] `language` 3451 条私有元素用例：逐条差分 +N/−0（`test262-diff.py`）
- [ ] `disasm_diff` 新增私有元素一组，且 §4 的排序/分歧问题已解决
- [ ] `quickjs-cli/tests/private_elements.rs`：整进程输出 + 退出码 + 栈帧列
- [ ] `Object.getOwnPropertySymbols` / `Reflect.ownKeys` / `JSON.stringify` 都不泄露私有键
- [ ] `cargo test` / `check.sh` / `clippy -D warnings` 全绿

M10b：
- [ ] module 测试的 harness 就位（或明确记 unsupported 并在 README 写明）
- [ ] fixture 重定向就位（同上）
- [ ] `MISSING_FEATURES` 注释记录 `import-defer`/`source-phase-imports` 为何不跳，附实测数字

M10c：
- [ ] `early_errors.rs` 表立起来，至少一类规则全绿
- [ ] 每批修复的差分结果记进 CHANGELOG

---

## 8. 风险

| 风险 | 影响 | 对策 |
|---|---|---|
| `JsSymbol` 加字段 → 抬 minor | 版本号又一次跳 minor | 可接受：0.x 下破坏性变更就该抬 minor；但**攒在同一个版本里**，别连跳两次 |
| 私有元素牵动 GC | 私有 symbol 作为属性键是否参与环检测 | 私有键就是普通 `Gc<JsSymbol>`，随对象一起被 trace；a1 就要有 GC 测试 |
| module harness 方案 A 失真 | 数字虚高 | 先用 5 条探针在参考上确认为"应通过"，再改；不通过就退方案 C |
| M10c 无止境 | 吃掉所有时间 | 按"类"分批，每批独立可停 |
| `language` 分母再次漂移 | 前后数字不可比 | test262 提交已 pin 在 baseline 首行；每次跑都打印提交号 |

---

## 9. 待拍板

1. **AOT 顺延**：原需求文档把 M10 写成 AOT+BJSON。本文件建议先做语言收尾（M10）、AOT 变
   M11。如果"能打出二进制"比"能跑现代库"更急，就该反过来——但那样 `qjsc` 产物会在
   `#priv` 上当场失败。
2. **`--memory-limit`/`--stack-size` 的归属**：建议并入 M12（性能与资源限制）。它们现在
   解析后响亮报错，是诚实的，只是指着一个已完成的里程碑。
3. **module harness 的三条路**（§3.1）：建议 A，退 C。
