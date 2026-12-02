# M16 计划：Windows 宿主层对齐 C 版（方案 C）

> 状态：**计划（未开工）**。写下 2026-12-02。本文所有「现状」数字都是本机实测的，
> 命令附在各节里，可复现。前置阅读：[`requirements.md`](requirements.md) NFR-7 / NFR-8、
> [`m9-plan.md`](m9-plan.md)（`std`/`os` 的既有实现）、[`test262-status.md`](test262-status.md) §4.37。

## 0. 一句话结论

**目标是把 `quickjs-host` 的 Windows 分支做到与 C 版 `quickjs-libc.c` 的 `_WIN32` 分支等价**，
包括 `os.open/read/write/seek/close/stat/mkdir/readdir/getcwd/chdir/ttyGetWinSize/ttySetRaw/signal`，
以及 `os.setReadHandler` 的 stdin-only 语义。

不做的是 `Worker`（依赖 pthread，我们已经在 M8.5 决定不做，Windows 上同样不做）。

这不是把 `rustix` 换成 Windows API 那么简单，有三处**语义**必须照抄 C 版而不是照抄 POSIX：

| 语义 | C 版做法 | 照抄的理由 |
|---|---|---|
| `os.open` 默认二进制模式 | `flags |= O_BINARY`（除非显式 `O_TEXT`） | Windows 的 `open()` 默认文本模式会做 CRLF 转换，`os.read` 读到的字节数就变了 |
| `os.seek` 用 `lseek` | MinGW 的 `lseek` 是 `_lseeki64`，偏移 64 位 | 否则 >2 GiB 的文件静默出错 |
| `os.setReadHandler` 只认 fd 0 | `WaitForMultipleObjects` 只把 `fd == 0` 放进列表 | 已实测：上游自己也没有任意 fd 的能力（`Makefile:477` 把 `test_rw_handler.js` 在 Windows 上整个排除） |

## 1. 现状：Windows 上编译不过

实测（本机装了 `x86_64-pc-windows-gnullvm` target，`x86_64-pc-windows-msvc` 未装）：

```sh
cargo check --target x86_64-pc-windows-gnullvm
```

| crate | 结果 |
|---|---|
| `quickjs-gc` / `quickjs-parse` / `quickjs-regexp` / `quickjs-compile` / `quickjs-pure` / `quickjs-aot` | ✅ **通过** |
| `quickjs-host` | ❌ **40 个错误** |
| `quickjs-cli` | ❌（依赖 host） |
| `quickjs-capi` | ❌ 1 个错误（`src/state.rs`） |

对照 `aarch64-apple-darwin`：host/cli 都是 0 错误。**所以这不是「跨平台没做好」，是「Windows 这一支从来没写过」。**

错误按种类：

| 数量 | 错误 | 出处 |
|---|---|---|
| 21 | `cannot find crate 'rustix'` | `os.rs`、`fdtable.rs`、`eventloop.rs` |
| 7 | `cannot find crate 'libc'` | `signal.rs`、`stdio.rs` |
| 3 | `unresolved import 'std::os::fd'` | `stdio.rs` |
| 6 | `no method 'as_fd' on Stdin/Stdout/Stderr` | `stdio.rs` |
| 2 | `cannot find 'os' in the crate root` | `lib.rs`（`#[cfg(unix)] pub mod os;`） |
| 2 | `no function 'poll'` / `'status_to_raw'` | `fds.rs`、`eventloop.rs` |

按文件：`stdio.rs` 15、`signal.rs` 9、`std.rs` 8、`fdtable.rs` 7、`lib.rs` 2、`fds.rs` 1、`eventloop.rs` 1。

**「声明了但没实现」的证据**：`quickjs-host/Cargo.toml` 里已经有 `[target.'cfg(windows)'.dependencies] windows-sys`
（`Win32_Foundation`、`Win32_System_Console`、`Win32_System_Threading` 三个 feature），
但整个 `crates/` 树下对 `windows_sys` 的引用是 **0 处**（`grep -rn windows_sys crates/ | wc -l` → `0`）。

## 2. C 版在 Windows 上到底做到哪一步（验收基准）

这一节是 M16 的**验收口径**，逐条对着 `oracle/quickjs-master/quickjs-libc.c` 读出来的。

### 2.1 先说清楚一件事：C 版不是用 MSVC 编的

`Makefile:92` 的 `CONFIG_WIN32` 分支指定交叉编译器：

```make
ifdef CONFIG_WIN32
  CROSS_PREFIX?=x86_64-w64-mingw32-
```

而 `quickjs-libc.c:69` 无条件 `#define USE_WORKER` 并 `#include <pthread.h>`。
**MinGW-w64 自带 winpthreads，所以能编；MSVC 编不过。** 上游 README 里对 Windows 的说明也是
MSYS2/MinGW 路径。

这对我们有两层含义：

1. **`requirements.md` NFR-8 写的「Windows(msvc)」比上游还严格**。上游没做到 MSVC，我们要做到
   就得自己填 `Worker` 那一块的坑（或者也 `cfg` 掉）。M16 的口径是：**MSVC 上 `os`/`std` 等价，
   `Worker` 不做**——这已经超上游半档，但代价可控。
2. **`pthread` 这条依赖我们本来就不需要**（M8.5 已决定不做 Worker），所以「不用 MSVC 的坑」
   对我们不成立，可以直接走纯 `windows-sys`。

### 2.2 `os` 的导出面差异（Windows vs Unix）

同一份 `js_os_funcs[]`（`quickjs-libc.c:4013` 起），带 `_WIN32` 条件的有：

| 类别 | Windows 有 | Windows **没有**（`#if !defined(_WIN32)` 里） |
|---|---|---|
| 打开标志 | `O_BINARY`、`O_TEXT` **额外有** | — |
| 信号常量 | `SIGINT`/`SIGABRT`/`SIGFPE`/`SIGILL`/`SIGSEGV`/`SIGTERM` | `SIGQUIT`/`SIGPIPE`/`SIGALRM`/`SIGUSR1`/`SIGUSR2`/`SIGCHLD`/`SIGCONT`/`SIGSTOP`/`SIGTSTP`/`SIGTTIN`/`SIGTTOU` |
| `st_mode` 常量 | `S_IFMT`/`S_IFIFO`/`S_IFCHR`/`S_IFDIR`/`S_IFBLK`/`S_IFREG` | `S_IFSOCK`/`S_IFLNK`/`S_ISGID`/`S_ISUID` |
| 函数 | `open`/`close`/`seek`/`read`/`write`/`isatty`/`ttyGetWinSize`/`ttySetRaw`/`remove`/`rename`/`setReadHandler`/`setWriteHandler`/`signal`/`now`/`setTimeout`/`clearTimeout`/`sleepAsync`/`getcwd`/`chdir`/`mkdir`/`readdir`/`stat`/`utimes`/`sleep`/`realpath` | **`lstat`/`symlink`/`readlink`/`exec`/`getpid`/`waitpid`/`pipe`/`kill`/`dup`/`dup2`/`WNOHANG`** |
| `platform` | `"win32"` | （Unix 上是 `"linux"`/`"darwin"`） |
| `Worker` | 理论上有（但靠 winpthreads） | — |

**关键：`os.exec`/`waitpid`/`pipe`/`dup`/`kill`在 Windows 上不存在。** 这不是我们偷懒，
是上游的选择——因为 `fork`/`exec` 没有 Windows 等价物。

我方的现状（Unix）导出 **74 个**键，参考是 **72 个**——差集实测只有两项：

| 差集 | 内容 |
|---|---|
| 我方有、参考无 | 无（`SEEK_CUR`/`SEEK_END`/`SEEK_SET` 两边**都在 `std` 里**，不在 `os` 里） |
| 参考有、我方无 | `Worker` —— 与 M8.5 的决定一致 |

也就是说 `os` 的导出面在 Unix 上已经等价。所以 M16 的工作不是加功能，是**按平台裁剪**。

### 2.2b `std` 的导出面（✅ 2026-12-03 已补齐，本节保留原始测量）

原文写的是「**我方 23 个 / 参考 28 个，缺 `err`/`Error`/`in`/`out`/`urlGet`**」。
**这个测量是错的**：它用 `Object.keys` 数，而参考的 `--std` 装的是**模块命名空间**
（导出全部可枚举），我方的 `std` 是普通对象，`in`/`out`/`err` 三个 FILE 对象用
`define_hidden` 装着。换成 `Object.getOwnPropertyNames` 数：**26 / 28，真正缺的只有
`Error` 与 `urlGet`**，外加「那三个该可枚举」。

四条都已修（`docs/test262-status.md` §4.37「修法」）。对 M16 的两点遗留影响：

* `os` 现在导出 **71** 个（参考 72，差 `Worker`，M8.5 的决定），`SEEK_*` 已从 `os` 删除；
* Windows 分支要照 §2.2 的表裁剪时，`std`/`os` 的**成员列表**已经是 `exports()` 一份，
  平台差异只需要在这份列表上 `cfg`，不必再维护第二份。

### 2.3 三处必须照抄的语义

**(a) `os.open` 强制二进制模式。**

```c
#if defined(_WIN32)
    /* force binary mode by default */
    if (!(flags & O_TEXT))
        flags |= O_BINARY;
#endif
    ret = js_get_errno(open(filename, flags, mode));
```

原因写在注释里就够了：Windows CRT 的 `open()` 默认文本模式，`\r\n` 会被折叠成 `\n`，
`os.read` 的返回字节数就与写的对不上。`test_std.js` 的 `test_file1` 直接验这个。

**(b) `os.seek` 必须是 64 位。**

```c
    ret = lseek(fd, pos, whence);
```

MinGW 的 `lseek` 在 64 位目标上映射到 `_lseeki64`。Rust 侧对应
`std::fs::File::seek` / `SetFilePointerEx`，都是 64 位，**但用 `libc::lseek`（i32 偏移）就错了**。
这是「编码时容易静默做错」的一条：小文件上测不出来。

顺带一条已在 `test262-status.md` §4.37 登记的缺陷要一起修：**`os.seek` 忽略 `BigInt` 偏移量**
（参考答 `6n`，我们答 `0`）。C 版的写法是 `JS_IsBigInt` 判定 + `JS_ToInt64Ext` 读取 +
按同一标志决定返回值类型，两件事都在 M16 里一起做。

**(c) `os.setReadHandler` 在 Windows 上只认 fd 0。**

```c
    list_for_each(el, &ts->os_rw_handlers) {
        rh = list_entry(el, JSOSRWHandler, link);
        if (rh->fd == 0 && !JS_IsNull(rh->rw_func[0])) {
            if (count == (int)countof(handles))
                break;
            handles[count++] = (HANDLE)_get_osfhandle(rh->fd); // stdin
        }
    }
```

等待的是 `WaitForMultipleObjects`，而列表里**只有 stdin**。注释 `// stdin` 是上游自己写的。
`Makefile:477` 因此把 `test_rw_handler.js` 在 Windows 上整个排除。

我方 `quickjs-host/src/fds.rs` 现在是 `#[cfg(unix)] pub fn poll(...)`（`rustix::event::PollFd`）。
Windows 侧要新增一个同名同签名的实现，返回一个「只有 stdin 可能是 ready」的 `Vec<Ready>`。

## 3. 工作分解

按「能独立编译 + 能独立验收」切。每一步都要能在
`cargo check --target x86_64-pc-windows-msvc` 上变绿，且 Unix 侧 `check.sh` 仍然全绿。

### 第 1 步：把平台边界显式化（0.5 天）

现在 `lib.rs:34` 是 `#[cfg(unix)] pub mod os;` —— 整个模块不在 Windows 上存在。要改成：

```rust
#[cfg(any(unix, windows))]
pub mod os;
```

然后 `os.rs` 内部按函数切 `cfg`，让「Windows 上没有 `exec`」这件事变成**每个函数一处 `cfg`**，
而不是**整个模块消失**。这是 M16 的地基：模块级 `cfg` 会让「缺什么」不可见。

同时给 `Cargo.toml` 的 `windows-sys` 补 feature（见第 4 步表格），并加一条
`scripts/check.sh` 断言：**`windows-sys` 的引用数必须 > 0**（现在声明了 0 处引用，
是最典型的「看起来做了」）。

### 第 2 步：描述符表与 stdio 的抽象（2 天，最硬的一块）

这一块是 `fdtable.rs`（248 行）+ `stdio.rs`（811 行），错误最多的两个文件。

问题本质：`FdTable` 现在持有 `rustix::fd::OwnedFd`，`stdio.rs` 用 `std::os::fd::{AsFd, AsRawFd}`。
Windows 上没有 fd 数字模型，有 `HANDLE`。

**不要试图在 Windows 上伪造 fd 数字表**——`_get_osfhandle` 那套在 Rust 里没有稳定等价物，
而 `os.open` 返回的数字必须能喂回 `os.read`/`os.close`（`test_std.js` 直接这么用）。

方案：把 `FdTable` 的值类型改成 enum。

```rust
enum Handle {
    #[cfg(unix)]
    Owned(rustix::fd::OwnedFd),
    #[cfg(windows)]
    Borrowed(libc_less::RawHandle), // 见下
}
```

Windows 侧的 `os.open` 用 `std::fs::OpenOptions` 打开，把 `File` 存进表里，
**返回的是表内的槽位号**（不是 OS 的 fd）。这样 `os.open`/`os.read`/`os.close` 这一族
在 Windows 上自洽，也不必依赖 CRT 的 fd 编号。

> **这一条与 C 版的偏离要写清**：C 版直接返回 CRT 的 fd，因为我们不共享 CRT，
> 槽位号是我们自己的编号空间。对 JS 层不可见（`os.open` 返回的只是个整数，
> 用户只会在 `os.read`/`os.close` 里原样传回），对 `os.isatty`/`os.ttyGetWinSize`
> 这些特判 fd 0/1/2 的函数需要单独映射。

这一步的验收：`test_std.js` 的 `test_file1`/`test_file2`/`test_getline` 在 Windows 上通过。

### 第 3 步：`os` 的 Windows 分支（3 天）

逐函数照 2.2 的表做。工作量集中在三个「没有 POSIX 等价物」的：

| 函数 | C 版做法 | Rust 侧 |
|---|---|---|
| `ttyGetWinSize` | `GetConsoleScreenBufferInfo` + `handle` | `windows-sys` 同名 API，feature `Win32_System_Console` |
| `ttySetRaw` | `GetConsoleMode`/`SetConsoleMode`（去掉 `ENABLE_LINE_INPUT`/`ENABLE_ECHO_INPUT`） | 同上 |
| `isatty` | `_isatty(fd)` | 我方用槽位号 → 判断是否指向 console（`GetConsoleMode` 成功即可） |
| `stat`/`utimes` | CRT `stat`/`utimes` | `std::fs::metadata` + `filetime` 或 `SetFileTime`（**注意：不要引入 `filetime` 依赖，用 `windows-sys` 直接调**，见 NFR-7） |

`signal` 在 Windows 上只支持 6 个常量（见 2.2 表），`SIG_DFL`/`SIG_IGN` 用
`signal()` 的 CRT 等价物或 `SetConsoleCtrlHandler`——**这一处要实测 C 版的真实行为再定**，
不要凭规范猜。上游注释写着 `/* XXX: handle signals if useful */`，说明它自己也没做全。

### 第 4 步：事件循环（2 天）

`eventloop.rs`（351 行）+ `fds.rs`（157 行）的 `poll`。

按 2.3(c) 的结论：Windows 侧 `poll` 只监听 stdin + timer + waker。
**waker 的 Windows 实现上游已经给了**（`quickjs-libc.c:2340`）：

```c
static int js_waker_init(JSWaker *w) {
    w->handle = CreateEvent(NULL, TRUE, FALSE, NULL);
```

即 `CreateEvent` + `SetEvent`/`ResetEvent`/`CloseHandle`，对应 `windows-sys` 的
`Win32_System_Threading`（已在 feature 列表里）。

验收：`setTimeout`/`clearTimeout`/`sleepAsync` 在 Windows 上通过（`test_std.js` 的 `test_timer`）。

### 第 5 步：CI 矩阵（0.5 天）

`.github/workflows/ci.yml`，三平台：

```yaml
matrix:
  os: [ubuntu-latest, macos-latest, windows-latest]
```

每格跑 `cargo build --release` + `cargo test` + `scripts/check.sh` 的**平台无关子集**
（`lang-diff`/`realworld`/`bench` 需要 oracle，Windows 上可以只跑 `cargo test` + `test_std.js`）。

**没有这一步，M16 就没有验收。** NFR-8 挂在那里两年没被验证，唯一原因就是没有 CI。

## 4. `windows-sys` 的 feature 清单

现有（3 个）：`Win32_Foundation`、`Win32_System_Console`、`Win32_System_Threading`。

M16 需要补：

| feature | 用于 |
|---|---|
| `Win32_Storage_FileSystem` | `CreateFileW`/`GetFileSizeEx`/`SetFilePointerEx`/`GetFileInformationByHandle` |
| `Win32_System_IO` | `ReadFile`/`WriteFile` |
| `Win32_System_SystemInformation` | 驱动类型判定 |
| `Win32_Security` | `CreateFileW` 的 `SECURITY_ATTRIBUTES` |
| `Win32_System_Console` | 已有（`ttyGetWinSize`/`ttySetRaw`） |

**NFR-7 的红线不变**：这些都只在 `quickjs-host`，`cargo tree -p quickjs-pure` 仍然必须为空。
`check.sh` 的宿主层白名单要同步加上这几项。

## 5. 不做的部分（明确写死）

| 项 | 理由 |
|---|---|
| `Worker` | 依赖 pthread/线程池；M8.5 已决定不做。C 版在 Windows 上靠 MinGW 的 winpthreads 才有，MSVC 上编不过 |
| `os.exec` / `waitpid` | 没有 Windows 等价物，C 版也不提供 |
| `os.pipe` / `dup` / `dup2` / `kill` / `getpid` | 同上 |
| `os.lstat` / `symlink` / `readlink` | C 版 Windows 分支也没有；符号链接在 Windows 上要特权 |
| `test_rw_handler.js` | std::io 只在 Unix 可注册任意 fd；上游 `Makefile:477` 同样排除 |
| `Atomics` / `SharedArrayBuffer` | 与 M8.5 一致 |

## 6. 验收

M16 完成的标准是下面五条**全部**成立：

1. `cargo check --target x86_64-pc-windows-msvc` 对**全部 10 个 crate** 通过；
2. `.github/workflows/ci.yml` 三平台矩阵全绿，且**至少跑过一次**；
3. Windows 上 `test_std.js` 的 `test_file1`/`test_file2`/`test_getline`/`test_timer`/
   `test_os`（去掉 `exec`/`pipe` 那几条）/`test_printf` 通过；
4. Unix 侧 `scripts/check.sh` 仍然全绿（无回归），`verify-claims` 26/26 不变；
5. `docs/requirements.md` 的 NFR-8 从「CI 矩阵」改成一个**有 CI 链接**的表述，
   并注明「Windows 无 `Worker`，与上游一致；无 `exec`/`pipe`，与上游一致」。

第 3 条是硬骨头，因为它依赖第 1 批（`import 'std'`/`'os'` 内建模块名）先做完——
`test_std.js` 第 2–3 行就是 `import * as std from "std"`。

## 7. 与其它工作的顺序关系

```
第 0 批（CI + test_std.js 接进 check.sh）   ← 前置，半天
   ↓
第 1 批（import 'std'/'os' 内建模块名）      ← 前置，1–2 天
   ↓
M16 第 1–2 步（平台边界 + 描述符抽象）       ← 2.5 天
   ↓
M16 第 3–4 步（os 分支 + 事件循环）          ← 5 天
   ↓
M16 第 5 步（CI 矩阵）                        ← 0.5 天
```

**第 0 批必须先做**：否则 M16 的产出同样没有东西会变红，会重演一次「文档说达标、
实际编不过」。这也是 `test262-status.md` §4.37 那条教训的推广。

## 8. 一句话

**M16 不是「移植」，是「补一支从来没写过的分支」**：`windows-sys` 声明了却零引用，
`os` 模块整个 `cfg(unix)` 掉了，NFR-8 的「CI 矩阵」从来没有 CI。
方案 C（对齐 C 版 `_WIN32` 分支）的代价主要在描述符表抽象（第 2 步），
不在调 Windows API——因为 C 版已经把「Windows 上该有什么」列成了一张明确的表，
照表裁剪即可，而三处语义（二进制模式、64 位 seek、stdin-only 的读写处理器）照抄比重新设计便宜。
