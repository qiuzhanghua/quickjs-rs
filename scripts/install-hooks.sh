#!/bin/sh
# 把仓库自带的 git 钩子接上：`git config core.hooksPath .githooks`。
#
# 为什么需要这一步：`.githooks/` 被 git 跟踪，但 `core.hooksPath` 是本地配置，不进仓库
# ——新 clone 缺了它，`Co-Authored-By:` 就又能进来了。所以 `scripts/check.sh` 每次
# 都幂等地跑一遍这个脚本：跑过一次闸门，钩子就在了。
set -eu
cd "$(dirname "$0")/.."

if [ ! -d .githooks ]; then
    echo "install-hooks: 仓库里没有 .githooks/，跳过" >&2
    exit 0
fi

# 不是 git 仓库（比如打了包的 tarball）时没有东西可接。
if ! git rev-parse --git-dir >/dev/null 2>&1; then
    exit 0
fi

chmod +x .githooks/* 2>/dev/null || true

now=$(git config --get core.hooksPath || true)
if [ "$now" = ".githooks" ]; then
    exit 0
fi

git config core.hooksPath .githooks
echo "install-hooks: core.hooksPath -> .githooks（提交信息闸门已接上）"
