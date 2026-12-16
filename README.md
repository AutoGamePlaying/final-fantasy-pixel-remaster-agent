# Final Fantasy Pixel Remaster Agent

本项目让 AI 玩 Steam 版《FINAL FANTASY I–VI PIXEL REMASTER》，先做 FF5：离线用游戏数据搭出假游戏验证章计划，真机只做最后确认。仓库正在按 [迁移方案](docs/migration-plan.md) 从旧实现分块重写，目前只有仓库骨架、分层 lint 规则和 `shared` 层。

## 开发

```sh
npm install
npm run check
```

`npm run check` 依次运行类型检查、eslint、prettier 检查和测试。构建输出在 `lib/`，运行时数据（`knowledge/`、`run/` 等）默认放在 `.deps/`（不进版本库，可用 `FFPR_DEPS` 改写）。

### 游戏原始文件来源

游戏原始文件（`Data/Master/*.csv`、`Data/Message/*`、`Res/Map/...` 等）由同组织的导出工具 [`final-fantasy-pixel-remaster-export`](https://github.com/AutoGamePlaying/final-fantasy-pixel-remaster-export)（`ffpr-export`）从使用者自己的 Steam 安装目录导出：

```sh
ffpr-export build-db --keep-json
```

默认输出布局为 `<$AGP_HOME 或 ~/.agp>/final-fantasy-pixel-remaster-export/export/<ffN>/export/`（目录内包含 `manifest.json`、`Data/`、`Res/` 等）。如果已有导出目录在别处，可设置环境变量 `FFPR_GAME_EXPORT` 指向导出根目录（即 `<FFPR_GAME_EXPORT>/<ffN>/export/`）。首次读取某作原始文件前会核对 `manifest.json`。

## 在 Windows 上直接玩：`ffpr-agent.exe`

`ffpr-agent.exe` 是一个独立的窗口程序：AGP 框架（`agp-host`）作为库编进去，FFPR 游戏模块也在同一个程序里。双击就打开程序窗口，不需要 Node、PowerShell 脚本、浏览器或单独的 `agp.exe`，也不会出现黑色的控制台窗口。

- **下载：** 在 GitHub Actions 的 CI 运行里下载产物 `ffpr-agent-windows-x64`。解压到下载文件夹以外的地方（比如桌面），再双击。
  - 从下载文件夹直接运行时，Windows 会把程序标成低权限，程序会弹框说明并退出。
- **选游戏：** 窗口左边列出像素复刻版的六作。
  - FF5 可以自动玩；
  - FF1–4、FF6 标着“暂不支持自动玩”，只能用「打开游戏」经 Steam 启动它们，自己玩。
  - 上次选的游戏会记住。
- **第一次点「开始自动玩」：** 程序会弹框要 DeepSeek 的 API key（输入时不显示）。key 只存在当前用户的环境变量里，以后不再问；左下角可以更换。
- **需要提前准备（FF5）：**
  - Steam 版 FF5 像素复刻版和桥插件（`bridge/`）；
  - 运行数据目录 `%USERPROFILE%\.agp\final-fantasy-pixel-remaster-agent\deps\`，也可以用环境变量 `FFPR_DEPS` 指定；
  - 游戏原始文件导出，见上一节。
  - 窗口顶部会逐项显示这些检查的结果；缺了哪项，「开始自动玩」就不能点，鼠标停在上面能看到原因。
- **自动玩起来以后：**
  - 每一轮先打开游戏：没开就经 Steam 启动，等到标题画面，读 20 号存档。游戏窗口保持最小化，不抢前台。
  - 然后 AI（只用 `deepseek-flash`）为当前章写整章计划，计划先过结构校验和游戏数据关口；通过后，由执行器在真游戏里一站一站执行。
  - 一章做完自动进下一章，一直玩下去，直到通关、连续三轮没有推进，或者连续三轮出错。
- **窗口里能看到：**
  - 「实况」：模型调用、Token、用时和执行步数，以及工具调用表、最近动态；
  - 「计划与进度」：当前章的站点清单、通关进度、Steam 成就；
  - 「轮次」：这次启动以来每一轮的结果；
  - 「日志」：可以过滤、复制，可以只看进度或只看游戏模块的输出；
  - 左下角可以打开数据文件夹和运行日志文件夹。
- **出了问题：** 点左下角「收集日志」。程序把最近几轮的运行目录（含模块完整输出 `module.log`）、程序日志、FF5 的执行日志、当前章计划、进度和桥插件日志复制到数据文件夹下的 `diagnostics\<时间>\`，并打开这个文件夹。把它压缩后发给分析的人即可；里面不含 API key。
  - 实机执行时某一站失败或卡住，执行日志 `run-ff5.jsonl` 的那条记录会带上当时的游戏状态（画面、地图坐标、对话、战斗、队伍、金钱、背包、最近 30 次按键）。
- **停止：** 点「停止」，或者直接关窗口。程序会等当前这一轮安全结束再退出；等不及可以点「立即退出」。
- **命令行（排查问题用）：**
  - `ffpr-agent.exe --console`：不开窗口，进度打印在命令行里；
  - `ffpr-agent.exe --dry-run`：只检查配置和游戏模块，不调用模型。

## 作为 AGP 游戏包运行

`pack/` 目录按 [AGP 统一目录与游戏包规范](https://github.com/AutoGamePlaying/agp/blob/main/docs/packs.md) 提供本仓库的游戏包定义（包 id 为 `final-fantasy-pixel-remaster-agent`），部署时原样复制到 `~/.agp/final-fantasy-pixel-remaster-agent/`（Windows 为 `%USERPROFILE%\.agp\final-fantasy-pixel-remaster-agent\`）。

这一版游戏包通过仓库源码直接启动外部模块（`node src/host/cli/agp-module.ts`），运行前需要准备：

- 本仓库的本地检出，并安装 Node.js 24 及以上版本（`node` 在 `PATH` 中可用）；
- 环境变量 `FFPR_REPO`：指向本仓库检出目录；
- 环境变量 `FFPR_DEPS`：指向 FFPR 运行数据目录（结构同仓库的 `.deps/`）；
- 游戏原始文件导出：用 `ffpr-export build-db --keep-json` 生成到 `<$AGP_HOME 或 ~/.agp>/final-fantasy-pixel-remaster-export/export/<ffN>/export/`，或通过可选环境变量 `FFPR_GAME_EXPORT` 指定已有导出根目录。

目前只提供 FF5 第 1 章规划这一个预设（`ff5-ch1-plan`，只开放 `data`、`plan`、`status` 三类工具，只规划，不操作游戏）；模型在运行 AGP 时选择：

```sh
agp packs check final-fantasy-pixel-remaster-agent
agp run final-fantasy-pixel-remaster-agent/ff5-ch1-plan --model <模型>
```

## 许可证和声明

代码以 [MIT 许可证](LICENSE) 发布。

- 本项目是非官方的个人研究项目，与 SQUARE ENIX 没有任何关系；FINAL FANTASY 是 SQUARE ENIX 的注册商标。
- 仓库里不含任何游戏文件、程序集、素材、文字或攻略原文；游戏原始文件由使用者用 `ffpr-export` 从自己的安装目录导出，其余运行数据放在 `.deps/`，都不进版本库。
- 使用者需要自己拥有正版游戏。
