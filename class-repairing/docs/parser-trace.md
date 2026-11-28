# Локальная трассировка нативного парсера E629

`tools/trace_e629_parser.py` читает страницы работающей JVM через существующий
`Process` (только `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`) и исполняет их
в отдельном Unicorn. Ничего не исполняется и не записывается в игре. Адреса
Thread/TEB каждый раз выбираются заново из текущего процесса; адреса из отчётов
не предназначены для повторного использования.

## Воспроизведение

Из `class-repairing`, с установленными Capstone/Unicorn в `jvm-tools/.venv`:

```powershell
$gamePid = (Get-Process stalzonew).Id
..\jvm-tools\.venv\Scripts\python.exe -m tools.trace_e629_parser --pid $gamePid --limit 1000000 --out out/parser-trace.json
..\jvm-tools\.venv\Scripts\python.exe -m tools.trace_e629_parser --pid $gamePid --sweep --tags '61,6d,a5,89' --out out/parser-known-tags.json
..\jvm-tools\.venv\Scripts\python.exe -m tools.trace_e629_parser --pid $gamePid --sweep --tags '61,6d,a5' --probe --out out/parser-operands.json
```

Полный selector sweep: убрать `--tags` у второй команды. В первом CP-entry
после расшифровки создаётся локальный checkpoint. Для каждого selector
восстанавливаются память и регистры Unicorn, меняется только возвращённый
decoded tag. Исполнение ограничено 10 000 инструкций на selector и
останавливается на следующем CP tag. Изменённая запись не публикуется.

`--probe` дополнительно подставляет значения на возврате scalar readers:
ноль, единицы, границы, one-bit шаблоны и 16 пар с seed `0xe629`.
У каждого из трёх tags — 57 проб, всего 171. Отчёты ограничивают хвост
инструкций, число reader events и записей в CP. В отчёте сохранены команда,
hash инструмента, входа, JVM и значения регистров. Генерируемые JSON в Git
не добавляются. CLI атомарно публикует `status=starting` до чтения таблиц и
процесса, затем окончательный отчёт. Ошибка настройки записывается как
`status=failed`, поэтому старый успешный отчёт не выглядит текущим.
Нулевой и отрицательный instruction limit отвергаются до запуска Unicorn.

Малые проверки моделируемой CRT и ABI:

```powershell
..\jvm-tools\.venv\Scripts\python.exe -m unittest discover -s tests -p test_trace_e629_parser.py -v
```

Проверены overlapping `memmove`, чтение `strnlen` из локальной памяти с
ограничением длины, stack arguments 5 (`RSP+0x28`, длина) и 8 (`RSP+0x40`,
JavaThread). CRT `memcpy/memmove/memset/strlen/strnlen` моделируются, потому что
установленная CRT использует неподдержанные Unicorn AVX-инструкции.
Нативный код парсера, включая private executable helpers, исполняется.
Всего пять тестов: дополнительно проверены отклонение `limit<=0` и замена
старого отчёта при отказе настройки.

## Проверенный вход и checkpoint (28 ноября 2026)

- JVM SHA-256:
  `39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
- В последнем прогоне PID `13336`; имя класса `9788`.
- ZIP entry `7c9648ebffe9880a10cbad03597d9772`, выбранная как самая короткая
  непустая 32-символьная запись текущего `classes.jar`.
- SHA-256 шифротекста:
  `fbc702ed42e9a1c93239c6b860a499bcb5204b34773e7ef4f42e9cf03e853bc6`.
- Префикс stream: `b6a20d0e5f7c2c85f7d4a9471a1bc891`.
- Inner wrapper: `jvm.dll+0x1de3890`. Ему нужен восьмой аргумент
  JavaThread: без него остановка после 691 инструкции на
  `jvm.dll+0x1de455e`, обращение `[rdi+0x378]`, `rdi=0`.
- С реальным TLS Thread wrapper вернулся после примерно 207 тысяч
  инструкций, без ошибки Unicorn. Содержимое буфера у первого native reader
  целиком совпало с `ClassArchiveDecoder.read_record(...).stream`.
  Это подтверждает достижение парсера, а не успешную загрузку в игре.
- `0x1510900` возвращает **смещение cursor**, не decoded scalar.
  Scalar readers: byte `0x156ed10`, word `0x156ed50`, dword `0x156edc0`.
- Checkpoint после чтения CP tag: `0x13f6ded`, инструкция
  `mov byte ptr [rbp+0x248],al`. Естественные tags этого входа:
  `8d,99,8d,99,89`.

`stream_matches` означает полное совпадение stream у reader с Python cipher;
`wrapper_returned` — возврат локальной эмуляции; `cp_checkpoint_reached` —
достижение конкретного decoded-tag checkpoint. Эти состояния не являются
проверкой всех CP-тегов, связывания или исполнения класса в target.

## Измеренные новые формы

Все word ниже — результаты native scalar reader, до преобразования CP.
`rol8`/`ror16` — циклические сдвиги указанной ширины; сложения word берутся
по модулю 65536. Формулы совпали с CP stores во всех 171 пробах.

| Decoded tag | Payload | Runtime tag | Записываемое значение слота CP |
|---|---|---|---|
| `61` | word `a`, byte `b` | `01` | `(((a+0x1975)&0xffff)<<16) \| rol8(b,5)` |
| `6d` | word `a` | `02` | `(a+0x67a5)&0xffff` |
| `a5` | word `a`, word `b` | `10` | `(((a+0x79dd)&0xffff)<<16) \| ((ror16(b,1)+0xda80)&0xffff)` |

Runtime tags сами обфусцированы: например стандартный Integer, custom tag
`89`, записывает runtime tag `0b`. Нельзя трактовать `01/02/10` как
стандартные JVM теги.

Независимый контроль известной формы `89`: native dword reader вернул
`0xe0823937`, native CP store — `0x201a85b3`, в точности
`0xe0823937 ^ 0xc098bc84`. Это совпало с прежней моделью Integer.

## Проверка семантики через нативную диагностику

```powershell
..\jvm-tools\.venv\Scripts\python.exe -m tools.trace_e629_parser --pid $gamePid --limit 1000000 --sweep --tags '61,6d,a5' --cp-index 5 --finish --out out/parser-diagnostics.json
```

Пятая запись — последняя в CP входа `9788`. Подмена первой записи меняла
длину её payload и сбивала последующие записи; ошибки `Unknown constant tag`
в таком опыте не подтверждали семантику. Поэтому диагностика берётся после
подмены последней записи. `--finish` останавливает локальное исполнение при
попытке создать `ClassFormatError` и сохраняет относящиеся к нему строки
на локальном стеке, не уходит в рекурсивную загрузку класса исключения.

- `61`: `Bad method handle kind at constant pool index 5 in class file 9788`.
  **MethodHandle подтверждён потребляющим verifier**, не только длиной записи.
- `a5`: `Missing BootstrapMethods attribute in class file 9788`.
  **InvokeDynamic подтверждён последующим parser check**.
- `6d`: store выполнен, затем чтение вне доступной памяти на
  `jvm.dll+0x18dcbde`; специфичной диагностики MethodType нет.
  **MethodType остаётся гипотезой**, хотя форма и runtime store установлены.

Изменение длины последней записи также сдвигает дальнейший class header.
Нельзя считать такой опыт корректным полным class-file для исполнения.
Следующий шаг: отдельный валидный fixture с неиспользуемым CP entry нужной
ширины, правильными ссылками и BootstrapMethods; подтвердить MethodType,
порядок bootstrap/name-and-type в `a5` и все MethodHandle reference kinds.
Не подключать формы к рабочему encoder/decoder до проверки этих контрактов.

CP Module/Package, альтернативные пути парсера и генерация классов во время
работы здесь не решены. Runtime detour/hook не устанавливался.
