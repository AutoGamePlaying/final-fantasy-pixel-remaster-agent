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

## 作为 AGP 游戏包运行

`pack/` 目录按 [AGP 统一目录与游戏包规范](https://github.com/AutoGamePlaying/agp/blob/main/docs/packs.md) 提供本仓库的游戏包定义（包 id 为 `final-fantasy-pixel-remaster-agent`），部署时原样复制到 `~/.agp/final-fantasy-pixel-remaster-agent/`（Windows 为 `%USERPROFILE%\.agp\final-fantasy-pixel-remaster-agent\`）。

这一版游戏包通过仓库源码直接启动外部模块（`node src/host/cli/agp-module.ts`），运行前需要准备：

- 本仓库的本地检出，并安装 Node.js 24 及以上版本（`node` 在 `PATH` 中可用）；
- 环境变量 `FFPR_REPO`：指向本仓库检出目录；
- 环境变量 `FFPR_DEPS`：指向 FFPR 运行数据目录（结构同仓库的 `.deps/`）；
- 游戏原始文件导出：用 `ffpr-export build-db --keep-json` 生成到 `<$AGP_HOME 或 ~/.agp>/final-fantasy-pixel-remaster-export/export/<ffN>/export/`，或通过可选环境变量 `FFPR_GAME_EXPORT` 指定已有导出根目录。

目前只提供 FF5 第 1 章规划这一个预设（`ff5-ch1-plan`，只开放 `data`、`plan`、`status` 三类工具，离线预跑不操作游戏）；模型在运行 AGP 时选择：

```sh
agp packs check final-fantasy-pixel-remaster-agent
agp run final-fantasy-pixel-remaster-agent/ff5-ch1-plan --model <模型>
```

## 许可证和声明

代码以 [MIT 许可证](LICENSE) 发布。

- 本项目是非官方的个人研究项目，与 SQUARE ENIX 没有任何关系；FINAL FANTASY 是 SQUARE ENIX 的注册商标。
- 仓库里不含任何游戏文件、程序集、素材、文字或攻略原文；游戏原始文件由使用者用 `ffpr-export` 从自己的安装目录导出，其余运行数据放在 `.deps/`，都不进版本库。
- 使用者需要自己拥有正版游戏。
