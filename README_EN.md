<p align="center">
  <a href="README.md">简体中文</a> · <b>English</b>
</p>

# HumanGodProject — Horizon Walker Local Private Server & Launcher

An **offline local private server, desktop launcher, save editor, and Mod manager** for the Steam PC version of **Horizon Walker** (updated for game build `1.62.0`).

Extract and double-click to play—no programming required, and your official game account is never touched. Both the launcher UI and the complete 1.62.0 game database natively support instant **Chinese / English** switching.

> **Free & Open-Source Notice**: This tool is 100% free and open source. **If you paid money for it, you were scammed—request a refund immediately!**
> Bug reports & feedback: open a [GitHub Issue](https://github.com/PSP-guy/HumanGodProject/issues) (attach an exported error log from the launcher) or join the community QQ group **`214282545`** (send exported logs to **Abao / 阿爆**).
> This project does not redistribute the game client or third-party copyrighted assets. Please install the official Steam PC version of *Horizon Walker* first.

---

## Features

- **One-Click Local Private Server**: Click **Start Game** to launch directly into your offline local server with Free Shop enabled automatically. Switch back to official servers anytime with one click (**Remove Patch & Restore Game**).
- **Full Bilingual UI (`中 | EN`)**: Click the **`中 | EN`** switch next to the top-right gear icon at any time to switch the entire launcher interface, dialogs, settings, and all 1.62.0 game data (Vanguards, skills, traits, weapons, stigmata, items, events) between Simplified Chinese and English.
- **Safe Local Saves & Built-In Editor**: Completely separate local SQLite saves with automatic backups on launch, manual backup/rename/switch/batch delete/empty trash/export, one-click presets, Vanguard/gear/item editors, and an in-game mail sender.
- **Event & Gacha Rate Controls**: Replay past events and Dopamine challenges anytime, and adjust EX gacha rate multipliers on demand.
- **Visual Mod Manager + Built-In Crash-Hardened HWMI**:
  - Import `.zip`, `.7z`, or `.rar` archives directly (no manual unzipping), or use **Import Folder** for already-extracted directories. Toggle, reorder, or delete mods with one click.
  - **Built-in Custom HWMI (`v1.0.1-HWPS`)**: Hardened custom build of 3DMigoto/XXMI that bypasses D3D11 video-decoder device wrapping (preventing gacha cutscene crashes/BSODs on hybrid/NVIDIA GPUs) and applies an automatic reversible Flip SwapEffect safeguard. **No separate HWMI tool download is needed**—just grab character costume mods from [GameBanana](https://gamebanana.com/games/23295) and click **Import Mod**.
  - All Content Mods and HWMI files live strictly inside the launcher's own `Files\Runtime` folder. **Steam game files are never modified.** Disabling or deleting a Content Mod safely shelves its modded items/Vanguards in your save and restores them if you reinstall the mod later.
- **Automatic Update Checker**: Checks GitHub Releases for newer launcher versions on startup (configurable under **Settings → Launcher → Version & Updates**; reads public release metadata only, never sends personal or save data).

---

## Quick Start (4 Steps)

### Requirements
- Windows 10 or Windows 11 (64-bit)
- Official Steam PC installation of *Horizon Walker* (currently matching Steam build `1.62.0`)
- Microsoft WebView2 Runtime (pre-installed on Windows 11; older Windows 10 machines will be guided to install it if missing)

### Installation & Launch
1. **Download the portable ZIP**: Open the [Releases page](https://github.com/PSP-guy/HumanGodProject/releases) and download `HorizonWalkerPS_*.zip` from the latest release. (**Keep the original ZIP** in case you ever need a clean re-extract.)
2. **Extract to a fresh folder**: Right-click the ZIP → **Extract All** into a regular writable directory such as `D:\HW-PS`.
   - Do not run the EXE directly from inside an archive viewer.
   - Do not extract into protected system directories like `C:\Program Files`.
3. **Open the launcher**: Double-click **`HorizonWalkerPS.exe`**.
   - Click **`EN`** on the top-right **`中 | EN`** toggle (left of the gear icon) to switch to English.
   - The launcher auto-detects your Steam game directory; if not found, click **Select Game Folder** and choose the folder containing `HorizonWalker.exe`.
4. **Start playing**: Click **Start Game** in the bottom-right corner and wait for the game window to appear. (Keep the launcher running while playing—you can minimize it to the system tray.)

---

## Everyday Guide

### 1. Importing, Toggling, and Deleting Mods (including HWMI Costumes)
1. Open the **Mod** tab on the left sidebar.
2. Click **Import Mod** and pick a `.zip`, `.7z`, or `.rar` archive (no extraction needed), or click **Import Folder** for an already-extracted mod folder. Imported mods are enabled automatically.
3. For **HWMI character appearance / costume mods**:
   - The custom crash-hardened HWMI runtime (`v1.0.1-HWPS`) is already built in—**no separate HWMI runtime download is required**.
   - Click **Get Costume Mods** to open the GameBanana mod directory, then import downloaded costume archives or folders using **Import Mod** or **Import Folder**.
   - In-game hotkeys: `F6` temporarily toggles costumes, `F10` reloads active shaders/configs, `F12` shows the hotkey overlay.
   - All HWMI files stay inside the launcher's `Files\Runtime` directory—**your Steam folder and save files are never touched**.
4. Close the game before toggling, reordering, or deleting mods. Use the switch on each card to toggle, or the red **Delete** button to remove a mod permanently.

### 2. Returning to Official Servers
1. Exit the game completely.
2. Click the top-right gear icon → **Launcher** (or open the bottom-right **More** menu on Home) and click **Remove Patch & Restore Game**.
3. Launch *Horizon Walker* normally from Steam. Your local private-server saves remain untouched inside your launcher folder whenever you want to come back.

### 3. Where Are Saves Stored?
All local saves, automatic backups, and launcher settings are stored inside **`Files\Runtime\data\`** in your extracted launcher folder. You can back up, rename, switch, batch delete, empty trash, restore, or export saves directly from the **Saves** tab.

### 4. Troubleshooting Crashes or Launch Errors
- Open **Diagnostics & Repair** (the `?` icon on the right side of Home, or **Settings → Diagnostics & Repair**) to run automated checks or preview/repair the patch.
- If the game fails to launch after adding mods, click **Enter Safe Mode** to temporarily disable all Content Mods and HWMI and test with a disposable copy of your save (**your real save is never modified**).
- If an issue persists, click **Export Error Log** and attach the generated report to a GitHub Issue (or send it in QQ group **`214282545`** to **Abao**).

---

## Upgrading to a Newer Release (Keeps Saves & Mods)

You can migrate all saves, settings, Content Mods, and HWMI costume mods safely without modifying or deleting your old folder:

1. Exit both the game and the launcher (check the Windows system tray icon by the clock and exit completely).
2. Extract the **new** release ZIP into a **brand-new empty folder** (for example `D:\HW-New`).
3. Open that new folder, click the Explorer address bar, type `powershell`, and press Enter.
4. Run the following command with your own paths (`--to` must point to a **non-existent** folder path):

```powershell
.\HorizonWalkerPS.exe --upgrade-from "D:\Your-Old-Folder" --to "D:\Your-Upgraded-Folder"
```

Open `HorizonWalkerPS.exe` inside the upgraded folder and verify your saves and mods are intact.

<details>
<summary>Advanced CLI options (for diagnostics and offline launch)</summary>

Run these in PowerShell inside the folder containing `HorizonWalkerPS.exe`:

- **Verify package integrity against the embedded manifest**:
  ```powershell
  .\HorizonWalkerPS.exe --verify-package
  ```
- **Pure offline mode (disables Steam news feed and GitHub update checks)**:
  ```powershell
  .\HorizonWalkerPS.exe --offline
  ```
- **Start directly in Safe Mode (pauses all Mods & HWMI, uses temporary save copy)**:
  ```powershell
  .\HorizonWalkerPS.exe --safe-mode
  ```

</details>

---

## Creating Your Own Mods & Stories

- [Modding Guide (Chinese)](Files/Docs/Mods.md): Text overrides, portraits, costumes, new Vanguards, voices, and asset bundles.
- [Story Script Guide (Chinese)](Files/Docs/Story_Script_Guide.md): Plain-text syntax for Whisper chats, bond stories, and Whisper Plus posts.
- [Official Sample Mods](Files/Source/Resources/hw-mods/samples): Three ready-to-copy templates (`text-change`, `training-dummy`, `new-guard`).

---

<details>
<summary>For Developers: Repository Layout, Custom HWMI Patch & Building from Source</summary>

### Workspace Structure

The Rust workspace lives at [`Files/Source/Cargo.toml`](Files/Source/Cargo.toml) with 7 crates:

| Path | Role |
|---|---|
| `Files/Source/Core-and-Server/hw-core` | Core domain models, MessagePack DTOs, 1.62.0 bilingual ZH/EN static game tables, and SQLite save storage |
| `Files/Source/Core-and-Server/hw-server` | Local game API server (Axum + Tokio), login, and event page endpoints |
| `Files/Source/UI-and-Launcher/hw-launcher` | WebView2 desktop launcher, patch lifecycle, bilingual UI/API, save/mod manager, and offline verify/upgrade |
| `Files/Source/Patches/hw-patch` | `version.dll` client redirect patch and IL2CPP runtime hooks |
| `Files/Source/Patches/hwmi-custom` | Custom crash-hardened HWMI patch based on `SpectrumQT/XXMI-Libs-Package v1.4.6` (GPLv3) and static build guide |
| `Files/Source/Resources/hw-mods` | Mod manifest parser, dependency builder, model/animation/text remapping, and incremental cache |
| `Files/Source/Resources/hw-vfs` | Zero-copy `assets.pak` reader and multi-layer virtual filesystem |
| `Files/Source/Code-Generator/hw-codegen` | Schema-driven Rust MessagePack DTO generator |

### Build Requirements
- Rust toolchain (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools (MSVC C++ toolchain + Windows SDK)
- Python 3.11+ (for release packaging only)

### Build & Test

```powershell
cd Files\Source

# Run all workspace unit tests
cargo test --workspace --locked

# Build release binaries
cargo build --release --locked -p hw-patch
cargo build --release --locked -p hw-launcher
```

With verified runtime static assets (`Files/Runtime/assets.pak`, `assets_patch/`, `event_pages/`, `hwmi_builtin/`), build a manifest-verified portable ZIP with static CRT and scrubbed local paths via [`Files/Source/make_release.py`](Files/Source/make_release.py):

```powershell
python -B Files\Source\make_release.py
```

</details>

---

## License & Disclaimer

- Original code and documentation in this repository are released into the public domain under [The Unlicense](LICENSE).
- The bundled custom HWMI runtime (`d3d11.dll` and `3DMigoto Loader.exe`) is derived from `SpectrumQT/XXMI-Libs-Package` (3DMigoto, **GNU GPLv3**). Complete source patches, build instructions, and the GPLv3 license text are included in [`Files/Source/Patches/hwmi-custom/`](Files/Source/Patches/hwmi-custom/) and inside the release package under `Files/Runtime/hwmi_builtin/`.

This software is provided **"AS IS"**, without warranty of any kind. You assume all responsibility for using, modifying, or redistributing this software. This repository does not include game files or third-party copyrighted assets; all third-party rights remain with their respective owners.
