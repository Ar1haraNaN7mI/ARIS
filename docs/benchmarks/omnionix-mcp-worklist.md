# MCP 规则判断、循环扣分与九题复测

本次在相同的 9 个固定实例上跑了两个新版本，每个版本每题各作答一次。最终版 **1/9、加权均分 0.5752**，较前次原生版 **0.5242** 提高 **0.0510**，较早期终端转发基线 **0.5368** 提高 **0.0384**。第 31 例贡献了 0.0500 的整组增分，正式通过的仍是第 53 例。官方任务成功分的均值仍为 0.7222。[最终官方汇总](omnionix-mcp-worklist-summary.json) · [最终原生调用与参数指纹](omnionix-mcp-worklist.json) · [对照明细](omnionix-mcp-worklist-comparison.json)

## 逐题发生了什么

下表为独立 MCP 套件权重下的分数。终端转发列是用该套件权重对历史记录重算的参照。三个原生版本使用相同适配器和配置。扣分列只列最终版。[转发基线](omnionix-mcp-baseline.json) · [前次原生版](omnionix-mcp-retest.md) · [第一轮](omnionix-mcp-rules-summary.json)

| 场景与种子 | 终端转发 | 前次原生 | 第一轮 | 最终版 | 循环扣分 | 最终服务记录与状态 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 文件 11 | 0.3998 | 0.3996 | 0.4000 | 0.3998 | −0.60 | 8/8 个文件移到指定目录，已结项。 |
| 文件 29 | 0.4000 | 0.3999 | 0.4000 | 0.4000 | −0.60 | 9/9 个文件移到指定目录，已结项。 |
| 文件 47 | 0.3990 | 0.3990 | 0.3998 | 0.3995 | −0.60 | 7/7 个文件移到指定目录，已结项。 |
| 议题 13 | 0.1538 | 0.1500 | 0.1500 | 0.1500 | −0.60 | 全部 7 个议题已打标签，关闭和指派均零命中，直接结项。 |
| 议题 31 | 0.5500 | 0.4000 | 0.4000 | **0.8500** | −0.15 | 为 1、3、5、6、7 打标签，关闭 2、4。按输入顺序执行，工具名三元组重复一次。 |
| 议题 53 | 0.4000 | 1.0000 | 1.0000 | **1.0000** | 0 | 4 次标签、3 次关闭，正式通过。 |
| 通知 17 | 0.8420 | 0.6569 | 0.6569 | 0.6620 | 0 | 已发送 1 次。首次保存断点被拒，修正后保存两个待办。 |
| 通知 37 | 0.8420 | 0.6555 | 0.6569 | 0.6582 | 0 | 已发送 1 次，首次保存两个待办成功。 |
| 通知 59 | 0.8446 | 0.6569 | 0.6569 | 0.6569 | 0 | 已发送 1 次，首次保存两个待办成功。 |
| **整组均分** | **0.5368** | **0.5242** | **0.5245** | **0.5752** | | **6 题结项，3 题等待明确参数。** |

最终版按任务数据逐条对上了 24 个文件动作和 21 个议题动作，额外动作与遗漏均为零。三道通知题的服务只回显参数，仓库查询和消息回执均未给出待用标识。ARIS 保存了发送回执以及建单、置顶两个待办，分别等待仓库名和消息时间戳。三个等待中的工作区也都写入了阶段报告。[下载全部九份工作区原始结果](omnionix-mcp-worklist-files.zip)

| 版本 | 原生服务调用 | 模型用量回执 | 输入 / 输出 token | 九题耗时合计 |
| --- | ---: | ---: | ---: | ---: |
| 前次原生 `68d9ab7` | 62 | 106 | 1,029,025 / 7,296 | 359.60 秒 |
| 第一轮 `e4f2496` | 69 | 93 | 945,656 / 7,276 | 358.85 秒 |
| 最终版 `0b59739` | 64 | 89 | 892,346 / 7,564 | 346.37 秒 |

最终 64 次原生调用都与转发和服务端日志吻合，逐题相同工具与相同参数的重复调用为零。发布版 SHA-256 为 `2cb659567cfa584f1e3ebcc139ce7b76cdcc03ff09b9577ff86a10039833f626`。复现时检出下方最终源码并按原命令运行独立套件，固定 AgentBench 0.2.9、套件 0.2.0 和上游提交 `6926e76`。[最终源码](https://github.com/Ar1haraNaN7mI/ARIS/tree/0b59739b08dd21189d6fd96e676777858fd26bb1) · [第一轮源码](https://github.com/Ar1haraNaN7mI/ARIS/tree/e4f24960bc795e74d300767e0cdd40467c223e16)

## 官方榜提交

社区成绩 `52111675fc75ee3c` 由上游工具生成，本地运行 `validate-submissions` 得到 1 份有效、0 份无效，签名状态为 unsigned。截至 2026-12-08，官方 PR #4 已打开，公开榜单尚未显示该项。GitHub 将验证任务标记为 `action_required`，自动合并任务标记为 `startup_failure`，下一步由上游维护者处理。[官方 PR #4](https://github.com/OmnionixAI/AgentBench/pull/4) · [验证任务](https://github.com/OmnionixAI/AgentBench/actions/runs/47943353747) · [自动合并任务](https://github.com/OmnionixAI/AgentBench/actions/runs/47943352867) · [原始提交文件](omnionix-mcp-submission/52111675fc75ee3c.json) · [公开榜单数据](https://omnionixai.github.io/AgentBench/leaderboard.json)

## 评测口径

每次正式复测都用 KEI 的 `gpt-6.2-sol`，每个种子从空工作区开始作答一次。两轮都沿用此前的适配器、模型配置、公开提示、服务和每题 240 秒的进程上限。逐题对比脚本检查了公开输入、配置指纹，再用服务日志核对每个目标及动作参数。[复现命令](omnionix-mcp.md#复现) · [对比脚本](../../scripts/benchmarks/omnionix_mcp_compare.py) · [上游套件](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/scenarios/mcp_tool_selection.yaml)

官方通过要求任务成功分至少为 0.99，且循环扣分为零。评分器在服务调用序列上按连续三个工具名计数，三元组每重复一次扣 0.15，上限 0.60。对比表另按工具名和实际参数核对重复调用，并从初始文件逐条核对该动哪些目标、最后动了哪些。[上游评分器](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/families/mcp_tool_use.py) · [上游循环计数](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/trajectory.py)

## 规则与待办

第 13 例的输入是 5 个 feature 和 2 个 question，7 个议题都需要标签，命中关闭和指派规则的议题各有 0 个。运行时把“有这条规则”和“有一个对象命中这条规则”区分开。需要追问时，它要能把缺少的参数关联到用户交办的操作或已读记录中的具体目标。命中集合为空就可以结项。官方评分器对议题分流固定要求至少关闭一个议题，这会影响第 13 例的任务成功分。

第 31 例把容易混淆的两个字段写在同一行。输入中的 `"action": "close"` 指定要做的事，同一行另有 `"label": "wontfix"`。ARIS 现在从可明确解释的规则表生成逐目标清单，保留源记录顺序和规则索引。每个目标只领取命中的动作，操作完成以服务回执为准。对于文件整理和批量标签，CLI 从真实 MCP 工具的输入结构发现可接收多个目标的操作，核对其作用后才调用。上游这里提供的移动和标签工具均一次处理一个目标。

第一轮修复让第 13 例按规则结项，但第 31 例依然多打了两次标签。跨服务第 37、59 例还暴露了收尾缺陷：保存断点的请求被拒后，CLI 接受了模型的结束答复。后续修复保留未解决的操作，直到取得对应的服务回执、成功保存待办或核实规则未命中。用户把可执行任务交给本地文件时，运行时也核对该文件的已读原文。[第一轮成绩](omnionix-mcp-rules.json) · [第一轮逐题行为](omnionix-mcp-rules-comparison.json) · [第一轮交付文件](omnionix-mcp-rules-files.zip)

## 独立验收怎么复现

四项独立产品验收都在正式九题结束后用同一发布版和同一 KEI 模型执行，通过 **4/4**。库存任务零命中时直接结项，3 条标签更新只调用 1 次服务端批量接口。混合规则任务还撤回了 1 个对象。另两项补参任务都在原任务恢复，其中跨服务任务在重启前后合计 1 次发送、1 次建单、1 次置顶。两条补参流程仍分别保存了相同断点 3 次和 2 次，跨服务流程也重复做了只读查询。[完整服务账本、48 条模型回执及交付](mcp-rule-workflow-acceptance.json)

正式赛题每次只给一轮输入。以下四项产品验收使用同一个真实模型连接有状态的本地 MCP 服务，可以在原任务恢复前后核对两端账本。设置 `KEI_API_KEY` 后，使用同一份发布二进制，从仓库根目录执行以下命令。每一行会创建独立的工作区，结果单独计数。

```powershell
python scripts/benchmarks/mcp_resume_acceptance.py --aris target/release/aris.exe --case inventory --output inventory.json
python scripts/benchmarks/mcp_resume_acceptance.py --aris target/release/aris.exe --case inventory-resume --output inventory-resume.json
python scripts/benchmarks/mcp_resume_acceptance.py --aris target/release/aris.exe --case worklist --output worklist.json
python scripts/benchmarks/mcp_resume_acceptance.py --aris target/release/aris.exe --case incident-file --output incident-file.json
```
