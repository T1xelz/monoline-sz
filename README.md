# monoline-sz

Инструменты для клиента STALZONE, по проекту на папку. Только Windows x64.

| папка | что там |
|---|---|
| [`class-repairing/`](class-repairing/README.md) | восстановление классов клиента (`classes.jar`, `libs.jar`, JDK `lib/modules`): расшифровка, перевод в обычные class-файлы, строки, очистка потока, проверка в HotSpot; обратное преобразование своих классов в формат E629 |
| [`remapper/`](remapper/README.md) | поиск классов, методов и полей игры в восстановленных классах по поведению: `mappings.hpp` / `mappings.json` для всех вариантов семейств |
| [`jvm-native/`](jvm-native/README.md) | `jvm_bridge`: C++-библиотека внутри процесса игры — раскладка JVM, поля, методы, вызов Java через `call_stub`, свои классы; проба-DLL |
| [`jvm-tools/`](jvm-tools/README.md) | чтение запущенной игры снаружи: процесс, память, классы JVM, поля, объекты (`sz.cmd`) |

## Что нужно

| инструмент | для чего |
|---|---|
| установленный клиент STALZONE | вход для всех проектов (путь — `SZDEOB_GAME`, см. `class-repairing/szdeob/config.py`) |
| Python 3.12+, Git | `class-repairing`, `jvm-tools`, генераторы `jvm-native` |
| JDK 17 | `class-repairing` (narumi, проверки), запуск Gradle |
| Rust (`cargo`) | необязательно: быстрый декодер `class-repairing` |
| Visual Studio x64, CMake 3.24+ | `jvm-native`, проверка `mappings.hpp` |

Чего нет, `setup.ps1` предлагает поставить через `winget`; Maven, narumi, JDK 23
для `remapper` и Python-пакеты он ставит сам.

## Установка

```powershell
.\setup.ps1
```

Скрипт показывает, каких инструментов не хватает, и предлагает поставить их
через `winget` (`-Yes` — без вопросов, `-NoInstall` — только проверить). Visual
Studio C++ он не ставит, а даёт ссылку. Дальше создаёт `.venv` в
`class-repairing` и `jvm-tools`, скачивает Maven (с проверкой SHA-512) и
собирает narumi, декодер на Rust, `remapper` и `jvm-native` (`-SkipNative`
пропускает последний). Сделанные шаги при повторном запуске пропускаются,
логи — в `out/setup-logs`. Тот же скрипт запускает [CI](.github/workflows/ci.yml):
тесты и сборки, которым игра не нужна.

## Порядок работы

Проекты используют выходы друг друга, поэтому папки должны лежать рядом, как
в репозитории.

1. `class-repairing`: `.venv\Scripts\python.exe -m szdeob build` →
   `class-repairing/out/final.jar` и `out/variants/<n>/final.jar`. Клиент
   должен быть установлен, запускать игру не нужно.
2. `remapper`: `gradlew installDist`, затем `remapper map --out out\global` →
   `mappings.hpp`, `mappings.json`.
3. `jvm-native`: `cmake -S . -B build -A x64` подхватывает вывод remapper и
   генерирует обёртки игры `sz_game.hpp`.
4. `jvm-tools`: чтение работающей игры (`sz.cmd`), сверка результатов пробы
   `jvm-native`.

Подробности, настройки и проверки — в README каждой папки.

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
