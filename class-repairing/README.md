# class-repairing — восстановление классов STALZONE

Восстанавливает из файлов клиента обычные class-файлы и чистит их:

- `classes.jar` — классы игры, включая 23 семейства по 10 вариантов;
- `libs.jar` — библиотеки игры;
- `win64/java/lib/modules` — классы JDK игры.

Всё делается статически, игра для сборки не нужна. Из рантайма один раз
берутся только таблицы шифра (`data/jvm_tables.json`); переснимать их нужно,
только если сменился `jvm.dll`.

```
python -m szdeob build
```

Результат: `out/final.jar` и `out/variants/<n>/final.jar`. Обратный путь — свои
классы в формат игры (`python -m szdeob encode`) — в [docs/encoding.md](docs/encoding.md).

## Установка

Всё ниже, кроме JDK 17 и Python, делает `..\setup.ps1` из корня репозитория.
Вручную:

- Python 3.12+; конвейеру хватает стандартной библиотеки, `requirements.txt`
  нужен только для `tools/`.
- JDK 17: `SZDEOB_JDK`, по умолчанию самый новый
  `C:\Program Files\Eclipse Adoptium\jdk-17*`.
- narumi (коммит `aec685c`) и Maven 3.9.9
  ([`apache-maven-3.9.9-bin.zip`](https://archive.apache.org/dist/maven/maven-3/3.9.9/binaries/),
  распаковать в `third_party\apache-maven-3.9.9`):

  ```
  git clone -c core.longpaths=true https://github.com/Diobf/Deobfuscator third_party\Deobfuscator
  git -C third_party\Deobfuscator checkout aec685c
  set JAVA_HOME=<папка JDK 17>
  cd third_party\Deobfuscator
  ..\apache-maven-3.9.9\bin\mvn.cmd -DskipTests install
  ```

  Java-часть `szdeob/java/src` конвейер компилирует сам, classpath берёт у Maven.
- Необязательно — декодер на Rust (шифр примерно в 60 раз быстрее, перевод
  записи в class-файл — в 15 раз):

  ```
  cargo build --release --manifest-path native\archive_cipher\Cargo.toml
  ```

  Без DLL работает та же реализация на Python; она остаётся эталоном. Шифры
  сверяются на пробной записи при загрузке, первая переведённая запись каждого
  процесса — с Python; записи, которые Rust не восстановил целиком, разбирает
  Python. `SZDEOB_NATIVE=0` выключает Rust для перевода записей.

## Команды

| команда | что делает |
|---|---|
| `python -m szdeob build` | все стадии; неизменные (код, вход, параметры) пропускаются |
| `... build --to structure` / `--from transform` | остановиться после стадии / перезапустить с неё |
| `... build --force` / `--clean` / `--no-cache` | пересобрать всё / сначала удалить выходы / не трогать кэши проверок и narumi |
| `python -m szdeob stages` | список стадий |
| `python -m szdeob tables [--snapshot]` | какие таблицы сохранены / переснять их из запущенной игры |
| `python -m szdeob regress [--rev HEAD]` | сравнить декодер с закоммиченным |
| `python -m szdeob encode <.class/jar/папка> --out <jar>` | свои классы в архив E629 |
| `python -m unittest discover tests` | тесты (игра не нужна) |

## Стадии

| № | имя | выход | суть |
|---|---|---|---|
| 01 | `restore` | `out/stages/01-restored.jar`, `01-libs.jar`, `01-jdk.jar` | расшифровка и декодирование записей; ресурсы копируются как есть. `castore`/`sastore` выбираются по типу массива (в архиве у них общая кодировка), `nop` защиты удаляются. Библиотеки и JDK нужны narumi для фреймов и стадии 06 для проверки |
| 02 | `variants` | `02-with-variants.jar`, `variants/<n>/raw.jar` | 23 семейства `<имя>_$$ext$0..9`, все 230 вариантов; в базовый jar идёт вариант `SZDEOB_VARIANT` (0) |
| 03 | `structure` | проверки | разбор, имена, modified UTF-8, циклы наследования, ASM `BasicVerifier`, `javap -c -p` для базы и вариантов; при отказе сборка падает со списком |
| 04 | `transform` | `04-transformed.jar` | narumi: `StringDatInlineTransformer` (`strings.dat` → `ldc`), `UniversalFlowTransformer`, затем `NopCleanTransformer` и `EmptyTryCatchTransformer` |
| 05 | `cleanup` | `05-cleanup.jar` | необязательная (`SZDEOB_CLEANUP=1`): NumberStrategy, FieldAccessor, UniversalNumber, DeadStrategy |
| 06 | `verify` | `out/final.jar`, `variants/<n>/final.jar` | проверки 03 на итоговых jar; не осталось чтений `strings.dat` с константным индексом; Procyon на трёх самых больших классах (`config.PROCYON_SAMPLE`; без `recaf.jar` пропускается); загрузка и верификация каждого класса в HotSpot (допустимы только ссылки на серверные классы); сравнение с прошлой сборкой (`SZDEOB_PREVIOUS`) |

Варианты проходят 04–06 отдельно, базовый jar подключается как библиотека.
Отчёты — `out/reports/<стадия>.json` и `summary.json` (сколько классов вошло,
вышло, изменено, отклонено и почему), логи narumi — `out/logs/`.

Сборка детерминирована: записи отсортированы, время ZIP фиксировано. Кэши в
`out/cache/` ключуются SHA-256 кода, входов и параметров: неизменные стадии
пропускаются, проверки и narumi повторяются только для изменившихся классов
(narumi — для всех, если их больше 20 %, `SZDEOB_INCREMENTAL_LIMIT`). `--clean`
оставляет кэши проверок и narumi.

Сборка идёт с пониженным приоритетом и оставляет одно ядро свободным: рядом с
игрой она уступает процессор (`SZDEOB_PRIORITY=normal` — полная скорость).
Базовый jar идёт одной JVM narumi (`SZDEOB_NARUMI_HEAP`, `6g`), варианты — по
`SZDEOB_NARUMI_JOBS` (3) JVM с кучей `SZDEOB_VARIANT_HEAP` (`1g`).

## Другие входы

**Рантайм-режим** — классы из запущенной игры вместо архива: `..\sz.cmd build-runtime`
из корня. Он выгружает все загруженные классы (`sz class-dump --all`, около
8 минут) и запускает конвейер с `SZDEOB_RUNTIME_JAR=<выгрузка>` и
`SZDEOB_OUT=out-runtime`. Стадия 01 берёт классы из выгрузки, ресурсы
(`strings.dat`) — из архива, библиотеки и JDK для narumi восстанавливает
как обычно; классы библиотек из выгрузки отбрасываются. Вариантов нет
(`VARIANT_COUNT` = 0): в выгрузке тот вариант каждого семейства, который
загрузила игра. Сравнение с прошлой сборкой отключено — загружена только часть
классов.

RU-клиент — тот же `jvm.dll` и таблицы, свои имена классов и ключ
`strings.dat` (расшифровщик строк находится сам):

```
set SZDEOB_GAME=C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_ru
set SZDEOB_OUT=out-ru
python -m szdeob build
```

Отдельно `libs.jar` или JDK (`...\win64\java\lib\modules`, 17 332 защищённые
записи, которых не видит `jimage list`) — без стадий строк и flow:

```
set SZDEOB_ARCHIVE=...\bin_global\libs.jar
set SZDEOB_OUT=out-libs
python -m szdeob build --to structure
```

## После обновления клиента

1. `python -m szdeob tables`. Если `jvm.dll` тот же — просто `build`. Новые
   имена обфусцированных классов стадия 06 видит (`same_client: false`) и не
   считает старые потерянными.
2. Если `jvm.dll` новый — запустить игру и `python -m szdeob tables --snapshot`.
   Снимок откажется, если не сойдутся RVA таблиц или константы декодера
   (`szdeob/decoder/class_archive.py`, `restore_class.py`) или
   `config.SUPPORTED_JVM_SHA256`; их нужно обновить. Таблицы проверяются: это
   перестановки, шифр согласован, 90 % выборки записей декодируется. Затем —
   `python -m tools.verify_opcodes`.

## Структура и настройки

| путь | что там |
|---|---|
| `szdeob/` | CLI, стадии (`stages/`), декодер формата (`decoder/`), энкодер (`encoder.py`), чтение памяти игры для `tables --snapshot` (`runtime/`), Java-часть (`java/src/`); Java-часть — под GPL-3.0, см. [корневой README](../README.md#лицензия) |
| `native/archive_cipher/` | шифр и перевод записей на Rust (DLL с C-интерфейсом через `ctypes`) |
| `data/jvm_tables.json` | таблицы шифра и парсера, ключ — SHA-256 `jvm.dll` |
| `runtime/` | ленивый загрузчик E629 JAR, см. [runtime/README.md](runtime/README.md) |
| `tools/` | сверка опкодов с интерпретатором игры (`verify_opcodes`), стенды E629 (`verify_encoding`, `verify_library_loading`), трассировка парсера (`trace_e629_parser`) |
| `tests/` | тесты `unittest` и Java-fixtures |
| `docs/` | [encoding.md](docs/encoding.md) — E629 для своих классов; [parser-trace.md](docs/parser-trace.md) — нативный парсер; [RESULT_OPCODE_VERIFICATION.md](docs/RESULT_OPCODE_VERIFICATION.md) — сверка опкодов |
| `third_party/`, `out*/`, `local/` | narumi, Maven, выходы и локальные файлы; в git не входят |

Пути — в `szdeob/config.py`, переменные окружения их перекрывают:
`SZDEOB_GAME`, `SZDEOB_ARCHIVE`, `SZDEOB_LIBS`, `SZDEOB_GAME_JDK`, `SZDEOB_JVM`,
`SZDEOB_PROCESS`, `SZDEOB_JDK`, `SZDEOB_MAVEN`, `SZDEOB_NARUMI`, `SZDEOB_OUT`,
`SZDEOB_PROCYON` (`recaf.jar`), а также упомянутые выше параметры сборки.
