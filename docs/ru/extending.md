# Добавление модуля

[English](../extending.md) | [Русский](extending.md) | [Документация](README.md)

Подключите установленный провайдер или добавьте новый при сборке приложения
из исходников. Full с проверенными исходниками может менять привязки Engine
и расписание. Team редактирует разрешённые значения Project при закреплённом
составе. Обе поставки экспортируют выбранную игру через [подходящий вариант
Player](engine-profiles.md#экспорт-windows-player).

Совместимый пакет HLSL post-effect применяется в Full без пересборки приложения.
Нативный провайдер Rust, например Bone sway, требует статической регистрации
и сборки приложения. Игровой код использует отдельный закреплённый Cargo-проект;
см. [нативные игры](native-game.md). Компилятор Custom с исходниками и путь
визуального исполнения Rust не устанавливаются.

## С чего начать

| Что добавить | Контракт или пример |
| --- | --- |
| Решатель позы | [`animation.pose@1`](content.md#animation-pose-contract) |
| Постэффект | [Пакет HLSL + `pass.json`](gpu-hlsl.md#post-effect-packages) |
| Исполняемая система | [Дескриптор и фабрика системы](#общая-исполняемая-подсистема) |
| Провайдер физики | [Контракты шага и запросов](module-execution.md#physics-provider), [Rapier](physics-rapier.md), [провайдер AABB](physics-rapier.md#axis-aligned-box-physics) |
| Мир | [Провайдер мира](#третий-мир) |
| Рендерер | [Регистрация фабрики](#другой-renderer) |
| Сервис | [Регистрация сервиса](../../crates/player/src/install.rs) |
| UI-инструмент | [Установка расширения Editor](editor-extensions.md#r41-editor-extensions) |

[Два примера расширений](extension-samples.md) показывают, как подключить
внешний HLSL-постэффект и статически установленный Rust-провайдер Bone sway,
сохранить и снова открыть проект, экспортировать Player и отключить расширение.
Проверки пакетов на эталонной конфигурации Windows прошли. Для V0.7.1
по-прежнему требуется, чтобы разработчик, незнакомый с примерами, самостоятельно
прошёл руководство. См. [проверку MF-7.4](https://github.com/ModuleEngine/ModuleEngine/pull/157).

<a id="общая-исполняемая-подсистема"></a>

## Общая исполняемая подсистема

Реализуйте ExecutableSystem::step и при необходимости initialize/stop/validate_tick/commit_tick/rollback_tick. Зарегистрируйте SystemDescriptor вместе с фабрикой через SystemRegistry::register. Descriptor задаёт state_schema, typed ports, предшествующие requires и компоненты, потребляемые системой. Добавьте экземпляр SystemNode в game.execution с явными bindings/after и авторским порядком стадий. Сам executor не проверяет имя нового модуля специальной ветвью.

Состояние экземпляра находится в переданном JSON, а доступ к world/input/events проверяется соответствующими helpers SystemContext. Другие данные используют typed именованные ResourceStore envelopes. Подключайте registry к GameSession::new_with_registry; Player/редактор получают свои native регистрации через composition root. Для третьего самостоятельного хранилища авторской игры предусмотрен GameSession::new_with_world_factory. Компилируемый пример, lifecycle и границы транзакции — [module-execution.md](module-execution.md); формат сцены — [scenes.md](scenes.md).

[Объявите доступ системы к ECS](module-execution.md#system-access). Передавайте независимую работу в [`jobs@1`](module-execution.md#jobs). Штатный провайдер выполняет такие задания последовательно, а порядок систем задаёт авторский граф.

<a id="третий-мир"></a>

## Третий мир

Готовый самостоятельный пример — [`examples/third_world.rs`](../../examples/third_world.rs):

~~~powershell
cargo run --locked -p module-engine-core --example third_world
~~~

Команда указана по цели Cargo; её выполнение в проверку этого руководства не входило.

Пример регистрирует world.pyramid и заменяет module узла мира в legacy demo_document. Renderer получает тот же SceneSnapshot: новая модель хранения не требует правки программного рендерера. Для сохраняемой игры нужен редактируемый world store с портативными WorldObject/commands; один read-only demo snapshot ещё не является авторской GameSession.

Для своего мира:

1. Реализуйте WorldProvider::step(dt, speed) и snapshot(). Провайдеру принадлежат состояние и модель хранения; renderer получает только снимок.
2. Создайте descriptor через world_descriptor(id, label, description) и вызовите registry.register_world(descriptor, factory). Фабрика получает node.params.
3. Замените module существующего World-узла, сохранив его внешние связи.
4. Для нативного обновления игры реализуйте чтение WorldObject и транзакционное применение WorldCommand. Реализация по умолчанию явно отклоняет правки, сохраняя рендеринг.
5. Назначьте версию реализации через set_module_version при независимом выпуске и проверьте старые проекты.

Стандартная граница: optional speed:Scalar/commands:WorldCommands → world:World. ID объектов должны быть устойчивыми; их локальные Transform и parent сохраняют общий смысл для обеих моделей мира.

<a id="другой-renderer"></a>

## Другой renderer

`FrameRenderer::render` принимает `SceneSnapshot`, `Camera`, размеры и
`RenderOverrides` и возвращает `Result<Frame, RendererError>`. `backend_name`
описывает активный бэкенд, а `validate_overrides` проверяет команды.
`Frame` содержит изображение RGBA8 и измеренные `RenderStats`.

`ModuleRegistry::register_renderer(descriptor, factory)` использует адаптер
по умолчанию. Чтобы объявить дополнительные возможности рендерера, используйте
`register_renderer_with_adapter`. Фабрика имеет сигнатуру
`Fn(&Node, &GraphDocument) -> Result<Box<dyn FrameRenderer>, RendererError>`
и должна удовлетворять `Send + Sync + 'static`. Дескриптор требует вход
`scene:Scene3D` и один выход `frame:Frame3D`. Для управления можно объявить
`commands:RenderCommands`. Фабрика получает узел и весь документ, включая
вложенный граф и исходники.

Адаптер объявляет поддерживаемые дополнительные операции.
[Software3D](modularity.md#software3d-в-слоте-рендерера) показывает рендерер
для снимков на CPU с фиксированным маршрутом проходов. Интеграционные тесты
проверяют совпадение кадров, отказ для неподдерживаемых операций и сохранение
данных при отклонённой правке прохода. См. [проверку MF-7.3](https://github.com/ModuleEngine/ModuleEngine/pull/155).

Editor и Player используют [общий каталог](../../crates/player/src/composition.rs). Штатный [`install_vulkan`](../../crates/player/src/install.rs) устанавливает фабрику, адаптер и дескрипторы проходов. В собственном нативном приложении зарегистрируйте фабрику через `composition_with` до синхронизации метаданных. Для штатной сборки установите рендерер в общем каталоге. Нативные фичи и адаптеры описывает [`scripts/native-packages.json`](../../scripts/native-packages.json). [`editor-composition`](../../crates/editor-composition) устанавливает редакторские расширения. Проверьте согласованный выбор рендерера и соблюдение `module_versions` в CLI, UI и при экспорте.

<a id="новый-gpu-проход"></a>

## Новый GPU-проход

Для собственного эффекта обычно достаточно gpu.custom, без нового Rust-пакета:

1. Скопируйте близкий shipped HLSL-шаблон в shader_sources под новым source_id.
2. Объявите PassManifest: stage, entry, inputs/outputs, parameters и при необходимости vertex_entry/raster_mode/workgroup.
3. Подключите только совпадающие format/semantic/extent/samples. Например HDR-filter должен стоять до tone map, LDR-filter — после него.
4. Соблюдите descriptor/push constant/vertex ABI и отразите любые новые ресурсы в manifest.
5. Примените HLSL, проверьте эффект на кадре и ошибку компиляции с сохранением последней рабочей версии.
6. Зарегистрируйте внешние файлы/include, экспортируйте и пересоберите пакет.

Для постоянного встроенного прохода добавьте исходник в assets/gpu, descriptor и builtin_manifest/source в module-engine-vulkan, затем исполнение/валидацию планировщика. Изменение контракта без нового ID требует явной миграции графов.

<a id="новый-вид-визуального-rust"></a>

## Изменения нативного исходника

Новая нативная логика реализуется в своём Cargo-пакете с регистрацией точных
контрактов систем/схем и пересборкой выбранного приложения. Редактора графа команд
из Rust-текста и горячего компилятора нет. Авторские документы отделены от кода;
изменения API требуют явного решения о совместимости/пересборке.
См. [нативные игры](native-game.md).

Полезные проверки расширения: эффект на реальные snapshots/пиксели, отказ неверного контракта до изменения состояния, сохранение текста/позиции и экспорт без зависимости от оригинального абсолютного пути. Общие тесты не заменяют такую проверку.

## Вклад typed настроек модуля

`ModuleDescriptor.properties` содержит `PropertySchema`. Функция `motion_property_module` в [`engine-core/src/settings.rs`](../../crates/engine-core/src/settings.rs) объявляет `game.motion.speed` типа `Number` с диапазоном `0..=8`, значением по умолчанию `1` и областью `Component {component:"game.motion"}`. Это свойство читал контроллер удалённой демонстрации. В авторской игре компоненты с [`ComponentSchema`](component-schemas.md) хранятся отдельно в сценах и шаблонах `game`. Дескрипторы игровых систем определяют, какие компоненты активны.

Для своего вклада:

1. Задайте стабильные namespaced module/field/component ID, PropertyType, default и scope. Number bounds включительны; Text ограничен UTF-8 bytes.
2. Объявите requires_modules/components. Не связывайте видимость с одним присутствием descriptor в palette: field нужен actual active module и participant.
3. Зарегистрируйте descriptor через register_module; field-only feature может иметь пустые inputs/outputs. Для runtime поведения предоставьте настоящую реализацию, descriptor сам её не создаёт.
4. Добавьте feature в engine.enabled_modules либо подключите исполняемый модуль. attach_component(document,registry,object_id,component_id) добавляет участие; reconcile_properties переводит отключённые значения в archive и восстанавливает совместимые.
5. Нативное приложение вызывает `resolved_properties(document, registry, live_ids)` для активных значений/defaults. Системы используют зарегистрированный доступ `SystemContext` к компонентам/ресурсам; неактивный архив не входит в runtime-проекцию.
6. Для управления рендером Project автор Engine задаёт цели/диапазоны ExposedParameter и VariantGroup. Нативные запросы Host проходят ту же политику рендера; одного ограничения widget недостаточно.
7. Проверьте actual gameplay/GPU effect, отсутствие поля у nonparticipant, detach/restore, bad value refusal и Team export без inactive data. Пересоберите native sources и обновите source manifest/implementation pin сознательно.

Динамический UI Number/Boolean/Enum/Text общий и не требует отдельной панели для каждого field. Networking descriptor в тестах проверяет participation/dependencies; он не является сетевой реализацией.
