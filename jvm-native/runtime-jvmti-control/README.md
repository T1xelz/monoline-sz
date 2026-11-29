# JVMTI: контроль замены класса и отката

Стенд запускает отдельный обычный HotSpot. Игровой процесс не используется.
Он проверяет ABI и ожидаемое поведение, чтобы отделять ошибки инструмента
от ограничений защищённой JVM.

Проверки: GetEnv, версия и capability `can_redefine_classes`; компиляция
собственного Java 9-класса; прогрев `value()` и его `caller()`; отказ на
невалидных class-bytes без изменения поведения; RedefineClasses `10 → 20`,
затем восстановление `20 → 10`. В каждой точке проверяются прямой вызов
и 200 000 вызовов через caller. В PrintCompilation видна инвалидация JIT-кода.

`jvmti.h` используется для объявлений. `jvm.lib` не линкуется. `static_assert`
проверяют смещения пяти функций: JVMTI Function Index начинается с 1,
индекс массива — с 0.

Из корня проекта, заменив путь JDK своим при необходимости:

```powershell
cmake -S jvm-native/runtime-jvmti-control -B jvm-native/runtime-jvmti-control/build -DJAVA_HOME="C:/Program Files/Eclipse Adoptium/jdk-17.0.21.10002-hotspot"
cmake --build jvm-native/runtime-jvmti-control/build --config Release
.\jvm-tools\.venv\Scripts\python.exe jvm-native/runtime-jvmti-control/check.py --dll jvm-native/runtime-jvmti-control/build/Release/sz_jvmti_control.dll --out out/jvmti-control
```

Скрипт использует JDK из `class-repairing/szdeob/config.py` (`SZDEOB_JDK`).
Последний результат, 2026-11-29: MSVC 19.51.36260, Temurin 17.0.21.1+2,
`HotSwapControl.java` с `--release 9`. Ожидались отказ на неверном классе,
изменения `10 → 20 → 10` и обновление caller. Все проверки прошли.
Артефакты: `out/jvmti-control/report.json` (команда, версия JDK, hashes DLL
и обоих классов), `control.log` (тест и PrintCompilation).

Успех стенда не означает доступность API в STALZONE.
[Расследование целевой JVM](../docs/live-edit-investigation.md).
