# Видимость, принадлежность и интерполяция сущностей

Подтверждено через Recaf MCP 2026-11-29 на global
`class-repairing/out/final.jar`, SHA-256
`d215129ecd7ddd272c9170dfbddae16ccbf2a1b6b52f63b5b7ee97460e50175a`.
Ниже стабильные ключи remapper; числовые JVM-имена приведены только как
доказательства для этой сборки. Все новые ключи входят в JSON/HPP schema 3.

## Видимость

| Ключ метода | Вызов и смысл |
|---|---|
| `LivingEntity.canSeeEntity` | На наблюдателе: `(target: EntityBase) -> boolean` |
| `Raycast.canSeeEntity` | Статический: `(observer: Entity, target: EntityBase) -> boolean` |
| `Raycast.hasLineOfSight` | Статический: `(world, fromX, fromY, fromZ, toX, toY, toZ, observerToExclude) -> boolean` |
| `Raycast.hasLineOfSightFiltered` | То же, последний дополнительный аргумент — фильтр блоков |
| `Entity.getWorld` | Мир наблюдателя |
| `LivingBase.getEyeHeight` | Высота глаз; учитывает переопределения конкретной сущности |
| `World.rayTraceBlocks` | `(from: Vector3d, to: Vector3d, flag1, flag2) -> BlockRayHit/null` |
| `World.rayTraceBlocksFiltered` | Запрос блоков с двумя дополнительными фильтрами |

Обычный вход для игрока/NPC/мутанта — `LivingEntity.canSeeEntity(target)`.
Он делегирует `1613347316.boolean(L348931002;L18430752;)Z`.
`EntityBase` — настоящий общий суперкласс сущности, а не интерфейс.

Штатный метод берёт текущие XYZ и высоту глаз наблюдателя и цели. Для объектов,
которые не являются LivingBase, высота равна 0.1. Затем проверяет:

1. Блоки мира через `679070695.int(..., false, true, blockFilter, null)`.
   Попадание в блок даёт false.
2. Коллайдеры игровых объектов в режиме `SEEK_ONLY`. Попадание даёт false,
   отсутствие обоих препятствий — true.

Режим `SEEK_ONLY` важен: некоторые служебные объёмы участвуют в `DEFAULT`,
но специально исключены из проверки видимости. Проверка только блоков может
пропускать препятствия из игровых объектов.

`canSeeEntity` дополнительно сохраняет правила клиента для особого состояния
игрока-цели и фильтр формы блока, зависящий от observer/target. Точное название
битов этого состояния не установлено. `hasLineOfSight` использует null-фильтр,
поэтому его результат для произвольной точки не всегда совпадёт с
`canSeeEntity`. Для проверки точки кости можно передать её мировые XYZ в
`hasLineOfSight`, указав начало луча у глаз наблюдателя.

Это линия видимости через геометрию, не FOV/frustum и не результат GPU occlusion.
Цель вне экрана может вернуть true. Проверка eye-to-eye использует текущие
координаты тика, без partialTicks; наблюдатель и цель должны быть из одного мира.

## Отряд и альянс игроков

| Ключ | Назначение |
|---|---|
| `PlayerPartyComponent.get(player)` | Компонент `party` |
| `PlayerPartyComponent.idEntry` | `DataEntry<Long>`, читать через `DataEntry.get` |
| `PlayerPartyComponent.isSameParty(a, b)` | Штатное сравнение двух игроков |
| `PlayerPartyComponent.areSamePartyIds(idA, idB)` | false для null и -1; иначе равенство ID |
| `PlayerAllianceComponent.get(player)` | Компонент `alliance_handler` |
| `PlayerAllianceComponent.getId()` | Строковый ID альянса; fallback клиента — `stalkers` |
| `PlayerAllianceComponent.getAlliance()` | Определение `Alliance` |
| `PlayerAllianceComponent.hasSameAlliance(a, b)` | Равенство ID, не общее отношение между альянсами |
| `AllianceRelation.betweenPlayers(a, b)` | Штатное отношение: `FRIENDLY` / `HOSTILE` |
| `Alliance.getRelation(otherAlliance)` | Отношение двух определений альянса |
| `Alliance.getRelationToPlayer(player)` | Отношение альянса к игроку |
| `Alliance.id`, `Alliance.name`, `Alliance.getDisplayName()` | ID, сырое имя из конфигурации, локализованный текст |

Доказательства: `766065976` — компонент с тегом `party`, -1L и сравнением Long;
`699971540` — `alliance_handler`; `1677048671.double(player,player)` получает
оба определения альянсов и вызывает таблицу отношений. Равенство фракции не
заменяет проверку отряда или отношения.

## Фракция NPC

`Npc.getFactionInfo()` / `Npc.factionInfo` возвращают синхронизированный
`NpcFactionInfo` (`437697899`):

- `id` — строковый ID фракции;
- `slot` — старый числовой индекс, -1 означает отсутствие привязки;
- `displayName` — текстовый компонент имени;
- `isFriendlyTo(player)` — штатная проверка репутации относительно игрока;
- `getLocalDisposition()` — локальное отношение `FRIENDLY`, `AGGRESSIVE` или
  `DEFAULT` с учётом клиентских настроек и репутации.

`isFriendlyTo` возвращает true также при пустой таблице порогов; это правило
клиента, а не доказательство одинаковой фракции. `getLocalDisposition` может
вернуть AGGRESSIVE для slot=-1 или из-за локального override.

`NpcFactionDefinition.id` и `parentAllianceId` — поля исходного определения
(`1162560969`), распознанные по NBT-ключам `Id`, `parentAllianceId`,
`AttackFactions`, `DefaultPoints`. На клиенте предпочтителен `NpcFactionInfo`.
Общая система принадлежности мутантов не подтверждена; выдуманного team/faction
для них нет.

## Сглаживание

| Ключ | Значение |
|---|---|
| `Entity.x/y/z` | Декодированные текущие координаты |
| `Entity.prevX/prevY/prevZ` | Декодированные предыдущие координаты для рендера |
| `Entity.rawPrevX/rawPrevY/rawPrevZ` | Закодированное хранилище; не мировые XYZ |
| `Entity.getInterpolatedPosition(alpha)` | Штатное `previous + (current - previous) * alpha`, в double |
| `Vector3d.x/y/z` | Компоненты конкретного возвращаемого вектора |
| `LivingBase.prevYaw/prevPitch` | Предыдущие углы; также доступны getPrevYaw/getPrevPitch |
| `LivingBase.yaw/pitch` | Текущие углы |

Для рендера передавать alpha=partialTicks текущего кадра, обычно [0,1].
`Entity.getInterpolatedPosition` не ограничивает alpha. Для yaw интерполировать
кратчайшую разницу углов с переходом через ±180°, как делает рендерер.

`Entity.prevX/prevY/prevZ` экспортируются в `derived`: сначала прочитать raw
соответствующего варианта и `Entity.positionKey`, затем выполнить программу
декодирования. Простое чтение raw-полей выдаст закодированные значения.

Доказательства: `1699563284.public(vec,String)` интерполирует пары
`default/import`, `char/private`, `short/throws` у Entity. Эти же предыдущие
координаты использует `348931002.implements(F)L1894794696;`, создавая Vector3d.
`679070695.break(Entity)` копирует current XYZ в предыдущие слоты и сохраняет
предыдущие углы; он вызывается из обновления сущности мира.

Этот записывающий метод опубликован как `World.snapshotEntityPosition` для
идентификации жизненного цикла. Для чтения координат его вызывать не нужно.
Отдельный второй набор `lastTickPosX/Y/Z` в исследованном Entity не найден.
Существующий `EntityPositionSource` из Java-примера костей уже использует эту
интерполяцию, поэтому повторно сглаживать его результат не нужно.

## Проверка

JDK Temurin 23.0.2+7. Вход — global final.jar выше и 23 семейства / 230 вариантов.
Из каталога `remapper`:

```powershell
.\gradlew.bat test installDist --no-daemon '-Pkotlin.compiler.execution.strategy=in-process'
.\build\install\remapper\bin\remapper.bat map --out out/global
.\src\test\cpp\check_mappings.bat out/global out/check-entity-state
```

Ожидание: все процессоры успешны; новые поля читаются во всех вариантах;
JSON и HPP совпадают. Результат: 13/13 процессоров, 47 классов / 65 методов /
71 поле, 14 Kotlin-тестов, C++17/20, 4670 кейсов определения вариантов и
3200 векторов кодеков — без ошибок. Старый Java-пример костей также загружает
новый JSON и проходит свои проверки. Последний лог:
`out/global/entity-state-map.log` (генерируемый, не в Git).
Живой клиент не запускался для проверки результатов видимости/принадлежности.
