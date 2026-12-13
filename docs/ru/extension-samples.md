# Два примера расширений

[English](../extension-samples.md) | [Русский](extension-samples.md) | [Документация](README.md)

## Подготовьте чистую поставку Full для Windows

Возьмите чистый Git checkout этой ревизии, PowerShell 7.5+, MSVC/Windows SDK, драйвер Vulkan и [закреплённые версии Rust, зависимостей Cargo и DXC](toolchain.md). Запустите команды из корня checkout. В `MODULE_ENGINE_DXC` укажите абсолютный путь к закреплённому `dxc.exe`, рядом с которым лежат `dxcompiler.dll` и `dxil.dll`.

~~~powershell
.\scripts\verify-post-effect.ps1 -Target x86_64-pc-windows-msvc -Output outputs/extension-samples
Set-Location outputs/extension-samples
New-Item -ItemType Directory personal | Out-Null
$env:MODULE_ENGINE_DIAGNOSTIC_USER_ROOT = (Resolve-Path personal).Path
~~~

Скрипт собирает обычную конфигурацию Full с командами подготовки сцен, фиксирует инвентарь исходников чистой копии в `full/` и готовит два проекта и предсобранные варианты Player. Для каждой попытки указывайте новый каталог вывода в обеих командах. При подготовке выполняются эталонные проверки Vulkan, в том числе сравнение с фиксированным кадром анимации. Проекты ниже предназначены для экспериментов. Названия элементов интерфейса приведены как в Editor.

## Постэффект HLSL

1. Откройте `.\full\ModuleEngine.exe .\milestone\demo\project.json`. Нажмите **Play**, чтобы увидеть синий куб с пакетом A. Нажмите **Stop**. Скопируйте `full/examples/modular-post-effect/passes/b/1.0.0/` (оба файла `pass.json` и `effect.hlsl`) в `milestone/demo/assets/gpu/passes/b/1.0.0/`.
2. В режиме **Engine** откройте **Windows → Composition → Engine Overview → Alternatives**. Нажмите **Refresh**, затем **Open pass mf-effect**. В **Post effect package** выберите **b 1.0.0**. Full подготовит шейдер через DXC. Нажмите **Play**. Куб станет розовым, потому что B циклически переставляет цветовые каналы. Связи прохода и `gain` 0.72 сохранятся.
3. Нажмите **Stop** и **Save**, закройте и снова откройте проект. Убедитесь, что выбран **b 1.0.0**. Через **File → Export → Windows Player…** экспортируйте в новый каталог и запустите его `Player.exe`. Скомпилированный шейдер даст тот же цвет. Экспортируйте описанную ниже копию Team, пока выбран B.
4. Чтобы отключить B, выберите **a 1.0.0** на том же проходе в Full. Сохраните и снова откройте проект. Куб снова синий с тем же `gain`. Повторите экспорт, чтобы обновить Player.

## Провайдер позы на Rust

1. Исходники образца лежат в `full/crates/animation-bone-sway/`. Готовая статическая композиция объявляет его в `full/crates/animation-composition/Cargo.toml` в Cargo feature `extensions`. Сборка выше включает его в Full и готовит вариант Player с `animation-solvers`. При подготовке сцены `wave.gltf` копируется в `baseline/character/assets/models/`.
2. Откройте `.\full\ModuleEngine.exe .\baseline\character\project.json`. Остановите Play, выберите **Wave** в **Hierarchy** и откройте **Inspector → Animation**. Посмотрите, как движется модель с **glTF clip**. Выберите **Solver → Bone sway**, **Bone → Right arm** и задайте **Amplitude (°)** 18. Запустите Play, остановите, увеличьте значение до 70 и запустите снова. Та же рука теперь качается сильнее.
3. Остановите Play, сохраните, закройте и снова откройте проект. Проверьте, что выбранный провайдер и 70° сохранились. Экспортируйте новый Windows Player и запустите его, чтобы увидеть то же движение. Экспортируйте копию Team, пока выбран **Bone sway**.
4. Выберите **Solver → Off** и нажмите **Play**, чтобы увидеть позу покоя. Остановите Play и выберите **glTF clip**, чтобы вернуть движение из клипа. Сохраните, снова откройте и экспортируйте проект. В этом варианте Player код Bone sway отсутствует.

## Граница Team

Пока очередное расширение активно, экспортируйте **File → Export → Team editor…** в отдельный новый каталог. Запустите из него `ModuleEngine.exe` с его `project.json`. В Play используется сохранённый эффект или провайдер. Team фиксирует привязку прохода и выбор провайдера позы, позволяет менять открытые параметры позы при остановленном Play и использует предсобранный Player для выбранного провайдера.
