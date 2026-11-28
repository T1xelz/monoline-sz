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
| `docs/` | найденные, но ещё не автоматизированные классы игры: `artifacts.md` (артефакты, редкость, детектор) |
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

## Проверка `mappings.hpp`

```
src\test\cpp\check_mappings.bat out\global out\check
```

Собирает проверку под C++17 и C++20 и сравнивает дамп из `mappings.hpp` с дампом
из `mappings.json`. Папка `out\check` должна уже существовать.
