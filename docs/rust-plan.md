# Rust 改写方案

> 写代码的工具接 Rust 改写任务时读本文；任务单会写“按 docs/rust-plan.md §N”。

## 1. 目标和范围

把本仓库的 FFPR 游戏模块整体改写成 Rust，产出 `ffpr-module.exe`，由 AGP 的 `agp.exe` 作为外部游戏模块启动（JSON-RPC，见 agp `docs/game-protocol.md`）。游戏机上不再需要 Node 和 TS 源码。

**不变的**：
- C# 桥插件 `bridge/`：它跑在游戏进程里。
- C# 导出工具（另一个仓库）。
- 原始导出的目录布局：`<导出根>/<作品>/export/`，带 `manifest.json`。
- 计划格式（`runner/plan`），运行日志、进度、章终局快照的文件格式。旧的计划和进度要能直接给 Rust 版用。
- AGP 看到的工具：
  - 名字、参数、说明、分类不变：`read_chapter_facts`、`read_guide`、`submit_chapter_plan`、`chapter_status`、`run_chapter_step`；
  - 返回给模型的文字原样保留（中文）。
- 模块命令行：`ffpr-module <作品> --execute none|sim|live [--deps <目录>] [--from 段:站]`，和 `src/host/cli/agp-module.ts` 一样。

**不迁的**（AGP 已经替代，或改写后用不到）：
- `src/host/dsh/`：dsh 插件宿主。工具定义要迁，放进模块里。
- `src/host/web/`。
- **远程模式**：SSH、scp、计划任务、`machine/run-in-session.ps1`、`machine/pilot-agent.ps1`。
  - Rust 版只有两种运行方式：
    - 假游戏，任何平台；
    - 本机真机，Windows，直接连 `127.0.0.1` 上的桥。
  - 试玩助手里的走路、翻剧情、战斗循环，改成 Rust 里直接对桥发按键、读状态的循环。
  - 启动游戏用 agp 的 `agp-platform`。
  - 游戏一律最小化运行，不切前台、不截图、不用 SendInput，只用桥的虚拟手柄。

**TS 代码**：改写完成前原样保留，作为参照实现和对拍的标准答案，只修阻塞对拍的错误。全部对上、真机验收过以后整体删除（R6）。

## 2. 布局

仓库根目录加 Cargo workspace，和 `final-fantasy-resonance-agent` 一样。

| crate | 对应 TS | 内容 |
| --- | --- | --- |
| `crates/ffpr-data` | `src/shared/`、`src/data/` | 路径、导出读取和清单校验、游戏数据、消息表、事件脚本（CFG、效果摘要、旗标图）、世界和查询 |
| `crates/ffpr-io` | `src/io/` | `GameIO` 接口和回复类型、推送流、假游戏、真机（桥客户端、启动游戏） |
| `crates/ffpr-skills` | `src/skills/` | 走路、出行、交互、菜单、剧情、战斗、刷级、回复、进度 |
| `crates/ffpr-runner` | `src/runner/` | 计划、站、段、章执行、日志、进度 |
| `crates/ffpr-planner` | `src/planner/` | 事实单、攻略库、提交检查 |
| `crates/ffpr-module` | `src/host/` | 可执行文件：AGP 模块（用 `agp-game` 的 `serve_stdio`）、预跑、章执行、开发用子命令（`chapter-run`、`chapter-facts`、`chapter-report` 等） |

- 依赖方向和 `docs/migration-plan.md` §3 一样，用 crate 依赖保证：data ← io ← skills ← runner ← planner ← module。上层只用下层公开的接口。
- agp 的 crate 用相对路径依赖（`../../../agp/crates/agp-core`、`agp-game`、`agp-platform`），和共鸣仓库一样。
- Rust 规范照 agp 仓库：
  - edition 2024，workspace 统一依赖版本；
  - 库 crate 用 `thiserror`，不 `unwrap`/`expect`/`panic`；
  - 异步用 `tokio`，会等待的函数要能取消；
  - 外部数据先解析成明确的类型；
  - 注释用英文，给模型和用户看的文字用中文。
- 不加任务单没列的依赖。
- 检查：`scripts/check-rust.sh`（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`），和 `npm run check` 一样用 `flock /tmp/ffpr-heavy.lock` 跑。
- Windows 版：`scripts/build-windows.sh`（`cargo xwin build --target x86_64-pc-windows-msvc --release`）。

## 3. 怎么保证改对：逐层对拍

每一层改完，都和 TS 版在同样的输入上比输出，完全一致才算完成。

- **对拍工具**：
  - TS 侧加一个只读命令 `src/host/cli/parity-dump.ts <层> <参数>`，把这一层的结果写成规范化 JSON：键排序，数字按 JS 的 `JSON.stringify`。
  - Rust 侧 `ffpr-module parity-dump <层> <参数>` 输出同样格式。
  - `scripts/parity.sh <层> <参数>` 跑两边、逐字节比较，不一致时打印第一处差异的路径。
  - 真实游戏数据只在 `.deps/` 上对拍，结果放 `.deps/parity/`，不进库。
- **各层对拍的对象**：
  - **数据**：FF5 全部地图、事件物件、宝箱、商店、怪物、消息表的解析结果；每个脚本的效果摘要；整张旗标图。其他五作的数据能读就对，读不了的列出来。
  - **假游戏**：从给定起始状态执行一串操作，逐步比较场面和状态快照。战斗用同样的种子，随机数算法照搬 `seededRandom`。
  - **技能**：在假游戏里逐个技能跑固定场景，比较结果和证据。
  - **执行器和规划**：
    - 第 1、2 章事实单原文；
    - 第 1 章计划整章假游戏执行的运行日志（去掉时间和耗时）；
    - 12-14 那份第 2 章计划的退回信息；
    - 补站副本的通过结果。
  - **真机**：录下 TS 版一次真机会话里发给桥的请求和桥的回复。Rust 版拿同样的回复回放，要发出同样的请求。
- **共享的路径条件**（`PathCondition`）：
  - TS 里同一个条件对象被大量引用（例如一个事件的上百条 `reads` 共用同一条长路径），展开成 JSON 估计超过 800 GB。Rust 版的 `PathCondition` 因此是 `Arc` 包着的、克隆只加引用计数的句柄，不能深拷贝。
  - 带路径条件的层（`flag-graph`）对拍时，每个路径条件写成 `{"$path": "<id>"}`，另在顶层输出一张表 `paths`：`id → 浅层节点`。
    - 浅层节点：这个条件对象本身，但它的子条件（`not` 的 `value`、`all`/`any` 的 `values` 里每一项）也写成 `{"$path": "<id>"}`；`atom` 的 `condition` 原样写。
    - `id`：浅层节点按本节规则规范化、但不缩进不换行（紧凑形式）的 JSON 文本，取 UTF-8 字节的 SHA-256，小写十六进制 64 位。内容相同的条件 id 相同，和对象是否共享无关。
    - 两边都要按对象身份记忆已经算过的条件（TS 用 `WeakMap`，Rust 用 `Arc` 指针），否则会按展开后的大小重复计算。
  - TS 侧按类型的位置认路径条件：`EventNode` 的 `availability`、`effects[].path`、`effects[].effect` 里类型为 `PathCondition` 的字段、`reads[].path`、`bindings` 里的 `availability`/`show`/`hide` 等，所有声明为 `PathCondition` 的字段都要换；Rust 侧在 `PathCondition` 的序列化里换，两边换的位置必须一样。
- **常见差异先防**：
  - JS 的 `Math.round`、`pyRound`、整数除法、浮点转字符串；
  - 字符串按 UTF-16 还是按码点截断（`codePointSlice`）；
  - `Map` 的插入顺序；
  - 排序是否稳定。
- **单元测试**：TS 的测试逐个照搬成 Rust 测试，fixture 共用 `test/fixtures/`。测试名照译成英文。

## 4. 里程碑

| 编号 | 内容 | 验收 |
| --- | --- | --- |
| R0 | workspace 骨架、检查和交叉编译脚本、对拍工具；`ffpr-module` 能回答 `tools/list`，调用一律返回“尚未实现” | 工具清单和 TS 对拍一致；`agp module` 能列出工具；Windows 版能编出来 |
| R1 | `ffpr-data` | FF5 数据、脚本摘要、旗标图全部对拍一致 |
| R2 | `ffpr-io` 的接口、回复类型、推送流、假游戏 | 假游戏场景对拍一致 |
| R3 | `ffpr-skills` | 技能场景对拍一致 |
| R4 | `ffpr-runner`、`ffpr-planner`、模块的规划和执行工具 | 第 1、2 章事实单一致；第 1 章假游戏整章执行日志一致；AGP 用 Rust 模块让 DeepSeek 规划第 1 章并假游戏执行 64/64 站 |
| R5 | 真机：桥客户端、启动游戏、走路/剧情/战斗循环 | 回放对拍一致；游戏机上 Rust 模块读 20 号档补完第 1 章，然后第 2 章规划并真机执行 |
| R6 | 删除 TS 代码和远程模式脚本，`pack/pack.toml` 改指 `${PACK_DIR}/bin/ffpr-module.exe`，更新文档 | 干净克隆检查通过；游戏机重新部署 |

R1 之后各层内部能并行的就拆成几张任务单并行派，改的文件不重叠。
