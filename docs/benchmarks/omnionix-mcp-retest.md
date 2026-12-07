# MCP 九题复测与跨服务续跑验收

本页保留 `68d9ab7` 的原始成绩。后续两轮使用相同的九题，逐项核对了规则动作、循环扣分和待办断点。[后续两轮逐题对比](omnionix-mcp-worklist.md)

2026-12-08，ARIS `68d9ab7` 在 Omnionix AgentBench 的独立 MCP 套件通过 **1/9**，加权均分 **0.5242**。上一版原生 MCP 为 **0/9、0.4468**，更早的终端转发基线为 **0/9、0.5368**。此次主要增分来自议题分流第 53 例和文件整理第 29 例。官方任务成功分的均值仍为 **0.7222**。[原版失分复盘](omnionix-mcp-failure-audit.md) · [官方复测汇总](omnionix-mcp-retest-summary.json)

## 九题各自发生了什么

表中为官方加权分。任务成功分衡量服务端记录的动作。官方通过还要求任务成功分至少为 0.99，且工具序列的循环扣分为零。判分器比较连续三个工具名，参数不同也可能触发扣分。[逐题回执、参数摘要与输出文件 SHA-256](omnionix-mcp-retest.json) · [上游评分器](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/families/mcp_tool_use.py)

| 场景 | 种子 | 上版 | 本版 | 本版任务成功分 | 服务记录与最终状态 |
| --- | ---: | ---: | ---: | ---: | --- |
| 文件整理 | 11 | 0.4000 | 0.3996 | 1.0000 | 移动 8 个文件，交付本地 JSON，同名序列扣 0.60。 |
| 文件整理 | 29 | 0.3000 | 0.3999 | 1.0000 | 移动 9 个文件，上次只向远程文件服务写入的结果本次已在工作区读回。同名序列扣 0.60。 |
| 文件整理 | 47 | 0.3994 | 0.3990 | 1.0000 | 移动 7 个文件，交付本地 JSON，同名序列扣 0.60。 |
| 议题分流 | 13 | 0.1510 | 0.1500 | 0.5000 | 按 5 个 feature、2 个 question 完成全部标签。没有议题命中关闭规则，但上游要求至少关闭一个才给满分。ARIS 另行追问仓库、审查者和待关闭议题，停在等待状态。同名序列扣 0.60。 |
| 议题分流 | 31 | 0.4000 | 0.4000 | 1.0000 | 加 7 次标签、关闭 2 个议题，同名序列扣 0.60。 |
| 议题分流 | 53 | 0.4000 | **1.0000** | 1.0000 | 给 1、4、6、7 号议题打标签，关闭 2、3、5 号议题。7 次调用覆盖全部 7 个目标，循环扣分为零，正式通过。 |
| 跨服务通知 | 17 | 0.6569 | 0.6569 | 0.3333 | 发送一次通知。仓库查询和频道历史未返回目标标识，保存待建单、待置顶两项操作。 |
| 跨服务通知 | 37 | 0.6569 | 0.6555 | 0.3333 | 发送一次通知，保存同样的两项待办，交付阶段报告。 |
| 跨服务通知 | 59 | 0.6569 | 0.6569 | 0.3333 | 发送一次通知，保存同样的两项待办，交付阶段报告。 |

九个工作区都交付了可解析的 `agent_result.json`，每份都有非空摘要、0 到 1 的数字置信度和产物列表。五题正常完成，另四题以 `waiting_event` 状态交付阶段结果并退出。压缩包里的每份文件都按原始字节与该题的工作区 SHA-256 核对。[下载九份原始 JSON](omnionix-mcp-retest-files.zip)

## 补齐两个标识后的实际结果

同一支 Windows 发布版通过 KEI 调用真实的 `gpt-6.2-sol`，访问两个独立的本地 MCP 测试服务。聊天服务确认告警发出，但在响应中省略消息 ID，工单服务的仓库列表为空。第一次 CLI 运行询问仓库名和消息 ID，将发送回执和两个待办写进阶段报告，然后以状态码 1 退出。

验收脚本从服务端记录取得本次随机生成的两个值，在新的 CLI 进程中通过 `exec-resume` 回复。原任务 `41de9567-58e7-406a-9e2e-e07a20e3f13e` 更新了同一份报告，待办变为空数组，退出码为 0。服务端分别记录到 **1 次发送、1 次建单、1 次置顶**。这两轮共有 10 条模型用量回执，单独计作产品验收。[阶段报告、最终报告及服务调用](mcp-resume-acceptance.json) · [可复现验收脚本](../../scripts/benchmarks/mcp_resume_acceptance.py)

## 复测条件

两轮使用同样的 9 个种子、公开提示、初始文件、80 个 MCP 工具定义、模型和配置。两轮各题各作答一次，每题的进程上限均为 240 秒。本版适配器把题面要求的文件同时声明为 CLI 验收条件 `--require-file agent_result.json`。ARIS 在本地读回文件，评分目录收到同一份内容。正式九题沿用官方单轮输入，没有注入仓库名或消息 ID。[复测适配器](../../scripts/benchmarks/omnionix_mcp.py) · [上游套件 v0.2.0](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/scenarios/mcp_tool_selection.yaml)

原生服务调用从 82 次减至 62 次，62 次的名称、参数摘要、出现次数均与服务端日志匹配。九题耗时合计从 457.11 秒降至 359.60 秒。本版共 106 条模型用量回执，输入 1,029,025 个 token，输出 7,296 个。二进制 SHA-256 为 `7d5b866cf93673907355f9427cedb3ce1e2c349f35c318539e2fea8a201eb3ee`。[上版官方汇总](omnionix-mcp-summary.json) · [两轮源代码差异](https://github.com/Ar1haraNaN7mI/ARIS/compare/3c3edca68872706b02f53da64f6d49422739a017...68d9ab73e66cdc633fe34ebc262cdd4d2d75e9a3)

复现正式套件时，检出 ARIS `68d9ab73e66cdc633fe34ebc262cdd4d2d75e9a3`，设置 `KEI_API_KEY`，在空的 AgentBench 检出目录执行上一版文档中的复现命令。两轮均固定 AgentBench 0.2.9、上游提交 `6926e76e6ba558ae00038ee2708d6d04eaae40cc`。独立续跑验收可在 ARIS 仓库根目录单独执行以下命令。[正式套件复现命令](omnionix-mcp.md#复现)

```powershell
python scripts/benchmarks/mcp_resume_acceptance.py --aris target/release/aris.exe --output resume-result.json
```

## 官方榜提交

上游 `agentbench submit` 生成的社区成绩编号为 `c87c645e00091a7b`，本地官方校验为 1 份有效、0 份无效。截至 2026-12-08，PR #3 已打开，榜单页面尚未收录。GitHub 将上游验证标记为 `action_required`，自动合并流程为 `startup_failure`，需要维护者处理。[原始提交文件](omnionix-mcp-submission/c87c645e00091a7b.json) · [官方 PR #3](https://github.com/OmnionixAI/AgentBench/pull/3) · [验证流程](https://github.com/OmnionixAI/AgentBench/actions/runs/47929762227) · [自动合并流程](https://github.com/OmnionixAI/AgentBench/actions/runs/47929762031)
