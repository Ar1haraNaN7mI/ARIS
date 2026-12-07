# IFEval 指令遵循评测

ARIS 搭配 KEI 的 `gpt-6.2-sol`，在预先选定的 32 道题中整题通过 27 道（84.38%），在 51 条可验证指令中通过 43 条（84.31%）。27 次正常返回均通过了对应的全部检查。另外 5 次 ARIS 以状态码 1 结束，涉及的 8 条指令均按失败计入。每次推理使用独立的 ARIS 会话。逐题记录包含原始题号、检查类型和判定。[机器结果](ifeval.json)

Google 同时公开了 2023 年 11 月的 GPT-4 答案。在完全相同的 32 道题和评分器上重新评分，这批历史答案整题通过 24/32（75.00%），指令通过 43/51（84.31%）。这组对照使用存档答案，原始生成环境与当前 ARIS 运行不同。原论文表 3 的 76.89% 和 83.57% 是全套 GPT-4 严格分数。[原论文](https://arxiv.org/pdf/2311.07911#page=5) · [官方数据与评分器](https://github.com/google-research/google-research/tree/e6890f85757dd84e27ca6df2dd30651dafad28e0/instruction_following_eval)

## 抽样和判分

从固定版本的 541 道原题出发，对 UTF-8 字符串 `ARIS-public-v1:` 加原始十进制题号计算 SHA-256，按摘要升序取前 32 道。整题通过要求全部约束成立。指令分数按 51 次独立检查计数，一道题可以贡献多条检查。未经修改的官方函数 `test_instruction_following_strict` 直接读取 ARIS 最终回复。程序将报错的回复置空，保留完整分母，并为语言检测器固定随机种子。

## 复现

在仓库根目录运行以下 PowerShell 命令。先构建 ARIS 并在环境中设置 `KEI_API_KEY`。推理命令会调用模型，每次运行需要一个新的预测文件名。官方输入、评分器源码和原始回复存放在工作区之外。

```powershell
cargo build --release --bin aris
$caseDir = Join-Path $env:LOCALAPPDATA 'aris-benchmarks/ifeval'
python scripts/benchmarks/ifeval.py prepare
python scripts/benchmarks/run_aris.py --binary target/release/aris.exe --model gpt-6.2-sol --prompts "$caseDir/tasks.jsonl" --output "$caseDir/predictions.jsonl" --jobs 3 --timeout 180
uv run scripts/benchmarks/ifeval.py score --predictions "$caseDir/predictions.jsonl" --output "$caseDir/scores.json"
```
