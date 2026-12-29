# Маршруты проверок

[English](../verification.md) | [Русский](verification.md) | [Документация](README.md)

Реестр [scripts/verification.json](../../scripts/verification.json) и stdlib launcher
[scripts/verify.py](../../scripts/verify.py) выбирают существующие проверки. Они не
меняют Rust, Cargo profiles, продуктовые watchdogs или критерии производительности.
Новый маршрут не заменяет полную приёмку из исторических отчётов.

Проверки Rust P0 запускаются только через очередь: `rust-p0-sdk`, `rust-p0-journal`
и `rust-p0-control` явно исполняют новые ignored-тесты Editor в Release с
`rust-prototype-observation`. `rust-p0-team`, `rust-p0-stale` и `rust-p0-cancel`
исполняют существующие отрицательные контроли на том же executable. Проверенный
маршрут очереди `rust-p0-*` передаёт изолированные выходы, привязку к исходникам и
роль процесса; не запускайте эти профили напрямую на авторских данных. Отсутствие
возможности, пустой выбор тестов, иной бинарник или отказ журнала блокируют замеры.
См. [контракт P0](rust-prototype-p0.md).

[Диагностика редактора](editor-diagnostics.md) — отдельный ограниченный маршрут с
предоставленным обычным executable, сгенерированными fixtures и проверенными native
captures; он не собирает Editor.

Запустите `external-sdk-contracts` с автором `sdk`, чтобы собрать два независимых проекта Cargo на фиксированном SDK. Тесты потребителя проверяют правки компонента, недопустимые значения, ошибку записи с повтором, конкурирующую публикацию и обработку события клавиши в HUD Player. Перед запуском собранных приложений проверка скрывает исходники проектов и SDK. Проверяются изоляция и отказ при несовместимых пакетах. Для отдельной оконной проверки запустите `external-sdk-window` с теми же автором и коммитом. Проверьте цвет объекта в перенесённых пакетах A, B и A-data.

Задание `external-inspector-contracts` передаёт описание компонента через исполняемый файл Editor без открытия окна. Упаковщик игры проверяет полученную правку до подготовки нового пакета. Проверьте, что исполняемый файл игры остался прежним, изменилась только ожидаемая координата и несовместимый исходный проект отклонён. Задание не проверяет нативное окно Inspector. Ни одна из этих проверок не измеряет задержку показа или производительность. См. [контракт внешнего SDK](external-sdk.md#component-inspector).

`player-controls-contracts` проверяет обычный Player с одновременно установленными обработчиками G1, Puzzle и ARPG. В проверку входит отказ обработчикам при отсутствии владельца или при уже зарегистрированном интерфейсе. Нативное окно не открывается.

Для проверки поставки изменённого G1 запустите `g1-edited-package` с автором `async-saves`. Проверка создаёт новый проект Full, через API редактирования сетки ставит одну стену в клетке (1, 1) первого уровня First Seed, сохраняет, повторно открывает и экспортирует проект. Затем она проверяет стену в готовой игре, сравнивает оба режима сохранения и проходит в Player без окна все десять решений из каталога. Второй уровень после одного хода и завершённая кампания повторно открываются. Для замеров остаётся исходная сцена `async-save-package`. Управление, изображение и звук проверяются отдельно на чистой Windows.

<a id="запуск-и-окружение"></a>

## Запуск и окружение

Скриптам нужен Python версии 3.9.17 или новее с `tarfile.data_filter`. Они
используют стандартную библиотеку. В CPython 3.9.17 перенесли фильтр
распаковки, который используется при восстановлении DXC. Ранним патч-версиям
Python 3.10 и 3.11 тоже нужен этот бэкпорт. CI использует Python 3.12. [Список изменений CPython 3.9.17](https://docs.python.org/release/3.9.17/whatsnew/changelog.html#library)

Для профилей проверки также требуется настроенная нативная цепочка Rust/Cargo.
Launcher ничего не устанавливает, а Cargo вызывается
с `--offline --locked`. Проверку закреплённых инструментов выполняйте существующим
`scripts/bootstrap.ps1 -Json`; восстановление остаётся отдельной явной операцией.
В Linux подключите существующий `.tools/linux-x86_64/env.sh` и сверяйте условия в
[Linux guide](linux-support.md). Launcher наследует toolchain и normal loader
environment, включая законный DXC `LD_LIBRARY_PATH`; он не настраивает их заново.
Windows wrapper новых профилей также не подменяет `CARGO_HOME`: если готовый
offline registry находится в `.work/cargo-home`, до запуска задайте
`$env:CARGO_HOME = (Resolve-Path .work/cargo-home).Path`. Используйте фактический
установленный cache; отсутствие пакетов диагностируется Cargo, не исправляется
загрузкой или очисткой. Тесты, которые собирают воркеры Custom SDK или читают
исходники их офлайн-зависимостей, проверяют выбранный кеш Cargo один раз на
тестовый процесс. При отсутствии зависимостей каждый такой тест сообщает
причину и команду подготовки `cargo fetch --locked`. В CI зависимости
обязательны, и пропуск теста SDK из-за кеша проваливает проверку.

```powershell
$python = 'C:\path\to\python.exe'
.\verify.ps1 -List -Python $python
.\verify.ps1 -Profile contracts -Plan -Python $python
.\verify.ps1 -Profile quick -Python $python
```

`-Python` имеет приоритет над `MODULE_ENGINE_VERIFY_PYTHON`. Затем wrapper проверяет
доступный Python/py. WindowsApps aliases не запускаются; персональный путь Python
не хранится в репозитории. `-Plan`/`-List` не запускают Cargo/bootstrap и не создают
run-каталоги. При прямом запуске Python используется тот же CLI:

```sh
python3 scripts/verify.py --list
python3 scripts/verify.py --profile native --plan
./verify.sh --profile quick
```

`MODULE_ENGINE_VERIFY_PYTHON` может задавать interpreter и для shell wrapper.
У прямого `verify.py` профиль по умолчанию `quick`; **у старых wrappers без
аргументов остаётся прежний тяжёлый legacy suite**.

## Профили

| Профиль | Объём | Чего он не подтверждает |
| --- | --- | --- |
| `quick` | `cargo fmt --all -- --check`, все lib tests пакетов `module-engine-core` и `module-engine-project`. | Не workspace, Editor, Vulkan runtime, secondary Custom builds или ignored acceptance. Холодная компиляция всё равно может быть долгой. |
| `contracts` | Quick плюс [проверка доступа систем](module-execution.md) с `system-access-checks` в Core, ARPG, Rapier, Puzzle и тесте сторонней системы со старой регистрацией, выбор продуктов Cargo, сохранность Inspector и пользовательских операций, изоляция путей диагностики, [воспроизведение столкновений](physics-rapier.md#verify) G1/ARPG, [проверку слота AABB и Rapier](physics-rapier.md#axis-aligned-box-physics), микширование Kira и контракты трансформов и диалогов редактора. | Без графического вывода. Для устройства и рабочего стола есть отдельные проверки loopback и диалогов. |
| `perf-cpu` | Последовательные нативные Release-пробы времени R1.4, R1.9 и G1 с машиночитаемыми метриками. | Для вывода о регрессии используйте парное сравнение. Рабочий стол, GPU, звук и IO хранилища проверяются отдельно. |
| `perf-cpu-module-boundary` | Парный замер Release-исполнителя для JSON и типизированных данных на 8, 64 и 512 нейтральных узлах-счётчиках. | Исходный замер с проверкой эквивалентности. Отчёт показывает медиану и диапазон времени тика по сериям. |
| `perf-cpu-custom` | Проверки `perf-cpu` и замер 300 тиков Host через настоящий Custom Rust worker после прогрева. Среднее и p95 блокируют приёмку при регрессии. | Нужны нативный SDK и Host без графического вывода, с отключёнными сервисами. Для сравнения с базой, содержащей ту же пробу, используйте `scripts/perf_cpu.py --profile perf-cpu-custom`. |
| `script-runtime` | Регистрация и совместимость runtime, Custom Rust при разнесённых путях, откат представления и настроек, запечатанные права Team, открытие и повторное сохранение архивного проекта, повторный запуск Editor после Stop и Apply Rust. | Нужен нативный SDK, для соответствующих сценариев нужен Vulkan без окна. Два экземпляра меню используют отдельные worker, один исполняется через модуль с другим ID. |
| `module-parity` | Реплей столкновений G1 и ARPG и внеоконный паритет Host/Vulkan на Windows и Linux. Windows также проверяет закреплённый поток событий R1.5 и эталонные кадры Game и экспортированного Player. | Хеш реплея и эталонные кадры Windows привязаны к платформе. Рабочий стол и производительность проверяются отдельными маршрутами. |
| `clippy` | Строгий Clippy для всех целей и features workspace, затем для обычного исполняемого файла Editor в Release. Оба шага используют `-D warnings` и закреплённый нативный toolchain. | Без formatting, tests или runtime-проверок; не приёмка движка или поставки. |
| `feature-subsets` | Шесть сборок Editor/Player с одной игрой, три профиля Editor, восемь сочетаний сервисов Player без графического вывода и Player с glTF. Проверяет обычные зависимости и зависимости сборки, хеширует нативные EXE и читает установленные каталоги Editor. Создаёт и проверяет пустой проект через `authoring-min`. | Сборки, проверки каталогов и редактирование нейтрального проекта через CLI. Приёмка исполнения, GPU и аудиоустройств выполняется отдельно. |
| `render` | Импорт glTF, CPU-проверки графа и кеша, нативная компиляция DXC, offscreen Vulkan и добавление FXAA в редакторе. На Windows также фиксирует сцены постэффекта и персонажа и проверяет замену пакета и отдельный экспорт. | Действия в нативном редакторе проверяет [отдельный оконный маршрут](local-queue.md). Для рабочей поставки и производительности предусмотрена отдельная приёмка. |
| `native` | Пять явных ignored tests: Stop/reuse, slow-UI/hot-apply, native linker, cache context и Windows executable spellings. | Не desktop benchmark, screen latency, Full export или строгие 60 FPS. Windows-only test на Linux отмечается `skipped`, а не пройденным. |
| `native-tools` | Три native linker/cache/executable-spelling проверки из `native`, без GameUI и GPU. | Не полный `native`; на Linux Windows-only test отмечается `skipped`. Используется Windows CI. |
| `export-reproducibility` | Собирает два независимых Release Editor и дважды экспортирует одну активную Custom-сцену из отдельных каталогов исходников и сборки. | Только Windows. Сохраняет оба манифеста Player и сырые worker, оба бинарника Team Editor и свидетельства работы меню в автономном Player. |
| `package` | Две ignored проверки `game_package`: native target modes и concurrent immutable snapshots. Они собирают минимальные Cargo fixtures и исполняют их продукты. | **Не реальный Full/Team/Player game export, relocation или полная приёмка поставки.** Эти CLI-проверки остаются адресным/legacy маршрутом. |

Linux CI дополнительно запускает `native-window-acquire-recovery` в Xvfb с Mesa и слоем проверки Khronos. Тест прерывает запись после получения изображения swapchain, повторяет отрисовку после сброса fence без submit и проверяет закрытие окна после ошибки. На Windows эту проверку можно запустить отдельно при наличии рабочего стола Vulkan.

<a id="module-parity"></a>

Проверьте план командой `python scripts/verify.py --profile module-parity --plan`, затем запустите ту же команду без `--plan`. Для запланированной внеоконной проверки нужны Vulkan и DXC. Если требуемой возможности нет, профиль завершится с ошибкой. На Linux план явно пропускает реплей и экспорт Windows. Нативный Linux CI выполняет общие проверки столкновений и Host/Vulkan на Mesa.

[Проверка R1.5](../../scripts/verify-r15.ps1) сверяет `game-project.json`, обе ленты ввода и упорядоченные потоки событий с [записанными хешами](../../scripts/r15-replay-baseline.json). Она сохраняет ленты, журналы событий и результат проверки отката в `outputs/r15`. На Windows проверка поставки сверяет закреплённый кадр анимации и сравнивает PNG из Game и отдельно запущенного Player, включая выбранные реализации glTF и Bone sway. Эти материалы сохраняются в `outputs/verification`. [Очередь Windows](local-queue.md) сохраняет оба набора.

Профиль `clippy` явный и независимый: `contracts` по-прежнему проверяет formatting
ровно один раз; он не добавляет шагов в legacy suite. Сначала выполните
`python scripts/verify.py --profile clippy --plan`, затем
`python scripts/verify.py --profile clippy`. Планирование не запускает процессы
и оставляет `{native_host}` неразрешённым. Исполнение сверяет фактические release
и native host из `rustc -vV` с `toolchain-manifest.json` на Windows или
`scripts/linux-toolchain.json` на Linux до Cargo metadata; несовпадение — отказ.

`module-engine-vulkan` запрещает `clippy::undocumented_unsafe_blocks` для всех
целей сборки. То же правило действует в модулях нативного вывода, диалогов
Windows и ожиданий Host. Комментарии безопасности объясняют требования к
времени жизни, владению и синхронизации в месте вызова.

Команды проверок Editor и нативный захват входят в сборку с
`--features verification`. Launcher выбирает эту возможность для тестов
Editor, а обе legacy-обёртки включают её для своих команд Editor. Обычные
пакеты Editor собираются без неё. Отдельный маршрут нативных бенчмарков
S1–S5 по-прежнему включает `bench`.

Интеграционный тест `verification_cli` запускает настоящий Editor. CI
выполняет его с `verification` в наборе workspace и отдельно в обычной
Release-сборке. В первом случае `--self-check` должен записать успешный
отчёт проверки на CPU. Обычный Editor должен завершиться с сообщением о
требуемом feature и оставить каталог отчёта отсутствующим.

25 ноября 2026 года две Release-сборки Windows x64 на Rust 1.99.0 заняли
37 123 584 байта со стандартными features и 38 485 504 байта с
`verification`. Разница — 1 361 920 байт (3,54% от сборки с feature).
У обеих один дайджест рабочего снимка исходников
`ec5bc2b26b2a8e620d4bc684e75c7a2ac1641dd3dd75e13fbd200fd895f530ec`.

Проверки выполняются последовательно. Для Rust tests launcher сначала получает
`cargo metadata`, затем `cargo test --no-run --message-format=json` для выбранного
package/target. `contracts` использует обычную test-сборку; `native` и `package` -
release. Фактический native host задаётся явно через `--target`; чужой явный
`CARGO_BUILD_TARGET` отклоняется. Target directory берётся из Cargo metadata,
не собирается предположением `target/debug` или `target/release`.

Прямой test executable выбирается по package ID, canonical manifest, target
name/kind и `profile.test=true`. Нужны успешный Cargo process, ровно один
`build-finished.success=true`, один distinct executable, существующий native
PE/ELF внутри target directory. `fresh=true` допустим. Путь и SHA записываются;
подмена файла между шагами отклоняется.

Test binary запускается **напрямую в normal loader environment**, а не через
`cargo test` или `cargo run`. Для exact tests сначала требуется единственный
результат `--list --ignored --exact <name>`; ноль тестов никогда не считается
успехом. После выполнения сверяется libtest summary с найденным набором. Это
сохраняет важное условие Stop/reuse из [предыдущей проверки loader](archive/postfix-p2-fixes-20261016.md).

<a id="vulkan-dxc-capabilities"></a>

## Возможности Vulkan и DXC

Профиль `render` проверяет контракты зависимостей шейдеров и графа на CPU,
компилирует HLSL в тестах с DXC и выполняет Vulkan-тесты на совместимом
устройстве Vulkan 1.3. Адаптер должен поддерживать dynamic rendering и очередь
graphics+compute. Для offscreen-проверок подходит и программное устройство Vulkan.
Тестам, которые сами готовят запечатанные шейдеры Player, нужен DXC на этапе
подготовки. Тест отката выделений требует Vulkan и DXC для повторного рендера.
Для тестов компиляции и
отражения шейдеров достаточно DXC. Обоим сценариям GameUI профиля `native`
нужны Vulkan и DXC. Проверки линкера, контекста кеша и имён Windows EXE
выполняются независимо.

Предварительная проверка использует нативную инициализацию рендерера, его
фактический поиск компилятора и `--version`. При отсутствии возможности
пишутся имя теста и причина. Если пропущены все тесты шага, его статус —
`skipped`. В смешанном шаге `test_skips` содержит пропуски, а `passed_count`
считает выполненные успешные тесты. Некорректно настроенный компилятор,
отклонение шейдера, ошибка Vulkan API после успешной предварительной проверки,
сбой libtest и ошибки валидации приводят к отказу. Флаг `--require-capabilities`
(`-RequireCapabilities` в PowerShell) делает пропуск по возможности ошибкой.
Linux CI использует его для offscreen-маршрута. Пропуски по платформе сохраняют
прежнее поведение. При последовательной проверке Editor дожидается завершения
своих фоновых задач и освобождения ресурсов GPU до проверки итогов валидации.
Счётчик ошибок валидации общий для процесса. При параллельном запуске GPU-тестов
ошибка может быть отнесена к соседнему тесту. Локальные Linux-прогоны выполнены
на Mesa в WSL. Нативный Linux-раннер проверяется в CI pull request.

Вызов wrappers без аргументов по-прежнему выполняет legacy suite.
Windows-маршрут вызывает `cargo.exe` напрямую и передаёт разделитель аргументов
`--` в Clippy и `cargo run`. Оба скрипта выводят пропуски в консоль, в том числе
для зависимых CLI-проверок Windows. CPU-проверки
продолжают работу. Опциональному оконному бенчмарку Windows нужны его реальные
возможности окружения. Восстановление инструментов остаётся явной операцией.

<a id="isolated-source-fixtures"></a>

## Изолированные установки исходников в тестах

Тесты workflow и персональных раскладок создают собственную временную установку
исходников, копируют реальные файлы из обязательного native inventory и записывают
manifest через `write_full_manifest`. Обычное определение distribution и binding
проекта должны выбрать эту установку и разрешить Full authoring до запуска сценария.
Проект workflow и его установка Engine находятся в соседних каталогах, поэтому
Save As копирует только проект. Каталог удаляет создавший его тест.

Эти тесты файловых команд не компилируют игру или Custom worker. Native и package
проверки продолжают использовать свои реальные исходники и toolchain-контексты.
Тесты не обновляют metadata пакета в checkout; устаревший или неполный inventory
по-прежнему отклоняется production-проверкой исходников. Так посторонняя metadata
checkout не скрывает проверки Save As, истории, Recent и персональных настроек в CI.

## Время сборки и тестов

[Производительность сборки/проверок](build-verification-performance.md) разделяет Cargo
compile/link, прямые тесты и затраты launcher/observer. Локальные target-cold/repeat
отчёты не доказывают hosted cache выигрыш или cold-start Editor.

## CI

На каждой ОС workspace, Release Editor, Clippy, contracts, минимальный Player и подмножества features выполняются отдельными заданиями. Выбранные задания native и package также запускаются параллельно; обязательная проверка сверяет результаты всех заданий с планом.

[GitHub Actions и обязательный check](ci.md) выполняют отдельные планы/проверки `contracts` и `clippy` на Windows и
Linux при изменениях исходников, включая маршруты native/package. PR только с документацией проходят проверки ссылок и дорожной карты. Перед offline
проверками CI явно восстанавливает pinned Rust с `rustfmt`/`clippy` и locked dependencies. Для
обязательности merge требуется применённое правило ветки; наличие YAML не является
доказательством первого успешного hosted запуска или настроенной защиты.

Проверка `mf17-jobs-access` выполняется с `system-access-checks`.
Она проверяет, что тик отклоняется и откатывается, когда задача пытается
выполнить запись в живой компонент ECS, разрешённую самой системе.

## Проверки свойств Inspector

Три `game_ui::tests::inspector_generated_*` в
[game_ui.rs](../../crates/editor/src/game_ui.rs) входят в `contracts` как отдельные
exact tests. Это конечная воспроизводимая матрица без новой зависимости:
шесть ключей (`literal.key`, `0`, пустой, `/~`, `a/b`, `a~b`) и восемь payload
(null, bool, число, строка, пустые object/array, вложенный object и mixed array).

- 48 случаев проверяют, что Apply без редактирования сохраняет authored документ
  и не переименовывает существующий local opaque member после save/reopen.
- 48 случаев проверяют отсутствие local delta для унаследованных данных и
  получение будущих изменений prefab/defaulted fields после save/reopen.
- Три положительных контроля проверяют настоящий registered edit, сохранение
  существующего override и намеренную локальную правку opaque aggregate.

Используются настоящий egui Apply, production save/read и проверка контрактов
документа. Ожидания — исходный authored документ и явно заданные последующие
значения; тесты не воспроизводят алгоритм flatten/merge/ownership. Проверка
`get(key)` различает присутствующий null и отсутствующий member; inactive unknown
payload и соседний namespace `foo.bar` должны сохраниться. Положительный edit
контроль не позволяет принять бездействующий Apply за успешную проверку.

Матрица не является случайным fuzzing и не доказывает все возможные JSON или
операции Assets. При новом дефекте добавляйте его минимальный случай и расширяйте
соответствующее свойство, сохраняя существующие проверки typed references/defaults.

## Сохранность Save As и файловой истории

Три exact tests `app::editor_workflow::workflow_tests::preservation_*` в
[editor_workflow.rs](../../crates/editor/src/editor_workflow.rs) используют настоящие
команды, worker, save/read и файловую историю. Матрица конечная, без fuzzing и
новых зависимостей:

- 18 случаев: шесть точных ключей/значений и бинарных payload через Cancel,
  занятый ресурс назначения и успешный Save As. Проверяются исходные байты,
  dirty JSON, Play/history/Recent, opaque payload, stable asset ID и Engine binding.
- Четыре случая Rename/Delete × Undo/Redo: отказ публикации JSON обязан откатить
  файлы и сохранить историю. Единственный допустимый staged recovery JSON
  сверяется с кандидатом; повтор после восстановления пути обязан пройти.
- Шесть случаев ветвления истории: Rename → Undo → Delete не позволяет вернуть
  отброшенную ветку через Redo. Сохраняются стабильные ID, unknown/null payload,
  бинарные байты, соседний ресурс и исходный binding.

Ожидания — оригинальный документ, сохранённые bytes/hash и strict reopen,
а не повторение алгоритма rollback. Успешный Save As служит положительным контролем.
Четыре существующих `workflow_tests::save_as_*` также входят в `contracts`:
picker error, same-path publication failure, copy и invalid JSON.

Это не crash/power-loss recovery, все возможные I/O отказы или GUI dialogs.
Конфликт ресурса проверяет отказ до публикации, не откат её частичного завершения.
Реальный отказ записи отдельно проверяется в Undo/Redo. На WSL/DrvFS Full fixtures
медленнее; потолок двух больших матриц — 300 секунд, без изменения product watchdogs.

## Выбор по изменению

| Что меняется | Начальный маршрут | Дополнительное доказательство |
| --- | --- | --- |
| Только нейтральный Core или Project data/history | `quick` | Адресная регрессия изменённого контракта. |
| Inspector, schemas/defaults, prefab, authored JSON | `contracts` | Для нового UI-поведения — его отдельный сценарий; четыре прежние регрессии не проверяют все окна. |
| Save As, Assets и файловая Undo/Redo history | `contracts` | Адресный сценарий нового отказа; bounded матрицы не заменяют остальные export/authoring контракты. |
| Custom compiler, toolchain, store, lifecycle/slow ticks | `contracts`, затем `native` | Измерения без конкурирующих native/GPU/build операций; desktop/cold-start проверяются отдельно при изменении этих требований. |
| Выбор Cargo products или Player packaging | `contracts`, затем `package` | Для изменённого export/delivery — отдельная Full/Team/Player приёмка реальной игры. |

Это начальный набор, а не разрешение пропустить проверку нового поведения. Для
исправления сначала воспроизведите ошибку; после правки повторите его сценарий
и затронутые контракты. Повторять весь legacy suite после документационной правки
или успешного малого тестового изменения без нового основания не требуется.

## Инвентаризация тестов ignored

Для каждого теста с `#[ignore]` в реестре указаны назначение и профиль либо
условия ручного запуска. [Реестр проверок](../../scripts/verification.json).

- [Контрольные сценарии прототипов Rust](rust-prototypes.md) запускаются в очереди Windows по маршруту `rust-prototype-routes`. Он выполняет интеграционный тест Player с пометкой `ignore` на изолированных профилях и сверяет оба повтора. По умолчанию проверка отключена.
- `runtime_delivery::tests::emit_stage4_software_inactive_vulkan_fixture` - только
  подготовка fixture; требует нового абсолютного `MODULE_ENGINE_STAGE4_FIXTURE_PATH`.
- `compat_tests::audit_slow_custom_catchup_wall_time` - историческая диагностика;
  не gate нового поведения или производительности.
- `app::panes::tests::g1_team_registered_palette_pointer_apply_history_save_preserves_frozen_execution`
  требует настоящей экспортированной Team-поставки в `MODULE_ENGINE_TEST_TEAM_ROOT`.
- Нативная проверка Kira loopback в `module-engine-host-services` требует
  feature `audio` и тихого выхода с проверенным монитором. Она проигрывает
  привязанные сигналы WAV, OGG, MP3 и FLAC через штатный бэкенд и сравнивает
  16 замеров прогретого выхода с пределом 50 мс. В [очереди](local-queue.md)
  есть именованные маршруты для выхода WASAPI по умолчанию и виртуального выхода WSLg.
- `tests::diagnostic_long_attempt_and_idle_cpu_cost` в `module-engine-g1` выполняется
  через явный [профиль `perf-cpu`](#perf-cpu) на стенде без конкурирующей нагрузки.
- `tests::diagnostic_loaded_history` запускается отдельно через задание очереди
  `g1-idle-history`. Для проверки в Release по точному имени задаётся история
  из 10, 1 000 и 10 000 ходов. Раздельно измеряются симуляция и время до первого
  снимка состояния, без рендера и дисковой службы. Эти наблюдения не смешивают
  с парными результатами `perf-cpu`.
- Две [сквозные проверки R1.2](ecs-world.md#r12-verification) запускаются
  последовательно из checkout с полными исходниками. Они компилируют Rust-воркеры
  для повторного сохранения мигрированной игры и экспорта самостоятельного Player.
- Ручной интеграционный тест R7.1 на Vulkan проверяет проигрывание в GameHost
  и статический импорт с закреплёнными внешними GLB Khronos и новым каталогом
  свидетельств. [Процедура проверки R7.1](content.md#gltf-animation).

Эти шесть проверок G1 сохраняют отдельные результаты выполнения и границы в
[отчёте о поставке G1](archive/g1-delivery-20261027.md) и
[продолжении проверки](archive/g1-verification-20261101.md).
Текущий способ запуска указан в реестре для каждой проверки.

- [Две проверки R6.1](physics-rapier.md#verify) компилируют воркеры Custom и
  измеряют полный шаг Rapier. Запускайте их отдельно без конкурирующих
  сборок. Бюджет S2 проверяется в Release.

Registry не даёт произвольного `--step`, который незаметно включал бы emitter.
Для каждого нового теста с `#[ignore]` укажите назначение и выберите профиль или явное исключение из профилей.

<a id="native-pickers"></a>

### Проверки нативных диалогов и трансформов

`r64-scene-transforms` запускает набор проверок геометрии и жестов Editor. В него входят малые и вырожденные родительские трансформы, отражение, сдвиг осей и оба полюса gimbal lock. Тесты Core проверяют представление row-major и порядок вращений XYZ. `r64-dialog-paths` проверяет пути Unicode, отсутствующие папки, точный путь Save As и отмену без открытия окон.

Проверка на рабочем столе открывает штатные диалоги Open, Save As, выбора папки и Import. По подсказкам в логе выберите временные файлы и папку. В Save As проверяются новое имя, отказ от замены существующего файла и согласие на замену. Последний Open нужно отменить. Сценарий сверяет байты фикстуры и текущую папку процесса. В Linux заранее подготовьте диалог XDG Desktop Portal или Zenity. На общем стенде используйте маршрут `native-dialogs` для Windows или `native-dialogs-wslg` для Linux.

```sh
cargo test --locked -p module-engine-editor --features verification --bin module-engine-editor native_dialogs::tests::native_dialogs_choose_and_cancel -- --exact --ignored --nocapture --test-threads=1
```

## Сохранность, сериализация и результат

Каждый запуск создаёт новый `outputs/verification/<UTC-time>-<nonce>/` с
`result.json` и отдельными stdout/stderr logs каждой команды. Launcher-owned
TEMP/TMP/TMPDIR указывают на уникальный короткий `.work/v/<run-token>` только в дочернем
окружении. Существующие tests могут создавать собственные изолированные fixtures
в `.work/test-temp` и использовать caches согласно своему контракту. Короткий TEMP
уменьшает вложенные MSVC object paths; resolved путь обязан оставаться в checkout,
фактический `temporary_directory` записывается в отчёт. `--output-root` допускается только внутри `outputs`
этого checkout; существующие отчёты не перезаписываются.

Один OS file lock `work/verification/launcher.lock` сериализует все исполнения
нового launcher в этом checkout: в том числе shared GPU/native setup и
конкурирующие build steps. При занятом lock второй запуск завершается с явной
ошибкой. Lock освобождается ОС при закрытии процесса; stale-файл удалять не нужно.
Этот lock **не блокирует legacy wrappers, внешние программы или вручную запущенный
Cargo**. Native/GPU/timing сценарии по-прежнему запускайте без таких конкурентов.

Перед и после шагов проверяется inventory корневых JSON, `assets`, `game-assets`,
`.user`, `.history`, `.asset-history`, `.asset-trash`. Новые/изменённые/удалённые
защищённые файлы означают failure. Launcher не делает reset, очистку или
автоматический restore пользователя. Это контроль изменения, не filesystem
sandbox; внешние связанные ресурсы за пределами этих каталогов им не защищаются.
Сами выбранные tests используют собственные fixtures, не авторский game JSON.

Report фиксирует UTC timestamps, profile/scope, SHA реестра/launcher/wrappers, доступный HEAD и
digest tracked dirty diff, native host/toolchain, команды/cwd/exit codes/timeouts,
логи, выбранные executable paths/SHA и test names. Если Git недоступен, записывается
ошибка snapshot; untracked source не входит в dirty diff digest. Защищённый author
inventory фиксируется отдельно. Это не новая сертификация published EXE.

Статусы `passed`, `failed`, `skipped`, `not_run` различаются. После ошибки следующие
шаги не выполняются; platform skip содержит причину. Ошибка preflight оставляет
шаги `not_run`. Ненулевой exit или отсутствующая программа не могут унаследовать
успех прежнего процесса. На timeout завершается только запущенное launcher дерево
процесса; результат cleanup записывается. Windows использует `taskkill /PID /T`,
Linux - собственную process group; это не управление посторонними процессами.
`--timeout <seconds>` - явный предел каждой команды, включая компиляцию; он не
меняет watchdog внутри продукта. По умолчанию build timeout 1200 секунд, test
timeouts указаны в реестре.

<a id="perf-cpu"></a>

### Производительность CPU без графического вывода

`perf-cpu` запускает существующие точные нативные Release-тесты R1.4
с фиксированным тиком и шагом Host, R1.9 с обновлениями движения S3 и
G1 с 1 000 ходами и 300 тиками простоя. Тест печатает по одной строке
`MODULEENGINE_PERF\t<шаг>\t<метрика>\t<значение>` на измерение.
Реестр задаёт полный перечень и роль каждой метрики в парном сравнении.
Launcher отклоняет пропуски, дубли, неизвестные, неположительные и
неконечные значения. Метрики записываются в `steps[].metrics`
в `result.json`. Штатная сводка выводит их в читаемом виде.

```powershell
./verify.ps1 -Profile perf-cpu -Plan
./verify.ps1 -Profile perf-cpu
```

```sh
./verify.sh --profile perf-cpu --plan
./verify.sh --profile perf-cpu
python scripts/perf_cpu.py --same-build --output outputs/perf-cpu/aa
python scripts/perf_cpu.py --compare <baseline-sha> --output outputs/perf-cpu/ab
```

Один запуск профиля фиксирует время. Для оценки изменения сравните
результаты на стенде без конкурирующей нагрузки. A/A использует один
набор тестовых EXE и требует `same` для каждой блокирующей метрики.
A/B собирает Release с отдельными каталогами для двух сторон, прогревает
обе и чередует пять пар. По [правилу парного сравнения](bench.md#not-worse)
допуск равен максимуму из 5% и удвоенного размаха базы, делённого
на её медиану. При пограничном блокирующем результате выполняется
ещё одна серия из пяти пар, начиная с кандидата. Отдельные операции
R1.9 служат диагностикой. Среднее и p95 целых сценариев и G1 блокируют
приёмку. Сравнение сохраняет `comparison.md`, `comparison.json`,
результаты каждого запуска, исходные логи, дайджесты исходников и
инструментов и точные тестовые EXE. Тесты работают без звукового устройства.

По умолчанию A/B использует отдельный checkout базы и текущий checkout
кандидата. `--candidate <sha>` выбирает зафиксированного кандидата
в отдельном каталоге. Для двух совпадающих версий проб до введения профиля
`--instrument-from <sha>` применяет к обеим временным копиям одну и ту же
правку вывода метрик из checkout с инструментарием. Маршрут сверяет
исходные файлы проб с указанным SHA и записывает патч, инвентари
измеренных исходников и SHA инструментария отдельно от двух runtime-коммитов.
Маршруты MF-3b зафиксированы в [локальной очереди Windows](local-queue.md).

<a id="perf-cpu-module-boundary"></a>

### Передача данных между модулями

На Windows запустите `./verify.ps1 -Profile perf-cpu-module-boundary`,
на Linux — `./verify.sh --profile perf-cpu-module-boundary`. На общем
Windows-стенде подайте `perf-cpu-module-boundary` через локальную очередь.

Оба маршрута выполняют один и тот же упорядоченный граф через
`SystemExecutor` и `dyn ExecutableSystem`. В графе 8, 64 или 512
узлов-счётчиков. Каждый узел увеличивает все восемь полей одного общего
набора счётчиков фиксированного размера. JSON-маршрут декодирует и публикует
переносимый конверт на каждом узле. Типизированный маршрут использует
`register_tick_data`, декодирует данные один раз в начале тика и публикует
один раз в конце. Тест сверяет ожидаемые значения счётчиков после прогрева
и каждой измеренной пары и сравнивает опубликованные переносимые данные.

В каждом маршруте выполняется 64 тика прогрева. Затем идут десять пар с
чередованием очередности маршрутов. В каждой серии суммарное время 128
полных тиков исполнителя делится на 128. В отчёте указаны медиана, минимум
и максимум средних по сериям в микросекундах на тик. Исходные серии
остаются в журнале теста. Замер включает создание контрольного состояния,
планирование, динамический вызов и публикацию. Мир пустой, без игровой
логики, рендера, звука и воркеров. Значения относятся к указанным данным,
графу и стенду. Отдельный профиль сохраняет действующие CPU-критерии.

<a id="mf-02-baseline"></a>

#### Исходный замер MF-0.2

Задание Pueue №311 измерило коммит `d39711eb91ad44273a3e7eefc4f3056a10de356e`
с дайджестом исходников `e5e3a7ac71efbdb5b05bc7654d2bd7d918eda8b8b5ded947eba4ed9564250145`.
На стенде были Windows, сборка 26300, Ryzen 9 3900X (12 ядер, 24 логических
процессора), план питания AMD Ryzen Balanced и Rust 1.99.0 Release для
`x86_64-pc-windows-msvc`. Команда запуска —
`python -B scripts/verify.py --profile perf-cpu-module-boundary --output-root outputs/verification/module-boundary`.
SHA‑256 тестового EXE —
`a0d8d1750dbfac99733106c8d8c2c9c4d5f09b24a99416e6663f1c5f656d05d2`.

| Узлы | JSON, медиана [мин.–макс.], мкс/тик | Типизированные данные, медиана [мин.–макс.], мкс/тик | Отношение медиан к JSON |
| ---: | ---: | ---: | ---: |
| 8 | 3.784 [3.659–4.376] | 16.925 [16.443–17.792] | 4.47 |
| 64 | 24.218 [23.830–25.352] | 29.251 [28.444–30.034] | 1.21 |
| 512 | 191.181 [186.538–202.297] | 131.501 [129.097–135.645] | 0.69 |

Первый успешный прогон, Pueue №310 на `4044af643112f56d0733ef0a89fd512f40162058`,
дал тот же порядок на каждой нагрузке. Типизированный маршрут занял больше
времени на 8 и 64 узлах и меньше на 512. В измерение входят транзакция
исполнителя и преобразования данных на её границах. Исходные серии,
штатный отчёт, параметры стенда и точный EXE сохранены вместе с отчётом Pueue.

## Legacy и performance

`verify.ps1` и `verify.sh` без аргументов сохраняют прежний набор проверок и
проверяют Python до тестов. В `verify.ps1 -NativeBenchmarks` та же проверка
выполняется через bootstrap. Обычный release Editor выбирается из CargoJSON с проверкой
identity/unique successful product и native PE вместо ручного пути.

Старый флаг `-NativeBenchmarks` запускает
весь прежний suite, затем native Editor/Player benchmarks на выбранном legacy
проекте; его исторические outputs повторно используются. Этот legacy маршрут не
получает новые author-file guards, timestamp reports и lock автоматически. Editor
benchmark требует isolated Full: при создании Editor возможна запись Recent.
Для строгой приёмки используйте отдельный проверенный Full package/окружение и
адресные normal executable команды из соответствующего отчёта; не запускайте
legacy benchmark на единственном авторском проекте.

Один exit 0 legacy script не подтверждает Player `target_met=true`: нужно читать
`native-frame-report.json`. Сохраняются различия functional completion,
`measurements_valid`, cold/prewarmed, hardware/software Vulkan и strict cadence.
Новые native/package profiles также не закрывают открытые цели из
[current-status](current-status.md).

## Проверка launcher без Cargo и GPU

```powershell
& $python -B -m unittest discover -s scripts -p test_verify.py -v
```

Fixtures создаются только в `work/verification-tests`. Тесты используют synthetic
CargoJSON/PE/ELF, mocked test processes и собственные короткие Python children
для exit/timeout; Rust/Cargo/native engine не запускаются. Они проверяют profile
isolation, текущий реестр пропускаемых тестов, OS skip, selector failures, zero-test
rejection, normal environment, lock, отчёт отказа и сохранность author files.
Это unit проверка launcher; реальные профили должны проходить отдельно на
целевом Windows/Linux окружении и текущем source snapshot.

## Проверка внедрения 16 октября 2026

Работа выполнена поверх `c64bc34ffd28419cfd851838c16a2a48c9c2fcf8` с сохранением
исходных пользовательских изменений. Этапы проверялись последовательно:

| Проверка | Результат |
| --- | --- |
| Контекст проекта | Уточнены актуальные контракты и открытые цели; проверены ссылки и UTF-8/LF. |
| Launcher и wrappers | 18 Python unit tests; отдельные dispatch/legacy/shell fixtures и 20 mocked CargoJSON/PE cases. |
| Windows, этап маршрута | `quick`, `contracts`, `native` (5 tests), `package` (2 tests) прошли. |
| Linux Ubuntu/WSL, этап маршрута | `quick` прошёл: 102 Core + 59 Project tests. |
| Windows после новых свойств | `contracts` прошёл: 102 Core + 60 Project + 9 Cargo + 7 Inspector = 178 tests. Три Inspector tests исполнили 99 новых сценариев. |
| Linux после новых свойств | `contracts` прошёл: 102 Core + 59 Project + 10 Cargo + 7 Inspector = 178 tests, включая ту же матрицу. Набор platform-specific tests отличается от Windows. |
| Чувствительность к дефекту | Временный возврат dot-path записи вместо точного member дал ожидаемый отказ на `key-0-null`; production-код восстановлен побайтно, затем Windows/Linux contracts прошли. |
| Пользовательская работа | Все 11 исходно защищённых файлов сохранили SHA-256, включая `game-project-v4.json`, служебные данные и четыре прежних EXE. |

Команды, фактические test executable/SHA и логи лежат в отдельных
`outputs/verification/<run-id>/result.json`; индексы прогонов и контрольные суммы
собраны в результатах внедрения (`outputs/development-rollout-20261016/acceptance.json`, локальный артефакт, в репозитории не хранится).
Rust diff этого этапа добавляет только тесты; Cargo dependencies не менялись.

Первый ручной Windows baseline без настройки TEMP получил отказы доступа;
повтор с локальным TEMP прошёл. Новые профили используют собственный TEMP.
Git Bash mock harness также повторён вне ограниченной песочницы после отказа
MSYS создать служебный объект. Это сохранённые отказы окружения, а не замолчанные
успехи. В WSL файловые tests на `/mnt/e` заметно медленнее native filesystem;
их время не является измерением движка.

Полные legacy suites без аргументов, desktop/performance benchmarks и реальная
Full/Team/Player delivery acceptance в этом внедрении не повторялись. Linux
`native`/`package` не прогонялись новым launcher. Открытые cold-start/60 FPS и
аппаратные Linux цели не закрыты этими проверками.

## Диагностика задержек Custom worker

Проверка жизненного цикла различает лимит 150 мс обмена Custom и внешнее ожидание снимка. Только в проверках повторной передачи сохранённого ввода latched fault ожидаемой или более новой эпохи сразу возвращает исходную ошибку и контекст подтверждений: дальнейшая симуляция не может подтвердить ввод. Ошибка старой эпохи не отклоняет ожидаемый явный restart. Выполненный predicate по-прежнему имеет приоритет, включая проверки ожидаемого fault. Эта диагностика теста не меняет лимит worker и не устанавливает причину неожиданного timeout.

Существующая фикстура fault-latch с задержкой 240 мс также проверяет немедленную диагностику на реальной latched fault: исходная ошибка и контекст подтверждений сохранены, внешнее ожидание не исчерпывается. Эта же фикстура сохраняет проверки ожидаемого fault и явного restart. Это не исследование и не исправление первоначального timeout 150 мс.
