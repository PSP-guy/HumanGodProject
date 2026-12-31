# HWMI Custom Runtime (`v1.0.1-HWPS`)

Built from upstream [SpectrumQT/XXMI-Libs-Package](https://github.com/SpectrumQT/XXMI-Libs-Package) tag `v1.4.6` (commit `eee4e2afae0c3b1fd2950572a59e23d6309f7c1d`), licensed under GNU GPL v3.0 (full license text included at `Files/Runtime/hwmi_builtin/Core/LICENCE`).

## Why this custom build exists

On Windows 11 (observed on Build 26300, NVIDIA RTX 3060 Laptop GPU + Intel UHD Graphics Optimus), the upstream GameBanana HWMI `d3d11.dll` (built 2025-07-22 with legacy `load_library_redirect = 2` and older SwapChain wrapping) triggered Windows kernel BSODs (`0x133_DPC_dxgmms2!VidSchUnwaitFlipQueue`) during Unity gacha / title-screen playback.

## Patches in `xxmi-v1.4.6-hwps.patch`

1. **`DirectX11/d3d11.cpp` & `DirectX11/dxgi.cpp` — Auxiliary video/D2D device passthrough**:
   - Detects `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` headless devices (`pSwapChainDesc == nullptr`) and calls originating from Windows Media Foundation / DXVA / Direct2D / DirectComposition modules (`mfplat.dll`, `mfcore.dll`, `mfreadwrite.dll`, `mfsvr.dll`, `msmpeg2vdec.dll`, `evr.dll`, `dxva2.dll`, `d2d1.dll`, `dcomp.dll`, `mfmp4srcsnk.dll`, `mfasfsrcsnk.dll`).
   - Returns raw native D3D11 devices directly without creating 3DMigoto/ReShade wrappers or attaching SwapChain hooks.
2. **`DirectX11/HackerSwapChain.cpp` — Present1 & reentrancy fixes**:
   - Removes the unconditional `gLogDebug = true` / `gLogDebug = false` toggle inside `Present1`.
   - Replaces `assert(!g_in_dxgi_runtime)` in `Present`, `Present1`, and `SetColorSpace1` with a save/restore flag (`was_in_dxgi_runtime`) to handle nested DXGI / Optimus driver calls cleanly.
3. **`DirectX11/DirectX11.rc` — Loader compatibility**:
   - Sets `FileDescription` to `"3Dmigoto - d3d11.dll (HWPS Custom v1.4.6)"` so `3DMigoto Loader.exe` (`Injector.cpp`) validates the DLL cleanly.
4. **`Injector/Injector.vcxproj` & `vcpkg-overlays/triplets/x64-windows-static.cmake` — Zero external runtime DLL dependencies**:
   - Links `3DMigoto Loader.exe` with `/MT` (`MultiThreaded`) in `Zip Release|x64`.
   - Builds `directxtex` with `-DBC_USE_OPENMP=OFF` so `d3d11.dll` does not import `VCOMP140.DLL`.

## Rebuild instructions (Windows x64, Visual Studio 2022)

```powershell
git clone --depth 1 --branch v1.4.6 https://github.com/SpectrumQT/XXMI-Libs-Package.git xxmi-src
git -C xxmi-src apply ..\..\Patches\hwmi-custom\xxmi-v1.4.6-hwps.patch
powershell -ExecutionPolicy Bypass -File xxmi-src\tools\restore-deps.ps1

$env:GITHUB_ACTOR = "HorizonWalkerPS"
$msbuild = "C:\Program Files\Microsoft Visual Studio\2022\Community\MSBuild\Current\Bin\MSBuild.exe"
& $msbuild xxmi-src\StereovisionHacks.sln -t:DirectX11 "-p:Configuration=Zip Release" -p:Platform=x64 -p:SkipVcpkgRestore=true -m -v:minimal
& $msbuild xxmi-src\Injector\Injector.vcxproj "-p:Configuration=Zip Release" -p:Platform=x64 "-p:SolutionDir=$((Resolve-Path xxmi-src).Path)\" -v:minimal
```

Outputs are written to `xxmi-src\x64\Zip Release\d3d11.dll` and `xxmi-src\x64\Zip Release\3DMigoto Loader.exe`.
