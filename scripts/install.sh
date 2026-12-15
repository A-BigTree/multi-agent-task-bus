#!/bin/sh
# task-bus 安装脚本：把随包的 bin/* 装到应用根目录（默认 ~/.task-bus）的 bin/ 下，
# 并把该目录写进 PATH（追加到 ~/.zshrc / ~/.bashrc，已有配置块则跳过）。
#
# 用法：./install.sh [目标根目录]      例：sudo ./install.sh /usr/local
# 环境变量 TASK_BUS_HOME 不受影响——它只决定账本/配置/日志的位置，与二进制位置无关。
set -eu

root="${1:-$HOME/.task-bus}"
here="$(cd "$(dirname "$0")" && pwd)"
src="$here/bin"

if [ ! -x "$src/bus" ] || [ ! -x "$src/bus-plugin-herdr" ]; then
    echo "install.sh 必须和 bin/ 在同一目录：缺 $src/bus 或 $src/bus-plugin-herdr" >&2
    exit 1
fi

mkdir -p "$root/bin"
cp "$src/bus" "$src/bus-plugin-herdr" "$root/bin/"
chmod +x "$root/bin/bus" "$root/bin/bus-plugin-herdr"

# PATH 里已有就不动配置文件；没有就往 zsh/bash 的配置里追加一段带标记的块。
if ! case ":$PATH:" in *":$root/bin:"*) true ;; *) false ;; esac; then
    line="export PATH=\"$root/bin:\$PATH\""
    for rc in "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.bashrc"; do
        if [ -f "$rc" ] && ! grep -qs 'added by task-bus installer' "$rc"; then
            printf '\n# added by task-bus installer\n%s\n' "$line" >> "$rc"
        fi
    done
fi

echo "已安装：$root/bin/bus、$root/bin/bus-plugin-herdr"
if case ":$PATH:" in *":$root/bin:"*) true ;; *) false ;; esac; then
    echo "PATH 已包含 $root/bin，立即可用。"
else
    echo "PATH 已写入 shell 配置（新开终端生效）；本会话立即生效请执行："
    echo "  export PATH=\"$root/bin:\$PATH\""
fi
echo "下一步：创建配置 $root/config/config.toml（见 README），然后运行 bus。"
