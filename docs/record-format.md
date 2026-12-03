# Описание формата записей в данных

Как хранить всё, что зависит от сборки `jvm.dll`, чтобы код перевода записей
(`crates/sz-archive/src/record/`) содержал только алгоритм. Схема шага 1:
[archive-decoder.md](archive-decoder.md).

## Что зависит от сборки

Опись старого кода (`restore_class.py`, `restore.rs`, `encoder.py`, 2026-12-02):

| Что | Сколько | Пример |
|---|---|---|
| Таблицы ключ → значение | 17 | опкод `0x7b` → ширина 3, стандартный `0x1f` (`aload_1`) |
| Формулы операндов | 35 | Class, вариант `0xda`: `rotate(a, 10) ^ 0x460 - 0x102c` |
| Константы и формулы внутри функций | ~38 | число полей: `word ^ 0x1c7a` |

Сейчас каждая константа записана в 2–3 местах: в Python-декодере, в Rust и в
обратном виде в кодировщике `encoder.py`. В новом коде она записана один раз,
в данных, а обратную формулу для кодирования строит библиотека.

Общее, а не своё для сборки, остаётся в коде: стандартные опкоды JVM, имена
атрибутов, формат аннотаций и StackMapTable.

## Два файла

| Файл | Кто пишет | Что внутри |
|---|---|---|
| `data/jvm-tables.json` | инструмент `sz tables snapshot` | таблицы, снятые из памяти `jvm.dll` (уже есть) |
| `data/formats/<sha256>.toml` | человек или будущий `sz tables find` | описание формата: опкоды, маски, формулы |

Описание формата — в TOML, а не в JSON: TOML понимает шестнадцатеричные числа
(`0x460`) и комментарии, а описание правят руками и проверяют глазами.

## Формулы

Формула — цепочка операций над 16-битным словом (у Float и длин атрибутов —
32-битным), слева направо, с переполнением по модулю ширины слова:

```
"rotl 10, xor 0x460, sub 0x102c"      rotate(a, 10) ^ 0x460 - 0x102c
```

| Операция | Значение |
|---|---|
| `add k`, `sub k` | сложить, вычесть |
| `rsub k` | `k - x` |
| `xor k` | исключающее или |
| `rotl n` | циклический сдвиг влево |
| `lanes n (низ \| верх)` | младшие `n` бит и старшие биты меняются отдельно, без переноса между ними |

Пример `lanes`: старая формула пары `(0x69, 0x76)`

```python
split_lane(rotate(a, 4), 12, 0x0a48, 0xb)
```

записывается как `"a: rotl 4, lanes 12 (add 0xa48 | xor 0xb)"`. Этих операций
хватает на все 35 формул операндов и на формулы заголовков, полей и методов.
Все операции обратимы, поэтому обратную формулу для кодирования своих классов
можно получить, обращая операции в обратном порядке. Это появится вместе с
кодированием, пока библиотека только декодирует.

## Схема файла

Сокращённый пример. Полный файл для текущей сборки:
[`data/formats/39719e60….toml`](../data/formats/39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb.toml).
Он сгенерирован из старого декодера скриптом
[`analysis/migration/make_format.py`](../analysis/migration/README.md), и
каждая формула сверена со старой лямбдой (16 бит — на всех 65 536 значениях,
32 бита — на 200 тысячах случайных).

```toml
# Формат записей классов для jvm.dll 39719e60…
jvm_sha256 = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb"

[header]                                      # магия E629 — в шифре, она общая для всех сборок
pool_count = "sub 0x4111"                     # слово [6:8]
major = "sub 0x38ed, xor 0xa7"                # слово [2:4]
minor = "xor 0xa7"                            # слово [4:6]

[pool]
entry_xor = { offset = 0x179, mask = "38f67abf29209cfa21bbd3d4aef903" }
tags = { utf8 = 0x8d, integer = 0x89, float = 0x81, long = 0x85, double = 0x71, class = 0x99, string = 0xad }
integer = "xor 0xc098bc84"                    # 32 бита
utf8_length = "rotl 1, sub 0xaf, xor 0x116"   # затем две поправки битов, они в коде

[pool.class]                                  # вариант → формула индекса
0xda = "rotl 10, xor 0x460, sub 0x102c"
0xdb = "rotl 7"

[pool.string]
0x10 = "rotl 5, add 0x2fa7, rotl 1"

[pool.float]                                  # 32 бита
0xe7 = "rotl 26"

[pool.pairs]                                  # стандартный тег и формулы двух слов
tags = { 0x69 = 11, 0x75 = 9, 0x79 = 12, 0x7d = 10 }
0x6976 = ["b: rotl 5, xor 0x3be", "a: rotl 4, lanes 12 (add 0xa48 | xor 0xb)"]

[pool.xors]                                   # тег и вариант → маска от начала записи
0x99db = { offset = 0x21f, mask = "e67c36fb8751f9" }

[pool.swaps]
0x99dc = { left = 0x1ab, right = 0x27c, width = 9 }

[class]
hierarchy = { offset = 0x111, width = 7 }     # таблица — в jvm-tables.json
this_word = 0x682d
flags = "rotl 13"
super = "sub 0x34e"
interface = "sub 0xaa26"

[fields]
count = "xor 0x1c7a"
swap = { left = 0x1b, right = 0x36f, width = 14 }
attributes = "xor 0x9d7b, rotl 14, sub 0x93f6"
descriptor = "sub 0xc7d5"
name = "rotl 4"
access = "xor 0x3e98, sub 0x2b4c"

[methods]
count = "xor 0x5564"
xor = { offset = 0x57, mask = "5554bb" }
attributes = "xor 0x8c36"
descriptor = "sub 0x9a3a"
flags = "add 0x9054, xor 0x9569"
name = "xor 0x7456"

[code]
size = "sub 0x1ef317f9, xor 0xcd574c03"       # 32 бита
max_locals = "xor 0xe844"

[opcodes]                                     # свой опкод → [ширина, стандартный]
0x7b = [3, 0x1f]
0x80 = [4, 0x5b]

[opcodes.branches]                            # свой → стандартный
0x26 = 0xa7

[opcodes.switches]
0xa1 = 0xaa

[opcodes.wide]
prefix = 0x23
opcodes = [0x8e, 0x3a, 0xa7, 0x90, 0x55, 0x3d, 0x8c, 0x5b, 0xc1, 0xd1, 0x8a]

[transforms.integer]                          # опкод 0x7d: селектор → цепочка над int
opcode = 0x7d
0xc0 = "add 0xc26de84c"
0x12 = "add 0x4953912f, xor 0x69c42b23"

[transforms.long.0x51]                        # три опкода, селектор → цепочка над long
0x16 = "add 0xc487e9870bc4d360, sub 0xbe8e057c311ba002, add 0x3d00006923d7afcf"
```

## Код из памяти игры

Интерпретатор исполняет те же свои опкоды, что и архив, а связывая класс,
дописывает ещё свои: ускоренные `getfield`/`putfield`, склейки из двух
инструкций, операнды-номера кэшей вместо номеров пула. Опкоды, которые
пишет только интерпретатор, лежат в разделе `[runtime]` (старый
`RUNTIME_INSTRUCTIONS` и особые случаи `translate_code`):

```toml
[runtime]
fast_aldc = 0xe6                              # ldc строки: u1 номер разрешённой ссылки
fast_aldc_w = 0xe7                            # то же, u2 little-endian
iload_pair = 0xef                             # iload, iload
aload_getfield = [0xe0, 0xe4, 0xf9]           # aload_0, getfield

[runtime.instructions]                        # опкод → [ширина, стандартный]; раньше [opcodes]
0xd7 = [3, 0xb4]
```

Обратно (для правки в памяти) — [`record/encode.rs`](../crates/sz-archive/src/record/encode.rs):
свой опкод подбирается по таблице `[opcodes]` и проверяется переводом назад.

Перевод — [`record/runtime.rs`](../crates/sz-archive/src/record/runtime.rs):
`code_attribute` берёт код, таблицу исключений и карту стека метода и
номера пула из кэшей класса (`Linked`, у несвязанного класса их нет и
операнды ещё номера пула). Пул для проверок разбирается из стандартной
кодировки (`Pool::parse`).

## Что остаётся в коде

Три места слишком нерегулярны для цепочки операций, они остаются в коде с
комментарием, откуда взялись:

- поправки длины Utf8 после формулы: `если бит 0x200 не стоит, вычесть 0x400`,
  затем `len ^= (len & 0x4000) << 1`;
- `max_stack` хранится little-endian, младшие 6 бит должны быть нулями;
- порядок слов в заголовках полей, методов и атрибутов.

Если новая сборка `jvm.dll` поменяет и это, придётся править код. Остальное
меняется только в данных.

## Что не переносим

- Адреса таблиц в `jvm.dll` (`read_archive_tables`) переезжают в
  `jvm-tables.json` вместе со снятием таблиц, а не сюда.

## Новые зависимости

| Крейт | Версия | Зачем |
|---|---|---|
| [toml](https://github.com/toml-rs/toml) | 1.2 | чтение `data/formats/*.toml` |
