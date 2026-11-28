# Упаковка библиотек в E629

Из `class-repairing`:

```powershell
.\.venv\Scripts\python.exe -m szdeob encode library.jar --out out/library-e629.jar
.\.venv\Scripts\python.exe -m unittest discover -s tests -v
```

Входной обычный JAR теперь поддерживается вместе с прежними `.class` и
каталогом классов. Все `.class` проходят существующий encoder, включая
создаваемые им helper-записи. Остальные записи JAR (manifest, services, бинарные
ресурсы) сохраняются побайтно и под исходными путями. Пустые ZIP-каталоги не
нужны. Режим каталога по-прежнему выбирает только `.class`.

Выход — архив E629 с `META-INF/szdeob-records.json`, а не обычный исполняемый
JAR для `java -jar`. Для ленивого определения классов, ресурсов и services
реализован [E629ArchiveLoader](../runtime/README.md); его интеграционная
проверка в target завершилась результатом `42`.
Каждая зашифрованная запись перед публикацией восстанавливается; только после
этого архив атомарно заменяет результат. Проверяются дубликаты исходных ZIP-
записей, имён классов, helper-записей и коллизии ресурсов с E629-entry.

Подписанные JAR, `META-INF/INDEX.LIST`, multi-release entries и занятый путь
`META-INF/szdeob-records.json` отвергаются с конкретной причиной до публикации.
Для подписей нужна отдельная политика переподписания/удаления; для multi-release
— выбор записей под версию target. Молчаливое копирование этих метаданных
создало бы неверный результат. Ошибка класса содержит `input.jar!/entry.class`.

## Проверка 28 ноября 2026

28 unit-тестов — PASS (включая 14 тестов упаковщика). Проверены перенос
manifest/services/бинарных данных, детерминированность, коллизии, дубликаты,
повреждённый ZIP/класс и сохранность прежнего результата при ошибке.

Реальная локальная библиотека:

```powershell
.\.venv\Scripts\python.exe -m szdeob encode third_party/apache-maven-3.9.9/lib/aopalliance-1.0.jar --out out/encoding-library/aopalliance-e629.jar
```

- Вход SHA-256: `0addec670fedcd3f113c5c8091d783280d23f75e3acb841b61a9cdb079376a08`.
- Таблицы target JVM: `39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
- 9 E629-записей и 1 исходный ресурс (manifest).
- Архив E629 SHA-256: `15deb7efa0bc976d9f9e73cae310620f73af227131cc5600f4fc155226a8174e`.
- Восстановленный JAR: `c2d7d8c2bb032a1445590ff5078c3101b6a0c67498b1bedfddc843f1c7ef1648`.
- Независимый `szdeob.Verify` (HotSpot 17.0.20.1) загрузил, связал и проверил
  все 9 классов оригинала и восстановления: одинаковые девять `ok`.
- Данные и скрипт отдельной проверки: `out/encoding-library/report.json` и
  `check.py`. Загрузка этой библиотеки целиком в target ещё не проверена.

`commons-cli-1.8.0.jar` остановился на явной проверке multi-release JAR; это
не результат проверки его классов или опкодов.

## Свежая проверка динамики

```powershell
.\.venv\Scripts\python.exe -m tools.verify_encoding --case DynamicFeatures --target-pid 14968 --out out/encoding-current-dynamic
```

Прогон `ca93aada870f`, тот же SHA-256 JVM. Оригинал, round-trip и восстановленное
исполнение — PASS. В target основной класс и семь E629 helpers определены,
основной класс инициализирован. Ожидалось `42`, фактически десериализация дала
`ClassFormatError: Incompatible magic value 48302` для создаваемого самой JDK
`jdk/internal/reflect/GeneratedSerializationConstructorAccessor2`. Полный
актуальный отказ сохранён в `out/encoding-current-dynamic/report.json`.
Это подтверждает необходимость преобразования runtime-generated class-bytes;
упаковка входного JAR данный путь не покрывает.

## Уборка исторических логов

Старые `out/exp/3g.log` и `6g.log` — завершённые эксперименты 18 ноября:
одинаковый вход `out/exp/in.jar`, 20 569 классов, StringDat 39 251 изменений,
UniversalFlow 191 529, EmptyTryCatch 171, успешное сохранение обоих выходов.
Вход SHA-256 `743b55e54a3f5b4a523746bd0e2f106ffb8a0618e0bba381d1e7b73b32016f88`.
Команда старого запуска в логах не сохранена; эти измерения не считаются
актуальной проверкой. Более поздний `6g.log` оставлен, дублирующий `3g.log`
удалён. Входы и оба выходных JAR сохранены. `full.log` относится к другому
входу (61 705 классов), поэтому также сохранён.
