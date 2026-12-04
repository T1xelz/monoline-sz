# Пакетный patch методов класса

Реализовано 2026-11-30: `jvm-tools/sza/class_patch.py`, команды `sz patch` и
`sz restore`. Вход — стандартный изменённый `.class`; цель — явно названный
класс системного загрузчика в работающем клиенте.

## Использование

Из `jvm-tools`:

```powershell
./sz.cmd patch --pid 4884 --class org.lwjgl.Version --from EditedVersion.class
./sz.cmd patch --pid 4884 --class org.lwjgl.Version --from EditedVersion.class --apply
./sz.cmd patch --pid 4884 --class org.lwjgl.Version --from EditedVersion.class --method getVersion
./sz.cmd restore out/patches/<backup>.json --pid 4884
```

Без `--pid` используется существующий default target: `SZ_TARGET` или
`stalzonew.exe`. Глобальный `-p` тоже работает. Имя внутри входного `.class`
должно совпадать с `--class`; точки и слеши в аргументе допускаются. Версия
class-файла и схема сохраняются: редактировать живой дамп с его исходной
версией либо компилировать под соответствующий target, не под текущий JDK default.

`--method` выбирает один метод; при перегрузках добавить `--descriptor '()I'`.
По умолчанию рассматриваются все изменённые методы, неизменённые и native/abstract
не записываются. Отчёт содержит `unchanged`, `ready`, `blocked` с причинами.
При любом blocked весь apply отклоняется, готовые части молча не применяются.

`--backup file.json` задаёт путь вместо автоматического `jvm-tools/out/patches/`.
Существующий backup не перезаписывается. `--classpath dependency.jar` (повторяемый)
передаёт стандартные зависимости проверяющему HotSpot. До 64 недостающих
зависимостей автоматически выгружаются из текущего runtime только во временный
верификационный jar; игровые архивы не распаковываются. Если dependency нельзя
выгрузить/проверить, patch отклоняется. `--loader 0x...` уточняет ClassLoaderData
из отчёта, а не Java ClassLoader oop; reader пока перечисляет системный загрузчик.

## Гарантии проверки и границы

- Методы сопоставляются по имени и дескриптору, с точными Method*/ConstMethod*
  из `JavaRuntime`. Прежний поиск по совпадению байткода удалён; overpass не
  сдвигает пары адрес/описание.
- CP сопоставляется рекурсивно по значению, включая Class/NameAndType/member refs.
  Новые используемые константы и неподдерживаемые opcode отклоняются.
- Иерархия, версия, поля/ConstantValue, сигнатуры, модификаторы и поддерживаемые
  атрибуты должны совпадать. Неизвестные семантические атрибуты отклоняются;
  source/debug атрибуты не переносятся. `<clinit>` повторно не запускается.
- Новое protected-тело должно помещаться в исходное место, max_stack/max_locals
  не увеличиваются. Методы с handlers/stack maps допускаются, только если после
  CP-remap и переноса BCI в protected-код их таблицы побайтно совпадают с живыми.
  Таблицы не записываются; изменение их формы/смещений отклоняется. При наличии
  таблиц расширение ldc в ldc_w пока отклоняется. Неиспользуемое место заполняется ведущими protected nops, поэтому
  в конце не остаются обрезанные старые инструкции. Для switch сохраняется
  выравнивание либо выдаётся отказ.
- Предварительный class-файл строится из локального overlay будущих байт поверх
  текущей JVM. Именно этот полный результат проходит существующие
  ASM/CAFED00D + BasicVerifier и настоящий внешний HotSpot verifier. До успеха
  обеих проверок нет live-записей. Само encode/decode round-trip не считается
  проверкой типов и StackMapTable.
- Бэкап содержит время создания процесса, PID, executable, JVM base/SHA-256,
  Klass/loader, Method*/ConstMethod*, исходные/новые байты и ожидаемый декод.
  Исходные handlers/stack maps тоже сохраняются и проверяются перед apply/restore.
  Restore отклоняется при другой сессии процесса, пересозданном методе,
  изменившихся байтах или появившемся JIT-коде.
- Apply/restore переиспользуют один runtime и один writer handle. Guard/readback
  читаются вне snapshot, эмулятор метаданных обновляется. После apply сверяются
  полные байты и декод новых тел. При частичной ошибке записи делается обратная
  запись затронутых методов и её проверка; конфликтующий чужой patch не затирается.

Это **не атомарная VM-транзакция**. Между проверками Java-потоки/JIT могут
продолжать работу; `_code=0` не доказывает отсутствие активных кадров или старых
инлайнов в callers. Автоматического safepoint и согласования compilation jobs
пока нет. Проверенный сценарий — холодные диагностические методы с явным вызовом.
Текущий JIT-код отклоняется, а ручной `--deopt` больше не меняет entries/flags.
Прежний `COMPILED_FLAG=0x10` был ACC_FINAL и удалён. Prefix-deopt оставлен только
как диагностика; его `--apply` отклоняется. Полное снятие ограничений требует
отдельного VM-механизма, описанного в [архитектуре](live-class-edit-design.md).

## Живой прогон

Вход: `jvm-tools/out/live-println/verifier-research/Version-two-methods.class`,
SHA-256 `05d7ce67bea6b86bb73adf1d94e1d2c584115159bae59b8dac0389014ba99fcf`.
Он создан из текущего `dump_live_class` с заменой Code у `main` и `getVersion`,
CP сохранён: main → println литерала #201, getVersion → возврат строки #178.
Цель PID 4884; JVM SHA-256:
`39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.

Ожидалось: применить два метода одним пакетом, получить println и изменённый
return, восстановить оба метода, сохранить работающий клиент. Фактический результат
совпал. Команды из корня проекта (PID/имена копий DLL для нового прогона заменить):

```powershell
./jvm-tools/sz.cmd patch --pid 4884 --class org.lwjgl.Version --from jvm-tools/out/live-println/verifier-research/Version-two-methods.class --apply
Copy-Item jvm-native/build/Release/sz_jvm_println_probe.dll jvm-tools/out/class-patch-live/batch-probe-20261130-1.dll
./jvm-native/tools/load-probe.ps1 -ProcessId 4884 -DllPath jvm-tools/out/class-patch-live/batch-probe-20261130-1.dll
Get-Content jvm-tools/out/class-patch-live/batch-probe-20261130-1.log
./jvm-tools/sz.cmd restore jvm-tools/out/patches/20261130T164743-4884-e0849daa.json --pid 4884
```

ASM и HotSpot: `ok`, автоматически добавлен `Version$BuildType`. Общий backup:
`jvm-tools/out/patches/20261130T164743-4884-e0849daa.json`. Apply: changed=2,
verified=true. Native probe: `Version.main returned`,
`Version.getVersion returned "lwjgl"`, `detached`, `invocation passed`.
В свежем `logs/client.log:16788`:

```text
[2026-11-30 18:48:01] [sz_println_probe/INFO] [SO] lwjgl.org
```

Restore: restored=true, changed=2, verified=true. Исходные тела 21 и 6 байт
восстановлены, PID 4884 жив и Responding=true. Последние результаты сохранены в
`jvm-tools/out/class-patch-live/{apply.log,restore.log,batch-probe-20261130-1.log}`.
DLL остаётся загруженной до выхода игры; worker завершён. В Git не добавлялись
ни `.class`, ни бэкапы, ни игровые данные/логи. Чужие файлы не удалялись.

## Регрессии

`jvm-tools/.venv/Scripts/python.exe -m unittest discover -s jvm-tools/tests`:
57/57. `python -m sza.live_patch --self-test` из jvm-tools: 19/19 плюс прежние
asserts. Включены CP remap, точные адреса после overpass, сохранение final,
запрет compiled apply, два метода/фильтр/повторный no-op, preview без записи,
неверная сессия/диапазон, общий backup/restore, отказ HotSpot и partial-write rollback.
Native `sz_jvm_println_probe` пересобран, затем проверен живым вызовом выше.

Расширение совместимых таблиц: 13 тестов `test_class_patch.py` проходят, включая
ветвление с ведущими nops, перенос Object/catch_type при перестановке CP и отказ
при изменённых таблицах. Дополнительный контроль без записи в игру: JDK 17
`javac --release 8` собрал `ConditionalFixture.choose(int)`; изменение константы
прошло production Code serializer и `preview_class`, ASM и HotSpot: `ok`.
Исходная память mock-runtime осталась неизменной. Воспроизведение из `jvm-tools`:
`.venv/Scripts/python.exe out/metadata-preview-control.py`; вход и результат
сохранены в `out/metadata-preview-control/`. Этот контроль проверяет метаданные
и overlay, но не расширяет подтверждённый живой сценарий выше.
