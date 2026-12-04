# Handoff

交接文档。读完这一页应当能直接接着做，不需要翻会话记录。

- 仓库：`/home/q/space/research/quickjs-rs`
- 分支：`main`，直接提交，不走 PR
- HEAD：v0.16.8（批次 A/B/C 都已落地）
- 最新 tag：`v0.16.6`（v0.16.2–v0.16.6 五个 tag **本地已打、尚未 push**）
- 工作树：干净

---

## 1. 项目与本轮目标

纯 Rust 重写的 QuickJS。工作区六个 crate，主 crate 是 `crates/quickjs-pure`（lib 名 `quickjs`）。

本轮的目标一直是同一句话：**按失败签名聚类持续修 test262 失败用例**，每轮修完 → 全量实测 →
`./scripts/check.sh` → CHANGELOG + 版本号 → 发布。用户明确说过"不用问，继续做"。

## 2. 当前数字（已实测，非估算）

```
test262  17591/18357 runnable pass (95.8%), 766 fail, 5539 unsupported of 23896 total
```

本轮起点是 v0.16.3 的 `17284/18357 (94.2%)`，**累计 +307 / −0**。
其中 `17406 → 17472`（+66）是批次 A、`17472 → 17530`（+58）是批次 B、
`17530 → 17591`（+61）是批次 C，排期与根因见 `docs/plan-next.md` §0。

逐版本（每一条都能用 `scripts/test262-diff.py` 复算）：

| 版本 | test262 | 逐用例 | 内容 |
|---|---|---|---|
| v0.16.3 | 17284 (94.2%) | +51 / −0 | `Object.freeze` 走 `SetIntegrityLevel`；`%ThrowTypeError%` |
| v0.16.4 | 17343 (94.5%) | +59 / −0 | `Set` 七个 set-like 方法；`Iterator` helper 关闭规则 |
| v0.16.5 | 17399 (94.8%) | +56 / −0 | `v` 模式早期错误；`RegExp.prototype` 十个访问器 |
| v0.16.6 | 17406 (94.8%) | +7 / −0 | `Array` 三处顺序错误 |
| 批次 A | 17472 (95.2%) | +66 / −0 | Proxy `null` trap、Map/Set 交叉槽、`trim` 空白集、`@@hasInstance`、`@@toStringTag` |
| v0.16.7（批次 B） | 17530 (95.5%) | +58 / −0 | 代理的九个内部方法「穿透」到 target 时走内部方法而非属性表 |
| v0.16.8（批次 C） | 17591 (95.8%) | +61 / −0 | 生成器每函数一个 `prototype`、`%AsyncIteratorPrototype%`、异步生成器的 reject/队列/`PromiseResolve`、形参里的 `yield`/`await` |

（v0.16.4 的 +59 = `Set` 的 +31 + `Iterator` 的 +28。）

## 3. 下一块的优先级（按实测失败数排序）

> **这一节的数据已过时一层**：真正的排期在 [`docs/plan-next.md`](docs/plan-next.md)，
> 那一份把下面这些目录级数字**下钻到了根因**（每个根因都跑过探针，不是猜的）。
> 保留这张表是因为「哪个目录最差」仍然成立，但它不能直接当待办用 —— 46 条
> `Object/prototype` 里有 15 条其实是同一个 `@@toStringTag` 根因，另外 8 条是 `__proto__` 的
> `SetImmutablePrototype`。

```
  61  built-ins/TypedArray/prototype      1335/1396 (95.6%)
  52  built-ins/String/prototype           1017/1069 (95.1%)
  46  built-ins/Object/prototype            202/248 (81.5%)   ← 通过率最低
  42  built-ins/Array/prototype
  25  built-ins/Date/prototype
  24  built-ins/Function/prototype
  21  built-ins/Iterator/prototype
  20  built-ins/DataView/prototype
  20  built-ins/JSON/stringify
  17  built-ins/Map/prototype
  16  built-ins/AsyncDisposableStack/prototype
  16  built-ins/Set/prototype
  14  built-ins/RegExp/named-groups
  13  built-ins/Iterator/zip
```

按"通过率最差 × 数量"看，**`Object/prototype` 值得先做**（81.5% 是这批里最低的）；
`TypedArray/prototype` 数量最大但只剩 4.4% 的尾巴，通常是分散的边角。

## 4. 方法：本轮真正有效的两件事

### 4.1 按失败签名聚类，而不是按目录修

最好的例子是 `Set` 的七个方法：31 条失败的签名看着毫不相干（"should not call `keys`"、
结果顺序不对、"`has` 不该被调用"），其实是同一个结构的两个侧面。按目录逐个法子看会
看成 31 个独立的 bug。

同样的模式重复出现了四次：

- `own_keys()` 只返回字符串键 → `freeze`/`seal`/`isFrozen`/`isSealed` **四个函数**同时错
- `%ThrowTypeError%` 没有唯一入口 → 13 条用例全靠那一行 `arguments.callee`
- `GetSetRecord` 不校验 `size` → 七个方法各挂一条 `size-is-a-number`
- `padded_elements` 读密集向量 → `reverse`/`splice`/`sort` 一起错

### 4.2 用 oracle 穷举差分，不要猜规范

`oracle/quickjs-master/qjs` 是参考实现。写到 `.tmp/probe.js`，两个引擎各跑一遍，`diff`。

本轮靠这个确定了三件靠读规范容易搞错的事：

1. **`v` 模式的保留标点集合**——穷举 `[XX]` 对全部标点，
   确认是 `! % * + , . : ; < = > ? @ \` ~ # $ ^`，**不含** `&`/`-`/`_`。
   还发现 `[^^]` 是合法的那是因为它是「取反 + 一个 `^`」，真正的探针是 `[a^^]`。
2. **`Iterator` 关闭的调用次数**——`mapper-throws` 要 `returnCalls === 1`，
   `completed-after-abrupt-completion` 要 `retCalls === 0`。
3. **`source` 的转义规则**——只转义 `/`、`\n`、`\r` 三个，其余原样（含非 ASCII）。

## 5. 踩过的坑（下次别再踩）

### 5.1 规范里方向相反的两条规则

这是本轮唯一两处我**第一次都写错了**的地方，两次都是"以为一条规则"：

**`Iterator` 的关闭**：

- 第一版把回调抛错和源 `next` 抛错都当"已完成"→ 6 条回归
- 第二版都转发 → 另一批失败
- 最终：`step_source`（源抛错时置 `DONE`）与 `helper_next`（回调抛错时调 `close_helper`）
  **互斥分工**

**`Iterator` 的计数参数**（`take`/`drop`/`chunks`/`windows`）：

| 输入 | `ToIntegerOrInfinity` | 规范要求 |
|---|---|---|
| `NaN` | `0`（接受） | **`RangeError`** |
| `undefined` | `NaN`→`0`（接受） | **`RangeError`** |
| `Infinity` | `+∞` | **接受**（无上限） |

三处都不对。`is_nan()` 要单独判，上界只对**有限**值生效。

### 5.2 `close_helper` 自己会置 `DONE`

调用它之前先置 `DONE = true`，它就立刻短路返回，源永远收不到 `return`。
`mapper-throws` 因此答 0 次而不是 1 次。

### 5.3 clippy 会拦下测试跑通后的代码

`check.sh` 是 `-D warnings`。本轮被拦两次：

- `let _ = write_hidden(...)` → `clippy::let_unit_value`
- `interp.new_native(&format!(...))` → `clippy::needless_borrows_for_generic_args`

### 5.4 发版门禁 `check-versions.py`

`crates/quickjs-capi/Cargo.toml` 里的 path 依赖曾经停在 `0.16.1`，而 `^0.16.1` 被已发布的
`0.16.2` 满足 → tarball 用旧 pure 编译 → 报 `no field named descriptor_fields`。
现在 `check.sh` 里有 `scripts/check-versions.py` 专门拦这个。

## 6. 常用命令

```bash
# 单目录
./target/release/test262 --root /tmp/tc39-test262 \
  --dir test/built-ins/Object/prototype --show-failures 3

# 只要失败清单
./target/release/test262 --root /tmp/tc39-test262 \
  --dir test/built-ins/X --show-failures 0 --outcomes /tmp/o.txt
grep FAIL /tmp/o.txt

# 全量（约 10 分钟）→ 差分
cargo build --release --offline -q -p quickjs-conformance --bin test262
TEST262_OUTCOMES=/tmp/full.txt ./scripts/test262.sh
python3 scripts/test262-diff.py /tmp/full.txt

# 门禁
./scripts/check.sh          # fmt + clippy + tests + 6 个门禁，必须 exit 0

# 发布（顺序：gc, parse, regexp, compile, pure, capi）
./scripts/publish.sh --upload
```

`/tmp/tc39-test262` 是 test262 checkout。若不存在需要重新 clone。

## 7. 提交约定（照做即可）

1. 改代码 → `cargo fmt --all`
2. 全量 test262 → `scripts/test262-diff.py` 确认 **−0 回归**（有回归先修，不要带着发）
3. `./scripts/check.sh` → exit 0
4. 更新四份文档，数字**必须来自实测**：
   - `docs/test262-baseline.txt.gz` ← `gzip -c /tmp/full.txt`
   - `docs/test262-status.md` §2 表格（通过数/失败数）+ 新增一节 §4.NN
   - `README.md` 顶部加一条 bullet，上一条降级为「上一版」
   - `CHANGELOG.md` 新增版本条目
5. `Cargo.toml` + `crates/quickjs-capi/Cargo.toml` 一起升版本（`check-versions.py` 会验）
6. 再跑一次 `check.sh`（`verify-claims.py` 会核对 README 里的 26 个数字）
7. `git commit` → `git tag vX.Y.Z` → `./scripts/publish.sh --upload`
8. 六个 crate 全部 `Published` 才算完；用 crates.io API 复核 `max_version`

**注意**：`verify-claims.py` 会把 README 里发布的所有数字和实测对账。写文档时不要四舍五入
或凭记忆填。

## 8. 待办

- [x] ~~push 五个 tag 和 5 个 commit 到 `gh`~~ —— **已完成**：`git ls-remote --tags gh 'v0.16*'`
  能看到 `v0.16.2`–`v0.16.6`，crates.io 上三个 crate 的 `max_version` 都是 `0.16.6`
- [x] ~~下一块：`Object/prototype` 或 `TypedArray/prototype`~~ —— **已定排期**，见
  [`docs/plan-next.md`](docs/plan-next.md)：五个局部根因（Proxy `null` trap、Map/Set 交叉
  内部槽、`@@toStringTag`、`Function.prototype[@@hasInstance]`、`trim` 空白集合）合成批次 A，
  约 62 条，每个根因都有探针证据
- [ ] 未跟踪的 `.tmp/` 探针目录已在提交前删除；需要时重建
- [ ] 根 `handoff.md` 与 `docs/handoff.md` 两份并存，后者已标为历史指针

## 9. 已知遗留

`docs/test262-status.md` §4 的编号是沿用历史追加的，§4.45–§4.50 排在一起而 §4.1–§4.44
在文件前部（中间被 §5–§8 隔开）。这是文件既有的结构问题，不影响内容，暂未整理。
