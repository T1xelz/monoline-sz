# monoline-sz

Инструменты для клиента STALZONE. Работает на Windows 10 и 11, x64.

## Установка инструментов

```powershell
winget configure -f .config/configuration.winget
```

После установки откройте новый терминал, чтобы подхватились пути (`PATH`).

Что ставится и зачем, что делать без winget или если он не работает:
[docs/setup.md](docs/setup.md).

## Восстановить классы клиента

```powershell
cd jvm; .\gradlew installDist; cd ..
cargo run --release -p sz-cli -- build --game "C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global"
```

Первая команда собирает Java-часть (один раз), вторая — расшифровывает и
деобфусцирует классы: результат в `out/global/static/deobfuscate`. Игра для этого не нужна.
Пути по умолчанию — для global; для RU передайте `--out` в `out/ru/...`
(окно `sz-gui` делает это само).
Как это устроено: [расшифровка](docs/archive-decoder.md),
[деобфускация](docs/deobfuscation.md).

С запущенной игрой `build --runtime` берёт классы из её памяти — в том
варианте, который игра загрузила; результат в `out/global/runtime/deobfuscate`
([живая игра](docs/live.md)).

## Найти классы игры

```powershell
cargo run --release -p sz-cli -- remap
```

По классам из `out/global/static/deobfuscate` находит классы, методы и поля игры
(`Minecraft`, `Entity`, `World`…) по поведению и пишет маппинги в
`out/global/mappings`: [docs/remapper.md](docs/remapper.md).

## Читать запущенную игру

```powershell
cargo run --release -p sz-cli -- live classes
```

Классы игры прямо из памяти процесса; в игру ничего не пишется. Что уже
есть и что будет: [docs/live.md](docs/live.md).

Анализ на Python с модулем `sz`: [analysis/README.md](analysis/README.md).

Окно поверх всего этого (в работе): `cargo run --release -p sz-gui`,
[docs/gui.md](docs/gui.md).

Какой язык для чего и правила работы в репозитории: [AGENTS.md](AGENTS.md).
