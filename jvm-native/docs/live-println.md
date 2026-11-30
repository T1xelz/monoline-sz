# Видимый println из живого метода

Проверено 2026-11-30, PID **4884**, клиент `stalzonew.exe` из Steam STALZONE.
SHA-256 `jvm.dll`:
`39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
Ожидание: один `System.out.println("lwjgl.org")`, возврат из вызова,
восстановление исходного метода, клиент продолжает работать. Всё подтверждено.

## Результат

В `C:\Program Files (x86)\Steam\steamapps\common\STALZONE\logs\client.log:14819`
и `client-56.log:14819` появилась строка:

```text
[2026-11-30 18:29:58] [sz_println_probe/INFO] [SO] lwjgl.org
```

`System.out` в этой сессии — подкласс PrintStream, передающий сообщения JUL
логгеру `SOUT`, далее через `BridgeHandler` в Tinylog. ОС stdout — анонимный pipe;
проверяли именно Java game log. До вызова метод `Version.main` строки `lwjgl.org`
не печатал: она взята из другой записи CP того же класса.

Цель: `org.lwjgl.Version.main([Ljava/lang/String;)V`, Method
`0x1e39b68bbd0`, байткод `0x1e39b68bba0`, длина 21, `max_stack=2`, без
exception handlers, `_code=0`. Деоптимизация не понадобилась.

- CP: `System.out #40`, `println(String) #48`, строка `#201`.
- Новое стандартное тело: `b200281300c9b60030b1`.
- Живое ядро: `ae0100e70b008603007c` (10 байт), оставшиеся 11 байт сохранены.
- Readback совпал побайтно и декодировался обратно в стандартное тело.
- Probe вернулся из Java и отсоединил поток: `invocation passed`.
- Исходные 21 байт `05ae0100ae0200860300ae0400ae05008603006d7c`
  восстановлены и проверены новым чтением. PID 4884 остался жив и отвечал.

Бэкап и последние результаты оставлены локально, вне Git:
`jvm-tools/out/live-println/version-main-4884.json`, `patch.log`, `restore.log`,
`println-20261130-1.log`. Загруженная probe DLL остаётся в процессе до его выхода;
рабочий поток завершён. Другие логи проекта и игры не удалялись.

## Повторение

Команды из корня репозитория, PID каждый раз получать заново:

```powershell
Get-Process stalzonew
$python = "$PWD\jvm-tools\.venv\Scripts\python.exe"
cmake --build jvm-native/build --config Release --target sz_jvm_println_probe -j 4
Set-Location jvm-tools
& $python -m sza.live_patch 4884 --class org/lwjgl/Version --method main --descriptor '([Ljava/lang/String;)V' --println lwjgl.org
& $python -m sza.live_patch 4884 --class org/lwjgl/Version --method main --descriptor '([Ljava/lang/String;)V' --println lwjgl.org --apply --backup out/live-println/version-main-4884.json
Set-Location ..
Copy-Item jvm-native/build/Release/sz_jvm_println_probe.dll jvm-tools/out/live-println/println-20261130-1.dll
./jvm-native/tools/load-probe.ps1 -ProcessId 4884 -DllPath jvm-tools/out/live-println/println-20261130-1.dll
Get-Content jvm-tools/out/live-println/println-20261130-1.log
rg -n -F 'lwjgl.org' 'C:\Program Files (x86)\Steam\steamapps\common\STALZONE\logs\client.log'
```

Для нового прогона нужны новые имена бэкапа и копии DLL. Бэкап создаётся
эксклюзивно до первой записи и содержит исходные байты всех планируемых записей,
включая поля деоптимизации, если она запрошена. Probe вызывает только уже
инициализированный интерпретируемый `Version.main(null)`; скомпилированную цель
отклоняет. Лог probe появляется постепенно, дождаться `invocation passed`.

Восстановление для этого прогона (из `jvm-tools`, только в том же процессе):

```python
import json
from pathlib import Path
from sza import Process
from sza.live_patch import write_memory

backup = json.loads(Path("out/live-println/version-main-4884.json").read_text())
address = int(backup["bytecode_addr"], 16)
original = bytes.fromhex(backup["original"])
with Process(backup["pid"]) as process:
    assert process.read(address, len(original)).hex() == backup["patch"]
write_memory(backup["pid"], address, original)
with Process(backup["pid"]) as process:
    assert process.read(address, len(original)) == original
```

## Кодировка и границы

`live_patch.reference_operand` инвертирует существующий runtime decoder:
field/invoke получают little-endian индекс CP-cache, строка — индекс resolved
references. Для строки используются fast `ldc` (`e6/e7`), потому что обычный
`ldc_w` и fast `ldc_w` имеют разные операнды. До Rewriter (cache отсутствует)
сохраняются обычные CP-индексы. Новые CP-записи не добавляются.

`--println` заменяет тело void-метода, требует исходный `max_stack >= 2` и
отсутствие обработчиков исключений. Это не вставка перед исходным телом:
исходная логика не исполняется до восстановления. Поэтому в проверке выбран
библиотечный диагностический `main`, вызываемый явно. Размер и остальные
метаданные метода не меняются. Смещения зависят от сборки JVM. Тела с inlining
и массовая деоптимизация этим прогоном не проверялись.

## Проверки

```powershell
./jvm-tools/.venv/Scripts/python.exe -m unittest discover -s jvm-tools/tests
# из jvm-tools:
./.venv/Scripts/python.exe -m sza.live_patch --self-test
# из корня:
ctest --test-dir jvm-native/build -C Release --output-on-failure
```

Python: 34/34; self-test: 6/6 новых CP-проверок плюс прежние const-return
asserts; native CTest: 2/2. Проверяются linked/unlinked CP, little-endian
операнды, широкий индекс строки, fast ldc, modified UTF-8, отсутствующие ссылки,
неверный holder, ошибочный round-trip и переполнение длины. Live-подтверждение
отдельно описано выше; исторические логи не использовались вместо нового вызова.
