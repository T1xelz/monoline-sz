# monoline-sz

Набор инструментов для реверс-инжиниринга и анализа клиента **STALZONE**

Поддерживаемые платформы: **Windows 10/11 (x64)**

## Возможности

- **Достать классы игры** из её зашифрованных архивов и снять обфускацию;
- **Найти в них** нужные классы, методы и поля (маппинги);
- **Смотреть и править** запущенную игру: классы, поля, объекты, код методов.

## Поддержка проекта

Разработка этих инструментов стала возможной благодаря пользователям моих продуктов.

На данный момент в продаже доступны читы для **Project Cataclysm** и **STALCUBE**. В дальнейшем планируется расширение списка поддерживаемых игр.

Discord: https://discord.gg/aazhFmAzVC

## Быстрый старт

Все команды подразумевают использование **PowerShell**, открытого в папке
проекта.

1. Поставить инструменты (Rust, JDK и др.), потом открыть новый терминал:

   ```powershell
   winget configure -f .config/configuration.winget
   ```

   Без winget: [docs/setup.md](docs/setup.md).

2. Собрать Java-часть (повторная сборка нужна только после изменений в `jvm/`):

   ```powershell
   cd jvm; .\gradlew installDist; cd ..
   ```

3. Открыть окно — в нём всё, что ниже, делается кнопками:

   ```powershell
   cargo run --release -p sz-gui
   ```

   Что где в окне: [docs/gui.md](docs/gui.md).

## CLI

Все возможности доступны через командную строку. \
Чтобы собрать, введите эту команду:

```powershell
cargo build --release
```

Исполняемый файл: `.\target\release\sz.exe`. \
Справка по командам: `sz <команда> --help`.

### Настройка PowerShell (опционально)

Чтобы использовать `sz` из любой директории, выполните в корне проекта:

```powershell
if (-not (Test-Path $PROFILE)) { New-Item -ItemType File -Force $PROFILE }
Add-Content $PROFILE "function sz { & '$PWD\target\release\sz.exe' @args }"
```

Перезапустите PowerShell.

Если выполнение сценариев отключено, введите:

```powershell
Set-ExecutionPolicy -Scope CurrentUser RemoteSigned
```

### Классы игры

| Команда | Что делает | Процесс игры | Куда пишет |
|---|---|---|---|
| `sz build --game <папка клиента>` | расшифровать архивы и снять обфускацию: `decode` + `deobfuscate` подряд | не нужен | `static/decode`, `static/deobfuscate` |
| `sz build --game <папка> --runtime` | то же, но классы берутся из памяти игры: только загруженные, в том варианте, что она запустила | нужен | `runtime/input`, `runtime/deobfuscate` |
| `sz decode --game <папка>` | только шаг 1: расшифровать архивы в обычные `.jar` | не нужен | `static/decode` |
| `sz deobfuscate` | только шаг 2: снять обфускацию с результата `decode` | не нужен | `static/deobfuscate` |
| `sz remap` | найти классы, методы и поля игры по их поведению | не нужен | `mappings` |
| `sz encode <файл.class>… [--out <папка>]` | обычный `.class` → зашифрованная запись `<имя>.e629`, которую игра загружает как свой класс | не нужен | рядом с `.class` или в `--out` |
| `sz tables status` / `check` / `snapshot` | таблицы `jvm.dll` для расшифровки: есть ли они для этой версии игры, работают ли; после обновления игры — снять заново | нужен для `snapshot` | `data/` |
| `sz tables find` | найти таблицы в новом `jvm.dll` без сохранённых адресов ([data-discovery.md](docs/data-discovery.md)) | нужен, если не выбрано `--dump` | `data/` |

`<папка клиента>` — например
`C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global`.

Как загрузить в игру свой класс, по шагам: [docs/own-classes.md](docs/own-classes.md).

### Запущенная игра

В игру пишут только `patch --apply`, `restore` и `load`, остальные команды только читают.

| Команда | Что делает | Куда пишет |
|---|---|---|
| `sz live classes [текст]` | список загруженных классов игры, с фильтром по имени | в консоль |
| `sz live class <класс>` | суперклассы и поля класса | в консоль |
| `sz live static <класс> [поле.поле]` | статические поля со значениями | в консоль |
| `sz live object <адрес> [поле.поле]` | объект по адресу: его класс и значения полей | в консоль |
| `sz live dump <файл.jar> <классы…>` | выгрузить классы в `.jar` (маски вроде `org/lwjgl/*`, или `--all`) | в указанный `.jar` |
| `sz live show <класс>` | класс из игры: `.class`, байткод (javap) и Java | `runtime/show` |
| `sz live patch <класс> --from <правленый.class>` | проверить правку методов; с `--apply` записать в игру, сохранив бэкап | `runtime/patch`, бэкап в `runtime/patches` |
| `sz live restore <бэкап.json>` | откатить правку | в игру |
| `sz live layout` | где JVM этой сборки игры держит свои структуры; нужно остальным `live` | в `data/` |
| `sz live load <файл.dll>` | загрузить свою DLL в игру (пробу C++-библиотеки, [jvm-native.md](docs/jvm-native.md)) | в игру |

`<класс>` — `example.Class` или `example/Class`. Если запущено несколько игр, используйте `--pid`.

## Куда всё сохраняется

У каждого клиента своя папка: `out/global` и `out/ru`. Команды сами
понимают, какая сборка запущена:

- `build`, `decode` — по папке клиента в `--game` (`bin_global` или `bin_ru`);
- `live …` — по папке, из которой запущена игра;
- `deobfuscate`, `remap` — по `--client global|ru`, а без него по `SZ_GAME`
  или по запущенной игре.

`--out` и другие флаги папок по-прежнему задают путь вручную. В окне папку
результатов можно сменить.

```
out/<клиент>/
  static/                из файлов игры
    decode/                расшифрованные .jar, preload-classes.txt (имена всех классов)
    deobfuscate/           классы без обфускации  ← код игры читать здесь
  runtime/               из запущенной игры
    input/ deobfuscate/    сборка build --runtime
    show/                  класс из игры: .class, .javap.txt, .java
    patch/ patches/        правки и бэкапы для отката
    dumps/                 выгрузки .jar из окна
  mappings/              маппинги: mappings.json, mappings.hpp
```
