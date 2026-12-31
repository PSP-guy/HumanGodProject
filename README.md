<p align="center">
  <b>简体中文</b> · <a href="README_EN.md">English</a>
</p>

# HumanGodProject（地平线行者 本地私服与启动器）

给《地平线行者》（Horizon Walker）Steam PC 版（已适配 `1.62.0`）准备的**离线本地私服、桌面启动器与 Mod 管理工具**。

下载解压后双击就能用，不需要懂编程，也不会改动你的官方服务器账号。启动器界面与全部游戏资料均原生支持 **简体中文 / English** 一键切换。

> **免费声明**：本工具完全免费开源。**如果你是花钱买来的，说明你被骗了，请立刻去退款！**
> 交流与问题反馈 QQ 群：**`214282545`**（遇到 Bug 请在启动器里「导出错误日志」发给群里的 **阿爆**，或在 GitHub 提交 Issue）。
> 本项目不包含游戏本体和第三方版权素材，请先通过 Steam 安装正版《地平线行者》。

---

## 能用来做什么？

- **一键启动本地私服**：打开启动器点一下「开始游戏」就能进本地私服，免费商店自动开启，玩完随时可以一键还原回官服。
- **中英双语一键切换**：点击右上角设置齿轮左侧的 **`中 | EN`**，即可即时切换整个启动器界面、提示弹窗与全量 1.62.0 游戏角色/装备/道具/技能/活动资料的语言。
- **存档随便玩、不怕坏档**：本地存档完全独立，每次打开启动器都会自动备份；支持手动备份、改名、切换、批量删除、清空回收站与导出，以及可视化修改角色、装备、道具、好感度与发送邮件。
- **自由切换往期活动与爆率**：可以随时重新打开往期活动和多巴胺挑战，也能按需要调整 EX 抽取概率。
- **可视化 Mod 管理 + 内置稳定版 HWMI 换装**：
  - 支持直接在启动器里导入 `.zip`、`.7z`、`.rar` 压缩包（不用自己解压），也支持点「导入文件夹」直接导入已解压目录；可自由开关、调整顺序和一键删除。
  - **已内置客制稳定版 HWMI（`v1.0.1-HWPS`）**：修复了原版 3DMigoto 在抽卡动画（D3D11 视频解码）及双显卡 Flip SwapEffect 下可能引发的黑屏或系统蓝屏问题，**无需再手动下载原版 HWMI 工具包**；下载 [GameBanana 角色换装 Mod](https://gamebanana.com/games/23295) 后直接点「导入 Mod」即可生效。
  - 所有内容 Mod 与 HWMI 文件均保存在启动器自己的 `Files\Runtime` 目录里，**绝不改动 Steam 游戏目录**；停用或删除内容 Mod 时，存档里对应的角色和物品会自动安全收起来，重新装回来就会原样恢复。
- **自动更新检测**：打开启动器时会自动检查 GitHub 是否有新版本（也可在「设置 → 启动器 → 版本与更新」随时手动检查或关闭自动检查，只读取公开版本信息，不发送任何个人数据）。

---

## 新手怎么用？（4 步上手）

### 电脑要求
- Windows 10 或 Windows 11（64 位）
- 已通过 Steam 安装正版《地平线行者》（Horizon Walker，当前适配 `1.62.0`）
- Windows 11 默认即可直接运行；极少数较老的 Windows 10 如果弹窗提示缺少 WebView2，按提示点链接安装微软官方组件即可

### 安装与启动步骤
1. **下载压缩包**：打开右侧的 [Releases 发布页](https://github.com/PSP-guy/HumanGodProject/releases)，下载最新版本里的 `HorizonWalkerPS_*.zip`。（**建议保留这个原压缩包**，以后文件损坏时可以直接重新解压。）
2. **完整解压到一个新文件夹**：右键压缩包选「全部解压缩」，解压到一个普通的新文件夹里（例如 `D:\HW-PS`）。
   - 不要直接在压缩软件窗口里双击运行。
   - 不要解压到 `C:\Program Files` 等系统受保护目录。
3. **打开启动器**：进入解压出来的文件夹，双击 **`HorizonWalkerPS.exe`**。
   - 启动器会自动寻找你的 Steam 游戏目录；如果提示没找到，点「选择游戏位置」，选中包含 `HorizonWalker.exe` 的游戏文件夹即可。
   - 右上角齿轮图标左侧的 **`中 | EN`** 可随时切换中文/英文界面。
4. **开始游戏**：点右下角大按钮 **「开始游戏」**，等游戏窗口自动弹出就可以玩了。（游玩期间请保持启动器运行，可以最小化到桌面右下角托盘。）

---

## 日常使用指南

### 1. 怎么导入、开关、删除 Mod（含内置 HWMI 角色换装）？
1. 点启动器左侧菜单的 **「Mod」**。
2. 点顶部 **「导入 Mod」**，直接选中 `.zip`、`.7z` 或 `.rar` 压缩包即可（不用自己先解压）；如果你已经手动解压好了（或遇到带密码、分卷的压缩包先手动解压了），直接点旁边的 **「导入文件夹」** 选中目录就行。导入后会自动开启。
3. 使用 **HWMI 角色外观换装 Mod** 时：
   - 启动器已内置客制稳定版 HWMI，**不需要再去下载原版 HWMI 工具包**。
   - 点 Mod 页里的 **「获取换装 Mod」** 可直达 GameBanana 角色换装区，下载换装压缩包或文件夹后，同样直接点 **「导入 Mod」** 或 **「导入文件夹」** 就会自动识别归类。
   - 游戏里按 `F6` 可临时开关全部换装、`F10` 重新加载、`F12` 查看快捷键。
   - 所有 HWMI 文件只保存在启动器自己的目录里，**不会改动 Steam 游戏文件夹，也不会影响存档**。
4. 想临时关闭某个 Mod，拨动它右侧的开关；想彻底删掉，点开关旁边的红色 **「删除」** 按钮并确认即可。
5. 开关或删除 Mod 前请先退出游戏。停用或删除游戏内容 Mod 后，存档里属于该 Mod 的角色和物品会自动收起来，以后重新导入并打开就能恢复原样。

### 2. 怎么切回官方服务器？
1. 先完全退出游戏。
2. 在启动器右上角齿轮图标进入 **「设置 → 启动器」**（或在主页右下角「更多」菜单里），点击 **「移除补丁，还原游戏」**。
3. 完成后即可直接从 Steam 登录官服。你的本地私服存档会原样保留在解压目录中，下次想玩私服再打开启动器就行。

### 3. 存档存在哪里？
你的本地存档、自动备份和设置全部保存在解压目录下的 **`Files\Runtime\data\`** 文件夹中。平时可以直接在启动器的 **「存档」** 页面里备份、改名、恢复、批量删除、清空回收站或导出存档。

### 4. 打不开、报错或闪退怎么办？
- 先在启动器里打开 **「检查与修复」**（主页右侧问号图标，或「设置 → 检查与修复」），按提示一键自检或修复补丁。
- 如果装了 Mod 后游戏进不去，可以点 **「进入安全模式」** 排查：安全模式会暂时关闭所有内容 Mod 和 HWMI，并使用临时存档副本测试，**不会改动你的原存档**。
- 更多常见问题与解决办法，请查看 [常见问题与自救指南](Files/Docs/Recovery_Guide.md)；如仍无法解决，可在启动器导出错误日志后加 QQ 群 **`214282545`** 发给 **阿爆**。

---

## 以后出新版了怎么升级？（保留旧存档和 Mod）

下载新版本压缩包后，可以按下面步骤把旧版的存档、设置和 Mod 安全迁过去（旧文件夹里的文件不会被删除或覆盖）：

1. 先退出游戏和启动器（记得检查桌面右下角时间旁边的托盘图标，右键彻底退出）。
2. 把**新版**压缩包完整解压到一个**全新的空文件夹**（比如 `D:\HW-New`）。
3. 打开新版文件夹，在顶部地址栏点一下，输入 `powershell` 后按回车，会弹出命令行窗口。
4. 把下面命令里的两个路径换成你自己的文件夹路径，粘贴回车即可（`--to` 后面填一个**还不存在**的新文件夹路径）：

```powershell
.\HorizonWalkerPS.exe --upgrade-from "D:\你的旧版文件夹" --to "D:\升级后的新文件夹"
```

迁移完成后，打开新文件夹里的 `HorizonWalkerPS.exe`，确认存档和 Mod 都在即可继续玩。

<details>
<summary>进阶：其他可选的排查命令（普通玩家一般用不到，点此展开）</summary>

在 `HorizonWalkerPS.exe` 所在文件夹的地址栏输入 `powershell` 回车后，可使用以下命令：

- **检查下载的发布包是否完整、有没有缺文件或损坏**：
  ```powershell
  .\HorizonWalkerPS.exe --verify-package
  ```
- **纯离线启动（不联网拉取 Steam 公告和 GitHub 更新）**：
  ```powershell
  .\HorizonWalkerPS.exe --offline
  ```
- **用命令行直接进安全模式（暂停 Mod 和 HWMI，使用临时存档副本排查问题）**：
  ```powershell
  .\HorizonWalkerPS.exe --safe-mode
  ```

</details>

---

## 想自己做 Mod 或写剧情？

- [Mod 制作指南](Files/Docs/Mods.md)：如何改文字、换立绘、加新服装、加新角色、配语音和打包模型。
- [剧情剧本教程](Files/Docs/Story_Script_Guide.md)：如何用纯文本编写轻语聊、好感度剧情和轻语 Plus 帖子。
- [官方示例 Mod](Files/Source/Resources/hw-mods/samples)：包含 3 个可直接照抄修改的模板（改文字 `text-change`、木桩测试 `training-dummy`、完整新护卫 `new-guard`）。

---

<details>
<summary>给开发者：源码结构、客制 HWMI 补丁与自行编译说明（普通玩家无需阅读，点此展开）</summary>

### 源码架构

Rust 工作区位于 [`Files/Source/Cargo.toml`](Files/Source/Cargo.toml)，共包含 7 个 crate：

| 路径 | 说明 |
|---|---|
| `Files/Source/Core-and-Server/hw-core` | 核心领域模型、MessagePack DTO、1.62.0 中英双语静态数据表与 SQLite 存档存储层 |
| `Files/Source/Core-and-Server/hw-server` | 本地游戏 API 服务端（Axum + Tokio）、登录与事件页面服务 |
| `Files/Source/UI-and-Launcher/hw-launcher` | WebView2 桌面启动器、补丁生命周期管理、中英双语前端/后端、存档/Mod 控制台与离线校验升级 |
| `Files/Source/Patches/hw-patch` | `version.dll` 客户端注入补丁与 IL2CPP 运行时 Hook |
| `Files/Source/Patches/hwmi-custom` | 基于 `SpectrumQT/XXMI-Libs-Package v1.4.6` 的客制 HWMI（GPLv3）补丁与独立静态编译文档 |
| `Files/Source/Resources/hw-mods` | Mod 清单解析、依赖构建、模型/动画/文本重映射与增量缓存 |
| `Files/Source/Resources/hw-vfs` | 零拷贝 `assets.pak` 封包与多层覆盖虚拟文件系统 |
| `Files/Source/Code-Generator/hw-codegen` | 基于协议 Schema 的 Rust MessagePack DTO 代码生成器 |

### 编译环境要求
- Rust 工具链（`x86_64-pc-windows-msvc` 目标）
- Visual Studio Build Tools（MSVC C++ 工具链与 Windows SDK）
- Python 3.11+（仅用于运行发布打包脚本）

### 编译与测试

```powershell
cd Files\Source

# 运行全部 7 个 crate 的单元测试
cargo test --workspace --locked

# 分别编译补丁 DLL 与启动器 Release 版本
cargo build --release --locked -p hw-patch
cargo build --release --locked -p hw-launcher
```

若本机已准备好经校验的运行时静态资源包（`Files/Runtime/assets.pak`、`assets_patch/`、`event_pages/`、`hwmi_builtin/`），可使用 [`Files/Source/make_release.py`](Files/Source/make_release.py) 生成带静态 CRT、路径脱敏、内嵌完整性指纹与 `--verify-package` 自检的便携 ZIP：

```powershell
python -B Files\Source\make_release.py
```

</details>

---

## 开源协议与免责声明

- 本项目原创代码与文档基于 [The Unlicense](LICENSE) 释放至公有领域：任何人均可自由复制、修改、分发或以任何方式使用本仓库原创内容，无需署名，也不附带额外许可限制。
- 发布包内置的客制版 HWMI 运行时（`d3d11.dll` 与 `3DMigoto Loader.exe`）派生自 `SpectrumQT/XXMI-Libs-Package`（3DMigoto，**GNU GPLv3**）。完整的修改补丁、编译说明及 GPLv3 许可证文本均附于 [`Files/Source/Patches/hwmi-custom/`](Files/Source/Patches/hwmi-custom/) 与发布包 `Files/Runtime/hwmi_builtin/` 目录中。

本软件按“现状（AS IS）”提供，不附带任何明示或暗示的担保。使用、修改或分发本软件所产生的任何直接、间接、附带或衍生后果与责任均由使用者自行承担。本项目不包含原游戏本体及第三方版权素材，相关第三方权利仍归原权利方所有。
