# Ленивый загрузчик E629 JAR

`java/szdeob/runtime/E629ArchiveLoader.java` — Java 9 `URLClassLoader` для JAR,
созданных `szdeob encode`. Класс ищется по `MD5(internalName UTF-8 + salt)`;
его зашифрованная запись передаётся в штатный `defineClass` целевой JVM.
Дешифровки Java-кодом и обхода парсера нет. Обычный HotSpot не понимает эти
записи.

```java
try (E629ArchiveLoader loader = new E629ArchiveLoader(
        new File("library-e629.jar"), saltHex, parentLoader)) {
    Class<?> type = Class.forName("example.Library", false, loader);
}
```

`saltHex` — 16 байт соли из таблиц конкретной сборки (`tables.decoder()._salt`),
представленные 32 hex-символами. Сам загрузчик тоже нужно заранее преобразовать
и определить в target. Конструктор не определяет классы библиотеки; superclass,
interfaces и остальные зависимости загружаются по мере обращения. Как у
обычного `URLClassLoader`, поиск сначала передаётся parent.

Ресурсы и `META-INF/services` обслуживает `URLClassLoader`. Для services
передавайте этот loader в `ServiceLoader.load(Service.class, loader)` либо
устанавливайте соответствующий thread context loader на уровне вызывающего
кода. Сам загрузчик не меняет context loader.

Пакеты получают атрибуты и sealing из manifest, классы — `CodeSource` JAR и
обычный protection domain `SecureClassLoader`. Поддерживаются неподписанные
архивы упаковщика; исходные подписи и signers после преобразования не
сохраняются. Закрытие освобождает оба JAR handle; уже определённые классы
сохраняются, новые определения после close дают `ClassNotFoundException`.

Это загрузчик одного архива, а не classpath-менеджер. При нескольких
загрузчиках их связи задаёт вызывающий код. Он также не преобразует обычные
class-bytes, которые сама библиотека генерирует во время работы.

## Воспроизводимая проверка

Из `class-repairing`:

```powershell
.\.venv\Scripts\python.exe -m tools.verify_library_loading
.\.venv\Scripts\python.exe -m tools.verify_library_loading --target-pid (Get-Process stalzonew).Id --out out/library-loading-target
```

Стенд компилирует собственную библиотеку под Java 9 с `-g`: интерфейс,
абстрактный superclass, provider, класс с наблюдаемым static initializer и
проверочный класс. В JAR добавляются sealed manifest, service descriptor и
ресурс. Обычный JAR должен вернуть `42` в HotSpot с `-Xverify:all`.

Для отдельной проверки Java loader используется локальная копия архива с
обычными class-bytes под теми же hash-именами. Она проверяет lookup, services,
resource, sealing, code source, ленивую инициализацию, два независимых loader
и поведение после close. Этот тест не подтверждает расшифровку E629.

При `--target-pid` новая DLL-проба передаёт target только зашифрованный bootstrap
loader. Тот открывает настоящий E629 JAR и выполняет те же проверки в двух
собственных loader. Bootstrap компилируется с `-g:none`, в сгенерированной копии
его метод располагается перед конструктором: это удерживает узкие `ldc`
константы под пределом текущего encoder. Ошибка remap `ldc` ещё не исправлена
этой работой; перестановка деклараций не является её общим решением.

Результат и hashes сохраняются в `out/<каталог>/report.json` и отдельном
подкаталоге `run_id`. Каждый старый отказ остаётся в своём подкаталоге.

## Проверка 28 ноября 2026

Финальный прогон `5f27c1cdbea2` — PASS: original, локальный hashed lookup и
target PID 13336 вернули `42`. Target загрузил один bootstrap E629 размером
7 168 байт, затем все пять классов библиотеки по мере обращения. Проверки
выполнены в двух отдельных loader, завершение native-пробы подтверждено
`protected_class: done in 14530 ms` и `all steps finished`.

- JVM SHA-256: `39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
- Исходник loader SHA-256: `1cfa7d22f3499de8d1d21577d97f27cb9314bd7e9e1ed2020dd9635a7e428a98`.
- Входной JAR: `42389b28d743f0ade68019e2d88da1dbc173f364e40f183779a7a43a3db2285f`.
- E629 JAR: `ef6bcda11f1b94c938f522625a6a2957e1b8b7022ddc7fa28ecc1d7a3eaf7353`.
- Native DLL: `c3c12e910a10ab0e460ac4aea1ac1e65f17296246e7bbece56699309b335d792`.

Предыдущий успешный прогон `f56fec293633` с тем же исходником loader сохранён
в своём подкаталоге. Повтор использует новые имена package, поэтому hashes
сгенерированной библиотеки и DLL отличаются.

Это интеграционная проверка своего пятифайлового fixture, не подтверждение
произвольной сторонней библиотеки. Три предшествующих отказа сохранены в
`out/library-loading-target/{cc05806ecb3b,96cc25e8e48b,d7e9b36e88d9}/report.json`:
encoder отвергал `ldc`, чей CP-index после remap превышал 255. Игра в этих
трёх случаях не получала bootstrap, ошибка происходила при сборке DLL.
Финальный успешный bootstrap не устраняет этот общий пробел encoder.

После повторного PASS `5f27c1cdbea2` удалены только два дублирующих лога
предыдущего успешного `f56fec293633/probe-0`: `probe.log` и
`protected-class-probe.txt`. Их содержимое сохранено в предыдущем
`report.json`; входы, исходники, архивы и DLL не удалялись. Логи текущего PASS
и диагностика трёх нерешённых отказов `ldc` оставлены.
