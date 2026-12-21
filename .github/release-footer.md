## 安装

解压后运行 `./install.sh`：`tbus` 装到 `~/.task-bus/bin/` 并自动加入 PATH，插件装到 `~/.task-bus/plugins/tbus-plugin-herdr/`（默认目标可用参数改，如 `sudo ./install.sh /usr/local`），没有配置文件时自动生成默认配置（插件写裸名 `tbus-plugin-herdr`，总线按应用根目录解析）；macOS 上脚本会去掉二进制的隔离属性，按提示 `source` 一下 shell 配置即可使用。

配置与使用说明见 [README](https://github.com/A-BigTree/multi-agent-task-bus/blob/master/README.md)。
