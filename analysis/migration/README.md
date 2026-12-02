# Сверка с прежним кодом

Скрипты переносили знания старого декодера (ветка `master`,
`class-repairing/szdeob/decoder`) в новый и проверяют, что новый даёт тот же
результат. Они импортируют старый код, поэтому запускаются из папки
`class-repairing` рабочей копии ветки `master`, её окружением Python.

| Скрипт | Что делает |
|---|---|
| `make_format.py` | пишет `data/formats/<sha256>.toml` из констант старого декодера и сверяет каждую формулу со старой лямбдой |
| `make_reference.py` | эталон для теста `sz-archive --test record`: SHA-256 каждого класса, который восстанавливает старый декодер, вместе с вариантами семейств |

```powershell
cd <master>\class-repairing
$env:PYTHONPATH = "."
.venv\Scripts\python.exe <restructure>\analysis\migration\make_format.py <restructure>\data\formats\<sha256>.toml
.venv\Scripts\python.exe <restructure>\analysis\migration\make_reference.py <reference.tsv>
```

Эталон — производная данных игры, в git его не добавлять. Когда старый
декодер уйдёт, эти скрипты тоже удаляются.
