# class-repairing — восстановление классов STALZONE

Восстанавливает из файлов клиента обычные class-файлы и чистит их:

- `classes.jar` — классы игры, включая 23 семейства по 10 вариантов;
- `libs.jar` — библиотеки игры;
- `win64/java/lib/modules` — классы JDK игры.

Всё восстанавливается статически, игра для сборки не нужна. Из рантайма один
раз берутся только таблицы шифра (`data/jvm_tables.json`). Снимать их заново
нужно, только если в обновлении сменился `jvm.dll`.

```
python -m szdeob build
```

Результат: `out/final.jar` и `out/variants/<n>/final.jar`.

## Структура

| путь | что там |
|---|---|
| `szdeob/` | конвейер: CLI (`__main__.py`), стадии, кэш, проверки |
| `szdeob/stages/` | стадии `s01_restore` … `s06_verify` |
| `szdeob/decoder/` | формат клиента: шифр записей (`class_archive.py`), перевод записи в class-файл (`restore_class.py`), чтение jimage (`jimage.py`) |
| `szdeob/encoder.py` | обратный конвейер для ограниченного набора собственных class-файлов: class-file → запись E629 → шифротекст с IV от имени класса |
| `szdeob/runtime/` | чтение памяти игры (только чтение) для `tables --snapshot` |
| `szdeob/java/src/` | Java-часть: runner narumi, проверки, трансформеры STALZONE |
| `native/archive_cipher/` | шифр записей и перевод записи в class-файл на Rust (DLL с C-интерфейсом, вызывается через `ctypes`) |
| `data/jvm_tables.json` | таблицы шифра и парсера, ключ — SHA-256 `jvm.dll` |
| `runtime/` | ленивый загрузчик JAR из E629-записей (`E629ArchiveLoader`), см. [runtime/README.md](runtime/README.md) |
| `tools/verify_opcodes.py` | сверка опкодов декодера с интерпретатором игры через эмуляцию в Unicorn (нужна запущенная игра) |
| `tools/verify_encoding.py`, `tools/verify_library_loading.py` | стенды class → E629 → class и загрузки библиотек, по желанию с исполнением в игре |
| `tools/trace_e629_parser.py` | локальная трассировка нативного парсера E629 (игра открывается только на чтение) |
| `tests/` | тесты `unittest` и Java-фикстуры для энкодера |
| `docs/` | формат E629 и результаты проверок (список ниже) |
| `third_party/` | narumi и Maven, собираются локально, в git не входят |
| `out*/`, `local/` | выходы сборки и файлы на этой машине, в git не входят |

## Установка

Нужны Python 3.12+ и JDK 17 (путь — `SZDEOB_JDK`, по умолчанию самый новый
`C:\Program Files\Eclipse Adoptium\jdk-17*`). Сам конвейер обходится стандартной библиотекой Python.
`requirements.txt` — только для `tools/verify_opcodes.py`.

Декодер на Rust (необязательно, но шифр становится примерно в 60 раз быстрее,
а перевод записи в class-файл — в 15 раз):

```
cargo build --release --manifest-path native\archive_cipher\Cargo.toml
```

Без DLL работает та же реализация на Python, только медленнее. Она остаётся
эталоном:
- **шифр:** при загрузке обе реализации сверяются на пробной записи, и сборка
  падает, если они расходятся. Какой шифр работал, видно в
  `out/reports/s01_restore.json` (`cipher`).
- **перевод записи** (`src/restore.rs`): Rust берёт все таблицы из
  `restore_class.py` (опкоды, трансформы, формулы операндов в виде таблиц на 65536
  значений). Он выдаёт только записи, которые восстановил целиком; всё остальное,
  включая имя класса, которое не прошло проверку, заново разбирает Python. Первая
  запись каждого процесса сверяется с Python. Таблицы для Rust кэшируются в
  `target/release/restore-tables-*.bin`. `SZDEOB_NATIVE=0` выключает Rust для
  перевода записей.

`szdeob.encoder.encode_class_records()` принимает стандартный class-file и
возвращает список записей: основной класс и, если понижение лямбд создало их,
synthetic helper-классы. `encode_class_record()` остаётся обёрткой для входа,
который создаёт ровно одну запись. Каждая запись содержит внутреннее имя,
имя архивного entry и шифротекст E629. Реализовано
преобразование полей и поддержанного набора атрибутов, интерфейсных ссылок,
аннотаций и отладочных таблиц; конструкторов с перегрузками и `this(...)`;
методов с базовыми и индексированными инструкциями, `wide`, ветвлениями, обоими
switch-видами, массивами, вызовами, `<clinit>` и обработчиками исключений.
`invokeinterface` и `multianewarray` проверены в игре на class-файле
`javac --release 9`. Metadata BCI переносится при расширении защищённых
инструкций. Доступен ограниченный length-preserving патч по имени и дескриптору
метода; произвольная вставка кода с пересчётом смещений ещё не реализована.

JDK 9 `StringConcatFactory.makeConcat` и `makeConcatWithConstants` предварительно
понижаются ASM до обычных инструкций. `LambdaMetafactory.metafactory` заменяется
synthetic helper-классами, которые также кодируются как E629-записи. LDC-константы
`MethodHandle` и `MethodType` заменяются вызовами `MethodHandles.lookup()` и
`MethodType.fromMethodDescriptorString()`. Проверенная форма
`LambdaMetafactory.altMetafactory` также поддержана с helper-классами. Неизвестные
пользовательские атрибуты сохраняются как opaque bytes на уровнях класса, поля,
метода и `Code`; CP-ссылки внутри такого payload не перенумеровываются без его
схемы. Пользовательские bootstrap-методы, CP-теги 15–20 и стандартные атрибуты,
которых ещё нет в реконструкторе, не поддержаны. Результат поддержанных форм проверяется
обратным декодированием и `restore_class()`; подтверждённые наборы дополнительно
проверяются в JVM и игре. Цель — все допустимые class-файлы JDK 9 и редактирование
их байткода — не достигнута.

narumi собирается один раз, коммит `aec685c` из `Diobf/Deobfuscator`:

```
git clone -c core.longpaths=true https://github.com/Diobf/Deobfuscator third_party\Deobfuscator
git -C third_party\Deobfuscator checkout aec685c
set JAVA_HOME=<папка JDK 17>
cd third_party\Deobfuscator
..\apache-maven-3.9.9\bin\mvn.cmd -DskipTests install
```

Maven 3.9.9 (`apache-maven-3.9.9-bin.zip` с
[archive.apache.org](https://archive.apache.org/dist/maven/maven-3/3.9.9/binaries/))
распаковывается в `third_party\apache-maven-3.9.9`. Другие пути
задаются через `SZDEOB_MAVEN` и `SZDEOB_NARUMI`. Конвейер сам компилирует
`szdeob/java/src` в `out/java/classes`, а classpath берёт у Maven
(`mvn -o dependency:build-classpath`).

## Команды

| команда | что делает |
|---|---|
| `python -m szdeob build` | все стадии; стадии с неизменными входом и кодом пропускаются |
| `python -m szdeob build --to structure` | остановиться после стадии `structure` |
| `python -m szdeob build --from transform` | перезапустить с `transform` (сама она выполняется принудительно) |
| `python -m szdeob build --force` / `--clean` | пересобрать всё / сначала удалить `out/` |
| `python -m szdeob stages` | список стадий |
| `python -m szdeob tables` | какие таблицы сохранены |
| `python -m szdeob tables --snapshot` | переснять таблицы из запущенной игры |
| `python -m szdeob regress [--rev HEAD]` | сравнить декодер с закоммиченным |
| `python -m szdeob encode <.class/jar/папка> --out <jar>` | преобразовать свои классы в архив E629 |
| `python -m unittest discover tests` | тесты (игра не нужна) |

## Документация

| файл | что там |
|---|---|
| [docs/encoding.md](docs/encoding.md) | свои классы в формате STALZONE: энкодер, загрузка в игру, границы |
| [docs/encoding-plan.md](docs/encoding-plan.md) | план полного преобразования стандартных классов и следующий этап |
| [docs/encoding-verification.md](docs/encoding-verification.md) | воспроизводимая проверка E629, корпус, результаты |
| [docs/encoding-libraries.md](docs/encoding-libraries.md) | упаковка библиотек в E629 |
| [docs/runtime-encoding-status.md](docs/runtime-encoding-status.md) | классы, которые JDK создаёт во время исполнения |
| [docs/parser-trace.md](docs/parser-trace.md) | трассировка нативного парсера E629 |
| [docs/RESULT_OPCODE_VERIFICATION.md](docs/RESULT_OPCODE_VERIFICATION.md) | сверка опкодов декодера с интерпретатором (`opcode-verification.json`) |

## Стадии

| № | имя | вход → выход | суть |
|---|---|---|---|
| 01 | `restore` | архив → `out/stages/01-restored.jar`, `01-libs.jar`, `01-jdk.jar` | расшифровка и декодирование каждой записи; ресурсы архива копируются как есть, кроме пустых заглушек `.class`. `castore`/`sastore` выбираются по типу массива (`szdeob.ArrayStores`): в архиве у них общая кодировка. `nop`, которыми защита забивает методы, удаляются (`szdeob.Nops`). Так же восстанавливаются библиотеки игры — `libs.jar` и JDK `lib/modules`: по ним narumi считает фреймы, а 06 проверяет классы |
| 02 | `variants` | → `02-with-variants.jar`, `out/variants/<n>/raw.jar` | находит 23 семейства `<имя>_$$ext$0..9`, декодирует все 230 вариантов, кладёт в базовый jar вариант `SZDEOB_VARIANT` (по умолчанию 0) |
| 03 | `structure` | проверки | разбор, имя записи, modified UTF-8, циклы наследования и вложенности, ASM, CAFED00D, ASM `BasicVerifier`, `javap -c -p`; для базы и каждого варианта. Ничего не исправляет: при отказе сборка падает со списком |
| 04 | `transform` | → `04-transformed.jar`, `variants/<n>/04-transformed.jar` | один прогон narumi: `StringDatInlineTransformer` (чтения `strings.dat` → `ldc`), затем `UniversalFlowTransformer`; в конце всегда `NopCleanTransformer` и `EmptyTryCatchTransformer`. Базовый jar идёт одной JVM (`SZDEOB_NARUMI_HEAP`, по умолчанию `6g`) |
| 05 | `cleanup` | → `05-cleanup.jar` | необязательная (`SZDEOB_CLEANUP=1`): NumberStrategy, FieldAccessor, UniversalNumber, DeadStrategy |
| 06 | `verify` | → `out/final.jar`, `variants/<n>/final.jar` | проверки стадии 03 на итоговых jar; 0 чтений `strings.dat` с константным индексом; Procyon на `1991819706`; загрузка и верификация каждого класса в HotSpot (`szdeob.Verify`, с `01-libs.jar`; допустимы только ссылки на классы, которых клиент не поставляет, — серверные); сравнение с прошлой сборкой |

Варианты проходят стадии 04–06 отдельно, по одному номеру варианта за запуск
narumi; базовый jar подключается как библиотека для иерархии и фреймов.

Отчёты: `out/reports/<стадия>.json` и `out/reports/summary.json` — сколько
классов вошло, вышло, изменено, отклонено и почему. Логи narumi — `out/logs/`.

## Другие входы

RU-клиент: те же таблицы (тот же `jvm.dll`), свои имена классов и свой ключ
`strings.dat`. Расшифровщик строк трансформер находит сам.

```
set SZDEOB_GAME=C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_ru
set SZDEOB_OUT=out-ru
python -m szdeob build
```

Отдельно `libs.jar` или классы JDK (без стадий строк и flow: в них нет
`strings.dat`):

```
set SZDEOB_ARCHIVE=...\bin_global\libs.jar
set SZDEOB_OUT=out-libs
python -m szdeob build --to structure
```

Для JDK `SZDEOB_ARCHIVE` указывает на `...\bin_global\win64\java\lib\modules`.
Классы JDK лежат там теми же защищёнными записями, что и в classes.jar:
17332 записи с именем `md5(имя + соль)` и тем же шифром. `jimage list` их не
показывает.

## После обновления клиента

1. `python -m szdeob tables`. Если `jvm.dll` тот же, достаточно
   `python -m szdeob build`.
2. При каждой сборке клиента защита заново раздаёт обфусцированным классам
   имена. Стадия 06 это видит (`same_client: false` в отчёте) и не считает
   старые имена потерянными.
3. Если `jvm.dll` новый, нужна запущенная игра и `python -m szdeob tables --snapshot`.
   Снимок откажется, если не сойдутся RVA таблиц (`szdeob/decoder/class_archive.py`,
   `szdeob/decoder/restore_class.py`), константы декодера в
   `szdeob/decoder/restore_class.py` или `config.SUPPORTED_JVM_SHA256` — их
   надо обновить под новую сборку. Опкоды декодера после этого сверяются
   командой `python -m tools.verify_opcodes`.

`data/jvm_tables.json` — таблицы шифра записей (salt, ключ, S-box, таблицы GF,
потоковая таблица) и девять таблиц подстановки парсера. Снимок проверяется:
таблицы должны быть перестановками, шифр согласован, и 90 % выборки записей
архива должны декодироваться.

## Детерминизм и кэш

Записи jar отсортированы, время ZIP фиксировано (`config.ZIP_DATE`). Jar
стадий пишутся без сжатия, `final.jar` — со сжатием.

| кэш в `out/cache/` | ключ | эффект |
|---|---|---|
| стадия (`<стадия>.json`) | SHA-256 кода стадии, входных файлов и параметров | стадия без изменений пропускается |
| `checks/` | SHA-256 байтов класса, код проверок, JDK | проверки повторяются только для новых классов |
| `narumi/` | SHA-256 класса, трансформеры, код Java, иерархия, `strings.dat`, библиотеки | narumi прогоняет только изменившиеся классы; если их больше 20 % (`SZDEOB_INCREMENTAL_LIMIT`) — все |

Восстановленные библиотеки (`01-libs.jar`, `01-jdk.jar`) переиспользуются, пока не
изменились их архив и код декодера (`out/cache/restore-<имя>.json`).

`--clean` удаляет выходы и отметки стадий, но оставляет `checks/` и `narumi/`.
`--no-cache` не читает и не пишет эти кэши.

## Скорость и нагрузка

Стадия `transform` прогоняет базовый jar одной JVM narumi: narumi сам загружает
все ядра, а деление jar на несколько JVM по замеру оказалось медленнее. Потом
варианты идут по `SZDEOB_NARUMI_JOBS` JVM за раз (по умолчанию 3, куча
`SZDEOB_VARIANT_HEAP`, `1g`); каждой JVM варианта отдаются только те классы
игры, libs и JDK, до которых дотягиваются классы варианта.

Сборка идёт с приоритетом ниже обычного (его наследуют все процессы Python и
Java), а декодирование оставляет одно ядро свободным, так что машина не
подвисает. Если рядом работает что-то тяжёлое, например игра, сборка уступает
ей процессор и идёт заметно дольше; `SZDEOB_PRIORITY=normal` — полная скорость.

## Настройки

Пути задаются в `szdeob/config.py`, переменные окружения их перекрывают:
`SZDEOB_GAME`, `SZDEOB_ARCHIVE`, `SZDEOB_LIBS`, `SZDEOB_GAME_JDK`, `SZDEOB_JVM`,
`SZDEOB_PROCESS` (для `tables --snapshot`), `SZDEOB_JDK`, `SZDEOB_MAVEN`,
`SZDEOB_NARUMI`, `SZDEOB_OUT`, `SZDEOB_VARIANT`, `SZDEOB_CLEANUP`,
`SZDEOB_PREVIOUS` (jar для сравнения в 06), `SZDEOB_NARUMI_JOBS`, `SZDEOB_NARUMI_HEAP`,
`SZDEOB_VARIANT_HEAP`, `SZDEOB_PRIORITY`, `SZDEOB_PROCYON` (`recaf.jar`).
