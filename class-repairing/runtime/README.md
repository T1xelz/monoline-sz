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

При `--target-pid` новая DLL-проба передаёт игре только зашифрованный
bootstrap-loader. Тот открывает настоящий E629 JAR и выполняет те же проверки
в двух своих loader.

Результат и hashes сохраняются в `out/<каталог>/report.json` и в подкаталоге
прогона.

Последний известный результат: исходный JAR, локальный hashed lookup и игра
вернули `42`; игра загрузила bootstrap, затем все пять классов библиотеки по
мере обращения. Это проверка собственного fixture, а не произвольной
сторонней библиотеки.
