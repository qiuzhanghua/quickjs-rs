# Handoff

交接文档。**读完这一页应当能直接接着做，不需要翻会话记录，也不需要翻别的文档。**

- 仓库：**`/home/q/space/opentj/quickjs-rs`**（当前这台是 Linux x86_64；上一台是 macOS /
  Darwin arm64），两个平台的分母一致，四处差别见 §5.0。
  `cd` 进去之后一切命令行都相对仓库根，见 §5
- 分支：`main`，直接提交，不走 PR
- **最后一个发布是 v1.1.1**（2026-12-30：**patch**；发布提交 `bf70c2d`，annotated tag
  `v1.1.1`（对象 `e1630ee6d1b31b833a5a92bf451b5c61b0d60831`）；GitHub release、七个 crate 与
  干净安装冒烟均已校验，验证记录见下方与 `/tmp/v1.1.1-*.log`）。它把 **test262 pin 从 `380d42b7` 换到 `3bdf15a6`、整套基线重录**，
  并修掉新 pin 暴露的 **29 条失败**（15 条 `intl402`、14 条 `built-ins/Temporal`）一起发布。
  **没有公开 API 增量**——promised 仍 **4197**、C ABI 仍 223 个导出，新增的 13 项都是
  `#[doc(hidden)]` 内部助手（internal 1230 → **1243**），所以取 patch 不是 minor。
  换 pin 本身没有引擎改动、跳过判据一条没动：默认 `built-ins` **18497/18506**（9 FAIL）、
  `language` **23893/23895**（2 FAIL），11 条可运行失败全在新文件里、参考实现同败、逐用例
  0 回退；修完后 `intl402` **3416/3425**（`intl402/Temporal` **2071/2071**）、
  `built-ins/Temporal` **4617/4628**（余 11 条参考同败的 `[Bad/IANA/00]`）、实验模式
  `built-ins` **23122/23142**、`staging` **1348/1384**（parity gap 0）。逐条见
  `docs/test262-status.md` §4.73–§4.75。
- 上一个发布 **v1.1.0**（2026-12-29：P5 收尾 **minor**；发布提交 `907effd`，
  annotated tag `v1.1.0`；GitHub release、七个 crate 与干净安装冒烟均已校验，验证记录见
  下方与 `/tmp/v1.1.0-*.log`）。它把
  2026-12-28/29 完成的 S1.4 `Gc::try_new`（按提案新增 `Gc::try_new` / `GcAllocError`，
  promised 4194 → **4197**、internal 1180 → **1230**）、S2 大索引数组溢出存储、S3.1/S3.2
  两个工程门禁与 S4 test262 重钉试跑里修掉的 7 条真失败一起发布；是 1.0 之后**第一个带公开
  API 增量的版本**，取 minor 的理由是兼容承诺只禁止删除/改名/收紧已承诺项，本版只新增
  （见 `docs/compatibility.md`）。C ABI（223 个导出不变）与发布时的 test262 数字均不变
  （发布时 pin 仍是 `380d42b7`）。C1 `Gc::new` 与 C11/C12 仍是明确的保留 abort 边界
  （[`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md)）。

- 上一个发布 **v1.0.2**（2026-12-25：P5 S1.3 分配失败边界 patch；发布提交 `f7c00b3`，
  annotated tag `v1.0.2`；发布校验记录见下方与 `/tmp/v1.0.2-*.log`）把 C2–C10 的脚本可放大
  分配改为可 catch 的 `InternalError: out of memory`；当时公开 API 4194 promised 不变、
  C ABI 223 个导出不变、test262 数字不变（内部项 1125 → 1180）。
  **1.0.0 仍是第一个稳定版**（发布提交 `0345967`，annotated tag `v1.0.0`，条件 5 于
  2026-12-23 关闭）；1.0.1 是文档修正 patch。bench（2026-12-25 验收）① 14/14 至少 0.10×，
  最慢 `call:recursion` 0.14×、最快 `dispatch:empty-loop` 0.81×；③ **未通过**
  （`bench.sh --assert` exit 4，2 条低于记录值：`array:push` 0.16× / 记录 0.20×、
  `call:recursion` 0.14× / 记录 0.20×）；**2026-12-23 决定：NFR-2 ③ 正式豁免为 1.0 门禁，
  仅作诊断**（失败历史保留，见 `docs/requirements.md` §4；`docs/m12-plan.md` 的记录值表
  未改动）；
  发布时两个主套件 `test/built-ins` **18406/18406**、
  `test/language` **23740/23740，0 失败**，`intl402` **3386/3394**，
  `test/staging` **1348/1384**（pin `380d42b7`）。
- **1.0 状态（2026-12-25）**：API 已冻结（基线 4194 promised items，
  `docs/compatibility.md`；S1.4 落地后为 4197 / 1230、1.1.1 后为 4197 / 1243）；五项关闭条件**已全部关闭**。
  发布链（第五项）于 2026-12-23
  获授权并完成验证，版本已发布为 `1.0.0`；`1.0.1` 是文档修正 patch；`1.0.2` 是 P5 S1.3
  分配失败边界 patch；`1.1.0` 是 P5 收尾 minor；`1.1.1` 是换 test262 pin 与修 29 条失败的 patch，五者均已发布并验证。**P5：S0、S1.1–S1.3 已完成，S1 整批验收于
  2026-12-25 通过；2026-12-28 授权“按计划依次做”后，S1.4 已按提案落地（公开
  `Gc::try_new`，见 `docs/api-proposal-gc-try-new.md`），S2 溢出存储已完成
  （见 `docs/s2-overflow-design.md` 与 `docs/p5-plan.md` S2 完成记录），S4 test262 重钉
  试跑与分类已完成（当时决定不换 pin，见 `docs/s4-test262-repin-trial.md`）；S3.1/S3.2
  于 2026-12-29 完成。P5 的 S0–S4 到此全部完成，随 v1.1.0 发布。**
- **v1.1.1 的内容（2026-12-30 发布）：2026-12-29 用户单独决定换 test262 pin
  `380d42b7` → `3bdf15a6`，整套基线重录；其后修掉 pin 带来的 29 条失败。** 没有引擎改动、
  跳过判据一条没动：默认 `built-ins` **18497/18506**（9 FAIL）、`language` **23893/23895**
  （2 FAIL），11 条失败全在新文件、参考实现同败，逐用例 0 回退（§4.73）；**15 条 `intl402`**
  修掉后 `intl402` **3416/3425**（`intl402/Temporal` **2071/2071**），余 9 条 = 8 条 ICU4X CLDR
  数据缺口 + 1 条参考实现同败的 `Locale.getNumberingSystems/selected-outputs`（§4.74）；
  **14 条 `built-ins/Temporal`** 修掉后 **4617/4628**、实验模式 `built-ins` **23122/23142**，
  余 11 条是参考同败的非法 IANA 标注（§4.75）。promised 仍 4197、internal 1230 → **1243**。
- 工作树：v1.1.1 发布提交（tag 指向它）之后是记录发布验证的单独文档提交（操作与
  1.0.1/1.0.2/1.1.0 相同），再之后是 `a8eaf23`（clippy 测试模块位置，见 §6.3）与它的
  文档提交、再之后是 `b243a55`（`for…in` 去掉三处二次复杂度 + `overflow_array.rs` 计时测试
  改 min-of-reps，见 §6.5h）与它的文档提交、再之后是 `3135e06`（用 rustc 1.101.0 重录
  `scripts/execute-size.txt` 基线，见 `docs/p5-plan.md` S3.2 续）与三份 CI 记录提交
  （`ddec3bb`/`e504509`）、再之后是 `4300277`（逐键枚举改走 `PropertySnapshot`，见 §6.5i）
  与它的文档提交 `5e2c3fe`、再之后是 `c829c00`（属性表插入/删除改走键索引，见 §6.5j）
  与它的 CI 记录提交。`main` 与 `gh/main`、
  `gitee/main` 一致，不移动任何已发布 tag。
- **2026-12-31 `for…in` 与 execute-size 基线之后的 CI 状态**：`b243a55` + `190b1a4` 的
  run **52866369190** 12/12 job 全绿（含 `engine (macos-latest)` 与
  `host gate (macos-latest)`），`commit-msg` run 52866369374 绿；旧 run 52692843384
  （`54b0342`）的 `engine (macos-latest)` 正是被 `overflow_array.rs` 的
  `Object.keys grew quadratically: [3, 38]` 假红，修法见 §6.5h（4）。用 1.101.0 重录基线的
  `3135e06` 的 run **52869702652** 也是 12/12 绿、`commit-msg` 52869702536 绿。
  `e883faa`（§0 工作树那一行）的 run **52870656243** 第一次 `engine (macos-latest)`
  排队约 15 分钟后被 GitHub 取消（`cancelled`，无步骤输出、不是测试失败），
  `gh run rerun 52870656243 --failed` 后 attempt 2 12/12 绿，`commit-msg` 52870656320 绿；
  `host gate (macos-latest)` 两次都成功。`ddec3bb`（把本节写进 §0）的 run **52873449354**
  同样第一次是 macOS 作业被取消：`engine (macos-latest)` 1 分钟就绿，`host gate (macos-latest)`
  排了 15 分钟没有步骤输出、被 cancelled（`gh run rerun 52873449354 --failed` 后 attempt 2
  12/12 绿，`commit-msg` 52873449369 绿）。**模式**：2026-12-31 起的这两个 run 里 GitHub
  的 macOS runner 排队 ~15 分钟后被取消，**不是测试失败**；`gh run view --json jobs` 看到
  `cancelled` 且 `steps` 为空就 `--failed` 重跑。`4300277` + `5e2c3fe` + `e108afd`
  （`Object.keys` 快照那次）的 run **52913265434** 一次 12/12 全绿（含两个 macOS 作业），
  `commit-msg` 52913265459 绿。`c829c00`（属性表键索引那次）的 run **52923650697** 一次
  12/12 全绿（含两个 macOS 作业），`commit-msg` 52923650778 绿。随后 `bb34fb1`（把本节与 §0 工作树写进文档）的 run **52924516372**
  也一次 12/12 全绿，`commit-msg` 52924516238 绿。`e65d1ee`（把 run 52924516372 写进文档）的
  run **52926084429** 又是同一个模式：`engine (macos-latest)` 排队后被 cancelled（无步骤输出），
  `gh run rerun 52926084429 --failed` 后 attempt 2 12/12 绿，`commit-msg` 52926084471 绿。
  再下一个记录提交 `f179c3d` 的 run **52928474573** 同样：这次是 `host gate (macos-latest)`
  被 cancelled，`--failed` 重跑后 attempt 2 12/12 绿。**文档提交也会触发整套 CI，所以
  "只改文档"的提交一样要走一次这个循环；不要在文档提交里做最后一步的收尾。**
  **12 个 job 的名单**：`engine`×3、
  `host gate`×2、`host (windows-latest)`、`msrv`×3、`clippy feature matrix`×4。
- **v1.1.1 之后 `main` 上修了一次 CI 红（2026-12-30）**：推送 v1.1.1 后 CI 七个 job 红
  （run 52689037141 / 52690366245），根因是 CI 的 stable 解析到 1.101.0、其
  `clippy::items-after-test-module` 在 `-D warnings` 下命中 `crates/quickjs-host/src/fds.rs`
  与 `crates/quickjs-intl/src/temporal/duration.rs` 的 mid-file 测试模块——本地 MSRV 1.100.1
  看不见。修法只是把两个文件的 `#[cfg(test)] mod …` 移到文件末尾（提交 `a8eaf23`），无行为/
  API 改动，**不重发 crates**（已发布的 1.1.1 包内容与行为不变）；验证：
  `RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` exit 0、四个 clippy 组合 exit 0
  （`/tmp/v1.1.1-ci-fix-check.log`）。记录与教训见 §6.3。
- 发布校验（2026-12-30，v1.1.1）：annotated tag `v1.1.1`（对象
  `e1630ee6d1b31b833a5a92bf451b5c61b0d60831`）→ release commit
  `bf70c2d27669f41171f4018ac62ed3067cf15762`，已推到 `gh` 与 `gitee`；GitHub release
  <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.1>；七个 crate 的 crates.io
  API 逐项确认 `1.1.1` 且未 yank（`/tmp/v1.1.1-cratesio.log`）；干净安装冒烟在两个独立临时
  项目 `/tmp/v1.1.1-smoke`（`quickjs-pure` + `quickjs-intl`，只依赖 crates.io 的 `=1.1.1`
  包、无 path）与 `/tmp/v1.1.1-smoke-capi`（`quickjs-capi`）中、独立
  `CARGO_HOME=/tmp/v1.1.1-cargo-home` 下完成：`quickjs-pure` 编译并运行通过（`2-4-6`），
  `quickjs-intl` 编译并调用通过（`intl=true temporal=false`），`quickjs-capi` 编译并运行
  通过（`JS_NewRuntime`/`JS_NewContext`/`JS_FreeContext`/`JS_FreeRuntime`），cargo metadata
  确认七个包来源均为 crates.io（`/tmp/v1.1.1-install-smoke.log`）。一次运行完成：
  `release.sh` 建 tag、把 main 与 tag 推到 gitee 与 gh、建 GitHub release、
  `publish.sh --upload` 按依赖序发布七个 crate，无需中断恢复
  （`/tmp/v1.1.1-release.log`）；`./scripts/check.sh` exit 0 在发布提交 `bf70c2d` 上测得
  （`/tmp/v1.1.1-check.log`）。
- 发布校验（2026-12-29，v1.1.0）：annotated tag `v1.1.0`（对象
  `a46e7dce0ac2a250a0ad997a9cd07f6888d541e2`）→ release commit
  `907effd1afe994bcfb171b8c4201d6ec9d2d82ed`，已推到 `gh` 与 `gitee`；GitHub release
  <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.0>；七个 crate 的 crates.io
  API 逐项确认 `1.1.0` 且未 yank（`/tmp/v1.1.0-cratesio.log`）；干净安装冒烟在两个独立临时
  项目 `/tmp/v1.1.0-smoke`（`quickjs-pure` + `quickjs-intl`，只依赖 crates.io 的 `=1.1.0`
  包、无 path）与 `/tmp/v1.1.0-smoke-capi`（`quickjs-capi`）中、独立
  `CARGO_HOME=/tmp/v1.1.0-cargo-home` 下完成：`quickjs-pure` 编译并运行通过（`2-4-6`），
  `quickjs-intl` 编译并调用通过（`intl=true temporal=false`），`quickjs-capi` 编译并运行
  通过（`JS_NewRuntime`/`JS_NewContext`/`JS_FreeContext`/`JS_FreeRuntime`），cargo metadata
  确认七个包来源均为 crates.io（`/tmp/v1.1.0-install-smoke.log`）。一次运行完成：
  `release.sh` 建 tag、把 main 与 tag 推到 gitee 与 gh、建 GitHub release、
  `publish.sh --upload` 按依赖序发布七个 crate，无需中断恢复
  （`/tmp/v1.1.0-release.log`）；`./scripts/check.sh` exit 0 在发布提交 `907effd` 上测得
  （`/tmp/v1.1.0-check.log`）。
- 发布校验（2026-12-25，v1.0.2）：annotated tag `v1.0.2`（对象
  `12a5ef0fcf058fcb5ce63bb846bf2aae99449c7a`）→ release commit
  `f7c00b3fba508857d2b793253b777e8bd371e751`，已推到 `gh` 与 `gitee`；GitHub release
  <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.2>；七个 crate 的 crates.io
  API 逐项确认 `1.0.2` 且未 yank（`/tmp/v1.0.2-cratesio.log`）；干净安装冒烟在独立临时项目
  `/tmp/v1.0.2-smoke`、独立 `CARGO_HOME=/tmp/v1.0.2-cargo-home` 中只依赖 crates.io 的
  `=1.0.2` 包（无 path），`quickjs-pure` 编译并运行通过（`2-4-6`），`quickjs-intl`
  编译并调用通过、`quickjs-capi` 编译通过，cargo metadata 确认七个包来源均为 crates.io
  （`/tmp/v1.0.2-install-smoke.log`）。发布中断与恢复：`release.sh` 把 tag 推到分支的
  `branch.main.remote`（这里是 `gitee`），随后 `gh release create` 因 tag 尚未在 GitHub 上
  而失败；手动 `git push gh main && git push gh v1.0.2` 后重跑 `release.sh`，它跳过已存在
  的 tag/push，创建 release 并发布七个 crate，未移动或重建 tag（`/tmp/v1.0.2-release.log`）。
- `release.sh` 双远端修复（2026-12-25，v1.0.2 之后）：根因是脚本只认 `branch.main.remote`
  （`gitee`），把 tag 只推到 Gitee 后再调 `gh release create`，GitHub 上还没有那个 tag。
  现在脚本独立发现 URL 指向 `github.com` 的远端（`gh` 优先，找不到就报错退出），
  `main` 与 tag 都推到分支远端和 GitHub 远端两个（各自的 tag 状态单独探测，重跑时只补
  缺的那个），`gh release view/create` 一律带 `--repo <owner/repo>`；preflight 对每个远端
  单独检查"main 没落后的 commit"。验证：沙盒里用两枚裸仓库当 `gitee`/`gh`、stub `gh`
  记录调用，覆盖了正常首发（两个远端都出现 `refs/tags/v1.0.2`，且 `gh release create`
  在推送之后）、只推了 gitee 的中断恢复（只推 `gh` 再建 release）、全部已存在时的幂等重跑
  （不 push 不建 release）、`main` 落后于远端时拒绝发布、GitHub 远端不叫 `gh` 时仍能发现；
  真实仓库 `./scripts/release.sh --dry-run` exit 0：`push remote: gitee`、
  `GitHub remote: gh (qiuzhanghua/quickjs-rs)`，tag 在 local/gitee/gh 三处均为
  `exists (12a5ef0)`，GitHub release 与 crates.io 1.0.2 均已存在，push 与 release 段全部
  skip，未改动任何东西（`/tmp/release-sh-dryrun.log`）。
- S1 整批验收（2026-12-25，随 v1.0.2 发布）：默认 `test/built-ins` 18406/18406 对
  `docs/test262-baseline.txt.gz` 差分 +0/−0、`test/language` 23740/23740 对
  `docs/test262-language-baseline.txt.gz` 差分 +0/−0；`test/staging` 1348/1384 对参考实现
  （1310/1383）parity gap 仍为 0；feature 全开 + `--experimental` 的 `built-ins`
  23040/23040、`staging` 1350/1387（37 fail：36 wrong + 1 hang）、`intl402` 3386/3394（8 条
  已知 CLDR）无新增差异；bench ① 14/14 至少 0.10×、③ exit 4 仅作诊断；outcome 与日志在
  `/tmp/s1accept/`。`alloc_failure` 26 个测试通过，记录见 `docs/s1-allocation-inventory.md`
  与 `docs/p5-plan.md` 的 S1 整批验收记录。
- 发布校验（2026-12-23，v1.0.1）：annotated tag `v1.0.1`（对象
  `e577fe3d1208a3c3ea130f28e8ff0fd9ad0198a6`）→ release commit `8147aae`；GitHub release
  <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.1>；七个 crate 的 crates.io
  API 逐项确认 `1.0.1` 且未 yank（`/tmp/v1.0.1-cratesio.log`）；干净安装冒烟在独立临时
  项目/独立 `CARGO_HOME` 中只依赖 crates.io 的 `=1.0.1` 包（无 path），`quickjs-pure` 编译
  并运行通过，`quickjs-capi` 与 `quickjs-intl` 编译通过，cargo metadata 确认七个包来源均为
  crates.io（`/tmp/v1.0.1-install-smoke.log`）。当时 crates.io 的最新版本为 `1.0.1`，
  `quickjs-pure` 1.0.1 的 README Status 已为 `1.0 API frozen 2026-12-23.`；1.0.0 页面仍保留
  旧 README，不能修改。当前最新版本是 1.1.0。
- 发布校验（2026-12-23，v1.0.0）：annotated tag `v1.0.0` → release commit `0345967`；
  GitHub release <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.0>；七个 crate
  的 crates.io API 逐项确认 `1.0.0` 且未 yank；干净安装冒烟在独立临时项目/独立
  `CARGO_HOME` 中只依赖 crates.io 的 `=1.0.0` 包（无 path），`quickjs-pure` 编译并运行通过，
  `quickjs-capi` 与 `quickjs-intl` 编译通过，cargo metadata 确认七个包来源均为 crates.io。
- 发布链中断与恢复（v1.0.0）：首次运行在 `quickjs-compile` 验证阶段因 `CARGO_HOME` 位于工作区外、
  沙箱拒绝写缓存而失败（当时已发布 `quickjs-gc` / `quickjs-parse` / `quickjs-regexp`）；
  获得 `danger-full-access` 后重跑，脚本识别已发布的三个 crate 并跳过，其余四个发布成功，
  未重复上传，`v1.0.0` tag 未移动或重建。
- 发布校验（历史，v0.29.19）：annotated tag `v0.29.19` → release commit `7647659`；GitHub
  release <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v0.29.19>；7 个 crate 的
  crates.io API 逐项确认 `0.29.19` 且未 yank
- 远端：`gh` = `git@github.com:qiuzhanghua/quickjs-rs.git`

> **这台 Linux 上现在有 `target/release`，也有 `tc39/test262` 的完整 checkout**
> （pin 在 **`3bdf15a6`**（2026-12-29 从 `380d42b7` 换过来），`harness/` 与 `test/temporalHelpers`
> 等 43 个 harness 文件都在，完整克隆不是 sparse）——v0.26.0 之后的数字
> 都是在这里量的。
> `scripts/verify-claims.py` **47 个数字全对**。新机器照 §5.1 重建。

> 这份文档曾经有两份：根目录这份（当前状态）和 `docs/handoff.md`（停在 v0.14 的历史版）。
> 两份并存本身就是坑——接手者按 README 的指引读到的是**旧的那份**，在里面找一个根本不
> 存在的章节号。已在 v0.16.9 合并，`docs/handoff.md` 删除。**不要再建第二份。**

---

## 1. 项目与本轮目标

纯 Rust 重写的 QuickJS。工作区六个 crate，主 crate 是 `crates/quickjs-pure`（lib 名 `quickjs`），
另有一个 `crates/quickjs-intl`（locale/Temporal 数据，**唯一的第三方依赖入口，两个 feature 都默认关**）。

本轮的目标一直是同一句话：**按失败签名聚类持续修 test262 失败用例**，每轮修完 → 全量实测 →
`./scripts/check.sh` → CHANGELOG + 版本号 → 发布。用户明确说过"不用问，继续做"。

**这句话在 v0.17.44 之后需要改口径**：`test/language` 已经是 23740/23740，主套件里没有失败
可聚了；`Temporal` / `Intl` 在 v0.25.0 收口（`intl402` 余 8 条全是 CLDR 数据缺口）。P1 M17
（平帧）已在 v0.29.6 完成。**P2 已在 v0.29.14 清零**：`test/staging` 中参考实现 PASS、我们
FAIL 的 parity gap 从 78 条降到 0，C1–C7 全部完成（清单与完成判据见
[`docs/p2-plan.md`](docs/p2-plan.md)）。**P3 的固定清单在
[`docs/p3-plan.md`](docs/p3-plan.md)**：S1（Rust 宿主回调 / 解析器，v0.29.15 完成）、
S2（C ABI 全部 `extern "C"` 入口的 `catch_unwind` 边界，v0.29.16 完成）、
S3（执行期与资源压力 fuzz，v0.29.17 完成）。**P3 三批全部完成**。**P4 的固定清单在
[`docs/p4-plan.md`](docs/p4-plan.md)**：S1（`global:write` 收口，v0.29.18 完成）、
S2（对 11 条低于 0.25× 的用例做成本测量并给 go/no-go，v0.29.19 完成并判 no-go，发布验收
③ 未通过）、S3 未授权。
**注意 NFR-2 ②（离散度）已于 2026-12-21 放弃，不应再作为 P3 的验收项。**

**常规流程是每轮都必须真的发布**（push + tag + GitHub release + crates.io 七个 crate）。
曾经有过"提交了但忘了发"的情况，用户会问。v0.29.19 已发布，1.0 候选先提交为 `9c3309f`；
**用户于 2026-12-23 明确授权完整 S0 发布**，发布提交 `0345967` 把版本、依赖 pin 与文档升到
`1.0.0`，随后推送、运行 `scripts/release.sh` 并完成 tag、GitHub release、7 个 crate 与干净
安装的验证。条件 5 由紧随其后的单独文档提交关闭。1.0.1 文档修正 patch 随后发布
（发布提交 `8147aae`，annotated tag `v1.0.1`）。**P5 S1.3 随后获授权并完成，S1 整批
验收于 2026-12-25 通过，随 v1.0.2 发布**；2026-12-28/29 完成的 S1.4、S2、S3、S4 随
**v1.1.0** 发布，`CHANGELOG` 顶部是 `## v1.1.0` 段（P5 到此全部完成）。

## 2. 当前数字（已实测，非估算）

两个套件分开报，**从不相加**：

| | `test/built-ins`（标准库） | `test/language`（语言本身） |
|---|---|---|
| 用例总数 | 24008 | 23987 |
| **可运行中通过** | **18497（99.95%）** | **23893（99.99%）** |
| 可运行中失败 | **9** | **2** |
| 跳过 | 5502 | 92 |

这 9 + 2 条可运行失败全部来自 2026-12-29 换 pin（`380d42b7` → `3bdf15a6`）带进来的新文件，
**参考实现 `oracle/quickjs-master/qjs` 在同一条上同样失败**：8 条 `RegExp/buffer-boundaries`
（新提案 `regexp-buffer-boundaries`，runner 没有该 feature 标签故记 FAIL 而非 SKIP）、1 条
`Array/prototype/sort/precise-length-1-no-access.js`、2 条
`language/statements/continue/labeled-continue-label-set*.js`。逐条分类、旧 pin 的 18406 +
23740 逐用例 0 回退、以及不进基线的 `staging`/`intl402`/实验模式数字都在
`docs/test262-status.md` §4.73。

```bash
# 两个数字的来源（都要跑，别只跑一个）
./target/release/test262 --root $T262 --dir test/built-ins  --show-failures 0 --outcomes /tmp/bi.txt
./target/release/test262 --root $T262 --dir test/language   --show-failures 0 --outcomes /tmp/la.txt
```

`test/built-ins` 从 v0.17.15 到换 pin 前（`380d42b7`）一直是 100%，**任何一轮都不能把它
弄红**；换 pin 后（`3bdf15a6`）是 18497/18506，9 条失败全是新文件、参考同败（见上）。
真值校验器是 `scripts/verify-claims.py`，它拿 README 里发布的数字与这两个 gz 基线对账。

### 从 v0.17.44 到 `main`：语言套件收口之后，范围扩到 `Intl` 与 `Temporal`

`test/language` 在 v0.17.44 就到了 **23740/23740**，此后到换 pin 前没有失败用例可修。
之后的 38 个提交一个失败都没修（因为分母里没有），做的是三件事：把承诺面量出来、把
`Intl` 接上、把 `Temporal` 接上。换 pin 后（`3bdf15a6`）是 23893/23895，2 条失败是新的
label-set 用例、参考同败。

| 版本 | 是什么 | 数字 |
|---|---|---|
| v0.17.44 | **语义**：`import.meta` 每模块一个、生成器方法保留 `prototype`、`with` 的绑定与 `this`、`PutValue` 之前的一步、模块图两趟 | `language` +59 / −0 → **23740（100%）** |
| v0.17.45–v0.17.49 | 工具与性能，语义一行没动：`-T` 从"解析了从来没读过"变成真的跟踪；NFR-2 两处回归；`object:allocate` 剩下的 13%；`qjs --dump-bytecode`（NFR-9 收尾，当天抓到 `catch` 块没重置完成值）；realm 里两段 JS 改成 build 时预编译字节码（`-e '1+1'` 32.8M → **8.0M** 条指令） | 两个套件不动 |
| v0.18.0 | **承诺面第一次被量出来**：`scripts/api-surface.py` + `docs/api-surface.txt` + `check.sh --check`，快照切成 **2768 promised / 1109 internal**，32 个 enum 加 `#[non_exhaustive]`（14 个故意不加） | — |
| v0.18.1 | **不可变 `ArrayBuffer` 提案整族**：三个属性 + `IsImmutableBuffer` 的九处拒绝 + C ABI 两个入口 | `built-ins` 18351 → **18406** |
| **v1.1.1** 换 pin（2026-12-30 发布） | **test262 `380d42b7` → `3bdf15a6`**，整套基线重录；没有引擎改动、跳过判据一条没动 | `built-ins` 18406/18406 → **18497/18506**（9 FAIL，参考同败）、`language` 23740/23740 → **23893/23895**（2 FAIL，参考同败）；逐用例 0 回退 |
| v0.19.0 | M14 期 0：`Intl` 进范围。**这一版没有任何 ECMA-402 行为**，落的是地基与开关；版本号跳 0.19 是因为 **MSRV 1.85 → 1.100** | — |
| v0.20.0 / v0.20.1 | M14 A 期：`Intl` + `Intl.Locale` 可用；补 locale 敏感大小写与两个真 bug | — |
| v0.21.0 | M14 B 期：`Intl.NumberFormat` 2/250 → **246/250** | `intl402` 412 → 464 |
| v0.22.0 | M14 C+D 期：`DateTimeFormat` 138/180 → **179/180**、`supportedValuesOf` 0/25 → **21/25**、`Collator` **64/64**、`PluralRules` **52/52**、`ListFormat` **80/80**、`RelativeTimeFormat` **79/79** | `intl402` → **958**（当时的分母 1272） |
| M13 A 期 | `Temporal` 命名空间 + `Instant` + `Now` | `built-ins/Temporal` **537/538**（门禁 95%，过） |
| M13 B/C 期 | 五个 `Plain*` 的类型方法、`order-of-operations` 重排、`toLocaleString` 接 `Intl.DateTimeFormat` | 五目录 **2614/2637**，D 期开工时全目录 3565/4626 |
| **v0.23.0** | **M13 D/E/F 期收口**：`ZonedDateTime` 全量（+811/−1）、`Duration` 545/545 与 `relativeTo` 属性袋（+249/−0）、Temporal 的 `toLocaleString` 接 `Intl`（`intl402/Temporal` 1304 → **2050/2051**）、13 条参考缺陷逐条复跑全过、`JS_AddIntrinsicIntl/Temporal` 按 feature 答 `0`/`−1` | `built-ins/Temporal` **4626/4626**、`intl402/Temporal` **2050/2051**（**6676/6677，参考过 6664**）、整个 `intl402` **3071/3394** |
| **v0.24.0** | **M14 E 期**：`Intl.Segmenter`（§18，77/77）、`Intl.DisplayNames`（§12，56/56）、`Intl.DurationFormat`（§1.1，110/110）；`Duration.prototype.toLocaleString` 接上 `DurationFormat`；顺带修 **含未配对代理项的串互相判等**、**`formatToParts` 对字符串丢精度**、**单位名没有复数** | `intl402` **+239/−0** → **3310/3394**（97.5%）、`intl402/Temporal` **2051/2051** → 两个 Temporal 套件 **6677/6677** |
| **v0.25.0** | **M14 F 期**：`Intl.Locale-info` 七个 `getX`（64/67）、零散 17 条里修掉 12（`toLocaleString` 转发 / `localeCompare` 走 `Collator` / `Date` 非有限值 / `supportedValuesOf` 交叉校验 / `-t-` 扩展 / 重复单例）；`--memory-limit` 覆盖按元素个数循环的 builtin；分配失败走 `InternalError` | `intl402` **+76/−0** → **3386/3394**（99.8%）、`intl402/Locale` 121 → **186/189**；两个主套件 +0/−0 |
| **v0.26.0** | **NFR-2**：把「每条记录 2.3×」在 Linux 上拆开——**2.1× 指令 × 1.33× IPC**，都在三个融合臂的臂体里（`put_loc` 26.4% 指令、`read_loc`+`to_number` 19.8% 周期 / 2.0% 指令）；三个臂改成按引用读、就地写、`numbers_lt` 四组合自比，**不改分派形状** | `dispatch:empty-loop` **0.37 → 0.68×**（249 ms 对参考 171 ms）；每条记录 81.15 → **52.11** 指令、22.15 → **11.03** 周期、IPC 3.65 → **4.69**（参考 4.86），墙钟 0.4755 → **0.2367 s**；两个主套件 +0/−0 |
| **v0.27.0** | **NFR-2**：把每迭代 **208 条指令**用静态 trace 按桶数清（`perf annotate` 的样本有 skid，不能用），发现**槽位解析 47 条（22.6%）**里「捕获表查表」三项是**编译期的答案**；`predecode_with_capture` 让融合只覆盖未捕获槽位，臂体改用 `plain_loc`/`plain_loc_mut`/`plain_arg`（`debug_assert!` + 三条新单元测试守契约），**分派形状与 `unsafe` 一条没动** | `dispatch:empty-loop` **0.68 → 0.90×**（发布树 191 ms 对参考 170 ms）；每迭代 208 → **166 条**，每条记录 52.11 → **41.61** 指令、11.03 → **8.68** 周期、IPC 4.69 → **4.80**（参考 4.88）→ **1.07× 指令 × 0.98× IPC**；两个主套件 +0/−0 |
| **v0.27.1** | **第一次全量跑 `test/staging`**：跑器只认流式 YAML 序列（+107 例）、`RegExp.prototype.toString`/`test` 不是 generic、`eval` 里的 `new.target` 越界 | `staging` 1091/1385 → **1200/1384**（+109/−0）；`built-ins`/`language`/`intl402` 不变 |
| **v0.28.0** | **`eval` 的绑定沿闭包链转发**（`forward_eval_captures`：声明帧标 `is_captured`、逐层 `ensure_closure`、site 改成 `captured` 读 `env.cells`），顺带修「命名函数表达式的自名对嵌套 `eval` 不可见」；字节码格式 **10 → 11** | `staging` 1200 → **1205/1384**（+5/−0）、上游差分 **90 → 91/97**；两个主套件 +0/−0、`intl402` 3386/3394 不变 |
| **v0.28.1** | **引用构造补查闭包自带的 `eval_scope`**：`global_reference` 漏了 `ClosureEnv::eval_scope`，于是 eval 造出来的闭包**读**捕获变量对、**写**却落进 `globalThis`（`get_global`/`put_global` 都在查那张表，只有引用构造不查） | `staging` 1205 → **1206/1384**（+1/−0）；两个主套件 +0/−0、`intl402` 与上游差分 91/97 不变 |
| **v0.28.2** | **eval 自己的 `var` 对它造出来的闭包可见**：`EvalScope` 成为唯一那张表（`names` 改 `RefCell`、加 `parent` 链），替掉「值一张、cell 一张」 | `staging` 1206 → **1217/1384**（+11/−0）；两个主套件 +0/−0、`intl402` 与上游差分不变 |
| **v0.28.3** | **数组元素属性簇**：`elements_configurable` 与 `elements_writable` 拆开、`element_is_locked` 只看 `[[Writable]]`、收缩 `length` 取**最高**阻挡下标、`array_set` 同步属性表；`Array.from`/`concat` 的读序与读次数对齐规范 | `staging` 1217 → **1229/1384**（+12/−0）；两个主套件 +0/−0、`intl402` 3386/3394 与上游差分 91/97 不变 |
| **v0.28.4** | **`with` 里声明的函数看见那个对象、直接 `eval` 的 `arguments` 是调用者那个**，外加 `Function.prototype` 四处偏差 | `staging` 1229 → **1243/1384**（+26/−0）；两个主套件 +0/−0、`intl402` 与上游差分不变 |
| **v0.28.5** | **`super.x` 可以当解构 / `for-of` 的赋值目标**；补上 `rot4l`/`rot5l` | `staging` 1243 → **1245/1384**（+2/−0）；其余不变 |
| **v0.28.6** | **`RegExp.prototype.source` 转义 `/…/` 里放不下的字符**（只转 `/`、`\n`、`\r`，其余原样） | `staging` 1245 → **1248/1384**（+3/−0）；其余不变 |
| **v0.28.7** | **`ToPropertyDescriptor` 走 `HasProperty` + `Get`**（顺序 `value,writable,enumerable,configurable,get,set`）、trap 只收被命名的字段、模式里计算键之后的属性不再读到 `undefined`（`get_array_el2`） | `staging` 1248 → **1252/1384**（+4/−0）；其余不变 |
| **v0.29.0** | **`eval` 的三项能力按词法位置答**：`Function` 新增 `new_target_allowed`/`super_allowed`/`super_call_allowed`，编译期按 `FnState` 填（箭头三项全继承、方法由 `method_pending` 标、派生构造额外给 `super()`、字段初始化器/静态块只给 `super.x`），运行期只读最内层帧那份拷贝，经 `EvalCapabilities` 传给 eval 自己的 `Function`（嵌套 eval 因此也继承）；派生构造的 `this` 读那个局部 cell；`eval` 出错也恢复调用者环境（拆出 `run_eval_body`）；字段初始化器里的 `eval` 看得见自己那个类名（删掉 `forward_eval_captures` 的 `owner_level == 0` 跳过）；字节码格式 **11 → 12** | `staging` 1252 → **1265/1384**（+13/−0）；两个主套件 +0/−0、`intl402` 3386/3394 与上游差分 91/97 不变 |
| **v0.29.1** | **`instanceof` 的链式查找从 `O.[[GetPrototypeOf]]()` 开始**（§10.3.1 第 6 步第一句），旧代码从 `O` 本身开始，于是 `A.prototype instanceof A` / `B.prototype instanceof B` / `Function.prototype instanceof Function` / `Date.prototype instanceof Date` 全答 `true` | `staging` 1265 → **1266/1384**（+1/−0）；两个主套件 +0/−0、`intl402` 与上游差分不变 |
| **v0.29.2** | **`nip_catch` 只认 `CatchOffset`**（`undefined` 占位不再提前收手，for-of 的 `return` 会调迭代器的 `return()`）、**`for-in` 对非 nullish 先 `ToObject`**（字符串原始值产出下标）、**`PutValue` 用原始 `[[Base]]` 当 receiver**（strict 下 `(10).x = 1` 抛 `TypeError`，sloppy setter 收到原始值 this） | `staging` 1266 → **1270/1384**（+4/−0）；两个主套件 +0/−0、`intl402` 与上游差分不变 |
| **v0.29.3** | **NFR-2 ① 的地板按要求从 0.15× 调到 0.10×**；把 v0.29.2 在 Linux（指纹 D）上的 14 个基准用例重测写进 `docs/m12-plan.md` 指纹 D 续 8（`bench.sh --assert` 14/14 达标，② 离散度仍失败，③ 通过） | 引擎未动；两个主套件、`intl402`、`staging`、上游差分全部沿用 v0.29.2 实测 |
| **v0.29.4** | **P0：`scripts/staging-parity.py`** 把 `test/staging` 按参考实现分类（78 parity gap / 38 ours ahead / 36 both fail）；`BENCH_REPEAT=3` 采样口径写进 §8 | 引擎未动；各套件数字沿用 v0.29.2 实测 |
| **v0.29.5** | **P1 计划：`docs/m17-plan.md`**（平帧布局/七条不变量/`DetachedFrame` 挂起方案/M17.1–M17.3）；记录 `RECYCLE_SLOTS` 8→64 与 args 池化两个无效实验 | 引擎未动；各套件数字沿用 v0.29.2 实测 |
| **v0.29.6** | **M17 平帧落地**：`Interp.values` 共享值栈 + `Frame` 160 字节；生成器挂起帧用 `DetachedFrame`、lazy sloppy `this`、单 `Gc<BytecodeFunction>`、dead-slot 调用与 `LtArgImmJump`；删除旧值缓冲池 | `staging` 1270/1384（+0/−0，78 parity gap 不变）；`built-ins`/`language`/`intl402` 逐用例 −0；bench `call:recursion` **0.20×**、`property:method-call` 0.16×、`global:write` 0.14×、`dispatch:empty-loop` 0.92×；① 14/14、③ 无回归，② 已放弃，④ 只差 `global:write` 一条 |
| **v0.29.7** | **P2 C1**：固定 [`docs/p2-plan.md`](docs/p2-plan.md) 的 C1–C7 定义与 78 条归属；修 9 条内建转换、数值格式与属性描述符 gap（`parseInt`/`parseFloat`/`toExponential`/`Symbol.for`/`Array.join`/`Promise.constructor`/`JSON.stringify`/`ToPrimitive` Date 特判/`Math.atanh`） | `staging` 1270 → **1279/1384**（+9/−0，parity gap 78 → **69**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C2 |
| **v0.29.8** | **P2 C2**：7 条 Object/Proxy/Reflect 属性不变式与 receiver gap；非严格不可解析赋值走全局 `Set`、`propertyIsEnumerable` 转换顺序、Proxy 预捕获 target 与不可配置属性不变式、`GetFunctionRealm` 解包 proxy/bound、Reflect array-like 长度可见 `ToNumber` | `staging` 1279 → **1286/1384**（+7/−0，parity gap 69 → **62**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C3 |
| **v0.29.9** | **P2 C3**：6 条 BigInt/Date/String 数值与文本边界 gap；BigInt 转 `f64` 的 round-to-nearest-even、超大位宽 `asIntN`/`asUintN` 的无分配判断、BigInt 属性键、非 ISO 日期带符号年份、替换模板的长度预测量、上下文相关大小写映射与编译器 atom `HashMap` | `staging` 1286 → **1292/1384**（+6/−0，parity gap 62 → **56**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C4 |
| **v0.29.10** | **P2 C4**：8 条 RegExp 构造顺序、`lastIndex` 重编译、替换 trace 与 Unicode 转义 gap；构造器只做一次 `IsRegExp` 并调整快照/`ToString` 顺序、`exec` 在 `lastIndex` 转换后重取 matcher、`Symbol.replace` 规范顺序、parser 接受 `\u{...}` 代理项与严格模式类内 `-`、`u`/`v` 编译和 `eval` 源转换把原始孤立代理项写成 braced escape | `staging` 1292 → **1300/1384**（+8/−0，parity gap 56 → **48**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C5 |
| **v0.29.11** | **P2 C5**：4 条 Set 集合方法实时数据与可观察顺序 gap；`intersection`/`isSubsetOf` 按实时 `[[SetData]]` 遍历并在每次回调前重读内容、跳过 tombstone、看到追加与重加，`intersection` 去重、`isSubsetOf` 提前停止，`union`/`symmetricDifference` 先取得 keys 迭代器（含 `next` 读取）再复制 receiver | `staging` 1300 → **1304/1384**（+4/−0，parity gap 48 → **44**）；`sm/Set` 7/7；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C6 |
| **v0.29.12** | **P2 C6**：13 条迭代器关闭、Iterator helpers、TypedArray 与显式资源管理 gap；helper 先校验 `_kind` 再写状态，`Iterator.from` 按 `IteratorHasPrototype` 走代理原型链，Map 构造器不在 `IteratorStep` 抛错时关闭迭代器，其他关闭点保留原异常并吞掉取/调 `return` 的错误；TypedArray 元素类型改读内部槽、`from` 处理字符串来源、`set` 在偏移量转换后再查 detached/越界；类静态块复用语句区使 `using` 生效，`await using` 只等待来自 `Symbol.asyncDispose` 的返回值 | `staging` 1304 → **1318/1384**（+14/−0，parity gap 44 → **30**；另修掉 C7 中同根的 1 条）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；下一个批次 C7 剩余 30 条 |
| **v0.29.13** | **P2 C7 余下 30 条中的 26 条**：解析器早期错误（`for await`、一元 `**`、私有名 `in` 优先级、setter rest、属性简写、严格模式程序级八进制与指令序言、`super?.x`）；生成器/async/动态构造器先解析源码再取 `newTarget.prototype`，`%…Function%` 继承 `Function`，`bind` 结果继承目标原型；原生函数 `caller`/`arguments` 走 `%ThrowTypeError%`；`eval` 按运行期是否为初始 `%eval%` 区分直接/间接，`EvalSite` 带完整范围、eval 函数保留自身源码；`with` 查找区分调用者 with 与定义处 with；可选方法调用短路守卫、Annex B `for (var x = init in obj)` 初始化器 | `staging` 1318 → **1344/1384**（+26/−0，parity gap 30 → **4**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；C7 余 4 条，下一批继续 C7 |
| **v0.29.14** | **P2 C7 最后 4 条，P2 完成**：解构赋值里的 `super.x` 目标按 `put_super_value` 顺序准备引用；Annex B 块级函数在参数同名与 `with` 环境里的绑定/复制（预扫描块词法名、块内绑定优先、声明处复制）；`regress-610026` 的 2^21 个空块通过 `block_keys` 常数时间去重、编译器跳过空块、解析器折叠连续空块（保留前 1024 个）与 `For`/`ForIn`/`ForOf`/`Try` 的 AST `Box` 化处理 | `staging` 1344 → **1348/1384**（+4/−0，parity gap 4 → **0**）；`built-ins`/`language` 逐用例 +0/−0；`intl402` 3386/3394 无变化；C7 31/31，P2 完成 |
| **v0.29.15** | **P3 S1：Rust 宿主回调 panic 边界 + 解析器 fuzz / 深嵌套修复**：`HostFn` panic 转 `InternalError`；深度记账移到 `parse_assignment`，一元/幂/赋值递归只在实际递归处计层；`[` 100,000 层栈溢出改为普通语法错误；新增 10,000 次解析的确定性 mutation smoke fuzz 与可选 `scripts/fuzz-compile.py`。**明确不是 NFR-5 全达标**：C ABI 在 S2，执行期 fuzz 在 S3 | 两个主套件、`staging` 逐用例 +0/−0；`host` panic 回归与解析器 `panic_fuzz` 通过；`scripts/check.sh` exit 0 |
| **v0.29.16** | **P3 S2：C ABI panic 边界**：`quickjs-capi` 全部 223 个 `extern "C"` 导出统一经 `ffi::guard`，按返回形状取 fallback；有 context 时记录 pending `InternalError` 且不覆盖已有异常；保留默认 panic hook；`JS_FreeContext` 用空 context 报告、`JS_ExecutePendingJob` 不把输出指针当 context。`ffi.rs` 列入 NFR-6 白名单并逐处带 SAFETY 说明 | `cargo test -p quickjs-capi --lib` 30 passed（ffi 16 个，含逐返回形状与静态导出清单）；`test262`（380d42b73e）逐用例与 v0.29.15 完全相同：built-ins 18406/18406、language 23740/23740、staging 1348/1384（36 both-fail、parity gap 0）、intl402 3386/3394 |
| **v0.29.17** | **P3 S3：执行期与资源压力 fuzz，P3 完成**：默认 `runtime_fuzz` 用 30 个压力片段 + 96 个种子变异 case，加 4 条定向测试，覆盖内存/栈/interrupt 预算；修生成器/async 原生栈溢出、GC 深链递归释放、ArrayBuffer/TypedArray 记账与长度边界、bjson 反序列化 OOM 和 C 分配失败恢复；新增可选 `scripts/fuzz-execute.py` | `./scripts/check.sh` exit 0；bjson 10、symbols 31、gc 26（cycles 12 / deterministic 10 / trace 4）、limits 14、runtime_fuzz 5 passed；`test262`：built-ins 18406/18406、language 23740/23740、intl402 3386/3394 逐用例与 v0.29.16 +0/−0；staging 1348/1384（outcome 与 v0.29.15 基线相同，38 ours ahead、36 both-fail、parity gap 0）；1,000 case 执行 fuzz 0 findings |
| **v0.29.18** | **P4 S1：`global:write` 收口，NFR-2 的 0.15× 阶段完成**：`put_global` 借用代码对象里固定不变的全局名，不再每次写入都克隆 `String`，普通 `var` 不再查 `lexical_consts`；没有 `with`/`eval` 环境时先走纯净全局写缓存，未命中回落完整路径。**没有引入 `unsafe`**，未改派发、取指、参数缓冲或帧缓存 | `./scripts/check.sh` exit 0；`BENCH_REPEAT=3 ./scripts/bench.sh --assert` 通过（`global:write` 428 → 330 ms、0.14× → **0.20×**，14/14 达 0.15×，③ 无回退）；`built-ins` 18406/18406、`language` 23740/23740、`intl402` 3386/3394（8 条已知 CLDR）；`staging` ours 1348/1384、ref 1310/1383，parity gap 0、ours ahead 38、both fail 36 |
| **v0.29.19** | **P4 S2：11 条低于 0.25× 的成本测量与 no-go**：新增可重放的 records/分配/profile/成本脚本与两份 TSV，记录逐 case 的指令、周期、IPC、分配、墙钟、自耗和共享桶；按判据判 no-go，S3 未授权。**没有引擎改动**，`0.25×` 仍为 3/14 | `./scripts/check.sh` exit 0；`test262` built-ins 18406/18406、language 23740/23740、intl402 3386/3394（8 条已知 CLDR）、staging 1348/1384，四个套件逐用例与 v0.29.18 完全相同（parity gap 0）；`BENCH_REPEAT=3 ./scripts/bench.sh --assert` 本机多次 exit 4，最后一次完整运行 `dispatch:empty-loop` 0.75×（记录 0.92×）、`call:recursion` 0.16×（记录 0.20×）、`string:concat` 0.60×（记录 0.76×）低于容差下限，其余 11 条通过；v0.29.18 tag 同样重建 empty-loop 也是 0.76×，不是本版引擎回退；14/14 仍 ≥0.15×、`0.25×` 仍为 3/14 |
| **v1.1.1** | **换 test262 pin 的 patch**：pin `380d42b7` → `3bdf15a6`、两份基线重录，并修掉新 pin 暴露的 29 条失败（15 条 `intl402`：`[[BoundFormat]]` 缓存、IXDTF 字符串路径拒绝 `islamic` 标注、`ZonedDateTime.equals` 对四个 split legacy zone 按名字比较、`PluralRules`/`NumberFormat` 的精确十进制 `ToIntlMathematicalValue`；14 条 `built-ins/Temporal`：`PlainTime` 日期歧义按文法复核、`Duration.from` 拒绝超 `i64::MAX` 分量与重复设计符、属性袋缺必需字段先抛 `TypeError`）。**没有公开 API 增量**（promised 仍 4197、C ABI 仍 223 个导出、internal 1230 → **1243**），所以取 patch | 默认 `built-ins` **18497/18506**（9 FAIL，参考同败）、`language` **23893/23895**（2 FAIL，参考同败）、`staging` **1348/1384**（parity gap 0）、`intl402` **3416/3425**（`intl402/Temporal` **2071/2071**）、`built-ins/Temporal` **4617/4628**、实验模式 `built-ins` **23122/23142**；`./scripts/check.sh` exit 0、verify-claims 47/47、api-surface 4197 promised + 1243 internal；逐条见 发布提交 `bf70c2d`，annotated tag `v1.1.1`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.1)；七个 1.1.1 crate 未 yank；干净安装（`quickjs-pure` 运行、`quickjs-intl` 调用、`quickjs-capi` 运行）与 metadata 来源校验通过；`docs/test262-status.md` §4.73–§4.75 |
| **v1.1.0** | **P5 收尾 minor**：按提案新增公开 `Gc::try_new` / `GcAllocError`（promised 4194 → **4197**、internal 1180 → **1230**）；`>= ARRAY_ELEMENT_LIMIT` 的数组索引改存 `ObjectData.overflow: BTreeMap` 并计入 heap 与 `--memory-limit`；`scripts/check.sh` 增 `intl`/`temporal`/`intl,temporal` 三个 clippy 组合 + CI `clippy-features` 矩阵 job、`scripts/execute-size.py` 的 +2% 符号字节硬门禁；修 S4 test262 重钉试跑里的 7 条真失败（`substr` length 转换与 panic、`Reflect.set` 不可扩展数组、`Object|Map.groupBy` 迭代器关闭、`Iterator.prototype.drop`），**不换 pin**。C ABI 223 个导出与 test262 数字不变 | 发布提交 `907effd`，annotated tag `v1.1.0`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.0)；七个 1.1.0 crate 未 yank；干净安装（`quickjs-pure` 运行、`quickjs-intl` 调用、`quickjs-capi` 运行）与 metadata 来源校验通过；默认 `built-ins` 18406/18406、`language` 23740/23740、`staging` 1348/1384（parity gap 0）、`intl402` 3386/3394 逐用例不变；隔离 checkout 3bdf15a6 重跑只有那 7 条 FAIL→PASS；bench ① 14/14 ≥0.10×、③ exit 4（豁免、仅作诊断）；`./scripts/check.sh` exit 0、verify-claims 47/47、api-surface 4197 promised + 1230 internal |
| **v1.0.2** | **P5 S1.3：分配失败边界 patch**：C2 稠密数组、C3 属性表、C4 `Map`/`Set`、C5 字符串、C6 解析、C7 编译、C8 RegExp、C9 批量临时数组、C10 调用帧/参数的分配失败改为可 catch 的 `InternalError: out of memory`；公开 API/C ABI/test262 数字不变，内部项 1125 → 1180；C1 `Gc::new` 与 C11/C12 是保留 abort 边界 | 发布提交 `f7c00b3`，annotated tag `v1.0.2`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.2)；七个 1.0.2 crate 未 yank；干净安装（`quickjs-pure` 运行、`quickjs-capi`/`quickjs-intl` 编译）与 metadata 来源校验通过；S1 整批验收：两个主套件逐用例 +0/−0、staging parity gap 0、intl402 与实验模式无新增差异；bench ① 14/14 ≥0.10×、③ exit 4；`./scripts/check.sh` exit 0、verify-claims 47/47、api-surface 4194 promised + 1180 internal |
| **v1.0.1** | **文档修正 patch**：把 1.0.0 之后的 crate README/bench 文档更正装进发布包；没有引擎、公开 API、C ABI 或 test262 数字改动 | 发布提交 `8147aae`，annotated tag `v1.0.1`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.1)；七个 1.0.1 crate 未 yank；crates.io 最新版本 1.0.1，`quickjs-pure` 1.0.1 的 README Status 已是 `1.0 API frozen 2026-12-23.`；干净安装（`quickjs-pure` 运行、`quickjs-capi`/`quickjs-intl` 编译）与 metadata 来源校验通过；`./scripts/check.sh` exit 0、verify-claims 47/47、api-surface 4194 promised + 1125 internal |
| **v1.0.0** | **P5 S0：API 冻结后的第一个稳定版，条件 5 关闭**：API surface 冻结在 4194 promised / 1125 internal；C ABI 223 个导出不变；`Date.prototype.toTemporalInstant` 仅在 `temporal` + `--experimental` 可见；NFR-2 ③ 豁免为 1.0 门禁、仅作诊断 | 发布提交 `0345967`，annotated tag `v1.0.0`，[GitHub release](https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.0)；七个 1.0.0 crate 未 yank；干净安装冒烟（`quickjs-pure` 运行、`quickjs-capi`/`quickjs-intl` 编译）与 cargo metadata 来源校验通过；`./scripts/check.sh` exit 0、API 4194 promised + 1125 internal、verify-claims 47/47；test262 口径与 v0.29.19 相同（built-ins 18406/18406、language 23740/23740、intl402 3386/3394、staging 1348/1384）；bench ① 14/14 ≥0.10×、最慢 0.14×，③ exit 4（2 条低于记录值）；已发布 tag/包内旧 bench 表述不可改，GitHub release notes 与 main 已更正 |

**多了两个不进基线的套件：`intl402` 与 `built-ins/Temporal`。** 它们要
`QJS_EXPERIMENTAL=1` + `--features intl,temporal` 才跑得起来，而门禁用的默认构建里两者都是
`undefined`。注意 `intl402` 的分母在 M13 A 期前后从 1272 跳到 **3394**：Temporal 那 2051 条
原来按 feature 跳过，接上编译期 feature 后立刻进入可运行集，于是百分比从 75% 掉到 29% 而
引擎没变差——这是「解锁跳过条目」第三次以同样方式改变聚合指标。**这两个套件按 area 报，
不报总百分比**（`docs/test262-status.md` §2.1）。

> **下一轮该做什么**：**P4 S1 已在 v0.29.18 完成，S2 已在 v0.29.19 完成并判 no-go，
> S3 未授权**；固定清单到这里为止，不要在没有新证据时自动开始优化或重做 S2 的
> dispatch/分派实验。`0.25×` 仍为 3/14；v0.29.18 阶段记录 14/14 ≥0.15×，1.0.0 最终运行
> 最慢 0.14×、未复现该阶段值。若继续性能工作，先取得用户明确
> 的新方向，再按 S2 的判据重新立项。**0.5× 不在 P4**。
> NFR-2 ② 离散度已于 2026-12-21 放弃，不再作为验收项。P2 用 `test/staging`
> 的参考对齐做尺子，不进入两个主套件的发布基线。
> **v1.0.2（P5 S1.3 分配失败边界 patch）已发布并完成验证；条件 5 已关闭。** 发布门与 1.0 后
> 事项见 [`docs/p5-plan.md`](docs/p5-plan.md)：S0 已完成；**P5 S1.1–S1.3（分配点清单 + 测试
> 注入器 + C2–C10 按类修复）已完成，S1 整批验收于 2026-12-25 通过并随 v1.0.2 发布**；
> 2026-12-28：**S1.4 已按提案落地**（公开 `Gc::try_new` + `GcAllocError`，引擎改走隐藏
> `try_*` / `Interp::box_alloc`，分配失败是可 catch 的 `InternalError: out of memory`；
> `docs/api-surface.txt` 重录为 **4197 promised / 1230 internal**（`intl402` 修复后又加 13 个
> `#[doc(hidden)]` 跨 crate 助手，现为 **1243 internal**，promised 仍 4197），SHA-256 见快照；
> 残余 abort 边界见 `docs/s1-allocation-inventory.md` C1）、**S2 已完成**（数组超限索引走
> `BTreeMap` 溢出表并纳入
> heap 记账；N=16000 高索引写入 1816 ms → 23 ms，`--memory-limit` 现在会抛可 catch 的
> `InternalError: out of memory`；`test/built-ins` 18406/18406、`test/language` 23740/23740
> 不变，bench ① 14/14 通过、③ exit 4 同两条历史豁免）、**S4 试跑与分类已完成，不换 pin**
> （新 checkout `3bdf15a6`：built-ins 18490/18506、language 23893/23895；分类出 7 条真失败，
> 其中 `substr` 的 `length` 转换缺陷含一个脚本可触发的 panic；
> `docs/s4-test262-repin-trial.md`）。**2026-12-29：S3.1（四个 feature 组合的 clippy + CI
> `clippy-features` 矩阵 job）与 S3.2（`Interp::execute` 体积守卫，硬门禁）已完成**，并
> 按用户决定修掉了 S4 的 7 条真失败（四处改动 + `tests/s4_fixes.rs`；同一 checkout 重跑
> built-ins 18497/18506、language 23893/23895，逐用例只有那 7 条 FAIL→PASS；**仍不换
> pin**，换 pin 是其后 2026-12-29 的单独决定，见 §0）——见 `docs/p5-plan.md` S3 / S4 记录。
> 这批改动已随 **v1.1.0** 发布（发布提交与验证
> 记录见 §2 的版本表与 §0）。
>
> M13 与 M14（0/A–F）都已收口——换 pin 前（`380d42b7`）是 `built-ins/Temporal` 4626/4626、
> `intl402/Temporal` **2051/2051**、`intl402` **3386/3394**；**换 pin 后（`3bdf15a6`，2026-12-29）
> 是 `built-ins/Temporal` 4603/4628、`intl402/Temporal` 2063/2071、`intl402` 3402/3425**（其后
> 修掉 pin 带来的 15 条 `intl402` 失败，现 `intl402` **3416/3425**、`intl402/Temporal`
> **2071/2071**，见 `docs/test262-status.md` §4.74；又修掉 `built-ins/Temporal` 的 14 条，
> 现 **4617/4628**、余 11 条都是参考同败的 `[Bad/IANA/00]`，见 §4.75）**，新增
> 的失败逐条列在 `docs/test262-status.md` §4.73。原来余下 **8** 条，**全部**是
> ICU4X 2.4 没有的 CLDR 数据，不是算法写错：`NumberFormat.formatRange*` **3**（没有
> number-range patterns：分隔符 / `~{0}` / 前后缀折叠）、`DateTimeFormat.formatRange*`
> 的时间区间模式丢 `second` **2**、`Locale.getCalendars/region-priority` **1**（只有
> `calendarPreferenceData` 的首选项）、`Locale.getTimeZones` **2**（没有区域→时区表）。
> 要动它们只能自己生成 CLDR 子集，而那是 `docs/m14-plan.md` §6 写死不做的。
> **不要**为了凑数去放宽跳过判据（§3.2）。
>
> **实验模式是另一组数字**：`QJS_EXPERIMENTAL=1` 下，2026-12-23（`380d42b7`）实测
> `built-ins` **23040/23040**（0 fail、856 unsupported）；**换 pin 后（`3bdf15a6`，2026-12-29）
> 是 23108/23142**（34 fail、866 unsupported；失败的 9 条与默认构建重合 + `Temporal` 25 条，
> 参考同目录 4614/4628）。**修掉 §4.75 的 14 条后是 23122/23142**（20 fail = 9 + `Temporal` 11）。
> `staging` 两次都是 **1350/1387**（37 fail：36 wrong +
> 1 hang，100 skip），对参考实现逐用例分类的 **parity gap 0**（38 ours ahead、37 both fail）。
> 原先 `built-ins` 的 8 条 `Date/prototype/toTemporalInstant/*` 已随
> `Date.prototype.toTemporalInstant` 实现而通过（需要 `temporal` feature 编译并加
> `--experimental`；默认构建与默认运行期仍不暴露该方法）。这些数字**不进入默认口径的发布
> 数字**（默认构建在 `3bdf15a6` 上是 `test/built-ins` 18497/18506、5502 unsupported；
> `staging` 默认 1348/1384，parity gap 0）。

## 3. 下一块的优先级

1.0.0 的发布门（条件 5）已完成并关闭；S0 完成记录与 S1–S4 提案见
[`docs/p5-plan.md`](docs/p5-plan.md)；**S1.1–S1.3 已完成（C2–C10 全部修复并注入验证），
S1 整批验收于 2026-12-25 通过并随 v1.0.2 发布；2026-12-28 授权后 S1.4（已落地 `Gc::try_new`）、
S2 与 S4 试跑/分类也已完成（S2 已实现，S4 决定不换 pin）；S3.1 与 S3.2 于 2026-12-29 完成。**
下面讨论的缺口仍不进这份提案。

**分母里没有（我们自己的）失败可聚了**——`380d42b7` 上 `test/language` 23740/23740；
`3bdf15a6` 上 23893/23895，那 2 条是参考同败的新 label-set 用例，`built-ins` 的 9 条同理
（见 §2 与 `docs/test262-status.md` §4.73）。所以这一节从「修什么」变成「还能往哪儿走」，
以及「哪些东西不许动」。

### 3.1 已知缺口（都在跳过表里，不是 bug）

| 缺口 | 条数 | 真因 | 要动什么 |
|---|---|---|---|
| 正则字面量里的孤立代理项 | 4 | eval 源码在引擎里是 `&str`，孤立代理项只能写成 `\uXXXX`；而 `RegExp.source` 报告「照写的样子」 | lexer / `Program` 的源码类型（wtf8 化），影响面大 |
| `import source x from "m"` | 1 | 提案语法，参考实现同样拒绝 | 等提案，或先实现 source-phase 模块 |
| `Temporal`（**只在默认构建里**） | 4636 | **不是缺口**：`3bdf15a6` 上实验模式是 `built-ins/Temporal` **4617/4628**（换 pin 首测 4603/4628，§4.75 修掉 14 条）、`intl402/Temporal` **2071/2071**（失败逐条见 `docs/test262-status.md` §4.73、§4.75；`380d42b7` 上曾是 4626/4626 与 2051/2051），只是门禁构建不带 `temporal` feature，所以 `built-ins/Temporal` 整体仍跳过 | 想让主套件把 Temporal 算进去，就得把 feature 放进门禁构建——**那会改分母口径**，先想清楚再动 |
| `decorator`（`@`） | 20 | 提案语法，引擎与参考都不支持 | 等提案 |
| `feature:Atomics` 286 + `feature:SharedArrayBuffer` 216 | 502 | 单线程、无共享内存 | 需要线程模型 |
| `$262.createRealm` 等 runner 能力 | 22+ | 单 realm | host 层 |

> **跳过条数按 feature 报，不按路径报**：同名路径匹配会多算（例如 `Atomics` 出现在 389 条
> 跳过用例的路径里，但 `feature:Atomics` 只有 233 条，`3bdf15a6` 上 286 条）。要新数字就去
> `docs/test262-status.md`
> 的跳过表拿，别现算。

> 这张表**只列引擎侧的**。`runner:` 那 287 条（`$262.createRealm` 167、`$262.agent` 112、
> 模块用例里没有 `$262` 8）是本 runner 的缺口，不是引擎的。

### 3.2 明确不要做的两件事

1. **不要放宽跳过判据去凑 100%。** `unsupported_reason` 里每一条都是**量过**的：把一个
   我们其实支持的 feature 放进 `MISSING_FEATURES`，会把真实失败藏起来
   （`docs/test262-status.md` §4.43 记着两次这样的错误：`await-dictionary` 与
   `uint8array-base64`，共 159 条通过被埋掉）。
2. **不要为了动数字去改分母。** 这版 `test/language` 的分母从 23745 变成 23740，是因为
   5 条从 FAIL 移到 SKIP，理由逐条写在 `CHANGELOG` 的 v0.17.44 段。**分母变小 + 通过率
   变高本身不是证据**；能作证的是逐用例差分（`+59 / −0`，用 `--outcomes` 做集合差分）。

### 3.3 还可以量的东西

* **`test/intl402` 与 `test/built-ins/Temporal`**：从 M14/M13 起已经在量了（§2 的两套数字），
  命令是 `QJS_EXPERIMENTAL=1 ./scripts/test262.sh intl402`。它们**不进基线**，因为门禁构建
  不带 `intl`/`temporal` feature。
* `test/staging` —— **v0.27.1 量第一遍 1200/1384（86.7%）**，**v0.29.2 起 1270/1384
  （91.8%），v0.29.7 的 C1 后 1279/1384（92.4%），v0.29.8 的 C2 后 1286/1384
  （92.9%），v0.29.9 的 C3 后 1292/1384（93.4%），v0.29.10 的 C4 后 1300/1384（93.9%），
  v0.29.11 的 C5 后 1304/1384（94.2%），v0.29.12 的 C6 后 1318/1384（95.2%），
  v0.29.13 的 C7 后 1344/1384（97.1%），40 fail；v0.29.14 完成 C7 最后 4 条后
  **1348/1384（97.4%）**，36 fail、103 unsupported。
  **按参考实现分类**（`./scripts/staging-parity.py`）：**parity gap 0**、38 条我们通过而
  参考失败、36 条两边都失败（含 1 条分母差异）。P2 的范围、
  C1–C7 的定义与各条的逐条归属在 [`docs/p2-plan.md`](docs/p2-plan.md)；C1 的 9 条在
  v0.29.7 修掉、C2 的 7 条在 v0.29.8 修掉、C3 的 6 条在 v0.29.9 修掉、C4 的 8 条在
  v0.29.10 修掉、C5 的 4 条在 v0.29.11 修掉、C6 的 13 条和 C7 中同根的 1 条在 v0.29.12
  修掉、C7 的 26 条在 v0.29.13 修掉、最后 4 条在 v0.29.14 修掉，parity gap 清零，P2 完成。
  P2 期间优先修 parity gap；当前 parity gap 已为 0，both fail 的多数是比钉住的参考实现更新
  的测试或参考自身差异，不作为参考对齐的第一优先。第一次跑就抓到跑器只认流式 YAML 序列（§4.72，
  +107 / −0）和两个真 bug（`RegExp.prototype.toString`/`test` 不是 generic、`eval` 里的
  `new.target` 泄给了 eval 声明的函数）；v0.28.0 修掉「逃出定义函数的闭包用 `eval` 读不到
  捕获变量」（§4.72c，+5 / −0），v0.28.1 修掉同一族的写方向——引用构造漏查
  `ClosureEnv::eval_scope`，写落进了 `globalThis`（§4.72d，+1 / −0），v0.28.2 让 eval 自己的
  `var` 对它造出来的闭包可见（§4.72e，+11 / −0），v0.28.3 修掉数组元素属性簇与
  `Array.from`/`concat` 的读序（§4.72f，+12 / −0），v0.28.4–v0.28.7 修 `with` 里的函数声明 /
  `eval` 的 `arguments` / `super.x` 当赋值目标 / `RegExp.source` 转义 / `ToPropertyDescriptor`
  （+36 / −0），v0.29.0 把 `eval` 的三项能力改成**词法**答案（§4.72k，+13 / −0），v0.29.1 把
  `instanceof` 的链式查找起点挪到 `O.[[GetPrototypeOf]]()`（§4.72l，+1 / −0），v0.29.2 修
  `nip_catch` / `for-in` 的 `ToObject` / 原始值属性写入的 receiver（§4.72m，+4 / −0）。数字**不进基线**
  （提案与引擎边角，且 `sm/` 那一片是 SpiderMonkey 老测试）。

* `scripts/realworld.sh` 与 `oracle/quickjs-master/tests/*.js`：**91/97、零 known gap**——
  除了参考实现自己失败的那 6 条之外没有差异。
* NFR-2（性能）：**2026-12-21 起 ① 的验收地板是 0.10×**（② 离散度于 2026-12-21 放弃、不再作为验收项；③ 自 2026-12-23 起正式豁免为 1.0 门禁、仅作诊断，失败记录保留；④ 阶段目标仍是
  0.15× → 0.25× → 0.5×）。**1.0.0 最终验收（2026-12-23）**：① 14/14 达标、最慢
  `property:polymorphic` 0.14×，0.15× 未复现；③ 未通过（exit 4，2 条低于记录值），
  已豁免为 1.0 门禁、仅作诊断；0.25× 仍为 3/14，S2 no-go、S3 未授权。**历史：v0.29.18**
  的 `BENCH_REPEAT=3 ./scripts/bench.sh --assert` 实测：① 14/14 达标（最慢
  `property:polymorphic` 0.15×），③ 通过；④ 的 0.15× 阶段完成，14/14 达线
  （`global:write` 0.20×），0.25× 仍为 3/14；v0.29.19 的 P4 S2 完成 11 条的成本测量，
  判定 no-go、S3 未授权，证据见 `docs/p4-plan.md` §S2。v0.29.19 发布验收的 ③ 未通过，
  自 2026-12-23 起正式豁免为 1.0 门禁、仅作诊断。
  完整 14 行见 `docs/p4-plan.md` §S1 与 `docs/m12-plan.md` 指纹 D 续 9，权威记录在
  `docs/requirements.md` §4；v0.29.3 把 0.10× 地板变更固化。
  2026-12-16 的两个 spike（[`docs/spikes/`](docs/spikes/README.md)）把它从「行不行」收窄成
  「哪一块」：**平帧**（模型里 −46.4 ns/call，投影 `call:recursion` 0.17–0.22×，够 ① 不够 ②）、
  **换分派/取指形状四条假设全是零**、以及未定位的**每条记录 2.3×**。
  **v0.26.0 把最后那条量完了**（Linux `perf stat`，指纹 D 续 4）：2.3× = **2.09× 指令 × 0.75×
  IPC**，两半都在臂体的三处出圈调用上；修掉之后是 **1.34× 指令 × IPC 0.97**，`dispatch:empty-loop`
  0.37 → **0.68×**。**v0.27.0 把那 208 条指令数清了**（静态 trace，对 `perf stat` 差 0.2%）：
  槽位解析 47 条（22.6%）里「捕获表查表」三项（每个被碰槽位 5 条）是编译期就定死的答案，
  搬到预解码（`predecode_with_capture`、融合拒绝捕获槽位）之后 **166 条/迭代 = 41.61 条/记录**、
  `dispatch:empty-loop` 0.68 → **0.90×**（指令 1.07×、周期 1.09×、墙钟 1.09×；数字是发布树
  的，改版本号会改链接布局，见下）。**平帧已在 v0.29.6 做完**（`docs/m17-plan.md` §1–§5）：
  共享值栈把 `Frame` 从 224 降到 160 字节，普通调用不再分配三个 `Vec`，`call:recursion`
  **0.11× → 0.20×**。v0.29.18 的 S1 把 `global:write` 0.14× → 0.20× 后，0.15× 阶段收口；
  ② 已放弃（最慢 0.15×、最快 1.00× 仅作诊断）。P4 S2 已完成并判 no-go，S3 未授权；
  不要重复已被否决的 `RECYCLE_SLOTS`/args 池化或分派形状实验。

## 4. 方法：本轮真正有效的两件事

### 4.1 按失败签名聚类，而不是按目录修

最好的例子是 `Set` 的七个方法：31 条失败的签名看着毫不相干（"should not call `keys`"、
结果顺序不对、"`has` 不该被调用"），其实是同一个结构的两个侧面。按目录逐个法子看会
看成 31 个独立的 bug。

同样的模式重复出现了七次：

- `own_keys()` 只返回字符串键 → `freeze`/`seal`/`isFrozen`/`isSealed` **四个函数**同时错
- `%ThrowTypeError%` 没有唯一入口 → 13 条用例全靠那一行 `arguments.callee`
- `GetSetRecord` 不校验 `size` → 七个方法各挂一条 `size-is-a-number`
- `padded_elements` 读密集向量 → `reverse`/`splice`/`sort` 一起错
- **读内部槽代替规范操作** → 八处，见 `docs/test262-status.md` §4.53
- **先对两边跑 `ToPrimitive`、再各自 `ToNumeric`** → 11 个目录的 `order-of-evaluation`
  同时错（v0.17.41）。而它错的方式不是"多跑了一次"，是**答错了哪一个异常**
- **同一条 IEEE 754 规则写了两遍、只修了一遍** → `Math.pow` 修了 `(-1)**Infinity` 而
  `**` 没修（v0.17.41）。规范原文是 "the result of `base ** exponent`"，本来就只能有一个
  实现；**看到两个调用点各自 `powf`，就该把它们并成一个函数**

### 4.2 用 oracle 穷举差分，不要猜规范

`oracle/quickjs-master/qjs` 是参考实现。写到 `.tmp/probe.js`，两个引擎各跑一遍，`diff`。

本轮靠这个确定了三件靠读规范容易搞错的事：

1. **`v` 模式的保留标点集合**——穷举 `[XX]` 对全部标点，
   确认是 `! % * + , . : ; < = > ? @ \` ~ # $ ^`，**不含** `&`/`-`/`_`。
   还发现 `[^^]` 是合法的那是因为它是「取反 + 一个 `^`」，真正的探针是 `[a^^]`。
2. **`Iterator` 关闭的调用次数**——`mapper-throws` 要 `returnCalls === 1`，
   `completed-after-abrupt-completion` 要 `retCalls === 0`。
3. **`source` 的转义规则**——只转义 `/`、`\n`、`\r` 三个，其余原样（含非 ASCII）。

## 5. 换机器接手：不在 git 里、必须在本机重建的东西

**接手第一件事就是这个，不是读代码。**

### 5.0 这次换到 Linux：和 macOS 的四处差别

| 差别 | 在 Linux 上会怎样 | 要做什么 |
|---|---|---|
| **C ABI 门禁** | macOS 上 `m15-capi.sh` 的四个模式**全部 SKIPPED**（它要 ELF：`libquickjs.so`、`nm -D`、`-rdynamic`）；Linux 上**会真跑** | 这是好事，但意味着 `check.sh` 第一次可能报出 macOS 上从没验过的错。**先单独跑** `./scripts/m15-capi.sh`、`--exports`、`--embed`，再跑整套 |
| **`ulimit -v`** | macOS 上**静默失效**，所以 `Array/S15.4_A1.1_T10` 那条一直 PASS；Linux 上真的生效 | v0.17.41 起两个平台不再有差（那条用例的真因已修，见 §3.3）。但差分仍请**逐用例**比对，别直接比通过数 |
| **性能基线** | `bench.sh --assert` 读的是 `docs/m12-plan.md` 里**最后一个** `<!-- nfr2-baseline -->` 表 | 换了机器必须重测并在 `docs/m12-plan.md` 追加一张新表。沿用 macOS 的记录值 → 闸门永远红或永远绿 |
| **test262 checkout** | `/tmp` 会被清空（这台 Linux 上曾经整块消失，clone 回来时大了 3 条） | 重新 clone 后 `git rev-parse --short HEAD` 必须仍是 **`3bdf15a6`**（2026-12-29 从 `380d42b7` 换过来），否则数字不可比。`test262.sh` 会打印这句 |

**这次（换 Linux）除了下表，第一件事是 §10 里那条 NFR-2 的测量**：2026-12-16 的两个 spike
（[`docs/spikes/`](docs/spikes/README.md)）已经把范围收窄到「每条记录的 2.3× 在臂体里、不在
分派形状上」（平帧那一块有量过的证据：−46.4 ns/call）。要在指纹 D 那台上用
`perf stat -e instructions,cycles` 把那 2.3× 拆成「指令多」还是「IPC 低」，
命令在 `docs/m12-plan.md` 指纹 D 续 4。

### 5.1 不在 git 里、必须重建的东西

| 东西 | 大小 | 怎么来 | 没有会怎样 |
|---|---|---|---|
| `oracle/quickjs-master/` | ~31M | `./scripts/setup-oracle.sh`（网络一次 + C 工具链） | `lang-diff.py`、`realworld.sh`、`bench.sh` 全部只打印 **SKIPPED 而不是失败**——所有"与参考实现逐字节一致""0.11×–0.47×"的说法在那台机器上都**无法验证** |
| test262 checkout | ~200M | `git clone --depth 1 --filter=blob:none --sparse https://github.com/tc39/test262` 后 `git sparse-checkout set test/built-ins test/language` | 全量数字无从谈起。默认路径是 `/tmp/tc39-test262`，可用 `TEST262_ROOT=` 覆盖 |
| `target/` | ~17G | `cargo build --release` | 只是慢；`bench.sh` 需要 `--release` |

oracle 是**参考实现的构建产物**，不是 vendored 源码，所以 `.gitignore` 把它挡在外面。这是
有意为之，但它意味着**新机器上第一次 `check.sh` 之前必须先跑 `setup-oracle.sh`**，否则门禁会
"通过"得毫无意义——那是最容易被接管者忽略的一条。

一套开箱动作：

```sh
git clone git@github.com:qiuzhanghua/quickjs-rs.git
cd quickjs-rs
git log --oneline -1              # 本文档写作时是 v0.23.0 的提交（M13 A–F 收口）

# test262：**两台机器现在都要自己 clone**。/tmp 会被清空，而且清空之后可能留下一个只剩
# 空目录的壳（本机 macOS 上的 /tmp/test262-380d42b7 就是这样：没有 .git、没有 harness）。
# 判据不是"目录在不在"，是下面这条 rev-parse 答不答得出 3bdf15a6。
# 注意 sparse-checkout 只给了 built-ins/language；staging、intl402 与 harness/test/harness
# 也要（QJS_EXPERIMENTAL=1 的 intl402/Temporal 与 staging 都跑得到），所以下面列全。
git clone --depth 1 --filter=blob:none --sparse \
    https://github.com/tc39/test262 /tmp/test262
git -C /tmp/test262 sparse-checkout set harness test/built-ins test/language test/staging test/intl402
git -C /tmp/test262 checkout 3bdf15a6        # 基线钉在这个提交上，否则分母会漂
git -C /tmp/test262 rev-parse --short HEAD   # 必须答 3bdf15a6
ls /tmp/test262/harness                      # 空壳在这里现形

./scripts/setup-oracle.sh         # 必需，且需要网络一次 + C 工具链
cargo build --release             # 全工作区，不只是 -p quickjs-cli

# Linux 上这四步真跑（macOS 上跳过），先单独验
./scripts/m15-capi.sh && ./scripts/m15-capi.sh --exports && \
    ./scripts/m15-capi.sh --embed && ./scripts/m15-capi.sh --header

./scripts/check.sh                # 提交前的门禁，全绿就说明接手正确
./scripts/bench.sh --assert       # NFR-2 ③；2026-12-23 起豁免为 1.0 门禁、仅作诊断（仍会 exit 4）；换机器先按 §5.0 重测基线

# 两个不进基线的套件（要 feature，会编一次带 intl+temporal 的 qjs）
QJS_EXPERIMENTAL=1 ./scripts/test262.sh intl402
QJS_EXPERIMENTAL=1 ./scripts/test262.sh built-ins/Temporal
```

`T262=/tmp/test262` 之后所有 test262 命令用它作 `--root`。全套跑一遍约 10 分钟。

`check.sh` 会跑 fmt + clippy `-D warnings` + 全部测试 + 上游差分 + NFR-6/NFR-7 断言 +
bench checksum + `verify-claims`，**退出码 0 且最后一行是**：

```
all 47 published numbers match what the suites measure
```

**但"退码 0"里有一部分是 SKIPPED，而且它在不同的机器上是不同的四步。** `m15-capi.sh` 的
四个模式（`--abi` / 三个驱动 / `--exports` / `--embed`）依赖 ELF 的四个东西
（`libquickjs.so`、`nm -D`、`-rdynamic`、`.so` 原生模块），所以在 macOS 上它们**全部跳过**，
在 Linux 上才真跑。此前没有这道平台判断，macOS 上 `check.sh` 直接死在
`m15-capi: no libquickjs.so in target/debug`（`cargo build` 是成功的，产物叫 `.dylib`）——
也就是说这台机器的门禁在 2026-12-02 之前一直不是绿的，只是没人在这台机器上跑过。
C ABI 的 223 个导出符号现在**只在 CI 的 ubuntu 任务里被检查**（`.github/workflows/ci.yml`）。

`bench.sh --assert` 是**另一条命令**，因为它测量的墙钟不进 `check.sh`（共享机器上的时间阈值
按构造就是 flaky，而 flaky 的门禁会被关掉）。它的输出里要找的是这一行：

```
no case fell below its recorded value (NFR-2 3)
```

如果 ① 有未达标用例，它还会多打一段 `NFR-2 1 not met yet…`；① 的地板在 2026-12-21
按要求调到 0.10× 后已经达标（v0.29.6 实测 14/14），所以现在不会出现。**②（离散度）已于
2026-12-21 放弃**，`bench.sh` 不再打印 `NFR-2 2` 警告，只把最慢/最快比值作为诊断打印；
旧输出留在历史文档里。权威记录在 [`docs/requirements.md`](docs/requirements.md) §4
"NFR-2 的已知缺口"。

**不要**为了把 ① 变绿而放宽容差、或再叠一轮 1% 的改动假装在逼近。
**基线是分机器的**：`docs/m12-plan.md` 里有三张表，`--assert` 与 `verify-claims` 都读
**最后一个** `<!-- nfr2-baseline -->` 标记之后的行。换到第四种机器必须重测并新增一张表——
沿用别台机器的记录值，闸门会永远通过（或永远红），两种都和没有闸门一样。

## 6. 踩过的坑（下次别再踩）

### 6.1 规范里方向相反的两条规则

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

### 6.2 `close_helper` 自己会置 `DONE`

调用它之前先置 `DONE = true`，它就立刻短路返回，源永远收不到 `return`。
`mapper-throws` 因此答 0 次而不是 1 次。

### 6.3 clippy 会拦下测试跑通后的代码

`check.sh` 是 `-D warnings`。被拦过的几类：

- `let _ = write_hidden(...)` → `clippy::let_unit_value`
- `interp.new_native(&format!(...))` → `clippy::needless_borrows_for_generic_args`
- `return Ok(f()?)` → `clippy::needless_question_mark`
- 文档注释后留空行 → `empty_line_after_doc_comments`
- **测试模块写在文件中间** → `clippy::items-after-test-module`（1.101 起默认 deny）。
  2026-12-30 推送 v1.1.1 后 CI 七个 job 红（四个 `clippy feature matrix`、两个
  `host gate`、`host (windows)`，run 52689037141 / 52690366245），而本地
  `./scripts/check.sh` 在 MSRV 1.100.1 上 exit 0：CI 的 clippy 用
  `dtolnay/rust-toolchain@stable`，那天解析到 **1.101.0**。命中
  `crates/quickjs-host/src/fds.rs`（`mod tests` 之后还有 `Watched`/`Ready`/`poll`）与
  `crates/quickjs-intl/src/temporal/duration.rs`（`mod tests` / `mod round_trip_tests`
  夹在三个 `impl Duration` 之间，只在 `--features temporal` 下编译，所以四个组合里
  `temporal`/`intl,temporal` 两行进）。修法只是把 `#[cfg(test)] mod …` 移到文件最后，
  无行为/API 改动（提交 `a8eaf23`）。**教训**：动手前先
  `rustup toolchain install 1.101.0 --profile minimal`（加 `clippy`、`rustfmt` 组件），
  用 `RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` 复现 CI——本地 MSRV 通过不代表 CI 通过，
  因为 clippy 基准跟着 `stable` 漂。

### 6.4 发版门禁 `check-versions.py`

`crates/quickjs-capi/Cargo.toml` 里的 path 依赖曾经停在 `0.16.1`，而 `^0.16.1` 被已发布的
`0.16.2` 满足 → tarball 用旧 pure 编译 → 报 `no field named descriptor_fields`。
现在 `check.sh` 里有 `scripts/check-versions.py` 专门拦这个。

### 6.5 语义类的坑（都是"答错"而不是"崩溃"，这是最贵的类型）

| 坑 | 症状 | 教训 |
|---|---|---|
| `peek` 用 `ptr.read()` 按位复制 | 同一个 `Gc` 两个所有者 → `NaN` | 裸指针操作数栈我试了两次，两次都在几分钟内写出答错的代码（`docs/nfr-6-discussion.md` §2） |
| 寄存器 `sp` 与 `Vec::len` 不一致 | `dispatch:arith` 答 3（应为 15000006） | 同上 |
| 复用缓冲忘 `clear` | 池里含 GC 根 → `FinalizationRegistry` 永不触发 | 池化必须清空，测试抓到了 |
| 全局缓存短路问 `frame().local_vars` | 漏掉 `ClosureEnv` 的 eval 变量 → `test_with` 报 `ReferenceError` | 必须走 `visible_local_vars()` |
| `append_in_place` 用 `utf16_len()` 查上限 | 扁平串全文扫描 → 149ms 变 **16.6s** | 就地追加后字符串一直扁平，长度检查要用 O(1) 的字节数 |
| `x += "a"` 的两个条件写成一条 `if let` 链 | 模式不匹配时值已被取走丢弃 → `"undefineda"` | `take_loc` 单独做，每条不追加的路径都把值放回 |
| `bench.sh` 的"记录值"读到文件里**第一张**表 | 回归检测对所有用例都通过 | 一个永远绿的检查比没有检查更糟（`<!-- nfr2-baseline -->` 标记定位） |
| 整模块 / 整文件的 `#![cfg(unix)]` | 缺口不会报错，只会**消失**：`lib.rs` 的 `#[cfg(unix)] pub mod os` 让「Windows 少了什么」看不见（M16 拖了两个发布），`std_file.rs` 的 `#![cfg(unix)]` 让 `std.tmpfile`/`getline` 在 Windows 上零覆盖 | `cfg` 要按**被测的那一件东西**放：函数级、测试级，不是文件级、模块级 |
| `Property::with_attributes(v, writable, enumerable)` | 它把 `configurable` 绑在 `writable` 上 → 要 `{w:false,c:true}` 的地方全成 `{w:false,c:false}` | 那个 helper 在批次 C/D 里错了**四次**（两个 `constructor`、动态函数的 `name`、`Date` 的 `@@toPrimitive`）。要 `configurable` 独立就用 `name_or_length` 或 `configurable_only` |
| 读内部槽代替规范操作 | 在普通对象上答案一模一样，差别只在代理 / 用户 getter / 包装对象 | `LengthOfArrayLike`、`IsArray`、`ToObject`、`[[GetPrototypeOf]]` 都是**能跑脚本的**，八处栽在这上面（`docs/test262-status.md` §4.53） |

### 6.5b 这几轮新踩的坑（v0.17.38–v0.17.41）

**（1）"提交了"不等于"发布了"。** v0.17.38 的 commit 落在本地，push / tag / release /
crates.io 一步都没做，用户直接问"v0.17.38 又没发？"。**每轮的最后一步必须是
`./scripts/release.sh`**，它会在 preflight 里检查"有 commit 没 push"并**拒绝往下走**——
而且检查的是**每一个发布远端**（分支远端 `gitee` 与 GitHub 远端 `gh`，各自独立）：
v1.0.2 的 tag 只推到了分支远端，`gh release create` 便因 GitHub 上没有该 tag 而失败。
所以顺序只能是 commit → `git push gitee main && git push gh main` → `release.sh`
（脚本自己也会把 `main` 与 tag 推到两个远端，但 preflight 在推之前先检查，落后就拒绝）。
`release.sh` 可从任意中断点重跑，已在一个远端上的 tag 会跳过、只补缺的那个。

**（2）`Option<Option<T>>` 的 `is_some()` 永远为真。** `eval_caller` 是
`Option<Option<usize>>`，外层 `Some` 只表示"字段被写过"。问 `is_some()` 判断"有没有调用者"
会恒真，必须 `.flatten()`。v0.17.37 踩过，v0.17.39 改模块求值时差点再踩。

**（3）作用域查找的"兜底分支"必须筛作用域。** `resolve_slot` 有四段分支，最后那段按名字
扫整个 `vars` 而**没筛作用域**，于是任何块里的 `let` 都成了外层可见（v0.17.40）。教训不是
"这条写错了"，而是**"按名字找绑定"这个动作本身**在任何地方都要带上作用域条件——同一个文件
里 `declare_var` 也犯了同一族的错（把块级 `let` 当成"已声明"）。

**（4）规范里"退回外层再求值"这种修饰往往是把规范读反了。** heritage 那一处，实现里写着
"The heritage clause is evaluated outside the class's own scope"，理由是"它不该看见类名"。
规范的真实做法是**留在 classEnv 里**——绑定此时在死区，直接读照样抛，但闭包能捕获它。两句
话都"说得通"，差别只在测试能看见哪一种。**看到"我们为了让 X 看不见 Y 而退回了 Z"这种注释，
就要去核对步骤号。**

**（5）`gather`/`ready` 这类遍历的停止条件，两个函数常常不一样。**
`GatherAsynchronousTransitiveDependencies` 只停 `~evaluating~` 和 `IsModuleSCCEvaluated`，
`ReadyForSyncExecution` 还要停 `~evaluating-async~`。把两条写成一个辅助函数会同时错两处
（v0.17.39 实际发生了）。**同名遍历要各写各的，注释里写清"另一处为什么不一样"。**

**（6）一个常量同时被"资源上限"和"快路径"两种职责用到时，只顾一头就会两处都坏。**
`ARRAY_ELEMENT_LIMIT` 既是稀疏存储的**守卫**（越过它就写属性表），也是稠密写入的**预算**
（它以下都是一次 `Vec` 写入）。v0.17.41 把它从 `2^26` 收到 `2^22` 是为了满足
"小于 runner 的 512 MiB 地址空间"这一个约束，结果把 `fill` 的 5900 万次写入推出了快路径：
属性表**不计入堆**（所以 `--memory-limit` 看不见它增长），而 `fill` 是纯 Rust 循环
（所以每指令的 `check_memory` 一次也不跑）——两条机制同时失效，1.2 秒的 OOM 变成卡死。
最终取 `2^24`（256 MiB，上限的一半），**同时**给 `fill` 的循环补 `check_memory_limit()`。
**看到 `pub const XXX_LIMIT` 这样的名字，先问它有几个职责。**

**（7）"某台机器上少一条"是缺陷，不是环境差异。**
`Array/S15.4_A1.1_T10` 被当成"macOS 恒比 Linux 多 1 条"记了好几版，理由是 `ulimit -v`
在 macOS 上静默失效。这个解释**每一句都对**，但它把读者的注意力从"为什么一个合法程序
要 1 GiB"上移开了。真因是守卫常量比它保护的进程上限还大。两个 bug（守卫太大、
限制没生效）互相掩盖，看起来就像一条无害的平台差异。**任何"平台差异"的记录，都要配一句
"这为什么不是 bug"，否则它就是一张写好的免死金牌。**

### 6.5g v0.22.0 之后：macOS 上 `check.sh` 有两条专属红灯（都已修，但先认识它们的形状）

M14 把 ICU 拉进来之后，**换到 macOS 第一次跑 `check.sh` 会红两次**，两次都是环境，不是代码。
两条现在都修了，但它们都属于同一类：**环境在冒充 bug**。

1. **冷 cargo 缓存 + `--offline`。** `check.sh` 里每条命令都带 `--offline`，而 `intl`
   feature 的依赖树（`icu_*` / `fixed_decimal` / `temporal_rs` / `iana-time-zone` …）
   **只有真编过 `intl`/`temporal` 的机器上才有缓存**。新机器上会死在
   `failed to download 'fixed_decimal v0.7.3' … --offline was specified`。
   **先 `cargo fetch` 一次**（要网络），再跑门禁。

   这条曾**顺带伪造一个假结论**：`scripts/verify-claims.py` 的 `bytecode_counts()` 把
   "`cargo test` 没跑起来"和"跑了但计数文件没写出来"读成同一种结果，于是报
   `bytecode counts: the reference build is present but the disassembly tests recorded
   nothing — the counting in disasm_diff.rs is broken`。**坏的是 cargo 缓存，不是计数器。**
   现在 `bytecode_counts()` 回 `(counts, why)`，`why` 直接引用 cargo 自己的第一行 `error:`，
   并在看到 `offline` / `failed to download` 时补一句「先 `cargo fetch`」。
   **看到"计数器坏了"这种话，先确认测试到底有没有跑起来。**

2. **NFR-7 的 `*-sys` 断言在 macOS 上误报。**
   ```
   NFR-7 FAILED: quickjs-intl --features temporal pulls in 'core-foundation-sys'
   ```
   链是 `core-foundation-sys ← iana-time-zone ← temporal_rs`，而那条依赖是
   **`cfg(target_vendor = "apple")`**——linux 与 windows 目标的闭包里**没有任何** C 味道的
   依赖（`cargo tree --target …` 可验）。同一棵树在 Linux 上绿、macOS 上红。
   `check-no-engine-deps.sh` 现在**按目标平台**判（native + linux + windows + apple，与宿主
   相同的那个 triple 只算一次）：`cc`/`bindgen`/`libc` 在哪个目标出现都算违规；`*-sys`
   跨**多于一个**目标跟随引擎才算，只在一个目标出现的**打印成 note，不失败**。
   判据的这处收窄写在 `docs/requirements.md` NFR-7 ② 与 `m14-plan` §4.2——
   **收窄的是判据，不是把检查关掉**：note 每次运行都打出来。

### 6.6 事故：`scripts/publish.sh` 删掉了 Rust 工具链（2026-12-02）

**症状**：跑完 `./scripts/publish.sh` 之后 `cargo: command not found`，`rustc` 也没了，
`CARGO_HOME` 整个目录消失。已构建的 `target/release/qjs` 还在（所以引擎本身没坏），
但任何新代码都无法编译。

**根因**是两行单独看都没问题的代码凑在一起：

```sh
clean_cargo_home() {
    home="${CARGO_HOME:-$HOME/.cargo}"
    if [[ ! -f "$home/config.toml" ]] || ! grep -q '^\[source\.crates-io\]' "$home/config.toml"; then
        printf '%s' "$home"        # ← 干净时返回**调用者的真实 CARGO_HOME**
        return
    fi
    ...
}

PUBLISH_HOME=$(clean_cargo_home)
trap 'rm -rf "$PUBLISH_HOME"' EXIT   # ← 无条件删掉那个返回值
```

这个函数有两条返回路径：`CARGO_HOME` 干净时返回调用者自己的目录，需要清理时返回
`target/publish-home` 的副本。而 trap **不看是哪种**，退出时一律 `rm -rf`。

**最坑的地方是它看起来完全成功**：`== metadata` 阶段把所有 crate 的版本号都正确打印了，
`== package` 才开始调 cargo —— 而目录是在 `EXIT` 被删的，也就是所有输出之后。所以屏幕上
没有一行错误，退出码也是 0。

**修法**：`clean_cargo_home` 返回**两行**（目录 + `caller`/`scratch`），只有 `scratch` 才注册
trap；再加一条纵深防御：标着 `scratch` 但不在本仓库 `target/` 下就拒绝。四条分支现在都有
测试。

**三条教训**：

1. **`$(...)` 的返回值如果会被 `rm -rf`，它必须携带"我是谁创建的"。** 一个函数有两条返回
   路径、其中一条指向用户资产时，调用者不能只用"值"，还要用"来源"。
2. **退出码 0 + 输出全对，不等于没有破坏。** 这次的删除发生在 `EXIT` trap 里，晚于所有
   输出。验收要检查**副作用**（工具链还在吗），不能只看日志。
3. **`edit_file` 会丢掉文件的可执行位。** `scripts/publish.sh` 改完变成 `100644`，
   `./scripts/publish.sh` 直接 `权限不够`。改脚本后必须 `git diff --summary` 看 mode，
   用 `chmod +x` 补回来——`git ls-tree HEAD` 里是 `100755`。

### 6.5f v0.17.48：工具当天就还本了

**一个"只是调试用"的开关，接完第一个下午就抓到一条真 bug。** 有了 `--dump-bytecode` 之后做的
第一件事是拿它和 `qjsc-dump` 比同一份源码，于是看见参考实现在**进入 `catch` 块时**多两条指令
（`undefined; put_loc0 <ret>`）：`set_eval_ret_undefined` 对 `try` 块和 `catch` 块都调，我们只
在 `try` 块上调。后果不是一个不一样的布局，是一个**答错**：`eval("try { 1; throw 2 } catch (e)
{ }")` 答 `1`，参考答 `undefined` —— `try` 块抛之前留下的完成值泄漏到了整个语句上。

**为什么两个套件 100% 也没发现**：test262 没有这条；而"和参考逐用例比 PASS/FAIL"这种差分，
对一个**答错但不抛**的用例毫无办法（两边都 PASS）。能发现的只有"把中间产物摆在一起看"。
这条经历过三次同类（§6.5 的表里"语义类的坑：都是答错而不是崩溃"），这是第四次，**而这次是
工具发现的，不是人想到的** —— 所以工具不是锦上添花。

**踩到的两个坑**：

1. **`Interp::execute` 之外，另一处"体积预算"是隐藏局部变量的名字**。参考把顶层 `finally` 保存
   完成值的局部也叫 `<ret>`，我们的叫 `<finally.ret>`；指令一模一样，dump 里就是一行差异。
   想"对齐"就得让两个局部同名，而 `completion_slot()` 是**按名字**找 `<ret>` 的——改名会让它
   找到错的那个。**判断一条差异该不该修，看它是不是可观察的**：名字不可观察（dump 之外没人
   看得见），所以记进 `docs/compatibility.md` 就够了，不进代码。
2. **给 `bench.sh` 之外的脚本加断言，先看它会不会让 SKIPPED 变成静默通过**。这一轮新写的 CLI
   测试里有一条要与 `qjsc-dump` 逐字节比：`qjsc-dump` 不在时它 `eprintln!("skipping…")` 然后
   返回——和其它差分测试一致，但**这意味着"dump 与参考一致"这句话在没有 oracle 的机器上
   无人验证**。要么装 oracle，要么知道自己在看一条 SKIPPED。

### 6.5e v0.17.47 新踩的三个（都是性能类的"答对但慢"，最难发现）

**（1）"这个缓存项会不会被校验"和"这个缓存项还准不准"是两个问题。** 属性缓存改成
own/inherited 两种候选后，重记时"旧候选存在就留着"看起来无懈可击——两个候选都会被校验，
留着只可能把未命中变成命中。但 inherited 候选绑的是**某一次接收者**：
`for (k…){ var a = []; for(…) a.push(1) }` 里每轮换一个数组，候选永远指向上一轮的数组，
于是既命中不了、也永远不重记 → 6M 次 push 走 6M 次链，指令数 +35%。判据必须是
「候选指向的**是不是这个**接收者」。**单数组的 `array:push` 完全正常**——探针里必须有
"多轮新建接收者"这一维，否则这个 bug 一生都看不见。

**（2）`Interp::execute` 的体积是共享预算，不是某个用例的私事。** `fast_field_get` 内联进
那个巨型 `match` 后，`array:push` 185 ms、`global:write` 508 ms；`#[inline(never)]` 后
174 / 490 ——而 `global:write` **一次属性读都不做**。指令数不变、周期数变，是前端/布局。
所以：**看到"某个不相干的用例也慢了 3–6%"，先怀疑循环体变大**，量指令数（`perf stat -e
instructions`）来区分"多做了事"和"排得不好"。反过来说，`#[inline(never)]` 这类标注要有
测量支撑，别凭感觉加。

**（3）1 ms 的时钟不是只影响小数字，它会让闸门自己发疯。** `string:concat` 17 ms 对参考
9–11，一次 tick 就是 6%，比值在 0.50–0.68 之间摆，`--assert` 的 ③ 于是报过它 REGRESSED。
`bench.sh` 现在把**同一个 run 重复到较快那台也过 50 ms** 再相加。**不要改成加大迭代数**：
`string:concat` 迭代数 ×16 变成 10 MB 字符串的内存测试，读数 0.93 ——那是另一种测法，而且
是偏袒我们的那种。"测量方法变了"和"代码变快了"必须分开写（`call:recursion` 0.09 → 0.10 就是
前者）。

### 6.5d v0.17.44 新踩的四个

**（1）一个 setter 只该做它名字说的事——第二次。** v0.17.43 已经记过
`set_home_object` 顺手清 `[[Construct]]`/删 `prototype` 的坑。这版又栽在同一条的**反面**：
`MakeMethod` 确实会删 `prototype`，但**生成器函数**的 `prototype` 是 §27.3.3 给的，
`MakeMethod` 不收回。判据要写成「这一种函数有没有 `prototype`」，不能写成「它是不是方法」。

**（2）「隐藏局部」这个名字不足以让它免于 guard。** 编译器自己的局部叫 `<with2>`、
`<rest_exclude>` 之类，源码写不出来，于是 `with` 的对象永远不可能拥有它们——但
`visible_with_names` 只豁免了当时登记在 `with_names` 里的那几个，其余照样每次访问都发一条
`with_has_var`。**对一个 store 来说这不只是浪费**：它会在日志里留下一条假的
`binding::<with2>`。规则应该是「名字里带 `<…>` ⇒ 编译器自有 ⇒ 永不 guard」。

**（3）依赖「栈上先后」的补丁，写完要立刻看反汇编。** 这版三次踩在同一件事上：
① 两条分支共用一个 `nip` 会吃掉 `{ [x ??= 1]: 2 }` 的值；② `using_dispose_async` 把
error state 弹出来又压回去，同步 disposer 抛错时连"待处理回调"标记一起丢了，于是
`SuppressedError` 的嵌套少一层；③ 解构的 pin 放错位置，`has` 探针跑在属性名求值之前。
三次都不是逻辑写错，而是**栈的形状与语句的先后不是一回事**。`cargo run --example dump`
（这版临时加又删掉的工具）比读代码快一个数量级——它该常驻。

**（4）一个函数一个环境、一个模块一个 `import.meta`。** 把 `import.meta` 做成模块体上的
隐藏绑定是对的，但必须声明在**模块体那一层**（`stack[0]`）。方法是独立编译的
`CompiledFunction`，在它里面 `declare_module_var` 会得到一份宿主永远不填的闭包变量，
于是每个方法看到的都是死区。**"声明在哪个帧"和"谁在读"是两个问题。**

### 6.5c v0.17.43 新踩的三个

**（1）"把函数标记成方法"不是可以借用的动作。** 构造函数要 `[[HomeObject]]`，而唯一写这个字段
的入口 `JsObject::set_home_object` 顺手做了另外两件事：清 `[[Construct]]`、删掉 `prototype`——
因为对方法来说那正是"成为方法"的时刻。直接复用让 `new C` 变成 `TypeError`，一次 2229 条
（`statements/class` 全红）。**一个 setter 名字里只有"设置"，却承担了状态迁移时，要用它之前
先读它做了什么。** 新加的是 `set_constructor_home_object`，只写字段。

**（2）"提前建立环境"要按"谁有这个环境"筛。** 参数列表里的直接 `eval` 需要一个提前存在的
`LocalVars`，于是按 `has_parameter_expressions && eval_sites 在 body_start 之前` 建。箭头函数
也满足这两个条件——但箭头**没有自己的变量环境**，它的 `var` 属于外层。给它建了一份空记录，
正好把外层那份**挡住**，`eval("var c = 1")`（参数里）与 `eval("c")`（箭头默认值里）就断了。
参考实现自带的 `tests/test_language.js` 抓到了，test262 一条都没有。**判据要写成"这个函数有
自己的 X 吗"，而不是"它的形状看起来需要 X 吗"。**

**（3）早期错误里的"嵌套但不跨函数边界"是按<产生式位置>判的，不是按词法作用域。**
`async function f(){ function await(){} }` 是 `SyntaxError`，
`async function f(){ (function await(){}) }` 不是；`class C { static { function await(){} } }`
是，`class C { static { (function * await(await){}) } }` 不是。区别只在**声明的名字**属于外层
代码、**表达式的名字**属于它自己。第一次改把两侧都放开了，立刻红了三条回归
（`await-BindingIdentifier-nested`、`static-init-await-binding-invalid`、
`for-await-of/head-lhs-async`——最后这条还叠了"`for await` 的 lookahead 只排除 `let`"）。
**"某一类节点在某个上下文里被禁止"这类规则，先问它是哪个非终结符的早期错误。**

### 6.5h 2026-12-31：`for…in` 的三处二次复杂度，与 1 ms 时钟让闸门自己假红

**（1）"性能类 bug 的三种长法，在同一次 `for…in` 里都出现了。"** `for…in` 在
`b243a55` 之前是 O(N²)，而且三处根因互不相同，只有把它们分开看才修得动：
- **键列表存在它自己的属性表里**：`for_in_record` 把键存成 `"0"`、`"1"`… 这些属性，
  `for_in_advance` 每步 `own_property(&index.to_string())` 取下一项 → 每步线性扫表。
  改成存一个数组（`"__keys"`），按索引取。
- **每步的"这个键还在不在、还可不可枚举"是第二个全表查**：`lookup_key` 又是线性扫描。
  直接缓存枚举性不行（循环体可以 `delete`/`defineProperty` 改掉它，test262 有这类用例），
  所以缓存的是**槽位**，并给目标属性表一个 `props_epoch`；epoch 没变时
  `enumerability_at_slot` O(1) 回答，epoch 变了或键不来自 `props`（元素、溢出表、原型）
  回退完整查。**凡是加了"表变过没有"的缓存，必须有让缓存失效的那一步**——这里是"缓存
  命中了一个过期值"，比 §6.5e（1）那个"候选永远命中不了"更糟。
- **`visited` 是 `Vec::contains`**：第三个 O(N²)，改 `HashSet`。
  N=32768 时 92 → 1525 ms 是三项叠加，不是"某一处慢"；只修第一处就宣布完成会很难看。

**（2）"按名字查属性表是线性扫描"是一条反复出现的形状**（§6.5e 的 `array:push`、
本次 `for…in`、`Object.keys`（§6.5i）、属性表**插入**（§6.5j））。看到"对每个键/每轮做一次
`own_property`/`lookup_key`"就该先问 N 是多少；溢出表之所以没事是因为它换成了
`BTreeMap`，普通对象的 `props` 是 `Vec`。

**（3）稀疏数组的 `length` 不是存储的 size。** `a[3] = 1; a.length = 4294967295` 之后
`for…in` 的遍历上界照走 `array_length()` → 四十亿个空槽，release 下 7.95 s。数组的稠密
前缀扫描必须按 `array_allocated()` 截断；`length` 只是逻辑上界。这和 §6.5e（2）同类：
"看起来一样的两个长度"。

**（4）单次 `Date.now()` 读数的计时测试在 macOS CI 上会自己红。** `overflow_array.rs`
原来每个 N 只读一次 `Date.now()`，对 N=2000 vs 8000 的增长比设界：1 ms 时钟的分辨率
（小 N 的读数只有几毫秒，四舍五入后比值可以差上几倍）+ CI 上并行 job 的争抢，让这个比值
在 macOS 上偶发越过界、Linux 上从没红过。
修法（不是放松界）：**同一 N 跑 REP 次取最小**（压掉调度抖动）、N 抬到 4000/16000 让
最小读数也远大于 1 ms、界仍留在 8×（4× 工作量与二次的 16× 之间），并**同时计时
`for…in`**——计时的那条路必须是被测的那条路，否则"改了 bug，测试还在测旧路径"。
**教训**：测试里用墙钟就必须问"最小可分辨量是多少、有没有别的测试在同时跑"；CI 上一条
只在 macOS 红的计时测试，先怀疑时钟和并行，不是先怀疑回归。

### 6.5i 2026-12-31：`Object.keys` 的 O(N²)，把"按名查表"从枚举这一侧挪走

**（1）同一种形状，第二个入口。** §6.5h 修的是 `for…in`；这里修的是"`[[OwnPropertyKeys]]`
之后逐键 `[[GetOwnProperty]]`"的十几个内建（`Object.keys`/`values`/`entries`/`assign`/
spread/`JSON.stringify`/`freeze`/`getOwnPropertyDescriptors`/`defineProperties`/
`groupBy`/`allSettled` keyed/import attributes）。根因一样：每个键一次线性扫 `props`。
**一次修一个调用点是不够的**——快照抽成一个 `PropertySnapshot` 类型，各处只是把
`for key in keys { object_get_own_property(key) }` 换成 `snapshot + object_snapshot_*`。

**（2）快照的失效条件必须写死、且要能被测到。** 快照记的是槽位 + `props_epoch`；epoch
任何一次写入/删除/重定义都会变。这不是保守（"宁可不命中"），是语义要求：getter 中途
`delete o.b` 或把它改成不可枚举，是 test262 真的会看的可观察行为，所以每个键都要先问
epoch 再用槽位。`tests/object_enumeration.rs` 里专门有三条测这个（getter 把后面的键改成
不可枚举 / delete / 新增键不扩展本次遍历）。

**（3）"走快照的表"不等于"变快了"。** `Object.freeze`/`seal` 确实换成了快照，但它们
每键 `define_own_property` 改属性表，epoch 从此与快照不符，后面的键全部回退——实测仍是
O(N²)（8k/16k/32k 380/1433/7888 ms）。**换到一个带失效条件的快速路径，必须量一下那条路径
到底命中了几次**，别把"代码里出现了快照"当成"性能修好了"。同理 `getOwnPropertyDescriptors`
82/300/1694 ms 的余下成本在"每键建描述符对象 + 插进结果对象"，也是插入侧。

**（4）剩下的 O(N²) 在另一侧：属性表插入。** `props: Vec` + `try_define_key` 按名线性找
已有键，于是 `o["k"+i] = i`（324/1208/6686 ms）、`Object.assign`/spread 的目标端
（241/875/4916 ms）都还是二次的。这是 `JsObject` 内部表示（要不要加哈希索引/形状表）的
决定，不是枚举 bug，写在 §11 的遗留里。**当天随后也修了，见 §6.5j。**

### 6.5j 2026-12-31：属性表插入的 O(N²)——索引要能回答"没有"，且失效点必须列全

**（1）"命中才用索引"不够，插入要的是"未命中 = 不在表里"。** 第一版 `prop_slot` 写成
「索引有就查它，没有（`?` 早退）就扫 `props`」：读路径上没问题，于是 `Object.keys` 变得
很快，**但 `o["k"+i] = i` 的每个新键都未命中，每个新键都扫一遍全表**——32k 插入 2470 ms 只
比改前的 5479 快了 2.2×（还是二次的）。用 `perf` 一看 60% 在 `prop_slot_ref` + 38% 在
`memcmp`。真正的 O(1) 需要「表有 N 项、索引索引了全部 N 项 → 索引没说有就是没有」这个
**断言**，它比"命中复核槽位"强得多：只要索引可能漏项（删除后没重排、`retain` 后没清），
这个断言就会给出**错答案**而不是慢答案。所以：改完后 32k 插入 **26 ms**（线性）。
**量插入必须量"建表"本身，不能只量查找**；`best(..)` 里也要让键数组在计时外建好。

**（2）失效点要一次列全，而且要选对"丢"还是"修"。** 能改 `props` 的地方只有 5 处
（`push_prop` 的两条路径、`try_define_key` 替换、`delete_key_inner` 的 `remove`、
`set_home_object` 的 `retain`、`array_set_length`/`array_truncate` 的 `drop_sparse_indices`），
外加 `with_mut`（外部直接改表的唯一入口，进出各清一次）。第一版给 `remove` 也用了"丢索引"，
结果 `delete+re-add` 一轮的 32k 从 13.5 s 变成 28.8 s（每次删都丢索引、下次插又重建全表）。
**`remove` 要的是原地重排槽号**（O(N)，和 `Vec::remove` 已经付的位移一个量级），
`retain`/截断/`with_mut` 才适合丢。放掉索引的一侧，下个查找会重建（`prop_index()` 里
`stale || (needed && none)`），所以"丢"不是永久退化。

**（3）小对象不能为它付内存。** `PROP_INDEX_THRESHOLD = 32`：表小的时候线性扫 31 个槽比
哈希一个键还快，而且程序里绝大多数对象只有几个属性。索引字节按同一套容量模型计入 `-d`
的 `properties` 行（`prop_index_bytes`），否则报告会说对象只有表、实际还锁着两张 map。

**（4）还有两处同类，仍未修**：`delete` 全部 N 个键（`Vec::remove` 的 O(N²) 位移，32k 2121 ms）
与 `getOwnPropertyDescriptors` 的每键新建描述符对象（小对象不进索引）。`delete` 要的是
`props` 的 O(1) 删除（tombstone 或 `swap_remove` 加一个槽位映射），那是更大的表示改动。

## 7. 文件索引

| 想知道 | 看 |
|---|---|
| 目标与非功能需求（NFR-1…12） | [`docs/requirements.md`](docs/requirements.md) |
| **test262 现在多少、差距在哪、每条修了什么** | [`docs/test262-status.md`](docs/test262-status.md)（§2 数字、§3 失败面、§4.NN 每个根因一节、§4.52 生成器、§4.53 内部槽） |
| 下一轮修什么、为什么这么排 | [`docs/plan-next.md`](docs/plan-next.md)（**已标为历史排期表**，当前的排期看 `docs/m13-plan.md` / `docs/m14-plan.md`） |
| **M13 的 `Temporal` 工期与门禁** | [`docs/m13-plan.md`](docs/m13-plan.md)（A 期 537/538、门禁 95%；§10.6 是工期实测与估计相反的那一段） |
| **M14 的 `Intl` 工期、分期门禁、area 归属** | [`docs/m14-plan.md`](docs/m14-plan.md)（§5.6 写明"只看目录名会分错"——64 条 `DateTimeFormat` 失败属于 M13） |
| **承诺面（哪些 pub 项算 API）** | [`docs/api-surface.txt`](docs/api-surface.txt)（4197 promised / **1243** internal；1.0.0 时为 4194/1125，S1.4 新增 `Gc::try_new`/`GcAllocError` 到 1230，`intl402` 修复再加 13 个 `#[doc(hidden)]` 跨 crate 助手），生成与校验是 `scripts/api-surface.py --check` |
| Windows 方案的每一步与验收口径 | [`docs/m16-plan.md`](docs/m16-plan.md)（方案 C；§6 第 3 条与 §9.1 是口径） |
| 宿主层缺口（`std`/`os`） | [`docs/test262-status.md`](docs/test262-status.md) §4.37 / §4.38；测试头注释见 `crates/quickjs-host/tests/` |
| `std`/`os` 怎么设计的、fd 多路为什么分层 | [`docs/m9-plan.md`](docs/m9-plan.md) |
| M12b 每一轮的账、为什么这么排 | [`docs/m12-plan.md`](docs/m12-plan.md)（§4 末是真·指纹 C 表） |
| NFR-6 该不该放开、0.5× 的障碍是什么 | [`docs/nfr-6-discussion.md`](docs/nfr-6-discussion.md)（§27 = 2026-12-16 的重算：`execute` 的 39.5% 里含臂体） |
| **NFR-2 能不能靠一次架构改动关掉（两个 spike 的模型、数字、怎么跑）** | [`docs/spikes/README.md`](docs/spikes/README.md)——平帧 −46.4 ns/call、换分派形状四条假设全零、每条记录 2.3× 未归因 |
| C ABI 层为什么必须位兼容 | [`docs/m15-plan.md`](docs/m15-plan.md) |
| 这轮改了什么 | [`CHANGELOG.md`](CHANGELOG.md) |
| 解释器 | `crates/quickjs-pure/src/interp.rs`（`run_fast` 快路、`execute_fused` 融合、`step` 慢路）。MOP 的命名空间入口搜 `trigger_deferred_namespace_for_key` |
| 指令解码与融合 | `crates/quickjs-pure/src/insn.rs` |
| 字符串/值表示 | `crates/quickjs-pure/src/value.rs`（`Wtf8`、`Bytes`、`JsString`） |
| GC 与 `Gc::get_mut` | `crates/quickjs-gc/src/lib.rs` |
| 宿主层（`std`/`os`/事件循环） | `crates/quickjs-host/src/` |
| **`Intl` / `Temporal` 的实现**（locale 数据、CLDR 表、日历与 tz） | `crates/quickjs-intl/src/`——**两个 feature `intl` / `temporal`，默认都关**；关着时依赖闭包为空（NFR-7 断言） |
| **模块系统**（加载/link/求值/延迟命名空间/异步 TLA） | `crates/quickjs-pure/src/module.rs`——`InnerModuleEvaluation` 在文件中部，`import defer` 的触发点搜 `trigger_deferred_namespace` |
| **作用域解析**（`let` 可见性、类作用域、闭包转发） | `crates/quickjs-compile/src/compiler.rs` 的 `resolve_slot` / `declare_var`——**改作用域前先读 §6.5b（3）** |
| 模块解析 / 内建模块名 | `crates/quickjs-pure/src/module.rs`（`load_native` 钩子）、`crates/quickjs-cli/src/modules.rs` |
| 基准 | `scripts/bench/microbench.js`、`scripts/bench.sh`（`--assert` 跑回归判定） |
| 上游 C 源码（对照用） | `oracle/quickjs-master/`（`quickjs-libc.c` 的 `_WIN32` 分支是 M16 的规格） |

## 8. 常用命令

`T262` 是 test262 的根。**这台 macOS 上现在有完整 checkout**：仓库里的 `tc39/test262`
（完整克隆，pin 在 `3bdf15a6`，`harness/` 与 `test/harness/` 都在），
`export T262=$PWD/tc39/test262` 即可。换机器就按 §5.1 clone 并 `checkout 3bdf15a6`。

```bash
export T262=/tmp/test262          # ← 换机器第一件事

# 单目录（先跑小的，快）
./target/release/test262 --root $T262 --dir test/language/import --show-failures 3

# 只要失败清单（聚类就靠这个）
./target/release/test262 --root $T262 --dir test/language \
    --show-failures 0 --outcomes /tmp/la.txt
grep '^FAIL' /tmp/la.txt | sed 's|.*test/language/||'

# 全量两个套件（各约 5 分钟）→ 差分；−regressed 必须是 0
./target/release/test262 --root $T262 --dir test/built-ins --show-failures 0 --outcomes /tmp/bi.txt
./target/release/test262 --root $T262 --dir test/language   --show-failures 0 --outcomes /tmp/la.txt

# 另外两个套件：要 feature，脚本会自己编一个带 intl+temporal 的 qjs（约一次全量构建）
QJS_EXPERIMENTAL=1 ./scripts/test262.sh intl402
QJS_EXPERIMENTAL=1 ./scripts/test262.sh built-ins/Temporal

# 逐用例差分（**唯一正确的比较方式**，别比通过总数）
python3 - <<'EOF'
def load(p): return {r[1]:r[0] for r in (l.rstrip('\n').split('\t') for l in open(p) if l.strip())}
old, new = load('/tmp/la_prev.txt'), load('/tmp/la.txt')
print("回归:", [n for n in old if old[n]=='PASS' and new.get(n)!='PASS'])
print("新通过:", sum(1 for n in old if old[n]!='PASS' and new.get(n)=='PASS'))
EOF

# staging 与参考实现逐用例分类；输出的 target/staging-parity/{ours,reference}.txt 留着
./scripts/staging-parity.py --list 200

# 门禁（fmt + clippy + tests + 6 个门禁，必须 exit 0）
./scripts/check.sh

# 性能回归（不进 check.sh：墙钟阈值在共享机器上按构造就是 flaky）
# 发布树用 repeat=3 取稳定值；repeat=1 的抖动另行记录
./scripts/bench.sh --assert
BENCH_REPEAT=3 ./scripts/bench.sh --assert

# 发布：一条命令做完全部四步（tag、push 到 gitee+gh、GitHub release、crates.io 七个 crate）
# 前置：工作树干净、已在 main 上、**且 commit 已推到每个远端**（否则 preflight 拒绝）
git push gitee main && git push gh main && ./scripts/release.sh
./scripts/release.sh --dry-run         # 只打印计划，不动任何东西
```

本机 `CARGO_HOME` 在 `/home/q/cot/repo/cargo`（仓库工作区之外）。受限会话里跑
`release.sh` 时，`publish` 可能已传完前几个 crate，随后在验证 tarball 时因写 registry
缓存 `Permission denied` 中止。tag/GitHub release 此时已创建，不要重跑 `release.sh`；
换一个工作区内、没有被 source replacement 的可写 `CARGO_HOME`（如
`$PWD/target/cargo-home`）跑 `./scripts/publish.sh --upload`，脚本会跳过已经发布的
版本并补齐剩余 crate，之后再按上面的方法逐项校验。

`/tmp/test262-380d42b7` 与 `/tmp/tc39-test262` 都是早先的位置，现在都没了（`/tmp` 会被清）。
**现在的位置是仓库里的 `tc39/test262`**（完整克隆，已在 `.gitignore` 里），§5.1 的
`git rev-parse --short HEAD` 判据照旧适用。

## 9. 提交约定（照做即可）

1. 改代码 → `cargo fmt --all`
2. 全量两个套件 → `python3 scripts/test262-diff.py /tmp/la.txt` 确认 **−0 回归**
   （有回归先修，不要带着发；当前 pin `3bdf15a6` 上 `built-ins` 18497/18506、`language`
   23893/23895，逐用例对基线 +0/−0）
3. `./scripts/check.sh` → exit 0（**换了机器第一次之前先 `cargo fetch`**，否则 `intl` 那棵树
   会以 `--offline` 失败，见 §6.5g；macOS 上还会多一条 NFR-7 的 `core-foundation-sys` 误报）
4. 更新**五份**文档，数字**必须来自实测**：
   - `docs/test262-baseline.txt.gz` 与 `docs/test262-language-baseline.txt.gz`
     ← 两个 outcomes 文件 gzip 一遍（`mtime=0`，见下面的 `conv` 片段）
   - `docs/test262-status.md` §2 表格（通过数/失败数）+ 新增一节 §4.NN
   - `docs/capability-report.md` 与五个 crate 的 README：**不要手改**，跑
     `python3 scripts/gen-capability-report.py`（`--check` 是门禁）
   - `README.md` 顶部加一条 bullet，上一条保持不动（历史条目从不下移）
   - `CHANGELOG.md` 新增版本条目
   - **`handoff.md` 的 §2 / §3 / §10 / §11**（数字、失败聚类、待办、已知遗留）
   - 动到 `Intl`/`Temporal` 时**另外**重测 `intl402` 与 `built-ins/Temporal`，数字写进
     `docs/test262-status.md` **§2.1**（那两个套件不进基线，**按 area 报，不报总百分比**）
5. `Cargo.toml` + `crates/quickjs-capi/Cargo.toml` 一起升版本（`check-versions.py` 会验）；
   五个 `crates/*/README.md` 里的版本串一起改
6. 再跑一次 `check.sh`（`verify-claims.py` 会核对 README 里的 **47** 个数字）
7. `git commit` → **`git push gitee main && git push gh main`** → `./scripts/release.sh`
   （这一条做 tag、push tag、GitHub release、crates.io 七次上传；**只 commit 不发版 = 没做完**，
   见 §6.5b（1）。`release.sh` 可重跑）
8. 七个 crate 全部 `Published` 才算完；`gh release list | head -1` 与
   `git ls-remote --tags gh | grep vX.Y.Z` 各确认一次

**注意**：`verify-claims.py` 会把 README 里发布的所有数字和实测对账。写文档时不要四舍五入
或凭记忆填。

基线 gz 必须用 `mtime=0` 重压，否则每次生成都是二进制 diff（`gzip -c` 会带时间戳）：

```python
import gzip
for src, dst in [("/tmp/la.txt", "docs/test262-language-baseline.txt.gz"),
                 ("/tmp/bi.txt", "docs/test262-baseline.txt.gz")]:
    with open(dst, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as g:
        g.write(open(src, "rb").read())
```

**一条纪律**：`scripts/check.sh` 全绿才提交。它已经抓到过：稀疏数组答错、
`FinalizationRegistry` 不触发、`test_with` 的 `ReferenceError`、以及一个永远绿的回归检查。
**这些都不是靠读代码发现的。**

**提交信息里不许有 AI 署名 trailer**（`Co-Authored-By:` 这类，以及 `noreply@anthropic.com`）：
用户 2026-12-15 定的规矩。当天把 v0.18.0–v0.24.0 之间那 7 条（`29a73ea`、`ac4df8c`、`94a1bda`、
`7164778`、`9341b56`、`36e9244`、`7cb2e48` 是旧号）连历史一起改写了，`main` 与 8 个 tag 强推，
tag 的指向和逐字节内容不变。四道闸门：`AGENTS.md`（一开始就不写）、`.githooks/commit-msg`
（本地拒收，`core.hooksPath` 由 `check.sh` 幂等接上）、`check.sh` 末段的全历史扫描、
`.github/workflows/commit-msg.yml`（推送后自己跑）。判据与天花板见 README「提交约定」。

## 10. 待办

- [x] ~~**P2：清零 `test/staging` parity gap**~~（[`docs/p2-plan.md`](docs/p2-plan.md)）—— C1 完成
  （v0.29.7，9 条）、C2 完成（v0.29.8，7 条）、C3 完成（v0.29.9，6 条）、
  C4 完成（v0.29.10，8 条）、C5 完成（v0.29.11，4 条）、C6 完成（v0.29.12，13 条，
  另顺带修掉 C7 的 1 条）、C7 修掉 26 条（v0.29.13，余 4 条）；C7 最后 4 条在 v0.29.14
  修掉，**P2 完成，parity gap 0**。
- [x] ~~**P3：稳定性问题**~~（[`docs/p3-plan.md`](docs/p3-plan.md)）：
  S1 完成（v0.29.15：Rust 宿主回调 panic → `InternalError`、解析器 mutation smoke fuzz、
  深嵌套栈溢出修复）；S2 完成（v0.29.16：C ABI 全部 223 个 `extern "C"` 入口的
  `catch_unwind` 边界与逐形状 fallback）；S3 完成（v0.29.17：默认执行期/资源压力 fuzz，
  原生栈、GC 深链、ArrayBuffer 记账等发现项修复）。**P3 完成**。
- [ ] **P4：把 NFR-2 从 0.15× 推向 0.25×**（[`docs/p4-plan.md`](docs/p4-plan.md)）：
  **S1 完成**（v0.29.18：`global:write` 0.14× → 0.20×，14/14 达到 0.15×，③ 无回退）。
  **S2 完成**（v0.29.19）：对 11 条低于 0.25× 的用例完成可复现成本测量并写 go/no-go；
  **判定 no-go，S3 未授权**。P4 固定清单到此结束。NFR-2 ② 已放弃；0.5× 不在 P4。
- [x] **发布 v1.1.1（换 test262 pin 的 patch）**（2026-12-30）—— pin `380d42b7` → `3bdf15a6`、
  两份基线重录、修掉新 pin 暴露的 29 条失败（`intl402` 3416/3425、`built-ins/Temporal`
  4617/4628）；没有公开 API 增量（promised 4197、C ABI 223 个导出、internal 1230 → 1243），
  所以是 patch；发布提交 `bf70c2d`、annotated tag `v1.1.1`、GitHub release、七个 crate 的
  1.1.1 与干净安装冒烟、`./scripts/check.sh` exit 0 均已验证（§0/§2）。
- [x] **P5 收尾发布 v1.1.0**（2026-12-29）—— S1.4 + S2 + S3.1/S3.2 + S4 的 7 条真失败随本版
  发布；发布提交 `907effd`、annotated tag `v1.1.0`、GitHub release、七个 crate 的 1.1.0 与
  干净安装冒烟、`./scripts/check.sh` exit 0 均已验证，记录见 §0/§2。
- [x] **P5 S0：1.0.0 发布门**（[`docs/p5-plan.md`](docs/p5-plan.md)）—— 2026-12-23 授权并
  完成；发布提交 `0345967`、annotated tag `v1.0.0`、GitHub release、七个 crate 与干净
  安装冒烟均已验证，条件 5 关闭。
- [x] **1.0.1 文档修正 patch**（2026-12-23）—— 发布提交 `8147aae`、annotated tag
  `v1.0.1`、GitHub release、七个 crate 与干净安装冒烟均已验证；只修正 1.0.0 包内
  README/bench 文档，不改引擎/API，不授权 S1–S4。
- [x] **P5 S1.1–S1.2：分配点清单与测试注入器**（[`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md)）
  —— 2026-12-23 授权并完成；默认引擎 14 个显式 fallible 入口，C1–C12 未覆盖/保留边界；
  `alloc_failure` 父子进程注入器；仅 `padStart` 第一个 buffer 实测，不修引擎。
- [x] **P5 S1.3 + S1 整批验收**：C2–C10 已完成并注入验证（`alloc_failure` 共 26 个测试）；
  2026-12-25 整批验收通过并随 v1.0.2 发布（两个主套件逐用例 +0/−0、staging parity gap 0、
  intl402 与实验模式无新增差异、bench ① 14/14 ≥0.10×、③ exit 4 仅作诊断）。
  每类完成后的记录见
  [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md) 与
  [`docs/p5-plan.md`](docs/p5-plan.md)。
- [x] **P5 S1.4：`Gc::new` 对象图 spike 与实施**（2026-12-28）—— spike 结论是需要新增公开
  `Gc::try_new`（约 692 个构造点），见
  [`docs/api-proposal-gc-try-new.md`](docs/api-proposal-gc-try-new.md) 与
  [`docs/s1.4-gc-spike.md`](docs/s1.4-gc-spike.md)；同日按提案批准落地：`Gc::try_new` +
  `GcAllocError` + `Heap::try_register`（`crates/quickjs-gc/tests/try_new.rs`）、引擎改走
  隐藏 `try_*` 与 `Interp::box_alloc` → 可 catch 的 `InternalError: out of memory`、
  `alloc_failure` 新增对象盒拒绝用例、`docs/api-surface.txt` 重录 **4197 promised / 1230
  internal**（当时 SHA-256 `2ead0513…`；2026-12-29 的 `intl402` 修复再加 13 个 internal
  助手，现为 1243，SHA-256 `401a7a70…`）。
  残余 abort 边界（total helper、`Drop for Gc`/`Heap::collect` 的 C11）见
  [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md) C1 行。
- [x] **P5 S2：大索引数组溢出存储**（2026-12-28）—— `ObjectData.overflow: BTreeMap<u32, Property>`
  用于 `>= ARRAY_ELEMENT_LIMIT` 的数组索引，读写删/枚举/截断/`seal`/`freeze` 全部走溢出表，
  新建条目按 `OVERFLOW_ENTRY_BYTES` 计入 heap 与 `-d` 报告；新增
  `crates/quickjs-pure/tests/overflow_array.rs`（当时 10 个测试，2026-12-31 增到 12 个，
  见上一条）。记录见
  [`docs/p5-plan.md`](docs/p5-plan.md) S2 完成记录与 [`docs/s2-overflow-design.md`](docs/s2-overflow-design.md)。
- [x] **`for…in` 三处二次复杂度 + `overflow_array.rs` 计时测试加固**（2026-12-31，提交
  `b243a55`）—— 键列表从 `for_in_record` 的属性表挪进 `"__keys"` 数组（`for_in_advance`
  不再每步按名查表）；重查枚举性走 `"__slots"` 记下的槽位 + 目标 `props_epoch` 守卫的
  `JsObject::enumerability_at_slot`（epoch 变或键不来自 `props` 仍完整查）；`visited` 改
  `HashSet`；稀疏数组的稠密前缀扫描按 `array_allocated()` 截断（`a.length = 4294967295`
  的 `for…in` 7.95 s → 0 ms）；Proxy `ownKeys` 的 symbol 不再进键列表、键按 WTF-8 比较。
  三个新 `JsObject` 助手都是 `pub(crate)`，promised 4197 / internal 1243 不变。实测
  `for…in` 8k/16k/32k：普通对象 92/317/1525 → **5/10/21 ms**，溢出数组 **7/14/30 ms**。
  `crates/quickjs-pure/tests/overflow_array.rs` 计时测试改 min-of-reps + 8× 界并计时
  `for…in`，另增 2 条稀疏 length / 溢出键顺序回归 → 12 个测试；`test262` 相关 area
  逐用例不变（`statements/for-in` 119/119、`built-ins/Object` 3413/3413、
  `built-ins/Proxy` 274/274、`language/expressions/object` 1186/1186）。
  `RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` exit 0；教训见 §6.5h。
- [x] **`Object.keys`/`values`/`entries` 等逐键枚举改走属性表快照**（2026-12-31，
  提交 `4300277`）—— `crates/quickjs-pure/src/object.rs` 新增 `PropertySnapshot`（一次哈希建
  `props` 索引 + 槽位 + `props_epoch`），`interp.rs` 新增 `object_own_property_snapshot` /
  `object_snapshot_own_property` / `object_snapshot_get_property`；走它的是 `Object.keys`/
  `values`/`entries`/`assign`/spread/`JSON.stringify`/`getOwnPropertyDescriptors`/
  `defineProperties`/`freeze`/`seal`/`isFrozen`/`isSealed`/`groupBy`/`allSettled` keyed/
  import attributes。`property_entries` 的影子测试也改成一次 HashSet。没有公开 API 增量
  （promised 4197 / internal 1243）。实测 8k/16k/32k：`Object.keys` 73/260/1306 →
  **1/2/4 ms**、`values` → 0/1/3、`entries` → 2/3/8、`JSON.stringify` 146/529/2598 →
  **2/5/10**；`freeze` 仍 380/1433/7888（每键改表 → epoch 变 → 回退）、赋值 324/1208/6686、
  `Object.assign` 241/875/4916 是**插入侧**的 O(N²)，留在 §11。新测试
  `crates/quickjs-pure/tests/object_enumeration.rs`（7 个）；`test262` 相关 area 逐用例
  +0/−0；`RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` exit 0；教训见 §6.5i。
- [x] **属性表插入/删除改走键索引（§11 那条遗留）**（2026-12-31）——
  `ObjectData.prop_index: Option<PropIndex>`：表到 **32** 个属性才建，字符串键按 WTF-8 哈希、
  symbol 按 identity（`props` 仍是定义顺序的 `Vec`）；只在项数与表长一致时信任，命中复核
  `props[slot].0 == key`，未命中在索引有效时直接答"不在表里"（这才是插入 O(1) 的关键）；
  删除**原地重排槽号**不丢索引；`retain`/数组截断/`with_mut` 清索引；`prop_index_bytes`
  计入 `-d` 的 `properties` 行；`props_slots_at` 改为直接查表索引。没有公开 API 增量
  （`PropIndex` 私有、`prop_index_bytes` 是 `pub(crate)`，promised 4197 / internal 1243）。
  实测 8k/16k/32k：赋值 324/1208/6686 → **7/13/26 ms**、`Object.assign` 241/875/4916 →
  **4/8/18**、spread → 2/5/11、`Object.freeze` 380/1433/7888 → **2/4/9**、
  `getOwnPropertyDescriptors` 82/300/1694 → **4/8/18**；`Object.keys`/`for…in` 不变。
  **未修**：`delete` 全部 N 键仍 86/392/2121 ms（`Vec::remove` 位移 O(N²)）。新测试 →
  `object_enumeration.rs` 10 个（+3：插入侧增长界、跨阈值 200 轮 churn、大对象 getter
  中途 delete）；`test262` Object 3413/3413、JSON 164/164、Proxy 274/274、Reflect 153/153；
  `RUSTUP_TOOLCHAIN=1.101.0 ./scripts/check.sh` exit 0；教训见 §6.5j。
- [x] **P5 S4：test262 重钉试跑与分类**（2026-12-28）—— 隔离 checkout `3bdf15a6` 上
  built-ins 18490/18506、language 23893/23895，0 回退；分类出 7 条真失败、11 条两边都失败、
  12 条新增 SKIP；**决定不换 pin**（仍为 `380d42b7`），见
  [`docs/s4-test262-repin-trial.md`](docs/s4-test262-repin-trial.md)。
- [x] **P5 S3：可选 feature clippy 矩阵与 `Interp::execute` 体积守卫**（2026-12-29）——
  S3.1 修掉只在 `intl`/`temporal` 下出现的告警，`check.sh` 跑四个组合、CI 新增
  `clippy-features` 矩阵 job；S3.2 新增 `scripts/execute-size.py` + 基线
  `scripts/execute-size.txt`（release `qjs` 里 `execute_instruction` 44163 / `execute_bytecode`
  10406 / `execute_fused` 2766 / `execute` 471 字节，rustc 1.100.1，容差 +2%，超限 exit 1
  并打印旧值/新值/如何重录）。**2026-12-31 用 rustc 1.101.0（CI stable 现在的版本）重录**：
  `execute_instruction` **44120** / `execute_bytecode` **10314** / `execute_fused` **2743** /
  `execute` **471**（对 1.100.1 基线是 −0.14% / −0.88% / −0.83% / 0%，全部**变小**，在容差
  内的工具链漂移；重录后 `scripts/execute-size.py` 逐项 +0.00%）。记录见
  [`docs/p5-plan.md`](docs/p5-plan.md) S3 完成记录与 S3.2 续。
- [x] **P5 S4：7 条真失败修复**（2026-12-29，用户决定顺手修；**仍不换 pin**，基线
  checkout/基线文件/跳过判据都没动）——四处改动：`substr` 的 `length` 用
  `ToIntegerOrInfinity` 并夹取（修 `''.substr(0,{valueOf(){throw}})` 不转换与
  `'abc'.substr(1, Infinity)` 的 panic）、`set_property_with_key_receiver_aware` 改
  `JsResult<bool>` 让 `Reflect.set` 对不可扩展数组答 `false`、`Object|Map.groupBy` 的
  回调/`ToPropertyKey` 抛错走 `IfAbruptCloseIterator`、`Iterator.prototype.drop` 用
  `iterator_step_without_value` 不读被丢弃结果的 `value`。新增
  `crates/quickjs-pure/tests/s4_fixes.rs`（4 个测试）。隔离 checkout `3bdf15a6` 重跑：
  built-ins **18497/18506**（9 FAIL 全为两边都失败）、language **23893/23895**（2 FAIL
  仍为两边都失败），逐用例只有那 7 条 `FAIL → PASS`。记录见
  [`docs/p5-plan.md`](docs/p5-plan.md) “S4 真失败修复”。
- [x] **`intl402` 换 pin 带来的 15 条失败修复**（2026-12-29，随 v1.1.1 发布）——五处改动：
  `NumberFormat`/`DateTimeFormat` 的 `get format` 缓存 `[[BoundFormat]]`；`Temporal` 的 IXDTF
  字符串路径拒绝 `[u-ca=islamic]`（`quickjs-intl/src/temporal/plain.rs` 的
  `reject_intl_only_annotation`，单测 `islamic_alias_is_refused_on_every_string_path`）；
  `ZonedDateTime::equals` 对 `EST5EDT`/`CST6CDT`/`MST7MDT`/`PST8PDT` 四个 split legacy zone
  按名字比较（`SPLIT_LEGACY_ZONES`）；`PluralRules` 与 `NumberFormat` 的
  `ToIntlMathematicalValue` 精确十进制/BigInt 路径（新增
  `quickjs-pure/src/builtins/intl/mathematical.rs`，`quickjs-intl` 的 `Dec` 助手与
  `operands_for_*_dec`）。`intl402` **3416/3425**（`intl402/Temporal` **2071/2071**），余 9 条
  是 ICU4X CLDR 缺口；promised 仍 4197、internal 1230 → **1243**。记录见
  `docs/test262-status.md` §4.74。
- [x] **换 test262 pin：`380d42b7` → `3bdf15a6`，整套基线重录**（2026-12-29，v1.1.0 之后
  的单独决定；随 v1.1.1 发布）—— 仓库 checkout 切到 `3bdf15a6e2`（完整克隆），两份基线 gz 重录
  （首行 `# test262 3bdf15a6e2`、`mtime=0`），`docs/test262-status.md` 新增 §4.73 并重写
  §2/§2.1/跳过表，`docs/capability-report.md` 与五个 crate README 重新生成（百分比两位小数），
  README/compatibility/p5-plan/s4-trial/requirements/CHANGELOG/handoff 数字同步。**没有引擎
  改动、跳过判据一条没动**；默认 `built-ins` **18497/18506**、`language` **23893/23895**，
  逐用例 0 回退，11 条 FAIL 参考实现同败；`staging` 1348/1384、实验模式 `built-ins`
  23108/23142、`intl402` 3402/3425（其后修掉 15 条，现 **3416/3425**，§4.74）、
  `built-ins/Temporal` 4603/4628（其后修掉 14 条，现 **4617/4628**，§4.75）。
- [x] ~~根 `handoff.md` 与 `docs/handoff.md` 两份并存~~ —— **已合并**（v0.16.9），
  `docs/handoff.md` 删除，README 与三处测试注释的引用一并改到这份
- [x] ~~push 五个 tag 和 5 个 commit 到 `gh`~~ —— `git ls-remote --tags gh 'v0.16*'` 可见
  `v0.16.2`–`v0.16.9`
- [x] ~~批次 A/B/C/D/E~~ —— 全部完成，见 §2 的表
- [x] ~~v0.17.38 / v0.17.39 / v0.17.40 三版全部发布~~ —— tag、GitHub release、crates.io 六个
  crate 均已确认
- [x] ~~**Linux 首次接手**~~ —— v0.17.41 在这台机器上做的：test262 重新 clone 并钉在
  `380d42b7`（`/tmp/tc39-test262`），`m15-capi.sh` 四个模式**真跑**并抓到一条 stop-ship
  （§3.3 第 2 条），两个套件全量重测。**还没做**：`bench.sh` 的 Linux 基线（见下）
- [x] ~~**`docs/m12-plan.md` 需要一张 Linux 的性能基线表**~~ —— v0.17.46 补上（带机器键
  `<!-- nfr2-baseline Linux-x86_64 -->`），v0.17.47 按新口径重记一次。`bench.sh` 优先读这张，
  没有标记时回退到 canonical 并在屏幕上说明
- [x] ~~**NFR-9 的字节码反汇编**~~ —— v0.17.48：`qjs --dump-bytecode`，并在同一天抓到
  `catch` 块不重置完成值的 bug（§6.5f）。**NFR-9 四项齐了**
- [x] ~~**在 Linux 上量 `call:recursion` 的每次调用指令数**~~ —— v0.17.48 量完：
  空调用 1276 条对参考 246、`add(s,1)` 1863 对 320、`fib` 每步 2397 对 419（5.7×），
  IPC 3.35 对 4.85。**结论不变**：要动架构（分派或不建帧），不是这一层。数字与量法
  （混合核心必须 `taskset`）在 `docs/m12-plan.md` 指纹 D 续 2、`requirements.md` §4
- [x] ~~**下一个真目标：`qjs` 的启动**~~ —— v0.17.49 做完第一条：realm 里那两段 JS 搬到
  `builtins/*.js`，`scripts/gen-builtin-bytecode.py` 在 build 时编成字节码签入，启动只
  `deserialize`。`-e '1+1'` 的 32.8M → **8.0M** 条指令、6.5 → **1.47 ms**、42K → **9.7K** 次
  `malloc`（参考 3.2M / 0.76 ms）。**第二条是假的**：属性缓存的 4096 项改成按需分配反而多
  1% 指令（`property:monomorphic` 命中率本来就是 100.0%），已回退，数字与教训在
  `m12-plan.md` 指纹 D 续 3。剩下的 8.0M 对 3.2M 是第 3 条（realm 里逐项 `Gc::new`），
  profile 里已是长尾，没有再值一整块的
- [x] ~~**发布面比 API 大，而且没有闸门**~~ —— v0.18.0 三步做完：① `scripts/api-surface.py`
  + `docs/api-surface.txt` + `check.sh` 的 `--check`（按**包名**逐 crate 导出 rustdoc
  JSON，沿 `use` 走 re-export，双向拦）；② 机制用 `#[doc(hidden)]` 收回承诺，**不是**
  `pub(crate)`（它们出现在必须保留的签名里），快照从 3877 reachable 切成 **2768 promised /
  1109 internal**；③ 32 个 enum 加 `#[non_exhaustive]`、14 个故意不加，判据是"调用者拿到
  没见过的变体能不能做事"，由编译器的 6 处穷尽匹配逼出来。
  **顺手抓到的老 bug**：`compatibility.md` 的"1323 个 pub 项"是另外五个 crate 之和，
  `quickjs-pure` 整个不在里面（两个 crate 的 lib 都叫 `quickjs`，rustdoc 输出互相覆盖）。
- [x] ~~**M14 `Intl` 六个构造器**~~ —— v0.20.0/v0.21.0/v0.22.0 做完（`Intl`+`Locale`、
  `NumberFormat`、`DateTimeFormat`、`supportedValuesOf`、`Collator`、`PluralRules`、
  `ListFormat`、`RelativeTimeFormat`）。**`Intl` 这一层到此收口**，余下 314 条失败在 M14 之外
- [x] ~~**M14 E 期：`Segmenter` / `DisplayNames` / `DurationFormat`**~~ —— **v0.24.0 发完**：
  `intl402` **+239 / −0**（3071 → 3310/3394），三个 area 全满；`Duration.prototype.
  toLocaleString` 接上 `DurationFormat`，于是 M13 的最后一条也绿了（`intl402/Temporal`
  **2051/2051**，两个 Temporal 套件 **6677/6677**）。顺带修三个真缺陷（见 CHANGELOG）。
- [x] ~~**M14 F 期：`Intl.Locale-info` 七个 `getX` + 零散 `intl402` + 内存上限**~~ ——
  **v0.25.0 发完**：`intl402` **+76 / −0**（3310 → **3386/3394**，99.8%），
  `Locale-info` 67 → 64 过、零散 17 → 5。**还开着 8 条**，全部是 ICU4X 2.4 没有的 CLDR
  数据（数字区间模式 3、时间区间模式丢秒 2、日历多项列表 1、区域→时区表 2）。
  另外补上 `--memory-limit` 在按元素个数循环的 builtin 里的检查与「分配失败走
  `InternalError`」（`try_vec_with_capacity` / `try_push`）。**还开着**：那 8 条
- [x] ~~**按元素个数循环的 builtin 缺 `check_memory_limit()`**~~ —— v0.25.0 补完：
  `Array` 的 `push`/`unshift`/`slice`/`join`/`map`/`filter`/`some`/`every`/`find*`/
  `reverse`/`copyWithin`/`sort`、`TypedArray` 的 `fill`/`set`/`sort`/`map`/`copyWithin`/
  `join`/`toLocaleString`、`String.{repeat,padStart,padEnd}`；单笔大分配先
  `Interp::reserve()`。同一轮为部分容器加了 `try_reserve` → `InternalError: out of memory`
  （`Vec::with_capacity`/`push`/`str::repeat` 原本会 abort）。`limits.rs` 十个用例全过。
  **S1.1 更正（2026-12-23）**：当前树里 `String.repeat`、`padStart/padEnd` 的第二个
  buffer、`Array.join` 的成品串仍不是 fallible；`reserve` 只检查 `--memory-limit`。以
  [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md) 为准。**S1.3 C5
  （2026-12-24，完成）** 已修 `repeat`、pad 最终 joined buffer、`Array.join` 成品串、
  JSON/Base64/replace 与 escape/URI 等字符串载荷；保留边界见 C5 记录。
- [x] ~~**M13 的 D/E/F 期，并把 A–C 一起发版**~~ —— **v0.23.0 发完**：D 期
  `ZonedDateTime` 全量（+811/−1）、C 期收尾 `Duration` 545/545 与 `relativeTo` 属性袋
  （+249/−0）、E 期 Temporal 的 `toLocaleString` 接 `Intl`（`intl402/Temporal` 1304 →
  **2050/2051**）、F 期 13 条参考缺陷逐条复跑全过 + `JS_AddIntrinsicIntl/Temporal` 按
  feature 答 `0`/`−1`。这是**第一次做到参考没做到的事**：6676/6677 对参考的 6664/6677。
  余 1 条 `Duration.prototype.toLocaleString` 要 `Intl.DurationFormat`（M14 E 期）
- [x] ~~**macOS 上 `check.sh` 的两条红灯**（§6.5g）~~ —— 两条都修了：
  ① `verify-claims.py` 的 `bytecode_counts()` 现在回 `(counts, why)`，把"cargo 没跑起来"
  （引 cargo 自己的 `error:` 行，并提示 `cargo fetch`）与"跑了但没记数"分开报；
  ② `check-no-engine-deps.sh` 按**目标平台**判 `*-sys`（native + linux + windows + apple，
  与宿主相同的 triple 只算一次），`cc`/`bindgen`/`libc` 仍然无条件拦。判据写进
  `docs/requirements.md` NFR-7 ② 与 `m14-plan` §4.2
- [x] ~~**`docs/compatibility.md` 的"不承诺"清单里 `Intl` 与 `Temporal` 两条已过期**~~ ——
  改成"默认构建下成立"并写清两个开关（feature + `--experimental`）。
  **顺手抓到的同一类漂移**（都不在 `verify-claims` 的覆盖里，所以没人发现）：
  承诺面表还停在 v0.18.0 的 **2768 promised / 1109 internal** 与六个 crate（现在
  **3941 / 1109**、七个，`quickjs-intl` 整行缺失），`quickjs-pure` 那行 1524 → **1590**，
  `#[non_exhaustive]` 32 → **37**。三处都改了，并给 `verify-claims.py` 加了读回
  `docs/api-surface.txt` 的断言（现在共 47 个数字），已反证会红

- [x] ~~**NFR-2 的下一刀：在 Linux（指纹 D）上把「每条记录 2.3×」拆成指令数与 IPC**~~ ——
  **v0.26.0 做完**。`perf stat -e instructions,cycles`（`taskset -c 2`，3 次取中位数，减去启动
  开销，8000 万条记录）把 2.3× 拆成 **2.09× 指令 × 0.75× IPC**：改前自耗 `put_loc` 26.4%
  指令 / 20.3% 周期、`read_loc` 10.9% 周期 / 1.9% 指令、`to_number` 8.9% / 0.18%——`read_loc`
  + `to_number` 合计 19.8% 周期、2.0% 指令，是每迭代两次**出圈调用**的代价（分支/取指），
  不是「做的事多」。
  三个融合臂改成 ① `Frame::loc_ref`/`arg_ref` 按引用读（未捕获槽位零引用计数）、② `AddImmLoc`
  就地读改写、③ `Frame::numbers_lt` 四组合自比（替代两次 `to_number()`，混合 Int/Float 才是
  常态），**分派形状一条没改**。改后 **52.11 指令 / 11.03 周期 / IPC 4.69 / 2.96 ns** 每条记录
  （参考 38.85 / 7.95 / 4.86 / 2.15、模型 42.37 / 8.68 / 4.86）→ **1.34× 指令 × 0.97× IPC**，
  墙钟 0.4755 → 0.2367 s；`bench.sh --assert` 的 `dispatch:empty-loop` **0.37 → 0.68×**、记录值
  0.38 → 0.68（另 5 条记录值按「旧记录与今日实测取较高者」抬高：`global:read` 0.18 → 0.20，
  `dispatch:arith`/`property:monomorphic` 0.16 → 0.17、`property:polymorphic` 0.14 → 0.15、
  `call:loop` 0.15 → 0.16；`string:concat` 0.73 与 `call:recursion` 0.12 是噪声，不抬）；两个主套件
  **+0 / −0**（18406/18406、23740/23740）；`check.sh` exit 0。数字、量法、布局不确定性（同一天
  0.66–0.68、独立脚本 4.08G–4.18G）在 `docs/m12-plan.md` 指纹 D 续 4 / 续 5、`nfr-6-discussion.md`
  §28、`docs/spikes/README.md`。**下一步**：平帧（`call:recursion`）或数清剩下的 53 条指令

- [x] ~~**NFR-2 的下一刀：数清每迭代 208 条指令，再按证据砍**~~ —— **v0.27.0 做完**。
  量法：`perf annotate` 的**样本**有 skid（分支指令被抬高到 6 倍：`0x314896 jne` 3.31% 而真值
  约 1/200），所以只能做**静态 trace**——带 `-C debuginfo=1` 的 release 构建 +
  `perf annotate --stdio -l` 的逐指令行 + 按 `docs/spikes/empty-loop.js` 的回路走一遍。得
  **208 条/迭代 = 52.0 条/记录**（对 `perf stat` 的 52.11 差 0.2%），分桶：分派 58、循环界
  12、**帧解析 33**、**槽位解析 47（22.6%）**、tag 8、立即数 2、真正的工作 48。
  **砍掉的那一块**：槽位解析里「捕获表查表」（`loc_cell.get` 边界检查 + 装载 + `-1` 比较，
  每个被碰槽位 5 条）是**编译期就定死的答案**，每迭代问了三遍。改法
  （`crates/quickjs-pure/src/{insn,interp}.rs`）：① `predecode_with_capture(code, loc_cell,
  arg_cell)`，`fuse`/`fused_at` 八个模式每个都要求**它碰到的每个槽位表项是 `-1`**（表里没这
  一项也不算 plain，损坏的流不融合）；② `Frame::loc_ref`/`arg_ref` → `plain_loc`/
  `plain_loc_mut`/`plain_arg`，直接 `locals.get(slot)`，「捕获槽位回落 `read_loc`」的分支
  整个删掉；③ 契约由 `debug_assert!`（debug 构建每次读都核表项是 `-1`，两个主套件与
  `cargo test` 都跑在该断言下）+ 三条新单元测试守着（`every_fused_record_names_only_plain_
  slots` 逐条核六种循环形状里每条融合记录的每个槽位）。代价：被闭包捕获的循环变量不再融合
  （它改前走的就是 `read_loc` 克隆读，不是回归）。**改后 166 条/迭代 = 41.61 指令 / 8.68
  周期 / IPC 4.80 / 2.29 ns**（参考 38.86 / 7.97 / 4.88 / 2.11、模型 42.36 / 8.68 / 4.88）
  → **1.07× 指令**、周期 1.09×、墙钟 1.09×；`bench.sh --assert` 的
  `dispatch:empty-loop` **0.68 → 0.90×**（发布树 191 ms 对参考 170 ms，四次 0.89/0.90/0.88/
  0.87），记录值 0.68 → **0.90**（唯一抬的一行；`global:read` 0.21、`array:indexed` 0.17、
  `call:loop` 0.16、`object:allocate` 0.31 在噪声里不抬，`string:concat` 0.84 与
  `call:recursion` 0.10 照旧不抬）；`perf report` 99.87% 仍落在 `<Interp>::execute` 一个符号
  里；两个主套件 **+0 / −0**；`check.sh` exit 0。**判据一条没下调**（3 条仍在地板下，② 的
  门槛随最快那条从 0.34 抬到 0.45）。**注意「版本号会改布局」**：同一份源码把 `Cargo.toml`
  的版本从 0.26.0 改成 0.27.0，指令数一条不变而周期 −12%（crate 元数据哈希 → 符号哈希 →
  链接布局 → 热循环取指对齐），改版本号前那棵树上量到的 1.04× / 5.35 IPC 是布局的运气，
  **不能当基线记**——本条目所有数字都是发布树的。数字与分桶在 `docs/m12-plan.md` 指纹 D 续 6
  / 续 7、`nfr-6-discussion.md` §29。
  **下一步：平帧**（剩下的 166 条里帧解析 23 条 = 13.9%，`call:recursion` 0.10–0.12×）

- [x] ~~**`call:recursion` 的 0.15× 阶段目标**~~ —— v0.29.6 平帧后 0.20×；
  `property:method-call` 0.15×、`global:write` 0.20×。NFR-2 的 0.15× 阶段 14/14 于
  v0.29.18 完成；距离 0.25× 的 11 条由 P4 S2 测量，v0.29.19 判 no-go、S3 未授权，见
  `docs/p4-plan.md` 与 `docs/requirements.md` §4
- [x] ~~**`Interp::execute` 的体积预算**（§6.5e（2））~~ —— 2026-12-29 P5 S3.2 落地硬门禁：
  `scripts/execute-size.py` + `scripts/execute-size.txt`，量 release `qjs` 里
  `Interp::{execute, execute_bytecode, execute_fused, execute_instruction}` 的 ELF 符号
  字节数（2026-12-31 重录为 rustc 1.101.0：471 / 10314 / 2743 / 44120，重复构建逐字节
  相同；1.100.1 的旧值是 471 / 10406 / 2766 / 44181，1.101 三项各小 0.1–0.9% 在容差内；
  nightly 1.102 漂 ~−0.9%；容差 +2%）。灵敏度实测：`fast_field_get` 改 `#[inline(always)]` 让
  `execute_bytecode` +729（+7.0%，v0.17.47 的形状），`Nop` 臂体加一段真实代码 +53，
  无关改动 0。超限 exit 1 并打印旧值/新值/差值/百分比与 `--record` 说明；`nm` 缺失或
  二进制无符号时大声跳过。**往循环体里加代码后先跑它**，它只量体积；速度是否真的变了仍
  只能靠 `bench.sh` ①③ 与 `perf stat` 指令数
- [x] ~~**凡按元素个数循环的 builtin 都缺 `check_memory_limit()`**~~ —— v0.25.0 补完
  （`Array`/`TypedArray`/`String` 十几个方法，见上面那条）。剩下的长尾是**没有**按元素
  个数循环、但一次分配很大的地方（`String.prototype.replace` 的展开、`JSON.stringify`
  的产物），它们靠 `Interp::reserve`/`try_vec_with_capacity` 覆盖，还没逐个补
- [x] ~~**P0：staging parity 与 bench 基线工具**~~ —— `scripts/staging-parity.py`（v0.29.4）：
  同一套 `test/staging` 分别跑我们与参考实现，输出 78 条 parity gap / 38 条我们领先 /
  36 条 both fail，并把两份 outcomes 留在 `target/staging-parity/`；handoff §8 记了
  `BENCH_REPEAT=3` 的发布树采样口径。
- [ ] 未跟踪的 `.tmp/` 探针目录已在提交前删除；需要时重建
- [ ] `docs/test262-status.md` §4 的编号是历史追加的，§4.45–§4.53 排在中部而 §4.1–§4.44
  在文件前部（中间被 §5–§8 隔开）。这是文件既有的结构问题，不影响内容，暂未整理

## 11. 已知遗留

- **NFR-2**：① 的地板从 2026-12-21 起是 0.10×，v0.29.18 实测 14/14 达标（最慢
  `property:polymorphic` 0.15×）；**② 离散度已于 2026-12-21 放弃**，不再作为验收项；
  **④ 的 0.15× 阶段已完成（14/14）**，**0.25× 仍为 3/14**，见 `docs/p4-plan.md` 与
  `docs/requirements.md` §4。P4 S2 于 v0.29.19 完成 11 条低于 0.25× 的成本测量，**判 no-go、
  S3 未授权**。**③ 于 2026-12-23 正式豁免为 1.0 门禁，仅作诊断；仍未通过，失败记录保留**。
  平帧（v0.29.6）已把 `call:recursion` 从 0.11× 抬到
  0.20×，M17 已完成；2026-12-16 的两个 spike、v0.26.0/v0.27.0 的 profile 记录见
  [`docs/spikes/`](spikes/README.md)、`docs/m12-plan.md` 指纹 D 续 4–续 9、`docs/m17-plan.md`。
- **C ABI 的 223 个导出符号**（211 个参考 `JS_*` + 11 个 `js_*` 分配器入口 +
  `JS_IsException`）：macOS 上相关门禁 SKIPPED，Linux 上 `m15-capi.sh` 真跑
  （v0.17.41 起这台机器上已验证）。
- **`docs/m12-plan.md` 的性能基线是分机器的**（指纹 A/B/C/D）。带机器键的那张是
  `<!-- nfr2-baseline Linux-x86_64 -->`（v0.17.47 口径），换机器必须重测并追加，别沿用。
  **当前这台 macOS arm64 上没有它自己的表**——`bench.sh --assert` 会回退到 Linux 那张，
  两个平台的数字不可比，要当真就得重测一张。
- **大索引数组已改走溢出表（v1.1.0，P5 S2）**：`>= ARRAY_ELEMENT_LIMIT` 的索引存进
  `ObjectData.overflow: BTreeMap<u32, Property>`，按 `OVERFLOW_ENTRY_BYTES` 计入 heap 与 `-d`，
  `--memory-limit` 现在会让 20 万次高索引写入抛可 catch 的 `InternalError: out of memory`；
  N=16000 高索引写入 1816 ms → 23 ms。设计取舍见 `docs/s2-overflow-design.md`，回归在
  `crates/quickjs-pure/tests/overflow_array.rs`（12 个测试）。
- **~~`Object.keys`/`values`/`entries` 对普通对象是 O(N²)~~（2026-12-31 修掉）**：
  `PropertySnapshot`（`crates/quickjs-pure/src/object.rs`）对 `props` 做一次哈希建索引、
  记下每个键的槽位与 `props_epoch`，epoch 未变时逐键 `[[GetOwnProperty]]` 是槽位读
  （非 `props` 键走各自存储：元素、溢出表、`length`、类型化数组索引）；epoch 变了或对象
  不是普通对象（Proxy / host class / 映射 `arguments` / module namespace）时逐键回退
  `object_get_own_property`。走它的是 `Object.keys`/`values`/`entries`、`Object.assign`、
  对象 spread、`JSON.stringify`、`Object.getOwnPropertyDescriptors`/`defineProperties`、
  `freeze`/`seal`/`isFrozen`/`isSealed`、`Object.groupBy` 的 `zipKeyed`、
  `Promise.allSettled` 的 keyed 形式、import attributes。实测 8k/16k/32k：
  `Object.keys` 73/260/1306 → **1/2/4 ms**、`values` → **0/1/3**、`entries` → **2/3/8**、
  `JSON.stringify` 146/529/2598 → **2/5/10**；新测试 `tests/object_enumeration.rs`（7 个）。
- **~~`props: Vec` 的插入是 O(N²)~~（2026-12-31 修掉）**：`ObjectData.prop_index:
  Option<PropIndex>`（`object.rs`，表到 32 个属性才建）是 `props` 的键→槽哈希索引——
  字符串按 WTF-8、symbol 按 identity；只在项数与表长一致时信任，命中复核槽位，**未命中在
  索引有效时直接答"不在表里"**（插入 O(1) 靠的就是这一条）；`delete` 原地重排槽号
  （丢索引会让 `delete+re-add` 更慢），`retain`/数组截断/`with_mut` 清索引；`prop_index_bytes`
  计入 `-d` 的 `properties` 行。8k/16k/32k：赋值 324/1208/6686 → **7/13/26 ms**、
  `Object.assign` 241/875/4916 → **4/8/18**、spread → 2/5/11、`Object.freeze`
  380/1433/7888 → **2/4/9**、`getOwnPropertyDescriptors` 82/300/1694 → **4/8/18**；
  没有公开 API 增量（`PropIndex` 私有、`prop_index_bytes` 是 `pub(crate)`，promised 4197 /
  internal 1243）。回归在 `tests/object_enumeration.rs`（10 个）。见 §6.5j。
- **`delete` 全部 N 个键仍是 O(N²)（未修）**（2026-12-31 量）：`props` 是 `Vec`，
  `Vec::remove` 位移 O(N) → 删 N 次 8k/16k/32k 是 86/392/2121 ms（`delete`+re-add 一轮
  159/832/4134 ms，约一半是位移一半是 200 轮里的重建）。要修得给 `props` 一个 O(1) 删除
  （tombstone 或 `swap_remove` + 槽位映射 + 定义序列表），是比键索引更大的表示改动，另议。
  `Object.getOwnPropertyDescriptors` 的余下成本是每键新建一个描述符对象（小对象不进索引），
  8k/16k/32k 已降到 4/8/18 ms，不算瓶颈。
- **分配失败应走 `Error::OutOfMemory`** 而不是让 Rust 的分配器 abort —— **窗口缩小了，
  没有关掉**。v0.25.0 起部分脚本可控容器走 `Interp::try_*`（先问 `--memory-limit`，再
  `try_reserve`，答 `InternalError: out of memory`）；**当前覆盖与未覆盖的完整清单见
  [`docs/s1-allocation-inventory.md`](docs/s1-allocation-inventory.md)**。仍会 abort 的包括
  `Gc::new`（签名为 1.0 承诺保持不变，委托 `Gc::try_new` 后 abort；需要可失败请直接用
  `Gc::try_new`，v1.1.0 新增）、以及任何没接上可失败入口的
  `Vec`/`String`/`Box` 增长；`Array.sort` / `TypedArray` 的批量临时数组仍在审计。**S1.3 已完成 C2
  稠密数组元素扩容**：JS 可达的索引写入/`push`/
  `new Array` 走 `try_*`，失败为可 catch 的 `InternalError`；公开数组方法的外部直接调用
  仍保留 abort 行为。**C4 已完成**：Map/Set 的 entries/slots 快照、结果集合与条目增长
  走 fallible 路径，公开 `collection_*` / `set_collection` 仍是 total 兼容入口；打印与
  `Gc::new` 等是保留边界。**C3 已完成**：脚本可达的属性表插入（赋值、`Object.defineProperty`、
  对象字面量/类字段、方法定义、私有字段、字符串封装索引、展开/rest、`for…in` 记录、
  `arguments`、稀疏 `push` 等）走 `try_define_key` 系入口，公开 `define_key` 等仍保留 abort
  兼容行为，引擎初始化安装内建方法不转换。**C5 已完成**：字符串拼接、`+`、repeat/pad、JSON.stringify、
  Base64、replace 与 escape/URI 等字符串载荷已走 fallible helper；运行时 parser、
  RegExp、批量数组、非字符串 total 转换与 `Gc::new` 是保留边界。固定大小分配的清单见 S1.1 的 C12。Rust 没有可失败的全局分配器，
  所以真要做到「永不 abort」得在每个分配点都写 `try_` 或改变分配器边界——那一层还没做。
- **`Intl` / `Temporal` 是编译期 feature + 运行期 `--experimental` 双开关**（照参考实现：
  `CONFIG_TEMPORAL_INTL=y` 加一个运行期标志）。默认构建里 `typeof Intl === "undefined"`
  ——**这不是"没实现"，是没打开**。任何"Intl 没做"的结论都要先确认命令里带了
  `--features intl`（或 `QJS_EXPERIMENTAL=1 ./scripts/test262.sh …`）。
- **`intl402` 与 `built-ins/Temporal` 不报总百分比**：分母随着 feature 解锁会跳（1272 → 3394），
  按 area 报才有意义（`docs/test262-status.md` §2.1）。v0.23.0 起前者是 **3071/3394**
  （其中 `intl402/Temporal` **2051/2051**）、后者是 **4626/4626**；v0.24.0 起前者是
  **3310/3394**；**v0.25.0 起是 3386/3394，余 8 条**——四条都是 ICU4X 2.4 没运的 CLDR
  数据（`formatRange` 数字区间模式 3、时间区间模式丢秒 2、`getCalendars/region-priority`
  1、`getTimeZones` 2），逐条见 §2.1。
- **`test/language` 已无失败用例**（23740/23740，v0.17.44 起）。还剩 92 条跳过，逐条理由在
  `docs/test262-status.md` 的跳过表；**不要**为了让数字好看去放宽跳过判据（§3.2）。
- **`source-phase-imports`（静态 `import source x from`）仍未实现**：243 条继续走"正向 +
  解析器拒绝 = 不支持"的判定，不计入失败。动态 `import.source()` 已收下语法（按
  §16.2.1.7.2 一律抛 `SyntaxError`）。
