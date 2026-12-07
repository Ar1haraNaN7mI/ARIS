# Omnionix AgentBench MCP 赛道

上游提供的独立套件 `scenarios/mcp_tool_selection.yaml` 包含文件整理、GitHub 议题分流和 Slack 事件通知 3 项任务，每项 3 个固定种子。此赛道使用 AgentBench 0.2.9 和套件版本 0.2.0。通过一题要求任务成功分至少为 0.99，且循环扣分为零。上游循环检查按连续工具名称判断，同一操作用于不同文件也可能扣分。[上游套件](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/scenarios/mcp_tool_selection.yaml) · [上游评分器](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/families/mcp_tool_use.py)

### 基线

ARIS `ed080ca` 通过终端向上游模拟服务器转发命令，在相同的 9 个种子中通过 0/9，实际执行了 95 次 MCP 调用。3 个文件整理实例的任务成功分均为 1.0，均因连续调用同名工具而未通过。基线在综合套件权重下的平均总分为 0.5261，使用独立 MCP 套件权重重算后为 0.5368。一题是否通过与这两组权重无关。[逐题基线](omnionix-mcp-baseline.json)

### 传输和记录

ARIS 从每题独立的 `ARIS_HOME/mcp.toml` 加载 stdio 服务器。上游模拟服务支持 `tools/list` 和 `tools/call`。传输适配器完成 MCP 初始化，把上游的 80 个公开工具描述和每次调用参数原样转发，把上游返回的对象写入标准 MCP 文本内容块。模拟服务通过回显参数来确认操作，部分查询不会返回资源 ID。

适配器只将公开题目与工作文件交给 ARIS。在评测结束后，它用工具名称和参数摘要核对 ARIS 原生调用、转发请求与上游操作日志，保留各次重复调用，并记录模型用量回执。每个实例的 ARIS 进程上限为 240 秒，官方效率分另按题目的 90 秒或 120 秒预算计算。[适配器](../../scripts/benchmarks/omnionix_mcp.py) · [核对脚本](../../scripts/benchmarks/omnionix_mcp_report.py)

### 复现

在 ARIS 仓库根目录中打开 PowerShell，准备 Python 3.11 以上、PyYAML 和 Rust，以及已设置的 `KEI_API_KEY`。运行会调用 KEI 的 `gpt-6.2-sol`。请使用空的上游检出目录。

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
