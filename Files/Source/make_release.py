"""Build and verify a portable Windows ZIP from reviewed assets and fresh, locked Cargo outputs."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path

SOURCE = Path(__file__).resolve().parent
ROOT = SOURCE.parents[1]
BUILT = SOURCE / "Environments/target_release"
TRIPLE = "x86_64-pc-windows-msvc"
VERSION = tomllib.loads((SOURCE / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
EXE = "HorizonWalkerPS.exe"
DLL = "Files/Runtime/version.dll"
MANIFEST = "release.json"
# All 1,337 assets verified for Steam build 27784849 (1.62.0): +12 item_art, +4 small weapon/skin icons, +6 Mira/Mirana/Everette skin portraits & full art, rebuilt 1.62.0 event_pages, and built-in custom HWMI v1.0.1-HWPS.
ASSET_SET = "bb05de40b4d54fd07ffd59ad06696f1b920026b7756d238fc2058cef3238e477"
README = r"""地平线行者 启动器 / HorizonWalkerPS Launcher

免费声明 / Free & Open-Source Notice
本工具完全免费开源。如果你是花钱买来的，说明你被骗了，请立刻去退款。
This tool is 100% free and open source. If you paid money for it, you were scammed—request a refund immediately!
官方开源地址 / GitHub: https://github.com/PSP-guy/HumanGodProject
交流反馈 QQ 群 / Community QQ Group: 214282545（遇到 Bug 请在启动器导出错误日志发给群里的阿爆）

语言切换 / Language Switch
点击启动器右上角设置按钮左侧的「中 | EN」即可随时切换简体中文与 English 界面及全量 1.62.0 游戏资料。
Click "中 | EN" beside the top-right gear button to switch the entire launcher and 1.62.0 game database between Simplified Chinese and English.

首次运行 / First Launch
1. 准备已经安装的 Steam 正版《地平线行者》和 WebView2（Win11 自带）。离线检查和升级本身不需要联网。
   Install the official Steam PC version of Horizon Walker (WebView2 is built into Windows 11).
2. 将整个压缩包解压到新的可写目录，例如 D:\HW-PS（不要放进 C:\Program Files，并建议保留原压缩包）。
   Extract the entire ZIP into a new writable folder such as D:\HW-PS (avoid C:\Program Files; keep the original ZIP).
3. 双击 HorizonWalkerPS.exe。找不到游戏时，请手动选择包含 HorizonWalker.exe 的游戏目录。
   Run HorizonWalkerPS.exe. If Steam is not auto-detected, choose the folder containing HorizonWalker.exe.
4. 点“开始游戏” / Click "Start Game".

离线检查与修复 / Offline Verification & Repair
在新包目录的 PowerShell 中执行 / Run in PowerShell inside the extracted folder:
   .\HorizonWalkerPS.exe --verify-package
提示缺件或版本不符时，保留旧目录，用同一份完整压缩包重新解压到空目录，不要混用不同版本的文件。
如需停用在线公告与更新检查 / Offline mode:
   .\HorizonWalkerPS.exe --offline

升级或从损坏目录恢复 / Upgrade or Recover (Keeps Saves & Mods)
1. 退出游戏、启动器和托盘进程，保留整个旧目录（尤其是 Files\Runtime\data）。
   Exit the game, launcher, and system tray icon. Keep your old folder intact.
2. 在刚解压的新包目录内打开 PowerShell，将路径替换为你的旧目录与尚不存在的新目录：
   .\HorizonWalkerPS.exe --upgrade-from "D:\HW-Old" --to "D:\HW-Recovered"
3. 成功后打开新目录中的 HorizonWalkerPS.exe 核对存档、设置、备份及 Mod；原目录保持不变。

加 Mod 与内置 HWMI 换装 / Mods & Built-in HWMI Costumes
打开“Mod”页，点“导入 Mod”选择 .zip / .7z / .rar 压缩包，或点“导入文件夹”选择已解压目录。
启动器已内置客制稳定版 HWMI（v1.0.1-HWPS），无需再下载原版工具包；直接导入角色外观换装 Mod 即可生效。
Built-in custom HWMI (v1.0.1-HWPS) is included out of the box—no separate runtime download required.
所有 Mod 与 HWMI 文件只保存在启动器自己的 Files\Runtime 目录里，不改动 Steam 游戏文件夹。
All Mods and HWMI files live strictly inside Files\Runtime; Steam game files remain untouched.
"""


def digest(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def fingerprint(files: dict[str, str]) -> str:
    encoded = json.dumps(files, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(encoded.encode()).hexdigest()


def regular(path: Path, directory: bool = False) -> None:
    meta = path.lstat()
    expected = stat.S_ISDIR(meta.st_mode) if directory else stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1
    if not expected or meta.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"拒绝链接或非预期文件类型 {path}")


def inventory(runtime: Path) -> dict[str, str]:
    regular(runtime, True)
    files = {}

    def add(path: Path) -> None:
        regular(path)
        files[path.relative_to(runtime).as_posix()] = digest(path)

    def add_tree(directory: Path) -> None:
        regular(directory, True)
        for entry in directory.iterdir():
            if entry.is_dir():
                add_tree(entry)
            else:
                add(entry)

    add(runtime / "assets.pak")
    for name in ("assets_patch", "event_pages", "hwmi_builtin"):
        directory = runtime / name
        if name == "hwmi_builtin":
            add_tree(directory)
            continue
        regular(directory, True)
        for entry in directory.iterdir():
            if name == "assets_patch":
                regular(entry, True)
                for image in entry.iterdir():
                    add(image)
            else:
                add(entry)
    actual = fingerprint(files)
    if actual != ASSET_SET:
        raise ValueError(f"资源有缺失、混版或额外文件，停止打包。待复核清单 SHA-256 {actual}")
    return files


def build(target: Path, package: str, **pins: str) -> Path:
    hide = {Path.home() / ".cargo/registry/src": "crates", Path.home(): "home", ROOT: "HorizonWalkerPS"}
    paths = [f"--remap-path-prefix={path}={name}" for path, name in reversed(hide.items())]
    flags = ["-Ctarget-feature=+crt-static", *paths]
    env = {**os.environ, "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), "CARGO_TARGET_DIR": str(target), **pins}
    command = ["cargo", "build", "--locked", "--offline", "--release", "--target", TRIPLE, "-p", package]
    subprocess.run(command, cwd=SOURCE, env=env, check=True)
    return target / TRIPLE / "release"


def check_program(path: Path) -> None:
    regular(path)
    data = path.read_bytes()
    if not data.startswith(b"MZ") or re.search(rb"(?i)(?:vcruntime|msvcp)\d+(_\d+)?\.dll", data):
        raise ValueError(f"程序格式或静态运行库检查失败 {path.name}")
    for name in (os.environ["USERNAME"], os.environ["COMPUTERNAME"], ROOT.name):
        for encoding in ("utf-8", "utf-16-le"):
            if name.encode(encoding).lower() in data.lower():
                raise ValueError(f"构建路径包含本机标识 {path.name}")


def gather(folder: Path, target: Path) -> dict[str, str]:
    source = ROOT / "Files/Runtime"
    assets = inventory(source)
    runtime = folder / "Files/Runtime"
    runtime.mkdir(parents=True)
    for name in assets:
        dest = runtime / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / name, dest)
    if inventory(runtime) != assets:
        raise ValueError("复制时资源发生变化")
    programs = build(target, "hw-patch")
    shutil.copyfile(programs / "version.dll", folder / DLL)
    check_program(folder / DLL)
    readme = folder / "使用说明.txt"
    readme.write_text(README, encoding="utf-8-sig", newline="\r\n")
    files = {f"Files/Runtime/{name}": sha for name, sha in assets.items()}
    files.update({DLL: digest(folder / DLL), readme.name: digest(readme)})
    programs = build(target, "hw-launcher", HW_RELEASE_FILES=fingerprint(files), HW_RELEASE_PATCH=files[DLL])
    shutil.copyfile(programs / EXE, folder / EXE)
    check_program(folder / EXE)
    manifest = {"format": 1, "version": VERSION, "launcher_sha256": digest(folder / EXE), "files": files}
    (folder / MANIFEST).write_text(json.dumps(manifest, ensure_ascii=False, sort_keys=True, indent=2), encoding="utf-8")
    subprocess.run([str(folder / EXE), "--headless", "--verify-package"], check=True, timeout=90)
    return {**files, EXE: manifest["launcher_sha256"], MANIFEST: digest(folder / MANIFEST)}


def pack(folder: Path, files: dict[str, str], output: Path) -> Path:
    # Construct by allowlist, then read every entry back before making the archive visible.
    archive = folder.parent / "building.zip"
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
        for name in sorted(files):
            z.write(folder / name, f"HorizonWalkerPS/{name}")
    with zipfile.ZipFile(archive) as z:
        expected = {f"HorizonWalkerPS/{name}": sha for name, sha in files.items()}
        if len(z.namelist()) != len(expected) or set(z.namelist()) != set(expected):
            raise ValueError("压缩包清单不符")
        for name, sha in expected.items():
            with z.open(name) as entry:
                if hashlib.file_digest(entry, "sha256").hexdigest() != sha:
                    raise ValueError(f"压缩包回读不一致 {name}")
    final = output / f"HorizonWalkerPS_{VERSION}_{files[EXE][:12]}.zip"
    archive.rename(final)  # Windows refuses replacement. Temporary and final names are on the same volume.
    return final


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=ROOT)
    parser.add_argument("--target-dir", type=Path, default=BUILT)
    args = parser.parse_args()
    output = args.output_dir.resolve()
    output.mkdir(parents=True, exist_ok=True)
    try:
        with tempfile.TemporaryDirectory(prefix=".hwps-build-", dir=output) as staging:
            folder = Path(staging) / "HorizonWalkerPS"
            files = gather(folder, args.target_dir.resolve())
            done = pack(folder, files, output)
        print(f"{done} ({len(files)} files, {done.stat().st_size} bytes)")
        print("SHA-256", digest(done))
    except (OSError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        print(f"发布失败，已保留原包。{error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
