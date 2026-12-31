# HoloShell

[English](README.md) | **简体中文**

> 早期项目，未经安全审计。它能修改和删除服务器上的文件，使用风险自负，
> 用于生产环境前请先看 [安全说明](SECURITY.md)。

开源的 SSH 终端工作台。核心用 Rust 编写（[russh](https://github.com/Eugeny/russh)），
界面基于 [Tauri 2](https://tauri.app)、TypeScript 和 [xterm.js](https://xtermjs.org)。

![工作台：主机、链路、监控、终端、文件和进程](docs/screenshots/workbench.png)

![编辑器：带行号和语法着色的远程文件](docs/screenshots/editor.png)

![智能体接入（HoloLink）：已接入的 AI 工具、每台服务器的开放级别和活动记录](docs/screenshots/hololink.png)

截图里的服务器、地址和数据都是演示用的虚构内容。

## 下载

安装包在 [Releases](https://github.com/Li-Yan-01/HoloShell/releases) 页面，有 macOS（Apple Silicon、Intel）
和 Windows（x64、ARM64）四种。它们都没有用开发者证书签名，第一次打开的方法见各版本的说明。

## 功能

- **主机管理**：密码、私钥文件、ssh-agent 三种认证方式
- **终端**：多标签 SSH 终端与本地终端。
  输出快过屏幕时，内存有上限（约 4 MB 积压），只保留最新部分并标出跳过了多少；要完整内容请重定向到文件
- **文件**：SFTP 浏览；上传、下载单个文件或整个文件夹，带进度和取消；删除前显示内容数量并确认
  （不允许删除根目录和一级目录）；打开“目录跟随”后列表跟随终端所在目录（仅 Linux 服务器）
- **窗口**（macOS）：红色按钮和 ⌘W 只隐藏应用，连接和未保存的编辑都保留，点程序坞图标恢复；⌘Q 退出
- **编辑**：双击文件打开编辑器（行号、语法着色、查找替换，⌘S 保存）。支持 UTF-8、GBK、Big5，保存时保持原来的编码、换行符、权限和属主；文件在别处被改过会先询问，可选先备份原文件。只用于 5 MB 以内的文本文件
- **查找**：按文件名查找当前目录（勾选“子目录”查整棵目录树），勾选“内容”同时查文件内容（慢很多）。结果边查边显示，可随时停止，点结果跳到所在目录。用服务器上的 `find`、`awk` 和 `grep`，只读取、不修改；超过 10 MB 的文件只匹配名称，最多 200 条结果、120 秒
- **监控**：CPU、内存、网络、硬盘、进程（服务器无需安装任何东西，目前仅支持 Linux）
- **网络地图**：2D / 3D 点阵地球，连接与传输动画；双击节点直接连接
- **更新**：有新版本时右上角出现更新按钮，点击后下载、核对签名、替换当前版本并重新启动
- **智能体接入（HoloLink）**：让 AI 开发工具通过应用自带的 MCP 服务（`holoshell mcp`）操作主机列表里的服务器。每台服务器默认对 AI 关闭，由你逐台开放到三个级别之一：只读、每次改动先确认、直接放行；AI 做的每一步都有记录，一个按钮可以全部暂停。Claude Code、Claude Desktop、Codex、Cursor、Qoder、WorkBuddy、DeepSeek Harness 可在面板里一键接入；Claude Code 另有把 MCP 服务和 Skill 合在一起的插件。给靠执行命令工作的工具另有命令行（`holoshell hosts`、`exec`、`ls`、`cat`、`write`、`upload`、`download`、`monitor`）和一份教模型使用它的 Skill，Claude Code、Codex、DeepSeek Harness 的 Skill 可在面板里安装。AI 工具发现 HoloShell 没开时会在后台启动它，可在面板里关掉。
  其他支持 MCP（标准输入输出方式）的工具，手动填入下面的启动命令即可，`--client` 后面换成它自己的名字（活动记录里用这个名字称呼它）：

  ```json
  { "mcpServers": { "holoshell": {
      "command": "/Applications/HoloShell.app/Contents/MacOS/holoshell",
      "args": ["mcp", "--client", "my-tool"] } } }
  ```

## 安全

漏洞报告方式、程序在服务器上做什么、发往第三方的数据，见 [SECURITY.md](SECURITY.md)。

- 密码和私钥口令只保存在系统钥匙串中
- 首次连接需核对主机指纹；指纹变化时直接拒绝连接
- 读取 `~/.ssh/known_hosts`，但从不修改它
- 服务器在地图上的位置按地址自动定位：公网 IP 会发给 ipwho.is 查询；
  局域网地址不发送，直接画在本机位置。代理把域名解析成占位地址时，
  域名会发给阿里公共 DNS（dns.alidns.com）查询真实 IP
- 本机位置默认按公网 IP 自动定位：启动时访问 ip.3322.net（备用
  [ipip.net](https://www.ipip.net)）取得 IP，再向 [ipwho.is](https://ipwhois.io) 查询坐标，
  这些服务能看到你的公网 IP。
  在状态栏里改成固定城市后不再查询本机位置（服务器定位不受影响）
- 启动后和之后每 6 小时向 GitHub 查询一次有没有新版本；更新要点了按钮才下载，且必须带有本项目的签名才会安装
- AI 工具只能操作你开放给它的服务器，而且拿不到密码和私钥：连接由 HoloShell 建立，AI 只得到结果。
  服务器返回的内容仍可能误导 AI，重要的服务器建议只开放到“确认”

## 构建

需要 [Rust](https://rustup.rs)、Node.js 20+，macOS 上还需要 Xcode Command Line Tools。

```bash
npm install
```

```bash
npm run tauri dev
```

打包：

```bash
npm run tauri build
```

其他系统需要的编译环境见 [Tauri 的准备工作](https://tauri.app/start/prerequisites/)。

各平台的验证程度：

| 平台 | 状态 |
| --- | --- |
| macOS（Apple Silicon） | 日常开发和使用的平台 |
| macOS（Intel） | 能打出安装包，尚未实际运行 |
| Windows（x64、ARM64） | 能打出安装包，尚未实际运行 |
| Linux | 能编译，单元测试和端到端测试通过；界面尚未实际运行，暂不提供安装包 |

## 发布

安装包由 `.github/workflows/installers.yml` 构建，都没有用开发者证书签名（macOS 应用带临时签名）。推送版本标签时，它构建四种安装包并发布到
Releases；在 Actions 页面手动运行时只构建，安装包挂在那次运行下面。

发布一个版本：先把 `src-tauri/tauri.conf.json`、`package.json` 和 `Cargo.toml` 里的版本号改成一致并提交，
再打标签推送。标签必须是 `v` 加版本号，否则不会构建。

```bash
git tag v0.1.0
```

```bash
git push origin v0.1.0
```

带连字符的标签（如 `v0.2.0-beta.1`）发布为预发布版本。发布说明的开头来自 `.github/release-notes.md`。

每个版本还带有供已安装的应用自行更新的文件：更新包和列出它们的 `latest.json`。更新包用仓库 Secrets 里
`TAURI_SIGNING_PRIVATE_KEY` 这把私钥签名，应用只安装带这个签名的更新；没有这个 Secret 时工作流会失败。
私钥丢失后，已安装的版本就收不到更新了，只能重新手动安装。在本机执行 `npm run tauri build` 不生成更新包。

## 测试

单元测试：

```bash
cargo test
```

端到端测试（在 127.0.0.1 上启动一个临时 `sshd`，结束后自动清理）：

```bash
scripts/test-openssh.sh
```

连接与传输的性能基准（经由模拟 50ms 往返延迟的本机代理，需要 Python 3）：

```bash
scripts/bench.sh 50 --release
```

终端没有启用 WebGL 渲染：它会让内存多占约 70 MB。地图上的陆地点阵
由 `node scripts/land-dots.mjs` 预先生成。

## 目录结构

| 路径 | 内容 |
| --- | --- |
| `crates/core` | SSH、SFTP、监控、主机存储，不依赖界面 |
| `src-tauri` | Tauri 命令层 |
| `src` | 界面 |

## 配置文件

macOS 上位于 `~/Library/Application Support/dev.holoshell.desktop/`：
`hosts.json`（主机列表，不含密码）和 `known_hosts`。使用智能体接入后还有
`agents.json`（每台主机对 AI 的开放级别）、`agent-audit.jsonl`（AI 的操作记录）和
`agent.json`（应用自带的 `mcp` 命令找到运行中的应用用的，每次启动重写）。

## 尚未实现

音效、⌘K 快速操作、主机分组树、跳板机、端口转发、导入 `~/.ssh/config`、
macOS / BSD 服务器监控。

## 许可证

[MIT](LICENSE)。依赖组件及其许可证见 [THIRD-PARTY.md](THIRD-PARTY.md)。
