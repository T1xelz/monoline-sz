# jvm-native: библиотека внутри процесса игры

Шаг 6 переноса. Старый код — `jvm-native` в ветке `master`: статическая
библиотека C++ `jvm_bridge`, через которую свой код внутри процесса игры
читает классы, поля и объекты JVM, вызывает Java-методы, пишет поля, держит
ссылки и работает с классами игры через обёртки по выводу remapper.

## План

| # | Что | Язык | Проверка |
|---|---|---|---|
| 6a | Правила C++ ([cpp-style.md](cpp-style.md)), `.clang-format`, `.clang-tidy` | — | форматирование старого кода по ним не ломает сборку |
| 6b | remapper пишет C++ по этим правилам: `mappings.hpp` без пространств имён, обёртки игры `game.hpp` (вместо `gen_wrappers.py`) и случаи кодеков `codec_cases.hpp` (вместо `gen_codec_cases.py`) | Kotlin | тесты remapper; заголовки компилируются |
| 6c | Библиотека в `native/jvm-bridge`: файлы по темам до 600 строк, без анонимных пространств имён, сборка CMake, тесты без игры | C++ | `ctest` зелёный, предупреждений `/W4` нет |
| 6d | Проба в игре и загрузчик `sz live load` (вместо `load-probe.ps1`) | C++, Rust | шаги пробы на запущенной игре: раскладка, методы, вызовы, обёртки, запись, ссылки через GC |
| 6e | Свои классы: `sz encode` (обычный `.class` → запись E629, вместо `encoder.py` из старого `class-repairing`) и шаг пробы `protected_class` | Rust, C++ | свой класс загружается в игре и отвечает |

Что не переносится:

- опыты, которые закрыты отрицательным результатом: пробы JNI (`runtime-jni-probe`,
  шаг `jni`), JVMTI (`runtime-jvmti-control`, шаг `jvmti`), старый путь
  `Unsafe.defineAnonymousClass` (шаг `defclass`), `probe_println`. Их выводы
  остаются в этом документе;
- правка байткода игры из DLL: её делает `sz live patch` снаружи, с проверкой
  и откатом ([live.md](live.md));
- `gen_wrappers.py`, `gen_e629_probe.py`, `load-probe.ps1`: Python и
  PowerShell заменены на Kotlin (remapper) и Rust (`sz`).
