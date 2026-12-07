# BFCL V4 单次 Python 函数调用

ARIS 搭配 KEI 的 `gpt-6.2-sol` 运行了 BFCL V4 `simple_python` 的 32 道题。29 题的首步原生函数调用通过了 BFCL 的 AST 评分，其中 17 题也在两步预算内正常结束了 ARIS 会话。[逐题结果](bfcl-scores.json)

| 指标 | 通过 / 全部 | 准确率 |
| --- | ---: | ---: |
| ARIS 端到端，首步 AST 正确且 CLI 正常退出 | 17 / 32 | 53.125% |
| BFCL 单步，首个模型答复的全部原生调用通过上游 AST 检查 | 29 / 32 | 90.625% |

31 题首步调用了基准插件，插件均成功返回。其余一题直接给出文本答案。两个调用未通过 AST 检查，一个是数组元素类型，另一个是字符串取值。首步记录里没有其他工具。

13 题在第二步再次调用工具，随后 CLI 以状态码 1 退出，其中 12 题首步已通过 AST 检查。第二次调用中，1 道题重复调用了基准插件，12 道题调用了 ARIS 内置工具，合计 7 次 `web_fetch`、6 次 `web_crawl`、2 次 `report_calculate`、2 次 `shell`。两个指标都保留了原定 32 题。

## 数据与评分

数据和评分器固定在 Gorilla 仓库修订 `6ea57973c7a6097fd7c5915698c54c17c5b1b6c8`。将完整分组的 400 个 ID 按 `SHA256("ARIS-public-v1:" + id)` 的字节值升序排列，取前 32 个。准备阶段保留原始用户问题，并使用上游 OpenAI 转换函数生成参数 schema。答案只在评分阶段读取。[题库](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/data/BFCL_v4_simple_python.json) · [上游工具转换](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/model_handler/utils.py)

每题使用独立的 ARIS home、工作区和 Rhai 插件。每个题目函数的实现只返回 `Recorded.`。ARIS 通过原生工具接口发送 schema，并在会话中恢复插件名、记录实际调用及参数。评分时去掉固定的插件命名空间，按上游 OpenAI 模式处理函数名里的点。将首步所有调用一次性交给上游 `ast_checker`，它会检查调用数量、函数名、必填参数、类型和可接受取值。32 题均有指定模型的前台用量回执，合计 63 条。[上游评分器](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/eval_checker/ast_eval/ast_checker.py)

本次运行于 2026-12-08（悉尼）。每题最多两个模型步骤、180 秒超时，并发数为 2。结论范围为此分组的固定样本。BFCL 公开榜覆盖其他语言、多步及智能体任务；其提交流程要求为公众可访问的模型提交模型处理器和配置。上游另提供本地子集评分方式。[BFCL 评测说明](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/README.md) · [提交指南](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/CONTRIBUTING.md)

## 复现

在仓库根目录运行以下 PowerShell 命令。推理步骤需要本机可运行的 `aris` 和环境变量 `KEI_API_KEY`，会产生真实模型调用。评分已有预测只需最后一行。每次推理使用新的结果目录。

```powershell
$run = Join-Path $env:TEMP ("aris-bfcl-" + [guid]::NewGuid().ToString("N"))
python scripts/benchmarks/bfcl.py prepare "$run/prompts.jsonl"
python scripts/benchmarks/run_aris.py --native-bfcl --model gpt-6.2-sol --jobs 2 --timeout 180 --prompts "$run/prompts.jsonl" --output "$run/predictions.jsonl"
python scripts/benchmarks/bfcl.py grade "$run/predictions.jsonl" "$run/scores.json"
```
