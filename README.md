# javq · Windows 还原队列

[![CI](https://github.com/M1andy/javq/actions/workflows/ci.yml/badge.svg)](https://github.com/M1andy/javq/actions/workflows/ci.yml)
[![MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

javq 是用 Rust 编写的 Windows 命令行工具。它递归扫描视频目录，把任务保存在 SQLite 队列里，逐个调用 jasna，并在终端展示进度、失败重试和断点状态。

## 安装与升级

从 [Releases](https://github.com/M1andy/javq/releases) 下载 `javq-windows-x86_64.zip` 并解压。发布包附有 SHA-256 校验清单。未发布版本可在 [Actions](https://github.com/M1andy/javq/actions/workflows/ci.yml) 中下载通过检查的构建产物。

运行时需要 `javq.exe` 和自行安装的 jasna。升级前先停止旧 worker，把新程序放入原队列目录，保留 `config.json`、`queue.db`、`logs` 和所有断点目录。首次访问旧库时自动补齐进度、调度顺序和自定义输出路径相关字段与索引，原任务 ID 和默认处理顺序保持不变。

## 首次运行

**先在 PowerShell 中切换到队列目录。** 配置、数据库、日志和相对路径都以当前工作目录为准。计划任务也要把“起始于”设为该目录，以免创建空队列。

运行 `.\javq.exe config` 生成或检查配置。在 `config.json` 中填写 `jasna.exe` 和 `scan.input_root` 后，运行 `.\javq.exe doctor` 检查目录、程序版本和 GPU。下表用 `javq` 简写 `.\javq.exe`。

| 命令 | 作用 |
|---|---|
| javq scan | 递归入队，跳过已有产物与断点目录 |
| javq run | 先扫描再按队列顺序处理，默认按 ID 排列，交互终端自动显示面板 |
| javq run --dry-run --no-scan | 只预览首个待处理任务，不启动 jasna |
| javq run --max 1 --fail-fast | 限制处理次数，首次失败后停止 |
| javq stop | 当前任务完成后停止 |
| javq stop --now | 立即请求保存断点并退出 |
| javq list --status pending --limit 30 | 筛选状态或限制行数，支持 pending、running、done、failed、skipped |
| javq skip --id 1 | 跳过待处理或失败任务 |
| javq retry --id 1 或 javq retry --all | 重置失败和跳过的任务，保留已记录的输出路径 |
| javq log --id 1 --tail 40 | 查看清理控制字符后的日志尾部 |
| javq pack [--out ZIP] [--force] | 只导出程序、本文档和 MIT 许可证 |

## 交互式队列

`javq run` 在交互终端打开工作台。首行的全库进度按（完成 + 最终失败 + 跳过）÷ 全部任务计算。文件进度到 100% 时仍可能在收尾，子进程成功退出并写入数据库后才算完成。预计时间依赖已用时间、进度和历史速度，依据不足时显示“估算中”。

![交互式运行页，命令的输入路径已选中](docs/dashboard/wide.png)

| 位置 | 按键与操作 |
|---|---|
| 总览 | `j/k` 上下移动，`h/l` 横向切换状态，方向键等效。单步移动可首尾循环。`Tab`、`Shift+Tab` 依次遍历。`Enter` 打开队列、列表、操作命令或日志，`Esc` 返回。当前文件、文件处理进度和输入输出路径直接查看 |
| 全库 | `1` 待处理、`2` 运行、`3` 完成、`4` 失败、`5` 跳过，包含历史记录 |
| 本次 | 底部四栏按 `Enter` 打开。本次待处理按实际调度顺序预览，受剩余处理次数限制。完成、失败、跳过只收录本次提交的结果 |
| 列表和详情 | 上方列表占内容区 60%，下方选中任务占 40%。窗口不足 9 行时只显示列表。`z` 展开或收起完整详情，`d/D` 查看当前运行任务的路径与命令，`Tab` 切换字段 |
| 导航 | `j/k` 循环选择，`PageUp/PageDown` 翻页，`gg` 或 `Home` 到顶部，`G` 或 `End` 到底部。列表中也可按 `Ctrl+D` 翻到下一页，`Ctrl+U` 或 `Ctrl+P` 翻到上一页 |
| 多选 | 待处理、完成、失败、跳过列表均可按 `v` 勾选或取消当前项。带 `*` 的任务已选中，移动光标、翻页、搜索和查看详情会保留选择。`Esc` 清空选择，再按返回。切换列表时清空选择 |
| 待处理和完成列表 | `/` 向下搜索，`\` 向上搜索，输入后按 `Enter`。在当前范围内按任务编号、输入路径和已记录的输出路径跨页循环查找。`n` 同向查找，`N` 反向查找 |
| 待处理调序 | `Enter` 进入调序，`j/k` 或上下键逐项移动，翻页和首尾快捷键同上。未勾选时移动光标所在项。多选时先按队列原顺序向移动方向靠拢，再整体移动，到边界停止。每步立即保存，`Enter` 确认并清空勾选，`Esc` 退出并保留勾选。重启后沿用新顺序。`i` 也可查看完整详情 |
| 待处理输出路径 | `e` 编辑完整文件路径，左右键移动，`Home/End` 到首尾，`Ctrl+U` 清空，`Enter` 保存，`Esc` 取消。使用已有目录下的绝对路径，文件名需包含扩展名。目标文件已存在时跳过，修改路径不会迁移原有断点 |
| 路径 | `y` 复制，`o` 在资源管理器定位。全库待处理操作输入路径，本次待处理操作核验后的预计输出路径。文件不存在时可打开父目录 |
| 命令 | `Enter` 打开完整命令，长行自动换行。`h/l` 循环选择参数，`j/k` 逐行浏览，`y` 复制原参数，连续按 `yy` 复制整条命令 |
| Jasna 实时进度 | 按视频标注番号，同一阶段连续刷新只保留最新一行。LTX speed test 四个阶段共用一行，测速不计入文件进度。切换视频后仍可向上回看，`G` 恢复跟随，`h/l` 横向查看长行 |
| 失败日志 | `L` 打开失败任务对应尝试的磁盘日志，保留每次更新。长行按窗口宽度自动换行，`j/k` 上下滚动，`G` 到末尾。无法唯一定位时可用 `javq log --id N` 查看可能包含其他尝试的日志尾部 |
| 队列操作 | `s` 跳过待处理项，`u` 将完成、失败或跳过项重新入队并重置次数，保留输出路径、断点和日志。已有输出不会覆盖，处理时会自动跳过。勾选后整批提交，任一任务状态变化会取消整批操作。确认框至少需要 26 列 × 8 行。默认取消，`h/l` 选择，`Enter` 提交，`Esc` 或 `q/Q` 只取消 |
| 运行控制 | `?` 或 `F1` 打开或关闭帮助，`r/R` 刷新。运行期间仅在总览按 `Ctrl+C` 请求中断，再按一次强制停止。停止退出码为 130，中断时回退本次尝试次数。如需做完当前任务后停止，在另一个终端进入同一队列目录运行 `javq stop` |

自然结束、队列为空或达到停止条件后，工作台释放 worker 锁并留在完成页。`q` 退出。重新入队后不会自动启动。自然结束且还有待处理项和剩余次数时，可按 `c` 确认继续，沿用本次记录和参数，不重复扫描。达到 `--max` 或触发 `--fail-fast` 后须另行运行 `javq run`。其他 worker 已接管时，旧页面只读。

重定向输入或输出、非交互终端及界面初始化失败时使用纯文本，处理结束即退出。`--dry-run` 仅预览，不等待按键。设置 `NO_COLOR` 可关闭配色。原 `status` 命令及 `--watch`、`--json` 已移除。

更多脱敏示例见 [80×24 失败详情](docs/dashboard/narrow.png)、[单色焦点](docs/dashboard/mono.png) 和 [完成页](docs/dashboard/finished.png)。

默认每个任务最多尝试 3 次。非零退出后自动重试。已有输出会跳过，若同时存在断点，请先人工核对输出完整性。修改 jasna 参数或更新外部程序可能让断点失效。

## 开发与发布

从源码构建需要 Windows、Rust 1.89+ 和 MSVC C++ 工具链。在 javq 源码目录运行 `cargo build --locked --release` 和 `cargo test --locked --release`。生成的程序位于 `target\release\javq.exe`。

分支推送和 PR 会自动构建并测试。推送新标签后，CI 通过即发布 ZIP、SHA-256 校验清单和自动生成的发布说明。详见[贡献指南](CONTRIBUTING.md)和[安全报告指南](SECURITY.md)。

本项目采用 [MIT 许可证](LICENSE)。
