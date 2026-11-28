# jvm-tools

Чтение запущенного клиента STALZONE снаружи: процесс, модули, память, классы
JVM, поля, объекты и их значения. Только чтение: память игры не изменяется,
ничего не внедряется, потоки не останавливаются. Метаданные HotSpot, которые
протектор прячет за обфусцированным кодом, достаются локальной эмуляцией в
Unicorn.

Доступ к процессу (`szdeob.runtime`) и декодер записей `classes.jar`
(`szdeob.decoder`) берутся из соседнего [`class-repairing`](../class-repairing/README.md)
— папки должны лежать рядом.

## Установка

```
uv venv --python 3.15 .venv
uv pip install --python .venv\Scripts\python.exe -r requirements.txt
```

## CLI

`sz.cmd` запускает `sz.py` через `.venv`. Цель по умолчанию — `stalzonew.exe`;
другую задают `-p <pid|имя.exe>` или переменной `SZ_TARGET`.

### JVM

```
sz classes [фильтр]                  классы системного загрузчика: адрес Klass, имя
sz layout [--rediscover]             измеренная раскладка HotSpot (кэш data/jvm_layout.json)
sz layout --compare native.txt       сверка с sz_jvm_layout_to_string() C++-библиотеки
sz fields <класс> [--own]            поля класса и суперклассов: смещение, флаги, тип
sz methods <класс>                   объявленные методы: флаги, имя, сигнатура
sz static <класс>                    значения всех статических полей
sz static <класс> поле.внутр.поле [-x]   одно значение по пути; -x раскрывает объект
sz obj <адрес> [поле.поле] [--count N]   объект: класс и все поля; строки и массивы тоже
sz class-dump out.jar <класс>...     class-файлы, собранные из живых метаданных
sz verify-methods methods.txt [--jar J]  сверка дампа методов с final.jar (игра не нужна)
sz verify-methods --live N [--out F]     сначала снять дамп ~N классов из игры через sza
```

`verify-methods` проверяет `methods.txt` пробы `jvm-native`
(`sz_jvm_probe_v5.dll`): строка на метод, `класс<TAB>имя<TAB>сигнатура<TAB>флаги-hex`.
Набор методов каждого класса сравнивается с `class-repairing/out/final.jar`;
классов, которых нет в jar (JDK, LWJGL), он не касается. Код выхода 1 при
расхождении. `jvm-layout.txt` той же пробы сверяется командой
`sz layout --compare jvm-layout.txt` (раньше `python -m sza.jvm_layout --compare`).

Класс задаётся как `a/b/C` или `a.b.C`. Классы загрузчика bootstrap (JDK) в
`classes` не попадают — для них передайте адрес `Klass` (его видно в выводе
`obj`). Ссылки на объекты — снимки: после сборки мусора адрес может устареть.
`String` в пути сразу превращается в текст.

```powershell
.\sz.cmd fields org.lwjgl.system.MemoryUtil
.\sz.cmd static org/lwjgl/system/MemoryUtil NATIVE_ORDER.name
.\sz.cmd obj 0x701475878
```

### JAR из живой JVM

```
sz class-skeletons out.jar           пустые определения всех загруженных классов
sz class-browseable out.jar          то же + разобранные интерфейсы с методами
sz class-interfaces out.jar          только разобранные интерфейсы
sz class-preview <класс> out.jar [--kind interface|constructor]
```

`--archive` по умолчанию — `classes.jar` игры (путь из `szdeob.config`,
переменная `SZDEOB_ARCHIVE`).

### Процесс и память

```
sz ps [фильтр]                       процессы
sz mods [фильтр]                     модули: база, размер, путь
sz regions [--in mod] [--prot x]     карта памяти
sz sections <mod>                    секции PE
sz exports <mod> [фильтр]            экспорты
sz imports <mod> [фильтр]            импорты + текущее значение IAT (видно хуки)
sz threads                           потоки и их стартовые адреса
sz sym <addr>                        что по адресу: модуль, секция, регион, функция
sz read <addr> [size]                hexdump
sz val <addr> <type> [count]         u8..u64, i8..i64, f32, f64, ptr, str, wstr
sz ptrs <addr> [count]               слоты-указатели с символами и строками
sz chain <base> <off1> <off2> ...    цепочка указателей
sz watch <addr> [size]               печать при изменении памяти
sz dis <addr> [-n N] [-f]            дизассемблер; -f — вся функция по .pdata
sz scan "48 8B ?? 05" [--in mod] [--prot x] [--limit N]
sz scan --str/--wstr/--u32/--u64/--ptr <значение>
sz strings <mod | addr size> [--wide] [--min N] [--grep re]
sz dump <mod> <файл> [--raw]         дамп образа; заголовки секций правятся под IDA
sz repl                              Python: p = Process, jvm() -> JavaRuntime
```

### Адресные выражения

| Запись | Значение |
| --- | --- |
| `7ff600001000`, `0x1000` | hex-число |
| `jvm`, `kernel32` | база модуля |
| `jvm+0x1A2B` | база + смещение |
| `ntdll!NtClose+4` | экспорт + смещение |
| `[jvm+0x5000]` | разыменование указателя |
| `[[jvm+0x5000]+0x18]+8` | вложенная цепочка |

В PowerShell выражения со скобками берите в кавычки.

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

Остальное как раньше: `p.read/u32/ptr/resolve/scan/sym`, `p.pe(mod)`,
`disasm(p, addr, n)`, `system_loader_classes(p)`, `dump_live_class(rt, name)`.

| модуль | что там |
|---|---|
| `sza/jvm_layout.py` | измерение раскладки Klass/ConstantPool/FieldInfo по инвариантам, кэш по SHA-256 `jvm.dll` |
| `sza/hotspot.py` | классы системного загрузчика |
| `sza/java_runtime.py` | поля, методы, пул констант, объекты, строки |
| `sza/live_classfile.py` | class-файл из живых метаданных |
| `sza/class_skeleton.py` | JAR-заготовки и простые интерфейсы/конструкторы |
| `sza/method_check.py` | сверка дампа методов с jar (`verify-methods`) |
| `sza/disasm.py` | Capstone с подписями символов |

## Ограничения

- `methods` и тела методов в `class-dump` используют RVA текущего `jvm.dll`
  (`java_runtime.declared_methods`); после обновления `jvm.dll` их нужно
  переснять. Поля и раскладка измеряются заново автоматически.
- Имена классов bootstrap без кэшированного имени в зеркале печатаются как
  `<Klass 0x…>`.
- Защищённые процессы `OpenProcess` не откроет; от администратора включается
  `SeDebugPrivilege`. Символы — только экспорты и `.pdata`.
