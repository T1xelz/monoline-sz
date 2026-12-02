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
cargo run --release -p sz-cli -- decode --game "C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global"
```

Игра для этого не нужна. Что получается и как это устроено:
[docs/archive-decoder.md](docs/archive-decoder.md).

Анализ на Python с модулем `sz`: [analysis/README.md](analysis/README.md).

Какой язык для чего и правила работы в репозитории: [AGENTS.md](AGENTS.md).
