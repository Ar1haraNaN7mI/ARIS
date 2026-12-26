# ARIS

<img align="right" src="docs/assets/aris-repository.png" alt="戴耳机的卡通角色" width="96" />

<img src="docs/assets/aris-emblem.svg" alt="ARIS" width="80" />

面向研究、写作、数据分析、运营、编程和浏览器工作的多智能体 Harness。Rust 运行时、终端 CLI、React 工作台与 Windows 原生窗口共用一套任务和会话状态。

## 基准实测

2026-12-08，使用 ARIS CLI [`ed080ca`](https://github.com/Ar1haraNaN7mI/ARIS/commit/ed080ca8fcc9068150b014921f03613596f3bb9f) 通过 KEI API 调用 `gpt-6.2-sol`。以下三项各固定抽取 32 题，每题在独立会话中作答一次，失败计入分母。

| 基准 | 测什么 | 本次成绩 |
| --- | --- | --- |
| [IFEval](docs/benchmarks/ifeval.json) | 同时遵守一条提示中的多项指令 | 整题满足 **27/32（84.38%）**，逐条满足 **43/51（84.31%）** |
| [CRUXEval-O](docs/benchmarks/cruxeval-o.json) | 根据 Python 函数和输入预测输出 | 单次作答 **32/32（100%）**，题库共 800 题 |
| [BFCL V4 · simple_python](docs/benchmarks/bfcl-scores.json) | 选择函数并填写参数 | 首步通过官方参数检查 **29/32（90.63%）**，同时正常结束 CLI 的有 **17/32（53.13%）** |

BFCL 的两项成绩相差 12 题。这些题首步已调对函数，ARIS 在收到模拟工具回执后继续调用工具，直到用完本次设定的两步预算。[评测设置与复现命令](docs/benchmarks/README.md)

**Omnionix AgentBench · MCP 工具选择与恢复。** 2026-12-09，ARIS `35c4094` 通过 KEI 调用 `gpt-6.2-sol`，原九题仍只通过第 53 例，加权均分从 **0.5750 降到 0.5709**。模型请求从 **109 降到 93**，总耗时从 **408.55 秒降到 388.96 秒**，服务调用从 **63 增到 82**。其中 17 次增量来自文件读取和目录操作。九题均交付有效结果文件。[逐题对比与复现](docs/benchmarks/omnionix-mcp-batch.md) · [九份原始结果](docs/benchmarks/omnionix-mcp-batch-files.zip)

第 31 例的 7 项议题操作由 7 个派发回合合并为 1 个，服务仍按输入顺序执行，每项都有成功回执。整题从 67.17 秒降到 27.76 秒，官方仍按工具名序列扣 0.15 分。库存授权和跨服务通知两条真实补参流程均只保存一次，**等待期间模型、远端服务、本地工具调用均为 0**，补参后在原任务完成。[逐项回执](docs/benchmarks/omnionix-mcp-batch-comparison.json) · [补参账本与计时](docs/benchmarks/mcp-batch-acceptance.json)

社区成绩 `138430f68256e89f` 已通过上游工具本地校验。截至 2026-12-09，官方 PR #6 已提交，等待维护者处理。[官方 PR #6](https://github.com/OmnionixAI/AgentBench/pull/6) · [官方评分汇总](docs/benchmarks/omnionix-mcp-batch-summary.json) · [上一轮复测](docs/benchmarks/omnionix-mcp-wait.md)

## 工作方式

- **自由组队**：1–32 个智能体；角色、任务、固定模型档案、依赖与交付文件均可编辑，每波最多 8 个并行。
- **管理员与子智能体**。空白会话由管理员接收。它可以直接回答、调用 `create_sub_agents` 创建并分派子智能体，或用 `dispatch_sub_agents` 派给已有成员。每个子智能体都有固定模型、独立会话和可查询的任务与运行记录。两份独立交付可以并行完成，需要合写一份报告时再安排汇总。
- **对话工作台**。管理员和每个子智能体在顶部各占一行，在右侧工作树各占一列。点击创建结果中的名字或泳道列头，可以查看该智能体的对话、交付并单独追问。跨列连线显示分工、交接与依赖。任务的开始、结束和工作区快照收在「团队记录」。
- **模板**：内置调研、竞品、内容、数据、运营、工程实现、审查、文档、网页自动化和故障排查 10 类。可以修改、另存、自建和删除个人模板。
- **模型隔离**：每次运行固定客户端与提示词副本。不同智能体可分别使用 DeepSeek、Grok、Gemini、GPT/Codex、GLM、Kimi 家族的模型；真实可用范围由 KEI 账户决定。
- **自动衔接**：独立会话共用工作区文件，后续阶段收到依赖结果后自动继续，无需手动切换执行者。命令行仍提供显式交接与下游重跑能力。
- **真实回滚**：声明的交付文件在运行前后保存快照。恢复前先保存撤销快照，不修改用户 Git index 或 HEAD。
- **独立浏览器**：每个智能体独立 Playwright context、页面、Cookie 和页面鼠标。支持截图、导航、点击、输入、按键、滚动和拖拽。
- **网页获取**：`web_crawl` 集成 Scrapling，返回带来源 URL、时间和 HTTP 状态的 Markdown；支持静态抓取与显式动态渲染。

没有开屏动画或桌宠。原有 Windows UIA/OCR/桌面指针实现已经移除。浏览器鼠标是页面级控制，不是多个物理系统光标；原生桌面应用自动化不在当前驱动范围内。

## 安装

完整安装需要 Rust stable、Python 3.11+、Node.js 22.12+ 和 npm。剪辑视频还需要 FFmpeg 与 ffprobe。

```powershell
python scripts/install_aris.py
aris web
# Windows 原生窗口
aris app
```

安装器将 CLI、桌面程序、网页、内置技能和工具运行时安装至 `~/.cargo`，可从任意工作目录使用。`--debug` 使用开发构建。`--skip-tool-runtimes` 保留程序、网页和技能，跳过浏览器、Scrapling 和媒体依赖。动态抓取需要额外的浏览器依赖。[Scrapling 适配器](integrations/scrapling/README.md)

开发运行：

```powershell
cd web
npm ci
npm run build
cd ..
cargo run -p aris-cli -- web --no-open
```

## 连接 KEI API

在工作台右上角打开「KEI API」，点击「从 KEIAPI 一键导入」，在 KEI 授权页选择模型和 Key。确认后返回 ARIS，导入的模型可用于普通聊天、自动分工和固定角色。

在同一次 ARIS 运行期间，离开设置页或切换项目后，工作区会继续跟踪这次导入。等待期间只向本机查询授权进度。需要重新打开授权页、取消等待或重新开始时，回到发起导入的项目打开「KEI API」。链接有效期为 10 分钟，重开同一授权页不会延长有效期。取消后旧链接失效，已经开始交换授权码时请等待导入结果。

重复导入同一模型会更新原导入档案的凭据和协议能力，保留自定义名称和推理参数。与原档案绑定相同的自动家族别名会同步更新，独立绑定的别名保留原设置。选择模型时，相同配置的自动别名和固定档案只展示一次。授权进度按项目区分，已保存的 KEI 连接和模型档案由同一本机 ARIS 配置下的项目共享。

导入完成、修改档案或更换网关 Key 后，已打开项目里的普通聊天和团队从下一轮使用新配置，正在执行的请求沿用原配置。单独绑定 Key 的档案仍使用各自的 Key。固定模型的档案被移除时，聊天保留模型名并提示未就绪。恢复原档案或重新选择模型即可继续。同一工作台的窗口会互相通知配置变动，回到窗口时也会刷新。若保存时检测到旧版本，设置页会读取新配置并保留本地编辑，核对后可再次保存。

「KEI API」按档案显示本机解析到的模型 ID、协议和密钥来源。「本地就绪」表示本机已具备发送请求所需的配置。检查不调用网关，模型权限、余额和上游可用性以实际请求回执为准。普通模型选择器只列出就绪档案。自建模板固定的档案缺少 Key 或已被移除时，ARIS 会保留原任务和角色分工，打开团队编辑器让你修复连接或指定替代模型。内置模板可以按已有模型自动分配。

## 项目与多轮对话

桌面端和 `aris web` 共用左侧项目栏。点「新建项目」选择父目录并填写名称。已有项目用「打开文件夹」，Windows 可直接在系统窗口选择，其他平台可点键盘图标输入完整路径。每个项目对应一个本地目录，同名项目会显示各自的父目录。

展开项目后，点击右侧的写字图标新建会话，发送首条消息后保存。点击历史标题继续对话。叠层图标代表协作会话，气泡代表独立聊天。协作会话展开后还可以点某位智能体，继续与它单独讨论。切换项目时原有任务保留原工作目录，草稿按项目和会话分别保存。搜索框可以跨项目查找会话标题。

`aris project create` 创建目录，也可以登记已有的工作目录。用 `aris project list` 查找路径，或运行 `aris project open 论文比较` 进入交互界面。关闭后再打开会接上该项目最近的普通对话。

```powershell
aris project create 论文比较
aris -C 论文比较 chat "比较这两篇论文的实验设计"
aris -C 论文比较 chat "把刚才提到的对照组整理成表"
aris -C 论文比较 chat --new "另起一份阅读清单"
aris -C 论文比较 session list
```

`aris chat --session <ID> "补充问题"` 可以指定历史对话，也可以用唯一的 ID 前缀或标题。在交互界面里，`/new` 开新对话，`/resume` 查看本项目的对话和标题。用 `aris session list --all-projects` 找回旧版未记录项目目录的普通对话，在目标项目用完整 ID 续聊即可归入该项目。

多智能体任务用 `aris team admin "比较两篇论文"` 让管理员分工。下一轮运行 `aris team admin --last "用刚才两位审读人的结论列出对照组"`，会沿用本项目最近交谈的团队、角色和模型。也可用 `--id <团队ID>` 指定团队。

### 整理项目会话

点击会话旁的「…」或右键会话标题，就能重命名、置顶和归档。置顶只在所在项目生效。归档会保留原对话、草稿、角色和置顶状态，正在执行的会话要等本轮结束后再归档。点击项目标题旁的归档图标可查看和恢复。命令行用 `aris project history --all` 查看协作会话和独立聊天，加 `--json` 可读取完整的会话 ID 和状态。

### 项目长期记忆

点击当前项目旁的书本图标，或打开「设置 → 项目记忆」。在面板中可以添加、搜索、修订和删除记忆。例如，把「品牌主色」保存为「天青色」，再在这个项目新开一段会话，让设计智能体按品牌主色配图。也可以在独立聊天、主会话或子智能体泳道中发送 `记住：品牌主色 | 天青色`。

同一目录的会话、管理员、子智能体和复盘共享项目记忆。ARIS 在每轮开始时读取最新记录，优先带入近期及相关内容。智能体可以用 `project_memory_search` 查询其他记录，用 `project_memory_save` 保存已确认的长期约定。手动维护的条目由用户修改。并发编辑发生冲突时，面板保留草稿供对照。归档会话不影响项目记忆，删除记忆也会保留原有对话中的文字。

展开回答下方的「项目记忆」，可以核对普通聊天、Admin、子智能体和最终聊天稿在回答时拿到的记忆。打开「版本历史」查看当时的标题、正文和后续改动。每条来源按会话、轮次和回答分别记录，切换交付文件时不会套用聊天稿的引用。

| 标记 | 依据 |
| --- | --- |
| 系统提供 | ARIS 为本轮提供了这条记忆。较长的上下文可能分成多页。 |
| 检索命中 | 这条记忆出现在本轮已成功返回的主动检索结果里。 |
| 明确引用 | 回答正文出现了形如「【记忆：品牌主色】」的标记，且标题在本轮能唯一对应一个版本。 |

例如，同一轮先收到 v2，后又检索到标题相同的 v3，面板会列出两个版本，单凭标题不判定明确引用。标记反映可核对的提供、检索与引用记录。智能体是否完整阅读了每一条、它对结论的实际影响，需要结合回答判断。

追溯记录只保存标识、版本时间和状态。展开面板时才从当前项目读取对应原文，后续编辑不会改写历史依据。删除后面板隐藏原文，永久清除后显示原版本不可用。既有聊天和工具记录仍会保留。下一轮会重新读取项目记忆，旧检索结果不会作为新一轮的工具证据重放。升级前的回答不补推来源。

#### 从协作决定追到最终稿

展开一条项目记忆，点击「关系图」。例如，要查「按签约日统计」这个口径是怎么定的，先选记忆版本，再沿图查看来源和接收会话。

1. 在来源节点点「查看协作原文」，回到双方确认的提案或协作交付。回滚过的版本会分别标出回滚人和原文来源。
2. 点击接收者，查看当时的回答、正在执行的任务或留存的最终聊天稿。可按会话、智能体、指派模型搜索，或只看「明确引用」。同名角色按所在团队和实际会话分开列出。
3. 展开「本轮模型回执」核对整轮请求。符合条件的记录可以点「查看 KEI 日志」。回执属于整轮请求，记忆引用属于具体回答。

图中每次只展示一个版本。即使回滚前后正文相同，各版本的接收记录仍然独立。点击「查看本版与历史」可返回选中的版本进行对比或回滚。也可以从项目时间线打开旧版关系图，查看删除前的记录。切换版本和筛选都使用本次读取的本地数据，刷新关系图可查看新记录。

#### 查看记忆的影响范围

在记忆详情、编辑、删除确认或版本历史里展开「影响范围」。默认查看当前版本或选中的历史版本。切到「全部版本」，可以按会话名、智能体、模型和记录类型查找。比如从「品牌主色」的 v2 切到「明确引用」，点「查看回答」定位到当时的消息，读完点「回到最新」。同一回答收到过两个版本时，面板按一条回答计数，各版本分别标注提供、检索和引用记录。

「本机执行中」列出当前 ARIS 实例里已经收到这条记忆的活跃任务。点刷新可重新查看，完成或取消后实时标记会清除。修改记忆不会打断正在执行的请求。团队已留存的最终聊天稿支持就地展开原文，即使来源会话已归档或原消息已精简。若团队已换稿，刷新后查看新的留存记录。已编辑的草稿在查看时保留，保存或取消编辑后可跳转会话。

查询按项目目录和记忆版本匹配，读取本地记录，不发起模型请求。归档会话、留存的最终聊天稿和仍保留的回答有据可查。早期没有记录的回答、已移除的消息与文件正文不推断引用关系。独立启动的命令行可查看已落盘的记录，运行中状态只在持有该轮任务的 ARIS 实例中可见。

```powershell
aris -C 论文比较 memory impact <完整记忆ID>
aris -C 论文比较 memory impact <完整记忆ID> --version 2 --cited --json
```

命令行可直接管理当前目录的记忆，无需配置模型。

```powershell
aris -C 论文比较 memory save "比较口径" "先列实验设计，再对照样本、指标和局限。"
aris -C 论文比较 memory list "比较口径" --json
aris -C 论文比较 memory save "比较口径" "增加对照组与盲法。" --id <完整记忆ID>
aris -C 论文比较 memory review
aris -C 论文比较 memory dismiss <整理事项ID>
aris -C 论文比较 memory delete <完整记忆ID>
```

ARIS 按项目真实路径在本机数据目录的 `project-memory` 下分别保存记忆、工具经验与复盘规则。同名文件夹各有自己的记录，移动或改名后的目录会视为新项目。旧版全局学习记录保留在原处，不会自动导入各项目。记忆偏好开关适用于本机所有项目，关闭自动生成后仍可在面板中手动维护。清空学习记录会保留项目记忆条目。

#### 版本历史与时间线

在「项目记忆」中展开一条记忆，点击「版本历史」查看创建记录和每次修改。面板顶部的「时间线」汇集整个项目的记录。两处都可以按历史标题、正文、会话名或智能体搜索。展开一版可查看保存时间、作者和来源。「打开来源会话」会定位到对应对话和仍在的角色。归档的会话可先从项目栏恢复。

每次写入记录当时的会话和角色信息。智能体保存时还会记录该轮配置的模型名。用户直接发给角色的「记住」指令会标注收件角色，作者仍为用户。面板和命令行的手动操作分别标明入口。升级前的记忆以最早可查的旧版快照作为 v1，保留当时的更新时间，早期修改和创建来源无法补录。

在两位智能体的协作通道里，找到「双方已确认」的结论或已交付的 co-work 结果，点击「存为项目记忆」。核对原文、附带的数据和标题后点「确认保存」。这条记忆由你维护。打开版本历史或时间线，按参与者或通道主题搜索，展开记录并点击「查看协作原文」，即可回到当时的提案或交付消息。归档会话需先在项目侧栏恢复。

参与协作的智能体可在开启记忆写入时，使用 `project_memory_save` 引用值得长期保留的成果。传入标题、`tunnel_id` 和已确认提案或 `cowork_result` 的 `message_id`，将 `content` 置为空字符串。ARIS 会核对双方会话和确认或接单记录，从当前项目直接复制原文和完整数据。重复提交相同标题、内容和来源会返回原记录。普通对话、待确认提案和邀请不会随通道关闭自动写入。

展开一个版本时，默认与上次保存的内容对比。多处改动会分开标亮，大幅改写时保留两版全文。下拉框可选更早的版本。从搜索结果打开旧版，也能点「与当前版本对比」，核对标题和正文。比如记忆从「退款周期」改名为「结算周期」，按旧名找到 v2 后，可直接对照当前的 v5。

点击「回滚到 v2」会恢复该版标题和正文，新增 v6。原来的 v5 仍可恢复。即使连续回滚，详情也会沿着版本记录找到原文来源。回滚后的内容由用户维护，智能体无权覆盖。另一会话刚更新过同一条记忆，或要恢复的标题已被占用时，ARIS 会提示先处理冲突。Reviewer 的合并和提醒单独记录，不改变版本号。

删除会让记忆退出自动引用与智能体检索。打开时间线，选择删除前的版本即可恢复。只对已删除的记忆提供「永久清除」，确认后会移除这条记忆的全部版本，聊天记录和已交付的文件会保留。

```powershell
aris -C 论文比较 memory timeline
aris -C 论文比较 memory history <完整记忆ID> --json
aris -C 论文比较 memory rollback <完整记忆ID> 2
aris -C 论文比较 memory purge <已删除记忆ID> --yes
```

#### 任务结束后的自动整理

开启记忆读取和自动生成、允许写入时，Reviewer 在普通聊天、独立任务和团队任务收尾时整理当前项目的记忆。复盘面板显示本次检查后的合并数和待确认数，点击「查看项目记忆」即可对照原文。

| 发现 | 后续处理 |
| --- | --- |
| 智能体重复记录同一事实 | 多条记录合并为一条供后续对话使用。优先保留用户设置，其次保留较新的智能体记录。原文可在「已合并」中查看，搜旧标题也能找到保留的条目。 |
| 两条用户记忆重复，或含义接近但细节未核实 | 放入「待确认」，保留每条原文。手动确认已有的智能体记录后，该条也归用户所有。 |
| 已过明确截止日，或有新约定明确取代旧约定 | 标出可能过期的记录并说明依据。记录创建时间早本身不会触发过期。 |
| 同一适用范围出现互相矛盾的说法 | 在两条记录旁展示对方原文。存在冲突或过期提示的智能体记录暂停自动带入，主动检索时附带提示。用户记录保持可用并标明待确认。 |

整理只更新独立索引，所有原文都保留。选择「撤销合并」或「忽略提醒」后，同一版本的这组记录会保留你的选择。编辑或删除任一关联条目后，原判断立即失效，复盘期间的旧建议也会被丢弃。

本地规则每轮检查全部记录。语义检查复用同一次复盘请求，每轮最多选取 12 条完整记忆，优先检查近期和相关内容，并轮换较早的记录。模型不可用时仍执行本地检查。命令行的 `memory list` 可查看全部原始记录，`memory review --json` 提供整理结果和事项 ID。

## 下载技能与插件

在工作台打开 **设置 → 插件与 Skills**，选择技能或插件。精选条目可以一键安装，也可以粘贴公开 GitHub 仓库或子目录链接、HTTPS ZIP/TGZ 包地址，或输入本机包目录。安装完成后能看到运行时登记的工具、附带技能和启用状态。在同一工作台继续发任务即可使用。

技能采用 Agent Skills 的 `SKILL.md` 目录结构，可附带参考材料。ARIS 可读取 Claude、Codex 和 Gemini 扩展中可移植的技能包，原生插件可用 Rhai 导出带参数定义的可执行工具。需要额外宿主组件的包会在安装时列出未支持的组件。所有具备工具调用能力的模型共享已启用扩展，运行时依据任务描述、技能适用场景和插件标签推荐相关能力。点击泳道中的技能或插件图标，可以查看该次调用的名称、参数和结果。

```powershell
aris skill install https://github.com/anthropics/skills/tree/main/skills/brand-guidelines
aris plugin install https://github.com/Ar1haraNaN7mI/ARIS/tree/main/examples/extensions/campaign-metrics
aris plugin install https://github.com/MicrosoftDocs/mcp
```

例如，安装「投放指标」后，可以给智能体同一周期的花费、线索数、成交人数和收入，让它核算 CPL、CPA 与 ROAS。命令行支持 `--ref <commit>` 固定 GitHub 安装版本。[投放指标的清单、工具和技能](examples/extensions/campaign-metrics)

Microsoft Docs 插件提供官方文档检索。ARIS 读取包内的 `.mcp.json` 或清单中的 `mcpServers`，向公开的 HTTPS Streamable HTTP 服务查询可用工具，将名称和参数定义保存到插件目录。重启后可以直接查看工具，实际调用时需要联网。Gemini 扩展使用 `httpUrl` 声明同一类服务。需要本地启动进程、OAuth、自定义鉴权头或宿主 hooks 的包，会在安装结果中指出具体组件。[Microsoft Docs 插件清单](https://github.com/MicrosoftDocs/mcp)

### 连接本地 MCP 服务

在一个 Git 仓库中，安装好 Git 和 uv 后，可以用下列命令接入官方 Git MCP 服务。`aris mcp tools` 会实际连接服务并列出发现的工具。

```powershell
aris mcp add git -- uvx --from mcp-server-git==2026.12.5 mcp-server-git --repository (Resolve-Path .).Path
aris mcp tools
```

重启工作台或开始下一次 CLI 运行后，可以让智能体查找某次提交并解释改动。使用精简工具清单的模型可以按名称或关键词查找后续操作。右侧泳道用不同图标显示查找和调用，点击节点可查看参数和回执。启动配置保存在用户配置目录的 `mcp.toml`，服务以该目录为工作目录。`aris mcp remove git` 可移除该连接。

处理清单时，智能体会优先选用服务提供的批量接口。对于参数齐全、彼此独立的单项操作，智能体可以在一次模型请求中通过 `mcp_batch` 提交整组。ARIS 按清单顺序执行，每项都保留目标、实参和服务回执。遇到错误即停，模型能看到已执行的结果和剩余清单。依赖上一项返回值的操作等回执到达后再派发。

在 Git MCP 实测中，KEI 的 `gpt-6.2-sol` 先用 `git_log` 找到指定提交，再用 `git_show` 读出 `station.toml` 的改动。验收脚本用本地 Git 独立核对了提交 ID、文件名和修改前后的值。[验收记录](docs/benchmarks/mcp-git-acceptance.json) · [Git MCP 服务版本](https://pypi.org/project/mcp-server-git/2026.12.5/)

要把本地文件列为验收条件，执行 `aris exec --require-file status.json "任务说明"`，多个路径可重复传入。ARIS 从工作区读回文件并检查 JSON，外部服务缺参时可先交阶段报告。工作台会在等待的对话里显示具体问题。CLI 会打印会话 ID，用 `aris exec-resume <会话ID> "补充信息"` 继续。恢复后会沿用原任务的交付要求。

## KEI 模型导入

在设置中点击 **从 KEIAPI 一键导入**：

1. 跳转 KEI 登录，登录后继续原导入请求。
2. 选择要导入的模型家族。
3. 选择已有 API Key 或在同页新建，再确认该 Key 实际可访问的精确模型。
4. 浏览器返回本机 ARIS，模型档案与凭据保存成功后即可分配给智能体。

当前模型由 KEI 动态返回，不内置虚构模型 ID。导入需要 KEI 服务端同时部署 ARIS 导入接口。浏览器 URL 只含短时一次性授权码和 state；Key 通过 PKCE 校验后的服务端兑换返回，保存于本机 `~/.aris`，不写入项目文件或 URL。每次导入使用独立的凭据引用，后续导入不同 Key 不会替换已有档案的 Key。

也支持手动配置：

```powershell
$env:KEI_BASE_URL = "https://kei-code.com/v1"
$env:KEI_API_KEY = "你的 API Key"
aris models
```

在设置里为档案填写 KEI 返回的模型 ID。新建档案默认自动选协议，导入档案沿用 KEI 提供的协议。在「API 协议」里也可以手动选 Chat Completions 或 Responses。工具和图像能力由实际模型通道决定。

### 每轮模型回执

在普通聊天、Admin 或子智能体泳道中展开「模型回执」，可查看本轮每次请求的协议、线路、耗时、HTTP 状态、用量和编号。一次模型调用可能先尝试首选线路，再切换协议或使用备用线路。每次尝试单独记录，共用一个调用 ID。界面累计的是请求用时，工具执行和等待时间另计。

排查模型名时，按「指派模型 → 请求模型 → 回执模型」依次核对。前两项不同，先看有没有切换备用线路。后两项不同，点「查看 KEI 日志」核对转发记录。回执展示服务端报告的名称，无法单凭名称判断实际使用的模型权重。缺失的读数显示「未回传」，明确返回的 0 保留为 0。

只有经 HTTPS 直连 `kei-code.com` 且收到可核对的 `X-Oneapi-Request-Id` 时，ARIS 才提供 KEI 使用日志链接。点击后用当前账号权限查询该编号，时间范围覆盖请求前后各十分钟。其他网关可复制回执中的编号自行查询。上游编号优先取 `X-Upstream-Request-Id`，缺失时使用与 KEI 请求编号不同的 `X-Request-Id`。

```powershell
aris receipts --attempts
aris receipts --turn <轮次ID> --json
aris receipts --session <会话ID> --mismatched
```

这些命令只读当前项目的记录。`--attempts` 列出升级后由 ARIS 发起的 HTTP 尝试，包括失败、截断、超时和取消。`--turn` 和 `--mismatched` 自动开启逐次明细。后者只保留能确认名称有差异的记录。JSON 中的 `transport.assigned_model`、`usage.requested_model`、`usage.reported_model` 分别对应三项名称。兼容字段 `usage.model` 可能沿用请求名。

独立规划、复盘、优化和连接测试的请求只记在项目账本中。分叉会话保留对话，原来的回执和记忆引用记录归原会话。默认的 `aris receipts` 和 `aris cache-stats` 沿用已有用量记录，单独留存的失败尝试不会重复计入用量。升级前的记录按原字段展示。

### 上下文缓存与用量

继续同一个会话或泳道时，ARIS 会带上历史消息和工具结果。系统规则、角色说明和工具顺序保持稳定。每轮只发送匹配的技能名称和插件 ID，模型按需读取完整说明。检索到的记忆、用户偏好和验收命令保留原文。切换模型时，新模型可以接着读原对话和工具回执，并在自己的通道上积累缓存。新产生的模型专属推理数据只在原模型、原接口和原凭据下回放。

| 模型 | ARIS 的默认策略 |
| --- | --- |
| GPT / Codex | KEI 档案自动优先选 Responses。对支持开发者消息缓存的模型，稳定指令放在输入开头；GPT-6.2 及以后把本轮建议放在历史之后。会话使用固定路由键。显式选过 Chat 的档案可以在设置里改为自动。[OpenAI 缓存规则](https://developers.openai.com/api/docs/guides/prompt-caching) |
| Grok | 同一泳道复用会话路由键，与稳定的消息前缀配合。[Grok 缓存路由](https://docs.grok.com/developers/advanced-api-usage/prompt-caching/maximizing-cache-hits) |
| Gemini | 使用模型的隐式上下文缓存。共享文档和历史在前，变化的提问在后。生效的输入长度门槛取决于模型。[Gemini 缓存说明](https://ai.google.dev/gemini-api/docs/caching) |
| DeepSeek | 复用相同的历史前缀和对话边界，读取上游报告的命中与未命中 token。[DeepSeek 缓存规则](https://api-docs.deepseek.com/guides/kv_cache/) |
| GLM / Kimi | 沿用两家的自动前缀缓存，并从其兼容接口的用量回执读取命中数。[GLM 缓存说明](https://docs.z.ai/guides/capabilities/cache) · [Kimi 缓存说明](https://platform.kimi.ai/docs/guide/context-caching) |

在项目目录执行 `aris receipts --session <会话ID> --json` 可导出一条会话的原始用量和路由标识。

在工作区执行 `aris cache-stats` 可按模型和协议查看用量。用 `aris cache-stats --session <会话ID> --json` 检查单个会话。命中率按上游同时提供两项计数的请求计算，即缓存读取 token 总和除以对应输入 token 总和。输出会列出可计算的请求数，缺少读数时显示「未报告」。首次请求、前缀变化、缓存过期和 KEI 上游路由都会影响实际结果。

KEI 的 GPT 泳道还会在 `x-codex-turn-metadata` 中发送稳定的会话和线程标识，让 Codex RS 号池能识别连续请求。KEI 的渠道路由键和号池的会话标识承担不同职责。遇到某轮缓存突然降到零，可用模型回执提供的编号核查 KEI 账单和可访问的上游日志。比较版本时应同时记录全程命中率、续问命中率和每次续问未由缓存读取的 token 数。冷启动在短会话里占比尤其高。

`python scripts/benchmark_prompt_cache.py` 会离线校验固定台账和计分规则。设置环境变量 `KEI_API_KEY` 后，加 `--live --model gpt-6.2-sol --output cache.json` 会调用 KEI，在两个空白会话中各核对六笔订单。默认以全程输入 token 加权验收 90%，计入首轮、续问和后台复盘。每轮核对答案、落盘的模型复盘报告和对应的用量回执，并记录从答复结束到复盘完成的秒数。报告按前台与复盘分别列出缓存读取量和未命中量。使用 `--disable-learning --gate followups` 可单独验收前台续问。

### 模型等待与协作收尾

模型 HTTP 连接默认最多等待 30 秒，等待下一批响应字节默认 240 秒。持续输出的长回答可以继续生成。如果网关一直只发保活心跳，默认在 900 秒没有模型进展后退出。可用 `ARIS_LLM_READ_TIMEOUT_SECS` 和 `ARIS_LLM_PROGRESS_TIMEOUT_SECS` 分别调整这两种等待。`ARIS_PLAN_TIMEOUT_SECS` 和 `ARIS_ADMIN_TIMEOUT_SECS` 分别设置建队规划和管理员一轮派工的总秒数，默认分别为 300 和 600。

管理员完成派工后，ARIS 每 15 分钟在原会话自动续办仍在进行的工作，保留正在处理的模型请求、工具调用和协作泳道。可在项目配置文件的 `[agent]` 中调整 `admin_window_secs`，单位为秒。等待补充信息的任务会停在原处，收到答复后再继续。

角色用完步骤或工具额度时，调度器会核对本轮新增的成功操作回执。每位角色在一次派工中最多续额两次，主任务和临时协作共用次数。泳道会显示续办记录。重复执行相同操作、失败调用和保活心跳都不会增加可用额度。

## CLI 工作流

工作台的新对话可以直接输入目标。管理员先判断当前信息是否足以回答。需要操作文件或生成媒体时，它可以派给一位执行者。遇到能独立开展的研究和核算，它会并行派工，再把结果交给负责汇总的角色。自建团队保留原成员、会话和固定模型。

两位执行者可以在各自泳道之间开启临时协商。点击连线可以查看双方共享的对话。「已采纳」等通知只记入泳道。提问、待确认的提议和协作邀请可以唤醒相应成员。收到 co-work 邀请的成员可以接下或婉拒，接下后在自己的会话里执行，并把结果或文件位置交回通道。发起人需要拿到结果继续加工时，可以在发出请求时声明。

泳道默认用紧凑 JSON 交换派工、协作数据和回执。例如，核算员可以给编辑发送 `{"action":"send","to":"editor","topic":"订阅核对","data":{"paid_orders":19,"gross_cny":814,"source":"sales.csv"}}`。编辑直接取得数值、单位和来源，用户在泳道里能展开原始数据。工具写入只返回回执，`read` 可随时读取完整协作记录。聊天结论和报告正文使用读者的自然语言，交付文件遵循任务指定的格式。升级已有会话后仍可读取原有文本消息。[JSON 标准](https://www.rfc-editor.org/rfc/rfc8259.html)

执行团队任务时，终端默认显示本轮的自然语言答复或最终成稿。要把正文保存为文件，可用 `aris team run <team-id> --output text > result.md`。脚本可用 `--output json` 获取完整团队记录，已有管道默认沿用 JSON 输出。

需要合稿时，管理员指定一位最终作者。自建团队也可以在「最终汇总」中选择作者。打开「最终交付」即可阅读和复制本轮成稿，切换到上游研究文件，或回看影响结论的协商记录。

管理员优先使用已配置的 `gpt-6.2-astra`。也可通过 `--profile` 指定其他已导入的模型档案。推理档位沿用该档案和协议的显式设置。管理员会直接回答简单问题。需要派工时，它按可独立完成的工作分配角色，优先复用已有成员。首次建队和后续补员共用八个子智能体名额，管理员单独计数。一轮可把任务派给最多八位执行者，同时最多三位工作，其余就绪角色分批运行。

```powershell
aris                         # 终端交互
aris exec "总结当前目录材料"   # 单次任务
aris team admin "解释七日激活率的统计口径"
aris team admin "两人分别核算成本与转化，再合成决策简报"
aris team admin "更新上一轮的成本估算" --id <team-id> --existing-roles-only
aris team plan "调研目标用户，比较方案并形成报告" --run
aris team create workflow.json
aris team list
aris team run <team-id>       # 等待完成，失败返回非零状态
aris team get <team-id>
aris team checkpoint <team-id> "已核对的版本"
aris team restore <team-id> <checkpoint-id>
aris team handoff <team-id> researcher writer "根据研究结果完善交付"
aris team message <team-id> "补充成本与限制"         # 新一轮团队协作
aris team message <team-id> "复核数据单位" --agent researcher
```

在对话里也可以直接要求剪辑素材、制作中文海报或生成插画。可用格式、图像模型配置和命令示例见[媒体工具说明](docs/media-tools.md)。

普通会话、管理员和执行者都使用内置写作指导。报告可调用 `report_calculate` 批量复核加权分数、比率和预算。安装包附带 Anti-Defensive Writing 的中英文原文和 MIT 许可。[技能及来源](outer/bundled-skills/anti-defensive-writing/SKILL.md)

科研任务自动加载 `scientific-workflow`。例如，直接说「比较这两篇论文的实验设计」即可从空白会话开始；参与科研协商、共同执行和交接的智能体会收到同一份完整模板。泳道中的技能图标记录实际加载。可用 `aris skill load scientific-workflow` 查看内置原文。[科研工作流提示词模板](outer/bundled-skills/scientific-workflow/references/科研工作流提示词模板.md)

在代码仓库中，可以直接要求「修复重复计数，并运行 `python -m unittest discover -s tests -v`」。内置编程技能指导智能体复现问题、修改源码并运行回归测试。`project_checks` 从目标文件向仓库根目录查找项目说明、包管理器和测试入口，列出每条建议命令的工作目录和依据。对于明确要求执行的受支持测试命令，ARIS 核对本轮最后一次编辑后的 shell 回执。工作流复盘可查看退出码。[内置编程技能](outer/bundled-skills/software-development/SKILL.md)

脚本集成可用 `aris exec --json` 读取过程事件，用 `--last-message-file` 保存最终答复。验收失败会让 CLI 以非零状态退出。显式创建任务时，`GoalSpec.verification` 支持 `command_passed:命令全文`。

## 协作与持续改进

邀请协作者执行具体工作时，调度器会在文件可用且有空闲执行槽时启动对方原泳道。收件人的主任务尚在等待依赖时，它可先开一个独立协作回合，交回结果后再按原依赖执行本职任务。运行中的收件人从当前会话读取来信。邀请、接单、交付和采纳各有动作图标。双方都能在同一条通道看到「已采纳」，单纯通知只更新记录。

管理员沿用共享目标，以简短的角色任务生成完整清单。遇到可识别的截断时，它在原会话的总时限内有一次重发机会，完整清单验证通过后才创建角色。

普通对话、独立任务和团队工作流结束后，ARIS 自动生成复盘。你可以在任务页查看每条结论的执行证据、已生效的规则版本及待验证的内核建议，也可以用 `aris reviewer` 读取历史。复盘会把新的调度策略放回原依赖图验证，并跟踪工具出错后的恢复方式，让后续任务用上通过验证的改进。[工作流复盘与优化器](docs/harness-memory.md)

可编辑的工作流文件示例：

```json
{
  "name": "主题研究",
  "goal": "调查指定主题，形成有引用的报告",
  "files": ["artifacts/sources.md", "artifacts/report.md"],
  "agents": [
    {
      "id": "researcher",
      "name": "资料研究",
      "role": "收集可复查的一手证据",
      "profile_id": "gemini",
      "prompt": "阅读已有材料，抓取相关网页，记录原始 URL 与时间",
      "depends_on": [],
      "files": ["artifacts/sources.md"]
    },
    {
      "id": "writer",
      "name": "报告交付",
      "role": "核对事实并形成结论",
      "profile_id": "gpt",
      "prompt": "读取来源文件，区分事实、推断与未知项，完成报告",
      "depends_on": ["researcher"],
      "files": ["artifacts/report.md"]
    }
  ]
}
```

`profile_id` 必须是已配置的模型档案。内置 `gpt`、`gemini` 等家族档案只是可编辑入口；未填写真实模型时不能运行。

## 持久化与边界

用户模型、Key、会话和个人模板保存在 `~/.aris`（可用 `ARIS_HOME` 修改）；工作流、事件和快照保存在工作区 `.aris/teams`。

进程重启后会把未结束运行标为中断，保留已完成结果；重新执行只运行尚未完成的阶段。同一文件的声明写入会串行，跨工作流使用文件租约。请准确声明交付文件：租约与回滚仅覆盖这些文件，不对任意 shell 命令提供文件级隔离。每个工作流最多 128 个快照文件、每个快照最多 64 MiB。

Scrapling 默认同源抓取并返回每页完整正文。可按需用 `max_chars` 选取摘录，抓取范围最多 10 页、3 层、60 秒。结果包含来源网址、截取标记与逐页错误。

## 验证

```powershell
cargo test --workspace
cd web
npm test
npm run build
cd ../integrations/browser-runtime
npm ci
npm test
cd ../scrapling
python -m unittest test_crawl.py
```

真实 Rust/浏览器桥接测试需先安装浏览器依赖：

```powershell
cargo test -p aris-core real_browser_bridge -- --ignored
```

本地模型 HTTP fixture 验证协议、并发和失败分支，不代表所有上游模型均已在线验证。

界面采用天青色主题和原创几何 ARIS 标志。光线渲染复用 [Lancer Light UI](https://github.com/raylee-ai/lancer/tree/main/packages/light-ui) 的 MIT 源码，许可证与出处随 `web/src/vendor/lancer-light-ui` 保留；运行数据来自 ARIS 的实际会话与工具事件。ARIS 底层使用独立 Rust 运行时。

架构详见 [运行时与接口](docs/architecture.md)。协作交接的参考来自 [Lancer 作者工作流说明](https://github.com/raylee-ai/lancer/blob/main/docs/lancer-conversation-workflows.md)；浏览器实现采用 [OpenAI 公开 computer-use 集成方式](https://developers.openai.com/api/docs/guides/tools-computer-use-integration)与 [Playwright BrowserContext](https://playwright.dev/docs/browser-contexts)，没有依赖 ChatGPT 私有接口。
