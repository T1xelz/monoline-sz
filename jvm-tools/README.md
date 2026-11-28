# jvm-tools

Чтение запущенного клиента STALZONE снаружи: процесс, модули, память, классы
JVM, поля, объекты. Только чтение: память игры не меняется, ничего не
внедряется, потоки не останавливаются. Метаданные HotSpot, спрятанные
протектором, достаются локальной эмуляцией в Unicorn.

Доступ к процессу (`szdeob.runtime`) и декодер записей (`szdeob.decoder`)
берутся из соседнего [`class-repairing`](../class-repairing/README.md): папки
должны лежать рядом.

Окружение ставит `..\setup.ps1`; вручную:

```
python -m venv .venv
.venv\Scripts\python.exe -m pip install -r requirements.txt
```

## CLI

`sz.cmd` запускает `sz.py` через `.venv`. Цель — `stalzonew.exe`, другая
задаётся `-p <pid|имя.exe>` или `SZ_TARGET`.

```
JVM
sz classes [фильтр]                      классы системного загрузчика: адрес Klass, имя
sz class <класс> [--json]                всё о классе: модификаторы, суперклассы, интерфейсы, поля, методы
sz layout [--rediscover]                 раскладка HotSpot (кэш data/jvm_layout.json по SHA-256 jvm.dll)
sz layout --compare jvm-layout.txt       сверка с sz_jvm_layout_to_string() из jvm-native
sz fields <класс> [--own]                поля класса и суперклассов: смещение, флаги, тип
sz methods <класс>                       объявленные методы: флаги, имя, сигнатура
sz static <класс> [поле.поле] [-x]       статические поля или одно значение по пути; -x раскрывает объект
sz obj <адрес> [поле.поле] [--count N]   объект: класс и поля; строки и массивы тоже
sz verify-methods methods.txt [--jar J]  сверка methods.txt пробы jvm-native с final.jar (игра не нужна)
sz verify-methods --live N [--out F]     то же, но сначала снять ~N классов из игры

Class-файлы из живой JVM
sz class-dump <out.jar|папка> <класс|шаблон>...  например org/lwjgl/*; --all — все классы

JAR-заготовки (--archive по умолчанию — classes.jar игры)
sz class-skeletons out.jar               пустые определения всех загруженных классов
sz class-browseable out.jar              то же + разобранные интерфейсы с методами
sz class-interfaces out.jar              только разобранные интерфейсы
sz class-preview <класс> out.jar [--kind interface|constructor]

Процесс и память
sz ps [фильтр] | mods [фильтр] | threads
sz regions [--in mod] [--prot x]         карта памяти
sz sections | exports | imports <mod>    PE; imports показывает текущий IAT (видно хуки)
sz sym <addr>                            модуль, секция, регион, функция
sz read <addr> [size]                    hexdump
sz val <addr> <type> [count]             u8..u64, i8..i64, f32, f64, ptr, str, wstr
sz ptrs <addr> [count]                   слоты-указатели с символами и строками
sz chain <base> <off>...                 цепочка указателей
sz watch <addr> [size]                   печать при изменении
sz dis <addr> [-n N] [-f]                дизассемблер; -f — вся функция по .pdata
sz scan "48 8B ?? 05" [--in mod] [--prot x] [--limit N]
sz scan --str/--wstr/--u32/--u64/--ptr <значение>
sz strings <mod | addr size> [--wide] [--min N] [--grep re]
sz dump <mod> <файл> [--raw]             дамп образа с исправленными заголовками секций
sz repl                                  Python: p = Process, jvm() -> JavaRuntime
```

Класс — `a/b/C` или `a.b.C`. Бутстрап-классы (JDK) в `classes` не попадают:
для них передают адрес `Klass` (виден в выводе `obj` и `class`); их имена
расшифровываются кодом самой JVM в эмуляторе. Адреса объектов —
снимки, после сборки мусора они устаревают. `verify-methods` не трогает
классы, которых нет в jar (JDK, LWJGL), и выходит с кодом 1 при расхождении.

`class-dump` собирает class-файл из живых метаданных: пул констант, поля,
методы с байткодом и `StackMapTable`; классы проходят HotSpot-верификатор.
Неудачный класс не останавливает выгрузку: в конце печатается список отказов,
код выхода 1. Выход в `.jar` пишется атомарно, в папку — по файлу на класс.

Каждая команда читает память снимком (кэш страниц на время команды), поэтому
обычно укладывается в 1–1,5 с; `watch` и `repl` видят живую память.

Адресные выражения: `0x1000` или `7ff600001000`; `jvm` — база модуля;
`jvm+0x1A2B`; `ntdll!NtClose+4`; `[jvm+0x5000]` — разыменование, можно
вкладывать: `[[jvm+0x5000]+0x18]+8`. В PowerShell выражения со скобками
берите в кавычки.

```powershell
.\sz.cmd fields org.lwjgl.system.MemoryUtil
.\sz.cmd static org/lwjgl/system/MemoryUtil NATIVE_ORDER.name
.\sz.cmd obj 0x701475878
```

## Библиотека

```python
from sza import JavaRuntime, Process

with Process("stalzonew.exe") as p:
    rt = JavaRuntime(p)
    klass = rt.find_class("org/lwjgl/system/MemoryUtil")
    for f in rt.declared_fields(klass):
        print(f.offset, f.descriptor, f.name)
    order = rt.read_static(klass.name, "NATIVE_ORDER")   # JavaObject
    print(rt.read_field(order, "name"))                   # 'LITTLE_ENDIAN'
```

Ещё: `p.read/u32/ptr/resolve/scan/sym`, `p.pe(mod)`, `disasm(p, addr, n)`,
`system_loader_classes(p)`, `dump_live_class(rt, name)`.

| модуль | что там |
|---|---|
| `sza/jvm_layout.py` | раскладка Klass/ConstantPool/FieldInfo по инвариантам; двойник `src/layout.cpp` в jvm-native |
| `sza/hotspot.py` | классы системного загрузчика |
| `sza/java_runtime.py` | поля, методы, пул констант, объекты, строки |
| `sza/live_classfile.py`, `sza/class_skeleton.py` | class-файлы и JAR-заготовки из живых метаданных |
| `sza/method_check.py` | `verify-methods` |
| `sza/disasm.py` | Capstone с подписями символов |

## Ограничения

- `methods` и тела методов в `class-dump` используют RVA текущего `jvm.dll`
  (`java_runtime.declared_methods`) и после его обновления требуют правки;
  поля и раскладка измеряются заново сами.
- Защищённые процессы `OpenProcess` не откроет; от администратора включается
  `SeDebugPrivilege`. Символы — только экспорты и `.pdata`.
