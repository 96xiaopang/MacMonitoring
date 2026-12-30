#!/bin/bash
# Body of the GitHub Release notes; the workflow appends the checksums.
#   scripts/release_notes.sh <version>
VERSION="${1:?usage: release_notes.sh <version>}"
cat <<MD
iStat Menus 风格的 macOS 菜单栏系统监控,Rust + [gpui-kit](https://github.com/longbridge/gpui-kit) 实现。

## 包含内容

- **六个独立菜单栏图标**:网络双行速率(↗ 发送 / ↙ 接收,固定宽度不抖动)、最热核心温度、CPU 柱状图、内存压力条、系统盘占用条、电池电量
- **各自的中文面板**:CPU(负载曲线、每核、进程排行)、内存(压力 / 分块 / 进程)、磁盘(容量 / 读写 / 进程 I/O)、网络(公网 IP、接口、进程网速)、传感器(风扇 / CPU / GPU / 内存温度、功率)、电池(健康度、电压电流功率)
- **悬停回看历史**:鼠标移到面板任意图表上,旁边弹出大图窗口,可切换 1 小时 / 24 小时 / 7 天 / 30 天;数据存在本地 SQLite(iStat 式 600 格时间栅格),重启后仍在
- **右键菜单与设置**:逐个开关图标、开机自启(\`SMAppService\`)、采样间隔、速率单位(KB/s 或 Kb/s)等
- 应用图标:Finder / 启动台 / 活动监视器 / 登录项里正常显示

## 安装

| 文件 | 适用机型 |
|---|---|
| \`MacMonitoring-$VERSION-macos-arm64.dmg\` | Apple Silicon(M1 / M2 / M3 / M4) |
| \`MacMonitoring-$VERSION-macos-x86_64.dmg\` | Intel |

打开 .dmg,把 \`MacMonitoring.app\` 拖进旁边的「Applications」,再从「应用程序」启动;菜单栏会出现六个监控图标
(网络 / 传感器 / CPU / 内存 / 磁盘 / 电池),点击弹出面板,右键打开菜单与设置。
同名 \`.zip\` 是同一个 .app 的压缩包,给想手动解压的用户。

首次打开前,先在终端执行一次(应用是 ad-hoc 签名,macOS 会拦截从网上下载的这类应用;
这条命令去掉隔离标记,只需执行一次):

\`\`\`bash
xattr -dr com.apple.quarantine /Applications/MacMonitoring.app
\`\`\`

装在其他位置的话把路径换成实际路径。也可以不执行命令:双击应用被拦下后,到
「系统设置 → 隐私与安全性」里点「仍要打开」。

## 系统要求

- macOS 13+
- 使用 Bartender / Ice 等菜单栏管理器的,新图标默认在隐藏区,拖出来常驻即可

## 已知问题

- 历史数据从应用开始运行时起积累,24 小时 / 7 天 / 30 天图会随运行时间逐渐填满
- Intel 版本在 GitHub 的 Intel 机器上构建,但未做 Intel 实机功能验证;传感器读数因机型而异
MD
