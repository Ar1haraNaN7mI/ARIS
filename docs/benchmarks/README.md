# ARIS 基准复现

本轮使用 Windows x64 发布版 `aris.exe`，提交为 [`ed080ca`](https://github.com/Ar1haraNaN7mI/ARIS/commit/ed080ca8fcc9068150b014921f03613596f3bb9f)，二进制 SHA-256 为 `6f9ee9e32e28e46d641bcd4a76d2bc2cd9be380369442ae72cae83284c13395c`。模型为 KEI API 的 `gpt-6.2-sol`。所有任务走一次性 `aris exec` 入口，每题或每个场景单独创建工作区和 ARIS_HOME，关闭跨任务记忆和后台复盘。

## 三项固定抽样

对每个官方题号计算 `SHA256(UTF8("ARIS-public-v1:" + id))`，按哈希升序取前 32 题。题库版本和文件摘要固定在各自的评测脚本中。运行器把原题交给 ARIS，把最终答复、原生工具事件和模型用量回执写入本地 JSONL。每题只有一次作答机会。推理错误和格式错误均保留在分母中。

| 项目 | 题集与判分 |
| --- | --- |
| IFEval | 在 541 条提示中抽取 32 条，含 51 项可验证指令。沿用 Google 的严格评分器，一题中的指令必须全部通过才算整题正确。这批有 5 次 CLI 运行错误，均计零。[上游](https://github.com/google-research/google-research/tree/e6890f85757dd84e27ca6df2dd30651dafad28e0/instruction_following_eval) · [逐题结果](ifeval.json) |
| CRUXEval-O | 在 800 个 Python 输出预测题中抽样，沿用上游的双示例用户提示，保留 ARIS 自带系统指令。评分器解析答案字面量，与官方参考值做 Python 相等比较。本次 32 份答案均可按此规则判分。[上游](https://github.com/facebookresearch/cruxeval/tree/190faf16d175b5847b0af05d937872b1fb395942) · [逐题结果](cruxeval-o.json) |
| BFCL V4 | 在 `simple_python` 的 400 题中抽样。每题将官方函数签名注册为 ARIS 原生插件，用本地回执模拟执行。官方 AST 评分器检查第一步的函数和参数；端到端指标额外要求 CLI 正常退出。两步预算中有 13 题退出失败，其中 12 题首步通过。第二步实际出现过网页读取、计算和 shell 调用。[上游](https://github.com/ShishirPatil/gorilla/tree/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard) · [逐题结果](bfcl-scores.json) |

在 ARIS 仓库根目录运行以下 PowerShell 命令。需要 Python 3.11+、uv、已安装的 ARIS，以及环境变量 `KEI_API_KEY`。准备和评分命令使用公开数据；`run_aris.py` 会向 KEI 发出计费用量。每次复测选择新的输出目录，便于对照原始记录。

```powershell
$results = Join-Path ([IO.Path]::GetTempPath()) ("aris-bench-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $results | Out-Null

uv run scripts/benchmarks/ifeval.py prepare --output "$results/ifeval.jsonl"
python scripts/benchmarks/run_aris.py --prompts "$results/ifeval.jsonl" --output "$results/ifeval-answers.jsonl" --jobs 3
uv run scripts/benchmarks/ifeval.py score --predictions "$results/ifeval-answers.jsonl" --output "$results/ifeval-score.json"

python scripts/benchmarks/cruxeval.py prepare --output "$results/crux.jsonl"
python scripts/benchmarks/run_aris.py --prompts "$results/crux.jsonl" --output "$results/crux-answers.jsonl" --jobs 2
python scripts/benchmarks/cruxeval.py score --answers "$results/crux-answers.jsonl" --output "$results/crux-score.json"

python scripts/benchmarks/bfcl.py prepare "$results/bfcl.jsonl"
python scripts/benchmarks/run_aris.py --native-bfcl --prompts "$results/bfcl.jsonl" --output "$results/bfcl-answers.jsonl" --jobs 2
python scripts/benchmarks/bfcl.py grade "$results/bfcl-answers.jsonl" "$results/bfcl-score.json"
```

IFEval 和 CRUXEval-O 的作答预算均为一个模型步骤，调用工具计零。BFCL 给两步，允许接收第一步的工具结果后作答。每题超时 180 秒。并发只发生在不同题目之间。

### 成绩发布

以上三组逐题成绩发布在 ARIS 仓库。IFEval 共 541 题，曾采用它的 Hugging Face Open LLM Leaderboard 已停止收件。CRUXEval 排行榜使用 800 题，并区分解码温度和采样次数。BFCL 支持本地部分评测，官方榜通过模型适配器 PR 接入可公开访问的系统。这三组各 32 题的结果按抽样成绩展示。[IFEval 数据卡](https://huggingface.co/datasets/google/IFEval) · [Open LLM Leaderboard 停运公告](https://huggingface.co/spaces/open-llm-leaderboard/open_llm_leaderboard/discussions/1135) · [CRUXEval 榜单口径](https://crux-eval.github.io/leaderboard.html) · [BFCL 提交流程](https://github.com/ShishirPatil/gorilla/blob/main/berkeley-function-call-leaderboard/CONTRIBUTING.md)

Omnionix AgentBench 的独立 MCP 套件覆盖三个场景的全部九个默认实例。有序批量派发版本通过 1/9，模型请求由 109 次降为 93 次，服务调用由 63 次增为 82 次。两条独立补参流程均在等待期间保持零调用。[九题通过情况、耗时、服务回执与官方提交](omnionix-mcp-batch.md) · [上版等待与恢复复测](omnionix-mcp-wait.md) · [评测环境与复现命令](omnionix-mcp.md#复现)
