# jvm-native — библиотека `jvm_bridge` внутри процесса STALZONE

Статическая библиотека C++20 для своего кода внутри процесса игры. Через неё код:

- читает классы, поля и значения JVM игры, перечисляет методы;
- вызывает Java-методы из своего нативного потока;
- пишет поля и элементы массивов, держит ссылки, которые переживают GC;
- работает с классами игры через типизированные обёртки по выводу remapper;
- загружает свои классы в формате E629 и правит байткод своего класса.

JNI, JVMTI и чтение памяти извне не используются: в JDK 9 игры нет обычных
экспортов JNI, таблица JNI-функций переставлена протектором, JVMTI закрыт.
Все офсеты и адреса находятся при первом запуске по поведению и форме
загруженного `jvm.dll`; RVA и офсетов структур в коде нет (исключения —
в «Ограничениях»).

Только Windows x64 и MSVC.

## Структура

| путь | что там |
|---|---|
| `include/sz/jvm_bridge.hpp` | `sz_jvm_Runtime`: классы, поля, методы, чтение значений и коллекций |
| `include/sz/jvm_layout.hpp` | `sz_jvm_Layout` и поиск раскладки (`sz_jvm_discover_layout`) |
| `include/sz/jvm_attach.hpp` | `JavaVM`, `call_stub`, attach потока, вызов Java, запись полей, `sz_jvm_Global` |
| `include/sz/jvm_mapped.hpp` | `sz_jvm_Mapped`: поля, производные значения и методы игры по `mappings.hpp` |
| `include/sz/jvm_codec.hpp` | обратные кодеки `sz_jvm_encode` для записи закодированных полей |
| `include/sz/jvm_metadata.hpp` | чистые помощники: имена классов, дескрипторы, Latin-1/UTF-16 |
| `src/layout.cpp`, `src/emulator.cpp` | поиск раскладки по инвариантам; эмуляция кода `jvm.dll` в Unicorn |
| `src/fields.cpp`, `src/metadata.cpp` | реализация `sz_jvm_Runtime` |
| `src/attach*.cpp`, `src/call.cpp` | `JavaVM`, `call_stub`, переходы состояния потока, `sz_jvm_call` |
| `src/define.cpp` | `sz_jvm_define_class`, `sz_jvm_find_bytecode`, `sz_jvm_patch_code` |
| `src/probe*.cpp` | DLL-проба для проверки в игре, по файлу на шаг |
| `tools/gen_wrappers.py` | генератор `sz_game.hpp` из `mappings.json` |
| `tools/gen_e629_probe.py` | встраивание E629-записей своего класса в пробу |
| `tools/load-probe.ps1` | загрузка пробы в процесс `stalzonew` |
| `tests/` | тесты без JVM |
| `runtime-jni-probe/` | отдельная проба стандартных слотов JNI, см. [README](runtime-jni-probe/README.md) |

## Сборка

Нужны Visual Studio (x64) и CMake 3.24+. Unicorn 2.1.4 скачивается и
собирается статически при первой настройке; готовая установка подключается
через `-DSZ_JVM_BRIDGE_STATIC_UNICORN=OFF -DUNICORN_ROOT=...`.

```
cmake -S . -B build -A x64
cmake --build build --config Release
ctest --test-dir build -C Release --output-on-failure
```

Результат:
- `build/Release/sz_jvm_bridge.lib` — библиотека, цель CMake `sz::jvm_bridge`;
- `build/Release/sz_jvm_probe_<tag>.dll` — проба (`-DSZ_JVM_BRIDGE_BUILD_PROBE=OFF` выключает);
- `build/generated/sz_game.hpp` и цель `sz::jvm_game` — обёртки игры, если найден
  вывод remapper (`-DSZ_JVM_MAPPINGS_DIR`, по умолчанию `../remapper/out/global`).

Тесты не требуют игры: `sz_jvm_metadata_tests` (помощники и `sz_jvm_Value`) и
`sz_jvm_codec_tests` (`decode(encode(x)) == x` для всех программ кодеков
remapper; собирается, только если есть вывод remapper). Всё остальное
проверяется в игре пробой.

## API

### Классы, поля, значения

```cpp
#include <sz/jvm_bridge.hpp>

sz_jvm_Runtime runtime;  // находит системный загрузчик сам
const auto klass = runtime.find_klass("org.lwjgl.Version");
for (const auto& field : runtime.declared_fields_view(klass)) {
    // field.name, field.descriptor, field.flags, field.offset
}
const auto version = runtime.read_static("org.lwjgl.Version", "version");
const auto field = runtime.find_field(klass, "name", {}, false);
const auto value = runtime.read_field(object_ref, field);
```

- Классы берутся из `ClassLoaderData` системного загрузчика; бутстрап-классы
  (`java.lang.Integer`, `Math`) не перечисляются, их `Klass*` берётся через
  объекты или суперклассы.
- `sz_jvm_Value`: `bool`, целые, `float`/`double`, `char16_t`, строка UTF-8,
  `sz_jvm_ObjectRef` или `std::monostate` (null).
- Коллекции: `read_array`; `read_collection` (`read_list`, `read_set`) —
  `ArrayList`, `LinkedList`, `HashSet`, `TreeSet`, `ArrayDeque`,
  `PriorityQueue`, неизменяемые `List12`/`ListN`/`SetN`, обёртки; `read_map` —
  `HashMap`, `LinkedHashMap`, `TreeMap`; `read_graph` — рекурсивный обход с
  лимитами.
- `find_class` при промахе сам пересобирает список классов (не чаще раза в
  секунду); `refresh()` — вручную. После пересборки ссылка из `classes_view()`
  недействительна, другим потокам нужен `classes()` (копия).
- Все кэши под одним `recursive_mutex`: `sz_jvm_Runtime` и `sz_jvm_Mapped`
  можно делить между потоками.
- `sz_jvm_Options::validate_memory = false` и известный `Klass*` дают быстрый
  путь без проверок памяти; на битом указателе он падает.

### Методы

```cpp
for (const auto& method : runtime.declared_methods_view(klass)) {
    // method.address (Method*), name, descriptor, flags, parameter_slots, overpass
}
const auto tick = runtime.find_method(klass, "tick", "()V");
const auto entries = runtime.method_entries(tick);
// i2i, from_interpreted, from_compiled, code (nmethod*), native_function
```

- Индексы имени и сигнатуры метода протектор хранит закодированными; их
  раскодируют две функции `jvm.dll`, которые библиотека зовёт напрямую (первый
  результат сверяется с эмуляцией; `native_metadata_calls = false` — только
  эмуляция).
- `find_method` ищет в классе и суперклассах, но не в интерфейсах.
- `overpass` помечает методы, которые JVM создаёт сама для методов интерфейсов
  без реализации; в class-файле их нет.
- Точки входа — снимок: компиляция, деоптимизация и линковка их меняют.

### Вызов Java

```cpp
#include <sz/jvm_attach.hpp>

const auto vm = sz_jvm_find_java_vm();
const auto stub = sz_jvm_find_call_stub();
// В своём потоке:
const auto thread = sz_jvm_attach_current_thread(vm);
sz_jvm_Runtime runtime;
const auto length = runtime.find_method(string_klass, "length", "()I");
const auto n = sz_jvm_call(runtime, stub, thread, length, text, {});  // std::int32_t
const sz_jvm_Value arg = std::int64_t{42};
const auto s = sz_jvm_call(runtime, stub, thread,
    runtime.find_method(string_klass, "valueOf", "(J)Ljava/lang/String;"), {}, {&arg, 1});
try { /* ... */ } catch (const sz_jvm_JavaException& e) { /* e.class_name, e.message */ }
sz_jvm_detach_current_thread(vm);
```

- Аргументы — `sz_jvm_Value` на каждый параметр дескриптора; ссылки —
  `sz_jvm_ObjectRef` или null. `std::string` не принимается: Java-строку
  передают объектом. Создать Java-строку из C++-строки пока нельзя.
- `virtual_dispatch` (по умолчанию `true`) ищет метод в классе получателя, как
  `invokevirtual`; `false` — `invokespecial`. Private, final и `<init>`
  зовутся как есть. Метод по умолчанию из интерфейса зовётся напрямую.
- Результат как у `read_field`: `String` копируется в `std::string`, прочие
  объекты — сырой `sz_jvm_ObjectRef`.
- Java-исключение становится `sz_jvm_JavaException` (класс и `detailMessage`),
  pending exception очищается.
- `<clinit>` не запускается: класс статического метода должен быть уже
  инициализирован.

Как устроено:
1. `sz_jvm_find_java_vm()` находит внутренний `JNIInvokeInterface` в `.rdata`
   («3 нуля + 5 функций», `GetEnv` проверяется эмуляцией); поток становится
   настоящим `JavaThread` через `AttachCurrentThread`.
2. `sz_jvm_find_call_stub()` находит `_call_stub_entry` в code cache
   (единственная функция, сохраняющая xmm6–xmm15) и проверку safepoint из
   нативных обёрток игры.
3. `sz_jvm_call_raw` повторяет переходы нативных обёрток:
   `in_native → in_native_trans → in_Java` с ожиданием safepoint, настоящий
   `JavaCallWrapper` во входном кадре, обратно `in_native`. Аргументы
   раскладываются как `JavaCallArguments` JDK 9 x64, вход — `from_interpreted`.

### Запись полей

```cpp
sz_jvm_put_field(runtime, stub, thread, object, field, std::int32_t{5});   // примитив
sz_jvm_put_field(runtime, stub, thread, object, field, other_object);      // ссылка
sz_jvm_put_static(runtime, stub, thread, static_field, sz_jvm_Value{});    // null
sz_jvm_put_element(runtime, stub, thread, array, index, value);           // элемент массива
player.healthEntry().set_value(boxed);  // через обёртку: set_<поле> рядом с геттером
```

- **Примитивы** пишутся напрямую по `объект + offset` (статические — по
  зеркалу): у G1 для них барьеров нет.
- **Ссылки** пишутся через `Unsafe.putObject` (экземпляр из
  `org.lwjgl.system.MemoryUtil.UNSAFE`): барьеры G1 выполняет сама JVM. Перед
  записью значение проверяется на тип поля — по цепочке суперклассов, для
  интерфейсов через `Class.isInstance`.
- **Элементы массивов** — с проверкой границ и типа элемента; раскладка из
  layout helper `Klass`.
- **Закодированные поля** (например, `pitch`/`yaw` в части вариантов
  `LivingBase`) пишутся через обратный кодек `sz_jvm_encode`, выведенный из
  программы декодирования remapper. Обратимы шаги `add`/`sub`/`xor` с ключом,
  отрицание, приведения и вращения; остальное даёт отказ «не обратим».

GC игры — G1 (`-XX:+UseG1GC -XX:MaxGCPauseMillis=3 -Xmx3G`), сжатые oop с
нулевой базой (`narrow_shift` = 3).

### Ссылки, которые переживают GC

```cpp
sz_jvm_Global held = player.keep(vm);          // или sz_jvm_Global(runtime, stub, vm, object)
// ... позже, в любом attached-потоке:
const sz::game::LocalPlayer p{&m, held};       // объект сейчас
held.reset();                                  // или деструктор
```

Корень — запись в `parallelLockMap` системного загрузчика
(`ConcurrentHashMap` на всё время процесса) под ключом `"-<номер>"`, которым
имя класса начинаться не может. `keep`, `get` и `reset` стоят по два
Java-вызова; `get()` возвращает сырую ссылку, которую нужно сразу
использовать. Вызывать только из attached-потока; хранить `String` нельзя.

### Обёртки игры

```cpp
#include <sz_game.hpp>

sz_jvm_Mapped m(runtime, &stub, thread);  // stub и thread нужны только для методов
const auto mc = sz::game::Minecraft::instance(m);
const auto player = mc.player();             // LocalPlayer
const float health = player.getHealth();     // из LivingEntity
const double x = player.x();                 // из Entity
const auto name = player.name();             // из EntityPlayer, std::optional<std::string>
```

- [`remapper`](../remapper/README.md) пишет `mappings.hpp` (признаки вариантов,
  пути к полям в каждом варианте, кодеки, методы) и `mappings.json`.
- `sz_jvm_Mapped` определяет вариант семейства по полям загруженного класса,
  выполняет шаги пути (`GetStatic`, `GetField`, `GetEncodedField`), считает
  производные значения (`Entity.x/y/z`) и вызывает методы.
- `tools/gen_wrappers.py` делает из `mappings.json` `sz_game.hpp`: структура на
  класс, метод на поле, производное значение и метод. Обёртки наследуют друг
  друга по `super` из `mappings.json`; `as<T>()` — для остального, тип не
  проверяет.
- После обновления клиента: пересобрать `class-repairing`, перезапустить
  `remapper map`, пересобрать `jvm-native`.

### Свой класс и правка байткода

Свои классы загружаются только как зашифрованные E629-записи: обычный
`.class` конвертирует `class-repairing` ([docs/encoding.md](../class-repairing/docs/encoding.md)),
шаг пробы `protected_class` передаёт запись и бинарное имя в
`ClassLoader.defineClass`, затем разрешает и инициализирует класс. Нужный
`byte[]` собирается без `Array.newInstance`: из Latin-1 `String`, чьё поле
`value` в JDK 9 и есть этот массив.

Параметры пробы при конфигурации CMake:

| параметр | что делает |
|---|---|
| `-DSZ_JVM_PROBE_TAG=<tag>` | суффикс имени DLL; загруженная DLL блокирует файл, поэтому каждый раз новый тег |
| `-DSZ_JVM_PROBE_CLASS=C:/path/MyClass.class` | встроить свой класс вместо проверочного; в DLL попадают только E629-записи класса и его helper-ов |
| `-DSZ_JVM_PROBE_BYTECODE_PATCH=method,descriptor,offset,hex,verify-method,expected-int` | правка той же длины; `-` вместо двух последних полей — без проверки |
| `-DSZ_JVM_PROBE_BYTECODE_EDIT=method,descriptor,index,kind,value,verify-method,expected-int` | ASM-замена константы по индексу инструкции (`int`, `long`, `float`, `double`, `string`) |
| `-DSZ_JVM_PROBE_BYTECODE_EDITS_FILE=C:/path/edits.json` | список правок: `edits` с `method`, `descriptor`, `instruction_index`, `kind`, `value`, необязательным `verify`; `kind: "instruction"` — операции `opcode`, `var`, `intinsn`, `iinc`, `type`, `field`, `method`, `ldc`, `jump`, `multiarray` |

ASM-правки могут менять длину Code: метки, обработчики и stack map
пересчитываются; `jump` ведёт только на инструкцию с существующим StackMap
frame.

Правка уже загруженного класса на месте:

```cpp
const auto v = runtime.find_method(klass, "v", "()I", true);
const auto code = sz_jvm_find_bytecode(runtime, v, prefix, prefix_len);  // байткод сразу за ConstMethod
sz_jvm_patch_code(code + 1, &byte, 1);                                   // перезапись той же длины
```

Интерпретатор перечитывает байткод при каждом исполнении, поэтому вызов через
`i2i` видит правку сразу. Скомпилированный JIT метод правку не увидит, пока его
не деоптимизировать (не сделано). Другая длина требует нового `ConstMethod`.
Правки проверяются только на своих классах; методы игры не трогаются.

## Поиск раскладки

`sz_jvm_discover_layout()` выводит каждый офсет из инвариантов работающей JVM:
указатели `Klass`↔зеркало, цепочка суперклассов до `Object`, список
`ClassLoaderData`, эмуляция виртуальных методов `Klass` до регистра с
проверенным пулом констант, массивом `FieldInfo` или `Method*`, трассировка
`print_value_on` для раскодировщиков имени и сигнатуры метода. Эмуляция
останавливается по предикату, а не по адресу.

| член | как находится |
|---|---|
| кандидаты `Klass` | слова в compressed class space, указывающие в `.rdata` `jvm.dll` (vtable C++) |
| `klass_mirror`, `mirror_klass` | единственная пара офсетов, где `Klass` и зеркало указывают друг на друга |
| `narrow_shift` | заголовки зеркал раскодируются в один `Klass` (`java.lang.Class`) |
| `klass_super` | офсет со значением-`Klass`, чьи цепочки сходятся в один корень (`Object`) |
| `klass_loader_data`, `klass_next`, `loader_data_classes` | список от головы `ClassLoaderData` по `next` — ровно те `Klass`, что указывают на этот CLD |
| `klass_array_element` | член `ObjArrayKlass`, который у вложенных массивов сам массив |
| `slot_constant_pool`, `cp_*`, `symbol_header` | эмуляция, пока регистр не держит пул с этим `Klass` как владельцем, верными тегами и `Symbol`; тег Utf8 переставлен протектором и тоже измеряется |
| `slot_field_array`, `field_*` | эмуляция до регистра с `FieldInfo`; позиции слов фиксируются на `java.lang.Class` |
| `klass_field_count`, `klass_method_count` | u16-офсеты `Klass`, равные числу полей / длине массива методов у нескольких классов |
| `mirror_name`, `mirror_class_loader`, `string_*`, `class_loader_scl`, `class_loader_data` | читаются как обычные поля `java.lang.Class`, `String`, `ClassLoader` |
| `slot_method_array`, `method_const_method`, `const_method_constants` | эмуляция до массива `Method*`, каждый из которых доходит до пула класса через `ConstMethod` |
| `method_name_decoder`, `method_signature_decoder` | трассировка `print_value_on` на прямые вызовы с `RCX = Method*`: функция, все результаты которой — дескрипторы, и та, чьи результаты — имена |
| `method_flags`, `const_method_size_of_parameters` | пара, где слоты дескриптора + (static ? 0 : 1) равны записанному размеру |
| `method_i2i_entry`, `method_from_*_entry`, `method_code`, `method_native_function` | исполняемые слова слинкованных методов, различаемые по числу значений и связи с code blob |

Поиск идёт один раз за процесс (`sz_jvm_process_layout()`); готовую раскладку
можно передать в `sz_jvm_Options::layout`. Если инвариант не выполнился,
ошибка называет член раскладки: после обновления клиента смотреть туда.
`sz_jvm_layout_to_string()` печатает найденное.

У поиска есть Python-двойник `sza/jvm_layout.py` в [`jvm-tools`](../jvm-tools/README.md),
`src/layout.cpp` повторяет его шаг в шаг — менять их вместе. Сверка:
`sz layout --compare <файл с sz_jvm_layout_to_string()>`.

## Проба в игре

Пробу `sz_jvm_probe_<tag>.dll` загружают в игру, доведённую до главного меню.
Проба запускает свой поток (не в `DllMain`) и пишет файлы рядом с DLL.

```powershell
Set-Content build/Release/probe-steps.txt protected_class
.\tools\load-probe.ps1 -ProcessId <PID> -DllPath .\build\Release\sz_jvm_probe_<tag>.dll
```

| шаг | файл | что делает | по умолчанию |
|---|---|---|---|
| `layout` | `jvm-layout.txt` | найденная раскладка | да |
| `methods` | `methods.txt` | методы классов системного загрузчика, кроме overpass | да |
| `jcall` | `jcall-probe.txt` | `sz_jvm_call`: примитивы, строки, виртуальная диспетчеризация, `invokespecial`, исключение | нет |
| `protected_class` | `protected-class-probe.txt` | своя E629-запись через `ClassLoader.defineClass`, разрешение, инициализация, вызовы | нет |
| `patch` | `patch-probe.txt` | правка байткода своего класса на месте (`v()` = 10 → 20) | нет |
| `write`, `write2` | `write-probe.txt`, `write2-probe.txt` | запись примитивов, ссылок, закодированных полей и элементов массивов с восстановлением; ожидание сдвига объекта сборкой мусора | нет |
| `reliable` | `reliable-probe.txt` | `sz_jvm_Global` на игрока, мир и свой объект при сдвигах GC; параллельное чтение вторым потоком | нет |
| `wrappers` | `wrappers-probe.txt` | обёртки игры: игрок, имя, здоровье, координаты, pitch/yaw, мир, игроки, матрицы | нет |
| `defclass` | `defclass-probe.txt` | старый путь: обычные class-bytes в `Unsafe.defineAnonymousClass`; не для классов STALZONE | нет |
| `jvmti`, `jni` | `jvmti-probe.txt`, `jni-probe.txt` | запись опытов: `GetEnv` для JVMTI возвращает `JNI_EVERSION`; вызов по таблице JNI падает | нет |

Шаги, выключенные по умолчанию, перечисляются в `probe-steps.txt` рядом с DLL.
В `probe.log` — начало, длительность и ошибки шагов; последняя строка полного
прогона — `all steps finished`. Файл шага сбрасывается на диск перед каждым
рискованным вызовом, поэтому его последняя строка называет шаг, на котором
игра упала.

Проверка результатов из [`jvm-tools`](../jvm-tools/README.md):

```
sz layout --compare <папка>/jvm-layout.txt
sz verify-methods <папка>/methods.txt
```

## Почему не JNI и не JVMTI

Свежая проверка нескольких путей к live-замене классов, адреса, команды и
границы выводов — в [отчёте расследования](docs/live-edit-investigation.md).
Контроль стандартного JVMTI с JIT и откатом — [отдельный стенд](runtime-jvmti-control/README.md).

Видимая таблица `env->functions` — не настоящий `JNINativeInterface_`: все
слоты ведут в общий блок трамплинов, соответствие «стандартный индекс →
функция» перемешано, а диспетчер пропускает вызов, только если протектор сам
поставил тег `0xDEAE` по `env+0x268`. Вызов по номеру слота исполняет байты не
с начала функции или уходит в аварийную ветку. `GetEnv` отклоняет все версии
JVMTI. Поэтому вызовы идут через `call_stub`, глобальные ссылки — через
`sz_jvm_Global`, объекты создаются через `Unsafe` и фабрики.

## Ограничения и что открыто

- Офсеты `JavaThread` (pending exception `+0x08`, last Java sp/pc/fp
  `+0x1b8/+0x1c0/+0x1c8`, `JNIEnv` `+0x1d8`, `_thread_state` `+0x250`) и
  раскладка `JavaCallWrapper` (из исходников JDK 9) не измеряются — после
  обновления `jvm.dll` их нужно проверить заново. Флаги `ConstMethod` (`+0x10`,
  бит `0x40`) взяты у `sza`.
- Ссылки на объекты (`sz_jvm_ObjectRef`, oop-аргументы и результаты) сырые и
  верны только до ближайшего safepoint. Окна между двумя Java-вызовами
  (например, проверка типа через `isInstance` и запись, ключ и `put` в
  `sz_jvm_Global`) не защищены. Окно GC внутри самого вызова в игре не
  проверено. Дольше держать объект — через `sz_jvm_Global`.
- Пул констант и массив полей читаются эмуляцией в Unicorn (TEB берётся у
  потока процесса, страницы копируются лениво); на вызывающем потоке
  исполняются только раскодировщики методов и сам Java-вызов.
- `find_method` не ищет по интерфейсам; методы вариантов 23 семейств между
  собой ещё не сверены.
- Нельзя записать поле, у которого тип — массив (нет поиска `Klass` массива по
  имени), и производные значения (`Entity.x/y/z`: нужно кодировать два поля).
- Правка байткода — только той же длины и только на своём классе; для вызовов
  самой игры нужна деоптимизация скомпилированного метода.
- `System.gc()` проба не вызывает: полная сборка G1 в JDK 9 однопоточная и
  заморозит игру на куче 3 ГБ.
- В `jvm-tools` `declared_methods` всё ещё работает на зашитых RVA.

Любой новый рантайм-путь или рискованный вызов сначала подтверждается пробой на
своём классе и только потом используется для классов игры.
