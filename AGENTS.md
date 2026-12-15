# AGENTS.md

在这个仓库里干活的 agent 的入口。人读的版本是 `README.md`，接手状态是 `handoff.md`。

## 开工前

读 `handoff.md`：最后一个发布是什么、现在的数字、`scripts/check.sh` 的跑法、下一期的门禁，
都在里面，不要靠会话记录。

## 提交信息

作者只写人。`Co-Authored-By:` / `AI-Assisted-By:` / `Generated-By:` 这类署名 trailer 和
`noreply@anthropic.com` 这类机器人邮箱一律不写 —— 提交信息的作者是 committer，没有第二个。
正文写「为什么 + 验收证据（测试数、与 C 版对比结论）」，就这两件事。

三道闸门会发现写回去了：`.githooks/commit-msg`（本地，装了就直接拒收）、
`scripts/check.sh` 末段的提交信息扫描（扫全历史）、`.github/workflows/commit-msg.yml`
（推送后 GitHub 上自己跑）。一次装好本地钩子：`git config core.hooksPath .githooks`
（新 clone 要重跑一次，`./scripts/check.sh` 也会替你装）。

## 提交前

`./scripts/check.sh` 全绿再提交（README「提交约定」）。
