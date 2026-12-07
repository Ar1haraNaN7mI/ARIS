# Omnionix AgentBench 0.2.9

首次运行获得了全部 9 个 MCP 实例的官方评分，使用终端转发的 ARIS 通过 0/9。官方工具日志共记录 95 次调用。在第 28 个实例中，ARIS 把置信度写成字符串 `high`，上游校准函数要求数值并中止整套运行。剩余 5 个种子随后各运行一次，原始 33 实例套件没有产生可供提交的完整汇总。[MCP 首次逐题结果](omnionix-mcp-baseline.json)

本次评测使用上游默认的 11 项任务，每项运行 3 个指定种子，共 33 个独立任务实例。评测覆盖 Python 修复、数据整理、工具工作流、MCP 工具调用和会话恢复。MCP 操作使用基准提供的本地模拟服务。会话恢复任务使用基准提供的历史记录和检查点。[上游版本](https://github.com/OmnionixAI/AgentBench/tree/6926e76e6ba558ae00038ee2708d6d04eaae40cc)

## 运行条件

- ARIS 源码版本为 `ed080ca`，使用 Release 构建，通过 KEI 调用 `gpt-6.2-sol`。每个实例使用单独的 ARIS 工作目录和会话目录，关闭后台学习和调度。单个进程最长运行 240 秒，官方评分器另按各任务的 90 或 120 秒预算计算效率。
- 适配器向 ARIS 提供任务说明、公开清单和公开工作文件，评分器及隐藏状态保存在适配器外。遇到工作流 CLI 或 MCP 服务时，适配器将 ARIS 发出的命令参数或 JSON-RPC 行传递给官方生成的程序，原样转回响应。评测读取上游工具记录的实际操作和 ARIS 写入的文件。
- 评测保留每次模型调用的令牌回执。Omnionix 的价格表遇到未收录模型时会回退到 GPT-4o 价格，因此此次提交的美元成本字段为空。[上游费用计算](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/src/agentbench/finops.py)

## 按相同设置重跑

在 ARIS 仓库根目录中运行以下 PowerShell 命令。需要 Python 3.11 以上、PyYAML、Rust 构建工具和已设置的 `KEI_API_KEY`。运行会消耗模型额度。上游 `scenarios` 是发布版 CLI 的默认套件。

```powershell
cargo build --release --bin aris
$env:OMNIONIX_ARIS_BIN = (Resolve-Path target/release/aris.exe).Path
$adapterPath = (Resolve-Path scripts/benchmarks/omnionix.py).Path
$upstream = Join-Path $env:LOCALAPPDATA 'aris-benchmarks/omnionix-6926e76'
git clone https://github.com/OmnionixAI/AgentBench.git $upstream
git -C $upstream checkout 6926e76e6ba558ae00038ee2708d6d04eaae40cc
Push-Location $upstream
$env:PYTHONPATH = (Resolve-Path src).Path
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
python -m agentbench run --agent-python "$adapterPath"
python -m agentbench submit --summary runs/latest/summary.json --agent-name ARIS --agent-version ed080ca --organization 'KEI API' --creator Ar1haraNaN7mI --framework ARIS --model gpt-6.2-sol --runtime Rust --integration agent-python --website https://github.com/Ar1haraNaN7mI/ARIS --source-url https://github.com/Ar1haraNaN7mI/ARIS
python -m agentbench validate-submissions --submissions-dir leaderboard/submissions --json
Pop-Location
```

提交命令在本地生成社区提交文件。排行榜通过上游仓库的拉取请求接收该文件，合并后才会触发站点发布。[上游提交流程](https://github.com/OmnionixAI/AgentBench/blob/6926e76e6ba558ae00038ee2708d6d04eaae40cc/leaderboard/submissions/README.md)
