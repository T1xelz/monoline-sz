# Анализ на Python

Python в проекте только для анализа: эмуляция, дизассемблирование, разовые
исследования. Рабочий код — на Rust, а отсюда он доступен как модуль `sz`.

```powershell
cd analysis
uv sync                 # Python, capstone, unicorn, pytest и модуль sz, собранный из Rust
uv run python           # интерпретатор с этим окружением
uv run pytest           # тесты
```

`uv sync` сам пересобирает `sz`, когда меняется Rust-код в `crates/`.

## Модуль `sz.archive`

```python
from sz import archive

build = archive.Build.for_game(r"C:\...\bin_global", "../data")   # таблицы и формат этого jvm.dll
jar = archive.Archive(r"C:\...\bin_global\classes.jar")

record = build.record(jar, "java/lang/Object")   # имя класса или имя записи
record.stream                                    # после шифра
record.scalars                                   # после второго слоя, начинается с E6 29
build.restore(record).data                       # обычный .class

build.entry_name("java/lang/Object")             # имя записи: md5(имя + соль)
build.record(jar, entry, family="X")             # вариант семейства X: IV от имени семейства
```

Ошибки формата — `archive.ArchiveError` с текстом из Rust. Типы для
редактора — в `crates/sz-python/python/sz/_native.pyi`.

Тест на клиенте запускается, если задан путь к нему:

```powershell
$env:SZ_GAME = "C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global"
uv run pytest
```

## Модули `sz.process` и `sz.jvm`

Запущенная игра, только чтение (запись — `sz live patch`).

```python
from sz import jvm, process

game = process.Process.find()                  # stalzonew.exe, или Process(pid)
module = game.module("jvm.dll")
module.base, module.size, module.sections()    # секции: (имя, rva, размер)
game.read(module.base, 16)                     # байты по адресу
[r for r in game.regions() if r.executable]    # регионы: base, size, readable, private…
game.thread_environments()                     # адреса TEB

vm = jvm.Jvm.open("../data")                   # раскладка и формат этого jvm.dll
klass = vm.find_class("org.lwjgl.Version")     # классы системного загрузчика
vm.fields(klass), vm.methods(klass)            # смещения, флаги, код метода в опкодах игры
vm.static_value(klass, "versionPlain")         # "3.3.5"; путь по полям: (klass, "A", "b.c")
vm.class_file(klass)                           # стандартный .class из памяти
vm.superclasses(klass)                         # до java/lang/Object; классы JDK — по Klass
```

Значения — `int`, `float`, `bool`, `str`, `None` или `jvm.Object` (адрес и
`Klass`); поля объекта — `vm.value(obj, "a.b")`, массив — `vm.elements(obj)`.
`json.loads(vm.layout)` — измеренная раскладка. Классы JDK не в списке
системного загрузчика: до них доходят через `Klass` (суперклассы, классы
объектов). `Jvm` нельзя передавать между потоками.

Эмуляция внутри `sz.jvm` вызывает нарушения доступа, которые unicorn
обрабатывает сам. `faulthandler` Python на Windows печатает их как
«fatal exception», хотя процесс продолжается: в pytest он выключен, в своём
скрипте не включайте `-X faulthandler`.

## Папки

| Папка | Что там |
|---|---|
| `tests/` | тесты модуля `sz`; `test_live.py` — на запущенной игре, без неё пропускается |
| `migration/` | сверка нового кода со старым (ветка `master`) |
