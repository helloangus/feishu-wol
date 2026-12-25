# Feishu WoL

通过飞书消息或本地命令唤醒电脑，支持 Linux 和 macOS。程序需运行在同一局域网中保持开机的设备上，目标电脑需开启网络唤醒（WoL）。

## 下载安装

到本项目的 [GitHub Releases](https://github.com/helloangus/feishu-wol/releases) 下载适合运行设备的 `.tar.gz` 安装包：

| 设备 | 文件名包含 |
| --- | --- |
| Mac Apple M 系列 | `aarch64-apple-darwin` |
| Linux 普通电脑 / 服务器 | `x86_64-unknown-linux-musl` |
| Linux ARM64，例如 64 位 Orange Pi | `aarch64-unknown-linux-musl` |

解压后，在终端进入该文件夹，执行：

```sh
sh install.sh
```

程序安装到 `~/.local/bin/`，不需要管理员权限。macOS 需要 11 或更高版本。

安装脚本会检测 PATH；如果缺少 `~/.local/bin`，会自动写入 zsh、bash 或 sh 的启动配置，重复安装不会重复添加。重新打开终端后生效；如果要在当前终端继续使用，按安装提示执行一次：

```sh
export PATH="$HOME/.local/bin:$PATH"
```

其他 shell 需自行将 `~/.local/bin` 加入 PATH。

## 飞书控制

准备一个飞书自建应用，启用机器人，选择长连接并订阅“接收消息”事件，开通对应权限后发布应用。

依次执行下面两条命令。第一条会提示输入 App ID、App Secret、目标电脑 MAC、局域网广播 IPv4 地址和 UDP 端口；第二条从配置文件读取参数并启动后台服务：

```sh
feishu-wol configure
feishu-wol register-service
```

每次执行 `configure` 都会写入完整配置并生成新的绑定令牌。将显示的完整 `bind ...` 命令私聊发送给机器人，完成绑定。之后发送 `开机`、`start` 或 `Start` 即可唤醒电脑，只有绑定账号的私聊命令会生效。

所有配置保存在 `~/.config/feishu-wol/config.json`，文件权限为 `0600`，目录权限为 `0700`：

| 字段 | 用途 |
| --- | --- |
| `mac` | 目标电脑 MAC，必须由用户填写，无默认值 |
| `broadcast` | 所在局域网的广播 IPv4 地址，必须由用户填写，无默认值 |
| `port` | UDP 端口，默认 9 |
| `app_id`、`app_secret` | 飞书应用凭据 |
| `owner_open_id` | 绑定用户的 Open ID；绑定前为 `null`，绑定成功后自动写入 |
| `bind_token` | 一次性绑定令牌；绑定成功后自动清空为 `null` |

`listen` 和 `register-service` 均读取该文件，服务文件不再保存 MAC 或广播 IP。修改配置后重启服务；也可重新执行 `register-service`。Linux 使用 systemd 用户服务，macOS 随用户登录运行，睡眠期间无法接收消息。

### 停止和删除服务

Linux 临时停止服务（保留自启设置）：

```sh
systemctl --user stop feishu-wol.service
```

停止、取消自启并删除服务：

```sh
systemctl --user disable --now feishu-wol.service
rm -f "$HOME/.config/systemd/user/feishu-wol.service"
systemctl --user daemon-reload
```

macOS 停止当前服务（下次登录仍会启动）：

```sh
launchctl bootout "gui/$(id -u)/com.feishu-wol.listener"
```

删除服务并取消下次登录自启：先执行上面的 `bootout`，再删除服务文件。如果服务已停止，可直接执行删除命令：

```sh
rm -f "$HOME/Library/LaunchAgents/com.feishu-wol.listener.plist"
```

以上命令保留 `config.json` 和可执行文件。需要重新启用服务时，执行 `feishu-wol register-service`。

## 本地命令

`wol` 默认读取同一份 `config.json`，本地 Agent 或脚本可以直接调用：

```sh
wol
```

仅使用本地 WoL 时，可以手动创建该文件，只填写 `mac`、`broadcast` 和可选的 `port`，无需飞书凭据。MAC 或广播 IP 缺失、无效时会报错，不会发包。

也可以显式指定一次性目标，无需配置文件；请把下面的占位符替换为自己的地址，两个参数必须同时提供：

```sh
wol --mac YOUR_TARGET_MAC --broadcast YOUR_BROADCAST_IP
```

## 从源码编译

需要稳定版 Rust 和系统 C 编译器。获取本仓库源码，进入项目目录后执行：

```sh
cargo build --locked --release --bins
sh scripts/install.sh target/release
```

安装后，按前面的步骤执行 `configure` 和 `register-service` 即可使用。

只构建独立的 WoL 命令：

```sh
cargo build --locked --release --no-default-features --bin wol
mkdir -p "$HOME/.local/bin"
install -m 755 target/release/wol "$HOME/.local/bin/wol"
```

### 代码结构

| 文件或目录 | 职责 |
| --- | --- |
| `src/wol.rs` | 构造并发送 WoL 唤醒包 |
| `src/bin/wol.rs` | 独立的 `wol` 命令 |
| `src/feishu/` | 飞书长连接、账号鉴权和消息处理 |
| `src/config.rs` | 统一配置文件与账号绑定 |
| `src/service.rs` | 安装监听程序并注册 systemd / launchd 用户服务 |

`feishu-wol` 提供 `configure`、`listen`、`register-service` 三个子命令。调试时可用 `listen` 在前台运行，与 `register-service` 使用同一配置文件。

`wol` 支持 `--mac`、`--broadcast`、`--port`，默认 UDP 端口为 9；成功退出码为 0，失败时输出错误并返回非零退出码。

### 检查与测试

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --no-default-features --all-targets
```
