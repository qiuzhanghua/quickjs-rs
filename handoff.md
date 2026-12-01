# handoff —— 换机器继续开发

写于 2026-12-01，2026-12-02 更新（replaceAll 那一轮）。这是一份**临时**交接文档，收尾时删掉。

---

## 一分钟状态

| 项 | 值 |
|---|---|
| 分支 | `main`，领先 `gh/main` **1 个提交**（`4ca89ea`；换机器前先 `git push`） |
| 本轮新增提交 | **`4ca89ea`**（`replaceAll`）；上一轮是 `4afa166` / `19563d5` / `70b6361` |
| 备份分支 | `backup-before-split`（拆分前的 `cda0c7a`，**仅本地**、不会 push；看过没问题就 `git branch -D`） |
| Rust 测试 | **733 通过** |
| test262 全量 | **15173 PASS / 2650 FAIL / 6073 SKIP**（23896 条，可运行 17823，85.1%） |
| 门禁 | `./scripts/check.sh` 全绿，23 个发布数字自校验通过 |
| 性能 | `dispatch:arith` 0.34× / `property:monomorphic` 0.28× / `array:indexed` 0.26×（NFR-2 2 已知未达标，非本轮引入） |
| 机器 | 本轮在 **Linux** 上测；上一轮的数字来自 macOS（差别见「测试环境」一节） |
| 备份分支清理 | `git worktree remove /tmp/base`（本轮为对比基线建的，别忘） |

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

# 4. test262（首次自动稀疏拉取到 /tmp/tc39-test262，约 23896 个文件）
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

## 本轮完成：`String.prototype.replaceAll` + 共用的 `GetSubstitution`

上一份交接写的是"下一步：replaceAll"。已经做完，**0/45 → 45/45**；`String/prototype/replace`
由 41/55 到 55/55。细节在 `CHANGELOG.md` 的「未发布」与 `docs/test262-status.md` §4.32，这里只记
**与原计划不同**的部分，因为那才是下一位需要知道的。

### 计划里说"不牵动引擎架构"，实际牵动了四处

| 缺陷 | 症状 | 位置 |
|---|---|---|
| 类的计算键方法 | `class C { [k](){} }` 让 `C` 变成 `undefined` | `compiler.rs` 类元素发射顺序 |
| 计算键方法的 `[[HomeObject]]` | `[k](){ super.m() }` 抛 null 的属性读 | `interp.rs` `DefineMethodComputed` |
| 尾位置的展开调用 | `return super.m(...a)` **编译期**报不支持 | `compiler.rs` `expr_if_tail_call` |
| `RegExp(pattern, flags)` 的 flags | `new RegExp(undefined, "g")` 丢掉 flags | `regexp.rs` 构造器 |

前两个是同一处相邻代码：`define_method_computed` 弹 `function, key, object`，而编译器先 `fclosure`
再 `Swap` 后求键，于是原型落到闭包下面——成员定义到了构造函数上、原型自己丢了。改成先求键再生成
闭包（这也是规范的求值顺序），并补上与 `define_method` 相同的 `set_home_object`。

第三个是优化与语法的冲突：`tail_call` 逐个从栈上取实参，而 `f(...xs)` 先建数组再 `apply`，
尾位置没有展开形式。判据放在 `expr_if_tail_call` 最前面（发指令之前）返回 `false`，退回普通调用。

最后一条顺着挖出 `RegExpAlloc` 用的是固定 `%RegExp.prototype%`（而非 `new.target.prototype`），
于是 `class RE extends RegExp` 的 `super()` 造的是普通 `RegExp`、子类覆写的 `@@replace` 永不执行
——`replaceAll` 最后两条用例的根因。已拆成 `allocate` + `initialise`。

### 三条规范细节（写错就丢几十条用例）

1. 步骤顺序：`RequireObjectCoercible` → `IsRegExp`+`g` 检查 → `GetMethod(@@replace)` → **之后**才
   `ToString(this)`/`ToString(searchValue)`/`ToString(replaceValue)`。原 `replace` 一上来就转接收者。
2. `$n` 指向不存在的组 → **字面文本**；`$<name>` 指向不存在的名字 → **空串**；模式完全没有命名组
   时 `$<` 才是两个字面字符。所以 `Substitution::names` 是 `Option`。
3. 一切按 **UTF-16 码元**：空模式在每个码元位置插入，`"🐱".replaceAll("", "-")` 长度 5；函数替换
   收到的 `position` 也是码元偏移。正则一侧原先是码点。

### 验收（都跑过，可复现）

```sh
./scripts/test262.sh String/prototype/replaceAll String/prototype/replace   # 45/45 与 55/55
cargo test -p quickjs-pure --test builtins -- replace_                     # 8 个新用例
./scripts/check.sh                                                          # 全绿，733 个 Rust 测试
```

---

## 测试环境：macOS → Linux，一条"回归"是这样变出来的

上一轮的数字在 macOS 上测；本轮在 Linux 上测。差别只有一处，但很值得记住：

`Array/S15.4_A1.1_T10` 在 Linux 上 **abort**（`memory allocation of 536870912 bytes failed`）。
它把下标 `2^i-2`（i=1..32）逐个存进数组，第 25 次要 512MiB 的稠密元素向量，而 test262 runner 给
每个进程 `ulimit -v 512MiB`。

**这不是本轮引入的**：用 `git worktree add /tmp/base f4c95f9` 在基线提交上跑同一测试，同样 abort。
入库基线里它是 PASS，因为 **macOS 不支持 `ulimit -v`**，而 runner 写的是
`ulimit -v N 2>/dev/null || true`——失败被吞掉，限制根本没生效。

根因是早已登记的表示层缺口（数组没有稀疏表示，`2^26` 以内一律稠密，见
`docs/test262-status.md` 末尾「仍然是缺口的」）。**换机器后第一次全量跑，出现几十条以内的差异，
先怀疑环境而不是改动。**

---

## 之后的有序待办

按**实测失败数**重排（`TEST262_OUTCOMES=/tmp/x.txt ./scripts/test262.sh` 后按三级目录分组；
数据是本轮 Linux 全量跑，`replaceAll` 已修完故不在表内）：

| # | 区域 | 失败 | 判断 |
|---|---|---|---|
| 1 | `RegExp/prototype/Symbol.{replace,split,match,matchAll}` + `String/prototype/{split,match,indexOf}` | 40+26+21+23 + 23+23+16 = **172** | 共享 `RegExpBuiltinExec`/`Symbol.species`/`lastIndex` 机制。**`replaceAll` 已把 `Symbol.replace` 的 `$` 展开与码元偏移修好**，剩下的多条是 `species` 与接收者校验 |
| 2 | `TypedArray/prototype/{subarray,set,slice,fill}` + `TypedArrayConstructors/internals` | 41+28+20+18 + 37+31+16 = **191** | 同一主题多面：整数索引 exotic 对象的 `[[DefineOwnProperty]]`/`[[Set]]`/`[[Delete]]`。**M8 收尾的正题** |
| 3 | `Error/prototype/stack` | 33 | **需决策，见下节** |
| 4 | `RegExp/prototype/unicodeSets`（`v` 模式） | 34 | 集合运算与语法边角；`\p{…}` 本身已 613/613 |
| 5 | `Array/prototype/{splice,sort,push}` | 31+29+17 = 77 | `RangeError: array-like length is too large`、排序的访问器语义，零散但都在一处 |
| 6 | `String/prototype/{toLocaleLowerCase,toLocaleUpperCase}` | 27+25 = 52 | 无 `Intl`，只能做无 locale 的默认路径 |
| 7 | `Function/prototype/{bind,toString}` | 23+20 | `bind` 的 `name`/`length` 与 `new.target`；`toString` 需保留源码文本（架构性） |

建议顺序：**TypedArray internals（M8 收尾）→ RegExp 协议方法（species/lastIndex 是共同根因）→
`Array` 的 `splice`/`sort`**。

---

## 需要你决策的一处

**`Error.prototype.stack` 该不该补。** 33 条 test262 全红，我们和参考都是 `typeof Error.prototype.stack === "undefined"`，但**实例上有自有 `stack` 属性**（两边一致，我们的还能打印栈帧）。

也就是说：test262 跟的是 error-stack 提案（prototype 上放一对访问器），**参考实现没有跟**。

- 补 → +31 条，但和"对齐参考实现"这条主线分叉；
- 不补 → 保持与参考一致，把这一栏记成"已知分歧"。

第 5 号（`Function.prototype.toString` 返回 `[native code]`）同理，但它 README 里已记为缺口，不是新决策。

---

## 会再咬人的八个坑（两轮实测）

1. **两个 bug 会互相抵消，测试照样绿。** `padStart` 的真实缺陷（填充串有损截断）被"期望值里的孤立代理也被词法器丢了"掩盖了整整几轮。修好字面量后它才露出来——**任何一个底层表示修正之后，都要重跑全量 test262，不能只跑改动区域**。
2. **快路径的"安全前提"要写成断言，否则会静默腐烂。** `fast_array_set` 假设"元素没有描述符"，但没有任何东西阻止 `Object.defineProperty` 造出一个；`array_store` 更用错了判据（要求"既不可写又不可配置"，而存储只需"不可写"）。加标记位 + 让慢路径兜底，比在每个调用点重复检查便宜。
3. **同一语义有两条实现路径时，只有一条会对。** 数字键 `a[0]=v` 走快路径（错），字符串键 `a["0"]=v` 走慢路径（对）。发现此类 bug 的最快办法是把同一个操作换个写法各跑一遍。
4. **别随手升 `serialize.rs` 的 `VERSION`。** `qjsc` 产物默认链接**已发布**的 `quickjs-pure`，读端可能是旧版；布局没变就升版本会让所有产物拒载。约束写在那个常量上方。
5. **参考实现不是无条件正确。** `RegExp.escape`（上轮）和这里的 `$` 展开都在个例上错过；判据是**规范 + V8**，参考只作差分信号。
6. **门禁“通过”不等于它执行过。** test262 runner 用 `ulimit -v 512MiB` 兜住失控分配，但 macOS 不支持 `ulimit -v`，而写法是 `ulimit -v N 2>/dev/null || true`——失败被吞掉，限制静默失效。于是同一提交在 macOS 上是 PASS、在 Linux 上是 abort（`Array/S15.4_A1.1_T10`）。**任何“设了上限”的代码，都要在被设置的地方断言它真的生效。**
7. **同一件事的两种写法会走两条路，而只有一条被测过。** 本轮 `class C { [k](){} }`（计算键）与`class C { m(){} }`（字面键）在编译器里只隔一个 `match` 分支，前者把原型弄丢、后者完全正常；`super.m(...a)` 尾位置（不支持）与 `super.m(a)` 尾位置（支持）同理。**改一处指令发射顺序时，把它的兄弟分支各跑一遍。**
8. **harness 自己会骗人。** 归一化一致性脚本第一版写成 `JSON.parse(<数组字面量>)`，报错信息（一串裸数字）看着像数据坏了。所以那个脚本**同时跑 node**：一个把数据编码错的 harness 会让坏引擎看起来是干净的。任何自称"全量一致"的脚本都该有这样一条自校验。

---

## 建议下一位调用的 skills

| skill | 什么时候 |
|---|---|
| `diagnosing-bugs` | 接手 TypedArray internals 时——那里是“多面同源”的典型，先建立诊断环再动手 |
| `code-review` | 本轮（`replaceAll` + 四个连带缺陷）尚未经人审；用 `code-review` 对 `f4c95f9..HEAD` 跑条款与规范两轴 |
| `retro` | 连续两轮出现“验证机制本身失效”（跳过表过期、`ulimit` 静默失败），值得复盘一次再排里程碑 |
| `handoff` | 若又要换手 |

---

## 一句话交接

`String.prototype.replaceAll` 已补全并 45/45，顺带把 `$` 展开抽成 `GetSubstitution` 供
`replace`/`replaceAll`/`RegExp.prototype[@@replace]` 共用（`String/prototype/replace` 55/55），
连带修掉类计算键、计算键的 `[[HomeObject]]`、尾位置展开调用、`RegExp` 构造器的 flags 与
`new.target` 原型共五个缺陷；全量 15173/17823（85.1%），本轮 +101 例、回归 0 例（唯一那条
`Array/S15.4_A1.1_T10` 是 macOS `ulimit` 失效留下的环境差异，基线提交上同样 abort）。下一步是
M8 收尾的 TypedArray 整数索引语义。
