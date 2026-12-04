# remapper (шаг 4)

Находит в деобфусцированных классах клиента классы, методы и поля игры
(`Minecraft`, `LocalPlayer`, `Entity`, `World`, матрицы, поворот камеры,
скелеты…) по поведению, а не по именам: имена защита раздаёт заново при
каждой сборке клиента. Для 23 семейств по 10 вариантов выдаёт путь к полю в
каждом варианте и правила, по которым вариант определяется на лету. Игра не
нужна. Результат читает `jvm-native` (шаг 6).

```powershell
cd jvm; .\gradlew installDist; cd ..
cargo run --release -p sz-cli -- remap
```

Вход — `out/<клиент>/static/deobfuscate` (`classes.jar`, `variants/<n>.jar`), выход —
`out/<клиент>/mappings`:

| Файл | Что там |
|---|---|
| `mappings.hpp` | те же данные константами C++ (`sz_mappings_class_<ключ>`, `sz_mappings_field_<ключ>`, ...); типы и код к ним — в [`native/jvm-bridge`](jvm-native.md) |
| `game.hpp` | обёртки C++ над `mappings.hpp`: структура на класс (`sz_game_LocalPlayer`), метод на поле, производное значение и метод игры |
| `mappings.json` | то же с доказательствами; у класса `super` — ключ ближайшего найденного суперкласса (`LocalPlayer` → `EntityPlayer` → `LivingEntity` → `LivingBase` → `Entity`) |
| `codec_tests.json` | векторы для проверки кодеков закодированных полей |
| `codec_cases.hpp` | те же векторы для теста кодеков C++ |

`sz remap` завершается ошибкой, если какой-то процессор не нашёл свой класс
или проверка определения варианта не прошла; причина — в логе. После
обновления клиента: `sz build`, затем `sz remap`.

## Опции

| `sz remap` | Что это |
|---|---|
| `--deobfuscated <dir>` | выход `sz deobfuscate`, по умолчанию `out/<клиент>/static/deobfuscate` |
| `--out <dir>` | по умолчанию `out/<клиент>/mappings` |
| `--client global\|ru` | чей клиент; без него — по `SZ_GAME` или запущенной игре |
| `--live <class>[=<вариант>]` | ещё проверить определение варианта на классе из `sz live dump`; можно несколько |
| `--tool <bat>` | лаунчер (`SZ_REMAPPER`), по умолчанию из `jvm/remapper/build/install` |

Сам инструмент (`jvm/remapper/build/install/sz-remapper/bin/sz-remapper.bat`)
умеет больше: `map --jar <jar> --variants <dir> --extra <jar>` для других
входов и `query -e <запрос>` — исследовательские запросы к пулу классов. Ему
нужен JDK 25; `sz remap` берёт его так же, как `sz deobfuscate`
([deobfuscation.md](deobfuscation.md)).

## Код

`jvm/remapper` — подпроект Gradle рядом с `deobfuscator`, Kotlin, ASM, picocli.

| Путь (`src/main/kotlin/sz/remapper/`) | Что там |
|---|---|
| `cli/` | команды `map` и `query`, общие входы (`Inputs.kt`) |
| `pool/` | загрузка jar и вариантов, индекс классов |
| `processor/` | процессоры: по одному на искомый класс игры (`impl/`) |
| `analysis/` | доступ к полям, кодеки закодированных полей, отпечатки вариантов, проверки определения варианта |
| `output/` | `mappings.json`, `mappings.hpp`, тесты кодеков |

Как защита прячет поля в семействах: у 10 вариантов одинаковые методы, но
часть полей вынесена в объекты-держатели (интерфейс с геттерами `(II)T` и
сеттерами `(IIT)V`), а примитивы проходят через кодек, выбранный случайно в
конструкторе держателя. Поэтому процессоры опираются на поведение (строки,
константы, вызовы), поля находят через геттеры (`FieldAccessAnalyzer`) и
проверяют каждый вариант.

Что найдено и как: скелеты и кости — `SkeletonProcessor`,
`EntityBoneProcessor`; видимость, отряды, фракции, предыдущие позиции —
[remapper-entity-state.md](remapper-entity-state.md). Артефакты, предметы на
земле, детектор — [remapper-artefacts.md](remapper-artefacts.md) (процессоров
пока нет).

## Что изменилось при переносе

| Было (`master`, `remapper/`) | Стало |
|---|---|
| отдельный Gradle-проект, JDK 23 | подпроект `jvm/remapper`, JDK 25, общий каталог версий `jvm/gradle/libs.versions.toml` |
| пакет `remapper` | `sz.remapper`; полные имена классов в коде заменены импортами |
| вход `class-repairing/out/final.jar`, `variants/<n>/final.jar` | `out/<клиент>/static/deobfuscate/classes.jar`, `variants/<n>.jar` (`--deobfuscated`); папки `variants/<n>/*.class` по-прежнему читаются |
| запуск `remapper map --out …` из `SZ/remapper` | `sz remap` из корня репозитория |

ASM у remapper'а свой (9.11.1), новее, чем у narumi в `deobfuscator`: он
классы только читает, а подпроекты не делят classpath.

Пока не перенесено, переезжает вместе с `jvm-native` (шаг 6), потому что
проверяет потребителей маппингов, а не их поиск:

- C++-проверка заголовков: тесты `native/jvm-bridge` (шаг 6, [jvm-native.md](jvm-native.md));
- Java-пример мировых координат костей (`examples/`), который читает
  `mappings.json` внутри JVM клиента.

## Результат переноса (2026-12-03)

Клиент global, `jvm.dll` `39719e60…`, вход — `out/deobfuscate` шага 2.

| Проверка | Результат |
|---|---|
| старый `remapper map` и новый `sz remap` на одном входе | `mappings.hpp`, `mappings.json`, `codec_tests.json` совпали побайтно, кроме времени генерации и путей ко входу |
| процессоры и определение вариантов | 47 классов, 65 методов, 71 поле; 23 семейства, 0 проблем |
| Kotlin-тесты процессоров | 14 прошли |

Старый `class-repairing/out` (28.11) — от прошлой сборки клиента: имена
классов там другие, поэтому сверка шла на общем входе (новые jar, разложенные
для старого инструмента как `<n>/final.jar`).
