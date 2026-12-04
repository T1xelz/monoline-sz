# Живая подмена метода

Как заменить тело метода в запущенной игре без ограничений живой правки
([live.md](live.md)): тело может быть любой длины, ссылаться на любые новые
константы, работать с приватными членами класса игры, а уже скомпилированный
и встроенный JIT код сбрасывается штатно. Проверено на игре 2026-12-04
(`jvm.dll` `39719e60…`, OpenJDK 9).

## Идея

1. **Носитель.** Новое тело компилируется как метод нашего класса-носителя
   с тем же именем и дескриптором. Если метод игры не статический, тело
   получает `this` как носитель, поэтому каждое `aload_0` идёт через
   `checkcast <класс игры>` (javac делает это сам для
   `((Target) (Object) this)`). Носитель определяется загрузчиком приложения,
   как свои классы ([own-classes.md](own-classes.md)), и обязательно
   связывается (`Class.forName`): только после связывания код переписан в
   опкоды интерпретатора игры и у пула есть кэш. Методы носителя никто не
   вызывает.
2. **Две записи в память.**
   - `ConstantPool::_pool_holder` (`+0x28`) пула носителя → Klass класса
     игры. Ссылки нового тела разрешаются от имени класса игры: приватные поля
     и методы доступны. Носитель после этого негоден для своих вызовов.
   - `Method::_constMethod` (`+0x28`) метода игры → ConstMethod метода
     носителя. Метод игры остаётся тем же объектом (vtable, ссылки
     вызывающих, флаги), меняются только его код, пул и карта стека.
     `size_of_parameters` у обоих должен совпадать.
3. **Сброс JIT через WhiteBox.** Скомпилированный метод и копии, встроенные в
   других методах, продолжают работать по-старому, пока их не сбросить.
   В `jvm.dll` игры остался WhiteBox API (128 нативных функций,
   `deoptimizeAll`, `deoptimizeMethod0`, `clearMethodState0`,
   `lockCompilation` …). Его включают так:
   - флаг `WhiteBoxAPI`: в таблице флагов записи `{тип, имя, адрес, флаги}`;
     запись ищется по строке `"WhiteBoxAPI"` и типу `"bool"`, по её адресу
     пишется 1;
   - свой класс `sun.hotspot.WhiteBox` (только нужные `native`, плюс
     `registerNatives()` в статическом блоке) определяется загрузчиком boot:
     `sun.misc.Unsafe.defineClass(..., null, null)` с записью E629.
     `JVM_RegisterWhiteBoxMethods` регистрирует функции только при флаге и
     только для класса загрузчика boot.

Порядок применения:

```
WhiteBox.lockCompilation()                    компилятор не начинает новых задач
запись _pool_holder, затем _constMethod
WhiteBox.clearMethodState0(метод)             профиль (MethodData) под старый байткод
WhiteBox.deoptimizeAll()                      все nmethod не entrant, встроенные копии тоже
WhiteBox.unlockCompilation()
```

`deoptimizeAll` через `nmethod::make_not_entrant` сам сбрасывает `_code` и
точки входа метода, руками их писать не нужно.

## Опыты

| Опыт | Результат |
|---|---|
| холодный вызов из интерпретатора, ручной сброс точек входа (`_code=0`, `from_interpreted=i2i`, `from_compiled=c2i` носителя) | `original 7` → `patched 107`, игра жива |
| горячий цикл, `read()` встроен JIT; запись при `lockCompilation`, до сброса | значение 7: работает встроенная копия |
| после `clearMethodState0` + `deoptimizeAll` + `unlockCompilation` | 107, держится минуту и дольше, игра жива |

Воспроизведение (игра запущена; классы опыта в
`analysis/live_swap/java`, папка обмена — `%TEMP%\monoline-live-swap`):

```powershell
$jdk = "C:\Program Files\Eclipse Adoptium\jdk-21.0.13.10002-hotspot\bin"
cd analysis\live_swap\java
& "$jdk\javac" --release 8 -d out src\cc\monoline\livetest2\*.java
& "$jdk\javac" --release 8 -d stubout stub\cc\monoline\livetest2\Target.java
& "$jdk\javac" --release 8 -cp stubout -d out carrier\cc\monoline\livetest2\Carrier.java
& "$jdk\javac" --release 8 -d wbout src\sun\hotspot\WhiteBox.java
# sz encode: out → probe\, wbout → %TEMP%\monoline-live-swap\wb\; load-order.txt:
#   Target, Carrier, Main$1, Main$2, Main, entry cc.monoline.livetest2.Main run
# sz live load probe\sz_jvm_probe.dll — горячий цикл и поток команд запущены
cd ..\..
uv run python live_swap/live_swap.py whitebox               # флаг
Set-Content $env:TEMP\monoline-live-swap\command.txt whitebox  # WhiteBox в boot
Set-Content $env:TEMP\monoline-live-swap\command.txt lock
uv run python live_swap/live_swap.py swap cc/monoline/livetest2
Set-Content $env:TEMP\monoline-live-swap\command.txt deopt
Get-Content $env:TEMP\monoline-live-swap\live2.txt          # value=107
```

## Что не сделано и что известно

- **Метод, который выполняется во время подмены, роняет игру** (2026-12-04, подмена
  `RenderPipeline.render` при внедрении SZInternal). Поток игры был внутри
  скомпилированного `render`; на `wrong_method_stub` JVM перепривязывает вызов по bci из
  отладочной информации nmethod и читает байткод метода — уже носителя — по старому bci:
  access violation. Деоптимизация не спасает: кадр продолжится в интерпретаторе со
  старого bci в новом коде. Подмена ConstMethod в том же `Method` годится только для
  метода без активаций. Для общего случая нужен отдельный `Method` для новых вызовов
  (метод носителя: замена в массиве методов, vtable/itable, разрешённых записях кэшей
  пула), а старый `Method` оставляется идущим кадрам, как устаревшие методы
  RedefineClasses.

- **Гонка компилятора.** `lockCompilation` не останавливает уже идущую
  компиляцию: она может поставить nmethod со старым байткодом после
  `deoptimizeAll`. Нужна проверка после разблокировки (`isMethodCompiled0`
  и повторный сброс метода).
- **`method_idnum`** у подменённого ConstMethod — от метода носителя.
  Трасса стека по этому методу покажет другой метод класса игры. Поправить —
  записать idnum исходного ConstMethod в ConstMethod носителя.
- **Инструменты `sz live`** отвергают такой метод («its ConstMethod belongs
  to another class»): проверка сравнивает пул ConstMethod с пулом класса.
- **Откат** — обратная запись указателя `_constMethod` и холдера, затем тот
  же сброс JIT.
- Носитель с `invokespecial` на суперкласс класса игры не пройдёт
  верификатор (носитель наследует `Object`); `<init>` подменять нельзя.
