# 旧 `game.ts` 拆解与迁移地图

> 2026-11-22 只读盘点。依据 `docs/migration-plan.md` §3、§5、§6；目标是迁移行为和真机经验，不是把 `Game` 换个名字继续存在。
> 旧路径均相对旧仓库 `dsh/src/engine/`：`G=game.ts`，`M=skills/move.ts`，`T=skills/travel.ts`，`F=skills/grind.ts`，`E=plan/execute.ts`，`C=plan/chapter-execute.ts`，`P=plan/game-ports.ts`，`R=route/`。
> “调用方”中，`ports` 指 `P` 暴露给 `E/C` 的端口，`tool` 指旧插件工具；新归宿不写 `Game` 适配层，因为新架构不再要这层全能适配。
> 已另有任务的 `skills/battle/rules`、`skills/menu`、`skills/battle/record`、`skills/progress`、`runner/plan` 只列衔接点，不重复派工。

## 1. `Game` 持有的状态

总原则：位置、场面、背包等以当次读取为准；静态世界以 `data` 为准；只有本次行走的剪边/观察和本章进度可以 mutable，且必须有明确所有者。

| 旧字段（`G` 行号） | 新归宿与理由 |
| --- | --- |
| 游戏主机连接（964） | `host` 组装、`io/live` 内部；技能只见 `GameIO`。 |
| `game`（965） | `host/runner` 的运行上下文；用于选数据仓库和日志名，不再让所有技能读全局作品名。 |
| `saveSlot`（966） | `host` 固定为 20，传给 `skills/menu/save.ts`、`gameover.ts`；不可由计划改写。 |
| `notesFile`、`notes`（967、1000） | 不迁：旧玩家自由笔记，不是章执行状态。 |
| `events`（968） | `io/live` 事件流；需要战斗/宝箱事件的模块接收窄接口，不持有整个 `KeyEvents`。 |
| `atlas`、`atlasSave`（969–970） | 不迁为主数据；出口、落点、碰撞、跳石来自 `data/world`，行走偏差只进 `MoveSession`。 |
| `collisions`（972） | 静态部分归 `data/world`；真机当次碰撞归 `skills/move` 的 `MoveSession.liveGrids`，不写永久缓存当真相。 |
| `tactics`（973） | 不迁旧存储；本章表由 `runner` 的 `BattleScope` 持有并传给战斗/行走。 |
| `elements`、`battles`（974–975） | 已归 `skills/battle/record`；按场创建记录，不由 `Game` 兼管。 |
| `guide`（976） | `planner` 的攻略索引；执行层不读攻略原文。 |
| `tacticianLog`（977） | 不迁；由结构化运行日志取代。 |
| `backlog`、`incidents`（978–979） | 不迁旧欠账/事故系统；计划跳过项和异常进 `runner` 进度、报告。 |
| `bestiary`（980） | 已归 `skills/progress` 与 `skills/battle/record` 的本档图鉴接口。 |
| `monsterAi`、`monsterCache`（982、999） | 静态查询归 `data/query`，规划事实归 `planner`；不在执行器挂缓存。 |
| `onIncident`、`onActivity`（984–986） | `runner` 注入的 `RunEventSink`；技能返回结构化结果或抛中文错误。 |
| `onChapterAccepted`（992） | `host/dsh` 提交关口后的启动通知，不进技能。 |
| `lastChapterReport`（994） | `runner/report` + `runner/plan/store`；面板读持久化报告。 |
| `advised`（995） | 不迁：逐步提示去重。 |
| `moveState`（996） | 拆为 `skills/move` 的 `MoveOptions/MoveSession`、显式战斗/剧情回调；车辆位置改读 `vehicles`。 |
| `hooks`（997） | `skills/battle` 的窄 `BattleHooks`，由 `runner` 按章构造；不再由万能对象预装。 |
| `savePoint`、`lastCell`、`lastState`、`innHere`（1001、1176–1179） | 不缓存：用 `data/query` 找点，用类型化 `pos/sample` 判断当次位置和场面。 |
| `gear`（1002） | 不迁增量猜测；`skills/menu/equipment` 在准备时读当前背包并验证结果。 |
| `mapId`、`titleScene`（1003–1005） | 不缓存；`skills/story/scene` 每次读取，地图 0/标题不是地图。 |
| `town`、`ailmentCombo`、`ailmentMap`（1006–1008） | 不迁提示状态；回复决策读当前队伍。 |
| `tacticianBoss`、`tacticianIntervalMinutes`、`tactician`、`tacticianCalled`（1009、1017–1019） | 不迁：战术官和触发节流被章规则表取代。 |
| `travelMaxHops`、`travelMaxMinutes`（1011–1012） | `skills/travel` 的 `TravelLimits` 显式参数，默认值集中一处。 |
| `bestiaryDeferBattles`、`bestiaryMissableMinutes`（1014–1015） | `skills/grind` 的 `GrindOptions`。 |
| `background`、`pending`、`backgroundNotices`、`roadCallAt`（1021、1037–1045） | 不迁后台模型调用、排队和通知。 |
| `bookOfficerTasks`、`bookOfficerStarted`（1023–1024） | 不迁路线书/阶段官。 |
| `openedBookChests`（1026） | 不迁；宝箱以本档旗标为准，实体只作当场补充。 |
| `treasureFlags*`（1032–1036） | `skills/progress` 的短期读取器；按存档计数/地图变化失效，不能在 `Game` 永久缓存。 |
| `blockedCounts`、`blocked`、`ride`（1046–1048） | 不迁战术官触发；真正的剪边在 `MoveSession`，不走消息计数。 |
| `lastBattle`、`lastBoss`、`tacticianInfoByMap`（1049–1055） | 战斗事实归 `skills/battle/record`；首领表展示和战术官笔记不迁。 |
| `handlers`（1056） | 不迁逐步工具注册表；`host` 只保留章计划、状态、执行入口。 |
| `lastCompletion`、`lastAchievements`、`lastCompletionAt`、`timedSeen`（1057–1063） | 当次 `runner/Observation` 或 `skills/progress` 快照；不做多份时间缓存。 |
| `encounterGrids`（1060） | 静态遇敌区归 `data/query`；`skills/grind` 可在一次循环缓存已读格。 |
| `leaveNotice`（1062） | 不迁；跳过原因直接写章进度和报告。 |
| `lastTimer`（1065–1068） | 不缓存；倒计时由 `runner/checkpoint` 当次读取。 |
| `routeFile`（1069） | 不迁独立路线档；统一为章进度。 |
| `routeBattleSeconds`（1070） | 若保留倒计时估时，归 `runner/policy` 的显式配置；否则不迁。 |
| `planBattleTables`、`planDefaultBattle`（1072–1073） | `runner` 每章 `BattleScope`，按地图/默认选表；不能跨章残留。 |
| `planBattleCount`（1074） | `runner` 报告计数，战斗记录也可核对。 |
| `planModelCallCount`（1076） | 不迁计数器；新执行路径没有模型接口，验收直接断言 0。 |
| `planRestoreLayers`（1078） | 不迁：没有需暂停的模型层。 |
| `segmentPlans`、`segmentReportFile`、`segmentProgress*`、`lastSegmentReport`、`segmentExecutor`（1080–1088） | 不迁独立段模式；段内状态并入 `runner` 的章执行上下文。 |
| `planLeaveLog`（1086） | 不迁离图欠账；计划里的跳过/未完成原因直接结构化记录。 |
| `chapterPlans`、`chapterDraftFile`、`chapterProgressFile`、`chapterReportFile`（1090–1093） | 章计划/进度归 `runner/plan/store`；草稿归 `planner`；报告归 `runner/report`。 |
| `runLogFile`（1094） | `runner/log` 的 JSONL 写入器。 |
| `chapterExecutor`（1095） | `host/cli`、`host/dsh` 注入 `executeChapter`，不藏进 `Game`。 |
| `stagePlans`、`stageOfficer`、`stage*` 开关/统计/缓存（1097–1108、1152–1157、3262–3264） | 全部不迁：阶段层被整章计划替代。 |
| `routeBook*`、`book*`、`chapterBooks`（1110–1146） | 全部不迁：路线书自动执行被章计划替代；攻略结构只在 `planner`。 |
| `lastBookSaveAt`、`bookDirty`（1117–1118） | 只保留前者语义为 `runner` 进度的 `lastSaveAt`；后者由具体未完成站表示。 |
| `knowledgeOption`、`knowledge`、`knowledgeLoading`（1147–1149） | `data` 仓库由 `host` 注入；不要在执行对象里懒加载全知识库。 |
| `planShopIndex`（1151） | `data/query` 的商店索引；不在 `Game` 保存 Promise。 |
| `scout*`、`scouting`（1159–1163） | 不迁侦察及其快照保护；`io/sim` 替代。 |
| `healHpPercent`、`healMpReservePercent`、`healItemHpPercent`、`healFullPercent`（1165–1168） | `skills/recovery` 的 `RecoveryOptions`，由章计划/兜底传入。 |
| `saveTimerMinSeconds`（1169） | 现有 `skills/menu/save` 的显式安全参数。 |
| `storyStuckSeconds`（1170） | `skills/story` 的显式等待上限。 |
| `storyExploreMinutes`（1172） | 不迁盲目方向探索；触发格由脚本 IR/旗标图给出。 |
| `autoSaveMinutes`（1174） | `runner/policy` 的自动存档间隔；只写 20 号位。 |
| `MoveState.routeBack/returnToGoal` | 不迁死代码：现 `navigate` 已不调用；跨图绕路由 `skills/travel` 统一负责。 |

## 2. `Game` 方法清单

### 2.1 生命周期、插件边界、旧模式

| 方法 | 做什么、调用方 | 新归宿与依赖 |
| --- | --- | --- |
| `create`（1444） | 加载全部缓存/档案并接回调；插件启动 | 不迁整方法；`host` 分别组装 `GameIO`、数据仓库、技能、runner。 |
| `run`（4185） | 工具名分派、取消和工具后处理；插件每次调用 | 不迁；`host` 直接调用章执行入口。 |
| `handledTools`、`observe`、`window`、`news`、`ready`（2620–2661） | 工具清单和逐步玩家画面/提示；插件 | 不迁，属于一步步玩家界面。 |
| `settle`（2682） | 战后结算兼战术官触发；`afterTool` | 战斗/全灭部分归 `skills/battle`、`menu/gameover`；其余不迁。 |
| `setTactician`、`whenTacticianIdle`、`tacticianInfo*`、`lastBossPlan`、`tacticianWrittenAt` | 管理/展示战术官；插件和侧栏 | 不迁，方案 §5。 |
| `setStageOfficer`、`stagePlan` | 管理/读取阶段计划 | 不迁，方案 §5。 |
| `bookPlanOptions`…`captureBookCell`（1616–2527） | 路线书生成、自动执行、补给、进度；`go/route/grind` | 全部不迁；有效的开箱/回复/刷怪行为只从各自技能迁，不迁调度器。 |
| `prepareTactician`…`battleProgress`（3005–3266）及 `startBackground` 系列 | 事实单、写表、后台改写；`afterTool` | 全部不迁；规则表来自章计划。 |
| `stageTravelState`…`stageCompletion`（4689–6950） | 阶段事实、首领准备、离图闸、统计；工具 | 全部不迁；准备和回复动作走 `runner/prepare`、`skills/recovery`。 |
| `toolScout`、`scout*`、`restoreScoutSnapshot` 等（5344–5872） | 侦察、快照、窗口、临时读档 | 全部不迁；由 `io/sim` 替代。 |
| `toolGo/toolRoute/toolExplore/toolGrind` 等 `tool*` 包装 | 解析旧工具参数、套提示/闸/日志 | 不迁包装；核心分别走 `move/navigate`、`travel/travel`、`grind/loop`。 |
| `toolPlan*`、`planFactsFor`、`defaultPlanSection`、`planToolPorts` | 段计划事实、提交、状态；插件 | 不迁段模式；事实与提交关口归 `planner`。 |
| `chapterBookFor`、`chapterRangeFor`、`chapterFactsFor`、`chapterGuideSection` | 章事实和攻略范围；章工具 | `planner`，但改用数据 id 和脚本图，不依赖路线书执行状态。 |
| `chapterToolPorts/toolChapter*/toolReadGuide/toolSubmitChapterPlan` | 章工具胶水；插件 | `host/dsh` + `planner`，不是技能。 |
| `toolExecutePlan/runSegmentPlan/saveSegmentReport` | 段执行和报告 | 不迁独立入口；段循环并入 `runner/station`、`runner/chapter`。 |
| `toolExecuteChapter/loadChapterProgress/loadChapterReport` | 章续跑、组装端口和报告 | `runner/chapter` + `runner/plan/store`；不再经 `gamePlanPorts`。 |
| `markChapterBlocked`、`abandonChapter` | 写等待修复/放弃状态；插件/CLI | `runner/progress` 和 `runner/chapter` 的控制操作。 |
| `describeChapterReport`（模块函数 403） | 中文章摘要；插件 | `runner/report`；数据来自结构化报告。 |
| `saveNotes/toolRemember/toolForget`、`toolGuide/toolAtlas/toolInventory` | 自由笔记、攻略、地图和背包工具 | 不迁工具；背包读取可由进度/准备模块使用。 |

### 2.2 行走、交互、剧情、回复及内部能力

| 方法 | 做什么、调用方 | 新归宿；主要旧依赖 |
| --- | --- | --- |
| `goCell`（11051） | 当前图内走到格子，必要时飞行降落/跨区绕路；`toolGo/routePorts/planExploreStoryStep` | `skills/move/navigate.goCell` + `travel/detour`；依赖 `M.navigate`、`T.detourToCell`，去掉 `guardLeave`。 |
| `routePorts`（7274） | 给 `executeRoute` 接行走、动作、剧情、刷怪、倒计时；`runRouteStops/planRoutePorts` | 不迁适配器；`runner/station` 直接调用技能，依赖关系见 `goCell/planInteract/planGrind`。 |
| `planRoutePorts`（8179） | `ports.routePorts` 的计划版；`P` | 不迁；只保留“不触发旧离图闸”的语义。 |
| `buildRoute/runRouteStops/resumeRouteTool/routeDestinationMap` | 构造、执行、续跑多站路线；工具/阶段层 | 不迁；章站顺序已确定，跨图路径由 `skills/travel/graph`。 |
| `isExitCell`（7264） | 判断入口格避免到图后多走；`routePorts/planBoardShip` | `data/world` 查询 + `skills/travel`；依赖静态出口。 |
| `chart`（3744） | 每轮记录地图、出口、宝箱、碰撞、存档点；插件 | 不迁 atlas 写入；当场场面归 `story/scene`，静态对象归 `data`，live 碰撞归 `MoveSession`。 |
| `noteJump`（4116） | 从交互文字学习跳石；`toolInteract` | `skills/move/gimmicks` 用结构化前后位置；不解析中文结果。 |
| `noteTravel`（3723） | 从行走文字累计堵塞/传送带供战术官；`run` | 不迁；`MoveSession` 直接收结构化观察。 |
| `worldEntrance`（3873） | 判断世界图入口以先降落；`goCell` | `skills/travel/vehicles`；依赖 `GotoMap` 和步行连通区。 |
| `keepDrake`（3845） | 持久化飞龙落点；插件启动/结束 | 不迁独立文件；读 `vehicles`，旧桥不支持就明确报缺能力。 |
| `guardLeave/guardTransit`（4535、4612） | 未完成收集时拦离图/交通；旧工具 | 不迁拦截器；章计划自己列收集站，遗漏进报告。 |
| `planTravelOptions/travelOptions`（4627、4641） | 组出行限制和离图闸；`routePorts/goCell` | `TravelOptions` 显式参数；去掉闸。 |
| `withFlee/withWalkLabel`（4657、4668） | 设置途中逃跑和日志标签；工具 | `BattleOptions.flee`、runner 日志上下文的显式参数。 |
| `toolInteract`（11238） | 调 `openAt` 并记录跳跃；工具/`routePorts` | 不迁包装；核心为 `skills/interact.interactAt`。 |
| `storyAdvance`（11253） | 翻剧情后识别选项/商店/首领；行走、路线、计划 | `skills/story.advance` 返回结构化 `StoryOutcome`；依赖 `toolAdvanceStory/storyDecision` 的能力而非文字。 |
| `toolAdvanceStory/pilotAdvanceStory/storyScreen`（11259–11359） | 分页、关操作提示、默认命名、卡屏/全灭检测 | `skills/story/{advance,screens}`；依赖类型化 `story/pos/sample/keys`。 |
| `storyDecision`（10828） | 把未答场面交回 AI；路线/交互 | `skills/story` 返回 `needsChoice/shop/battle`，由 runner 决定，绝不隐式调模型。 |
| `routeWatch`（10808） | 读倒计时和全灭；`routePorts` | `runner/checkpoint.readWatch`，直接用 io 类型。 |
| `recordRouteDebt/planLeaveNote/planTakeLeaveNotes` | 记录跳过宝箱和离图缺项 | 不迁欠账；`runner/progress` 记录 `skipped` 及原因。 |
| `planGrind`（8218） | 计划刷怪端口；`P` | `skills/grind.loop`；依赖 `routeGrind`。 |
| `grindContext`（11470） | 给刷怪接战斗、进度、缓存、欠账；工具/`routeGrind` | `GrindContext` 显式注入；依赖 `battle.regular`、进度查询、移动会话。 |
| `routeGrind`（11533） | 把图鉴/青魔法/场数/等级/金钱目标合入循环；`routePorts/planGrind` | `skills/grind/targets` + `loop`；依赖 `learnedAbilities` 和 `grind`。 |
| `learnedAbilities`（11506） | 读青魔法及别名；`routeGrind` | `skills/progress` 的青魔法查询，执行层不再做名字匹配。 |
| `planHeal`（9236） | 野外复活、治疗、解异常、帐篷；`P` | `skills/recovery/field.healParty`；依赖菜单、`battle.patchUp`、当前点位。 |
| `restoreAtSavePoint/restoreBeforeBoss/atSavePoint/healOptions` | 存档点/首领前整备；工具和旧战术官 | `skills/recovery` + `runner/prepare`；依赖当前位置和数据点位，不读缓存。 |
| `planRestAt`（9367） | 已抵达旅店/回复点后住宿或调查并补疗；`P` | `skills/recovery/points.restAt`；依赖 `sleepAtInn/planInteract/planHeal`。 |
| `recoverGameover/planRecoverGameover` | 全灭后从 20 号位恢复；工具后处理/`P` | 已迁 `skills/menu/gameover`；runner 只处理返回状态。 |
| `planSave`（9201） | 存档并更新图鉴/时间/证据；`P` | 现有 `menu/save` + `runner/progress`；依赖 `saveCount` 和进度接口。 |
| `planSaveCount`（9220） | 用 `pos.saves` 证实存档；`planSave` | `skills/menu/save` 的结果验证或 io 类型，不保留 Game 私有缓存。 |
| `captureBestiary`（11790） | 存档时快照图鉴和 atlas；保存工具/端口/插件监听 | 图鉴部分归现有 record/progress 任务；atlas 快照不迁。 |
| `gearInBag/checkGear/optimizeEquipment` | 发现新装备并最强整备；工具后处理/`P` | 现有 `menu/equipment`；每次准备重新读取，不迁 `gear` 增量缓存。 |

### 2.3 `plan*` 端口及 `game-ports.ts` 的其余直连

以下方法除注明外都由 `P` 调，最终调用方是 `E` 或 `C`；新设计不保留这些同名端口，而由 runner 组合列出的技能/查询。

| 方法 | 做什么 | 新归宿；依赖/取舍 |
| --- | --- | --- |
| `suspendModelLayers`（7437） | 执行期停战术官/阶段官 | 不迁：新执行路径没有模型层。 |
| `planBeginBattles/planEndBattles`（7453、7470） | 安装/撤掉本章普通战斗表 | `runner` 的 `BattleScope` 生命周期；传 `skills/battle/tables`。 |
| `planBattlesFought`（7476） | 本章普通战斗计数 | `runner/report`，从战斗记录/事件累计。 |
| `planBattleEntry/battleTableFor/battleTableIndexFor` | 按地图选计划表、轮换表 | `skills/battle/tables`；依赖 `BattleScope`，不读旧 tactics。 |
| `reportBattle`（7500） | 战斗结算、坏表轮换；战斗 hooks | `skills/battle/record` + `runner` 表选择；不触发模型。 |
| `planPosReply/planPosition`（7521、7534） | 等换图后的有效位置 | `skills/move/read.readPosition`；依赖 `pos`、时钟。 |
| `planEventAt`（7543） | 查事件格 | `data/script`/`data/world`；live `entities` 仅校正。 |
| `planStoryTrigger`（7561） | 按名字/场景号猜剧情候选 | 不迁猜测；计划的事件 id 由 `data/script` 解出唯一触发格。 |
| `planExploreStoryStep`（7667） | 朝方向逐格探索找剧情 | 不迁：与离线脚本数据原则冲突。 |
| `planChestAlreadyOpen/planChestAt/planChestOpened` | 查宝箱及验证开启 | `skills/progress` + `skills/interact/evidence`；依赖旗标、背包、事件。 |
| `planMapKnown/planMapName/planExitMaps/planExitCellTo/planExitTarget` | 查地图、出口和目的图 | `data/world` 查询；不从 atlas 补缺。 |
| `planRestorePoints/planSavePoints/planPointAt` | 查旅店、回复点、存档点 | `data/query`；执行器按点位 id 调 recovery/save。 |
| `planItems/planBlueMagic` | 背包、青魔法快照 | 现有 io client + `skills/progress`；不在 Game 收窄回复。 |
| `planObservation`（7910） | 章执行综合快照 | `runner/observe` 组合 `story/scene`、io 和 progress；只在可控场面给坐标。 |
| `planShops/buildPlanShopIndex` | 从店员与商品组建商店索引 | `data/query`；`shopId` 定位店员，不能信商品组自带地图号。 |
| `planOpenShop/planLeaveShop/planBuy` | 开/关店、购买 | 现有 `menu/shop` + `skills/interact`； runner 不复制菜单逻辑。 |
| `planChangeJob/optimizeEquipment` | 出发换职业/装备 | 现有 `menu/job`、`menu/equipment`，由 `runner/prepare` 调。 |
| `planSetRow`（8171） | 队形端口，旧版只会拒绝 | 不迁假能力；若计划保留 rows，先补真实 `skills/menu` 能力，否则校验拒绝。 |
| `planRefreshCollision`（8186） | 机关/剧情后重读 live 碰撞 | `skills/move/read.refreshLiveGrid`；更新 `MoveSession` 并通知 runner 重规划。 |
| `planRoute`（8198） | 为单站分析路线 | 不迁 `analyzeRoute` 包装；`skills/travel/graph.findMapPath` + `move/plan`。 |
| `planEntitySnapshot/planActionSnapshot/planEntityChanges/planNearbyInteractives/planActionEffects` | 比较动作前后证据 | `skills/interact/evidence`，返回结构化差异；依赖位置、实体、背包、事件。 |
| `planKeyPilot`（8420） | 包一层 Pilot，等朝向再确认 | 不迁 IO 包装；`skills/interact.faceAndConfirm` 直接实现并用 `io.now()`。 |
| `planConfirmAgain`（8453） | 动画后第二次确认 | `skills/interact`，仅在前次证据不明时执行。 |
| `planInteract`（8459） | 清残留对话、调查、验证宝箱/实体/位置效果 | `skills/interact.interactAt`；依赖 `openAt/evidence/story`，不使用旧离图闸。 |
| `planChoiceOptions/planChoose` | 读选项、按号/文字选择并验证效果 | `skills/story/choice` + `interact/evidence`；选项仍须由计划给出。 |
| `planFindNpc`（8615） | 三格内按名字猜 NPC | 不迁；计划引用 NPC/事件 id，位置由 data 查。 |
| `planRecentBossWins`（8661） | 从战斗记录找已胜首领 | `skills/battle/record` 查询；最好同时以脚本旗标确认。 |
| `planLastSaveAt`（8682） | 本章最近存档时间 | `runner/progress.lastSaveAt`。 |
| `planBoardShip`（8687） | 去船边、踏上船并等骑乘/剧情 | `skills/travel/vehicles.boardShip`；依赖 vehicles、worldZone、move。 |
| `planClearBlocked`（8790） | 清 atlas/资源包旧堵塞记录 | 不迁删 atlas；只清 `MoveSession` 对应地图的临时剪边。 |
| `planCellWalkable`（8816） | 读单格是否可走 | `data/world` + live 分层网格；不能只查 Ground 层。 |
| `planMechanismBlocked`（8860） | 比较导出与 live 碰撞找暗门 | `skills/move/read` 的诊断；差异本身不等于该按哪个机关。 |
| `planFallbackEvents/planMechanisms` | 按事件名字找战斗/机关候选 | 不迁名字扫描；由 `data/script` 的条件效果和目标 id 给出。 |
| `planUsePoint`（9025） | 存档点踩上后存档；回复点旁边调查并验证 HP/MP | `skills/recovery/points.usePoint`；依赖 move、interact、save。 |
| `planVehicleStatus`（9082） | 出行失败时列出车辆状态 | `skills/travel/vehicles.describe` 或结构化诊断字段。 |
| `planStory`（9137） | 再翻一页/一段剧情 | `skills/story.advance`。 |
| `planFightBoss/planFightNormal`（9411、9483） | 用本章表打当前战斗并记录 | `skills/battle/fight.fightCurrent`；共用记录、胜负和全灭路径，删重复实现。 |
| `planLeaveMenu`（9555） | 重启后关掉残留主菜单 | 现有 `menu/menu.leaveMenu`，由 runner 场面稳定器调用。 |
| `planScene`（9559） | 读状态、对话行、战斗/首领/敌人 | `skills/story/scene.readScene`；依赖 `readPosition` 和 sample。 |
| `planBossAliases/bossNameKey` | 多语言首领名匹配 | 仅报告兼容可放 `shared/text`；执行定位不迁，改用 monster/encounter id。 |
| `planBossTriggerCandidates`（9670） | 从首领对象、事件、NPC、live 实体猜触发格 | 不迁；由 `data/script` 和遇敌组 id 解出。 |
| `planModelCalls`（9773） | 报告执行中模型调用数 | 不迁；新 runner 无此调用能力，报告固定语义为 0。 |
| `planProgressStart/planProgressMark/planProgressFinish` | 段进度读写；`P` | 不迁段文件；统一由 `runner/progress` 写章站状态。 |
| `P.bossTarget`（101） | 按格上事件名判断踩上或面对 | 不迁名字判断；`data/script` 给触发类型。 |
| `P.battleActive`（112） | 直接读 sample 判断战斗 | `skills/battle/fight.isBattleActive` 或 `story/scene` 的共享判断。 |
| `P.normalizeTable/normalizeBattle/normalizeBoss` | 提交前校验规则表 | 已迁 `skills/battle/rules`；结构校验在 `runner/plan`，数据校验在 planner。 |

## 3. 其它旧文件的函数归宿

### 3.1 `skills/move.ts`（3572 行）

| 函数/函数组 | 新归宿与说明 |
| --- | --- |
| `MoveState/CarryBudget`、各配置 getter | `skills/move/types`：拆 `MoveOptions`、单次 `MoveSession`、窄 hooks；废弃未用回图回调。 |
| `isConveyorEvent/isStoryTriggerEvent` | 不靠名字决定行为；危险格和触发类型归 `data/world/script`，live 名字只辅助诊断。 |
| `isMovingGimmickEntity/hasMovingGimmick` | `skills/move/read`：识别动态机关，堵塞仅当次有效。 |
| `expandCorners/walkPathCells/routeCells` | `skills/move/path`：拐点展开、连续步行段、桥路线坐标换算。 |
| `walkLeg` | `skills/move/walk`：旧桥逐段闭环行走；战斗、操作提示、机关等待用显式 hooks。 |
| `blockingCells/occupiedCells/landingCells/collisionLayer` | `skills/move/read`：障碍、事件、入口、换层、落点及当前层。 |
| `plan/canReach/plannedRoute/worldPlanGrid` | `skills/move/plan`：世界滑动窗口、分层路径、暗道/危险格/跳石；“读不到”不能当不连通。 |
| `recordBlockedStep/observedLayerCuts/untrustedBlockedSteps` | `skills/move/session`：按地图+高度+方向的临时剪边和验证，不写 atlas。 |
| `afterWalk/rideEnd/enteredAfterArriving` | `skills/move/navigate`：识别被带走、换层和延迟换图，产出结构化观察。 |
| `gameRoute` | `skills/move/plan`：只用游戏自己的 collision-aware 结果，simple 直线必须拒绝。 |
| `settleWalkEvent` | `skills/move/walk`：Event 首帧等待区分战斗、短剧情和真剧情。 |
| `eventApproachCells/stepOntoEventGoal` | `skills/move/navigate`：从可达侧面试事件格，失败不当永久墙。 |
| `openCounterBlock` | `skills/move/gimmicks`：可交互柜台/碰撞体缺墙数据的补偿，带防递归。 |
| `jumpOnPath/takeJump` | `skills/move/gimmicks`：按导出朝向/类型起跳并等最终落点。 |
| `rideAt` | `skills/travel/gimmicks`：电梯按确认后等真实地图变化。 |
| `flying/landHere/land/board/landingSpots/flyIn` | `skills/travel/vehicles`：飞行状态、可降落区、步行连通和重新骑乘。 |
| `onWorldMap` | 用 `data/world` 的地图类型；不要以“cells 有非零值”作唯一判据。 |
| `navigate` | `skills/move/navigate.navigate/goCell`：重规划、预算、NPC 等待、战斗/剧情中断；输出结构化结果。 |
| `openAt/relaysBeside` | `skills/interact`：选站位、隔柜台、面向确认、分页和失败换边。 |
| `walk-view/move-trace` 的写入 | 不迁独立玩家视图和 trace 文件；runner 日志接收 move 的结构化事件。 |

### 3.2 `skills/travel.ts`（2449 行）

| 函数/函数组 | 新归宿与说明 |
| --- | --- |
| `isWorldMap/mapName/findMap/namedExitAt` | 地图类型/名字查询归 data；`findMap` 的自由文字入口不迁。 |
| `rawExits/mapExits/mapRides` | 静态出口/电梯归 `data/world`；`skills/travel/graph` 只叠加当前可用性。 |
| `mapPath` 及 block/world zone 辅助 | `skills/travel/graph`：按 `(map,region,vehicle)` 搜索，支持同图换区绕出再入；静态连通复用 data。 |
| `goalEntranceHint/explainNoPath/travelText` | `skills/travel/diagnostics` + 结构化结果；不生成给模型继续猜的攻略。 |
| `readVehicles/rideState/worldModesFor/worldRide` | `skills/travel/vehicles`：以实时位置/状态决定可用模式，不假定全车辆可用。 |
| `shipApproach/boardingVehicle/boardVehicle/waitForRide` | `skills/travel/vehicles`：找同海区的靠岸点、可步行到的停放点并验证骑乘。 |
| `currentMapAndCell/readPosition/waitForExitMap/readLandingLayer` | `skills/move/read`：有效位置、连续两次换图读数、落点层。 |
| `travelToCell` | 不保留薄包装；直接 `move/navigate.goCell`。 |
| `travelToMap` | `skills/travel/travel.travelToMap`：逐跳执行、失败边只本次封禁、意外落点重排；删旧 guard。 |
| `detourToCell/detourSources` | `skills/travel/detour`：仅走已知能到目标区的入口，未知落点返回数据缺口。 |
| `unknownExits/explore` 及辅助 | 不迁：侦察/探索未知图由离线数据和 sim 替代。 |

### 3.3 `skills/grind.ts`（1379 行）

| 函数/函数组 | 新归宿与说明 |
| --- | --- |
| `parseGrindOptions` | 不迁旧工具 JSON；由 `runner/plan` 的类型和结构校验取代。 |
| `readSnapshot/needsRest/stopReason/finish` | `skills/grind/state`：队伍、金钱、停止条件、报告；统一使用 io 类型。 |
| `readWalkGrid/nextStep/stepTo` | `skills/grind/walk`：限制地图和遇敌区、选择往返格；复用 move 的路径/事件处理，不再另写一套状态机。 |
| `bestiaryBudget/refreshBudget/budgetCheck` | `skills/grind/targets`：按概率、会错过性和场数/分钟预算停止；无编号目标不可误判完成。 |
| `tryRevive` | 调 `skills/recovery`，不保留另一套复活规则。 |
| `findInnMap/innKeeper/answerInn/restFallback` | 旅店 id/店员由 data 查；对话选项由 story 技能执行；失败返回 blocked，不叫模型。 |
| `sleepAtInn/restAtInn` | `skills/recovery/inn`：住宿结果验证、往返刷怪点；后者由 grind 组合。 |
| `leaveChocobo/shipEncounters` | `skills/grind/walk` + `travel/vehicles`：先下鸟；船上仅在确有遇敌表时刷。 |
| `grind` | `skills/grind/loop.grind`：显式 `GrindContext`，战斗、进度、恢复、日志均注入。 |

### 3.4 `route/*.ts`

| 文件/函数 | 新归宿与说明 |
| --- | --- |
| `types.ts` 的 `Waypoint/RoutePlan/GrindUntil` | 自由坐标路线类型不迁；停止条件语义并入 `runner/plan` 的类型化成长/刷怪目标。 |
| `tool.ts` 参数解析 | 不迁；timer/gameover 的形状已在 `io/replies`。 |
| `analyze.ts/order.ts/distance.ts` | 不多站重排和 DP 排序：章计划顺序及数据依赖决定站序；倒计时只需 runner 的保守估时。 |
| `execute.ts` 的 `run/executeRoute/resumeRoute` | 不保留第三套执行器；站失败、重试、取消、倒计时、剧情中断归 `runner/station`，章续跑归 `runner/chapter`。 |
| `execute.ts` 的 `RoutePorts` | 删除；runner 直接调技能公开接口，技能不知道 runner。 |
| `state.ts` | 不迁独立 route 进度；统一章进度。 |
| `describe.ts/index.ts` | 不迁；摘要在 `runner/report`。 |

### 3.5 `plan/execute.ts`（4203 行）

| 函数/函数组 | 新归宿与说明 |
| --- | --- |
| `ExecutePorts` 及 `Plan*` 端口 DTO | 删除万能端口；结果类型分别归技能，`Observation/StationResult/ChapterReport` 归 runner。 |
| `parseTarget/waypointOf/reachOf` | 不迁自由 `to` 字符串；`runner/station` 将 v2 引用经 data 解成目标。 |
| `evaluateTurnBack/turnBackStateOf` | `runner/policy`：若 v2 保留回头条件，使用同一套已校验表达式，不自造第二种语法。 |
| `isMechanismName/bossName*/hintCell/storyScriptNumber` | 不迁名字/备注坐标猜测；执行用 id，文本只显示。 |
| `openAndBuy/pendingPurchases/shopsOnRoute` 与 `buyAtStation` | 合并到 `runner/prepare` + 现有 shop 技能；不在“出发采购”和“buy 站”复制两套账。 |
| `refresh/mark/complete/skip/fail` | `runner/progress` + `runner/log`；状态改变只有一处。 |
| `healLogged/prepareBoss/maybeWorldSave` | `runner/policy`、`runner/prepare`；调 recovery/save 并记录前后证据。 |
| `answerChoice` 及教程/离开/出行特判 | 计划内选项归 `runner/scene`；不迁按问题文字自动回答的特判，未答选项必须 blocked。 |
| `fightNormal/fightScene/settleScene` | `runner/scene` 调 `skills/battle/fight`；站前/站末共用稳定场面循环。 |
| `saveStation/walkToSavePoint` | `runner/station` 调 recovery/menu；存档点必须踩上，失败不能标 done。 |
| `runStation` | `runner/station.runAction`：move/open/save/heal/talk/switch/story/choose/grind/boss/buy 的单一分派。 |
| `portsForRoute` | 删除；剧情证据、站动作和机关重试直接进 runner 状态，不再包装 RoutePorts。 |
| `attemptMechanisms/tryFallbackEvent` | 不迁“遍历名字像机关的对象”；由脚本依赖图给当前目标的前置事件。 |
| `findBossTrigger/walkBossSide/finishBoss` | `runner/station` 只负责编排；触发类型来自 data，走位/调查/战斗分别调技能。 |
| 主循环与报告尾部 | `runner/chapter` + `runner/report`；保留预算、取消、站末战斗/剧情和增量统计。 |

### 3.6 `plan/chapter-execute.ts`（1922 行）

| 函数/函数组 | 新归宿与说明 |
| --- | --- |
| `chapterResumeFrom/describeChapterResume/matchSegmentStations` | `runner/resume`：以稳定站 id+版本匹配，不再靠 `to/do` 自由文字；旧档索引兼容不必迁。 |
| `ChapterStop`、错误/取消分类 | `runner/errors` 或 `runner/chapter`：统一 `blocked/aborted/done`，不用正则解释错误文案。 |
| 状态数值辅助、报告合并 | `runner/observe`、`runner/report`；续跑计数不能重复累加。 |
| `walkTo/runGrowth/grindForBoss` | `runner/fallback`：调 travel/grind；已达标先停，失败可延后有界重试。 |
| `goRestore/checkpoint/stabilizeChapter` | `runner/policy` + `runner/scene`：先野外恢复，再按准确点位 id 回城；恢复失败是章级 blocked。 |
| `runSegment` 的重试/可选跳过/首领失败/剧情回退 | `runner/fallback`：有限且可记录；剧情只能按脚本状态重放，不能盲目换方向。 |
| 文件写入 | 统一走 `runner/plan/store` 的原子写；日志失败与游戏失败分开报告。 |
| `executeChapterPlan` | `runner/chapter.executeChapter`：段/站调度、成长目标、checkpoint、兜底、报告和续跑的唯一入口。 |

## 4. 新模块与依赖方向

以下是公开面建议，不要求函数名逐字照搬；跨层只走 `index.ts`。`skills` 可依赖 `shared/data/io`，不得 import runner；runner 可组合 skills/data/io。`GameIO` 由 host 注入，所有等待用其时钟/睡眠并传递取消语义。

| 新文件（组） | 职责与主要公开接口 | 依赖 |
| --- | --- | --- |
| `skills/move/{types,path,read,session,plan,walk,gimmicks,navigate,index}.ts` | `MoveOptions/MoveSession`、`readPosition/readMapFeatures`、`planCell/canReach`、`walkPath`、`takeJump/rideAt`、`navigate/goCell`；结构化 `MoveResult/MoveEvent` | data 的 world/nav、io client、story/battle 的窄回调；不读 atlas，不写 runner 日志文件 |
| `skills/story/{scene,screens,advance,choice,index}.ts` | `readScene`、`advanceStory`、`chooseOption`、`dismissFieldHelp`；返回选项/商店/战斗/卡屏等判别联合 | io、menu/screens 可复用；不决定计划答案 |
| `skills/interact/{interact,evidence,index}.ts` | `interactAt/faceAndConfirm`、站位/隔柜台、动作前后 `ActionEvidence`、宝箱验证 | move、story、progress、io |
| `skills/travel/{graph,vehicles,gimmicks,travel,detour,diagnostics,index}.ts` | `findMapPath`、`readVehicles/board/land`、`travelToMap/travelToCell`、`detourToCell`；每跳和失败原因结构化 | data world、move、interact；车辆状态以 live 为准 |
| `skills/recovery/{field,points,inn,index}.ts` | `healParty`、`usePoint/restAt`、`sleepAtInn/restAtInn`；统一复活/HP/MP/异常验证 | menu、battle、interact、travel、data |
| `skills/grind/{state,walk,targets,loop,index}.ts` | `GrindOptions/GrindContext/GrindReport`、`grind`；遇敌区限制、目标预算、战斗与恢复 | move/travel/recovery/battle/progress/data |
| `skills/battle/{tables,fight,regular,index}.ts` 加已有 rules/record | `BattleScope` 选表、`fightCurrent/fightRegular/isBattleActive`；行走与站末共用 | 已有 rules、record、menu/gameover、io |
| `runner/plan/**`（任务 10） | v2 计划、稳定引用键、结构校验、章计划/进度原子存储 | skills 规则类型、shared；不在此查游戏数据 |
| `runner/{observe,scene,station,prepare,policy,fallback,resume,progress,log,report,chapter,index}.ts` | `observe`、`settleScene`、`runStation`、`prepareParty`、`executeChapter`；唯一站循环、唯一进度和报告 | skills 公开接口、data 查询、io 类型；不得被 skills 反向 import |
| `data/query` 的补充 | 按事件/NPC/宝箱/商店/遇敌/点位 id 解出地图、格子、类型、脚本条件效果 | data 内部；执行不再按攻略文字或实体名猜 |

关键方向：`runner/chapter → runner/station → skills/{move,travel,interact,story,grind,battle,recovery}`；`skills/travel → skills/move`；`skills/interact → skills/move/story`；`skills/grind → skills/travel/recovery/battle`。不得再出现 `skills → runner → skills` 环。

## 5. 迁移任务拆分与批次

规模含实现和测试的行数估计，不含已有任务；同批文件不重叠。每个任务都先核对第 6 节对应注释，并跑该目录测试；总体验证按仓库锁规则执行。

| 批 | 任务 | 只改文件 | 前置 | 测试方式 | 估计 |
| --- | --- | --- | --- | --- | --- |
| 0（已派） | A. 计划 v2、存储；菜单；战斗规则/记录；进度 | 各已有任务单限定目录，不在本图重新分配 | M2–M4 | 既有 fixtures、自编假界面、io/sim | 已有任务 |
| 1 | B. 行走模型与规划器 | `src/skills/move/{types,path,read,session,plan,index}.ts`、对应测试/fixtures | A、data/world、io/sim | io/sim：墙、层、半墙、暗道、跳石、世界窗口、读不到≠不连通 | 1400–1900 行 |
| 1 | C. 战斗运行与表作用域 | `src/skills/battle/{tables,fight,regular,index}.ts`、对应测试 | 已有 rules/record | 自编战斗界面/事件流：普通、首领、全灭、换表、0 模型调用 | 900–1300 行 |
| 1 | D. 野外恢复 | `src/skills/recovery/{field,index}.ts`、对应测试 | 已有菜单/规则 | 自编菜单与队伍界面：复活、治疗、异常、帐篷、证据不足 | 500–800 行 |
| 2 | E. 行走执行与机关 | `src/skills/move/{walk,gimmicks,navigate,index}.ts`、对应测试 | B、C | io/sim + 可控时钟假桥：重规划、被带走、Event 首帧、换图、柜台、预算 | 1500–2100 行 |
| 2 | F. 剧情和选项 | `src/skills/story/**`、对应测试/fixtures | A | 自编剧情界面：分页、命名、操作提示、卡屏、选项；不连真机 | 700–1000 行 |
| 3 | G. 交互和证据 | `src/skills/interact/**`、对应测试 | B、E、F、progress | io/sim + 假实体/背包：隔柜台、换边、二次确认、宝箱旗标、无效果 | 800–1200 行 |
| 3 | H. 跨图出行与车辆 | `src/skills/travel/**`、对应测试 | B、E | io/sim：分区落点、同图绕行、意外落点、船/鸟/飞行、车辆未就绪 | 1400–2000 行 |
| 4 | I. 点位/旅店恢复与刷怪 | `src/skills/recovery/{points,inn,index}.ts`、`src/skills/grind/**`、对应测试 | C、D、G、H、progress | io/sim + 自编旅店/菜单；目标达成、预算、下鸟、海上无遇敌、往返失败 | 1200–1700 行 |
| 5 | J. 单站执行、准备、场面与日志 | `src/runner/{observe,scene,station,prepare,policy,log,report,index}.ts`、对应测试 | B–I、A | 全程 io/sim，菜单/战斗用自编界面；每种站、证据、取消、预算、站末稳定 | 1400–2000 行 |
| 6 | K. 章调度、兜底和续跑 | `src/runner/{fallback,resume,progress,chapter,index}.ts`、对应测试 | J、A | 第 1 章 sim 预跑；崩溃/改计划续跑、有限重试、恢复失败、报告不重复 | 1000–1500 行 |

说明：J/K 虽分批写，逻辑上必须先删“route/segment/chapter 三套都迁”的思路；若 J 的公开面变化，K 跟着改，不能各自再发明端口。I 同时改 recovery 的两个新文件和 grind，与 D 不重叠；若拆给两人，必须先固定 recovery 公开接口。

## 6. 真机经验注释核对清单

位置是旧文件行号；每条只概括坑。相同经验的重复注释并列位置，迁移后至少保留一处等价英文日期注释和对应测试。

### 6.1 `skills/move` 的规划、行走和临时状态

- `M:112` → 走路中遇敌必须先处理战斗再继续原路径。
- `M:143,242,508,2748` → 事件格一次拒绝常是时机问题，要从可达侧面试且不得写成永久墙。
- `M:184,2431` → 已确认的有向剪边要跨一次调用内重规划保留，避免反复撞同一步。
- `M:189,628,1351` → 同格不同高度的堵塞不能互相剪边。
- `M:236,1262` → 临时 NPC/开关造成的旧堵塞要能重新验证，不能永久封路。
- `M:251` → 传送带/陷阱可能循环，单次行走要限制重复和总次数。
- `M:265,400` → 移动平台是实体状态而非固定碰撞，单次拒绝只在本次有效。
- `M:279,2132` → 遇敌前可能先出现 Event 帧，要等待区分战斗和真剧情。
- `M:287,345` → 长世界路径需按长度限时，并有总时限和无进展重规划上限。
- `M:378,1125` → 世界图步行/乘船要避开非目标入口，危险移动格不是普通地面。
- `M:391` → 剧情触发格要踩上，不能按物件从旁边调查。
- `M:758,816,974,1565` → 换层格、落下点和实际落点必须进入分层路径，不能只看碰撞码。
- `M:827` → 水流/传送危险要绑高度，另一层同格可能安全。
- `M:871,2824,3405` → 柜台/碰撞体可能不在碰撞行里，挡路时需调查后重新规划。
- `M:941,1012` → 地图/层/起点读不到是“未知”，不能据此断言目标不连通。
- `M:959,2560,3071,3077` → 入口/目标格拒绝和意外换图不得变永久剪边，并要防止换图循环。
- `M:1008` → 选择另一入口前必须验证其落点能到目标区。
- `M:1184` → 历史事件格失败记录仍只能当历史，不能参与寻路封边。
- `M:1584` → 行走回复可能早于传送结束，要等离开传送格且位置稳定。
- `M:1683` → 桥路线点要以首点为基准相对换算，不能逐点独立取整。
- `M:1842,1849` → 游戏寻路可补楼梯知识，但 simple 直线结果必须丢弃。
- `M:2094,2101` → 踩到入口后要等短暂换图完成，不能立即在新图重复旧目标。
- `M:2155` → 事件目标应从计划来侧及其它可达侧面依次尝试。
- `M:2703` → 剧情已在播放而路径暂不可达时先处理剧情，不能走开或误报无站位。
- `G:7013` → 目标本身是入口时，真实换图就是到达。
- `G:11075` → 同图另一连通区的目标可能需要离图后从正确落点重进。

### 6.2 `skills/travel` 和车辆/电梯

- `M:1706,1717,1721` → 飞行状态、原格确认骑乘、降落动画都要以状态轮询确认。
- `M:1749,1753` → 降落点不仅地形可用，还必须能步行到目标入口。
- `T:3` → 多图迷宫必须由代码按图搜索，不能让模型记路线。
- `T:982` → 首次存档前车辆 enable 可能误报 false，已停放在本图的车辆仍可用。
- `T:1011` → 出口可达性要按真实分层搜索，不能按整图判断。
- `T:1163` → 船需先航到能接目标步行区的岸边，再自动下船走完最后一段。
- `T:1176` → 某些地面坐骑可共用步行连通并在入口自动下骑，规则要由数据/实测定。
- `T:2044,2066,2074` → 绕路要逐出口封闭不可达跳，并只用能落入目标区的入口。
- `T:2086` → 换图后碰撞格可能滞后或把落点报墙，当前位置要优先且需等待稳定。

### 6.3 `skills/interact`、`skills/story` 与执行场面

- `M:3468` → 隔柜台交互应优先从继电器另一侧站位，不是绕过柜台到店员背后。
- `G:11261,11330` → 新游戏操作提示和命名框会中断分页，处理后要继续；命名框也可能处于 Event。
- `G:9554`、`E:231` → 外壳重启可能留下主菜单，执行前和场面稳定时要关闭。
- `E:194,1394` → 选项异常/决策必须包含实际可见问题，不能只靠通用中断说明。
- `E:1442,1449` → 续跑可直接始于已开选项，talk 后的 choose 必须绑定同对象且只能消费一次。
- `E:1341,1359` → 旧版按固定问题文字自动答教程/离开；新设计不照搬，未由计划/脚本证明的答案要 blocked。
- `E:548` → 商店目标在柜台后，不能先踩店员格。
- `E:2299`、`C:992` → 实心机关/回复物件要站旁边调查，不能把踩不上当不存在。
- `E:2640,2661` → 首领可能是踩入事件或实心物件，类型须来自数据而非计划格是否墙。
- `P:104`、`G:9707` → 触发类型和首领对象应看脚本/怪物 id，不能只比显示名。
- `E:3433,3621` → 到站证据要比较出发位置并排除普通入口/误触发的小位移，不能把任何变化都算剧情完成。

### 6.4 回复、刷怪和进度

- `G:481` → 六作只写/读 20 号位，确认前必须核对光标。
- `G:3286` → 全灭后的固定恢复路径要保留，现有 menu/gameover 已覆盖。
- `G:11805` → 读档会改变存档计数，快照是否已存在要查存储而非只比上次计数。
- `G:3819` → 宝箱内容字段比截断实体名可靠；开启状态仍是本档进度而非静态地图属性。
- `G:4367,4389,4398,4413` → 遇敌读取失败/空表不等于无怪；优先全图并集，失败时用脚下表并保留 unknown。
- `G:4370,10984` → 不能凭 areaType 或单个状态字段判世界图，要查静态地图/世界网格。
- `G:4381` → 世界区域边界可能全零，需按格遇敌区编号限制刷怪范围。
- `F:470` → walkpath 的 reason 要映射成中断/堵塞语义，不能缺字段就当 None。
- `F:587` → 无编号的青魔法占位目标不能因“图鉴已齐”在零场时完成。
- `F:943,976` → 骑地面坐骑刷怪可能永不遇敌，先下骑并验证状态。
- `F:998` → 船上刷怪先确认该海区确有有效遇敌组，否则立即停止。
- `F:6` → 缺钱/补图鉴时优先在可住宿处刷并回复，不卖出使用中装备。
- `C:788` → 成长目标已达成时先停，续跑不能仍走出区域。
- `C:912` → 站前恢复失败是章级问题，不能算作下一站失败并跳过它。
- `C:964` → 恢复必须到计划指定的准确点位，不能用恰好相邻的另一个点。
- `C:1589` → 暂不能做的成长目标可在后续剧情解锁后有界重试。
- `E:1901` → 存档菜单灰掉/没存上不能标完成，尤其首领前必须留下明确警告或 blocked。
- `E:2425` → 首领前回复使用首领整备阈值，不用普通行路的低血量阈值。
- `E:2974` → 登船前先跨图到世界图，不能在镇内搜世界坐标。

### 6.5 不迁功能里的注释（只作不遗漏依据）

- `G:2647` → 旧玩家操作不应抢游戏主机前台；新 live/host 仍须遵守，但没有对应执行技能。
- `G:3042,3278,3748` → 标题/地图 0 不是可规划地图；场景读取保留该判断，战术官触发不迁。
- `G:3178` → 旧首领改写事实包含形态/HP/回合/对话；战术官不迁，战斗记录保留可得事实。
- `G:3898` → 商店/对话里不能整备；新 runner 只在可控场面执行准备，不迁增量提示。
- `G:3924,3952,4007,4098` → 旧逃跑、进城回复、异常和存档提示属于逐步玩家层；只把实际战斗/回复/存档能力留在技能。
- `G:4653` → flee 是途中战斗参数而非寻路参数，改放 BattleOptions。
- `G:9932` → 旧默认段选择依赖路线书，不迁；章范围由计划给出。
- `T:2228` → 自由地图名容易多重匹配；新计划直接用 map id，此匹配器不迁。
- `R/distance.ts:23,35`、`R/tool.ts:20` → 旧时间估计常数且假定车辆全可用；只保留保守倒计时估时，车辆改读 live。
- `R/distance.ts:133,274` → 路线数据源混用会漏出口/事件入口；新 data 统一来源，但 atlas 合并不迁。
- `R/order.ts:173`、`R/analyze.ts:235` → 旧 DP 为坏终点/坏刷怪站保留其它站；新章顺序不由 DP 重排，逻辑不迁。
- `R/types.ts:116` → 旧分析假定各种地面交通工具都在岸边同样转移；执行必须由车辆/地形数据确认。

## 7. 这次应该改掉的旧设计

1. **三套执行器合并为一棵章→段→站调用树。** `E` 又包装 `executeRoute`，`C` 再包 `E`，导致剧情、重试、取消、游戏结束、可选跳过各有第二份；新 `runner/station` 直接调技能，`runner/chapter` 只做章级兜底。
2. **执行定位全部改 id，不迁“按名字/备注坐标/方向探索”的兜底。** `planStoryTrigger`、`planBossTriggerCandidates`、`planFindNpc`、`planMechanisms` 与方案 §2 的数据骨架原则相反；触发条件不满足要报数据/旗标缺口，不是遍历对象碰运气。
3. **atlas 不再是第二份世界真相。** 旧代码在 atlas、导出、live 缓存之间反复合并，还用资源名前缀删堵塞；新静态图只来自 data，live 偏差只留在 `MoveSession` 并有地图/高度/方向作用域。
4. **用结构化结果替代中文正则协议。** `interruptedByStory`、`interactionFailed`、`planProblemDetail`、`noteTravel` 等靠解析自己的输出决定控制流，改文案就会改行为；技能返回判别联合和证据，中文只用于显示。
5. **统一出发采购、战斗、回复的重复实现。** `openAndBuy`/`buyAtStation`、`planFightBoss`/`planFightNormal`、`planHeal`/grind 复活住宿分别复制账目和验证；新 prepare/fight/recovery 各只有一份，runner 决定何时调用。
6. **状态按生命周期收窄，删除跨功能缓存。** `planShopIndex`、车辆、存档点、场面、地图等不能由 Game 长存；`BattleScope/MoveSession/ChapterProgress` 分别属于章、一次移动和一次章运行，避免重启/续跑读到旧状态。
7. **修正互相矛盾的规则。** `worldRide` 注释说坐骑停止而实现允许；存档点在 `planUsePoint` 踩上、旧其他路径却站旁边；planCellWalkable 只查 Ground 而无视分层。新行为以数据类型+真机证据统一，不能各站各写。
8. **“读不到”与“没有/不连通/已完成”必须不同类型。** `canReach` 出错返 true、遇敌失败回旧状态、宝箱/战斗记录失败被静默吞掉，都会让 runner 误判；新结果区分 `unknown`，安全动作可尝试，完成判定不可放宽。
9. **不迁假能力和自动猜测。** `planSetRow` 永远失败就不该让计划看似支持 rows；教程/离开/出行选项不能靠中文正则自动回答；io 不认识的 op 也绝不能默认成功。
10. **删除无用回调和全局泄漏。** `MoveState.routeBack/returnToGoal` 已不被调用；战斗本能的全局默认配置也应改为 `BattleScope` 参数，避免不同章/测试互相污染。
