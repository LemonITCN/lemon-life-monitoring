# LemonLifeMonitoring

极小的服务健康检查程序。定时发请求，看返回的状态码；失败了发邮件，恢复了再发一封。单个程序文件，不依赖任何运行库，常驻内存几 MB。

- 一个监控项可以配多个请求，每次随机挑一个发送
- 失败后盯住同一个请求复查，连续失败到设定次数才算故障，恢复后回到随机
- 检查历史存在本机 SQLite 里，可设保留时长
- 终端里是交互菜单，浏览器里是管理界面

## 安装

官网：<https://product.lemonit.cn/lemon-life-monitoring/>

在官网或 [Releases](https://github.com/LemonITCN/lemon-life-monitoring/releases/latest) 下载对应系统的包，解压后运行。

**Linux / macOS**

```bash
sudo ./lemon-life-monitoring
```

macOS 如果提示无法验证开发者，先执行：

```bash
xattr -d com.apple.quarantine lemon-life-monitoring
```

**Windows**：双击 `lemon-life-monitoring.exe`，同意管理员权限。

在菜单里选「装成开机自启的服务」，再选「开启 Web 端」并设登录密码，然后用浏览器打开显示的地址（默认端口 17340），添加监控项、配置邮件。关闭 Web 端会清掉密码，再开启时重新设；检查不受影响。

装服务时程序会复制到 `/usr/local/bin`（Windows 是 `Program Files\LemonLifeMonitoring`）。

装成服务后会自动更新：每小时同时查官网与 GitHub，有新版本就下载、验签、换上并重启，配置、历史和登录都保留。新版本起不来会自动换回旧的。Web 端「设置」里可以关掉自动更新或手动更新，菜单里也有「检查更新」。没装服务时不会自动更新。

Web 端是 HTTP，适合局域网。要放到公网，请在前面加一层 HTTPS 反向代理。

## 命令

```
lemon-life-monitoring                    交互菜单
lemon-life-monitoring serve              前台运行（后台服务用的就是它）
lemon-life-monitoring install-service    装成开机自启的服务并启动；已经装过就是更新
lemon-life-monitoring uninstall-service  停止并卸载服务（配置和历史保留）
lemon-life-monitoring version            版本号
```

没有 systemd 的 Linux（OpenWrt、Alpine 等）请自己把 `serve` 配成开机运行。

## 数据

全部在一个目录里，只有管理员能读（里面有邮箱密码，明文保存）：

| 系统 | 位置 |
|---|---|
| Linux | `/var/lib/lemon-life-monitoring` |
| macOS | `/Library/Application Support/LemonLifeMonitoring` |
| Windows | `C:\ProgramData\LemonLifeMonitoring` |

环境变量 `LEMON_LIFE_DATA` 可以改位置。

## 开发

```bash
cargo test && cargo build --release
```

推送到 `main` 会自动构建全部平台并发布新版本，已装的服务随后会自动更新到它。签名见 [signing/README.md](signing/README.md)。
