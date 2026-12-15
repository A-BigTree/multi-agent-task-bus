#!/bin/sh
# task-bus 安装脚本：
#   tbus              → <目标根目录>/bin/
#   tbus-plugin-herdr → <目标根目录>/plugins/tbus-plugin-herdr/
# 并把 bin/ 写进 PATH（追加到 ~/.zshrc / ~/.bashrc，已有配置块则跳过）；
# 插件不在 PATH 上，配置里用绝对路径引用（脚本最后会打印现成的配置段）。
#
# 用法：./install.sh [目标根目录]      例：sudo ./install.sh /usr/local
# 环境变量 TASK_BUS_HOME 不受影响——它只决定账本/配置/日志的位置，与二进制位置无关。
set -eu

root="${1:-$HOME/.task-bus}"
here="$(cd "$(dirname "$0")" && pwd)"
plugin_dir="tbus-plugin-herdr"

if [ ! -x "$here/bin/tbus" ] || [ ! -x "$here/plugins/$plugin_dir/tbus-plugin-herdr" ]; then
    echo "包布局不对：缺 $here/bin/tbus 或 $here/plugins/$plugin_dir/tbus-plugin-herdr" >&2
    exit 1
fi

mkdir -p "$root/bin" "$root/plugins/$plugin_dir"
cp "$here/bin/tbus" "$root/bin/"
cp "$here/plugins/$plugin_dir/tbus-plugin-herdr" "$root/plugins/$plugin_dir/"
chmod +x "$root/bin/tbus" "$root/plugins/$plugin_dir/tbus-plugin-herdr"

# PATH 里已有就不动配置文件；没有就往 shell 配置里追加一段带标记的块。
# 主 rc 按 $SHELL 选（zsh → ~/.zshrc，其余 → ~/.bashrc），不存在就创建——
# 新装的机器也要能自动拿到 PATH；另一个 rc 只在已存在时追加。
if ! case ":$PATH:" in *":$root/bin:"*) true ;; *) false ;; esac; then
    line="export PATH=\"$root/bin:\$PATH\""
    case "${SHELL##*/}" in
        zsh) primary="${ZDOTDIR:-$HOME}/.zshrc" ;;
        *) primary="$HOME/.bashrc" ;;
    esac
    mkdir -p "$(dirname "$primary")"
    touch "$primary"
    for rc in "$primary" "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.bashrc"; do
        [ -f "$rc" ] || continue
        grep -qs 'added by task-bus installer' "$rc" && continue
        printf '\n# added by task-bus installer\n%s\n' "$line" >> "$rc"
    done
fi

echo "已安装：$root/bin/tbus"
echo "已安装：$root/plugins/$plugin_dir/tbus-plugin-herdr"
if case ":$PATH:" in *":$root/bin:"*) true ;; *) false ;; esac; then
    echo "PATH 已包含 $root/bin，立即可用。"
else
    echo "PATH 已写入 shell 配置（新开终端生效）；本会话立即生效请执行："
    echo "  export PATH=\"$root/bin:\$PATH\""
fi
echo
echo "下一步：在 $root/config/config.toml 里配置插件（绝对路径，配好 agent 种类）："
echo "  [plugin.herdr-core]"
echo "  command = [\"$root/plugins/$plugin_dir/tbus-plugin-herdr\"]"
echo "  detect = \"HC_TERMINAL_ID\""
echo "  [plugin.herdr-core.agent.<种类>]"
echo "  summary = \"…\""
echo "  command = [\"…\"]"
echo "然后运行 tbus。"
