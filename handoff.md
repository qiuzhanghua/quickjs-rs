# handoff —— 换机器继续开发

写于 2026-12-01。这是一份**临时**交接文档，收尾时删掉。

---

## 一分钟状态

| 项 | 值 |
|---|---|
| 分支 | `main`，领先 `gh/main` **13 个提交**（换机器前先 `git push`） |
| 本轮新增提交 | `4afa166` / `19563d5` / `70b6361`（见下节） |
| 备份分支 | `backup-before-split`（拆分前的 `cda0c7a`，**仅本地**、不会 push；看过没问题就 `git branch -D`） |
| Rust 测试 | **725 通过** |
| test262 全量 | **15072 PASS / 2750 FAIL / 6063 SKIP**（23886 条） |
| 门禁 | `./scripts/check.sh` 全绿，23 个发布数字自校验通过 |
| 性能 | `dispatch:arith` 0.34× / `property:monomorphic` 0.28× / `array:indexed` 0.26×（NFR-2 2 已知未达标，非本轮引入） |

---

## 换机器：五步跑起来

```sh
git clone <repo> && cd quickjs-rs

# 1. 构建 + 全量测试（约 3 分钟）
cargo build --workspace && cargo test --workspace

# 2. 门禁（clippy / fmt / NFR-6 / NFR-7 / lang-diff / realworld / bench / 数字自校验）
./scripts/check.sh

# 3. 参考实现（lang-diff 与 realworld 需要它，缺了会"响亮地跳过"）
./scripts/setup-oracle.sh

# 4. test262（首次自动稀疏拉取到 /tmp/tc39-test262，约 23888 个文件）
./scripts/test262.sh

# 5. Unicode 数据（**只有**要重新生成表时才需要，见下）
```

### 第 5 步的坑：UCD 分散在三个位置

两个生成器都要一个 UCD 目录，但**新机器上没有**（本轮用的是 `/private/tmp/ucdfull/ucd`，别指望它还在）。
文件分属三处，写成一个循环会踩 404 或"属性未定义"：

```sh
mkdir -p ~/ucd && cd ~/ucd
ucd=https://www.unicode.org/Public/17.0.0/ucd
emo=https://www.unicode.org/Public/17.0.0/emoji

# ① ucd/ 根目录
for f in UnicodeData.txt Scripts.txt ScriptExtensions.txt DerivedCoreProperties.txt \
         PropList.txt PropertyAliases.txt PropertyValueAliases.txt \
         DerivedNormalizationProps.txt; do
    curl -sSO "$ucd/$f"
done
# ② emoji-data.txt 在 ucd/emoji/，两个 sequence 文件在 emoji/ —— 都不在 ucd/ 根
curl -sS -O "$ucd/emoji/emoji-data.txt"
curl -sSO "$emo/emoji-sequences.txt"
curl -sSO "$emo/emoji-zwj-sequences.txt"
# ③ Bidi_Mirrored 只在 ucd/extracted/，少了它整份表会生成成空的
mkdir -p extracted && curl -sS -o extracted/DerivedBinaryProperties.txt \
    "$ucd/extracted/DerivedBinaryProperties.txt"
```

漏掉 ③ 的失败信息是 `the grammar lists properties the UCD data does not define:
['Bidi_Mirrored']` —— 因为那个 `load_property_file` 有 `os.path.exists` 守卫，缺文件不会当场报错，
只在最后的一致性检查里炸。看到这条就直接补 ③。

验证 UCD 版本没漂（**两份表都应逐字节复现**）：

```sh
# 归一化表
python3 scripts/gen-normalize-tables.py ~/ucd > /tmp/n.rs
cp /tmp/n.rs /tmp/n.fmt && rustfmt --edition 2024 /tmp/n.fmt
diff crates/quickjs-pure/src/normalize_tables.rs /tmp/n.fmt

# 正则属性表
python3 scripts/gen-unicode-tables.py ~/ucd > /tmp/u.rs
cp /tmp/u.rs /tmp/u.fmt && rustfmt --edition 2024 /tmp/u.fmt
diff crates/quickjs-regexp/src/unicode_tables.rs /tmp/u.fmt
```

**生成器不输出 rustfmt 格式**，所以必须先过一遍 `rustfmt` 再 diff：裸 diff 只会看到长行折行，
看起来像表变了。本轮用全新下载的 17.0.0 UCD 验证过：两份表**均为零差异**。

`gen-unicode-tables.py` 的 stderr 会打印 `gc=38 script=175 scx=99 binary=53 strings=6`，
数字对得上就说明数据齐了。

---

## 这轮做完的三件事

| 提交 | 内容 |
|---|---|
| `4afa166` | `String.prototype.{normalize,isWellFormed,toWellFormed}` + 表生成器 + 官方一致性脚本 |
| `19563d5` | `padStart`/`padEnd` 四个缺陷 |
| `70b6361` | 数组元素描述符被稠密存储快路径绕过 |

细节都写在提交信息与 `CHANGELOG.md` 的「未发布」里，不在此复述。

**额外验收命令**（不进 `check.sh`，因为数据来自仓库外）：

```sh
./scripts/normalize-conformance.py     # 400680 条断言，含 node/ICU harness 自校验
```

---

## 下一步：`String.prototype.replaceAll`

### 为什么是它

实测数据（`awk '$1=="FAIL"{print $2}' out.txt` 分组，来源 `/tmp/full2.txt` 的等价重跑）：

- `test/built-ins/String/prototype/replaceAll`：**0/45 通过，45 条全红**
- 根因单一且已核实：`typeof String.prototype.replaceAll === "undefined"`，而参考实现是 `"function"`

一个方法、一个提交、45 条用例，且不牵动引擎架构。是本轮能做的最干净的一步。

### 规范（§22.1.3.19）

按顺序：

1. `RequireObjectCoercible(this)` → `ToString(this)`
2. `IsRegExp(searchValue)` 为真且其 `flags` 不含 `g` → **TypeError**（这是 `replaceAll` 区别于 `replace` 的唯一语义）
3. `searchValue` 为 `RegExp` → 走 `RegExp.prototype[Symbol.replace]`
4. 否则 `ToString(searchValue)`，替换**全部**出现
5. `replaceValue` 可调用 → 每次匹配调用一次；否则 `ToString` 后做 `$` 展开

### 现成可复用的三块

- `fn replace` / `fn symbol_dispatch`（`crates/quickjs-pure/src/builtins/string.rs`）——`@@replace` 分派已经在，注册表里加一行 `("replaceAll", 2, replace_all)` 即可。
- `fn substitute`（`crates/quickjs-pure/src/builtins/regexp.rs:646`）——完整的 `$&`/`$1`/`$<name>`/`` $` ``/`$'`/`$$` 展开。
- 接收者与替换值请用 `wtf8_of` / `checked_to_wtf8`，**不要**用 `text_of`——它是有损的。本轮的教训之一。

### 顺带必须修的：`replace` 的 `$` 展开是残的

只有 `$&` 被处理，其余原样输出。参考实现不对：

```
"a".replace("a", "[$$]")    → 参考 "[$]"      我们 "[$$]"
"abc".replace("b", "[$`]")  → 参考 "a[a]c"    我们 "a[$`]c"
"abc".replace("b", "[$']")  → 参考 "a[c]c"    我们 "a[$']c"
```

所以正确做法不是给 `replaceAll` 抄一份 `.replace("$&", …)`，而是把 `substitute` 的 `$` 展开抽成一个供两者共用的 `GetSubstitution`（无捕获组时 `$1` 原样保留，与参考一致）。这条修完 `String/prototype/replace` 的若干用例也会跟着绿。

### 验收

```sh
./scripts/test262.sh String/prototype/replaceAll   # 0/45 → 目标 ≥40/45
cargo test -p quickjs-pure --test builtins -- replace_all
```

残差预计来自 `RegExp/prototype/Symbol.replace`（现 **27/70**，43 条红）——`replaceAll` 的第 3 步会走进去。不要在同一个提交里顺手改 `Symbol.replace`，那是下一块。

要加的 Rust 测试：空模式 `"abc".replaceAll("", "-") === "-a-b-c-"`、无 `g` 的正则抛 TypeError、`$` 四种展开、可调用替换值的调用次数。

---

## 之后的有序待办

按**实测失败数**排（数据来自这一轮的全量 run，重跑用 `TEST262_OUTCOMES=/tmp/x.txt ./scripts/test262.sh` 后 `awk` 分组）：

| # | 区域 | 失败 | 判断 |
|---|---|---|---|
| 1 | `TypedArrayConstructors/internals`（`DefineOwnProperty` 37 / `Set` 31 / `Delete` 16） | ~84 | 整数索引 exotic 对象的 `[[DefineOwnProperty]]`/`[[Set]]`/`[[Delete]]` 语义，一个主题多面。**M8 收尾的正题** |
| 2 | `RegExp/prototype/Symbol.{replace,split,match,matchAll}` | 43+26+21+23 = 113 | 共享 `RegExpBuiltinExec`/`species`/`lastIndex` 机制，慢工 |
| 3 | `Error/prototype/stack` | 33 | **需决策，见下节** |
| 4 | `RegExp/prototype/unicodeSets`（`v` 模式） | 34 | 集合运算边角；`\p{…}` 本身已 613/613 |
| 5 | `Function/prototype/toString` | 31 | 需要保留源码文本，README 已列为已知缺口，架构性改动 |
| 6 | `Array/prototype/{splice,sort,push}` | 31+29+17 | 边角（`RangeError: array-like length is too large` 等），零散 |
| 7 | `String/prototype/{toLocaleLowerCase,toLocaleUpperCase}` | 27+25 | 无 `Intl`，只能做无 locale 的默认路径 |
| 8 | `TypedArray` 各 prototype 方法（`subarray` 41 / `set` 28 / `slice` 20 / `fill` 18） | ~107 | 多与 #1 同源，先修 #1 再看 |

建议顺序：**replaceAll（1 天）→ TypedArray internals（M8 收尾）→ RegExp 协议方法**。

---

## 需要你决策的一处

**`Error.prototype.stack` 该不该补。** 33 条 test262 全红，我们和参考都是 `typeof Error.prototype.stack === "undefined"`，但**实例上有自有 `stack` 属性**（两边一致，我们的还能打印栈帧）。

也就是说：test262 跟的是 error-stack 提案（prototype 上放一对访问器），**参考实现没有跟**。

- 补 → +31 条，但和"对齐参考实现"这条主线分叉；
- 不补 → 保持与参考一致，把这一栏记成"已知分歧"。

第 5 号（`Function.prototype.toString` 返回 `[native code]`）同理，但它 README 里已记为缺口，不是新决策。

---

## 会再咬人的六个坑（本轮实测）

1. **两个 bug 会互相抵消，测试照样绿。** `padStart` 的真实缺陷（填充串有损截断）被"期望值里的孤立代理也被词法器丢了"掩盖了整整几轮。修好字面量后它才露出来——**任何一个底层表示修正之后，都要重跑全量 test262，不能只跑改动区域**。
2. **快路径的"安全前提"要写成断言，否则会静默腐烂。** `fast_array_set` 假设"元素没有描述符"，但没有任何东西阻止 `Object.defineProperty` 造出一个；`array_store` 更用错了判据（要求"既不可写又不可配置"，而存储只需"不可写"）。加标记位 + 让慢路径兜底，比在每个调用点重复检查便宜。
3. **同一语义有两条实现路径时，只有一条会对。** 数字键 `a[0]=v` 走快路径（错），字符串键 `a["0"]=v` 走慢路径（对）。发现此类 bug 的最快办法是把同一个操作换个写法各跑一遍。
4. **别随手升 `serialize.rs` 的 `VERSION`。** `qjsc` 产物默认链接**已发布**的 `quickjs-pure`，读端可能是旧版；布局没变就升版本会让所有产物拒载。约束写在那个常量上方。
5. **参考实现不是无条件正确。** `RegExp.escape`（上轮）和这里的 `$` 展开都在个例上错过；判据是**规范 + V8**，参考只作差分信号。
6. **harness 自己会骗人。** 归一化一致性脚本第一版写成 `JSON.parse(<数组字面量>)`，报错信息（一串裸数字）看着像数据坏了。所以那个脚本**同时跑 node**：一个把数据编码错的 harness 会让坏引擎看起来是干净的。任何自称"全量一致"的脚本都该有这样一条自校验。

---

## 建议下一位调用的 skills

| skill | 什么时候 |
|---|---|
| `diagnosing-bugs` | 接手 #1 TypedArray internals 时——那里是"多面同源"的典型，先建立诊断环再动手 |
| `tdd` | `replaceAll` 与 `$` 展开这种边界密集的改动，先写失败用例 |
| `code-review` | 本轮三个提交尚未经人审；用 `code-review` 对 `bac5090..HEAD` 跑一遍条款与规范两轴 |
| `retro` | 本轮暴露了"快路径安全前提"这一类系统性风险，值得做一次复盘再排后续里程碑 |
| `handoff` | 若明天结束时又要换手 |

---

## 一句话交接

`normalize` 与两个 well-formedness 方法已经和 Unicode 官方 400680 条断言逐条对齐，三种形式的历史遗留缺陷（字面量代理、pad 截断、数组描述符）连带修完；下一步是 `String.prototype.replaceAll`（0/45，单一根因，顺带把 `$` 展开抽成共用实现），再之后是 M8 收尾的 TypedArray 整数索引语义。
