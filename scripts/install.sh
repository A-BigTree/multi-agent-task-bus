#!/bin/sh
# task-bus 安装脚本：
#   tbus              → <目标根目录>/bin/
#   tbus-plugin-herdr → <目标根目录>/plugins/tbus-plugin-herdr/
# 并把 bin/ 写进 PATH（追加到 ~/.zshrc / ~/.bashrc，已有配置块则跳过）；
# 配置文件不存在时在应用根目录生成一份默认配置；macOS 上给两个二进制去掉
# 下载带来的隔离属性（com.apple.quarantine），免得首次运行被 Gatekeeper 拦下。
#
# 用法：./install.sh [目标根目录]      例：sudo ./install.sh /usr/local
# 环境变量 TASK_BUS_HOME 不受影响——它只决定账本/配置/日志的位置，与二进制位置无关。
set -eu

root="${1:-$HOME/.task-bus}"
config_root="${TASK_BUS_HOME:-$HOME/.task-bus}"
here="$(cd "$(dirname "$0")" && pwd)"
plugin_dir="tbus-plugin-herdr"

if [ ! -x "$here/bin/tbus" ] || [ ! -x "$here/plugins/$plugin_dir/tbus-plugin-herdr" ]; then
    echo "包布局不对：缺 $here/bin/tbus 或 $here/plugins/$plugin_dir/tbus-plugin-herdr" >&2
    exit 1
fi

mkdir -p "$root/bin" "$root/plugins/$plugin_dir"
# 先拷到同目录的临时文件再改名：直接覆盖已存在的二进制会复用同一个 inode，
# macOS 的代码签名缓存还记着旧文件的校验结果，会以「签名无效」把它 SIGKILL。
install_bin() {
    cp "$1" "$2.new.$$"
    chmod +x "$2.new.$$"
    mv -f "$2.new.$$" "$2"
}
install_bin "$here/bin/tbus" "$root/bin/tbus"
install_bin "$here/plugins/$plugin_dir/tbus-plugin-herdr" "$root/plugins/$plugin_dir/tbus-plugin-herdr"

# macOS 下载的文件带隔离属性，Gatekeeper 会拦住未签名的二进制；装好就去掉。
if command -v xattr >/dev/null 2>&1; then
    xattr -d com.apple.quarantine "$root/bin/tbus" 2>/dev/null || true
    xattr -d com.apple.quarantine "$root/plugins/$plugin_dir/tbus-plugin-herdr" 2>/dev/null || true
fi

# 没有配置文件就生成一份默认的；已有的不动。
config="$config_root/config/config.toml"
if [ ! -f "$config" ]; then
    mkdir -p "$config_root/config"
    cat > "$config" <<'EOF'
[tbus]
silent_timeout = 30
renotify_timeout = 5

[plugin.herdr-core]
command = ["tbus-plugin-herdr"]
detect = "HC_TERMINAL_ID"
hc = "hc"
ready_timeout = 30

[plugin.herdr-core.params]
start = ["--no-notify"]

# 按需加执行 Agent 的种类，例如：
# [plugin.herdr-core.agent.worker]
# summary = "干活的执行 Agent"
# command = ["mf"]
EOF
    echo "已生成默认配置：$config"
else
    echo "已有配置，保持不动：$config"
fi

# PATH 里已有就不动配置文件；没有就往 shell 配置里追加一段带标记的块。
# 主 rc 按 $SHELL 选（zsh → ~/.zshrc，其余 → ~/.bashrc），不存在就创建——
# 新装的机器也要能自动拿到 PATH；另一个 rc 只在已存在时追加。
case "${SHELL##*/}" in
    zsh) primary="${ZDOTDIR:-$HOME}/.zshrc" ;;
    *) primary="$HOME/.bashrc" ;;
esac
if ! case ":$PATH:" in *":$root/bin:"*) true ;; *) false ;; esac; then
    line="export PATH=\"$root/bin:\$PATH\""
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
    echo
    echo "注意：当前终端还没有 $root/bin，需先让 shell 配置生效（脚本改不了当前终端）："
    echo "  source \"$primary\""
    echo "或者新开一个终端。"
fi
echo
echo "下一步：按需编辑 ${config}，在 [plugin.herdr-core.agent.<种类>] 下补上执行 Agent 的种类，"
echo "然后运行 tbus。"
