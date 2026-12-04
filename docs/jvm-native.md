# jvm-native: библиотека внутри процесса игры

`native/jvm-bridge` — статическая библиотека C++ для своего кода внутри
процесса игры: читать классы, поля и объекты JVM, вызывать Java-методы,
писать поля, держать ссылки и работать с классами игры по именам из
remapper (`game.hpp`). Правила кода — [cpp-style.md](cpp-style.md).

## Сборка и тесты

Нужны Visual Studio 2022+ (C++, «C++ Clang tools») и CMake 3.25+. Unicorn
CMake скачивает сам. Обёртки игры берутся из `out/global/mappings`
(`sz remap`); без них собираются библиотека и тесты, но не проба.

```powershell
cmake -S native/jvm-bridge -B native/jvm-bridge/build -A x64
cmake --build native/jvm-bridge/build --config Release -j 8
ctest --test-dir native/jvm-bridge/build -C Release
```

Другая папка mappings: `-DSZ_JVM_MAPPINGS_DIR=<папка>` при первой команде.

| Тест | Что проверяет без игры |
|---|---|
| `metadata_tests` | имена классов, дескрипторы и размеры элементов массивов, строки, эмуляция помощников HotSpot |
| `mappings_tests` | выбор варианта класса, пути к полям, `game.hpp` компилируется |
| `codec_tests` | все кодеки полей из `codec_cases.hpp` туда и обратно |

## Файлы

| Где | Что |
|---|---|
| `include/sz/jvm_bridge.hpp` | `sz_jvm_Runtime`: классы, поля, методы, объекты, строки, коллекции |
| `include/sz/jvm_attach.hpp` | поток в JVM, `sz_jvm_call`, `sz_jvm_Global`, запись полей и элементов |
| `include/sz/jvm_mapped.hpp` | `sz_jvm_Mapped`: классы игры по именам remapper, варианты, кодеки |
| `include/sz/jvm_layout.hpp` | раскладка структур HotSpot этой сборки |
| `src/` | реализация, по файлу на тему |
| `probe/` | DLL-проба для проверки в игре |
| `tests/` | тесты без игры |

## Проба в игре

Проба — DLL, которая выполняет шаги на своём потоке и пишет по файлу на шаг
рядом с собой, а ход работы — в `probe.log`. Шаги выбираются файлом
`probe-steps.txt` рядом с DLL (имена через пробел); без него идут только
читающие `layout` и `methods`.

```powershell
Set-Content native/jvm-bridge/build/probe/Release/probe-steps.txt "layout methods jcall wrappers"
.\target\release\sz.exe live load native/jvm-bridge/build/probe/Release/sz_jvm_probe.dll
Get-Content native/jvm-bridge/build/probe/Release/probe.log
```

`sz live load` загружает в игру копию DLL с временем в имени, так что
пробу можно пересобрать и загрузить снова без перезапуска игры.

| Шаг | Файл | Что проверяет | Меняет игру |
|---|---|---|---|
| `layout` | `jvm-layout.txt` | измеренная раскладка HotSpot | нет |
| `methods` | `methods.txt` | все методы всех классов системного загрузчика | нет |
| `jcall` | `jcall-probe.txt` | вызовы через `call_stub`: все типы аргументов, `invokespecial`, исключение Java | нет |
| `wrappers` | `wrappers-probe.txt` | значения игры через `game.hpp`: игрок, мир, матрицы | нет |
| `write` | `write-probe.txt` | запись полей с откатом; ссылка переживает перенос объекта GC | на секунды, с откатом |
| `reliable` | `reliable-probe.txt` | глобальные ссылки через GC, один `Runtime` на два потока | нет |
| `write2` | `write2-probe.txt` | закодированное поле (`pitch`), запись элементов массивов | на секунды, с откатом |
| `protected` | `protected-probe.txt` | свои классы из E629-записей (ниже) | добавляет класс |

`wrappers`, `write`, `reliable`, `write2` нужен игрок в мире.

### Свои классы

Игра загружает классы только как зашифрованные E629-записи. Шаг
`protected` берёт каждый файл `<имя.класса>.e629` рядом с DLL, передаёт его в
`ClassLoader.defineClass` системного загрузчика и инициализирует класс через
`Class.forName`. Для проверочного класса `sz.probe.E629Probe`
(`probe/fixture`) он ещё создаёт объект и вызывает методы, а
`sz.probe.E629Numbers` при инициализации сверяет числовые константы
([record-format.md](record-format.md)).

```powershell
$jdk = "C:\Program Files\Eclipse Adoptium\jdk-21.0.13.10002-hotspot"
& "$jdk\bin\javac" --release 8 -d native/jvm-bridge/build/probe/fixture native/jvm-bridge/probe/fixture/sz/probe/*.java
.\target\release\sz.exe encode (Get-ChildItem native/jvm-bridge/build/probe/fixture/sz/probe/*.class) --out native/jvm-bridge/build/probe/Release --game <папка клиента>
Set-Content native/jvm-bridge/build/probe/Release/probe-steps.txt protected
.\target\release\sz.exe live load native/jvm-bridge/build/probe/Release/sz_jvm_probe.dll
```

Класс с тем же именем определяется один раз за запуск игры: при повторном
запуске шага `defineClass` бросает `LinkageError`, шаг пишет это и проверяет
уже загруженный класс. `sz encode` не принимает `invokedynamic` (лямбды,
конкатенация строк в Java 9+) и `jsr`: поэтому `--release 8`.

## Результат в игре (2026-12-04, клиент global)

| Шаг | Результат |
|---|---|
| `layout` | 13 с |
| `methods` | 29 993 класса, 227 114 методов, 0 ошибок, 9,4 мин |
| `jcall` | 11 ok |
| `wrappers` | игрок, здоровье, координаты, углы, мир с 4 игроками, матрицы |
| `write` | 9 ok; новый `Float` перенесён GC через 8 с, поле обновлено |
| `reliable` | 5 ok; второй поток: 1160 чтений без ошибок |
| `write2` | 8 ok; `pitch` в варианте LivingBase 6 закодирован |
| `protected` | `E629Numbers`: float, long, double верны; 5 ok: `E629Probe` определён, `x = 7`, `v() = 10`, `w()` считает; повтор — `LinkageError` и 4 ok |

## Что не перенесено и почему

- **JNI.** Видимая таблица `env->functions` — не настоящий
  `JNINativeInterface_`: слоты ведут в общий блок трамплинов, порядок
  перемешан, а диспетчер пропускает вызов, только если протектор сам поставил
  тег `0xDEAE` по `env+0x268`. Поэтому вызовы идут через `call_stub`,
  глобальные ссылки — через `sz_jvm_Global`.
- **JVMTI.** `GetEnv` отклоняет все версии (`JNI_EVERSION`).
- **`Unsafe.defineAnonymousClass`** (старый шаг `defclass`) работает для
  обычных class-файлов, но не для классов STALZONE; свои классы — через
  E629-записи.
- **Правка байткода игры из DLL** — её делает `sz live patch` снаружи, с
  проверкой и откатом ([live.md](live.md)).
- `gen_wrappers.py`, `gen_e629_probe.py`, `load-probe.ps1` заменены на
  remapper (`game.hpp`) и `sz` (`encode`, `live load`).

## Классы, которые JDK создаёт на лету

Защищённый загрузчик принимает в `ClassLoader.defineClass` только E629:
обычный class-файл падает с `ClassFormatError: Incompatible magic value`.
Поэтому в игре не работает то, что JDK генерирует сам и определяет через
`defineClass`: `GeneratedSerializationConstructorAccessorN` при
десериализации (`ObjectInputStream`, serializable-лямбды), прокси
`MethodHandleProxies`, вызов `MethodHandle`. Обычные лямбды работают: их
классы идут через `Unsafe.defineAnonymousClass`, защита его не перехватывает
(пробы 2026-11-28).

Где такие классы можно было бы кодировать на лету (замер 2026-11-28,
`jvm.dll` `39719e60…`, только чтение, перехват не ставился):

- native `defineClass1` = `jvm+0xb924c2` копирует байты в malloc-буфер и
  зовёт `jvm+0x1de61a0` = `JVM_DefineClassWithSource(env, name, loader, bytes,
  len, pd, source)`: RCX, RDX, R8, R9, затем стек +0x20/+0x28/+0x30;
- на входе поток ещё в состоянии 4 (native), переход в VM (5, затем 6) — на
  +0x63 (`jvm+0x11008e0`), дальше `jvm+0x1de3890` с JavaThread восьмым
  аргументом. Первые 16 байт входа — обычный пролог без относительных адресов;
- достаточно подменить буфер и длину на E629-запись, JNI-массивы не нужны.
  Пока ждёшь, не вызывать target и не держать мьютексы, пока работает
  оригинал: разрешение класса заходит сюда же повторно;
- таблица JNI переставлена: `GetByteArrayRegion` — слот 408 (`+0xcc0`),
  `ExceptionOccurred` — слот 852 (`+0x1aa0`);
- не покрыто: `Unsafe.defineClass0`, JNI `DefineClass`, пути с ByteBuffer.

## Ограничения

- GC игры — G1 (`-XX:+UseG1GC -XX:MaxGCPauseMillis=3 -Xmx3G`), сжатые oop с
  нулевой базой, сдвиг 3. `System.gc()` не вызывать: полная сборка G1 в JDK 9
  однопоточная и на 3 ГБ заморозит игру.

- Офсеты `JavaThread` и раскладка `JavaCallWrapper` взяты из исходников
  JDK 9 и не измеряются: после обновления `jvm.dll` проверить пробой.
- `sz_jvm_ObjectRef` — сырой адрес, верный до ближайшего safepoint. Между
  двумя Java-вызовами объект держать через `sz_jvm_Global`.
- Шаг `methods` медленный (~400 методов/с).
