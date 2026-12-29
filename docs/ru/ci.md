# CI ModuleEngine

[English](../ci.md) | [Русский](ci.md) | [Документация](README.md)

Обычные PR запускают тесты workspace, минимальную конфигурацию Player, проверку
командной строки обычного Release Editor, сборки подмножеств features и отдельные проверки
`contracts` и `clippy` на Windows и Linux.
Изменение исполняемых исходников добавляет проверки native и package.
Изменения документации, `site/` и узкие правки политики CI могут пропускать матрицу сборки. `CI required`
успешен после планирования и всех обязательных заданий выбранного маршрута.
Производительность, диалоги рабочего стола, аппаратный GPU и полная поставка
Full/Team/Player находятся за пределами этого CI.

## Что выполняется

[Workflow](../../.github/workflows/ci.yml) запускается для всех PR, push в `main`, merge queue
и вручную; workflow-level path filters отсутствуют. [ci_plan.py](../../scripts/ci_plan.py)
читает Git diff, включая удалённые файлы и обе стороны переименований, и выбирает маршрут по
[.github/ci-routes.json](../../.github/ci-routes.json): одна папка — один маршрут, действует первое
подходящее правило, а путь без правила запускает полную матрицу. Маршруты:

| Маршрут | Пути | Что запускается |
| --- | --- | --- |
| `docs` | `docs/**/*.md`, корневые `AGENTS.md` и README, README в crate или примере | Только проверки документации и сайта |
| `site` | `site/**` (генератор карты и сайта, шаблоны и тесты) | Только проверки документации и сайта |
| `policy` | Правки существующих `scripts/ci_plan.py` или `scripts/test_ci.py` с проверенными хешами пакета и возможными изменениями `docs` или `site` | Тесты политики CI на Python при планировании, а также проверки документации и сайта |
| `full` | всё остальное: `crates/`, `assets/`, `examples/`, `scripts/`, `tools/`, `.github/`, корневые манифесты, не-Markdown файлы в `docs/` | Полная матрица ниже и задание документации |

Лёгкие маршруты допускают сопутствующее обновление `.module-engine-package.json` только для
хешей SHA-256 в `sdk_files` или в `backend_files` пакета Full. Каждый обновлённый хеш должен
относиться к обычному файлу, изменённому в том же лёгком diff, и совпадать с SHA-256 байтов
нового Git-объекта. При правке файла можно исправить устаревший хеш базы.
В `backend_files` пакета Full разрешено также добавлять и удалять пути поставляемых Markdown-файлов
маршрута docs. Добавленный хеш сверяется с новым объектом Git, удалённый — со старым. При переносе
проверяются оба пути, в том числе при одновременном изменении текста. Пропуск изменения в описи,
посторонний ключ, изменение состава SDK или других параметров поставки, исполняемый файл либо
символическая ссылка включают полную матрицу. Она также запускается для отдельной правки манифеста
и смешанных изменений с кодом движка.

PR, merge group и push в `main` применяют одно правило к diff относительно базы события, поэтому merge
group и push — это объединение своих изменений: один файл кода где угодно выбирает полную матрицу. Её же
выбирают пустой diff, нерегулярный или исполняемый файл, первый push и ручной запуск. Ошибка определения
diff завершает планирование ошибкой. Шаг планирования печатает в сводке прогона выбранный маршрут и файлы,
которые его определили. `scripts/test_ci.py` требует, чтобы каждый отслеживаемый файл подходил под правило,
поэтому новую папку нужно добавить в файл маршрутов; не коммитьте `outputs/` и `work/`, они в игноре.

`Documentation and site checks` — короткое задание на Linux, которое запускается на любом маршруте.
Оно запускает тесты генератора и модели Node из `site/`,
проверку [согласованности карт EN/RU](roadmap-map.md) и сборку обеих страниц.
Отдельный workflow Roadmap map сохраняет проверку Chromium и публикацию в Pages.

На каждом маршруте планирование запускает [check_doc_links.py](../../scripts/check_doc_links.py).
Относительные пути документации должны существовать в дереве коммита Git.
Проверка отклоняет абсолютные локальные пути и ссылки в `outputs/` или `work/`.
Компактные свидетельства храните в Git, как [свидетельства R2.4](evidence/r24/README.md).

Обновление PR отменяет устаревший активный прогон и вытесняет ожидающий прогон
в группе этого PR. У каждого push в `main`, события merge queue и ручного
запуска своя группа по ID прогона. Второе слияние может запустить проверку до
окончания первой и не может отменить или вытеснить её.

Маршрут `full` проходит матрицу обеих ОС с проверками native и package.

| Runner | Обычная матрица | При изменении исходников |
| --- | --- | --- |
| `windows-2025` | Workspace, минимальный Player, Python unit checks, [проверка лицензий](licensing.md#third-party-code), `contracts`, `clippy`, подмножества features | `native-tools` и `package` |
| `ubuntu-24.04` | Workspace на Mesa lavapipe с закреплённым DXC, точечная проверка без DXC, минимальный Player, Python unit checks, [проверка лицензий](licensing.md#third-party-code), `contracts`, `clippy`, подмножества features | `native` на Mesa lavapipe и `package` |

Каждое задание Rust загружает закреплённые зависимости. Задание workspace
выполняет обычные тесты через закреплённый cargo-nextest, а doc-тесты через Cargo.
Результаты JUnit и doc-тестов объединяются по пакетам с указанием причин
пропуска тестов из-за отсутствующей возможности. Сбой обычного теста или отсутствие кеша
Custom SDK проваливает задание. На Linux тесты миграции и восстановления Vulkan
после сбоя выделения, а также сценарии редактора для первой подготовки Scene и
восстановления и применения Rust-кода при скрытой Game должны пройти в workspace
без пропуска. Тест Scene использует нативный рендерер без компиляции игровой
логики. В тесте Rust у каждого из трёх запросов компиляции свой дедлайн. Перед
этим точечная проверка Vulkan выполняется на Mesa без DXC и требует ровно один
тест с явной причиной пропуска из-за отсутствия DXC.

Минимальный Player собирается и тестируется отдельными вызовами Cargo с
`-p module-engine-player --no-default-features`. В графе обычных зависимостей и
зависимостей сборки нет игровых пакетов и Vulkan. Two Arenas используется в
тестовой fixture Player вне этого графа.

В обоих заданиях Player отдельная [игра на внешнем SDK](external-sdk.md)
собирается из SDK и шаблона выбранного коммита вне рабочей области движка.
Проверка отклоняет изменённый SDK, собирает и тестирует проект выданными
инструментами, запечатывает восемь файлов игры, перемещает исходники и SDK
и выполняет 120 тиков без окна. Проверяются идентификатор проекта и фактическое
значение счётчика. Шаг использует уже подготовленный кеш Cargo.
Экран и GPU ему не нужны.

Задание подмножеств собирает Editor и Player отдельно с G1, Puzzle и ARPG,
три профиля Editor и Player без графического вывода во всех восьми сочетаниях
аудио, хранилища и Rapier. Также собирается Player с провайдером поз glTF.
Каждый собранный редактор для проверки выводит установленные рендерер,
сервисы хоста, систему физики, провайдеры поз и шаблоны.
Задание Release также собирает `authoring-min` с отключёнными стандартными фичами.
Из Cargo metadata берутся
объявленные провайдеры и features. Пересечения независимо выбираемых групп
отклоняются. CI сверяет их с деревом обычных зависимостей и
зависимостей сборки для нативной цели, затем собирает и хеширует исполняемый
файл. Профиль записывает результат и время каждой конфигурации. Планирование
завершается ошибкой, если шаг сборки недоступен на одной из платформ CI.

Обычная матрица отдельно планирует и выполняет `clippy` на обеих платформах.
На закреплённой
нативной цели она выполняет `--workspace --all-targets --all-features`, затем
`--release -p module-engine-editor --bins` со стандартными features. Обе
офлайн-проверки с закреплёнными зависимостями используют `-D warnings`.
Тесты workspace включают `verification` и запускают настоящий `--self-check`.
Отдельный вызов `cargo test --offline --locked --release -p module-engine-editor --test verification_cli`
проверяет сообщение о требуемом feature в обычной сборке.
Launcher определяет `{native_host}` по фактическому verbose выводу Rust toolchain
и отклоняет несовпадение release/target с manifest платформы до Cargo metadata.
Clippy не выполняет formatting, tests или runtime-сценарии; `contracts` по-прежнему
проверяет formatting ровно один раз. Изменение workflow требует новых hosted
результатов на его SHA.

`native-tools` — три существующие проверки native linker/cache/executable
spellings без GPU или UI. Это часть `native`, а не замена его двух GameUI tests.
Linux full `native` запускает offscreen tests с software Vulkan, без desktop
сессии. Windows GPU native acceptance остаётся адресным локальным маршрутом.
Успешный CI не подтверждает hardware Linux, строгие 60 FPS, cold-start или
интерактивную desktop приёмку. `package` использует минимальные Cargo fixtures,
не настоящий game export. Linux CI передаёт `--require-capabilities`, чтобы отсутствие Vulkan/DXC провалило обязательную offscreen-проверку.

На каждой ОС отдельно запускаются workspace, сборка и проверка CLI обычного Release
Editor, Clippy, contracts, минимальный Player и подмножества features. План может отдельно включить native
и package. У каждого задания своя hosted VM и TEMP. Внутри задания тесты GPU и
native выполняются последовательно. В Windows Cargo собирает продукты на Dev Drive.
Задание release также собирает Editor с `--no-default-features` и проверяет отсутствие игровых пакетов в дереве обычных и сборочных зависимостей.
Сборки workspace используют rust-lld в Windows и lld в Linux. Вызовы Release Editor,
Clippy и минимального Player используют быстрый линкер и `CARGO_PROFILE_DEV_DEBUG=0`.
Проверки native и Custom SDK сохраняют проверяемое окружение компилятора.
Rust version/native target берутся из существующих Windows/Linux manifests.
Перед offline launcher CI явно устанавливает pinned Rust с компонентами `rustfmt` и `clippy` и делает
`cargo fetch --locked`. Linux-матрица устанавливает системные библиотеки для
линковки и Mesa, затем восстанавливает DXC по хешам архива и файлов из
`scripts/linux-toolchain.json`.
Единственная запись в `LD_LIBRARY_PATH` для тестов указывает на каталог
библиотек закреплённого DXC. Так проверки переиспользования Custom SDK могут
проверить его содержимое.
Сбой установки, fetch, компиляции или теста — отказ CI, без fallback версии.

Launcher использует короткий checkout-local `.work/v/<run-token>` и записывает
его resolved путь в отчёт. Первый Windows hosted run обнаружил LNK1181 в nested
snapshot fixture на длинном TEMP; тест и его критерии сохранены. Точное имя
проблемного object скрыто Cargo, поэтому причина path length — проверяемая гипотеза,
а подтверждение исправления требует нового успешного `package` на hosted Windows.

Отчёты и command logs из `outputs/verification` публикуются как artifact для
каждой платформы даже после отказа; если проверка не стартовала, GitHub job log
содержит ошибку подготовки. Retention 14 дней. Full source/artifact hashes и
scope остаются в обычном `result.json` launcher. У заданий каждой ОС общий кеш
зависимостей. Имя артефакта включает задание, ОС и номер попытки.
[Замеры и границы cache](build-verification-performance.md) определяют
совместимые keys и оценку полного hosted времени, включая стоимость restore/save.

## Включение обязательности

Файл workflow сам по себе не меняет GitHub branch protection. После появления
workflow в целевом GitHub repository и первого успешного PR/push запуска:

1. В ruleset/protected branch включить PR перед слиянием.
2. Добавить required status check **`CI required`**, source GitHub Actions.
3. Проверить отказ теста в отдельном PR: failed prerequisite обязан блокировать
   `CI required`. Новая версия PR должна пройти повторно; старый SHA не подходит.

Итоговый шлюз с `if: always()` отвергает любой результат обязательного задания,
кроме `success`, и отсутствующие данные о маршруте. От невыбранного задания он
ожидает `skipped`. Обычная матрица требует успеха обеих ОС, включая выбранные
шаги native/package и каждое подмножество features. [Реестр проверок](../../scripts/verification.json)
задаёт имена профилей и обязательные задания с условиями их запуска.
После изменения таблицы заданий выполните `python scripts/ci_plan.py --sync-workflow`
для обновления статического списка `required.needs` в GitHub. Планирование и
обязательная проверка завершаются ошибкой, если список расходится с реестром
или нативное задание исключает платформу из общей матрицы либо скрывает её ошибку.
Если branch protection/ruleset ещё не
применён, CI даёт сигнал, но технически не запрещает merge. Включение правила
требует известного repository и соответствующих прав; локальные unit checks
не доказывают выполнение GitHub Actions.

Токен workflow имеет только `contents: read`; checkout не сохраняет credentials.
Нет secrets, `pull_request_target`, привилегированного PR исполнения или
неподготовленного self-hosted job. Все внешние actions закреплены full commit SHA.
Загрузка fresh CI tools выполняется только внутри явно запущенного hosted job.

Для [ModuleEngine/ModuleEngine](https://github.com/ModuleEngine/ModuleEngine) включён public
доступ по решению владельца. На `main` применены required PR, актуальная ветка,
**`CI required` с GitHub Actions app ID 15368**, защита администратора и завершение
review-обсуждений; force push и удаление ветки запрещены. Required human approvals = 0:
отдельное независимое AI-ревью не выдаётся за approval другого GitHub-аккаунта.
В [служебном PR #2](https://github.com/ModuleEngine/ModuleEngine/pull/2) неверный base SHA
дал failure планирования, skipped matrix и failed aggregate; GitHub показал
`mergeable_state=blocked`. PR закрыт без слияния. Это доказательство отказа
prerequisite, а не отдельный искусственный отказ Rust-теста. Реальные результаты
каждой версии нужно смотреть в её [CI run](https://github.com/ModuleEngine/ModuleEngine/actions).

## Источники проверок

Для извлечения исходников Git использует идентификаторы коммитов из текущей истории.
В прежних отчётах сохраняются идентификаторы версий, на которых выполнялись замеры.
Ссылка на соответствующую версию в текущей истории не переносит на неё результаты замеров.

[Отчёт пилотной проверки workspace](../../scripts/ci_workspace_pilot_report.py)
сверяет каждую пару коммита и дерева. Флаг `--archived` предназначен только для
чтения полного комплекта результатов до переноса истории. Отчёт указывает выбранную
историю в `source_history` и отклоняет смешанные комплекты. Оба режима служат
для анализа без автоматической приёмки.

[Проверка происхождения Player](../../scripts/queue/player_report_provenance.py)
собирает обе версии Editor из выбранных коммитов и заново экспортирует каждый Player.
Прежние исполняемые файлы и пакеты остаются свидетельствами исходных запусков.

## Локальная проверка политики

```sh
python -B -m unittest discover -s scripts -p 'test_*.py' -v
python scripts/ci_plan.py --base <full-base-SHA>
python scripts/verify.py --profile clippy --plan
python scripts/verify.py --profile clippy
python scripts/verify.py --profile native-tools --plan
python scripts/verify.py --profile feature-subsets --plan
```

Policy fixtures проверяют выбор путей, безопасный Git argv и отказ aggregate на
ошибке/skip/cancel. Это не hosted CI acceptance. Изменённый workflow нужно проверить
в GitHub, включая fresh dependency restore на обеих системах.

Основания: [required checks и skipped jobs](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks),
[минимальные permissions и SHA pins](https://docs.github.com/en/actions/reference/security/secure-use),
[образы размещённых раннеров](https://github.com/actions/runner-images).
