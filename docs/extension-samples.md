# Two extension samples

[English](extension-samples.md) | [Русский](ru/extension-samples.md) | [Documentation](README.md)

## Prepare a clean Windows Full

Use a clean Git checkout of this revision, PowerShell 7.5+, MSVC/Windows SDK, a Vulkan driver, and the [pinned Rust, Cargo dependencies and DXC](toolchain.md). Run from the checkout root. Set `MODULE_ENGINE_DXC` to the absolute path of the pinned `dxc.exe` with `dxcompiler.dll` and `dxil.dll` beside it.

~~~powershell
.\scripts\verify-post-effect.ps1 -Target x86_64-pc-windows-msvc -Output outputs/extension-samples
Set-Location outputs/extension-samples
New-Item -ItemType Directory personal | Out-Null
$env:MODULE_ENGINE_DIAGNOSTIC_USER_ROOT = (Resolve-Path personal).Path
~~~

The script builds the default Full Editor with fixture commands enabled, seals a clean source copy in `full/`, and prepares the two projects and prebuilt Player variants. Use a new output folder for each attempt, updating both paths in the commands. Setup runs the reference Vulkan checks, including a fixed animation frame comparison. The projects below are disposable copies. UI labels are shown as they appear in Editor.

## HLSL post effect

1. Open `.\full\ModuleEngine.exe .\milestone\demo\project.json`. Press **Play** to see the blue cube with package A. Stop. Copy `full/examples/modular-post-effect/passes/b/1.0.0/` (both `pass.json` and `effect.hlsl`) to `milestone/demo/assets/gpu/passes/b/1.0.0/`.
2. Switch to **Engine** and open **Windows → Composition → Engine Overview → Alternatives**. Click **Refresh** and **Open pass mf-effect**. Under **Post effect package** choose **b 1.0.0**. Full prepares the shader with DXC. Play. The cube turns pink as B cycles the color channels. The pass keeps its links and `gain` of 0.72.
3. Stop, **Save**, close and reopen the same project. Check **b 1.0.0** remains selected. Use **File → Export → Windows Player…** to export to a new folder and run its `Player.exe`. The compiled shader gives the same color. Export the Team copy described below while B is selected.
4. Disable B in Full by selecting **a 1.0.0** on the same pass. Save and reopen. The blue cube returns with the same `gain`. Export again to update Player.

## Rust pose provider

1. The sample source is `full/crates/animation-bone-sway/`. The existing static composition declares it in `full/crates/animation-composition/Cargo.toml` under `extensions`. The build above links it into Full and prepares the `animation-solvers` Player variant. The fixture places `wave.gltf` under `baseline/character/assets/models/`.
2. Open `.\full\ModuleEngine.exe .\baseline\character\project.json`. Stop, select **Wave** in **Hierarchy**, then open **Inspector → Animation**. Note the **glTF clip** motion. Choose **Solver → Bone sway**, **Bone → Right arm**, and **Amplitude (°)** 18. Play, then stop and increase it to 70. Play again. The same arm now swings farther.
3. Stop, save, close and reopen. Check the selected solver and 70° remain. Export and run a new Windows Player as above to see the sway there. Export the Team copy while **Bone sway** is selected.
4. Set **Solver → Off** and Play to see the rest pose. Stop and choose **glTF clip** to restore clip playback. Save, reopen and re-export. The glTF Player variant leaves out the optional Bone sway code.

## Team boundary

While each extension is active, export **File → Export → Team editor…** into a separate new folder. Run that folder's `ModuleEngine.exe` with its `project.json`. Play uses the saved effect or solver. Team freezes the pass binding and the solver choice. It can tune the exposed pose parameters while stopped and uses a prebuilt Player for the selected solver.
