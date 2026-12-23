# Line

[English](README.md) | [中文说明](README_CN.md)

Line 是一个用 Rust 编写的轻量化跨平台终端 SSH 管理工具。在终端输入 `line` 即可唤出 TUI 启动器，上下键或鼠标选择，回车直接连接，免去每次重复输入用户名、IP 或密码。

```text
╭──────────────────────────────────────────────────────────────────────────────────────────────────────╮
│ line  /  connections                                                          Ctrl+T  New connection │
│                                                                                                      │
│  / Find by name, user or host…                                                             13 saved  │
│                                                                                                      │
│   CONNECTION                             AUTH  DESTINATION                                           │
│ › prod-api-cluster                       KEY   deploy@198.51.100.24:22                               │
│   staging-k8s-node-01                    KEY   root@203.0.113.88:22                                  │
│   bastion-gateway-singapore              KEY   admin@192.0.2.15:2222                                 │
│   backup-database-us                     PWD   root@198.51.100.200:22                                │
│ ──────────────────────────────────────────────────────────────────────────────────────────────────── │
│ SSH key  keys/prod-api-cluster/key                                                                   │
│                                                                                                      │
│  Enter  Connect   Ctrl+E  Edit   Ctrl+D  Delete                                                      │
│                                                                                                      │
│ ↑↓ select   ·   type to filter                                                           Ctrl+C Quit │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────╯
```

## 安装与运行

### 预编译安装包（.deb 与 .rpm）

从 [Releases](https://github.com/Lingbou/Line/releases) 页面下载对应发行版和 CPU 架构的最新安装包：

```bash
# 先确认自己的架构：amd64/x86_64 还是 arm64/aarch64
dpkg --print-architecture   # Debian/Ubuntu
uname -m                    # RPM 系发行版

# Ubuntu / Debian
sudo apt install ./line_<version>_amd64.deb    # x86_64
sudo apt install ./line_<version>_arm64.deb    # aarch64

# Fedora / RHEL / CentOS
sudo dnf install ./line-<version>-1.x86_64.rpm  # x86_64
sudo dnf install ./line-<version>-1.aarch64.rpm # aarch64
```

### 免安装静态二进制（全 Linux 通用）

从 [Releases](https://github.com/Lingbou/Line/releases) 下载对应架构的压缩包：

- `line-v<version>-x86_64-unknown-linux-musl.tar.gz`（Intel/AMD）
- `line-v<version>-aarch64-unknown-linux-musl.tar.gz`（ARM64，如树莓派、ARM 服务器）

解压后将 `line` 放到 `~/.local/bin/` 或 `/usr/local/bin/` 即可直接运行。

二进制本身是静态链接的，但 Line 仍然依赖系统安装的 OpenSSH 客户端和 `ssh-keygen`。

### Arch Linux 与 Alpine Linux

这两个发行版直接运行静态二进制即可。先安装发行版自带的 OpenSSH 工具，再解压上面的压缩包：

```bash
# Arch Linux（openssh 同时提供 ssh 与 ssh-keygen）
sudo pacman -S openssh

# Alpine Linux（ssh-keygen 单独打包，openssh-client 会自动拉入）
sudo apk add openssh-client openssh-keygen
```

静态构建不需要发行版的 libc 包，因此 Line 本身无需额外安装 `glibc` 或 `musl`。

### macOS（Intel 与 Apple Silicon）

从 [Releases](https://github.com/Lingbou/Line/releases) 下载 `line-v<version>-universal2-apple-darwin.tar.gz`，一个包同时支持两种架构。解压后将 `line` 放到 `/usr/local/bin/` 或 `~/.local/bin/`。

Line 直接使用 macOS 自带的 OpenSSH，无需额外安装。

### Windows（x86_64 与 arm64）

从 [Releases](https://github.com/Lingbou/Line/releases) 下载对应架构的压缩包：

- `line-v<version>-x86_64-pc-windows-msvc.zip`
- `line-v<version>-aarch64-pc-windows-msvc.zip`

解压出 `line.exe` 后放进 `PATH` 里的任意目录，在 Windows Terminal 中运行即可。

Line 使用 Windows 自带的 OpenSSH 客户端；如果没有，可在 **设置 → 系统 → 可选功能 → OpenSSH 客户端** 中安装。

Windows 不支持保存密码：Windows 版 OpenSSH 没有 `SSH_ASKPASS`，Line 会直接拒绝密码型连接并提示改用密钥。

### 源码编译安装

依赖要求：Rust (1.88+)、系统自带的 OpenSSH 与 `ssh-keygen`。保存密码连接使用 `SSH_ASKPASS`，需要 OpenSSH 8.4 或更高版本。

```bash
cargo install --path . --locked
```

## 命令行用法

```bash
# 启动交互式 TUI 启动器（默认）
line

# 直接连接指定服务器（跳过 TUI）
line <服务器名称>

# 连接名称以 '-' 开头时使用
line -- <服务器名称>

# 通过已保存的连接上传本地文件或目录
line upload <服务器名称> <本地路径> <远端路径>

# 通过已保存的连接下载远端文件或目录
line download <服务器名称> <远端路径> <本地路径>

# 纯文本打印已保存的服务器列表
line -l
line --list

# 查看版本号
line -v
line --version

# 查看帮助说明
line -h
line --help
```

## 快捷键操作

### 主列表

| 按键 | 说明 |
| --- | --- |
| `↑` / `↓` 或 `←` / `→` | 移动选择光标 |
| `Enter` | 通过 SSH 连接选中的服务器 |
| `直接输入字符` | 按名称、用户名或主机名实时过滤 |
| `Esc` | 取消进行中的检查、清空搜索关键词或关闭弹窗 |
| `Ctrl+T` | 新建连接 |
| `Ctrl+E` | 编辑当前选中连接 |
| `Ctrl+D` | 删除当前选中连接（二次确认） |
| `Ctrl+F` | 与选中连接之间传输文件或目录 |
| `Ctrl+B` | 对选中的多个连接执行同一条命令 |
| `Ctrl+H` | 检查当前选中连接的健康状态 |
| `Ctrl+R` | 检查当前筛选结果中的所有连接 |
| `Ctrl+C` | 退出程序 |
| `Home` / `End` | 跳到第一项 / 最后一项 |
| `PageUp` / `PageDown` | 每次滚动 5 项 |
| `Ctrl+W` / `Ctrl+Backspace` | 搜索框向前快速删词 |
| `Ctrl+U` | 清空搜索框 |

同时也支持鼠标点击选择、直接点击按钮及滚轮滑动。

### 表单编辑

| 按键 | 说明 |
| --- | --- |
| `Tab` / `Shift+Tab` | 切换到下 / 上一个输入框 |
| `Enter` | 保存连接 |
| `Esc` | 取消并返回主列表 |
| `Ctrl+Left` / `Ctrl+Right` | 按单词向前 / 向后移动光标 |
| `Alt+Left` / `Alt+Right` | 按单词向前 / 向后移动光标 |
| `Ctrl+W` / `Ctrl+Backspace` | 向前删除整个单词 |
| `Ctrl+Delete` / `Alt+D` | 向后删除整个单词 |
| `Ctrl+A` / `Home` | 移动到行首 |
| `Ctrl+E` / `End` | 移动到行尾 |
| `Ctrl+U` | 删除到行首 |
| `Ctrl+K` | 删除到行尾 |
| `Space` | 切换认证方式、显示密码，或切换当前选择器 |

填写提示：
- 用户名默认预填 `root`，端口默认 `22`，直接填入主机回车即可保存。
- 支持在 Host 输入框直接粘贴 `ssh -p 2222 root@192.0.2.1` 或 `user@host:port`，程序会自动拆解填充。
- 在 Host 中粘贴带端口转发的命令即可保存转发规则，例如 `ssh -L 8080:localhost:80 -R 9000:localhost:3000 -D 1080 root@example.com`。加上 `-N` 则只保留转发、不打开远端 shell；表单中的 Forwards 选择器可在 `none`、保留 shell 和仅转发三种状态间切换。

## 配置与存储结构

Line 将配置独立保存在 `~/.line/` 目录下（可通过环境变量 `LINE_CONFIG_DIR` 自定义路径）：

```text
~/.line/
├── profiles.json       # 连接配置（权限 0600）
├── profiles.json.bak   # 上一次保存的自动备份
├── known_hosts         # Line 专用的主机密钥库（权限 0600）
└── keys/
    ├── <连接名称>/
    │   ├── key         # 私钥（权限 0600）
    │   └── key.pub     # 公钥
    └── .shared/        # 自动去重的共享密钥存储区
```

导入私钥时如果未指定公钥，Line 会自动调用 `ssh-keygen` 推导补全对应的 `.pub` 文件。

当前密码连接会将密码以明文保存在 `profiles.json` 及其备份中，仅依赖 `~/.line/` 和文件权限保护。如果不能接受明文凭据存储，请使用密钥认证。

### 端口转发

转发规则按顺序保存在连接配置中，每次连接时作为 `-L`、`-R`、`-D` 参数传给 OpenSSH。没有规则且为普通 shell 模式时不会写入 JSON，旧配置仍可正常读取。

存在转发规则时 Line 会附加 `-o ExitOnForwardFailure=yes`。本地监听冲突或远端拒绝绑定时会报告 `forward i/n -L ... failed` 并保留 OpenSSH 原始诊断；仅转发（`-N`）模式不会打开远端 shell，且必须至少有一条规则。

### 文件传输

按 `Ctrl+F` 为选中连接打开传输对话框，选择上传或下载并填写本地与远端路径。Line 会使用该连接的认证方式和跳板链调用系统 `scp`，传输期间暂停 TUI 以显示进度条，结束后无论成功失败都会恢复 TUI。按 Ctrl-C 可终止传输进程树。

命令行也可以执行同样的单次传输：`line upload <连接名> <本地路径> <远端路径>` 和 `line download <连接名> <远端路径> <本地路径>`。传输使用 `scp -r`，文件与目录均可。

### 健康检查

按 `Ctrl+H` 检查当前选中连接，按 `Ctrl+R` 检查当前搜索筛选结果中的所有连接。健康检查不会自动运行，也不会在后台定时探测。

一次检查会走与新连接相同的 OpenSSH 认证、主机密钥校验和跳板链，然后通过 `-T` 执行无副作用的远端命令 `exit 0`；不会打开交互式 shell、分配 PTY，也不会绑定端口转发。结果以 `HEALTHY`、`AUTH FAIL`、`TIMED OUT`、`UNREACHABLE`、`HOST KEY`、`FAILED` 或 `CANCELLED` 显示在连接旁。

Line 最多同时检查四个连接，每个连接有 12 秒硬超时。检查期间按 `Esc` 可取消。结果只保存在内存中，连接被编辑或替换后会清除旧结果。

### 批量命令

按 `Ctrl+B` 为当前搜索筛选结果打开批量命令对话框。当前选中的连接默认勾选；使用 `Space` 切换目标、`A` 全选或取消全选当前可见目标、`Tab` 在目标列表和命令输入框之间切换，`Enter` 对所有已勾选连接执行命令。

命令复用连接的 OpenSSH 认证、主机密钥校验和跳板链，使用 `-T`，不会分配 PTY 或绑定端口转发。最多同时执行四个连接，每个连接有 60 秒硬超时，stdout 和 stderr 各保留最后 16 KiB。

结果界面为每个主机独立显示 `OK`、`EXIT n`、`SIGNAL n`、`TIMED OUT`、`FAILED` 或 `CANCELLED`。选中某一行可查看捕获输出，较长输出可用 `PageUp` / `PageDown` 滚动。命令运行中按 `Esc` 会取消所有进程树；再按一次 `Esc` 返回连接列表。

## OpenSSH 行为说明

为了保证连接行为可预测，Line 不会加载用户的 `~/.ssh/config`，只加载系统 `/etc/ssh/ssh_config`；同时不使用用户或系统全局的 `known_hosts`，而是使用 `~/.line/known_hosts`。当前版本也不支持 SSH agent 身份和带口令的私钥。

## 代码结构

- `src/app/`：独立于 UI 的状态机、表单状态、输入事件与文本编辑辅助函数
- `src/ui/`：基于 Ratatui 的界面渲染（启动器列表、表单、弹窗与自适应布局）
- `src/config/`：配置数据模型、原子写入、备份回滚与密钥存储去重
- `src/ssh/`：OpenSSH 进程调用、PTY 终端接管、AskPass 密码注入与主机密钥变更检测
- `src/runtime/`：终端原始模式控制与主事件循环
