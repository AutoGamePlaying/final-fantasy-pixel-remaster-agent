# io 层回复格式审计

> 任务 35，只读审计。对照桥插件 0.14.9 源码（当前 `bridge/src/`）和 `bridge/README.md`，检查 `src/io/replies/**`、`src/io/stream/**`、`src/io/client.ts` 对每个字段的收窄，以及 `src/skills/**`、`src/io/sim/**` 是否依赖被收窄掉的区别。
>
> 支持范围按 `docs/migration-plan.md` §4：只支持桥插件 0.14.7 及以上，不为 0.6/0.7 等旧版本保留兼容分支。本文仍会把“键缺失”和“值为 null”分开记录，因为当前 C# 自己也在两种写法之间混用。
>
> 记号：**总是** = 外层对象存在时键一定写入（值仍可能为 null）；**null** = 键存在、值为 null；**缺省** = 这个键根本不写；**[]** = 键存在、值为空数组。源码位置省略公共前缀：C# 在 `bridge/src/`，回复在 `src/io/replies/`；首次出现时写全路径，之后只写文件名和行号。

## 0. 结论

- 回复类型共 29 个模块（`pos`、`cells`、`collision`、`entities`、`route`、`walkpath`、`keys`/`hold`/`stop`、`status`、`leave`、`battle`、`story`、`items`、`sample`、`menu`、`shop`、`saveui`、`title`、`textinput`、`battlemenu`、`encounters`、`bestiary`、`monsters`、`achievements`、`bluemagic`、`config`、`gameover`、`timer`、`treasureflags`、`vehicles`，以及公共 `common.ts`）。推送事件共 21 种已知类型加 `unknown` 兜底。
- 最严重的问题不是“某个字段少了”，而是三类收窄规则被反复套用：
  1. `listOrEmpty` 把 **缺省**、**null**、**[]** 一律变成 `[]`（`common.ts:115-119`）。回复列表里只有 `shop.rows` 专门绕开了它。
  2. `booleanOrFalse` 把 **缺省**、**null** 一律变成 `false`（`common.ts:83-87`），`activeOf` 更把 null 变成 `true`（`entities.ts:131-135`）。
  3. `parseSample` 用 `recordOrNull` 读分节（`sample.ts:196-203` 等），但 C# 分节失败时写的是 `{error: "..."}`（`GameState.cs:39-49`），不是一个“失败标记”。对象型分节会变成空壳对象，`party` 分节会直接让整个 `sample` 解析抛错。
- 有歧义且上层确实依赖的字段共 **9 个（组）**：
  1. `sample.party[].abilities`（null 兼“没学过”和“读不到”，治疗兜底依赖它）
  2. `battlemenu.players`
  3. `battlemenu.enemies`
  4. `battlemenu.notEscape` / `sample.battle.notEscape`
  5. `battlemenu.boss` / `sample.battle.boss`
  6. `shop.rows`
  7. `achievements.defs`
  8. `gameover.prompt`
  9. `monsters[].attributes` / `conditions` / `drops` / `steals`
- 另有 1 个结构性问题：C# 每个 `sample` 分节都可能带 `error`，TS 没有这个字段，导致“分节读失败”被当成“分节正常但内容为空”。
- 解析器还会在 C# 合法的 null 行上抛错：`achievements.defs[]`、`achievements.account[]`、`achievements.save.releasedJobs[]`、`saveui.slots[]`。这不是歧义，是崩溃风险。

## 1. 公共收窄规则

| 规则 | 位置 | 缺省 | null | 空数组 | 错误类型 | 问题 |
| --- | --- | --- | --- | --- | --- | --- |
| `replyMember` | `common.ts:22-28` | 返回 `undefined` | 返回 `null` | 原样 | 非对象、`ok:false` 抛错 | `ok:false` 会丢掉 `error` 以外的字段；`ok` 缺失时不算失败，只有显式 false 才算 |
| `directReply` | `common.ts:31-34` | — | — | — | 非对象抛错 | 不检查 `ok`，由各解析器自己调 `okOf` |
| `okOf` | `common.ts:37-41` | 视为 `false` | 视为 `false` | — | 非布尔抛错 | 缺省和 false 合并 |
| `recordOrNull` | `common.ts:52-60` | `null` | `null` | — | 非对象抛错 | 对象里的 `error` 不会让调用方知道读失败 |
| `numberOrNull` / `stringOrNull` / `nameOrNull` | `common.ts:62-80` | `null` | `null` | — | 类型错抛错 | 缺省和 null 合并 |
| `booleanOrNull` | `common.ts:89-93` | `null` | `null` | — | 非布尔抛错 | 保留了三态 |
| `booleanOrFalse` | `common.ts:83-87` | `false` | `false` | — | 非布尔抛错 | 缺省、null、false 合并 |
| `listOrEmpty` | `common.ts:115-119` | `[]` | `[]` | `[]` | 非数组抛错 | 最常被误用；`cellsOrNull`/`parseShop.rows` 是少数例外 |
| `stringsOrEmpty` / `namesOrEmpty` | `common.ts:132-142` | `[]` | `[]` | `[]` | 元素非字符串抛错 | null 元素会抛错，C# 有些数组会放 null |
| `cellOrNull` / `cellOf` | `common.ts:95-112` | `null` | `null` | — | 不是 `[x,y]` 抛错 | `cellOf` 接受长度 ≥ 2，C# 的三元组会被截成两元 |
| `nullableNumbersOrEmpty` | `common.ts:122-130` | `[]` | `[]` | `[]` | 元素非数字/null 抛错 | 每个元素允许 null |
| `activeOf` | `entities.ts:131-135` | `true` | `true` | — | 非布尔抛错 | 与 C# 的“active:null = 读不到”相反 |
| `enabled !== false`（menu/shop/battle） | `menu.ts:207`、`shop.ts:141-142`、`battlemenu.ts:150` | `true` | `true` | — | 非布尔抛错 | 缺省、null、true 合并 |

## 2. 回复类型逐字段

### 2.1 `pos` / `Position`

来源：`GameState.Field.cs:807-834`；`pos.change` 复用同一份（`Requests.cs:509-523`）。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `map` | 总是；`u?.CurrentMapId`，无 UserData 时 null（813） | `numberOrNull`（`pos.ts:69`） | `readPosition` 把 null 当读不到（`move/read.ts:103,112`） | 保持 |
| `area` | 总是；`u?.CurrentAreaId`（814） | null（70） | 无直接依赖 | 保持 |
| `areaType` | 总是；`u?.CurrentAreaType`（815） | null（71） | 无 | 保持 |
| `areaText` | 总是键；`Text(u.CurrentArea)` 可 null（816） | null（72） | 只用于显示 | 保持 |
| `state` | 总是；`MainState()` 可 null（817） | null（73） | `readScene` 用 `pos.state ?? sample.scene.state`（`story/scene.ts:135`） | 保持 |
| `cell` | 只在 `TryPlayer` 为真时写；`PlayerCell()` 可 null（819-823） | 缺省/null → null（74） | `readPosition` 要求 cell 非 null（`move/read.ts:103`）；缺省与 null 都是“读不到” | 保持，注释写明“无玩家时键缺省” |
| `dir` | 只在 `TryPlayer` 为真时写；方向为零时 null（823） | 缺省/null → null（75） | `move/gimmicks.ts:186` 附近读 moving；dir 暂未用于判断 | 保持 |
| `moving` | 只在 `TryPlayer` 为真时写（824） | 缺省/null → false（76） | `readPosition` 只有在 map/cell 都有值时才看 moving，所以缺省不会单独误判（`move/read.ts:103`）；但如果未来只看 moving，缺省会变成“已停下” | 文档补充；建议改 `boolean 或 null` 或只在有 cell 时读 |
| `dialog` | 总是（827） | 缺省/null → false（77） | `move/walk.ts:178`、`navigate.ts:555` 用它决定是否停 | 保持 |
| `battle` | 总是；`?? false`（828） | false（78） | `story/scene.ts:154` 用 `pos.battle` 判战斗 | 保持 |
| `saves` | 总是；`UserDataManager.instance?.SaveCompleteCount`（829） | null（79） | 存档/读档技能用它计数（`menu/save.ts:89,148`） | 保持 |
| `timer` | 仅 FF5 写键（830-832）；`Countdown()` 总是对象（`GameState.Timer.cs:27-44`），非 FF5 缺省 | 缺省/null → null（`timer.ts:17-26`） | `save.ts:81` 只在 `timer?.active` 时看 seconds；非 FF5 为 null 正确 | 保持 |

### 2.2 `cells`

来源：`GameState.Field.cs:99-139`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `center` | 有玩家时总是；`PlayerCell()` 可 null 则整段返回 null（107-111） | null（`cells.ts:31`） | 无直接技能依赖；`io/sim` 造图用 | 保持 |
| `at` | 总是数组（135） | null（32） | 同上 | 保持 |
| `origin` | 总是数组（136） | null（33） | 同上 | 保持 |
| `attr` | 有玩家时总是二维数组；每格 `int?`，读不到为 null（119-128） | 行/元素 null 保留（34-38） | 无直接依赖；null 元素有语义 | 保持 |
| 无玩家 | `Cells()` 返回 null，回复里 `cells:null` | 整段空值（29） | 与空窗口不同，但上层未用 | 保持 |

### 2.3 `collision`

来源：`GameState.Field.cs:736-805`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `name` | 有碰撞组时总是；组名可能 null（798） | `nameOrNull`（`collision.ts:43`） | 无 | 保持 |
| `searchLayer` | 有碰撞组时总是（802） | null（44） | `travel/travel.ts:109` 用它选层 | 保持 |
| `playerCell` | 总是键；`PlayerCell()` 可 null（801） | null（45） | `move/read.ts:347` 把空层或 null 格子当读不到 | 保持 |
| `layers[].name` | 层存在时；`layer.name` 可 null（788） | null（55） | `data/world` 用层名分层 | 保持 |
| `layers[].rows` | 总是数组；宽高可能 0（755-793） | `stringsOrEmpty`（56） | 空数组与“没有层”不同；上层用 `layers.length` | 保持 |
| 顶层 `error` | 这张地图没有碰撞数据时只写 `{error}`，`ok:true`（748-751） | **没有字段**，被忽略 | `move/read.ts:347` 把 `layers.length===0` 当“collision-unreadable”，不会误当可走；但错误文本丢了 | 文档补充，或加 `error: string 或 null` |
| `width`/`height`/`layers[].index`/`id`/`width`/`height`/`values` | C# 发送（784-804） | 未收 | `io/sim` 另外从静态数据读宽高 | 见 §4 |

### 2.4 `entities`

来源：`GameState.Field.cs:141-266`（普通查询）和 `275-320`、`448-645`（`kind:"All"`）。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `total` | 普通查询总是；`list?.Count ?? 0`，是过滤前的总数（265）；All 是 `found.Count`（315-319） | `numberOrNull`（`entities.ts:91`） | `move/read.ts` 不用 total 判断完整性 | 保持；“过滤前”写进注释 |
| `entities` | 有玩家时总是数组；无玩家时整段 null（153-156） | 缺省/null → []（92-95） | 无玩家与“空地图”合并；上层会用空实体继续 | 保持，注释说明 |
| `kind` | 普通/All 总是（174、457） | null（102） | `entityKind` 依赖 | 保持 |
| `class` | 仅 All 写（458） | null（103） | 普通查询没有；不依赖 | 文档补充 |
| `name` | 普通/All 总是；`p.Name` 可 null（176、471） | null（104） | 按名字找 NPC/宝箱会跳过 null | 保持 |
| `cell` | 普通/All 总是键；转换失败写 null（180-188、486-494） | null（105） | `move/walk.ts:249`、`read.ts:376` 跳过 null 格子 | 保持 |
| `active` | 普通总是布尔（178）；All 总是键，但 `entity.gameObject` 读失败写 null（495-502） | 缺省/null → **true**（`entities.ts:131-135`） | `interact/evidence.ts:607`、`move/walk.ts:249`：unknown 被当成 active；一个读不到的实体可能被当成仍在地图上 | 改成 `boolean 或 null`；上层把 null 按“未知”处理，不要当 active |
| `tile` | 普通/All 总是（177、472） | null（107） | 无 | 保持 |
| `pos` | 仅 All 且 `p.Pos` 可读时写（477-484） | null（108） | 普通查询没有 | 文档补充 |
| `id` | 普通/All 总是（175、466） | null（109） | 交互按 id 找目标 | 保持 |
| `layer` | 仅 `PropertyToLayer` 写（211、535） | null（110） | 换层机关用 | 保持 |
| `myLayer` | 仅 All 写（470） | null（111） | 普通查询没有；楼层区分可能缺数据 | 文档补充 |
| `linkObjectId` | PointIn/Event/Gimmick 条件写（217、240、581、622） | null（112） | 开门联动 | 保持 |
| `script` | 仅 Event 写（234、621） | null（113） | 交互读事件 id | 保持 |
| `isAlreadyHit` | 仅 OpenTrigger（FF4-6）写（258、641） | 缺省/null → false（114） | 普通实体没有这个字段；false 与“不是触发器”合并 | 文档补充 |
| `isPlaying` | 仅 TileAnimRegion 且实体类型可转时写（229、552） | 缺省/null → false（115） | 动画门判断可能把“没有该字段”当未播放 | 文档补充 |
| `switchSeconds` | 仅 TimeSwitchingGimmickArea 写（593） | null（116） | 定时地板机关 | 保持 |
| `gimmickArea` | 仅 Gimmick 写（578） | null（117） | 机关区域 | 保持 |
| `toMap` | 仅 GotoMap 写（192、519） | null（118） | 入口目的地 | 保持 |
| `npc` | 仅 Npc 写（203、530） | null（119） | NPC id | 保持 |
| `content` / `num` / `flag` | 仅宝箱写（330-332） | null（120-122） | 宝箱内容/旗标 | 保持 |
| `hidden` | 仅主数据 TreasureType 查到时写（335-340）；查不到整个键缺省 | 缺省/null → false（123） | 隐藏道具判断；缺省时会被当成普通宝箱 | 改成 `boolean 或 null`，或至少在缺省时不要下结论 |
| `treasureType` | 同上（338） | null（124） | 与 hidden 同源 | 保持 |
| `opened` | 宝箱总是键；`GetTreasureFlag` 抛错写 null（347-353） | null（125） | `interact/evidence.ts:607-619` 明确区分 true/false/null | 保持 |
| `contentName` | 仅在 content 主数据里查到名字时写（354-365） | null（126） | 只用于显示 | 保持 |

### 2.5 `route`

来源：`GameState.Field.cs:656-734`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `from` | 有玩家时总是数组（727） | null（`route.ts:44`） | 旧代码用 from 换算路线；当前技能主要用 collision | 保持 |
| `cells` | 总是数组；没找到为 `[]`（730） | 缺省/null → []，元素必须 `[x,y]`（45-50） | C# 元素是 `[x,y,z]`，TS 截成两元；`move` 不用 route | 文档补充 z |
| `tries.used` | `tries` 总是对象；找到路线才写 `used`（685-690） | 缺省/null → null（51） | 旧代码只信 `theirs` | 保持 |
| `tries` 其他键 | C# 写每种尝试的次数或错误字符串（685-695） | 未收 | 诊断信息 | 见 §4 |
| `theirs` / `ours` / `limit` | C# 写（728-732） | 未收 | 诊断信息 | 见 §4 |

### 2.6 `walkpath` / `walk` / `wait`

来源：桥插件 `Walker.cs:678-758`；pilot agent 的 `walk`/`wait` 在 `machine/pilot-agent.ps1:403-472`。`walkpath` 回复没有 `error`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是布尔（`Walker.cs:733`；pilot `:416,465`） | `okOf`（`walkpath.ts:42`） | 调用方先看 ok | 保持 |
| `error` | 桥插件 `walkpath` **不写**；pilot `walk`/`wait` 失败时写（`:412,414,423,465`） | 缺省/null → null（43） | “没有 error”只说明不是 pilot 失败，不能说明成功；调用方应看 ok/reason | 文档补充 |
| `reason` | `walkpath` 总是字符串（733,752；`StoppedReply:193`）；pilot 不写 | 缺省/null → null（44） | `move/walk.ts` 依赖 reason 分类 | 保持 |
| `index` | `walkpath` 总是整数（734,752-753）；pilot 不写 | null（45） | `move/walk.ts:258` 用 index 定位 | 保持 |
| `steps` | `walkpath` 总是整数；pilot 也写（`pilot:465,472`） | null（46） | 步数统计 | 保持 |
| `next` | 仅 `blocked` 时数组，其余 null（738,755） | null（47） | 失败诊断 | 保持 |
| `pos` | `walkpath` 总是键；`GameState.Position()` 抛错时 null（697-705,737）；pilot 可能省略 | 对象/null（48） | `move/walk.ts` 用它确认停车位置 | 保持 |
| `turns` | `walkpath` 总是数组（739,756；README:604-607） | **未收** | 真机标定诊断；不影响控制 | 见 §4 |

### 2.7 `keys` / `hold` / `stop`

来源：`Keyboard.cs:116-215`；pilot 包装 `machine/pilot-agent.ps1:265-295`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是（183、200、208；失败 262-263） | `okOf`（`keys.ts:29,38`） | 调用方先看 ok | 保持 |
| `sent` | 桥插件成功/失败都写（183、262）；pilot 成功/失败也写（`:270,278,284,295`） | null（30） | 只用于提示 | 保持 |
| `via` | 桥插件 `keys` 成功写 `game`/`sendinput`（183）；失败和 pilot 不写 | 缺省/null → null（31） | 只用于显示 | 保持 |
| `error` | 失败写；成功不写 | null（32,38） | 调用方报错 | 保持 |
| `hold`/`stop` 的 `sent` | C# `Failed` 带 `sent:0`（262） | 未收 | 无 | 保持 |

### 2.8 `status`

来源：`Keyboard.cs:203-215`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是 true（208） | `okOf`（`status.ts:25`） | 调用方先看 ok | 保持 |
| `focused` | 总是布尔；`why == null`（209） | 缺省/null → false（26） | 决定是否按键 | 保持 |
| `locked` | 总是布尔（210） | false（27） | 锁屏时禁止按键 | 保持 |
| `foreground` | 总是键；`ForegroundName()` 可 null（211） | null（28） | 失败文本 | 保持 |
| `gameButtons` | 总是 true（213） | false（29） | 虚拟手柄不需要前台；缺省会误判 | 文档补充“0.9.0 起总是 true” |

### 2.9 `leave` / `battle` / `story`（pilot 组合操作）

这些不是 C# 桥插件回复，来源是 `machine/pilot-agent.ps1`。桥插件只负责底层的 `hold`/`walkpath`/`pos`/`sample`。

#### `leave`（`pilot-agent.ps1:502-514`）

| 字段 | C#/PS 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是 | `okOf`（`leave.ts:27`） | 先看 ok | 保持 |
| `presses` | 成功写（508）；部分失败不写 | null（28） | 只用于报告 | 保持 |
| `pos` | 成功/仍卡住时写（508,510,514）；`game_not_running` 不写（504） | null（29） | 失败诊断 | 保持 |
| `error` | 失败写（504,510,514） | null（30） | 报错 | 保持 |

#### `battle`（`pilot-agent.ps1:479-498`）

| 字段 | C#/PS 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是 | `okOf`（`battle.ts:29`） | 先看 ok | 保持 |
| `presses` | 成功/失败都写（490,493,498） | null（30） | 只用于报告 | 保持 |
| `seconds` | 仅正常结束写（490）；失败/超时不写（493,498） | null（31） | 报告 | 保持 |
| `pos` | 正常结束/超时写（490,498）；bloker 失败不写（493） | null（32） | 失败诊断 | 保持 |
| `error` | 失败写 | null（33） | 报错 | 保持 |

#### `story`（`pilot-agent.ps1:555-626`）

| 字段 | C#/PS 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ok` | 总是 | `okOf`（`story.ts:39`） | 先看 ok | 保持 |
| `error` | 失败写（557,586,626） | null（40） | 报错 | 保持 |
| `stop` | 成功写（573,575,596,610,620）；失败不写 | null（41） | `story/advance.ts` 用它分类 | 保持 |
| `kind` | 仅 choice 写（573） | null（42） | 选择类型 | 保持 |
| `options` | 仅 choice 写（573） | 缺省/null → []（43） | 选择文本；空数组对系统是/否提示是正常 | 保持 |
| `pages` | 成功/失败都写（573,575,586,596,610,620,626） | null → 0（44） | 报告 | 保持 |
| `map` / `cell` | 仅 free 写（620） | null（45-46） | 停止位置 | 保持 |

### 2.10 `items`

来源：`GameState.Party.cs:206-241`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `normal` | 有 UserData 时总是数组（238） | 缺省/null → []（`items.ts:27-28`） | `recovery/field.ts:664` 直接把它当背包；读失败会显示“没有道具” | 保持字段，但建议整段 `items` 可空 |
| `important` | 同上（239） | []（28） | 无直接依赖 | 同上 |
| `rows[].name` | 总是；`item.Name` 可 null（227） | null（37） | 按名字匹配道具 | 保持 |
| `rows[].count` | 总是；`item.Count` 数字（228） | null（38） | 数量 | 保持 |
| 整个 `items` | `Items()` 返回 null（208-213），回复 `items:null` | `recordOrNull` → 空表（25） | 玩家数据未就绪与“背包空”合并 | 文档补充；建议 `Items 或 null` |
| `rows[].id` / `sort` / `type` | C# 发送（226,229,231） | 未收 | 新装备/道具类型判断可能有用 | 见 §4 |

### 2.11 `sample`

来源：`GameState.cs:23-49`（分节）、`58-120`（scene/user）、`GameState.Party.cs:20-68`（party）、`GameState.Field.cs:78-97`（field）、`GameState.Dialog.cs:16-66`（dialog/choice）、`GameState.Battle.cs:16-48`（battle）。流里的 `sample` 事件复用同一解析器（`stream/sample.ts:20-28`）。

#### 2.11.1 分节与 `scene` / `user` / `field`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `scene` | 分节成功且 `SceneManager` 非空时为对象；否则 null（58-63）；分节抛错写 `{error}`（39-49） | 对象/null（`sample.ts:182`） | `story/scene.ts:140` 看 `scene.name`；`{error}` 会变成 `name:null,state:null`，被当成“没有场景” | 见“结构性问题” |
| `scene.name` | 总是；`manager.currentSceneName`（65） | null（200） | 判断 Title | 保持 |
| `scene.state` | 仅 `sub != null` 时写（67-71） | 缺省/null → null（201） | `readScene` 用它兜底 | 保持 |
| `scene.sub` | C# 发送（69） | 未收 | 诊断 | 见 §4 |
| `user` | 分节成功且 UserData 非空时为对象；否则 null（75-81） | 对象/null（183） | `menu/shop.ts:75` 取 gil；`fight/regular.ts:41` 取 mapId | 保持 |
| `user.mapId` / `areaId` / `area` / `areaType` | 总是（84-87） | null（209-212） | 地图/区域判断 | 保持 |
| `user.areaText` / `locationText` | 总是键；`Text()` 可 null（88,90） | null（213-214） | `fight/regular.ts:143` 显示 | 保持 |
| `user.gil` | 总是（91） | null（215） | 商店买/卖校验 | 保持 |
| `user.wins` | 仅 FF5 写（99-101）；其他作品缺省 | 缺省/null → null（216） | 无直接依赖 | 保持 |
| `user.escapes` / `chests` / `saves` | 总是（102-105） | null（217-219） | 存档计数 | 保持 |
| `user.location` / `totalGil` / `playTime` / `steps` / `battles` / `kills` / `complete` / `boost` | C# 发送（89,94-118） | 未收 | 见 §4 | 见 §4 |
| `field` | 分节成功且 `TryPlayer` 为真时为对象；否则 null（78-83） | 对象/null（184） | `travel/vehicles.ts:98` 取 moveState | 保持 |
| `field.cell` | 总是键；`PlayerCell()` 可 null（94-95） | null（227） | 读位置兜底 | 保持 |
| `field.moveState` | 总是；`player.moveState.ToString()`（92） | null（228） | 判断船/鸟/飞空艇 | 保持 |
| `field.pos` / `entity` / `dirVec` / `dir` / `moving` | C# 发送（87-92） | 未收 | `dir/moving` 在 `pos` 里已有；其余诊断 | 见 §4 |

#### 2.11.2 `party`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `party` | 分节成功且 corps/owned 非空时为数组；`Party()` 返回 null 时 `party:null`（20-28）；分节抛错写 `{error}`（39-49） | 缺省/null → []；**对象会抛错**（`sample.ts:185-187`） | 失败分节会让整个 `sample()` 抛错，而不是只丢队伍 | 识别 `{error}`；或让 `party` 可空 |
| `party[].id` | 总是；`c.Id`（50） | null（236） | 按 id 对应队员 | 保持 |
| `party[].name` | 总是；`c.Name` 可 null（51） | null（237） | 按名字匹配技能位置 | 保持 |
| `party[].job` | 总是（52） | null（238） | 职业 id | 保持 |
| `party[].jobName` | 总是键；`JobName()` 可 null（53） | null（239） | 治疗判断看职业名 | 保持 |
| `party[].lv` | 总是键；`p?.ConfirmedLevel()`（57） | null（240） | 成长/报告 | 保持 |
| `party[].hp` / `maxHp` / `mp` / `maxMp` | 总是键；参数对象可 null（58-61） | null（241-244） | `recovery/field.ts:638-640` 要求 hp/maxHp 非 null | 保持 |
| `party[].status` | 总是键；`Conditions()` 无状态返回 null（63；`Party.cs:105-121`） | 缺省/null → []（245） | 治疗/解毒把“读不到”与“无状态”合并 | 文档补充 |
| `party[].abilities` | **总是键**；`Abilities()` 在列表 null **或 Count==0** 时返回 null（64；`Party.cs:75-79`）；列表非空但每项 `Ability` 都为空时才会返回 `[]`（81-98） | 缺省/null → null；`[]` → []（246-252） | 这是本次最严重的一处：null 既表示“没学过”也表示“读不到”。`recovery/field.ts:649-655,911,926-950`、`battle/rules/gambit.ts:761-768`、`battle/rules/snapshot.ts:73-99` 都按“null = 老桥插件/不知道”处理，于是零法术的白魔法职业会被假设会治疗，任何有 MP 的治疗职业会被 `canHealMember` 当成能治 | 见修改清单第 1 条 |
| `party[].abilities[].name` / `type` / `mp` | 总是键；name 可 null；type/mp 可 null（`Party.cs:92-95`） | null（`sample.ts:259-261`） | 治疗/复活按名字和 MP 选法术 | 保持 |
| `party[].slot` / `jobLevel` / `exp` | C# 发送（49,56,62） | 未收 | 见 §4 | 见 §4 |
| `party[].abilities[].id` / `group` | C# 发送（`Party.cs:91,94`） | 未收 | 魔法 id 可用于更精确的菜单选择 | 见 §4 |

#### 2.11.3 `dialog` / `choice`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `dialog` | `MessageWindowManager` 非空时为对象，否则 null（16-21） | 对象/null（188） | `story/scene.ts:102` 看 open/playing | 保持 |
| `dialog.open` / `playing` | 总是布尔（25-26） | 缺省/null → false（269-270） | 判断对话 | 保持 |
| `dialog.speaker` | 总是键；`spekerValue` 可 null（32） | null（271） | 显示 | 保持 |
| `dialog.lines` | 总是键；`Strings()` 可 null（33；`GameState.cs:208-220`） | 缺省/null → []（272） | 对话文本 | 保持 |
| `dialog.field` / `page` / `waitPage` / `waitEnd` | C# 发送（27-30） | 未收 | `field` 可区分野外/战斗窗口 | 见 §4 |
| `choice` | `Choice()` 总是返回对象；没有 select/multiple 管理器时为 `{}`（36-66） | 对象/null；`{}` → 两个 null（189,276-283） | 当前 C# 下 `choice` 很少为 null | 文档补充 |
| `choice.select.open` / `multiple.open` | 管理器存在时总是布尔（46,57） | false（289） | 选择框判断 | 保持 |
| `choice.*.options` | 总是键；`Strings()` 可 null（48,60） | 缺省/null → []（290） | 系统是/否提示 options 为空 | 保持 |
| `choice.*.labels` | 总是键；`Labels()` 可 null（50,61；`Dialog.cs:77-94`） | 缺省/null → []（291） | options 为空时用 labels（`story/scene.ts:119`） | 保持 |
| `choice.*.cursor` | 总是键；`c?.selectCursor?.Index`（51,62） | null（292） | 默认项 | 保持 |
| `choice.select.default` | C# 发送（46） | 未收 | 可用作 cursor 读不到时的默认项；`choiceFromSample` 现在只读 cursor | 见 §4 |

#### 2.11.4 `battle`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `battle` | `BattlePlugManager` 非空时为对象，否则 null（18-22） | 对象/null（190） | `story/scene.ts:152` 看 active/enemies | 保持 |
| `battle.active` | 总是布尔（23） | 缺省/null → false（300） | 判断战斗 | 保持 |
| `battle.atb` | 总是键；FF1-3 为 null，FF4-6 为 `wait/active`（`Battle.cs:55-96`） | null（301） | 战斗规则可能看 atb | 保持 |
| `battle.enemies` / `players` | 仅 `active` 为真时写；`Units()` 在列表 null 时返回 null（29-34；`Battle.cs:99-105`） | 缺省/null → []（302-303） | `fight/state.ts:74-77` 用长度决定是否回退 sample；`fight.ts:79-83` 在 players 为空时回退。null 与 [] 都触发回退；读取失败时可能用陈旧 sample | 改成 `BattleUnit[] 或 null`，只在 null 时回退 |
| `battle.players[]` / `enemies[]` 的 `name/id/book/hp/maxHp/mp/status/boss` | 单位对象总是写 name/id/hp/maxHp/mp；status 可 null；book/boss 仅敌人写（`Battle.cs:115-141`） | status 缺省/null → []；boss 缺省/null → false；其余 null（313-321） | 战斗记录/规则读 HP、状态、首领 | 保持；`boss` 见上 |
| `battle.notEscape` | 仅 `active` 且 `MonsterParty != null` 时写（34-39） | 缺省/null → false（304） | `battleSnapshot` 把它并进 `notEscape`（`snapshot.ts:48`），`execute.ts:281,538` 据此禁止逃跑；读不到时会允许逃跑 | 改成 `boolean 或 null`；上层未知时按“不能逃” |
| `battle.boss` | 仅 `active` 时写；没有敌人时 false（40-45） | 缺省/null → false（305） | 同上，`boss` 也用于禁止逃跑和记录分类 | 改成 `boolean 或 null` |
| `battle.ar` / `party` / `battleSpeed` / `atbSpeed` | C# 发送（24-29；`Battle.cs:55-96`） | 未收 | `party` 是 MonsterParty id | 见 §4 |
| `battle.enemies[].lv` | C# 发送（135） | 未收 | 图鉴/记录可能有用 | 见 §4 |

#### 2.11.5 `timer` / `gameover`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `timer` | 仅 FF5 写（`GameState.cs:32-35`）；`Countdown()` 总是对象（`Timer.cs:27-44`） | 缺省/null → null（191） | 非 FF5 与“没有倒计时”都是 null | 保持 |
| `gameover` | 仅 FF5 写（`GameState.cs:32-35`）；`GameOver()` 总是对象（`GameOver.cs:20-70`） | 缺省/null → null（192） | 非 FF5 没有这个能力 | 保持 |

### 2.12 `menu`

来源：`GameState.Menus.cs:167-469`。`open:false` 时只写 `{open:false}`（176-179）。

#### 顶层与指令

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 总是；主菜单不存在或未打开时 false（175-179） | false（`menu.ts:174`） | 先看 open | 保持 |
| `state` | 仅在 open 时写；`stateMachine?.Current` 可 null（180） | null（175） | 技能按 state 等待 | 保持 |
| `commands` | 仅 `commandMenu != null` 时写（181-198） | 缺省/null → []（176） | `menu/menu.ts:252` 等待非空 | 保持 |
| `commands[].id` | 总是键；`data?.Id.ToString()`（191） | null（205） | 按 `Item`/`Magic` 选指令 | 保持 |
| `commands[].name` | 总是键；`Label()` 可 null（192） | null（206） | 显示/回退 | 保持 |
| `commands[].enabled` | 总是键；`contents[i]?.IsEnable` 可 null（193） | 缺省/null → **true**（207） | 灰掉的指令在 null 时会被当成可用 | 文档补充；C# 正常不会给 null |
| `cursor` | 仅 commandMenu 存在时写（197） | null（177） | 指令光标 | 保持 |
| `partyCursor` | 仅 FF5 且 party 控制器存在时写（200-204） | 缺省/null → null（178） | 选人 | 保持 |

#### `item`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `item` | 仅道具窗口激活时写（211-215） | 缺省/null → null（179） | `menu/menu.ts:260` 等待 | 保持 |
| `item.state` | 总是键；stateMachine 可 null（397） | null（229） | 判断 `UseSelect` | 保持 |
| `item.commandCursor` | 总是键；commandController 可 null（398） | null（230） | 指令光标 | 保持 |
| `item.selected` | 总是键；`selectedItem?.Name`（399） | null（231） | 高亮道具 | 保持 |
| `item.rows` | 仅列表激活且 `dataList` 能转成 `List<ItemListContentData>` 时写（402-415）；否则键缺省 | 缺省/null → []（232） | `menu/menu.ts:272,278` 等 rows 非空；读不到时与空列表同义，技能会报“列表没打开”而不是“读不到” | 文档补充；建议区分 `rows: []` 与缺省 |
| `item.rows[].name` / `count` | 总是键；`rows[i]?.Name/Count` 可 null（411） | null（245-246） | 选道具 | 保持 |
| `item.listCursor` | 仅列表激活时写（415） | null（233） | 列表光标 | 保持 |
| `item.targets` | 仅使用窗口激活时写（417-423） | 缺省/null → []（234） | `menu/menu.ts:292` 等待非空 | 保持 |
| `item.targets[].name/hp/maxHp/mp` | 总是键；`c?.Name`、`p?.*` 可 null（491-494） | null（217-220） | 选对象 | 保持 |
| `item.targetCursor` / `targetMode` | 使用窗口激活时写（421-422） | null（235-236） | 目标光标/模式 | 保持 |

#### `magic`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `magic` | 仅 FF5 且魔法窗口激活时写（205-209） | 缺省/null → null（180） | `menu/menu.ts:407` 等待 | 保持 |
| `magic.state` | 总是键（325） | null（255） | 判断窗口 | 保持 |
| `magic.character` | 总是键；`targetData?.Name`（326） | null（256） | 核对施法者 | 保持 |
| `magic.commands` | 仅 commandController 存在时写（328-344） | 缺省/null → []（257） | 魔法种类列表 | 保持 |
| `magic.commands[].name/enabled` | 总是键；name 可 null，enabled 可 null（336-340） | name null；enabled 缺省/null → true（275-278） | 灰掉的魔法种类 | 文档补充 |
| `magic.commandCursor` | commandController 存在时写（343） | null（258） | 光标 | 保持 |
| `magic.abilities` | 仅列表激活时写（345-381）；否则缺省 | 缺省/null → []（259） | `menu/menu.ts:520-521` 用 `?? []`；列表未打开时与“没有已学魔法”同义 | 文档补充 |
| `magic.abilities[].name/id/mp` | 总是键；name 可 null，id/mp 可 null（355-361） | null（287-289） | 选魔法 | 保持 |
| `magic.abilities[].usable` | 总是键；不在可用表里显式 null（360） | null（290） | `menu/menu.ts:460` 区分 false 与 null | 保持 |
| `magic.abilityIndex` | 列表激活时写（366） | null（260） | 从整表顶端数 | 保持 |
| `magic.abilityCursor` | 列表激活时写（367） | null（261） | 从可见首行数 | 保持 |
| `magic.slotIds` | 列表激活时写；元素可 null（372；`AbilityIds:471-479`） | `nullableNumbersOrEmpty`（262） | 全槽位 | 保持 |
| `magic.contentIds` | 列表激活时写；元素可 null（373-379） | `nullableNumbersOrEmpty`（263） | 画出的槽位 | 保持 |
| `magic.selectedId` | 列表激活时写；可 null（380） | null（264） | 高亮魔法 id | 保持 |
| `magic.targets` / `targetCursor` / `targetMode` | 仅使用窗口激活时写（382-388） | 缺省/null → []/null（265-267） | 选对象 | 保持 |

#### `equipment`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `equipment` | 仅装备窗口激活时写（216-220） | 缺省/null → null（181） | 装备技能 | 保持 |
| `equipment.state` | 总是键（430） | null（299） | 窗口状态 | 保持 |
| `equipment.commandCursor` | 总是键；commandController 可 null（431） | null（300） | 指令光标 | 保持 |
| `equipment.slot` | 总是键；`selectedSlot.ToString()`（433） | null（301） | 当前槽 | 保持 |
| `equipment.slots` | 仅 infoWindow 激活时写（435-453） | 缺省/null → []（302） | 装备槽列表 | 保持 |
| `equipment.slots[].slot/item` | 总是键；可 null（445-446） | null（306-307） | 槽名/装备名 | 保持 |
| `equipment.slots[].enabled` | 仅 FF4-6 写（447-450）；FF1-3 缺省 | 缺省/null → null（308） | 上层只把 `=== false` 当灰 | 保持 |
| `equipment.slotCursor` | infoWindow 激活时写（454） | null（311） | 光标 | 保持 |
| `equipment.candidates` | 仅选择窗口激活时写（456-466） | 缺省/null → []（312） | 候选列表 | 保持 |
| `equipment.candidates[].name/count` | 总是键；可 null（463） | null（245-246） | 候选 | 保持 |
| `equipment.candidateCursor` | 选择窗口激活时写（466） | null（313） | 光标 | 保持 |

#### `job`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `job` | 仅 FF5 且职业窗口激活时写（221-227） | 缺省/null → null（182） | 换职业技能 | 保持 |
| `job.state` | 总是键（246） | null（322） | 窗口状态 | 保持 |
| `job.character` | 总是键；target 可 null（247） | null（323） | 当前角色 | 保持 |
| `job.targetCursor` | 总是键（248） | null（324） | 选人光标 | 保持 |
| `job.jobCursor` | 总是键；`jobSelectCursor?.Index`（249） | null（325） | 职业光标 | 保持 |
| `job.gridCursor.row/col` | 总是对象；值是 int（252-256） | null（327-328） | 网格光标 | 保持 |
| `job.maxColumnCount` / `maxRowCount` | 总是键（257-258） | null（330-331） | 网格大小 | 保持 |
| `job.targets` | 总是数组；元素 `job.targets[i]?.Name` 可 null（260-265） | `namesOrEmpty`（332） | 元素为 null 时 TS 会抛错；C# 可能写 null | 改成允许 null 元素或过滤 |
| `job.jobs` | 总是数组（267-294） | []（333） | 职业格 | 保持 |
| `job.jobs[].index/row/col` | 总是（280-282） | null（337-339） | 网格定位 | 保持 |
| `job.jobs[].name` | 总是键；可 null（283） | null（340） | 职业名 | 保持 |
| `job.jobs[].enabled` | 总是键；`content.IsEnable`（284） | 缺省/null → true（341） | 未解锁职业 | 文档补充 |
| `job.jobs[].active` | 总是布尔（285） | 缺省/null → false（342） | 当前激活格 | 保持 |
| `job.jobs[].id` | 仅 `JobIdByName` 匹配到才写（287-291） | 缺省/null → null（343） | `menu/job.ts:140` 用 id 确认 | 保持 |
| `job.popup` | 总是对象 `{open: Shown(popup)}`（296-315） | 缺省/null → null（346） | 确认弹窗 | 保持 |
| `job.popup.open` | 总是布尔（297） | false（354） | 弹窗是否打开 | 保持 |
| `job.popup.job/confirm/cursor` | 仅 open 时写（298-302） | null（355-357） | 弹窗内容 | 保持 |
| `job.popup.commands` | 仅 open 时写（303-313） | 缺省/null → []（358） | 确认指令 | 保持 |
| `job.popup.commands[].name/enabled` | 总是键；可 null（309-310） | name null；enabled 缺省/null → true（364-366） | 是/否 | 文档补充 |

### 2.13 `shop`

来源：`GameState.Menus.cs:20-151`。商店未打开时只写 `{open:false}`（27-30）。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 总是（29,33） | false（`shop.ts:105`） | 先看 open | 保持 |
| `state` | 打开时总是键；`stateMachine?.Current` 可 null（33） | null（106） | `openProducts` 把 null 当老桥插件（`menu/shop.ts:157-163`）；当前桥在状态机缺失时也会 null | 文档补充；技能应把 null 当“状态读不到”，用 listCursor 兜底已是这样 |
| `commands` | 仅 command menu 存在时写（35-45） | 缺省/null → []（107） | 找 Buy/Sell | 保持 |
| `commandCursor` | 仅 command menu 存在时写（44） | null（108） | 指令光标 | 保持 |
| `products` | 总是数组（46-59） | 缺省/null → []（109-118） | 按名字找商品 | 保持 |
| `products[].name/id/buy/type` | 总是键；可 null（53-56） | null（113-116） | 价格/装备类型 | 保持 |
| `listCursor` | 仅列表激活时写（61-63） | 缺省/null → null（119） | 打开列表 | 保持 |
| `party` | 仅列表激活时写（61-87） | 缺省/null → []（120-130） | `waitParty` 用长度等待（`menu/shop.ts:26-35`） | 保持 |
| `party[].name/canEquip/up/down/equipped` | 总是键；name 可 null；布尔由 Shown 计算（79-83） | name null；其他缺省/null → false（124-128） | 谁可装备 | 保持 |
| `rows` | 仅列表激活时写（89-138）；**从不为 null**，可以是 `[]` | 缺省/null → **null**；`[]` → `[]`（131-145） | 这是少数保留三态的字段。`menu/shop.ts:214-215` 把 null 当“桥插件早于 0.7.3”，但当前桥列表未激活时也缺省，会误报旧版本并直接失败，而不是等一帧 | 保持解析；改上层等待/改错误文本 |
| `rows[].name/price/have` | 总是键；可 null（108-110） | null（138-140） | 找卖出项 | 保持 |
| `rows[].canSelect` | 总是键（111） | 缺省/null → true（141-142） | 不能选的行 | 文档补充 |
| `rows[].focus` | 总是键（105,112） | 缺省/null → false（143） | 卖出列表 focus 可能全 false | 保持 |
| `cursor` | 列表激活时总是键；匹配不到为 null（120-137） | null（146） | 卖出列表可靠光标 | 保持 |
| `trade` | 仅数量窗口激活时写（140-149） | 缺省/null → null（147-154） | 数量/价格 | 保持 |
| `trade.count/max/price` | 总是键；可 null（145-147） | null（151-153） | 数量调整 | 保持 |

### 2.14 `saveui`

来源：`GameState.Menus.cs:504-530`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 列表不存在时 false（513-516），否则 true（525） | false（`saveui.ts:27`） | 先看 open | 保持 |
| `current` | 打开时总是键；`CurrentSlotData?.Id` 可 null（526） | null（28） | 当前槽 | 保持 |
| `cursor` | 打开时总是键；`selectCursor?.Index`（527） | null（29） | 光标 | 保持 |
| `slots` | 打开时总是数组；`data[i]?.Id` 可 null（519-521） | 元素必须数字，null 会让整个解析抛错（30-35） | 读档/存档按 slots 定位 | 允许 null 元素或过滤；补测试 |

### 2.15 `title`

来源：`GameState.Menus.cs:532-562`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 无标题菜单时 false（540-543） | false（`title.ts:40`） | 先看 open | 保持 |
| `commands` | 打开时总是数组（544-555） | []（41） | 找 LoadGame | 保持 |
| `commands[].id` | 总是键；`CommandId.ToString()`（551） | null（45） | `gameover.ts:110-113` 按 id 找 | 保持 |
| `commands[].name` | 总是键；`nameText?.text` 可 null（552） | null（46） | 按名字兜底 | 保持 |
| `commands[].defaultColor` | 总是键；`IsDefaultColor` 可 null（553） | null（47-52） | `=== false` 表示灰 | 保持 |
| `cursor` | 打开时总是键；`selectCursor?.Index`（560） | null（54） | 光标 | 保持 |

### 2.16 `textinput`

来源：`GameState.Menus.cs:564-583`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 总是 `fields.Count > 0`（582） | false（`textinput.ts:34`） | 命名框判断 | 保持 |
| `fields` | 总是数组（567-581） | []（35） | 命名框 | 保持 |
| `fields[].name` | 总是键（577） | null（39） | 显示 | 保持 |
| `fields[].text` | 总是键（578） | null（40） | 当前文本 | 保持 |
| `fields[].focused` | 总是布尔（579） | false（41） | 找输入框 | 保持 |

### 2.17 `battlemenu`

来源：`GameState.Battle.cs:311-435`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `battle` | 总是 `isBattle ?? false`（318） | false（`battlemenu.ts:97`） | 判断战斗 | 保持 |
| `menuState` | **总是键**；无活动 battle menu 时 null（322） | null（98） | `fight.ts:89-94` 明确把 null 当“没菜单，别按键”；这里缺省和 null 同义，当前桥不会缺省。`Active` 有 0.2 秒搜索节流，菜单刚出现时也可能 null，技能会 150ms 后重读 | 保持；文档补充 null 的两种来源 |
| `commandState` | 仅 command menu 存在时写（366） | 缺省/null → null（99） | `fight/act.ts:337-338` 等 `commandState` | 保持 |
| `actor` | 仅 command menu 存在时写；`targetData?.Name`（379） | null（100） | 找行动者 | 保持 |
| `commands` | 仅 command menu 存在时写（367-381） | 缺省/null → []（101） | 选指令 | 保持 |
| `commands[].name/id/enabled` | 总是键；name/id 可 null；enabled 可 null（372-376） | name/id null；enabled 缺省/null → true（148-150） | 灰掉的指令 | 文档补充 |
| `cursor` | command menu 存在时写（381） | null（102） | 指令光标 | 保持 |
| `target` | 仅找到目标菜单时写（333-341） | 缺省/null → null（103） | 目标光标 | 保持 |
| `target.state/cursor` | 总是键；可 null（338-339） | null（159-160） | 选目标 | 保持 |
| `itemState` | 仅物品控制器激活时写（344-362） | 缺省/null → null（104） | 判断 `UseSelect` | 保持 |
| `items` | 仅物品控制器激活时写（347-360） | 缺省/null → []（105） | `fight/act.ts:505-520` 用 items.length | 保持 |
| `items[].id/name/count` | 总是键；可 null（355-357） | null（169-171） | 道具 | 保持 |
| `itemCursor` | 物品控制器激活时写（361） | null（106） | 光标 | 保持 |
| `abilities` | 仅 FF5 且能力列表激活时写（383-399） | 缺省/null → []（107） | `fight/act.ts:435` 用 abilities 的槽位；列表未打开时与“没有槽位”同义 | 文档补充 |
| `abilities[].name/id/mp` | 总是键；可 null（392-396） | null（181-183） | 魔法槽 | 保持 |
| `abilityCursor` | 能力列表激活时写；可能 null（401-403） | null（108） | 光标 | 保持 |
| `abilityState` | 能力列表激活时写（407） | null（109） | `listOpen` 判断 | 保持 |
| `ability` | 仅 focus 行写（426-429） | 缺省/null → null（110） | 高亮魔法名 | 保持 |
| `shown` | 能力列表激活时写；过滤空名字（408-431） | 缺省/null → []（111） | 画出的魔法 | 保持 |
| `shown[].name/id/mp/focus` | 总是键；name/id/mp 可 null；focus 布尔（419-425） | null/false（192-197） | 判断选中 | 保持 |
| `players` | 仅 `battle` 为真时写；`Units()` 列表 null 时返回 null（323-332；`Battle.cs:102-105`） | 缺省/null → []（112-113） | `snapshot.ts:33-35`、`fight/state.ts:74-77`、`fight.ts:79-83` 用长度决定回退 sample；null 与 [] 都回退，读失败时可能用陈旧数据 | 改成 `BattleUnit[] 或 null`；只在 null 时回退，[] 当作真的没有行 |
| `enemies` | 同上 | 同上 | 同上 | 同上 |
| `players[]/enemies[]` 的 `name/id/book/hp/maxHp/mp/status/boss` | 总是键；可 null；status 可能 null；boss 可 null（`Battle.cs:115-141`） | null/false（206-213） | 单位详情 | 保持 |
| `notEscape` | 仅 `battle` 为真且 `MonsterParty != null` 时写（`Battle.cs:34-39`） | 缺省/null → false（114） | 见 2.11.4；`execute.ts` 据此禁止逃跑 | 改成可空 |
| `boss` | 仅 `battle` 为真时写；没有敌人时 false（`Battle.cs:40-45`） | 缺省/null → false（115） | 见 2.11.4 | 改成可空 |

### 2.18 `encounters`

来源：`GameState.Encounters.cs:26-60`、`66-74`、`95-173`、`181-238`、`880-1043`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| 整个 `encounters` | 无玩家时 null（28-31） | 缺省/null → 全空（`encounters.ts:85-95`） | 当前技能未用这个查询 | 保持 |
| `monsterSet` | 总是键；`set?.Id` 可 null（33） | null（98） | 无 | 保持 |
| `parties` | 总是数组（35-37） | []（99） | 无 | 保持 |
| `parties[].id` | 总是键（998） | null（127） | 无 | 保持 |
| `parties[].rate` | 总是键；`IntProperty` 可 null（999） | **null → 0**（128） | 0 的语义是“永不出现”；读不到也会变成 0，未来按概率筛队形会漏掉 | 改成 `number 或 null`，不要 `?? 0` |
| `parties[].notEscape` | 总是键；party 为 null 时 null（1004） | 缺省/null → false（129） | 无当前依赖 | 可空 |
| `parties[].monsters` | 总是键；party 为 null 或读抛错时 null（1005,1009） | 缺省/null → []（130-139） | `parseRegion` 会过滤空 monsters（`encounters.ts:120`）；读不到会被当成“没有怪”并从区域里丢掉 | 可空，不要过滤 null |
| `monsters[].name/book` | 总是键；可 null（1038-1039） | null（136-137） | 无 | 保持 |
| `region` | 仅 `Regions()` 返回非 null 时写（47-53） | 缺省/null → null（100） | 无 | 保持 |
| `regions` | 同上（52） | 缺省/null → []（101-103） | 无 | 保持 |
| `region.grid/start/end/current/parties` | 区域对象总是这些键；start/end 在 current 区域全 0 时显式 null（946-950）；parties 见上 | null/false/[]（148-152） | 无 | 保持 |
| `enabled` | 仅 `AddEncounterFields` 成功时写；`EncountEnabled()` 可 null（71,77-88） | 缺省/null → null（104） | 无 | 保持 |
| `vehicle` | 仅 `AddEncounterFields` 成功时写；可 null（72,95-173） | 缺省/null → null（105-111） | 无 | 保持 |
| `vehicle.id/encounter` | 对象存在时总是键；可 null（167） | null（109-110） | 无 | 保持 |
| `map` | 仅 `AddEncounterFields` 成功时写（73,181-238） | 缺省/null → null（112） | 无 | 保持 |
| `map.scope` | 总是 `map` 或 `area`（185,207） | 未知 → null（162） | 无 | 保持 |
| `map.grids/parties` | 总是数组（231-232） | []（163-164） | 无 | 保持 |
| `map.setIds` | 仅 `debug.setIds` 存在时写（212-216,595） | 缺省/null → []（165） | 无 | 保持 |
| `map.error` | 仅非空字符串写（233-236） | null（166） | 无 | 保持 |
| `map.debug.cellsScanned/layers` | C# 发送（593-594） | 未收 | 诊断 | 见 §4 |
| `monsters[].id` | C# 发送（1037） | 未收 | 遇敌怪物 id | 见 §4 |

### 2.19 `bestiary`

来源：`GameState.Battle.cs:219-261`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| 整个 `bestiary` | 主数据未载入时返回 null，回复 `bestiary:null`（223-225） | 缺省/null → []（`bestiary.ts:30-31`） | `progress/bestiary.ts` 的 `MonsterCache` 只用于静态资料；空表会被当“没有资料” | 文档补充 |
| `id` | 总是（250） | null（35） | 行 id | 保持 |
| `monster` | 总是（251） | null（36） | 怪物 id | 保持 |
| `name` | 总是键；monster 缺失时 null（252） | null（37） | 显示 | 保持 |
| `scenario` / `display` / `habitat` | 总是（253-255） | null（38-40） | 图鉴排序/出没 | 保持 |
| `group` / `groupType` | 总是键；`Groups()` 没匹配时 null（256-257） | null（41-42） | 图鉴编号 | 保持 |

### 2.20 `monsters`

来源：`GameState.Monsters.cs:18-160`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| 整个 `monsters` | 主数据/图鉴未载入时返回 null（20-25） | 缺省/null → []（`monsters.ts:56-57`） | `MonsterCache.load` 把空表当 null（`progress/bestiary.ts:155-157`），安全 | 保持 |
| `number` / `monster` / `name` | 总是；name 可 null（105-107） | null（61-63） | 图鉴显示 | 保持 |
| `lv/hp/mp/exp/gil` | 总是键；monster 缺失或读抛错时 null（108-112） | null（64-68） | 显示 | 保持 |
| `boss` | 总是键；monster 缺失/读抛错时 null（113） | null（69） | `progress/bestiary.ts:103` 只在 `=== true` 时显示首领 | 保持 |
| `species` | 总是键；可 null（114） | null（70） | 无 | 保持 |
| `resistanceAttribute` / `resistanceCondition` | 总是键；可 null（115,119） | null（71-80） | 无 | 保持 |
| `attributes` | 总是键；monster 缺失或读抛错时 null（116-118）；`Attributes()` 在组不存在时返回 null（162-168） | 缺省/null → []（81-93） | `progress/bestiary.ts:38,105` 把 null 当“没有属性”，会显示“没有弱点”而不是“读不到” | 改成 `MonsterAttribute[] 或 null` |
| `conditions` | 总是键；null（120-122；188-196） | 缺省/null → []（94） | 同上，显示“没有状态免疫” | 可空 |
| `drops` / `steals` | 总是键；null（123-148；210-224） | 缺省/null → []（95-96） | 同上，显示“没有掉落/偷窃” | 可空 |
| `attributes[].id/name/type` | 总是键；id/name 可 null（178-183） | null（88-90） | 显示 | 保持 |

### 2.21 `achievements`

来源：`GameState.Achievements.cs:32-76`（顶层）、`79-119`（defs）、`122-157`（account）、`288-318`（save）、`325-380`（treasure）、`399-435`（members）、`438-452`（releasedJobs）、`459-499`（flags）、`165-272`（bestiary）。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `defs` | **总是键**；主数据未载入或 `Definitions()` 抛错时 null（39-44；79-85）；正常时数组，元素可能是 null（113-116） | 缺省/null → []；null 元素抛错（`achievements.ts:118-120`） | `progress/achievements.ts:304,324,401` 通过 `steamDefinition` 找定义；null 变成 [] 后所有行失去 `typeName`/规则，界面显示不可计算但不报“主数据没载入” | 改成 `AchievementDefinition[] 或 null`；允许 null 行或过滤 |
| `defs[].id/api/type/typeName/value/condition/platform` | 行对象总是这些键；id/api/type/value/condition/platform 来自主数据，typeName 由 `Enum.GetName` 得到，可 null（101-110） | null（`achievements.ts:136-142`） | 成就页需要 typeName/condition 才能算进度 | 保持 |
| `account` | 总是键；无账号层时 null（45-52；122-129）；元素可能是 null（134-153） | null 保留；null 元素抛错（121-126） | `progress/achievements.ts:327` 区分 null 与数组；null 行会崩 | 允许 null 行 |
| `account[].api/achieved/current/max/name/description` | 行对象总是这些键；api/achieved/current/max/name/description 来自运行时，值可 null（141-149） | null（`achievements.ts:149-156`） | 成就页显示 Steam 状态 | 保持 |
| `save` | 总是键；无存档时 null（53-60；291-295） | null 保留（127） | 成就页区分“没读档” | 保持 |
| `treasure`（顶层） | **仅 save 为 null 时写**：主数据里每个地点的宝箱总数（61-66；325-380） | **TS 类型没有这个字段**，被丢弃 | `progress/achievements.ts:496` 只看 `save?.treasure`，标题画面/没读档时拿不到桥插件已经发来的按地点总数 | 加顶层 `treasure`；上层在 save null 时使用 |
| `save.playTime/saveCount/gil/totalGil/kills/battles/chests/openChestCount/hiddenItems` | 总是键；`Read()` 抛错时 null；totalGil 仅 FF4-6（299-311） | null（198-206） | 成就页显示 | 保持 |
| `save.treasure` | 总是键；`Read()` 抛错或主数据未载入时 null（312；325-331） | null 保留（207-212） | `progress/achievements.ts:496` 区分 null 与 [] | 保持 |
| `save.treasure[].area/name/type/total/open` | 总是键；name/open 可 null（370-377） | null（186-190） | 按地点统计 | 保持 |
| `save.members` | 总是键；`Read()` 抛错时 null（313；399-435） | null 保留（213-218） | 队员职业等级 | 保持 |
| `save.members[].id/name/level` | 总是键；可 null（428-430） | null（172-174） | 显示 | 保持 |
| `save.members[].jobs` | 总是数组（410-425） | []（176-179） | 职业等级 | 保持 |
| `save.members[].jobs[].id/level/mastered` | 总是键；可 null（421-423） | null（163-165） | 精通判断 | 保持 |
| `save.releasedJobs` | 总是键；`Read()` 抛错或列表 null 时 null（314；438-444）；**元素 `jobs[i]?.Id` 可为 null**（446-450） | null 保留；null 元素抛错（219-222） | 解析整个 achievements 会失败 | 允许 null 元素或过滤 |
| `save.flags` | 总是键；`Read()`/defs/storage 失败时 null（315；459-469） | null 保留（223-237） | 剧情旗标 | 保持 |
| `save.flags[key]` | 每个条件四个 bank；`Read()` 抛错时元素 null（485-496） | `(number 或 null)[]`（232-234） | 保持 | 保持 |
| `bestiary` | 总是键；读失败时 null（67-74；165-172） | null 保留（128,239-241） | `progress/bestiary.ts:177` 区分 null | 保持 |
| `bestiary.entries` | 总是数组（247-265） | []（250-252） | 图鉴进度 | 保持 |
| `bestiary.entries[].number/name/registered` | 总是键；name 可 null；registered 布尔（258-263） | null/false（261-263） | 图鉴进度 | 保持 |
| `bestiary.entries[].areas` | 总是数组（252-257） | []（264） | 出没地点 | 保持 |
| `bestiary.areas` | 总是对象（266-271） | 缺省/null → {}（242-248） | 地点名 | 保持 |
| `bestiary.areas[key]` | 每个地点键；`AreaName()` 可 null（266-270；`AreaName:383-396`） | null（245-247） | 地点名显示 | 保持 |

### 2.22 `bluemagic`

来源：`GameState.BlueMagic.cs:25-40`、`47-72`、`79-148`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `learned` | 总是键；主数据/角色列表读不到时 null（31-34,81-85,128-131）；空数组表示读到了但没学会（77） | null 保留（`bluemagic.ts:33-43`） | 当前没有进度技能依赖（`grep` 未发现） | 保持 |
| `all` | 总是键；主数据未载入或 `BlueMagicIds()` 返回 null 时 null（32-38,49-53） | 缺省/null → []（44-52） | 若以后用 `all` 列清单，读失败会显示“没有青魔法” | 改成 `BlueMagicAll[] 或 null` |
| `learned[].id/name` | 总是键；name 可 null（141-145） | null（40-41） | 显示 | 保持 |
| `all[].id/name/learnedBy` | 总是键；name/learnedBy 可 null（66-68） | null（48-50） | 显示 | 保持 |

### 2.23 `config`

来源：`GameState.Config.cs:21-75`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `config` | 设置未载入时抛错，顶层 `ok:false`；正常时对象（23-27） | `replyMember` 会抛；`parseConfig` 的 null 分支很少走到（`config.ts:36-39`） | 调用方报错 | 保持 |
| `isKeepAutoBattle/battleModeIndex/battleSpeedIndex/battleMessageSpeedIndex/messageSpeed/isAutoDash/reequipIndex/isCursorMemory` | 总是键（30-38） | null（41-53） | 设置显示 | 保持 |
| `battleMode` | 仅 `BattleUtility` 映射成功时写（40-48）；否则缺省 | 缺省/null → null（43） | 显示 | 保持 |
| `battleModeButton` / `battleModeButtonName` | 仅枚举读取成功时写（49-58） | 缺省/null → null（54-59） | 显示 | 保持 |
| `battleAuto` | 总是键；不在战斗时 null（61-73） | null（60） | 自动战斗判断 | 保持 |

### 2.24 `gameover`

来源：`GameState.GameOver.cs:20-71`；流/查询共用。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `open` | 总是布尔（31-37,64-70） | false（`gameover.ts:41`） | 先看 open | 保持 |
| `prompt` | 总是键；`continue`/`to-title`/null；`CommandSelect` 和未识别状态为 null（42-63） | 未知字符串 → null（42） | `menu/gameover.ts:36-42` 把 null 当“prompt 读不到”，直接停；`CommandSelect` 明明 open 且有 cursor，却无法继续 | 见修改清单；可加 `state` 或保留 raw prompt |
| `cursor` | 总是键；`CursorIndex()` 可 null（50,57,62,73-83） | null（43） | 光标操作 | 保持 |
| `autosave` | 总是键；没有自动保存行/读失败时 null（44,51,89-129） | null（44） | 读档 | 保持 |
| `autosave.map/label/time` | 对象存在时总是键；可 null（118-123） | null（63-65） | 显示/选择 | 保持 |

### 2.25 `timer`

来源：`GameState.Timer.cs:27-44`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `active` | 总是布尔（34） | 缺省/null → false（`timer.ts:22`） | 存档前检查倒计时 | 保持 |
| `seconds` | 总是键；不 active 时 null（35） | null；负数也变 null（20-23） | 剩余时间 | 保持 |
| `paused` | 总是键；不 active 时 null（36） | null（24） | 暂停状态 | 保持 |

### 2.26 `treasureflags`

来源：`GameState.Treasure.cs:23-65`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ready` | 未就绪时只写 `{ready:false}`（29-32）；正常 true（64） | false（`treasureflags.ts:38`） | `classifyTreasureFlags` 区分 not-ready | 保持 |
| `flags` | 正常时对象；每个 flag 为 true/false/null（59-63） | Map<number, boolean 或 null>；非法 key 跳过（26-35） | 已开宝箱 | 保持 |
| `total` | 正常时旗标数（64）；未就绪时缺省 | 缺省/null → flags.size（40） | 统计 | 保持 |

### 2.27 `vehicles`

来源：`GameState.Vehicles.cs:31-132`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层依赖 | 建议 |
| --- | --- | --- | --- | --- |
| `ready` | 未就绪时只写 `{ready:false}`（35-44）；正常 true（131） | false（`vehicles.ts:55`） | `travel/vehicles.ts:125-127` 区分 | 保持 |
| `list` | 正常时总是数组（131） | 缺省/null → []（56-58） | 交通工具列表 | 保持 |
| `id/type/typeName/map/cell/layer/direction/enabled/riding` | 总是键；读不到显式 null（118-129） | null（66-74） | `usableOn` 把 `enabled === false && map === null` 当不可用（`travel/vehicles.ts:109-114`） | 保持 |

## 3. 推送事件逐字段

公共头由 `stream/common.ts:36-43` 收窄：`seq`、`t`、`frame`、`error` 缺省/null → null。C# `Emit.Event` 总是写 `seq/t/frame/type`（`Probe.cs:21-29`）；只有填充抛错时才写 `error`（`Probe.cs:30-38`）。

### 3.1 `hello`

来源：`Probe.cs:88-98`。

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层 | 建议 |
| --- | --- | --- | --- | --- |
| `plugin/product/gameVersion/unity` | 总是字符串（93-96；`product` 经 `nameOrNull` 清洗） | null（`hello.ts:28-31`） | 版本判断 | 保持 |

### 3.2 `sample`

来源：`Probe.cs:100-110`，内容复用 `GameState.Fill`。字段与 2.11 完全相同；额外：

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层 | 建议 |
| --- | --- | --- | --- | --- |
| `dropped` | 总是数字（109） | null（`stream/sample.ts:26`） | 判断丢事件 | 保持 |
| 分节 `error` | 同 2.11 的结构性问题 | 同 2.11 | 同 2.11 | 同 2.11 |

### 3.3 `dialog.play` / `dialog.close` / `choice.open`

来源：`Hooks.cs:59-113`。

#### `dialog.play`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层 | 建议 |
| --- | --- | --- | --- | --- |
| `state` | 总是键；`MainState()` 可 null（67） | null（`dialog.ts:61`） | 分类对话 | 保持 |
| `field` / `auto` | 总是布尔（68-69） | false（62-63） | 判断窗口 | 保持 |
| `speaker` | 总是键；可 null（70） | null（64） | 显示 | 保持 |
| `lines` | 总是键；`Strings()` 可 null（66,71） | 缺省/null → []（65） | 对话文本 | 保持 |
| `ids` / `lookups` | 总是数组（72-74；`Lookups.Take` 返回数组） | 缺省/null → []（66-67） | 离线分析 | 保持 |

#### `dialog.close`

| 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- |
| `state` | 总是键；可 null（82） | null（76） | 保持 |

#### `choice.open`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层 | 建议 |
| --- | --- | --- | --- | --- |
| `kind` | `select` 或 `multiple`（92,108） | null（85） | 选择类型 | 保持 |
| `state` | 总是键；可 null（93,109） | null（86） | 分类 | 保持 |
| `default` | 仅 `select` 写（94）；`multiple` 缺省 | 缺省/null → null（87） | 默认项 | 保持 |
| `options` | 总是键；`Strings()` 可 null（95,110） | 缺省/null → []（88） | 选项文本 | 保持 |
| `labels` | 仅 `select` 写（96）；`multiple` 缺省（113 只写 options） | 缺省/null → []（89） | 系统是/否提示用 labels；多选没有 labels 是当前 C# 行为 | 文档补充 |

### 3.4 一次性通知

来源：`Hooks.cs:115-218`、`322-333`。

| 事件 | 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- | --- |
| `sysmsg` | `state/id/text` | state 可 null；id 参数可能空；text 可 null（121-127） | null（`notices.ts:88-90`） | 保持 |
| `save.write` | `slot/result` | slot 可 null；result `ResultCode.ToString()` 总是字符串（212-217） | null（99-100） | 保持 |
| `bestiary.register` | `monster/count` | 总是数字（327-331） | null（109-110） | 保持 |
| `steam.setAchievement` | `api` | 总是字符串（161） | null（119） | 保持 |
| `steam.setProgress` | `api/value` | 总是（175-180） | null（128-129） | 保持 |
| `achievement.progress` | `kind/value/condition/additional/now` | 总是（195-202） | null/false（138-142） | 保持 |
| `timer.start` | `seconds/paused/required` | 仅 active 时发，三者总是（109-114） | null（151-153） | 保持 |
| `timer.end` | `reason` | 总是字符串（128） | null（162） | 保持 |

### 3.5 `map.change` / `pos.change`

来源：`Requests.cs:434-489`、`496-524`。

#### `map.change`

| 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- |
| `from` | 只在 `_fromMap != null` 时发，所以发出时总是数字（451-484） | null（`world.ts:34`） | 保持 |
| `fromCell` | 总是键；`_fromCell` 可 null（480） | null（35） | 保持 |
| `to` | 总是数字（481） | null（36） | 保持 |
| `toCell` | 总是数组（482） | null（37） | 保持 |
| `state` | 总是键；`MainState()` 可 null（483） | null（38） | 保持 |

#### `pos.change`

复用 `Position`（`GameState.Field.cs:807-834`），字段同 2.1；`Requests.cs:516-523` 把 `pos` 对象的键逐个搬到事件上，因此无玩家时 `cell/dir/moving` **缺省**，不是 null。TS 仍按 2.1 收窄。

### 3.6 `battle.act` / `battle.hit` / `battle.ai`

来源：`GameState.BattleAct.cs:147-252`、`GameState.MonsterAi.cs:756-762`。

#### `battle.act`

| 字段 | C# 条件 | TS 收窄 | 歧义 / 上层 | 建议 |
| --- | --- | --- | --- | --- |
| `actor` / `command` | `UnitRef`/`CommandRef` 可 null（149-150） | null（`stream/battle.ts:126-127`） | 记录 | 保持 |
| `abilities` | `AbilityRefs()` 列表 null 或空时 null（151；`:94-121`） | null 保留（128） | 记录 | 保持 |
| `items` | 列表 null 或空时 null（152；`:123-144`） | null 保留（129） | 记录 | 保持 |
| `targets` | `UnitRefs()` 数组 null 时 null（153；`:63-79`） | null 保留（130） | 记录 | 保持 |
| `act/use/targetType` | 总是字符串（154-156） | null（131-133） | 记录 | 保持 |
| `auto` | FF5/FF6 布尔；FF1-4 显式 null（157-170） | null（134） | 记录 | 保持 |
| `counter` | FF5/FF6 布尔；FF1-4 显式 null（158-169） | null（135） | 记录 | 保持 |
| `counterCount` | FF5 数字；FF6/FF1-4 显式 null（159-170） | null（136） | 记录 | 保持 |
| `actor/command/targets[].side/name/id/book/hp/maxHp` | `UnitRef` 总是写 side/name/id；book 仅敌人且 monster 非空；hp/maxHp 仅参数可读（18-61） | 缺省/null → null（172-177） | 记录 | 保持 |

#### `battle.hit`

| 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- |
| `act` | 总是对象（`ActBrief`，233；`:175-188`） | 缺省/null → null（`stream/battle.ts:145`） | 保持 |
| `target` | 结算目标非 null 才发（205-209,234） | null（146） | 保持 |
| `value/hit/hitCount` | 总是（235-237） | null（147-149） | 保持 |
| `miss/heal` | 总是布尔（238-239） | false（150-151） | 保持 |
| `conditions` | 仅非空时写（240-243）；空时键缺省 | 缺省/null → []（152） | 保持 |

#### `battle.ai`

| 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- |
| `monster/scriptId/scriptName/length` | 仅在 monsterId/scriptId/text 都有效时发（720-723,756-762）；scriptName 可 null | null（161-164） | 保持 |

### 3.7 `walk.start` / `walk.progress` / `walk.end`

来源：`Walker.cs:776-889`；README:644-648。

| 事件 | 字段 | C# 条件 | TS 收窄 | 建议 |
| --- | --- | --- | --- | --- |
| `walk.start` | `walkSeq/map/path/goal/label` | walkSeq 总是；map 可 null；path 总是数组（`PathNode`，930-938）；goal/label 可 null（803-812） | null / []（`stream/walk.ts:65-69`） | 保持 |
| `walk.progress` | `walkSeq/index/steps/cell/segment` | 只在 started 且 index≥0 且 segment.Of>0 时发（847-884）；cell 可 null；segment 总是 `{n,of}`（880-884） | null（78-82） | 保持 |
| `walk.progress.segment` | `n/of` | 总是数字（882-883） | null（103-104） | 保持 |
| `walk.end` | `walkSeq/reason/index/steps/cell` | 总是发；cell 可 null（722-729） | null（90-95） | 保持 |
| `walk.progress.segment.from/to` | C# 只在 `walk` 查询的 `Snapshot` 里写（`Walker.cs:943-956`），事件里不写 | — | 未收 | 见 §4 |

### 3.8 `unknown`

`stream/index.ts:207-208` 保留 `rawType` 和整个 `raw`。这是正确的向前兼容行为，保持。

## 4. C# 发了但 TS 没收的字段

只列会影响判断或排障的；纯诊断字段（如 `turns.raw`、`tries` 的每种尝试计数）也列出但不建议全部加进类型。

| 回复/事件 | C# 字段 | C# 位置 | 影响 | 建议 |
| --- | --- | --- | --- | --- |
| `sample.scene` | `sub` | `GameState.cs:69` | 诊断当前 SubSceneManager 类型 | 可选加 |
| `sample.user` | `location`、`totalGil`、`playTime`、`steps`、`battles`、`kills`、`complete`、`boost.*` | `GameState.cs:89-118` | 成就/进度可能用累计值；现在只能从 achievements 另读 | 评估后加常用字段 |
| `sample.field` | `pos`、`entity`、`dirVec`、`dir`、`moving` | `GameState.Field.cs:87-92` | `dir/moving` 在 `pos` 已有；`pos/entity/dirVec` 诊断 | 文档补充 |
| `sample.party[]` | `slot`、`jobLevel`、`exp` | `GameState.Party.cs:49,56,62` | 职业等级/经验显示 | 可选加 |
| `sample.party[].abilities[]` | `id`、`group` | `GameState.Party.cs:91,94` | 更精确地匹配魔法/技能 | 建议加 `id` |
| `sample.dialog` | `field`、`page`、`waitPage`、`waitEnd` | `GameState.Dialog.cs:27-30` | `field` 可区分野外/战斗窗口 | 可选加 |
| `sample.choice.select` | `default` | `GameState.Dialog.cs:46` | cursor 读不到时的默认项 | 建议加 |
| `sample.battle` | `ar`、`party`、`battleSpeed`、`atbSpeed` | `GameState.Battle.cs:24-29,55-96` | `party` 是 MonsterParty id；速度是设置副本 | 可选加 |
| `sample.battle.enemies[]` | `lv` | `GameState.Battle.cs:135` | 战斗记录显示等级 | 可选加 |
| `collision` | `width`、`height`、`error`；层 `index/id/width/height/values` | `GameState.Field.cs:748-804` | `error` 可给出“这张图没有碰撞数据”；宽高/层值可用于自建寻路 | 至少加 `error` |
| `entities`（All） | `class`、`group`、`objectId`、`objectType`、`direction`、`size`、`affected`、`visibleMinimap`、`confirmLanding`、`pos`、`myLayer`、`point`、`changeLayer`、`titleId`、`titleType`、`isReverse`、`animationTiles`、`gimmick`、`actionId`、`actionName`、`gimmickEnabled`、`allLayers`、`slidingDirection`、`slidingAnimName`、`slidingSpeed`、`targetCells`、`collisionType`、`throughConditionType`、`horizontalCellLimit`、`verticalCellLimit`、`triggerSize` | `GameState.Field.cs:448-645` | 未知机关/落点/碰撞属性可能有用 | 按需加，不建议一次全加 |
| `route` | `theirs`、`ours`、`limit`、`tries` 的计数/错误字符串 | `GameState.Field.cs:685-732` | 路线诊断 | 诊断用，可选 |
| `walkpath` 回复 | `turns` | `Walker.cs:739` | 真机拐角标定 | 不建议进控制路径；可加诊断类型 |
| `walk` 查询 | `seq/active/map/path/goal/label/index/steps/cell/segment/turns/startedAt/endedAt/reason` | `Walker.cs:202-226` | 当前 `GameClient` 没有 `walk` 方法，整个查询未暴露 | 若需要进度，单独加类型 |
| `shop` | 无（当前字段全覆盖） | — | — | — |
| `items` | 行 `id`、`sort`、`type` | `GameState.Party.cs:226-231` | 新装备类型/排序 | 评估后加 |
| `encounters` | `parties[].monsters[].id`；`map.debug.cellsScanned/layers` | `GameState.Encounters.cs:1037,593-594` | 遇敌怪物 id；扫描诊断 | 建议加 `id` |
| `achievements` | 顶层 `treasure` | `GameState.Achievements.cs:61-66` | 没读档时的按地点宝箱总数 | **建议加** |
| `bluemagic` | 无（当前字段全覆盖） | — | — | — |
| `vehicles` / `treasureflags` / `config` / `gameover` / `timer` | 无 | — | — | — |
| `walk.progress` | `segment.from/to` | `Walker.cs:943-956`（仅 `walk` 查询）；事件不写 | 事件里没有，别加 | 不用加 |
| `choice.open`（multiple） | 无 `labels` | `Hooks.cs:106-113` | TS 有字段但 C# 不发，收窄成 [] 是正确行为 | 保持 |

## 5. TS 类型里有、但 C# 源码根本不发的字段

严格按 C# 源码，没有发现某个**纯桥插件回复**的字段完全由 TS 虚构。需要区分的是“条件缺省”和“根本不是这个生产者发的”：

- `walkpath` 回复的 `error` 只有 pilot 的 `walk`/`wait` 会发；桥插件 `walkpath` 不发（`Walker.cs:731-741`）。TS 把两者合成 `WalkResult`，`error` 因此在桥插件路径上总是 null。
- `keys` 回复的 `via` 只有桥插件发（`Keyboard.cs:183`）；pilot 的 `keys` 不发（`machine/pilot-agent.ps1:270,295`）。
- `leave`/`battle`/`story` 整个类型都不来自 C# 桥插件，来自 `machine/pilot-agent.ps1`；不要拿 C# 源码去核对它们。
- `position.timer` 在非 FF5 上 C# 不写键，TS 用 null 表示“不支持”，这是可以的；`AchievementSave.totalGil` 在 FF1-3 不写、`EquipmentSlot.enabled` 在 FF1-3 不写，类型注释已经写明可空。
- `Shop.rows` 的注释说“更老的桥插件不发”，当前 0.14.9 会发；这不是虚构字段，是历史注释。
- `JobPopup.commands`、`EquipmentWindow.slots`、`BattleMenu.shown` 等在窗口未激活时缺省，TS 用 [] 表示，属于条件缺省，不是从不发送。

## 6. 修改清单（按影响排序）

### 1. `sample.party[].abilities`：把“没学过”和“读不到”分开（最高优先）

- 改 `bridge/src/GameState.Party.cs:75-99`：`Abilities()` 在 `list == null` 时返回 null（读不到），在 `list.Count == 0` 时返回空 `JsonArray`（读到了，确实没有）。
- 改 `src/io/replies/sample.ts:246-252`：`body.abilities === undefined` → null（字段缺失，未知）；`null` → null（读不到）；数组（包括 `[]`）→ 解析后的数组。
- 改 `src/skills/recovery/field.ts:649-655,911,926-950`、`src/skills/battle/rules/gambit.ts:761-768`、`src/skills/battle/rules/snapshot.ts:73-99`：只在 null 时走“老桥插件/不知道”的兜底；`[]` 必须当成“确实没有已学魔法”，不能再假设白魔法职业会治疗。
- 测试：`test/io/replies/query.test.ts` 增加 `abilities` 缺省、null、[] 三种；`test/skills/recovery` 增加零法术白魔法职业不会通过 `healSpellsOf`/`canHealMember` 被当成治疗；`test/io/sim/queries.test.ts` 增加零技能队员输出 `[]`，并另造一个“读不到”的 null 用例。

### 2. `shop.rows`：上层不要把“列表还没画出来”当成旧桥插件

- 改 `src/skills/menu/shop.ts:213-216`：`rows === null` 时先轮询若干次（例如 1 秒），仍为 null 再报“卖出列表还没画出来”；错误文本不要写“桥插件早于 0.7.3”。
- 解析保持 `src/io/replies/shop.ts:131-145` 的 null/[] 区分；C# `GameState.Menus.cs:60-139` 只在列表激活时写 `rows`，从不为 null。
- 测试：`test/io/replies/query.test.ts:345-346` 保留 null/[] 区分；`test/skills/menu/shop` 增加“第一帧 rows 缺省、第二帧 rows 为空/有行”的假桥；确认不会在第二帧前报旧版本错误。

### 3. `achievements`：补顶层 `treasure`，`defs` 可空，null 行不崩

- 改 `src/io/replies/achievements.ts`：
  - 类型加 `readonly treasure: AchievementTreasure[] | null`；`parseAchievements` 读顶层 `body.treasure`（缺省/null → null，数组 → 解析）。
  - `defs` 改成 `AchievementDefinition[] | null`；`body.defs` 缺省/null → null，数组 → 解析。
  - `defs`/`account` 数组中的 null 行：跳过或保留为 `null` 元素，不能抛错；`releasedJobs` 用 `nullableNumbersOrEmpty` 或过滤 null。
- 改 `src/skills/progress/achievements.ts:304,324,401,496`：`defs === null` 时显示“成就主数据没载入”并重试；`save === null` 时用顶层 `treasure` 显示按地点总数。
- 测试：`test/io/replies/query.test.ts` 增加顶层 `treasure`、`defs:null`、`defs:[null]`、`releasedJobs:[1,null]`；`test/skills/progress` 增加标题画面（save:null，顶层 treasure 有值）不显示“读不到按地点宝箱数”。

### 4. `battlemenu.players` / `enemies`：null（读不到）与 []（确实没有行）分开

- 改 `src/io/replies/battlemenu.ts:112-113` 与 `src/io/replies/sample.ts:302-303`：类型改为 `BattleUnit[] | null`；`body.players === undefined || body.players === null` → null，数组 → 解析。
- 改 `src/skills/battle/fight/state.ts:72-78`、`src/skills/battle/fight/fight.ts:79-83`、`src/skills/battle/rules/snapshot.ts:33-35`：只在 null 时回退 `sample.battle`；`[]` 当作真的没有单位。
- 测试：`test/io/replies/query.test.ts` 增加 players 缺省/null/[]；`test/skills/battle/fight` 增加“菜单两侧 null、sample 有旧数据”和“菜单两侧 []”两种，确认后者不再回退。

### 5. `battlemenu.notEscape` / `boss`（以及 `sample.battle` 同名）：未知时不要允许逃跑

- 改 `src/io/replies/battlemenu.ts:114-115`、`src/io/replies/sample.ts:304-305`：类型改为 `boolean | null`，缺省/null 保留 null。
- 改 `src/skills/battle/rules/snapshot.ts:47-48`、`src/skills/battle/rules/execute.ts:281,538`、`src/skills/battle/fight/regular.ts:45-46`：null 按“未知，不能逃”处理；只有明确 false 才允许逃跑。
- 测试：`test/io/replies/query.test.ts` 增加 `notEscape:null`/缺省、`boss:null`/缺省；战斗规则测试确认未知时不生成逃跑动作。

### 6. `sample` 分节的 `error`：不要把读失败变成空壳对象

- 改 `src/io/replies/sample.ts` 的每个分节解析（scene/user/field/dialog/choice/battle/timer/gameover）：先看 `body.error`；有 `error` 时返回 null（或抛错），不要返回空壳。`party` 分节若为 `{error}` 也要先识别，不能走到 `listOrEmpty` 抛“不是数组”。
- 或给每个分节类型加 `readonly error: string | null` 并由上层显式处理；前者改动小，后者信息更全。建议先返回 null，保留日志。
- 测试：`test/io/replies/query.test.ts` 增加 `sample: { battle: { error: "..." } }`、`{ party: { error: "..." } }`，确认 `battle` 为 null / `party` 为 [] 而不是 `active:false` / 抛错；`test/io/stream/events.test.ts` 覆盖同样的 `sample` 事件。

### 7. `monsters[].attributes` / `conditions` / `drops` / `steals`：读不到不要显示成“没有”

- 改 `src/io/replies/monsters.ts:81-96`：四个字段类型改为 `...[] | null`，缺省/null → null，数组 → 解析。
- 改 `src/skills/progress/bestiary.ts:38,105-117`：null 时显示“资料读不到”，不要显示“没有弱点/没有掉落”。
- 测试：`test/io/replies/query.test.ts` 增加四字段缺省/null/[]；`test/skills/progress/bestiary` 增加 null 时不输出“没有”文案。

### 8. `gameover.prompt`：补出“打开了但认不出是哪个框”

- 改 `src/io/replies/gameover.ts:39-45`：增加 `state: string | null`（C# `GameOver.cs:39` 的 `stateMachine.Current`），或保留原始 prompt 字符串，不要只给 `continue`/`to-title`/null。
- 改 `src/skills/menu/gameover.ts:36-42,53-73`：`open && prompt === null` 但 cursor 可读时，至少能用 cursor 完成继续/返回标题中的一种；否则明确“这个弹窗类型还没核对”，不要只说“prompt 读不到”。
- 测试：`test/io/replies/query.test.ts` 增加 `CommandSelect` 形状（open:true、prompt:null、cursor:0）；`test/skills/menu/gameover` 增加该形状下不会误按键、也不会无意义地直接失败。

### 9. `entities[].active` / `hidden`：null 不要当 true/false

- 改 `src/io/replies/entities.ts:106,123`：`active` 改为 `boolean | null`（C# All 查询会写 null，`GameState.Field.cs:495-502`）；`hidden` 改为 `boolean | null`（C# 主数据查不到时缺省，`GameState.Field.cs:335-340`）。
- 改 `src/skills/interact/evidence.ts:607-619`、`src/skills/move/read.ts:375`、`src/skills/move/walk.ts:249`：null 按“未知”处理，不要当成 active/hidden=false。
- 测试：`test/io/replies/query.test.ts` 增加 All 实体 `active:null`、宝箱 `hidden` 缺省；交互测试确认未知 active 不会被判“已开”。

### 10. 解析器健壮性：C# 合法的 null 行

- `src/io/replies/achievements.ts:132-157,219-222`：`defs`/`account` 的 null 行、`releasedJobs` 的 null 元素。
- `src/io/replies/saveui.ts:30-35`：`slots` 的 null 元素（C# `GameState.Menus.cs:519-521`）。
- `src/io/replies/menu.ts:332`：`job.targets` 的 null 元素（C# `GameState.Menus.cs:260-265`）。
- 测试：每个字段一条“含 null 元素”的回复，断言解析不抛错且保留/过滤是有意的。

### 11. 文档与 sim 对齐

- 在 `src/io/replies/index.ts` 和 `common.ts` 的模块注释里写清：`listOrEmpty` 只用于“缺省/null/[] 同义”的字段；需要区分的地方显式写 `undefined/null → null`。
- `src/io/sim/queries.ts:72` 现在零技能输出 `[]`，与 C# 的 null 不一致；如果第 1 条按 C# 改成 `[]` 表示“确实没有”，sim 可保留 []，但必须另造 null 用例。`sim` 的 `achievements.defs` 恒为 []、`shop.rows` 恒为 null，也测不到这些分支。
- 测试：`test/io/sim/queries.test.ts` 增加 null/[] 两种 shape，不要只测 `[]`。

## 7. 其他建议（不改变代码）

- `bridge/README.md` 第 153 行已经写了“某一部分读不出来时写成 `{error}`”，但 TS 类型没有这个约定；建议在 `docs/io-audit.md` 之外，把这句话补进 `src/io/replies/sample.ts` 的模块注释。
- `GameState.Party.cs:75-79` 的“空列表返回 null”是这次问题的源头；如果短期不改 C#，TS 至少要把 `null` 在当前版本按“没学过”处理，并保留 `undefined` 作为“字段缺失”。但这样会牺牲“读不到列表”的区分，长期仍建议改 C# 发 `[]`。
- `shop.rows`、`sample.party.abilities`、`achievements.defs` 这三处已有注释或技能代码在“猜旧桥插件”；按 §4 只支持 0.14.7+，这些“旧桥插件”分支应改成“读不到/未就绪”的处理，而不是版本判断。
