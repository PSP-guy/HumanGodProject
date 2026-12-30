# HumanGodProject

《地平线行者》（Horizon Walker）PC 版（Steam）的本地私服、桌面启动器、客户端补丁与通用 Mod 框架，核心组件全部基于 Rust 构建。

> 本项目不含游戏本体客户端与第三方角色/版权素材，需配合正版 Steam 客户端使用。

## 核心特性

- **一体化本地私服与桌面启动器（`hw-launcher` + `hw-server` + `hw-core`）**
  - 单文件静态链接可执行程序（`HorizonWalkerPS.exe`），无需手动安装 MSVC 运行库。
  - 内置本地 HTTP/MessagePack 服务端与 SQLite 存档存储，提供图形化管理界面（存档切换、自动与手动备份恢复、活动切换、角色/物品/邮件编辑与安全模式）。
- **可回滚客户端补丁（`hw-patch`）**
  - 通过轻量化 `version.dll` 在进程内完成本地服务重定向、商店/登录/活动/聊天体验适配及 Mod 虚拟文件系统接管。
  - 启动器记录补丁安装归属，支持「检查与修复」预览、一键还原游戏目录与故障自救。
- **通用 Mod 框架（`hw-mods` + `hw-vfs`）**
  - 支持 `format: 2` 声明式清单（同时兼容 `format: 1`），无需手改底层数据库或硬编码补丁即可扩展新角色、服装、装备、技能、语音、轻语聊、好感剧情与轻语 Plus 帖子。
  - 支持在启动器中直接导入 Mod 压缩包（`.zip`）、自由启用/停用排序，并在缓存未变更时增量复用。
  - 内置 3 个开箱即用的示例 Mod（[`samples/`](Files/Source/Resources/hw-mods/samples)）：文本修改、木桩测试与完整新护卫模板。

## 快速开始（直接运行 Release 便携包）

### 运行环境
- Windows 10 / 11（x64）
- 已通过 Steam 安装《地平线行者》（Horizon Walker）
- Microsoft Edge WebView2 Runtime（Windows 11 默认自带）

### 安装与启动
1. 前往 [Releases](https://github.com/PSP-guy/HumanGodProject/releases) 下载最新便携包 `HorizonWalkerPS_*.zip`（请保留原压缩包以便日后校验或重装）。
2. 将整个压缩包解压到一个**新的可写目录**（例如 `D:\HW-PS`），避免直接解压在系统受保护目录。
3. 双击运行 `HorizonWalkerPS.exe`。首次启动若未自动识别游戏目录，请手动选择包含 `HorizonWalker.exe` 与 `HorizonWalker_Data` 的 Steam 游戏文件夹。
4. 点击「开始游戏」即可连接本地私服运行。

> 所有本地存档、备份与启动器配置均保存在解压目录下的 `Files\Runtime\data\` 中，升级或排查问题前建议完整备份该目录。

### 常用命令行工具

在 `HorizonWalkerPS.exe` 所在目录打开 PowerShell，可使用以下离线命令：

```powershell
# 离线校验发布包全部组件与 SHA-256 清单
.\HorizonWalkerPS.exe --verify-package

# 从旧版本启动器目录安全迁移存档、配置、备份与 Mod 到全新目录（原目录保持不变）
.\HorizonWalkerPS.exe --upgrade-from "D:\HW-Old" --to "D:\HW-New"

# 停用启动器在线官方公告拉取
.\HorizonWalkerPS.exe --offline

# 安全模式启动（禁用 Mod 并使用临时存档排查故障，不改写原存档）
.\HorizonWalkerPS.exe --safe-mode
```

遇到补丁占用、存档损坏或 Mod 冲突时，请优先查阅 [离线自救指南](Files/Docs/Recovery_Guide.md)。

## Mod 制作文档

- [Mod 编写指南](Files/Docs/Mods.md)：清单格式、新角色/服装/装备/技能、立绘与未来结晶槽位、语音与模型打包说明。
- [剧情剧本教程](Files/Docs/Story_Script_Guide.md)：轻语聊、好感度剧情与轻语 Plus 帖子的纯文本剧本语法。
- [通用示例 Mod](Files/Source/Resources/hw-mods/samples)：包含 `text-change`、`training-dummy`、`new-guard` 三套最小可运行模板。

## 源码架构

Rust 工作区位于 [`Files/Source/Cargo.toml`](Files/Source/Cargo.toml)，共包含 7 个 crate：

| 路径 | 说明 |
|---|---|
| `Files/Source/Core-and-Server/hw-core` | 核心领域模型、MessagePack DTO 与 SQLite 存档存储层 |
| `Files/Source/Core-and-Server/hw-server` | 本地游戏 API 服务端（Axum + Tokio）、目录与事件页面服务 |
| `Files/Source/UI-and-Launcher/hw-launcher` | WebView2 桌面启动器、补丁生命周期管理、存档/Mod 控制台与离线校验升级 |
| `Files/Source/Patches/hw-patch` | `version.dll` 客户端注入补丁与 IL2CPP 运行时 Hook |
| `Files/Source/Resources/hw-mods` | Mod 清单解析、依赖构建、模型/动画/文本重映射与增量缓存 |
| `Files/Source/Resources/hw-vfs` | 零拷贝 `assets.pak` 打包与多层覆盖虚拟文件系统 |
| `Files/Source/Code-Generator/hw-codegen` | 基于协议 Schema 的 Rust MessagePack DTO 代码生成器 |

## 从源码编译与测试

### 环境要求
- Rust 工具链（支持 `x86_64-pc-windows-msvc` 目标）
- Visual Studio Build Tools（MSVC C++ 工具链与 Windows SDK）
- Python 3.11+（仅用于执行发布打包脚本）

### 编译与运行测试

```powershell
cd Files\Source

# 运行全部 7 个 crate 的单元测试
cargo test --workspace --locked

# 分别编译补丁 DLL 与启动器 Release 版本
cargo build --release --locked -p hw-patch
cargo build --release --locked -p hw-launcher
```

若本机已准备好经校验的运行时静态资源包（`Files/Runtime/assets.pak`、`assets_patch/`、`event_pages/`），可使用 [`Files/Source/make_release.py`](Files/Source/make_release.py) 生成带静态 CRT、路径脱敏、内嵌完整性指纹与 `--verify-package` 自检的便携 ZIP：

```powershell
python -B Files\Source\make_release.py
```

## 开源协议与免责声明

本项目原创代码与文档基于 [The Unlicense](LICENSE) 释放至公有领域：任何人均可自由复制、修改、分发或以任何方式使用本仓库内容，无需署名，也不附带额外许可限制。

本软件按“现状（AS IS）”提供，不附带任何明示或暗示的担保（包括但不限于适销性、特定用途适用性及不侵权担保）。在适用法律允许的最大范围内，作者不对任何因使用、修改或分发本软件而产生的直接、间接、附带或衍生责任与损失负责；一切使用行为及其后果均由使用者自行承担。本项目不包含原游戏本体及第三方版权素材，相关第三方权利仍归原权利方所有。
