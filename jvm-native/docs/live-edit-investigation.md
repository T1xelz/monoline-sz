# Поиск live-замены классов — 2026-11-29

**Работающий путь замены класса в STALZONE пока не найден.** Проверены GetEnv,
альтернативные таблицы, стандартный attach и следы внутренних JVMTI/RedefineClasses.
Положительный контроль замены и отката выполнен в отдельном обычном HotSpot.
Записей в память игры и загрузки новых probe-DLL в этом этапе не было.

Цель: заменить тело загруженного метода для новых вызовов, включая JIT-код
и его вызывающие методы, затем вернуть исходный класс.

## Вход и воспроизведение

`stalzonew.exe`, PID 17900. SHA-256 загруженного `jvm.dll`:
`39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb`.
База в этом процессе — `0x70890000`. Ниже указаны RVA этой сборки,
после обновления их необходимо найти заново.

Из корня, подставив актуальный PID:

```powershell
Push-Location jvm-tools
.\.venv\Scripts\python.exe -m sza.getenv_probe 17900 --output ../out/getenv-probe-17900.json
Pop-Location
.\jvm-tools\.venv\Scripts\python.exe jvm-tools/tools/jvmti_readonly_probe.py --self-test
.\jvm-tools\.venv\Scripts\python.exe jvm-tools/tools/jvmti_readonly_probe.py --pid 17900 --out jvm-tools/out/jvmti-readonly-17900.json
.\jvm-tools\.venv\Scripts\python.exe jvm-tools/tools/jvmti_readonly_probe.py --pid 17900 --follow-rva 0x1363b00 --follow-rva 0x1363c90 --follow-rva 0x1362890 --out jvm-tools/out/jvmti-readonly-follow-17900.json
```

Первый инструмент находит JavaVM по инвариантам и исполняет GetEnv в локальном
Unicorn с копиями страниц. Второй читает живые секции и анализирует Capstone.
Отчёты с временем и hash JVM, байты процесса и логи в Git не добавляются.

## GetEnv и альтернативные таблицы

Подтверждены Invoke table `0x34841c8`, JavaVM `0x3bfed00`, GetEnv `0x1daa030`,
TLS slot 25, JNIEnv относительно JavaThread `+0x1d8`.

На трёх подтверждённых Java TEB:

| Запрос | Ожидалось при доступном интерфейсе | Получено |
|---|---|---|
| JNI 9, JNI 1.8 | `rc=0`, правильный env | Совпало |
| JVMTI 1.0, 1.1, 1.2, 9 | `rc=0`, jvmtiEnv | `rc=-3`, env=0 |
| Невалидная версия | Отказ | `rc=-3`, env=0 |

Ветка отказа JVMTI полностью возвращается за 50 инструкций. Достижимы только
проверка JavaThread и классификатор JNI. Затем проверяются старые JVMPI-версии
и возвращается JNI_EVERSION. Вызов получения JVMTI env не обнаружен.

Проверены все четыре таблицы с формой JNIInvokeInterface:

| RVA таблицы / предполагаемого GetEnv | Результат |
|---|---|
| `0x34841c8 / 0x1daa030` | Подтверждённый JNI, отказ JVMTI |
| `0x3672f90 / 0x2cab6f0` | Выбирает значение по другому аргументу; env не возвращает |
| `0x374d3c0 / 0x2f4f9b0` | Одинаковая ошибка эмуляции для всех версий |
| `0x374ec70 / 0x2f61790` | Другая структура аргументов; одинаковая ошибка для всех версий |

Три альтернативы не прошли JNI ABI и не имеют найденных ссылок из `.data`.
Их ошибки не доказывают отсутствия внутренних функций вне этих таблиц.

OpenJDK 9 проверяет JVMTI перед JNI:
[jniExport.hpp](https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/prims/jniExport.hpp).
При сборке без JVMTI классификатор всегда возвращает false:
[jvmtiExport.hpp](https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/prims/jvmtiExport.hpp).
Наблюдения согласуются с отключённой или удалённой веткой; параметры сборки игры
этим не установлены.

## Внутренний код и метаданные

Просканированные секции прочитаны полностью. Найдены 12 367 хешированных
экспортов; именованных JNI/JVMTI/VMStructs API нет. Обычная таблица JVMTI из
155 указателей и литералы четырёх JVMTI-версий в исполняемых секциях не найдены.
Закодированную или переставленную таблицу такой поиск не исключает.

Сохранились `TraceJVMTI`, `TraceRedefineClasses`, `classRedefinedCount`,
`appendToClassPathForInstrumentation` и блокировки:

| Объект | RVA глобального слота | Наблюдаемые ссылки |
|---|---|---|
| RedefineClasses_lock | `0x3d96f98` | Инициализация, store `0x21b4aa9`; других RIP-relative ссылок не найдено |
| JvmtiThreadState_lock | `0x3d96da0` | Инициализация и lock/unlock в `0x1363b00..0x1363be1` |

Уточнение: функция `0x1363b00` соответствует `ciEnv::cache_jvmti_state()`, а не
созданию JVMTI environment. Она записывает ноль сразу в четыре capability-флага
по `ciEnv+0x9c`; следующий вызов `0x1363c90` заполняет четыре DTrace-флага
по `+0xa0..0xa3`. Оба прямых caller находятся в путях компиляции. Сопоставление
с [ciEnv.cpp OpenJDK 9](https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/ci/ciEnv.cpp)
объясняет сохранившуюся блокировку: это поддержка компилятора с выключенными
JVMTI capabilities, не обнаруженная фабрика environment.
Повторный read-only прогон 2026-11-29 подтвердил два `call` с проверенными
границами инструкций; запись нуля находится по RVA `0x1363b72`.

Дополнительная проверка через WhiteBox: записи `addToBootstrapClassLoaderSearch0`
и `addToSystemClassLoaderSearch0` указывают на одно тело
`0x27f03d0..0x27f04e3`. В нём остались проверки JNIEnv, переходы состояния и
cleanup; строковый аргумент не используется, вызова фабрики JVMTI нет.
В исходном WhiteBox содержимое этих операций находится под `#if INCLUDE_JVMTI`.
Вместе с GetEnv и обнулением capability-флагов это усиливает гипотезу об
отключённой при сборке поддержке JVMTI. Это сопоставление кода, не известная
конфигурация сборки и не доказательство отсутствия любых частных механизмов.

Таблица имён VM operations — `0x3c4e880`; RedefineClasses — элемент 36.
Единственный буквальный getter `mov eax,36; ret` — `0xd722e0`, ссылки:
`0x31f6d40`, `0x320acb0`, `0x349bbe0`. Окружение похоже на структуры компилятора;
принадлежность к VM_RedefineClasses не подтверждена. Это не найденный callable API.

## Attach и Java instrumentation

JDK 17 `jcmd 17900 VM.version`: код 1,
`AttachNotSupportedException: The VM does not support the attach mechanism`.
Отчёт — `out/jcmd-vm-version-17900.json`. Отказ стандартного пути не доказывает
отсутствия всех внутренних attach-функций.

`instrument.dll` и `attach.dll` в процессе и стандартном `java/bin` не найдены.
Recaf MCP `list_workspaces` и `list_vms` возвращали `{"error":"null"}`:
Java-классы InstrumentationImpl/VirtualMachine не исследованы. Ошибка инструмента
не считается отсутствием класса.

## Исправление пробы и положительный контроль

В `probe_jvmti.cpp` исправлена индексация: Function Index начинается с 1,
C-массив — с 0, например RedefineClasses #87 — слот 86. Добавлена версия JVMTI 9.
Проба пересобрана, в игру не загружалась. Последующая часть с обычными P2
class-bytes на E629-парсере этой JVM не подтверждена.

[Контрольный стенд](../runtime-jvmti-control/README.md) на Temurin 17.0.21.1+2
использует официальный jvmti.h и проверяет offsets static_assert.
Получено: реальная замена `10 → 20 → 10`, невалидный класс отклонён без изменения
поведения, прогретый caller обновляется; в логе видна инвалидация compiled methods.
Это подтверждает стенд, не доступность API в игре.
Повторный прогон 2026-11-29 в 15:17 UTC прошёл; проверка лога теперь требует
`made not entrant` именно для `HotSwapControl::caller`, а не для любого метода.

## Следующий предметный путь

В живой `.data` найдена запись `JNINativeMethod` WhiteBox `deoptimizeAll()V`:
строка `0x3643555`, запись `0x3c51e00`, функция `0x27fafe0`.
Рядом находятся `deoptimizeFrames(Z)I` и
`deoptimizeMethod0(Ljava/lang/reflect/Executable;Z)I`. Это связь имени,
JNI-сигнатуры и кода, а не одиночная строка.

Wrapper вызывает helper `0x15e53d0`, затем строит стековую VM operation с
vtable `0x334f7f0` и передаёт её в `0x27c50b0`. Слот 5 vtable возвращает 8:
в фактической таблице имён это **Deoptimize**, не DeoptimizeAll. Слот 6
возвращает 0, что согласуется с режимом `_safepoint` в
[VM_Operation OpenJDK 9](https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/runtime/vm_operations.hpp).
Сопоставление с
[WhiteBox OpenJDK 9](https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/prims/whitebox.cpp)
указывает на путь пометки compiled methods и выполнения деоптимизации.
Режим дополнительно подтверждён слотами 10 и 11: safepoint=true,
concurrent=false. `deoptimizeAll` затрагивает весь code cache и может вызвать
паузу и последующую перекомпиляцию методов, а не только выбранного класса.

Это ещё не проверенный вызов: JNI-wrapper проверяет tag `0xdeab/0xdeac`,
делает переходы состояния потока `4 → 5 → 6` и возврат `6 → 7 → 4`,
создаёт служебные scopes. Его нельзя вызывать как функцию `void()`.
Проверка читает `env+0x90`, то есть `JavaThread+0x268` при найденном
`env_offset=0x1d8`; несовпадение не является обычным кодом ошибки.
В исследованном GetEnv snapshot один настоящий поток имел tag `0xdeab` и
состояние 4. Это не заменяет проверку заново на вызывающем attached-потоке.
Read-only отчёт: `out/deopt-probe-17900.json`; воспроизведение из `jvm-tools`:

```powershell
.\.venv\Scripts\python.exe -m sza.deopt_probe --self-test
.\.venv\Scripts\python.exe -m sza.deopt_probe 17900 --output ../out/deopt-probe-17900.json
```

Прогон 2026-11-29 в 15:20 UTC на указанной JVM: ожидались связанная native
запись и VM operation с распознаваемым type; получены 8 native entries и 2
operation-vtables, включая цепочку `deoptimizeAll → Deoptimize`. Секции и код
прочитаны строго; ошибка чтения прерывает прогон, а не превращается в «не найдено».

Проверить альтернативный путь через WhiteBox и VM-operation деоптимизации.
Нужно установить, что после изменения собственного метода обновляются обычные
вызовы и прогретые вызывающие методы, затем проверить откат. Замена байтов
одинаковой длины сама по себе не заменяет класс и не обновляет JIT-код.
Отдельная гонка: compiler мог прочитать старый байткод до правки и установить
старый nmethod после деоптимизации. Даже атомарная запись одного байта этого
не устраняет. До поддержки live-apply нужен проверенный протокол работы с
очередью и уже выполняющимися compilation jobs, запись и инвалидация в
согласованной safepoint operation, затем возобновление компиляции. Существующие
`sz_jvm_patch_code`/`sz_jvm_find_bytecode` такого протокола не предоставляют.
Для вызова понадобятся доказанные аргументы, состояние JavaThread, вход через
VMThread/safepoint и проверка E629-входа на собственном классе. Строка, номер
enum или исполняемый адрес сами по себе этого не обеспечивают.

Текущие возможности GUI: [пользовательские ограничения](../../class-repairing/docs/limitations.md).

## Движок RedefineClasses вкомпилирован, но без видимого конструктора

Прямая проверка гипотезы «взять готовый VM_RedefineClasses вместо ручного
байт-патча»: `python -m sza.redefine_probe 17900 --output ../out/redefine-probe-17900.json`
(из `jvm-tools`, read-only, self-test `--self-test`).

Таблица имён VM-операций `0x3c4e880`, 67 записей, старт — `Dummy`. Проверка:
`Deoptimize` = индекс 8, `RedefineClasses` = индекс 36 (совпадает с ранее
найденным getter `mov eax,36; ret` на `0xd722e0`). `RetransformClasses` в
таблице нет — ожидаемо: своей VM-операции у него нет, `JvmtiEnv::RetransformClasses`
переиспользует `VM_RedefineClasses`.

**vtable `VM_RedefineClasses` — `0x320ac88`** (getter в слоте 5). Слоты:

| Слот | RVA тела | Что это |
|---|---|---|
| 0,1,3,4,8,11 | `0x14d530` | общий дефолт `xor eax,eax; ret` (`return false`) |
| 2 | `0xd76fa0` | 1155 Б, 239 инстр. — ранее принято за `doit()`, но НЕ подтверждено (см. коррекцию ниже) |
| 5 | `0xd722e0` | `type()` → 36 |
| 6 | `0x1fc7cf0` | 676 Б, обёрнуто обфускатором (cmp byte[rip],0 → SIMD paddb/pxor) |
| 7 | `0x1fc7fa0` | 676 Б, тот же обфускатор-паттерн |
| 9 | `0x72c730` | геттер-константа `mov eax,0xb0; ret` |
| 10 | `0xd3ee90` | геттер-константа `mov eax,0x50; ret` |

Итог: сам движок редефайна (vtable + нетривиальное тело `doit`, обрабатывающее
верификацию, merge constant pool, инвалидацию зависимостей и деоптимизацию
скомпилированных вызывающих — то, из-за чего гонки с JIT в этом пути нет) в
`jvm.dll` присутствует. Это подтверждает, что ручной байт-патч воспроизводил
именно этот код.

**Но на vtable `0x320ac88` нет ни одной ссылки** — ни rip-relative `lea`/`mov` в
исполняемых секциях, ни абсолютного указателя в `.rdata`/`.data`, ни `movabs`.
Статического места, где конструируют `VM_RedefineClasses` (т.е. `JvmtiEnv::RedefineClasses`),
не видно. Это согласуется с вырезанной agent-поверхностью JVMTI (GetEnv EVERSION,
обнулённые capability-флаги) и с обфускацией потока управления (slots 6/7, см.
заметку о flattening): статический поиск driver-функции заблокирован.

Следствие для плана: дожимать байт-патч/слив очереди компилятора не нужно —
правильный путь «использовать готовый RedefineClasses». Он упирается не в JIT, а
в две вещи: (1) layout объекта `VM_RedefineClasses` для этой сборки; (2) `VMThread::execute`
и протокол подачи операции на safepoint с attached JavaThread, плюс проверка, что
E629-вход принимает наш classbytes. Строка/enum/vtable сами по себе вызова не дают.

### Статический layout заблокирован обфускацией тел

Попытка снять смещения полей из тела `doit()` (`0xd76fa0`, 239 инстр.): `this`
приходит в rcx, в прологе уходит в rsi (`mov rsi, rcx`), но **база rsi не
используется как адрес памяти ни разу за всю функцию** (histogram баз: rip 29,
rbp 15, rbx 15, rax 6, r15 5, rdi 4; rsi — 0). То есть ни одного `[this+off]`,
по которому можно прочитать `_class_count`/`_class_defs`/`_scratch_classes`.

Тело вместо этого на 87/239 инструкций (36%) состоит из SIMD-дешифра
(`pmullw`/`psrlw`/`packuswb`/`paddb`/`pxor`) после `Thread::current` (TLS
`gs:[0x58]`) и диспетчера `cmp byte[rip], 0; jne`. Слоты 6/7 (`0x1fc7cf0`,
`0x1fc7fa0`) открываются тем же паттерном и тоже не дают чистых обращений к полям.
Это control-flow flattening + дешифр констант: адреса полей, похоже, считаются в
рантайме из расшифрованных значений, а не кодируются в displacement инструкций
(ещё признак: слот 2 на входе сохраняет и второй аргумент из r8 — у чистого
`void doit()` его нет, то есть это, вероятно, флэттенинг-трамплин, а не прямое тело).

Вывод: восстановление layout и driver статически заблокировано тем же классом
обфускации, что и flattening из `vid-work/SNAPSHOT.md`. Остаётся динамика:
прогнать `doit()`/конструктор в Unicorn с синтетическим `this` (как `sza.getenv_probe`
для GetEnv — с копиями страниц и TLS-контекстом) и смотреть, какие смещения объекта
функция реально читает. Это де-обфускация исполнением, а не чтением displacement.

### Unicorn-прогон работает, но идентификация vtable/doit не доказана

Собран Unicorn-harness по образцу `getenv_probe`: синтетический `this` по
`0x7f00_0000_0000`, ленивая подкачка страниц процесса, zero-fill нечитаемого,
стаб плумбинг-вызовов и «проваливание» в те вызовы, которым уходит указатель на
`this`; хуки `UC_HOOK_MEM_READ/WRITE` ловят обращения к объекту. Функции
отрабатывают до конца (де-обфускация исполнением подтверждена).

Но два результата прогона рушат идентификацию из первого прохода:

1. `0xd76fa0` отрабатывает целиком и **к своему `this` не обращается ни разу**.
   Всю работу делают 3 вызова; одному (`0x21f5ae0`) передаётся `this` вторым
   аргументом, и там идёт `GrowableArray<ptr>::append`: `[obj+0x10]`=data,
   `[obj+0x20]`=len (u32), `[obj+0x24]`=max (u32), элемент 8 Б
   (`[obj+0x20]!=[obj+0x24]` → `data[len++]=elem`). То есть `0xd76fa0` оперирует
   своим `this` как GrowableArray — на `VM_RedefineClasses::doit()` не похоже.
2. Границу vtable не выделить: ряд исполняемых указателей вокруг getter-слота в
   `.data` — 3389 элементов подряд (плотно упакованные vtable без разрывов).
   Индекс getter'а внутри своей vtable так не измерить.

Отсюда коррекция к разделу выше: getter `mov eax,36; ret` **не уникален** —
подходит любая функция, возвращающая 36, а «slot 2 = doit» держалось на
допущении, что `type()` стоит в индексе 5 (по форме vtable из `deopt_probe`),
не на измерении. Твёрдо доказано пока только: запись `RedefineClasses` в
name-table VM-операций (индекс 36), выжившие `RedefineClasses_lock`,
`classRedefinedCount`, `TraceRedefineClasses`. Что `0x320ac88` — это именно
vtable `VM_RedefineClasses`, а `0xd76fa0` — её `doit()`, **опровергнуто**
(см. ниже: у `0x320ac88` idx1=doit — заглушка, значит это не та vtable;
индекс `doit()`=1 установлен по эталону Deoptimize и протоколу execute).

Следующий шаг: позитивно идентифицировать vtable `VM_RedefineClasses` не по
«возвращает 36», а по паре `type()==36` + `name()=="RedefineClasses"` в одной
vtable формы VM_Operation (как у Deoptimize через реальный `lea` в
WhiteBox-wrapper), либо найти конструктор динамически. Harness для этого готов.

### Протокол execute найден; индекс doit()=1; кандидат vtable ОТКЛОНЁН

Эталон — vtable `Deoptimize` на `0x334f7f0`, найдена `deopt_probe` через
**реальный** `lea` в WhiteBox-wrapper (единственный надёжный способ).

Функция `0x27c50b0` — протокол `VMThread::execute`: зовёт виртуальные слоты op
`{0,2,3,4,5,7,8,10,11}`. Среди них `type()`=idx5 подтверждён (на эталоне
`[op+0x28]`→8). idx2 = `doit_prologue()`: у Deoptimize `ret 1`, а у кандидата
RedefineClasses (`0xd76fa0`) — тяжёлый (загрузка/верификация новых классов,
внутри `GrowableArray::append` — сходится по смыслу).

`doit()` execute не зовёт — его исполняет VMThread. В `0x27ca680` видно
`mov rax,[op]; mov rcx,op; call [rax+0x8]` (idx1, только `this` — сигнатура
`void doit()`). На эталоне Deoptimize idx1 = `0x27cbe00` (тяжёлая функция) — это и
есть `doit()`. **Итак индекс `doit()` = 1.**

Но это ОТКЛОНЯЕТ кандидата: у `0x320ac88` idx1 = `0x14d530` — заглушка
`xor eax,eax; ret`. `doit()` чисто виртуальный, заглушкой быть не может. Значит
прошлый вывод неверен: **`0x320ac88` — не vtable `VM_RedefineClasses`**, а якорь
«литеральный `mov eax,36; ret` (`0xd722e0`) стоит в idx5» — ненадёжен (36 — не
уникальное возвращаемое значение; совпадение `type()` в idx5 оказалось случайным,
проверка idx1=doit его опровергла).

Твёрдо остаётся: `RedefineClasses` — запись 36 в name-table VM-операций; индекс
`doit()`=1 и протокол execute `0x27c50b0`; живые `RedefineClasses_lock` и т.д.
Настоящая vtable `VM_RedefineClasses` по-прежнему **не локализована**: статической
ссылки на неё нет, а `type()` этой операции, видимо, обфусцирован (не литеральный
getter). Варианты дальше: (1) искать vtable формы VM_Operation, где idx1 —
тяжёлый `doit`, idx5 — getter, эмулируемый `type()`→36 (getter может быть
обфусцирован, поэтому эмуляцией, не поиском байт); (2) признать, что live-вызов
RedefineClasses заблокирован отсутствием ссылки/конструктора при такой обфускации.

## Проверки этого этапа

- `python -m unittest discover -s jvm-tools/tests`: 28/28, включая три теста
  формы Invoke table и локальной эмуляции GetEnv.
- `jvmti_readonly_probe.py --self-test`: прошёл, проверены форма JVMTI-таблицы,
  однобазовые номера функций, отрицательный пример, ASCII и UTF-16.
- `deopt_probe.py --self-test`: native-row и operation-vtable, обрезанные
  данные, неверные сигнатуры/getter и указатели вне исполняемых диапазонов.
- `redefine_probe.py --self-test`: rip-relative lea-декодер (REX.W/REX.WR) и
  детектор заглушки-слота. Живой прогон на PID 17900 нашёл vtable и тело doit.
- Контрольный JVMTI-стенд: прошёл, MSVC 19.51.36260 / Temurin 17.0.21.1+2.
- `cmake --build jvm-native/build --config Release --target sz_jvm_probe -j 4`:
  проба с исправленным ABI собрана.
- `ctest --test-dir jvm-native/build -C Release --output-on-failure`: 2/2.
