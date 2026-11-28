# Свои классы в формате STALZONE (E629)

Обратный путь к восстановлению: обычный class-file → запись E629 → шифротекст,
который понимает только JVM игры. Таблицы берутся из `data/jvm_tables.json`
для установленного `jvm.dll`; для упаковки игра не нужна.

## Упаковка

Из `class-repairing`:

```powershell
& '<папка JDK 17>/bin/javac.exe' --release 9 -g -d out/own-classes C:/path/MyClass.java
python -m szdeob encode out/own-classes --out out/own-e629.jar
```

Вход — один `.class`, каталог классов (рекурсивно, только `.class`) или обычный
JAR. У JAR остальные записи (manifest, `META-INF/services`, ресурсы) копируются
побайтно под исходными путями. Оригиналы не меняются.

Выход — архив, а не исполняемый JAR для `java -jar`:

- записи под именами `md5(internal_name + salt)`, включая synthetic
  helper-классы, созданные понижением лямбд;
- `META-INF/szdeob-records.json` — внутренние имена, имена записей и SHA-256
  целевой JVM. Helper-классы каждого входного класса идут раньше его основной
  записи; зависимости между входными классами не сортируются.

Перед публикацией каждая запись расшифровывается и проходит `restore_class()` с
проверкой имени; только потом архив атомарно заменяет прежний результат. Это
проверка формата, а не исполнения. Отклоняются с конкретной причиной (ошибка
содержит `input.jar!/entry.class`): дубликаты классов и записей, коллизии
ресурсов с E629-записями, подписанные JAR, `META-INF/INDEX.LIST`,
multi-release JAR и занятый путь `META-INF/szdeob-records.json`.

Из Python: `szdeob.encoder.encode_class_records(class_bytes, tables)` возвращает
основную запись и helper-записи (внутреннее имя, имя записи, шифротекст);
`encode_class_record()` — обёртка для входа ровно с одной записью.

## Загрузка в игру

Сам архив к работающему загрузчику не подключается. Два пути:

- **Проба `jvm-native`** принимает обычный `.class` при сборке и встраивает
  только зашифрованные записи. Из `jvm-native`:

  ```powershell
  cmake -S . -B build -DSZ_JVM_PROBE_TAG=own001 -DSZ_JVM_PROBE_CLASS=C:/path/MyClass.class
  cmake --build build --config Release
  Set-Content build/Release/probe-steps.txt protected_class
  ./tools/load-probe.ps1 -ProcessId (Get-Process stalzonew).Id -DllPath ./build/Release/sz_jvm_probe_own001.dll
  Get-Content build/Release/protected-class-probe.txt
  ```

  Каждой пробе — новый тег и новое бинарное имя класса: повторно определить то
  же имя в том же `ClassLoader` нельзя. Суперклассы и интерфейсы должны быть
  уже доступны загрузчику: проба соседние class-файлы не подгружает. Патчи
  байткода (`SZ_JVM_PROBE_BYTECODE_PATCH`, `_EDIT`, `_EDITS_FILE`) описаны в
  [README jvm-native](../../jvm-native/README.md).
- **Целая библиотека** — ленивый загрузчик
  [`E629ArchiveLoader`](../runtime/README.md): классы, ресурсы и services
  определяются по мере обращения.

## Что поддерживается

- class-file версий 45–53 (до JDK 9);
- поля, методы, конструкторы (перегрузки, `this(...)`), `<clinit>`,
  абстрактные и native методы, интерфейсы (до 60), обработчики исключений;
- все 202 стандартных опкода, включая `wide`, оба switch, `jsr`/`ret`
  (version 49), `invokeinterface`, `multianewarray`, мониторы. Узкий `ldc`
  расширяется в `ldc_w`, переходы — в защищённую длинную форму, если смещения
  не помещаются; metadata BCI и `StackMapTable` пересчитываются;
- распространённые атрибуты, аннотации (в том числе type annotations) и
  отладочные таблицы. Неизвестные атрибуты копируются как opaque bytes на всех
  уровнях; CP-ссылки внутри них не перенумеровываются;
- понижение ASM до кодирования: `StringConcatFactory.makeConcat*` → обычные
  инструкции; `LambdaMetafactory.metafactory` и проверенная форма
  `altMetafactory` (serializable) → synthetic helper-классы; LDC `MethodHandle`
  и `MethodType` → вызовы `MethodHandles.lookup()` и
  `MethodType.fromMethodDescriptorString()`;
- length-preserving патч байткода по имени и дескриптору метода и ASM-правки по
  индексу инструкции (константы, вызовы, поля, типы, переходы к существующим
  StackMap frame).

Не поддерживается:

- CP-теги 15–20 в защищённой кодировке и произвольные bootstrap-методы
  (`invokedynamic` вне перечисленных понижений). Формы этих тегов в парсере
  измерены, но в энкодер не подключены: см. [parser-trace.md](parser-trace.md);
- `max_stack > 0x3FF`, `max_locals > 0xFFFF`, больше 60 интерфейсов;
- вставка и удаление произвольного кода с новыми метками и frame;
- классы, которые JDK или библиотека создаёт во время работы (например,
  `GeneratedSerializationConstructorAccessor` при десериализации лямбды): они
  приходят в загрузчик обычными class-bytes и отвергаются
  (`Incompatible magic value`). Офлайн-энкодер их не видит; для них нужен
  перехват на пути определения класса внутри игры.

## Проверка

```powershell
python -m unittest discover tests
python -m tools.verify_encoding --out out/encoding-local
python -m tools.verify_encoding --target-pid (Get-Process stalzonew).Id --out out/encoding-target
```

`--case <имя>` (можно повторять) гоняет один fixture. Стенд компилирует
fixtures из `tests/fixtures/encoding` (`--release 9 -g`), редкие инструкции
генерирует ASM. Исходный и восстановленный классы запускаются с
`-Xverify:all` и должны вернуть `42`. С `--target-pid` игра получает только
зашифрованные записи через DLL-пробу; перед загрузкой проверяются имя процесса
и hash `jvm.dll`. Отчёт — `out/<каталог>/report.json` (команды, hash входов,
кода, JVM и DLL, результат каждой стадии), копия — в подкаталоге прогона.

Последний известный результат: все 17 fixtures проходят локально;
в игре 16 из 17 возвращают `42`, `DynamicFeatures` падает на классе,
созданном во время работы (см. выше).

## Особенности формата, найденные проверкой

- **lookupswitch.** У него три архивные формы; `f3` — быстрая форма, которую
  JVM создаёт сама, и verifier её отвергает. Для своих классов кодируется
  `c8`, `ee`/`f3` остаются только для чтения живых форм.
- **castore / sastore.** Обработчики обоих делают одинаковую 16-битную запись,
  поэтому эмуляция их не различает. Verifier считает `2a` castore, `bd`
  sastore. В архиве игры у них общая кодировка, поэтому при восстановлении тип
  выбирается по массиву на стеке (`szdeob.ArrayStores`).
- **float в пуле.** Variant `00` давал неточное значение (`7/3`) и терял знак у
  `+0` и `+Infinity`; энкодер выбирает аддитивный variant `EF`, проверенный в
  игре. Модель variant `00` в декодере не считается проверенной на всех битах.
