# M15 计划：C ABI 兼容层

> 状态：计划（未开工）。本文所有数字都是**实测**的，命令附在各节里，可复现。
> 前置阅读：[`requirements.md`](requirements.md) FR-13、[`m11-plan.md`](m11-plan.md) §5（BJSON 为什么划归 M15）。

## 0. 一句话结论

M15 的验收面比需求文档写的**小得多**（3 个 C 文件、30 个外部符号，不是 233 个），
但它**不是一层翻译胶水**：C 头文件里有一半的"函数"是 `static inline`，它们在**调用方**
被编译，直接对 `JSValue` 做位运算、直接对 `object_ptr - 4` 上的 `ref_count` 做 `--`
和 `++`。所以 ABI 不能在边界"转换"，必须**位兼容**。真正的工作量在这里，不在符号个数。

另外有三个**引擎侧前置**在 M15 里躲不开：

| 前置 | 状态 | 谁需要它 |
|---|---|---|
| host-class（opaque / finalizer / exotic / 类 ID） | ✅ **S1 已补**（`ObjectKind::HostClass` + `Context::register_class` 一族，见 §5） | `point.c` 的全部功能 |
| 原生模块加载（`dlopen` 一个 `.so`） | **不存在**（`fib.so` 被当源码读，报 `SyntaxError: ... not valid UTF-8`） | 三个验收文件全部 |
| resizable `ArrayBuffer` | **不存在**（`maxByteLength` 是 `undefined`） | `tests/test_bjson.js` |

## 1. 验收面：实测 3 个文件、30 个符号

需求文档写「233 个符号」。233 是**头文件里看起来像函数声明的行数**，不是要导出的个数。
按参考实现实际的动态符号表与验收文件的未定义符号来数：

```sh
cd oracle/quickjs-master
nm -D --defined-only qjs | awk '$2=="T"{print $3}' | grep -E '^(JS_|__JS_FreeValue)' | sort -u | wc -l
# 211   （209 个 JS_* + __JS_FreeValue + __JS_FreeValueRT）
```

`examples/` 下只有两个 `.c`（`fib.c`、`point.c`），加上 `tests/bjson.c`，一共三个。
它们编成 `.o` 后的全部未定义外部符号：

```sh
for f in examples/*.c tests/bjson.c; do gcc -c -I. -o /tmp/$(basename $f .c).o $f; done
nm -u /tmp/*.o | grep -oE '\b(JS_[A-Za-z0-9_]+|__JS_[A-Za-z0-9_]+|js_[a-z_]+)' | sort -u | wc -l
# 30
```

| # | 符号 | 被谁用 | 用途 |
|---|---|---|---|
| 1 | `JS_NewClassID` | point | 分配类 ID |
| 2 | `JS_NewClass` | point | 注册类（含 finalizer） |
| 3 | `JS_GetOpaque` | point | 从 `JSValue` 取 `void*` |
| 4 | `JS_GetOpaque2` | point | 带类型检查的取法（失败抛 TypeError） |
| 5 | `JS_SetOpaque` | point | 挂 `void*` |
| 6 | `JS_SetClassProto` | point | 安装类原型 |
| 7 | `JS_NewObjectProtoClass` | point | 按原型+类创建对象 |
| 8 | `JS_SetConstructor` | point | `proto.constructor` |
| 9 | `JS_SetPropertyFunctionList` | point / bjson | 静态函数表 → 属性 |
| 10 | `JS_NewCFunction2` | fib / bjson | 造 C 函数对象 |
| 11 | `JS_NewObject` | fib / bjson | 造普通对象 |
| 12 | `JS_NewCModule` | fib / bjson | 造 C 模块 |
| 13 | `JS_AddModuleExport` | fib / bjson | 声明导出名 |
| 14 | `JS_AddModuleExportList` | bjson | 批量声明 |
| 15 | `JS_SetModuleExport` | fib / bjson | 绑定导出值 |
| 16 | `JS_SetModuleExportList` | bjson | 批量绑定 |
| 17 | `JS_GetRuntime` | bjson（经 `js_free` 内联） | ctx → rt |
| 18 | `JS_GetPropertyStr` | bjson | 读属性 |
| 19 | `JS_ToBool` | bjson | 转布尔 |
| 20 | `JS_ToIndex` | bjson | 转 `ToIndex` |
| 21 | `JS_ToInt32` | point | 转 int32 |
| 22 | `__JS_FreeValue` | 三者（经 `JS_FreeValue` 内联） | 引用计数归零时真正释放 |
| 23 | `js_free_rt` | bjson | 释放 `JS_WriteObject` 的缓冲 |
| 24 | `js_free` | bjson | 同上（宏 → `js_free_rt`） |
| 25 | `js_mallocz` | bjson | 造模块对象 |
| 26 | `JS_GetArrayBuffer` | bjson | 取 ArrayBuffer 字节指针 |
| 27 | `JS_NewArrayBufferCopy` | bjson | 用字节造 ArrayBuffer |
| 28 | `JS_ThrowRangeError` | bjson | 抛 RangeError |
| 29 | `JS_WriteObject` | bjson | 值序列化 |
| 30 | `JS_ReadObject` | bjson | 值反序列化 |

三份 JS 驱动：`examples/test_fib.js`、`examples/test_point.js`、`tests/test_bjson.js`。
参考实现上的基线（`./scripts/m15-capi.sh --baseline` 复现，逐字节记录）：

```sh
./qjs -m examples/test_fib.js    # Hello World / fib(10)= 55
./qjs -m examples/test_point.js  # 无输出，exit 0
./qjs -m tests/test_bjson.js     # 无输出，exit 0
```

模块的编译方式（**不要**用 `make tests/bjson.so`，理由见 §6 的坑）：

```sh
gcc -c -fPIC -O2 -DJS_SHARED_LIBRARY -Ioracle/quickjs-master -o bjson.pic.o tests/bjson.c
gcc -shared -o bjson.so bjson.pic.o     # 注意：不带 -lquickjs
```

`-DJS_SHARED_LIBRARY` 决定 `JS_INIT_MODULE` 展开成哪一个入口名：

```c
#ifdef JS_SHARED_LIBRARY
#define JS_INIT_MODULE js_init_module          /* 固定名字，加载器 dlsym 它 */
#else
#define JS_INIT_MODULE js_init_module_bjson    /* 静态链接进 qjs 时用的名字 */
#endif
```

`test_point.js` 是这批里**最有信息量**的一个：它写 `class ColorPoint extends Point`，
`super(x, y)`、`pt.x` 走 setter（magic）、`pt.norm()` 走 C 函数。也就是说 M15 的验收
顺带把「C 构造器能被 JS 类继承」这条链路钉住了——那是 host-class 能不能真用的判据。

## 2. ABI 事实表（实测）

`quickjs.h` 在 x86-64 Linux 上走 **NaN boxing** 分支（`JS_NAN_BOX_TAG_SHIFT 47`），
不是 tag+union。下面的值由 `gcc` 直接问出来（`/tmp/abi.c`，代码见附录 A）：

| 事实 | 值 | 为什么重要 |
|---|---|---|
| `sizeof(JSValue)` | **8** | 是 `uint64_t`，不是 16 字节结构体 |
| tag 位置 | `(int64_t)v >> 47` | 高位 17 位是 tag，低位 47 位是载荷 |
| `JS_UNDEFINED` | `0x0001_8000_0000_0000` | C 侧编译期常量，我们不参与构造 |
| `JS_NULL` | `0x0001_0000_0000_0000` | 同上 |
| `JS_EXCEPTION` | `0x0003_0000_0000_0000` | 同上 |
| `JS_NewInt32(42)` | `0x0000_0000_0000_002a` | int 就是裸 47 位 |
| `JS_NewFloat64(1.5)` | `0xbffc_0000_0000_0000` | `bits - JS_FLOAT64_ADDEND`（见下） |
| `JS_NAN` | `0x7ffc_0000_0000_0000` | |
| `JS_FLOAT64_ADDEND` | `0x7ffc_0000_0000_0000` | `0x7ff8… + (8 << 47)`；解码 = `bits + ADDEND` |
| `JS_TAG_OBJECT` / `INT` / `FLOAT64` | `-1` / `0` / `8` | 负 tag = 有引用计数 |
| `sizeof(JSCFunctionListEntry)` | **32** | 静态初始化表，字段偏移必须逐字节对上 |
| 　`name` / `prop_flags` / `def_type` / `magic` / `u` | `0` / `8` / `9` / `10` / `16` | |
| `sizeof(JSClassDef)` | **40** | |
| 　`class_name` / `finalizer` / `gc_mark` / `call` / `exotic` | `0` / `8` / `16` / `24` / `32` | |
| `sizeof(JSPropertyDescriptor)` | **32** | |
| `sizeof(JSRefCountHeader)` | **4** | `ref_count` 在 `ptr - 4` |
| `JSMallocBlockHeader` 大小 / `user_data` 偏移 | 8 / 8 | `ref_count` 在块内偏移 **4** |

### 2.1 头文件里一半的"函数"根本不导出

`quickjs.h` 里 `JS_*` 形态的 token 有 316 个，其中 119 个是 `#define` 常量或
`static inline` / `static js_force_inline` 函数体。它们**在调用方的 TU 里内联展开**，
所以我们这边没有符号可以"实现"——只能保证位兼容。验收文件用到的 39 个 token 里，
这种情况有 13 个：

```
JS_CFUNC_constructor JS_CFUNC_DEF JS_CGETSET_MAGIC_DEF JS_EXCEPTION JS_FreeValue
JS_INIT_MODULE JS_IsException JS_NewFloat64 JS_NewInt32
JS_READ_OBJ_REFERENCE JS_SHARED_LIBRARY JS_UNDEFINED JS_WRITE_OBJ_REFERENCE
```

其中 `JS_FreeValue` 决定了一切：

```c
static inline void JS_FreeValue(JSContext *ctx, JSValue v) {
    if (JS_VALUE_HAS_REF_COUNT(v)) {          /* tag < 0 */
        JSRefCountHeader *p = __js_rc(JS_VALUE_GET_PTR(v));   /* (uint32_t*)ptr - 1 */
        if (--p->ref_count <= 0) __JS_FreeValue(ctx, v);
    }
}
```

`JS_DupValue` 同理由内联直接 `p->ref_count++`。**这两条把 ABI 钉死了**：
任何带引用计数的 `JSValue`，其载荷必须是"前面 4 字节是可写的 `int ref_count`"的指针。
句柄表（把 `JSValue` 当索引）会在第一条 `JS_DupValue` 上直接段错误。

## 3. 三个设计决策

### D1：`JSValue` 按 NaN boxing 位兼容，不做边界转换

引擎内部的 `Value` 是 16 字节 enum；CAP I 暴露的是 8 字节 NaN boxing。两者之间**必须**
是无损映射，但**不能**在每次跨界时"转换"——因为内联函数已经在 C 侧直接读写了。

编码/解码全部是整数运算，没有 `unsafe`：

```
encode(Int(n))    -> (n as u64) & 0x7fff_ffff_ffff
encode(Float(d))  -> d.to_bits().wrapping_sub(ADDEND)   // NaN 归一化为 JS_NAN
encode(Undefined) -> 3 << 47      encode(Null)  -> 2 << 47
encode(Object(o)) -> ((ptr as u64) & 0x7fff_ffff_ffff) | ((-1i64 as u64) << 47)

decode(bits)      -> tag = (bits as i64) >> 47
                     if (tag as u32).wrapping_add(8) >= 16 { Float(f64::from_bits(bits + ADDEND)) }
                     else match tag { 0 => Int, 3 => Undefined, ... -1 => Object(ptr) }
```

**平台约束**：47 位载荷意味着指针必须落在低 47 位。我们给出的对象指针来自 `Vec`/`Box`
分配，不满足时可回退分配。这个不变量要写成断言（`assert!(ptr < 1<<47)`），
而不是假设它成立。

**为什么不选 tag+union**：那是 8 字节指针平台之外的分支（32 位、或指针超 47 位）。
参考实现的头文件按平台切换，而我们的验收平台是 x86-64，选 NaN boxing 就够；
要支持 `JS_PTR64` 非 NaN 的平台，`encode`/`decode` 是同一个函数里的另一个 `cfg` 分支，不影响架构。

### D2：自建 magic-header 分配器，`ref_count` 落在 `ptr - 4`

因为内联的 `JS_DupValue`/`JS_FreeValue` 直接读写 `ptr - 4`，凡是带引用计数的载荷
（object / string / symbol / bigint）都必须由我们自己的分配器给出，布局照抄上游：

```
块: [0..4) 我们的元数据（kind + 长度）   [4..8) ref_count (int32)   [8..) payload
```

于是 `__js_rc(payload) == block + 4`，`--p->ref_count` 正好命中 `ref_count`。
`js_mallocz` / `js_free` / `js_free_rt` 用同一个分配器，因为 bjson 会
`js_free(ctx, buf)` 释放 `JS_WriteObject` 给的缓冲——两条路径必须是同一个堆。

`__JS_FreeValue` 是唯一"计数归零时被 C 侧回调"的入口：它把 payload 解码成
`Value` 并丢弃（`Rc`/GC 语义照旧）。这正好是 NFR-4「确定性释放」的接缝，
也是 `point.c` 的 finalizer 被调用的时刻。

### D3：crate 归属——三个候选，推荐第二个

| 方案 | 好处 | 问题 |
|---|---|---|
| A. 全部塞进 `quickjs-pure/src/capi.rs` | `check-unsafe.sh` 的白名单里**已经**有 `crates/quickjs-pure/src/capi.rs`（且文件不存在，是上一轮预留的槽位） | 引擎 crate 的公开面被 C 符号污染；`extern "C"` 进引擎 |
| B. **`quickjs-capi` 独立 crate**（FR-13 原文） | 引擎干净；`cargo tree -p quickjs-pure` 仍为空；`unsafe` 只有一个文件 | 需要引擎为它开一个 `host-class` 入口（见 S1）；`check-unsafe.sh` 白名单要加一行 |
| C. 放进 `quickjs-host` | 已在宿主层、已允许 `libc` | 宿主层是异步/事件循环，语义不搭；且 host 会拉 tokio |

**推荐 B**，理由：FR-13 明确写了"独立 crate"，且 `check-unsafe.sh` 的注释本身就说
"加第三个例外应该是刻意且可见的动作"——改一行白名单正是那个动作。
A 唯一的优势（能碰私有字段）由 S1 用一个**公开的 host-class 入口**替代，
而那个入口 `quickjs-pure` 本来就需要（FR-12 已经承诺了 `ClassDef`：exotic/opaque/finalizer）。

## 4. 符号分桶与优先级

211 个导出符号 − 验收用的 27 个 = **184 个**待做（S6 已完成全部 211 个；下表保留当时的
分批理由，作为“先做哪些”的决策记录）。命名启发式分桶（`scripts/m15-capi.sh --symbols`
打印权威全表）：

| 桶 | 个数 | 内容 | 什么时候做 |
|---|---|---|---|
| **B1 验收集** | **30** | §1 的表（27 个导出的 + 3 个小写 `js_*`） | S2–S5，**只做这些就能过验收** |
| B2 值/引用计数/转换 | 52 | `JS_NewContext`/`JS_DupValue`/`JS_Is*`/`JS_To*`/`JS_StrictEq`/`JS_Throw*`… | S5 顺带，按验收文件实际触达的补 |
| B3 属性与 atom | 33 | `JS_GetProperty*`/`JS_SetProperty*`/`JS_DefineProperty*`/`JS_NewAtom*`/`JS_GetOwnPropertyNames` | S6 ✅ |
| B4 对象/类/函数 | 26 | `JS_NewObjectClass`/`JS_GetPrototype`/`JS_NewCFunctionData`/`JS_CallConstructor` | S6 ✅ |
| B5 字符串/缓冲 | 18 | `JS_NewStringLen`/`JS_ToCStringLen2`/`JS_NewArrayBuffer`/`JS_GetTypedArray*` | S6 ✅ |
| B6 eval/模块/异步 | 24 | `JS_Eval*`/`JS_SetModuleLoaderFunc`/`JS_NewPromiseCapability`/`JS_ExecutePendingJob` | S6 ✅ |
| B7 运行时/内建注入 | 31 | `JS_NewRuntime`/`JS_AddIntrinsic*`/`JS_SetMemoryLimit`/`JS_SetInterruptHandler`/`JS_ComputeMemoryUsage` | S6 ✅ |

排序理由：B1 是**验收判据**，先把它做穿，能立刻回答"这条路通不通"；
B2–B5 是"任何真实嵌入方都会碰"的一层；B6/B7 是 `JS_NewRuntime` + `JS_Eval` 那条
"从零起一个引擎"的路，只有等到有人真的要用 C 侧建 runtime 才值得做。

**不做的**：`JS_Atomics*`（单线程引擎，`Atomics` 已归档不做）、
`JS_AddIntrinsicIntl` / `JS_AddIntrinsicTemporal`（M13/M14 不做）。

## 5. 分步计划

每步都有可运行的出口，不允许"写完了但没法验证"。

### S1：引擎长出 host-class（前置，约 3–5 天）✅ 已完成

- `ObjectKind::HostClass(Box<HostData>)`——载荷 `{ class_id, Rc<ClassDef>, opaque }`。
  独立变体而非 `Ordinary` + 私有属性，因为 `JS_GetOpaque` 必须是**类检查**：
  把 `Date` 传给要 `Point` 的方法得是 `TypeError`，不能是重新解释的指针。
- 公开入口：`Context::register_class` / `set_class_proto` / `new_class_instance` /
  `class_opaque` / `set_class_opaque`，对齐 FR-12 的 `ClassDef`。
- finalizer 挂在 `HostData::drop`，所以"恰好一次"由所有权保证，而不是靠调用点自觉。
- exotic 十个陷阱接进 `get_property_key_for` / `set_property_with_key` /
  `delete_property_key` / `has_own_or_inherited` / `object_get_own_property` /
  `object_define_own_property` / 四个原型与可扩展性内部方法。
- **出口**：`crates/quickjs-pure/tests/host_class.rs`，19 个测试全绿——
  finalizer 恰好一次（引用计数路径、收集器路径、无载荷实例三条）、
  opaque `ptr::eq` 往返且按类隔离、`get_own_property` 单独就能撑起 `in`/`hasOwn`/
  只读写入、`gc_mark` 的有无用两个 realm 对照（无 `gc_mark` 的环形垃圾确实收不掉）。

三条语义按参考实现核过，不是猜的：

- `get_prototype` 只影响 `[[GetPrototypeOf]]`，**不**影响属性读取——`JS_GetPropertyInternal`
  走 `p->shape->proto`，不调该陷阱。手编模块实测：`Object.getPrototypeOf(o) === target`
  为真而 `o.tag` 是 `undefined`。
- 只有 `get_own_property` 的类，`in` 与 `Object.hasOwn` 都走它（`JS_HasProperty` 调
  `JS_GetOwnPropertyInternal`），写入也走它（`JS_SetPropertyInternal` 拿描述符判属性）。
- `Object.prototype.toString` 对 host 对象答 `[object Object]`，不是类名。

### S2：`quickjs-capi` 骨架 + D1/D2 的位层（约 2–3 天）✅ 已完成

- 新 crate，`crate-type = ["rlib", "cdylib", "staticlib"]`。
- `jsvalue.rs`：`encode`/`decode` + 全部 tag 常量；单测把 §2 的表逐行钉成断言
  （用 `gcc` 出的字面量做期望值，写死在测试里）。
- `alloc.rs`：magic-header 分配器，`js_malloc`/`js_mallocz`/`js_free`/`js_free_rt`，`ref_count` 在 `+4`。
- **出口**：`cargo test -p quickjs-capi` 覆盖位编码往返 + `ptr-4` 可读写；
  `cargo build` 后 `nm -D libquickjs.so | grep js_mallocz` 有符号。

**结果**（crate 在 `crates/quickjs-capi/`，lib 名 `quickjs`）：

- `src/jsvalue.rs`：tag 常量 + `mkval`/`mkptr`/`to_float` 等，**零 `unsafe`**。
  `tests/abi.rs` 把 §2 表里的字面量逐个钉成断言；同一文件还从 Rust 做 C 侧的算术
  （`payload - 4` 的读与写、`__JS_FreeValue` 的调用），因为布局光靠注释证明不了。
- `src/alloc.rs`：块头 `[u32 kind+size][i32 ref_count][payload]`，`ref_count` 在 `+4`，
  payload 在 `+8`；`const _: () = assert!(offset_of!(ValueBox, value) == 8)` 让偏移写错
  直接编译失败，而不是靠测试碰运气。字节块与值盒共用同一分配器，因为 `bjson.c` 会用
  `js_free` 释放 `JS_WriteObject` 给的缓冲。
- `src/convert.rs`：引擎 `Value` ⇄ `JsValue`；带引用计数的值装箱，计数归零时
  `__JS_FreeValue` 丢盒、连带丢掉引擎句柄——这是 S1 的 finalizer 被调用的时刻。
- 已导出 13 个符号（`js_malloc`/`js_mallocz`/`js_free`/`js_realloc`/`js_realloc2`/
  `js_malloc_usable_size` 及四个 `_rt` 变体 + `__JS_FreeValue(RT)`）。
- **新增 `scripts/m15-capi.sh --abi`**：用参考实现的 `quickjs.h` 编一个 C 程序、链接
  **我们的** `libquickjs.so`，跑通分配/`realloc`/释放与四个内联构造函数的位比较。
  这是唯一从 C 侧证明 ABI 的检查，已并入 `scripts/check.sh`（缺 gcc 或 oracle 时大声跳过）。

三条实测结论：

- **`0` 不是 `undefined`**：`JSValue` 全零解码成整数 `0`，所以 C 侧零初始化的值必须
  显式写成 `JS_UNDEFINED`。`Default for JsValue` 因此是 `UNDEFINED` 而不是默认零值。
- **NaN 必须归一化**，否则方案不是单射：`0x7ffb_8000_0000_0000` 这个 NaN 编码后正好
  得到 tag `-1`（字符串/对象的 tag），C 的 `JS_VALUE_HAS_REF_COUNT` 会把它当指针解引用。
- **payload 必须在低 47 位**：`mkptr` 直接 `assert!`，不静默截断。


### S3：值、对象、属性三件套（约 3–4 天）✅ 已完成

- `JS_NewObject` / `JS_NewObjectProtoClass` / `JS_SetPropertyFunctionList`
  （读 `JSCFunctionListEntry` 的 32 字节布局）/ `JS_GetPropertyStr`。
- **出口**：`point.c` 能编译链接进 `point.so`，且 `import { Point } from "./point.so"` 在
  我们的 `qjs` 里能拿到一个 `function`。

**结果**（`src/cdefs.rs` + `src/objects.rs` + `src/runtime.rs`；库共导出 **47** 个符号，
S2 的 13 个 + 本步 34 个）：

- `cdefs.rs`：C 的结构体镜像。`JSCFunctionListEntry` 32 字节（`u` 在 16，
  `u.func.cfunc` 在 24）、`JSClassDef` 40 字节、`JSClassExoticMethods` 八个陷阱，
  逐个 `offset_of!` 断言——字段偏了是编译失败，不是运行时读错。
- `objects.rs`：对象/属性/函数/类/运算符转换，加上
  `JS_NewRuntime`/`JS_NewContext`/`JS_Eval`/`JS_GetException`/`JS_ToCString(List2)`/
  `JS_FreeCString` 等入口。
- `JS_SetPropertyFunctionList` 支持 `JS_DEF_CFUNC`、`JS_DEF_CGETSET(_MAGIC)`、
  `PROP_STRING/INT32/INT64/DOUBLE/UNDEFINED/BOOL`；`JS_DEF_ALIAS`/`PROP_ATOM` 留给 S6
  （要 atom 表）。
- **`--abi` 里新增第二个 C 程序 `klass.c`**：不用模块层，直接用参考实现的 `quickjs.h`
  写一个 `Point` 类（opaque 载荷、magic getter/setter、finalizer、子类继承），
  链接**我们的** `libquickjs.so` 跑 12 条断言，全过。这是 S3 的出口：`point.c` 的每一行
  C 代码路径都走过了，只差 S4 的 `dlopen` 把它装成模块。

四个实测结论（都是先写错才发现的）：

- **每次进入引擎都必须装线程局部的解释器指针**。`JS_Eval` 最初直接
  `context.engine.borrow_mut()`，于是脚本里调用 C 函数时 `current_context()` 是 null，
  C 函数里的每个 API 调用都返回一个连描述都没有的异常——现象像"模块写错了"，实际是漏了
  一层 guard。现在所有入口走 `with_context`，所有 API 走 `with_current_interp`。
- **`JS_CGETSET_DEF` 与 `JS_CGETSET_MAGIC_DEF` 是两种调用约定**，选错不报错：magic 版
  的 `magic` 参数会读到寄存器里的垃圾。`point.c` 用的是 magic 版。
- **释放必须递减而不是直接 free**。`JS_SetClassProto(ctx, id, JS_DupValue(ctx, ctor))`
  是参考实现自己的写法，无条件析构把另一个持有者的载荷也释放了。
- **`this` 编码出去之后要回收**。C 函数被以某个对象为 `this` 调用时，我们把 `this` 装箱
  传过去；第一版忘了回收，于是被宿主方法碰过的每个对象都活着——finalizer 永远不跑。
  这条是 C 侧测试测出来的（`a_nulled_global_releases_its_instance` 四条路径）。

### S4：原生模块加载（前置 + 接线，约 2–3 天）✅ 已完成

- `quickjs-host` 实现 `ModuleLoader` 的原生分支：`.so` → `dlopen(RTLD_NOW|RTLD_LOCAL)` →
  `dlsym("js_init_module")`（`JS_SHARED_LIBRARY` 下 `JS_INIT_MODULE` 展开成这个名字）→
  调它拿 `JSModuleDef*` → 换成我们的模块对象。
- `quickjs-cli` 加 `-rdynamic`（`build.rs: cargo:rustc-link-arg=-rdynamic`），
  因为 `fib.so`/`point.so`/`bjson.so` 都是**不带 `-lquickjs`** 编出来的，
  符号只能从宿主进程的全局符号表解析。
- **出口**：`./qjs -m examples/test_fib.js` 打印 `Hello World` / `fib(10)= 55`，
  与参考逐字节相同。

**结果**：出口达成，而且 `test_point.js` 也一起过了——**三个驱动里两个逐字节一致**，
只剩 `test_bjson.js`（S5）。

- `src/modules.rs`：`JS_NewCModule`/`JS_AddModuleExport(List)`/`JS_SetModuleExport(List)`
  五个符号 + `load_native_module`（`dlopen` → `dlsym` → 调用 → 收集导出）。
  `dlopen` 的句柄**永不关闭**：模块的代码、静态字符串、函数指针都住在里面，
  卸载任一可达指针就是跳进未映射内存。参考实现的 `js_module_loader_so` 同样只在失败
  路径上 `dlclose`。
- `src/host.rs`：宿主会话。`qjs` 跑脚本时把解释器发布给 C API（`SessionGuard`），
  否则脚本里调用 C 函数时 `current_context()` 是 null。
- 引擎：`ModuleKind::Native` + `Interp::register_native_module`，以及
  `ModuleLoader::load_native` 这个默认返回 `None` 的新方法——不认识原生模块的 loader
  一行都不用改。
- `quickjs-cli`：`build.rs` 的 `-rdynamic`、loader 的 `.so` 分支、四处求值点包上会话。
- 验收：`scripts/m15-capi.sh --abi` 多了一段 `native_module_stage`——现场编 `fib.so`/
  `point.so`，用我们的 `qjs -m` 跑，与参考实现逐字节对比。它同时是「`qjs` 还导不导出
  C API」的哨兵。

三条实测结论：

- **`JS_NewCModule` 不执行 init 函数**。参考实现在模块实例化时才调它，而
  `js_init_module` 里的 `JS_AddModuleExport` 发生在 `JS_NewCModule` **之后**：提前执行会
  让 `JS_SetModuleExport` 找不到导出项而失败。顺序必须是「建模块 → 声明名字 → 跑 init →
  收值」。
- **`-rdynamic` 不是可选的**。没有它，`point.so` 加载时报
  `undefined symbol: JS_NewClass`——现象像"模块写坏了"，实际是宿主没把符号放进
  `.dynsym`。
- **guarded 范围要覆盖 init 之后的一切**。第一版在 `js_init_module` 返回后立刻撤掉
  发布，而 `JS_SetModuleExportList` 还要调 `JS_NewCFunction2`——任何用函数表导出值的
  模块都会直接 abort。现在发布范围包住整个 `instantiate`。

### S5：BJSON（约 3–4 天）✅ 已完成

- `JS_WriteObject`/`JS_ReadObject` + `JS_GetArrayBuffer`/`JS_NewArrayBufferCopy`。
- **好消息**：`tests/test_bjson.js` 里**没有任何硬编码的十六进制期望值**（`toHex` 只在
  `if (0)` 里打印），它断言的是**往返相等**，包括 `bjson_test_reference` 的环状引用同一性
  （`array[i].next === array[(i+1)%n]`、`typed_array.buffer === array_buffer`）。
  所以格式**不必**与上游逐字节相同，只要自洽且保留引用同一性。
- **坏消息**：`bjson_test_arraybuffer` 需要 resizable `ArrayBuffer`
  （`new ArrayBuffer(4, {maxByteLength: 4})` 之后读 `.maxByteLength` / `.resizable`），
  引擎今天没有（README M8 已知缺口）。**这条要么先补 M8 的这一小块，要么把
  `test_bjson.js` 的 `arraybuffer` 段标成已知差异并记进 `docs/test262-status.md`。**
  我倾向补——它是 20 行左右的 `BufferStorage` 改动，而"标成已知差异"会让 M15 的
  验收里带一个空洞，正是本项目一直在修的那类问题。
- **出口**：`./qjs -m tests/test_bjson.js` exit 0 且无输出。

**结果**：出口达成——`test_bjson.js` 静默通过，且与参考实现**逐字节一致**（stdout/stderr/
退出码三项）。三个验收驱动因此全部绿，`scripts/m15-capi.sh` 报
`three drivers byte-identical to the reference`。

- `src/bjson.rs`：`JS_WriteObject`/`JS_ReadObject` + `JS_GetArrayBuffer`/
  `JS_NewArrayBufferCopy`，共 4 个新符号（lib 现在导出 56 个）。
- 引擎：`BufferStorage` 增加 `max_byte_length`，`ArrayBuffer` 补上
  `new ArrayBuffer(n, {maxByteLength})`、`maxByteLength`、`resizable`、`resize`。

五条实测结论：

- **格式可以自己定，但只因为驱动不检查字节**。`test_bjson.js` 里唯一的 `toHex` 调用在
  `if (0)` 里，它断言的是 `toStr(write(x)) == toStr(read(write(x)))` 以及引用同一性。所以
  写的是自己的 LEB128 tag 流，模块注释里写明了这一点，而不是假装是上游格式。
- **对象必须先登记、后填内容**。`TAG_REFERENCE` 的索引是「首次见到」的顺序，而写入端在
  写对象体之前就登记了它。第一版读取端在填完之后才登记，于是 `bjson_test_reference`
  的环状引用全部指向错的对象——报的是 `invalid object format`，因为索引越界了。
- **`resizable` 需要独立的标志字节**。`new ArrayBuffer(4)` 和
  `new ArrayBuffer(4, {maxByteLength: 4})` 的 `byteLength`/`maxByteLength` 都是 4 和 4，
  靠比较两个数来推断可调性会让 `assert(ab.resizable)` 失败。
- **空洞要写成 `undefined`**。参考实现的 fast-array 写入循环就是这么做的，所以
  `[1,,3]` 往返成 `[1,undefined,3]`。把它当「不支持的内置标记」报错，驱动在
  `[1, , 2, , 3]` 上直接挂掉。
- **`new ArrayBuffer(2^53-1)` 必须是 `RangeError`**。改成可失败分配（`try_reserve_exact`）
  之前，`vec![0; length]` 直接 abort 进程；`ArrayBuffer/allocation-limit.js` 因此从通过变
  成崩溃。这是这一轮唯一一次 test262 回归，修完后 diff 是 **+0/−0**。

**一个必须记下来的取舍**：resizable `ArrayBuffer` 只补到 M15 需要的那一层，test262 的
`resizable-arraybuffer` feature **仍然跳过**。实测解除跳过是 **+91 通过 / 0 回归 / 370 仍
失败**——剩下的是长度跟随缓冲区的视图、收缩即分离既有视图、`transferToFixedLength`。
把 feature 标成支持会让公开数字从 85.1% 掉到 83.7%，那才是把缺口藏起来。

### S6：B2–B5 收口（约 5–8 天）✅ 已完成，211/211 符号

- 把 129 个符号做完，重点是 `JS_GetOwnPropertyNames`/`JS_DefineProperty*` 的 flags
  语义（`JS_PROP_*` 是 16 个位，`JS_SetPropertyFunctionList` 逐条翻译）。
- **出口**：`crates/quickjs-capi/tests/` 里一份逐符号的"符号 + 一行行为"表，
  每个符号至少一条测试（不是"能链接"，是"答对"）。

**结果**：出口达成，而且做多了——**211 个符号全部导出**（另加 `JS_IsException`，头文件里
是 `static inline`，导出来是为了 Rust 测试能取地址）。B2–B7 一次做完，S7 因此只剩"从零
建引擎"的那条路径和 README 示例。

新增的五个模块，按用途分而不是按符号前缀分（`calls.rs` 调用/构造/promise/job，
`properties.rs`+`conversions.rs`+`atoms.rs` 属性与强制转换，`buffers.rs` 缓冲区/类型化
数组/JSON/比较，`intrinsics.rs` 十六个 `JS_AddIntrinsic*`，`module_api.rs` 模块与
`JS_EvalThis`/`JS_DetectModule`，`state.rs` 限额/GC/不透明指针/内存报告/`JS_PrintValue`）。

**`tests/symbols.rs` 是出口本身**：`SYMBOLS` 是一张 212 行的字面表，每行是
`(符号, "yes|partly|no — 一行行为")`；`every_reference_symbol_has_a_documented_behaviour`
读参考实现自己的 `nm -D` 输出逐名比对，所以**加了符号不写表会失败，表里的条目没有对应
符号也会失败**。其余测试按"一个调用者会怎么用它"分组（建上下文、装东西、转值、调用、
观察、拆掉），而不是按符号字母序。

**30 个符号是"在位但拒绝"而不是假装能用**，理由分三类（`crates/quickjs-capi/README.md`
的 Limitations 一节是权威列表）：引擎根本没有的（`Intl`/`Temporal`/`SharedArrayBuffer`）、
这个引擎没有那种表示的（不可变 `ArrayBuffer`、每运行时自定义分配器、`import.meta`）、
接受了但没有可观察效果的（`JS_SetCanBlock`/`JS_SetStripInfo`/`JS_UpdateStackTop`）。
`JS_AddIntrinsicIntl` 答 `-1` 而不是 `0` 是关键的一条：答 `0` 会让宿主以为脚本能用
`Intl.NumberFormat`，之后脚本抛的 `TypeError` 看起来就像宿主的 bug。

两条实测结论：

- **`Object.setPrototypeOf(o, o)` 在引擎里原来是成功的**。补 `OrdinarySetPrototypeOf` 第 6
  步的环检查之前，它返回 `true` 并留下一个继承自己的对象，之后每次原型链遍历都得自己防环。
  这是 S6 写测试时发现的引擎缺陷（参考实现抛 `TypeError`），已修，test262 无回归。
- **`JS_ExecutePendingJob` 在空队列上原来答 `1`**。`drain_jobs()` 在队列空时也返回
  `Ok(())`，把它当成"跑了一个 job"会让宿主的 drain 循环永不退出。现在先看
  `has_pending_timers_or_jobs()`，并且 `JS_IsJobPending` 改为真的去问各上下文。

新增门禁：`scripts/m15-capi.sh --exports` 把我们的 `nm -D` 与参考实现的逐名比对，已接进
`scripts/check.sh`。它和 `--abi` 一样在没有参考构建时大声跳过。

### S7：从零建引擎 + 文档（约 5–8 天）✅ 已完成

S6 把 B6/B7 的符号做完了，S7 剩下的不是符号而是**证据**：

- `JS_NewRuntime`/`JS_NewContext`/`JS_Eval` 那条"从零建引擎"的路，由一个**不经过 qjs**的
  C 程序走通：建 runtime、设 `JS_SetMemoryLimit`、设 `JS_SetInterruptHandler` 打断一个死循环、
  `JS_Eval` 一段脚本、把结果写回 stdout、拆掉。这一条现在没有 C 侧证据。
- `crates/quickjs-capi/README.md`：给 Go/Python 绑定作者的一段可编译示例。

**结果**：`crates/quickjs-capi/tests/c/embed.c`（约 330 行）就是那个 C 程序，`--embed` 把它
**编译两遍**再逐字节比：一遍用参考实现自己的 `.obj/*.o`（它没有 `libquickjs.so`，但 `qjs`
的构建留下了目标文件），一遍用参考的 `quickjs.h` + 我们的 `.so`。九步覆盖：建引擎、内存限额、
栈限额、中断、全局与属性、宿主类（不透明载荷往返）、JSON、内存报告、按头文件顺序拆掉。
两遍的 stdout/stderr/退出码**逐字节相同**，已接进 `scripts/check.sh`。README 的嵌入示例
也真的编码跑过（`{"sum":6}`，两套库输出相同）。

四条实测结论，其中三条是 C 侧证据抓出来的**真缺陷**：

- **`JS_SetMemoryLimit` 在第一次求值之后设无效**。引擎的 `Runtime::set_memory_limit` 只记录
  字段，真正生效是在 `Context::interp()` 建解释器时把它交给 `heap`。所以宿主"先跑一句、再设
  限额"就完全没有限额——`embed.c` 打印出一个限额本该拒绝的 64 MiB 数组才暴露。修法是在
  `Runtime::set_memory_limit` 里同时写 heap（heap 比解释器活得久）。
- **`JS_SetMaxStackSize` 有同一个毛病**，修法不同：栈预算是解释器的字段，只能逐个活上下文写。
- **`JS_SetInterruptHandler` 只记录、从没被轮询过**。补上引擎侧的 `Interp::interrupt` 之后仍有
  一半不工作：`for(;;){}` 编译成一条跳回自己的 `goto`，而 `run_fast()` 的快速循环整段跑完
  不回到 `step()`，所以"每条指令检查一次"根本没执行到。参考实现也只在 `OP_goto` 这类指令上
  轮询；现在快速循环在**回边**（`target <= pc`）和调用处轮询，与参考对齐。
- **`JS_SetMemoryLimit(rt, 0)` 不是"取消限额"**。参考的 `malloc_limit` 是 `size_t`，初值 `-1`；
  `0` 意味着一个字节都不许分配。我们原来把 `0` 映射成"无上限"，方向正好相反——这个错在
  `embed.c` 里表现为"限额之后所有操作都 OOM"，一眼可辨。现在 `0` 就是真限额，取消请传
  `(size_t)-1`。

**随后补掉的差异（S7 收口，0.12.0）**：中断抛出的 `InternalError: interrupted` 现在与参考
一致地**不可捕获**。做法不是给 `Signal` 加变体（那会牵动 115 个 match 分支），而是在
`Interp` 上加两个标志：`uncatchable_next`（宿主的请求，`JS_SetUncatchableException` 设）和
`uncatchable`（正在回卷的这一条异常），回卷在 `execute` 的**唯一**入口读这两个标志。一次
`JS_SetUncatchableException(true)` 恰好作用于它之后的下一次抛出，与参考的语义一致。

同一轮还收口了另外四个 partial/no（详见 `crates/quickjs-capi/tests/symbols.rs` 的行）：
`JS_EvalThis` 真的给了脚本一个 receiver（走 `run_script` 这条脚本路径，而不是 direct-eval
那条）；`JS_DupContext` 有了真正的引用计数（原来"复制"之后第一次释放就 use-after-free）；
`JS_PrintValue` 的三个上限（depth/字符串长度/条目数）生效，`JS_PrintValueSetDefaultOptions`
也改成参考自己的 2/1000/100（原来写全零，并声称"头文件如此"——头文件并没有）；
`JS_NewArrayBuffer`/`JS_NewUint8Array` 的 `free_func` 改为在回收时调用而不是创建时。

还有一处是 C 侧证据才抓得出来的：`JS_SetMemoryLimit(rt, 0)` 在参考里意味着"一个字节都不许
分配"（`malloc_limit` 是 `size_t`，初值 `-1`），而这一层原来把它当成"取消限制"、方向正好相反。

**合计：S1–S5 约 13–19 天（到三个验收文件全绿；实际 9 天），S6–S7 再 10–16 天（到 211 个符号，实际约 2 天）。S1–S7 全部完成。**

## 6. 风险与已否决的选项

| 风险 | 对策 |
|---|---|
| 47 位指针假设 | S2 里断言；不满足时回退分配，不静默 |
| `extern "C"` 里 panic | v0.29.16 起每个入口经 `ffi::guard`；按返回形状取 fallback，有 context 时记 pending `InternalError`。v0.29.17 起执行期压力由默认 `cargo test` 的 `runtime_fuzz`、CLI limit 测试与可选的 `scripts/fuzz-execute.py` 覆盖；原生栈、GC 深链与 ArrayBuffer 记账均有回归（NFR-5，见 `docs/p3-plan.md` S2/S3） |
| 引用计数与 `Rc` 双计数不一致 → 提前释放或泄漏 | S5 用 `bjson_test_reference` 的环状引用当压力用例；再补一个"建→dup→free→free"的循环 10 万次不涨内存的测试 |
| `-rdynamic` 在现代链接器上让哈希表膨胀、启动变慢 | 只在 `qjs` 二进制上开，且 M15 完成后重跑 `scripts/bench.sh --assert` 确认启动 < 2 ms |
| 把 ABI 层做成"能链接就算过" | 验收判据写死为"三个 JS 驱动的 stdout/stderr/退出码与参考逐字节一致"，不接受"能加载" |
| **在 oracle 树里 `make tests/bjson.so`** | 会**直接打破既有门禁**：`crates/quickjs-cli/tests/conformance.rs` 把 `oracle/quickjs-master/tests/*.js` 当语料跑，`test_bjson.js` 一出现在那里就会以 `SyntaxError: ... not valid UTF-8` 变红（本轮实测踩到了）。所以 `scripts/m15-capi.sh` 把 `.so` 编进 `target/m15/modules/`，从不写 oracle 树 |

**已否决**：用句柄表代替真实指针（§2.1：内联函数直接 `ptr-4`，句柄表第一条 `JS_DupValue` 就崩）；
用 `cbindgen` 生成头（头文件是上游的，我们只提供库；改了头就不再是"兼容层"）。

## 7. 与 M13 的对比（为什么先做 M15）

| | M13 Temporal（含用 jiff） | M15 C ABI |
|---|---|---|
| 规模 | 4626 条 test262，209 个 prototype 方法，8 类型 + `Now` | 211 个符号，3 个验收文件 |
| 用现成 crate 能省多少 | jiff 缺 `PlainYearMonth`/`PlainMonthDay`，`Duration`↔`Span` 语义不匹配，无非 ISO 日历 → 仍需 41–68 人日，且 20% 是写日历、50% 是写胶水 | 无现成 crate 可代劳（ABI 是位级契约） |
| 对"能嵌入使用"的贡献 | 零（真实程序极少用 Temporal） | 直接就是 FR-13 的交付面 |
| test262 影响 | +4634 | **0**（不涨数字，但换交付面） |

M15 不涨 test262，这点必须说清楚：它的价值不是"数字"，是"Go/Python 绑定可以直接替换"。
如果目标只剩"让一致性分数继续涨"，那 M15 应该排在 M10c（早期错误长尾）之后。

## 8. 实测发现的文档不一致（顺带记下，不在 M15 范围）

1. **`docs/m12-plan.md:197`** 写「`Value` 与参考的 `JSValue` 都是 **16 字节**」。
   本机 oracle（`-DCONFIG_TEMPORAL_INTL`，x86-64）实测 `sizeof(JSValue) == 8`，
   走 NaN boxing。这与 M15 的 D1 直接相关（**它恰好证明必须 NaN boxing 兼容**），
   也说明 `nfr-6-discussion.md` §9.1 拿"都是 16 字节"推出的"NaN boxing 无收益"这个
   论点，前提本身需要复核。M12 已归档，不重开；仅记录。
2. **`requirements.md` FR-13 的「233 个符号」** 是被 grep 出来的行数，实际导出 211 个。
   `scripts/verify-claims.py` 没有校验这个数字（`grep -n 233 scripts/verify-claims.py` 无命中），
   所以它一直没被抓住。**本轮已把 `requirements.md` 的三处 233 改成 211 并注明差异**；
   现在权威数字由 `./scripts/m15-capi.sh --symbols` 现场打印，不再靠记。

## 附录 A：§2 那张表的复现命令

```sh
cd oracle/quickjs-master
cat > /tmp/abi.c <<'EOF'
#include <stdio.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include "quickjs.h"
static void dump(const char *n, JSValue v){ uint64_t u; memcpy(&u,&v,8); printf("  %-18s 0x%016llx\n", n,(unsigned long long)u); }
int main(void){
  printf("sizeof(JSValue)=%zu\n", sizeof(JSValue));
  printf("sizeof(JSCFunctionListEntry)=%zu\n", sizeof(JSCFunctionListEntry));
  printf("  off name=%zu flags=%zu def_type=%zu magic=%zu u=%zu\n",
    offsetof(JSCFunctionListEntry,name), offsetof(JSCFunctionListEntry,prop_flags),
    offsetof(JSCFunctionListEntry,def_type), offsetof(JSCFunctionListEntry,magic),
    offsetof(JSCFunctionListEntry,u));
  printf("sizeof(JSClassDef)=%zu\n", sizeof(JSClassDef));
  printf("  off class_name=%zu finalizer=%zu gc_mark=%zu call=%zu exotic=%zu\n",
    offsetof(JSClassDef,class_name), offsetof(JSClassDef,finalizer),
    offsetof(JSClassDef,gc_mark), offsetof(JSClassDef,call), offsetof(JSClassDef,exotic));
  printf("sizeof(JSPropertyDescriptor)=%zu sizeof(JSRefCountHeader)=%zu\n",
    sizeof(JSPropertyDescriptor), sizeof(JSRefCountHeader));
  dump("JS_UNDEFINED", JS_UNDEFINED); dump("JS_NULL", JS_NULL); dump("JS_EXCEPTION", JS_EXCEPTION);
  dump("JS_NewInt32(42)", JS_NewInt32(0,42)); dump("JS_NewFloat64(1.5)", JS_NewFloat64(0,1.5));
  dump("JS_NAN", JS_NAN);
  return 0;
}
EOF
gcc -I. -o /tmp/abi /tmp/abi.c && /tmp/abi
```
