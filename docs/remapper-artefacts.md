# Артефакты: классы, поля, формулы

Исследование, для которого в remapper пока нет процессоров. Числовые имена
классов — только из сборки клиента 2026-11-18; в новой искать по якорям.

Источник: статический анализ `final.jar` старого конвейера (global, сборка 2026-11-18) и его вариантов `0..9` через Recaf MCP. Первый проход 2026-11-21, второй (этот текст) 2026-11-23.
Global-сборка совпадает с вариантом 0 (у `World` holder-поле `do L175528;`).
Имена классов случайные и меняются с каждой сборкой. В новых сборках искать по **якорям** (раздел 10).
«Семейство» значит, что поля класса разные в 10 вариантах (часть полей вынесена в holder или закодирована). Такие классы читать через геттеры: имя и дескриптор геттера одинаковы во всех вариантах.
Всё, что не доказано кодом, помечено «не подтверждено».

## 1. Цепочка

```
Minecraft.short()                         -> Minecraft            (маппинг Minecraft.instance)
  .while() L1945454382;                   -> WorldClient          (Minecraft.getWorld)
  World.int() L1928991307;                -> карта id -> Entity   (Int2ObjectLinkedOpenHashMap)
  или World.implements() Collection       -> map.values()
    e instanceof 1457367386               -> EntityItem
    EntityItem.static (DataEntry).boolean -> ItemStack            (EntityItem.short())
    ItemStack.boolean() = Item.class[ItemStack.static()]
    item instanceof 176430378             -> артефакт
    ItemStack.for() -> 346123640          -> ArtefactData (ptn, качество статов, свежесть…)
```

Этот же путь использует сама игра: скрытая отладочная опция `1964817887.return` «WallHack Client предметы/артефакты» рисует рамку вокруг каждого `EntityItem` цветом его Quality (`1443403137.super(L20102565;)`: `WorldClient.implements()` → `instanceof 1457367386` → `Quality.public(stack).static`).

## 2. Хранилище сущностей мира

| Член | Что делает | Доказательство |
|---|---|---|
| `World.int()L1928991307;` | карта entityId → Entity, `1928991307` = fastutil `Int2ObjectLinkedOpenHashMap` | конструктор `World` кладёт `new 1928991307()` в holder |
| `World.implements()Ljava/util/Collection;` | `map.values()` (view, своих данных нет) | в `World.<init>`: `holder.for(k, map.try())`; ключ holder-геттера тот же (1284188617) |
| `World.instanceof()Ljava/util/Collection;` | то же значение, что `implements()` (тот же ключ holder) | ключи `(-986061701,280300996)` и `(-1787863253,1508411124)` дают 1284188617 |
| `World.continue(I)L1926507886;` | getEntityByID: `map.case(id)` | байткод |
| `World.static(L1926507886;)Z` | spawnEntity: добавляет в чанк `(posX/16, posZ/16)` и в карту по `Entity.synchronized()` | `91899428.static` |
| `World.case(L1926507886;)V` | удаление из чанка и из карты | строка `"Asynchronous entity remove!"` |
| `WorldClient.super(IL1926507886;)V` | addEntityToWorld (вызывается пакетом спавна) | `482641927.interface` |
| `WorldClient.protected(I)L1926507886;` | removeEntityFromWorld | `map.case(id)` + удаление |

- `EntityItem` попадает в эту карту: пакет спавна `482641927` (подкласс `1212115091`, id пакета 1791) создаёт сущность по байту типа через реестр `319382264`, где `EntityItem` зарегистрирован первым как `"Item"` (type id 1, дальность трекинга 64). Затем `WorldClient.super(id, e)` → `World.static(e)` → `map.put`.
- Отдельного списка предметов нет. Есть хранение по чанкам (`400668834`, `World.volatile(cx,cz)`), но оно не дешевле: всё равно нужен перебор и `instanceof`. Сама игра фильтрует `instanceof` по полной коллекции (см. раздел 1).
- Поле `World.break Collection` есть во всех вариантах, но в коде варианта 0 не читается (не подтверждено, что это мусор).
- Позиция в пакете спавна: целые числа в 1/32 блока (`547588971.int(I)D` = `n / 32.0`). В памяти Entity хранит double, их уже декодирует маппинг Entity.x/y/z.

Чтение карты из памяти (`1928991307` не семейство, имена стабильны внутри сборки):

| Поле | Тип | Смысл |
|---|---|---|
| `long` | `int[]` | ключи (entityId), 0 = пусто |
| `class` | `Object[]` | значения (Entity), длина `n+1` |
| `extends` | `int` | n (ёмкость, степень двойки) |
| `short` | `boolean` | есть ли ключ 0 (значение в `class[n]`) |
| `int` | `int` | size |

Обход: `for i in 0..n: if key[i] != 0 → value[i]`, плюс `class[n]`, если `short`.

## 3. Предмет на земле и стек

| Класс / член | Что это | Семейство |
|---|---|---|
| `1457367386` EntityItem, extends LivingBase(`194189843`) → Entity | предмет на земле | нет (свои поля стабильны) |
| `.static` `L1953758891;` | DataEntry<ItemStack>, значение в `DataEntry.boolean` (Object) | — |
| `.short()L1749381767;` | стек или null | — |
| `.final()L1749381767;` | стек; если null, лог `"Item in the world … has no item"` и пустой стек | — |
| `.long` `Instant` | время исчезновения (`DeathTime`, по умолчанию +300 с) | — |
| `.package()String` | владелец личного дропа (свойство `owner`) | — |
| `1749381767` ItemStack | стек | да |
| `.static()I` | id предмета = `raw ^ ItemStack.public` | — |
| `public` static `I` | **XOR-ключ id**, `ThreadLocalRandom` при загрузке класса | статик, во всех 10 вариантах |
| `.throws()I` | количество | — |
| `.protected()I` | damage (short) | — |
| `.boolean()L1675436232;` | `Item.class[static()]`, иначе `"Stack with invalid item"` | — |
| `.for()L1156835174;` | состояние стека (для артефакта это ArtefactData) | — |
| `.throws(Class)` / `.const(Class)` | состояние, если оно нужного класса (null / исключение) | — |
| `.transient()L1639123084;` | карта свойств предмета (byte id → значение) | — |
| `.catch(L1287373739;)Object`, `.implements(…)B` | чтение свойства (`implements` для Byte, 0 по умолчанию) | — |
| `.import()String` | имя с цветом `§#RRGGBB` + суффикс | — |
| `.break()String` | то же без кодов форматирования | — |
| `.strictfp()String` | суффикс: `" #<serial>"` и для артефакта `" \| +<ptn>"` | — |
| `1675436232` Item | тип предмета | да |
| `class` static `[L1675436232;` | реестр по id, размер 32000 | статик, во всех 10 вариантах |
| `.byte()I` | id предмета | — |
| `.private()String` | `"item." + n` (n = регистровое имя) | — |

Как геттеры читают поля в вариантах (видно по байткоду варианта `<v>` старого конвейера):

| Геттер | Прямое поле | Через holder |
|---|---|---|
| `ItemStack.static()I` | 0, 2, 3, 7, 8 (`try`) | 1, 4, 5, 6, 9 |
| `ItemStack.throws()I` | 0–3, 6–8 (`void`) | 4, 5, 9 |
| `ItemStack.for()` | 0, 3, 4, 6, 7, 9 (`short`) | 1, 2, 5, 8 |
| `ItemStack.transient()` | 0–3, 5 (`double`) | 4, 6–9 |
| `World.int()` | 1, 3, 4, 6 (`catch`) | 0, 2, 5, 7, 8, 9 |
| `World.implements()` | 2–6 (`native`) | 0, 1, 7, 8, 9 |
| `Item.byte()I` | 1, 2, 6, 7, 8 (`return`) | 0, 3, 4, 5, 9 |

Примитивы в holder могут идти через кодек: декодировать как в `CodecCatalog` (так же, как Entity.x).

Карта свойств `1455422988` (fastutil Byte2ObjectArrayMap, не семейство): `assert` `byte[]` ключи, `double` `Object[]` значения, `case` `int` size. Поиск линейный.

## 4. Имя

Путь: `ItemStack.import()` → `Item.char(stack)` (final) → по порядку:
1. событие-переопределение `109153353` (если обработчик вернул имя);
2. свойство `1273137902.public` (id 1, String) — пользовательское имя;
3. `Item.continue(stack)` → `Item.implements(stack)` → кэш `Item.instanceof` или ключ `"item." + n + ".name"`.

Цвет: `Item.int(null, stack)` → для артефакта цвет его Quality. Потом `.long()` у ленивого объекта `1871690380` переводит ключ.

Локализация `1285761803`:
- `abstract` static `EnumMap<юрисдикция, HashMap<язык, HashMap<ключ, строка>>>`; поиск: `abstract[DEFAULT][язык][ключ]`, при промахе возвращается сам ключ.
- Файлы: `<assets>/{gloomycore,stalker,server}/lang/<язык>.lang`, формат `ключ=значение`.

Без вызова Java: прочитать `Item.n` (строка) и взять перевод `item.<n>.name` из `.lang`-файла на диске. Обход `HashMap` в памяти тоже возможен, но файл проще. Пользовательское имя (свойство id 1) так не учесть.

## 5. Редкость (Quality `1746653788`)

| ordinal | имя | код | цвет `static` | ключ |
|---|---|---|---|---|
| 0 | COMMON | §f | `0xFFFFFF` | `core.quality.common` |
| 1 | UNCOMMON | §a | `0x55FF55` | `core.quality.uncommon` |
| 2 | SPECIAL | §9 | `0x5555FF` | `core.quality.special` |
| 3 | RARE | §5 | `0xAA00AA` | `core.quality.rare` |
| 4 | EXCLUSIVE | §c | `0xFF5555` | `core.quality.exclusive` |
| 5 | LEGENDARY | §6 | `0xFFAA00` | `core.quality.legendary` |
| 6 | UNIQUE | §d | `0xFF55FF` | `core.quality.unique` |

Цвета посчитаны `eval_method 1980526329.finally(I)I` от индексов 15, 10, 9, 5, 12, 6, 13.

- `Quality.public(stack)` = `ALL[stack.implements(1273137902.while)]`, вне диапазона → COMMON.
- «qlt» — не NBT-тег в памяти, а **свойство предмета** из реестра `1273137902`: `strictfp("qlt", Byte.class)`. Значение лежит в карте свойств стека как `java.lang.Byte`. В NBT оно пишется только при сохранении.
- Byte id свойства = номер регистрации, счётчик с 1. По порядку `<clinit>` `qlt` = **50**, `anomaly_drop` = 51 (не подтверждено в рантайме).

## 6. ArtefactData (`346123640`) и свойства

Прикрепление: не карта компонентов, а единственное «состояние» стека `ItemStack.for()`. `ItemArtefact.abstract()` создаёт `new 346123640(itemId)`. Базовый класс `1156835174` хранит UUID экземпляра (`assert`). Сам класс не семейство, поля стабильны.

| Поле | Тип | Ключ NBT | Смысл |
|---|---|---|---|
| `final` | F | `stats_random` | случайный коэффициент статов |
| `static` | Z | (наличие `stats_random`) | **исследован** (`ItemArtefact.return(stack)`; иначе подсказка `not_probed`) |
| `while` | I | `ptn` | потенциал |
| `enum` | F | `upgrade_bonus` | бонус улучшения |
| `transient` | Set<742747659> | `bonus_properties` | бонусные свойства |
| `char` | I | `stats_seed` | seed для разброса свойств |
| `extends` | F | `shuffle_amount` | ширина разброса |
| `int` | Instant | `spawn_time` | время появления (свежесть) |
| `return` | I | `art_type` | 1 = «пустой» артефакт (`stalker.tooltip.artefact.is_empty`) |
| `boolean` | F | `md_k` | потеря макс. прочности (0..1) |
| `case` | D | `ndmg` | износ (0..1) |
| `new` / `long` | Instant / I | `ls_rc_start` / `ls_rc_duration` | перезарядка «спасателя» (не подтверждено) |
| `throws` / `goto` | I / String | `compens_2026_ptn` / `compens_2026_owner` | компенсация |
| `volatile` / `const` | String | `far_discovered_by` / `far_discovered_loc` | кто и где нашёл |
| `throw` | I (transient) | — | id предмета |

Статические помощники `ItemArtefact` (`176430378`; все читают ArtefactData, работают во всех вариантах):

| Метод | Значение |
|---|---|
| `short(stack)I` | ptn |
| `else(stack)Z` | `art_type == 1` |
| `return(stack)Z` (виртуальный) | исследован |
| `public(stack)L437706408;` | свежесть: FIRST «I» < `first_grade_freshness_duration_hours` (1 ч), SECOND «II» < `second_grade…` (12 ч), иначе THIRD «III» |
| `implements(stack)Set` | бонусные свойства |
| `double(stack)I` | stats_seed |
| `interface(stack)F` | shuffle_amount |
| `else(stack)F` | «качество статов» в %: `lo + clamp(stats_random/4 + 0.5, 0, 1) · (hi − lo)`, где `lo = start_quality + statsBonus(предыдущая Quality)`, `hi = start_quality + statsBonus(Quality)` |
| `else(stack)I` | **энергия**: `round(base(id) · fresh · qualities[Q].costFactor · potential_levels[ptn].charge_cost_modifier)`, fresh: FIRST 1, SECOND `second_grade_freshness_energy_absorption_factor` (0.6), THIRD `third_…` (0.2); base = `619879266.default(id)`; тот же метод выводит `core.tooltip.energy` у прочих предметов |
| `implements(stack)I` (виртуальный) | число бонусных слотов = сколько порогов `bonus_levels` ≤ ptn |

Прочность (`443147536`, «ItemTraitNBTDamage»):
- износ `double(stack)` = `ndmg` (через `max · ndmg / max`; для «пустого» артефакта = 1);
- текущая прочность % = `(1 − износ) · 100` (`package(stack)`);
- макс. прочность % = `(1 − md_k) · 100`; сломан, если износ > md_k (`for(stack)`).

Формула значения свойства (клиентская, `ItemArtefact.import(stack, …)` → `this(out, prop, range, …)`):
1. `range = [min, max]` из конфига предмета (ключ свойства; для бонусных — группа `bonus_group` в `stalker:artefacts`).
2. Сдвиг по качеству и потенциалу (`this(range, ptn, Q, bl)`): при `bl` = «свойство положительное» (`prop.do(mid)`) обе границы × `(1 + ptn · potential_level_bonus)`, затем окно `[base·(1+f6), base·(1+f7)]`, где `f6/f7 = (start_quality + statsBonus(Q−1 / Q) − 100) / 100`.
3. Значение = `(a+b)/2 + (|b| − |a|)/2 · clamp(stats_random/2, −1, 1)`.
4. Множитель разброса = `1 + shuffle · (2 · new Random(stats_seed ^ key.hashCode()).nextDouble() − 1)`.

Все входы — на клиенте: ArtefactData со стека, конфиг `stalker:artefacts` (`1762661644.enum()`, ресурс клиента) и конфиг предмета. Повторить формулу вне Java можно (нужен `java.util.Random`). Сверка с подсказкой в игре не подтверждена.

Конфиг предмета-артефакта (ключи в конструкторе `ItemArtefact`): `research_preview`, `custom_description`, `damage_to_backpack`, `durability` (100), `bonus_group`, `bonus_levels`, `research_cost`, `charge_energy`, `charge_money`, `locations`, `allow_duplicate_factors`, `disable_owner_removal`, `life_saver`. Значит, `research_cost` — это поле типа предмета, а не `else(stack)I`.

### Свойства `742747659` (96 значений)

Ключ локализации `stalker.artefact_properties.factor.<key>`. Метаданные `1419427866`: `synchronized` режим (DEFAULT / INVERTED / NONE — NONE скрыто), `boolean` «меньше — лучше», `short` показывать «%», `return` категория, `strictfp` значение по умолчанию.

Пресеты в `1068037463`: NONE (скрыто); BONUS %; RESISTANCE %; WEAPON % (меньше — лучше); SICKNESS_ACCUMULATION (меньше — лучше); IMPACT_PROTECTION и PROTECTION (абсолютные).

| ord | ключи |
|---|---|
| 0–8 | health_bonus, stamina_bonus, speed_modifier, secondary_speed_modifier (скрыто), sprint_speed_modifier, max_weight_bonus, regeneration_bonus, stamina_regeneration_bonus, stamina_consume_modifier (скрыто) |
| 9–18 | artefakt_heal, artefakt_damage, heal_efficiency, regeneration_time, melee_attack_speed_modifier, melee_attack_damage_modifier, npc_attack_damage_modifier, receive_damage_modifier, grenade_throw_stamina_modifier, jump_stamina_modifier (последние три скрыты) |
| 19–26 | bullet/tear/explosion/electra/burn/chemical_burn `_dmg_factor` (PROTECTION), calldown_dmg_factor, freeze_dmg_factor (скрыто) |
| 27–37 | radiation/thermal/biological/psycho/abnormal/bleeding/toxic/frost `_dmg_factor` (RESISTANCE %), stopping_dmg_factor, combustion_dmg_factor (скрыто), goner_dmg_factor |
| 38–48 | radiation/thermal/biological/psycho/abnormal/frost/goner/bleeding/toxic/stopping `_protection` (IMPACT_PROTECTION), combustion_protection (скрыто) |
| 49–59 | radiation/thermal/biological/psycho/abnormal/bleeding/frost/toxic `_accumulation`, stopping_accumulation (скрыто), combustion_accumulation, goner_accumulation |
| 60–61 | wall_jump, double_jump |
| 62–66 | spread_bonus, recoil_bonus, wiggle_bonus, reload_bonus, damage_bonus (WEAPON) |
| 67–73 | bullet_deflection, bullet_slowdown, tenacity, reaction_to_electroshock, reaction_to_burn, reaction_to_chemical_burn, reaction_to_tear |
| 74–89 | filler_modifier, drop_modifier, reputation_modifier, clan_drop_modifier, ammunition/pyrotechnics/armorer/engineering/cooking/brewing/medicine/materials `_modifier`, jump_bonus, vampirism_bonus, raven_coins_bonus (BONUS %) |
| 90–95 | fall_protection, gravity_modifier, knockback_modifier, target_priority, target_distance_priority, nvg_glitch (последние пять скрыты) |

Полный список с именами enum: `742747659.<clinit>` (в `$VALUES` порядок = ordinal).

### Перечень всех типов артефактов

- `Item.class[0..32000)`: элементы `instanceof 176430378` — все типы артефактов клиента. Имя: `Item.n` + перевод `item.<n>.name`.
- `786393566.synchronized` static `String[32000]`: категория по id, для артефактов `"artefact"` или `"artefact/<pda_category>"`.
- Типы регистрирует `249061940.new(316060833)` из JSON-конфигов предметов (`316060833.throws` = id). Откуда берутся эти JSON (ресурсы клиента или сервер), не подтверждено.

## 7. Детектор

| Член | Смысл | Доказательство |
|---|---|---|
| `557464058` | предмет-детектор; конфиг: `detector_type` (LED/DISPLAY), `range`, `recharge_cost`, `signal_energy`, `active_scan_enable_energy`, `active_scan_second_energy` | конструктор |
| `192652050.interface` F | дальность | `"range"` |
| `1780863379.strictfp` `L1203609056;` | позиция сигнала (Vector3f: `short`=x, `extends`=y, `super`=z) | пакет 1001 |
| `1780863379.instanceof` `List<892260864>` | **метки сигнала** → uniform `signalMarksPoses` | `496748599.private` |
| `1780863379.void` `List<892260864>` | **метки активного скана** → uniform `marksPoses` | `496748599.private` |
| `892260864` | Vector2f: `byte` = мировой X, `throw` = мировой Z | конструктор `(x, z)` |

Пакеты (регистрация в `1946446426.break()`, `interface(Class, id, 16)`):

| Класс | id | Данные | Куда |
|---|---|---|---|
| `257375467` | 1001 | `bool` + `float x,y,z` (сигнал) + `int n` + n×`float x,z` | `1780863379.final(pos, list)` |
| `819871329` | 610 | `int n` + n×`float x,z` | `1780863379.import(list)` → `void` |
| `1212115091` | 1791 | спавн сущности по type id (для EntityItem) | `WorldClient.super` |

- Координаты — мировые float (блоки), без масштаба: шейдер получает их вместе с `detectorUserPos` = позиция игрока X/Z. Y у меток нет.
- Шейдер рисует не больше 16 меток каждого вида.
- `marksPoses` включается, только если `item.super(stack)` (активный скан включён; переключает пакет `637650570`). Подсказка `can_detect_artefacts` есть только у DISPLAY. Значит, список `void` (пакет 610) — **метки артефактов**, а `instanceof` — метки сигнала (вывод по шейдеру и подсказке; что сервер шлёт именно артефакты, не подтверждено).
- Писк: `1780863379.boolean()`, частота зависит от `distance(player, signal) / range`.
- Сервер присылает точные X/Z (float) того, что нашёл скан. Есть ли там шум, видно только на сервере (не подтверждено).

## 8. Аномалии и артефакты

- Действие `1764903040` (`ArtefactSpawn(amountScale)`) — тип `1864516107.ARTEFACT_SPAWN`, сторона `FRONTEND` (сервер). На клиенте у него только `amountScale`; какой артефакт появится, клиент не знает.
- Объект события `969493370` (inside_out «центрифуга») в конфиге лута имеет `artefacts_loot_id` (строка таблицы) и `artefacts_amount [min,max]`. Содержимое таблиц на клиенте не найдено.
- У стека есть свойство `anomaly_drop` (Boolean), у ArtefactData — `far_discovered_by` / `far_discovered_loc`. Это метки уже найденного предмета.
- Связь «аномалия → тип артефакта» в клиентском коде не найдена. Конфиг предмета даёт `locations` (где артефакт активен, подсказка `inactive_location`), но не место спавна.

## 9. Варианты

Во всех 10 вариантах набор методов одинаков (имя + дескриптор), различаются поля. Семейства: World, WorldClient, ItemStack, Item, ItemArtefact, Entity, LivingBase. **Не** семейства: EntityItem, ArtefactData, Quality, DataEntry, свойства, карта сущностей, карта свойств.

| Класс | Стабильные геттеры |
|---|---|
| World | `int()L1928991307;`, `implements()Ljava/util/Collection;`, `continue(I)L1926507886;` |
| ItemStack | `static()I` (уже XOR), `throws()I`, `protected()I`, `boolean()L1675436232;`, `for()L1156835174;`, `transient()L1639123084;`, `import()String`, `break()String`; статик `public I` |
| Item | `byte()I`, `private()String`; статик `class [L1675436232;` |
| ItemArtefact | все статические помощники из раздела 6 (читают ArtefactData, поля которого стабильны) |
| Entity | координаты по маппингу Entity.x/y/z |

## 10. Якоря для процессора remapper

| Цель | Якорь |
|---|---|
| EntityItem | строка `"Item in the world "` + NBT `"Health","Age","DeathTime","Item"`; первая регистрация `"Item"` в реестре сущностей |
| EntityItem.stack | единственное поле `L<DataEntry>;` в EntityItem; значение = `DataEntry.value` |
| ItemStack | `"Stack with invalid item"` (метод `()L<Item>;`) |
| ItemStack.getItemId / XOR-ключ | метод `()I`, вызываемый из `boolean()` перед `AALOAD` из `Item.class`; статик `I`, который он XOR-ит |
| Item.registry | `GETSTATIC [L<Item>;` в том же методе |
| ItemStack.count | ItemStack `()I`, который EntityItem в tick (`const()V`) сравнивает с 0 перед `this()` (удалением) |
| ItemStack.state / props | `()L<ItemState>;` и `()L<PropMap>;` — тип состояния определяется проверкой `"There is no item state for itemstack "` |
| ItemArtefact | `"stalker.tooltip.artefact.not_probed"` |
| ArtefactData | `"far_discovered_by"` + `"stats_seed"` в методе записи NBT; поля по ключам NBT |
| Quality | enum со статическим `"qlt"` и константами COMMON…UNIQUE; `"core.quality."` в `<init>` |
| Реестр свойств | `"Item property with key "` |
| World.entityMap | единственный World-метод `()L<X>;`, где X содержит строку `"Load factor must be greater than 0 and smaller than 1"` и `int[]`+`Object[]`+`long[]`; или поле, которое читает `World.continue(I)Entity` |
| WorldClient.addEntity | `(IL<Entity>;)V`, который вызывает пакет со строкой `"A severe problem occurred during the spawning of an entity"` |
| Состояние детектора | `"anomalies:device_hum"`, `"anomalies:scanner.scan_sound"`; списки различаются по шейдеру `detector_display.fsh` (`marksPoses` / `signalMarksPoses`) |
| Пакеты детектора | подклассы базового пакета, вызывающие статик-сеттеры состояния детектора |
| Язык | `"gloomycore","stalker","server"` в `<clinit>` + `EnumMap` |

Holder-ключ во всех просмотренных holder-классах: `k = (a + 1724303538 + 1742186807) ^ (b + 1724303538 + 1742186807)` (int-переполнение). Константы свои в каждом holder: брать из байткода, как делает `FieldAccessAnalyzer`.

## 11. Что подтвердить в рантайме

- Что `World.int()` и `implements()` в живом клиенте содержат `EntityItem` (статически это доказано: пакет 1791 → `WorldClient.super` → `map.put`).
- Byte id свойства `qlt` (по статике 50).
- Что пакет 610 (`void`, `marksPoses`) несёт именно артефакты; есть ли шум в координатах.
- Формулу свойств (раздел 6) сверить с подсказкой на нескольких артефактах.
- Откуда приходят JSON-конфиги предметов (`316060833`): из ресурсов клиента или с сервера.
- Значение `ls_rc_start` / `ls_rc_duration`.
