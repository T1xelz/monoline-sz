# remapper — поиск обфусцированных классов STALZONE

Находит в восстановленных классах клиента классы, методы и поля игры
(`Minecraft`, `LocalPlayer`, `Entity`, `World`, матрицы, поворот камеры…) по
поведению, а не по именам: имена защита раздаёт заново при каждой сборке клиента.
Для 23 семейств по 10 вариантов выдаёт путь к полю в каждом варианте и правила,
по которым вариант определяется на лету.

Вход — выход `class-repairing` (`python -m szdeob build`): `out/final.jar` и
`out/variants/<n>/final.jar`. Игра не нужна.

```
gradlew installDist
build\install\remapper\bin\remapper map --out out\global
```

Результат: `out/global/mappings.hpp`, `mappings.json`, `codec_tests.json`.

У класса в `mappings.json` есть `super` — ключ ближайшего найденного
суперкласса (`LocalPlayer` → `EntityPlayer` → `LivingEntity` → `LivingBase` →
`Entity`) или `null`. В `mappings.hpp` его нет: он нужен только генератору
обёрток в `SZ/jvm-native`.

## Структура

| путь | что там |
|---|---|
| `src/main/kotlin/remapper/cli/` | команды `map` и `query`, общие входы (`Inputs.kt`) |
| `src/main/kotlin/remapper/pool/` | загрузка jar и вариантов, индекс классов |
| `src/main/kotlin/remapper/processor/` | процессоры: по одному на искомый класс игры (`impl/`) |
| `src/main/kotlin/remapper/analysis/` | доступ к полям, кодеки закодированных полей, отпечатки вариантов, проверки определения варианта |
| `src/main/kotlin/remapper/output/` | `mappings.json`, `mappings.hpp`, тесты кодеков |
| `src/test/cpp/` | проверка `mappings.hpp`: компиляция в C++17/20, сверка с `mappings.json`, кейсы определения варианта и кодеков (нужен Visual Studio) |
| `build/`, `.gradle/`, `out/` | выходы сборки и запусков, в git не входят |

## Установка

Gradle запускается на любом JDK 17+ и сам скачивает JDK 23 для сборки
(toolchain, foojay; кладёт в `%USERPROFILE%\.gradle\jdks`). Сам `remapper`
нужно запускать на JDK 23+: на более старом JDK (17, 21) он падает с
`UnsupportedClassVersionError`:

```
gradlew installDist
set JAVA_HOME=<папка JDK 23, например из %USERPROFILE%\.gradle\jdks>
```

## Команды

Запускать из `SZ/remapper`: путь по умолчанию к входу относительный.

| команда | что делает |
|---|---|
| `remapper map --out <dir>` | все процессоры; пишет маппинги и отчёт. Код выхода 2, если какой-то процессор или проверка определения варианта не прошли |
| `remapper map --szdeob ..\class-repairing\out-ru --out out\ru` | то же для RU-клиента |
| `remapper map --live <class>[=<вариант>] …` | ещё и проверить определение варианта на классе, снятом с живой JVM |
| `remapper query -e <запрос>` | исследовательские запросы к пулу классов (без `-e` читает из stdin) |

## Входы

| опция | по умолчанию | что это |
|---|---|---|
| `--szdeob <dir>` | `../class-repairing/out` | выход `class-repairing`: `<dir>/final.jar` и `<dir>/variants/<n>/final.jar` |
| `--jar <jar>` | — | основной jar вместо `--szdeob` (варианты тогда только из `--variants`) |
| `--variants <dir>` | `<szdeob>/variants` | `<dir>/<n>/final.jar` или `<dir>/<n>/<имя>.class` |
| `--extra <jar>` | — | обычные классы, которых нет в основном jar; можно несколько |

После обновления клиента: пересобрать `class-repairing`, затем `remapper map`.
Если процессор не нашёл свой класс, `map` завершится с кодом 2, а причина будет в
логе.

## Скелеты и мировые координаты костей

`SkeletonProcessor` и `EntityBoneProcessor` добавляют скелеты игроков, NPC,
мутантов и анимированных предметов. Поиск использует строки проверок, сигнатуры,
связи типов и байткод; числовые имена классов не зашиты.

| Ключи | Что доступно |
|---|---|
| `Skeleton`, `Bone`, `SkeletonState` | Кости по имени, список, индексы, родители, позиции и вращения |
| `Vector3f`, `Quaternionf` | Компоненты по аргументам конструктора, независимо от порядка полей |
| `AnimationContext`, `DynamicAnimationContext`, `AnimationPoseSource`, `SkeletonPoseSource` | Скелет, текущая поза, кеш позы |
| `CharacterAnimation`, `PlayerAnimationLookup`, `PlayerAnimation` | Компонент игрока `character_anim`, контроллер и поза тела/брони |
| `Npc`, `NpcAnimation`, `NpcConfig` | Контроллер NPC, поза тела, размер, приседание |
| `Mutant`, `MutantAnimationHandler` | Обработчик анимации и контекст мутанта |
| `BodyModel`, `CharacterAnimationController` | Контексты модели и признаки готовности |
| `EntityPositionSource`, `MutantBonePositionSource` | Штатное интерполированное положение и привязка к кости мутанта |
| `ItemAnimationHandler`, `SkeletonDebugRenderer` | Контекст предмета и встроенная отладочная отрисовка скелета |

Маппинги экспортируются в существующие `mappings.json` и `mappings.hpp` без смены
схемы. `SkeletonState.positions` — координаты модели, не мира. У видимого тела
может быть свой скелет: его индексы нельзя переносить на основную анимацию.

Готовый [Java-пример](examples/README.md) получает мировую позицию кости по
актуальному `mappings.json`: без числовых имён в исходнике, с проверками готовности
и полными JVM-дескрипторами. Вызывать внутри JVM клиента на render thread после
обновления модели. [Статические доказательства цепочек](../jvm-tools/bones-global.md).

Проверка 2026-11-29: global `class-repairing/out/final.jar` (SHA-256 указан в
заметках выше), 23 семейства / 230 вариантов. JDK Temurin 23.0.2+7:

```powershell
.\gradlew.bat test installDist --no-daemon '-Pkotlin.compiler.execution.strategy=in-process'
.\build\install\remapper\bin\remapper.bat map --out out/global
.\src\test\cpp\check_mappings.bat out/global out/check-bones
```

Ожидалось: все процессоры и проверки определения вариантов успешны, экспорты
совпадают. Получено: 10/10 процессоров, 36 классов / 38 методов / 54 поля;
5 Kotlin-тестов, 4670 C++-кейсов определения вариантов и 3200 векторов кодеков
прошли; C++17/20 собраны, JSON/HPP совпали. Java-пример собран с `--release 17`
и прошёл автономные проверки вместе с загрузкой нового JSON. Последний лог
маппинга: `out/global/entity-state-map.log` (генерируемый, в Git не входит).
Совпадение координат с экраном живого клиента пока не проверялось.

## Видимость, отряды, фракции и предыдущие позиции

`EntityVisibilityProcessor` добавляет штатные `LivingEntity.canSeeEntity` и
`Raycast.canSeeEntity` с проверкой блоков и игровых объектов; отдельно доступен
луч к произвольной точке. Это геометрическая линия видимости, не FOV/frustum.

`EntityAffiliationProcessor` находит отряд (`party`), альянс игроков (`alliance`),
отношения `FRIENDLY/HOSTILE` и фракцию NPC с репутацией. `EntityInterpolationProcessor`
добавляет декодированные `Entity.prevX/prevY/prevZ` и штатный
`Entity.getInterpolatedPosition(alpha)`. Доступны также предыдущие yaw/pitch.
Отдельные `lastTickPos` и общая фракция мутантов не подтверждены.

[Ключи API, семантика и результаты проверок](entity-state.md).

## Проверка `mappings.hpp`

```
src\test\cpp\check_mappings.bat out\global out\check
```

Собирает проверку под C++17 и C++20 и сравнивает дамп из `mappings.hpp` с дампом
из `mappings.json`. Папка `out\check` должна уже существовать.
