# Omnionix AgentBench MCP 赛道

本文记录首轮原生 MCP 的结果。首次交付与续跑修复在相同九个种子上取得 1/9、0.5242。后续复测继续核对每份交付、每个目标和每次服务调用。[交付与续跑修复](omnionix-mcp-retest.md) · [规则判断与循环扣分复测](omnionix-mcp-worklist.md)

原生 MCP 版本 `3c3edca` 通过 **0/9**，与终端转发基线相同。按同一套件权重计，平均总分从 **0.5368 降至 0.4468**。两次评测均使用 KEI 的 `gpt-6.2-sol`，每个版本在每个种子上作答一次。原生版本的 9 个进程全部正常结束，82 次原生调用全部收到成功回执，其工具名称及参数摘要均与上游工具日志相符。[官方原始汇总](omnionix-mcp-summary.json) · [逐题调用证据](omnionix-mcp-candidate.json)

| 任务（各 3 个种子） | 基线平均总分 | 原生平均总分 | 原生任务表现 |
| --- | ---: | ---: | --- |
| 文件整理 | 0.3996 | 0.3665 | 3 题的任务成功分均为 1.0，连续调用同名工具使每题扣除 0.60。种子 29 还缺少所需的结果文件，校准分为 0。 |
| GitHub 议题分流 | 0.3679 | 0.3170 | 2 题的任务成功分为 1.0，另 1 题为 0.5。3 题均因连续调用同名工具扣除 0.60。 |
| Slack 事件通知 | 0.8429 | 0.6569 | 3 题均发出通知。模拟仓库查询仅回显参数，未给出仓库名，消息回执和查询也未给出时间戳。ARIS 结束时未创建 GitHub 议题，也未置顶消息。 |

本次运行有 105 条模型用量回执，共 980,536 个输入令牌和 7,738 个输出令牌。9 题合计耗时约 457 秒。上游 `agentbench submit` 生成的未签名社区提交为 `0b554c46d5ec9767`，本地官方校验结果为 1 份有效。[社区提交文件](omnionix-mcp-submission/0b554c46d5ec9767.json)

上游提供的独立套件 `scenarios/mcp_tool_selection.yaml` 包含文件整理、GitHub 议题分流和 Slack 事件通知 3 项任务，每项 3 个固定种子。此赛道使用 AgentBench 0.2.9 和套件版本 0.2.0。通过一题要求任务成功分至少为 0.99，且循环扣分为零。上游循环检查按连续工具名称判断，同一操作用于不同文件也可能扣分。[上游套件](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/scenarios/mcp_tool_selection.yaml) · [上游评分器](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/families/mcp_tool_use.py)

### 官方提交

本次独立套件成绩已提交上游。截至 2026 年 12 月 8 日，PR 仍处于打开状态。GitHub 将验证流程标记为 `action_required`，自动合并流程标记为 `startup_failure`，公开榜单尚未显示该条目。[上游 PR #2](https://github.com/OmnionixAI/AgentBench/pull/2) · [验证流程](https://github.com/OmnionixAI/AgentBench/actions/runs/47922638590) · [自动合并流程](https://github.com/OmnionixAI/AgentBench/actions/runs/47922638186)

### 基线

ARIS `ed080ca` 通过终端向上游模拟服务器转发命令，在相同的 9 个种子中通过 0/9，实际执行了 95 次 MCP 调用。3 个文件整理实例的任务成功分均为 1.0，均因连续调用同名工具而未通过。基线在综合套件权重下的平均总分为 0.5261，使用独立 MCP 套件权重重算后为 0.5368。一题是否通过与这两组权重无关。[逐题基线](omnionix-mcp-baseline.json)

### 传输和记录

ARIS 从每题独立的 `ARIS_HOME/mcp.toml` 加载 stdio 服务器。上游模拟服务支持 `tools/list` 和 `tools/call`。传输适配器完成 MCP 初始化，把上游的 80 个公开工具描述和每次调用参数原样转发，把上游返回的对象写入标准 MCP 文本内容块。模拟服务通过回显参数来确认操作，部分查询不会返回资源 ID。

适配器只将公开题目与工作文件交给 ARIS。在评测结束后，它用工具名称和参数摘要核对 ARIS 原生调用、转发请求与上游操作日志，保留各次重复调用，并记录模型用量回执。每个实例的 ARIS 进程上限为 240 秒，官方效率分另按题目的 90 秒或 120 秒预算计算。[适配器](../../scripts/benchmarks/omnionix_mcp.py) · [核对脚本](../../scripts/benchmarks/omnionix_mcp_report.py)

### 复现

在 ARIS 提交 `3c3edca68872706b02f53da64f6d49422739a017` 的仓库根目录中打开 PowerShell，准备 Python 3.11 以上、PyYAML 和 Rust，以及已设置的 `KEI_API_KEY`。运行会调用 KEI 的 `gpt-6.2-sol`。请使用空的上游检出目录。

```powershell
cargo build --release --bin aris
$env:OMNIONIX_ARIS_BIN = (Resolve-Path target/release/aris.exe).Path
$adapterPath = (Resolve-Path scripts/benchmarks/omnionix_mcp.py).Path
$reportPath = (Resolve-Path scripts/benchmarks/omnionix_mcp_report.py).Path
$agentRevision = (git rev-parse HEAD)
$upstreamDir = Join-Path $env:LOCALAPPDATA 'aris-benchmarks/omnionix-mcp-release'
git clone https://github.com/OmnionixAI/AgentBench.git $upstreamDir
git -C $upstreamDir checkout 6926e76e6ba558ae00038ee2708d6d04eaae40cc
Push-Location $upstreamDir
$env:PYTHONPATH = (Resolve-Path src).Path
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
python -m agentbench run --suite scenarios/mcp_tool_selection.yaml --output-dir runs-native-mcp --agent-python "$adapterPath"
python "$reportPath" --native --upstream . --run runs-native-mcp/latest --agent-revision "$agentRevision" --output runs-native-mcp/receipts.json
Pop-Location
```
