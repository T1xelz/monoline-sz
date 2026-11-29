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

## Следующий предметный путь

Продолжить от реально используемого JvmtiThreadState_lock: найти создание или
регистрацию environment либо положительно идентифицировать VM-operation замены.
Для вызова понадобятся доказанные аргументы, состояние JavaThread, вход через
VMThread/safepoint и проверка E629-входа на собственном классе. Строка, номер
enum или исполняемый адрес сами по себе этого не обеспечивают.

Текущие возможности GUI: [пользовательские ограничения](../../class-repairing/docs/limitations.md).

## Проверки этого этапа

- `python -m unittest discover -s jvm-tools/tests`: 28/28, включая три теста
  формы Invoke table и локальной эмуляции GetEnv.
- `jvmti_readonly_probe.py --self-test`: прошёл, проверены форма JVMTI-таблицы,
  однобазовые номера функций, отрицательный пример, ASCII и UTF-16.
- Контрольный JVMTI-стенд: прошёл, MSVC 19.51.36260 / Temurin 17.0.21.1+2.
- `cmake --build jvm-native/build --config Release --target sz_jvm_probe -j 4`:
  проба с исправленным ABI собрана.
- `ctest --test-dir jvm-native/build -C Release --output-on-failure`: 2/2.
