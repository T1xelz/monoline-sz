# monoline-sz

Мой дискорд: @t1xela \
Буду рад, если скинете на похавать :)

Инструменты для клиента STALZONE: достать классы игры в обычный `.jar`, найти в
них нужные классы игры и читать или вызывать их в работающей игре. Только
Windows x64.

## Быстрый старт

Всё делается одной командой `sz` из корня репозитория:

```powershell
.\sz.cmd setup            # один раз: поставит недостающее и всё соберёт
.\sz.cmd status           # что установлено, собрано и запущено
```

Достать классы игры:

```powershell
.\sz.cmd build            # из установленного клиента, игра не нужна
.\sz.cmd build-runtime    # из запущенной игры
```

| | `build` (статика) | `build-runtime` (рантайм) |
|---|---|---|
| нужно | установленный клиент | запущенная игра |
| классы | все 61 тысяча, все варианты семейств | только загруженные сейчас (~30 тысяч), вариант семейства — тот, что выбрала игра |
| при обновлении клиента | могут понадобиться новые таблицы шифра | шифр расшифровывает сама JVM |
| результат | `class-repairing\out\final.jar` | `class-repairing\out-runtime\final.jar` |

Оба режима подставляют строки `strings.dat`, чистят поток управления и
проверяют каждый класс в HotSpot.

Найти классы игры (`Minecraft`, `LocalPlayer`, `Entity`…) и собрать C++-обёртки:

```powershell
.\sz.cmd map              # -> remapper\out\global\mappings.hpp, mappings.json
.\sz.cmd native           # -> jvm-native\build\Release, обёртки sz_game.hpp
```

Посмотреть запущенную игру (только чтение):

```powershell
.\sz.cmd class org.lwjgl.Version          # суперклассы, интерфейсы, поля, методы
.\sz.cmd static org.lwjgl.Version version  # значение поля
.\sz.cmd class-dump classes.jar "org/lwjgl/*"
.\sz.cmd -h                               # все команды
```

`.\sz.cmd test` запускает все тесты, которым игра не нужна.

Всё то же в окне — состояние, кнопки сборок с живым логом, браузер классов
запущенной игры с выгрузкой в `.class`:

```powershell
.\sz.cmd gui
```

Подробнее — [`gui/`](gui/README.md).

Изменённый стандартный `.class` можно проверить и применить к существующим
методам через вкладку «Изменения» в браузере класса либо из терминала:

```powershell
.\sz.cmd patch --pid 4884 --class org.lwjgl.Version --from EditedVersion.class
.\sz.cmd patch --pid 4884 --class org.lwjgl.Version --from EditedVersion.class --apply
.\sz.cmd restore jvm-tools/out/patches/<backup>.json --pid 4884
```

Без `--apply` память не меняется. Проверяется весь план, бэкап создаётся
автоматически. Это ограниченная правка существующих тел, с отказом при
несовместимости; [поддержка и ограничения](jvm-native/docs/class-patch.md).

Свои стандартные классы в формат STALZONE:

```powershell
.\sz.cmd encode "C:\work\compiled" --out ".\out\library-e629.jar"
```

[Пошаговая инструкция](class-repairing/docs/encoding.md#быстрый-старт) ·
[Ограничения и состояние live-правок](class-repairing/docs/limitations.md).

## Что внутри

| папка | что там |
|---|---|
| [`class-repairing/`](class-repairing/README.md) | восстановление классов клиента (`classes.jar`, `libs.jar`, JDK `lib/modules`): расшифровка, перевод в обычные class-файлы, строки, очистка потока, проверка в HotSpot; обратное преобразование своих классов в формат E629 |
| [`remapper/`](remapper/README.md) | поиск классов, методов и полей игры в восстановленных классах по поведению: `mappings.hpp` / `mappings.json` для всех вариантов семейств |
| [`jvm-native/`](jvm-native/README.md) | `jvm_bridge`: C++-библиотека внутри процесса игры — раскладка JVM, поля, методы, вызов Java через `call_stub`, свои классы; проба-DLL |
| [`jvm-tools/`](jvm-tools/README.md) | чтение процесса, памяти, классов JVM, полей и объектов; выгрузка `.class`, проверяемые правки тел методов и восстановление |
| [`gui/`](gui/README.md) | окно на Rust (`egui` + `wgpu`) для всего перечисленного |

`sz` — тонкая обёртка: `build` и `encode` вызывают `class-repairing`, `map` — `remapper`,
`native` — CMake `jvm-native`, остальные команды — `jvm-tools`. Подробности,
настройки и проверки — в README каждой папки.

## Что нужно

| инструмент | для чего |
|---|---|
| установленный клиент STALZONE | вход для всех проектов (путь — `SZDEOB_GAME`, см. `class-repairing/szdeob/config.py`) |
| Python 3.12+, Git | `class-repairing`, `jvm-tools`, генераторы `jvm-native` |
| JDK 17 | `class-repairing` (narumi, проверки), запуск Gradle |
| Rust (`cargo`) | необязательно: быстрый декодер `class-repairing` |
| Visual Studio x64, CMake 3.24+ | `jvm-native`, проверка `mappings.hpp` |

`sz setup` (это `setup.ps1`) показывает, чего не хватает, и предлагает
поставить через `winget` (`-Yes` — без вопросов, `-NoInstall` — только
проверить); Visual Studio C++ не ставит, а даёт ссылку. Дальше сам ставит
Python-пакеты, Maven (с проверкой SHA-512), narumi, JDK 23 для `remapper` и
собирает всё (`-SkipNative` пропускает `jvm-native`). Сделанные шаги при
повторном запуске пропускаются, логи — в `out/setup-logs`. Тот же скрипт
запускает [CI](.github/workflows/ci.yml).

## Что не входит в репозиторий

- Данные игры: jar клиента, `strings.dat`, дампы памяти. Их берут из
  установленного клиента.
- Локальные сборки и зависимости: `out*/`, `build/`, `target/`, `.venv/`,
  `third_party/` (narumi и Maven собираются по инструкции в
  [`class-repairing`](class-repairing/README.md#установка)).
- Настройки редакторов и агентов (`.claude/`, `.vscode/`), личные скрипты
  запуска (`run.py`).

Всё это перечислено в `.gitignore`. Правила для агентов, которые работают в
репозитории, — [`AGENTS.md`](AGENTS.md).

## Лицензия

Copyright (C) 2026 T1xelz.

Репозиторий распространяется по [GNU GPL версии 2](LICENSE) или (на ваш
выбор) любой более поздней версии (`GPL-2.0-or-later`): `jvm-native`,
`jvm-tools` и `class-repairing/tools` используют Unicorn (GPLv2).

Исключение — `class-repairing/szdeob/java/`: трансформеры и runner построены на
[narumi](https://github.com/Diobf/Deobfuscator) (GPLv3), поэтому эта папка
распространяется по [GNU GPL версии 3](class-repairing/szdeob/java/LICENSE) или
любой более поздней (`GPL-3.0-or-later`). Python-конвейер запускает её
отдельным процессом.

Данные, снятые с клиента игры (`class-repairing/data/jvm_tables.json`,
`jvm-tools/data/jvm_layout.json`), — измерения чужой программы, а не код
проекта; эта лицензия на них не распространяется.
