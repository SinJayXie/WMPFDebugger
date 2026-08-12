# WMPFDebugger‑rust

> 基于 Rust 的**微信小程序(WMPF)远程调试工具链**，使用 Chrome DevTools 调试 Windows 平台微信小程序。

## 📦 仓库

```bash
# GitHub CLI
gh repo clone SinJayXie/WMPFDebugger

# Git 原生克隆
git clone https://github.com/SinJayXie/WMPFDebugger.git
```

## 📐 工作原理

```
 ┌─────────────┐      ┌────────────────────────────────────────────────────────────────────┐
 │  Chrome     │      │                        wmpf-cli (Host 进程)                         │
 │  DevTools   │      │                                                                    │
 │  (浏览器)    │      │  ┌──────────┐     ┌────────┐     ┌──────────────┐                  │
 │             │─ws──→│  │ CDP Proxy│────→│ Router │────→│ Debug Server │──protobuf──→ WMPF │
 │             │←─ws──│  │ :62000   │←────│        │←────│ :9421        │←─protobuf──  运行时 │
 └─────────────┘      │  └──────────┘     └────────┘     └──────────────┘                  │
        │             │        ▲                             ▲                              │
        │             │        │ 命令转发                     │ 消息广播                       │
        │             └────────┼─────────────────────────────┼──────────────────────────────┘
        │                      │                             │
        │   ┌──────────────────┘                             │
        │   │            ┌───────────────────────────────────┘
        │   │            │
        │   │  ┌─────────┴─────────────────────────────────────────────────────────────────┐
        │   │  │                     WeChatAppEx.exe (目标进程)                              │
        │   │  │                                                                           │
        │   │  │  ┌──────────────┐     ┌──────────────────┐     ┌───────────────────┐      │
        │   │  │  │ ① 进程发现   │────→│ ② DLL 注入       │────→│ ③ frida‑gum Hook  │      │
        └───┼──│  │ 版本识别     │     │ wmpf-agent.dll   │     │ CDP 拦截/Patch    │      │
            │  │  └──────────────┘     └────────┬─────────┘     └─────────┬─────────┘      │
            │  │                                │ ④ IPC                     │               │
            │  │                      ┌─────────┴─────────┐                 │               │
            │  │                      │ Named Pipe 通信    │←────────────────┘               │
            │  │                      │ 日志/心跳/命令     │                                 │
            │  │                      └───────────────────┘                                 │
            │  └───────────────────────────────────────────────────────────────────────────┘
            │
            ▼
  ┌───────────────────┐
  │ wmpf-devtools     │
  │ Tauri v2 GUI 一键  │
  │ 连接调试           │
  └───────────────────┘
```

| 步骤 | 说明 |
|:---:|---|
| ① | **进程发现**：枚举 `WeChatAppEx.exe`，从 48+ 个支持版本中匹配偏移配置 |
| ② | **DLL 注入**：`VirtualAllocEx` → `WriteProcessMemory` → `CreateRemoteThread(LoadLibraryW)` |
| ③ | **frida‑gum Hook**：拦截 CDPFilter / OnLoadStart 函数，Patch 调试限制 |
| ④ | **IPC 通信**：Named Pipe 双向通信，Agent 回传日志、心跳，Host 下发 Shutdown |

## 🚀 快速开始

### 构建项目

```bash
# 克隆仓库
git clone https://github.com/SinJayXie/WMPFDebugger.git
cd WMPFDebugger

# 编译全部组件（Release）
cargo build --release

# 一键打包脚本（需要 Python3 环境）
python build.py
```

> 打包脚本执行流程：编译产物 → 收集 exe/dll → UPX 压缩 → 输出 ZIP 压缩包
> 编译产物输出目录：`target/release/`

### 运行方式

#### 📟 CLI 命令行

```bash
wmpf-cli.exe [OPTIONS]
```

| 参数                | 说明                               |
| ------------------- | ---------------------------------- |
| `--debug-port PORT` | Debug Server 监听端口，默认 `9421` |
| `--cdp-port PORT`   | CDP Proxy 监听端口，默认 `62000`   |
| `--debug-main`      | 开启主程序调试日志                 |
| `--debug-hook`      | 开启 Hook 层调试日志               |
| `--dll-path PATH`   | 手动指定 Agent DLL 文件路径        |

#### 🖥️ GUI 图形界面

```bash
wmpf-devtools.exe
```

启动后在顶部填写 WebSocket 地址与端口，点击 `Connect` 建立调试会话。

## 📸 截图

| CLI | GUI |
| --- | --- |
| ![wmpf-cli](screenshots/wmpf-cli.png) | ![wmpf-devtools](screenshots/wmpf-devtools.png) |

## 📂 项目结构

| Crate 模块      | 功能说明                                           |
| --------------- | -------------------------------------------------- |
| `wmpf‑core`     | 核心协议层：Protobuf编解码、zlib压缩、协议常量定义 |
| `wmpf‑net`      | 网络层：WebSocket服务、CDP代理、消息路由广播       |
| `wmpf‑hook`     | Hook支撑层：进程枚举、版本识别、符号地址配置加载   |
| `wmpf‑cli`      | CLI入口：参数解析、服务启停、DLL注入、IPC会话管理  |
| `wmpf‑agent`    | Frida‑gum Hook Agent DLL，被注入到目标进程执行     |
| `wmpf‑devtools` | Tauri v2 桌面GUI，内置Chrome DevTools前端          |

## 📋 支持的 WMPF 版本 (48)

| | | | | | |
|---|---|---|---|---|---|
| 11581 | 11633 | 13331 | 13341 | 13487 | 13639 |
| 13655 | 13871 | 13909 | 14161 | 14199 | 14315 |
| 16133 | 16203 | 16389 | 16467 | 16771 | 16815 |
| 16965 | 17037 | 17071 | 17127 | 18055 | 18151 |
| 18787 | 18891 | 18955 | 19027 | 19201 | 19339 |
| 19459 | 19481 | 19749 | 19769 | 19823 | 19841 |
| 19871 | 19881 | 19899 | 19921 | 19977 | 20001 |
| 20005 | 20079 | 20089 | 25268 | 25297 | 25364 |

> 配置文件位于 `config/addresses.{version}.json`，编译时嵌入二进制。

## 🛠️ 技术栈

| 领域           | 依赖选型               |
| -------------- | ---------------------- |
| 异步运行时     | `tokio`                |
| WebSocket      | `tokio‑tungstenite`    |
| JSON序列化     | `serde` + `serde_json` |
| Protobuf       | `prost`                |
| Zlib压缩       | `flate2`               |
| Hook引擎       | `frida‑gum`            |
| Windows原生API | `windows` crate        |
| 桌面GUI        | `tauri v2`             |

## 📦 程序体积

采用 `frida‑gum` 替代完整 Frida（剥离V8引擎），Release 成品包体积控制在 **5‑10 MB**，较旧方案体积下降约 **75%**。

## 🔒 安全与稳定性设计

- DllMain 严格遵循Windows规范：禁止IO、锁、堆内存分配
- 设置 `panic = "abort"`，避免栈展开跨越FFI边界引发崩溃
- Agent IPC容错：管道断开不会破坏Hook逻辑继续运行
- 安全卸载流程：Shutdown → ACK确认 → 再执行 FreeLibrary
- 全部阻塞等待逻辑增加 **5秒超时** 保护，防止死锁

## 🙏 致谢

本项目受原始 [WMPFDebugger](https://github.com/evi0s/WMPFDebugger.git) 项目（作者 [evi0s](https://github.com/evi0s)）启发，使用 Rust 语言重写开发。

## ⚖️ 免责声明

本项目仅供**学习、研究、安全测试**用途。

- 本项目**不是**腾讯官方产品，与腾讯公司无任何关联。
- 本工具通过对 WMPF 进程进行运行时分析与拦截，实现调试能力。**请勿将其用于任何违反《微信小程序平台运营规范》或其他适用法律法规的行为。**
- 使用者应自行承担因使用本工具所产生的一切法律风险与责任。开发者不对任何因使用本项目而导致的损失（包括但不限于账号封禁、法律责任、商业损失等）承担责任。
- 如果你不同意上述声明，请**不要使用、分发、或修改本项目的任何代码**。

## 📜 License

GPL-2.0
