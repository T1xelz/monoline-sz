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

## Папки

| Папка | Что там |
|---|---|
| `tests/` | тесты модуля `sz` |
| `migration/` | сверка нового кода со старым (ветка `master`) |
