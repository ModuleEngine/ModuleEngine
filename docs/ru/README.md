# Документация ModuleEngine

[English](../README.md) | [Русский](README.md) | [ModuleEngine](../../README.ru.md)

<a id="overview"></a>

## Что такое ModuleEngine?

ModuleEngine — движок на Rust с нативным редактором и отдельным Player. В Engine задаются модули и правила редактирования, а в Project создаётся игра по этим правилам. [Модульность сегодня](modularity.md) показывает, какие реализации можно выбрать или заменить.

<a id="quick-start"></a>
<a id="start-here"></a>
<a id="с-чего-начать"></a>

## Быстрый старт

На Windows нужны PowerShell, совместимый Python, MSVC с Windows SDK и драйвер Vulkan. В корне репозитория проверьте инструменты командой ниже. Если чего-то не хватает, следуйте [инструкции по настройке](toolchain.md). Для Linux см. [требования](linux-support.md).

~~~powershell
.\scripts\bootstrap.ps1 -Json
cargo run --locked -p module-engine-editor -- --new g1 projects/first-game/project.json
cargo run --locked -p module-engine-editor -- projects/first-game/project.json
~~~

В готовом Windows-пакете запустите `ModuleEngine.exe` из его каталога. Выберите **File → New Project → Crate Garden** и пустую папку. Сохраните проект и откройте его `project.json` повторно. Для автоматизации используйте `ModuleEngine.exe --new g1 projects/first-game/project.json` в Full. [Первый проект и варианты запуска](editor-workflow.md#первый-рабочий-маршрут)

<a id="module-authors"></a>
<a id="runtime-modules-and-rendering"></a>
<a id="runtime-модули-и-рендеринг"></a>

## Авторам модулей

- [Выбор способа расширения](modularity.md)
- [Запустить примеры расширений HLSL и Rust](extension-samples.md)
- [Регистрация новой нативной реализации](extending.md)
- [Независимый нативный потребитель SDK](external-sdk.md)
- [Регистрация систем и описание доступа](module-execution.md)
- [Описание авторских данных и полей](component-schemas.md)
- [Подготовка пакета постэффекта HLSL](gpu-hlsl.md#post-effect-packages)

<a id="game-authors"></a>
<a id="editor-and-authoring"></a>
<a id="редактор-и-авторские-данные"></a>

## Авторам игр и контента

- [Размещение объектов и управление ассетами](scene-assets.md)
- [Настройка игры и расписания систем](editor-game.md)
- [Импорт моделей, текстур и анимации](content.md)
- [Выбор Full, Team или автономной поставки](distribution.md)
- [Сборка и запуск Player](player.md)
- [Crate Garden как отдельное нативное приложение на Rust](../../examples/native-game/README.ru.md)

<a id="contracts"></a>

## Справочник контрактов

### Композиция и исполнение

- [Архитектура и границы пакетов](architecture.md)
- [Установка модулей и расширения Editor](editor-extensions.md)
- [Ответственность движка и игры](engine-composition-direction.md)
- [Как Editor классифицирует установленные возможности](engine-capabilities.md)
- [Просмотр и выбор реализаций](engine-overview.md)
- [Хранилище мира и команды](ecs-world.md)
- [Почему Core использует Bevy ECS](ecs-storage-decision.md)
- [Общий тик и представление](shared-game-host.md)
- [Опциональный шаг физики и запросы](physics-rapier.md)
- [Исполнение Game вне UI](game-worker.md)
- [Формат корневого и вложенных графов](graph-format.md)

### Авторские данные

- [Файлы сцен и иерархия](scene-files.md)
- [Шаблоны, авторские сцены и Play-копии](scenes.md)
- [Настройки Engine и Project](settings.md)
- [История и правила слияния](history-assets.md)
- [Идентификаторы ассетов и файловые операции](asset-workspace-api.md)

### Рендеринг и скрипты

- [Пути Vulkan и охват устройств](hardware-tiers.md)
- [Программируемые игровые команды и команды рендера](custom-rust.md)
- [Состояние Custom и воркеры Player](custom-state.md)
- [Повторное использование программ Custom](custom-program-store.md)
- [Сравнение подготовки и исполнения Rust](rust-prototypes.md)
- [Подключение редактора к самостоятельной нативной игре](async-game-editor.md)

### Игровые пакеты

- [Переиспользуемые игровые контракты](gameplay.md)
- [Сборка и выбор опциональных игровых пакетов](optional-gameplay.md)
- [Независимый пример Puzzle](puzzle-project.md)
- [Редактирование и запуск Crate Garden](g1-game.md)
- [Игровые действия и инструменты редактора](game-ui-tools.md)
- [Визуальная обратная связь в ближнем бою](combat-feedback.md)
- [Аудио и сохранение настроек](../../crates/host-services/README.ru.md)

### Интерфейс редактора

- [Справочник по окнам и диалогам](editor-ui-catalog.md)
- [Компоновка окон композиции, Inspector и Assets](editor-ui-hierarchy.md)
- [Исследование и открытые вопросы интерфейса](editor-ui-design.md)
- [Дизайн Islands Dark: цвета, формы, экраны, порядок реализации](editor-ui-islands.md)
- [Геометрия, ввод и параметры интерфейса](editor-ui-spec.md)
- [Порядок проектирования и ревью UI](editor-ui-skills.md)
- [План по упрощению работы в редакторе](editor-clarity-plan.md)

### Сборка, поставка и бенчмарки

- [Зависимости Linux и границы проверок](linux-support.md)
- [Профили и совместимость проектов](engine-profiles.md)
- [Сборка Player и доступные фичи](../../crates/player/README.ru.md)
- [Лицензии и атрибуция пакетов](licensing.md)
- [Сценарии приёмки игры](game-verification.md)
- [Сцены бенчмарков и порядок сравнения](bench.md)
- [Диагностика обычной сборки Editor](editor-diagnostics.md)
- [Хранение и сравнение артефактов проверок](artifact-maintenance.md)

### Статус и планы

- [Реализованные возможности и открытые проверки](current-status.md)
- [Версии и этапы перестройки движка](product-roadmap.md#map)
- [Приёмка владельцем по этапам](product-roadmap-checks.md)
- [Интерактивная карта и её источник](roadmap-map.md)
- [План развития нативных контрактов](modular-framework-plan.md)
- [Объём и критерии портфеля игр](portfolio-roadmap.md)
- [Согласованный объём и критерии Crate Garden](g1-modular-plan.md)
- [Цели авторинга и поставки игр](next-stage.md)
- [Принятые решения и допущения](decisions.md)
- [Открытые вопросы проектирования](questions.md)

<a id="contributors"></a>
<a id="build-delivery-and-verification"></a>
<a id="сборка-поставки-и-проверки"></a>

## Участникам и агентам

- [Как собрать изменение и отправить PR](CONTRIBUTING.md)
- [Правила работы в репозитории](agent-guide.md)
- [Выбор профиля проверки](verification.md)
- [Выбор проверок в CI](ci.md)
- [Независимое ревью и свидетельства](review.md)
- [Запись ревью и его результатов](review-template.md)
- [Запуск проверок на общем Windows-стенде](local-queue.md)
- [Работа с ассистентом ModuleEngine](assistant-workflow.md)
- [Воспроизведение и диагностика дефекта](../../.agents/skills/moduleengine-debug/SKILL.md)

<a id="archive"></a>
<a id="stage-reports-and-historical-evidence"></a>
<a id="отчёты-этапов-и-исторические-свидетельства"></a>

## Архив

- [Снимки этапов и прежние проверки](archive/README.md)
