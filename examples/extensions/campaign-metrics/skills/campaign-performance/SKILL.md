---
name: campaign-performance
description: Calculate and explain advertising spend, customer acquisition cost, lead conversion and ROAS for an observed marketing campaign. 用于广告投放复盘、获客成本和回报核算。
whenToUse: 用户提供同周期的广告花费、线索、成交人数、归因收入，并希望核算投放回报或比较获客渠道时。
tags: [获客成本, 投放复盘, 广告回报, CPA, CPL, ROAS]
---

# 投放复盘

确认广告花费与归因收入采用同一币种和时间窗，线索和成交来自同一批人。缺失的数字向用户索取，明确给出的零值照录。

使用本插件的 calculate 工具分别核算每个渠道。CPL 和 CPA 使用输入币种，ROAS 用倍数，线索成交率用百分比。遇到空值，说明对应分母为零。跨渠道汇总时先加总原始花费和人数，再算总体指标。

给运营同事的报告先写最影响决策的数字，再写原因及下一步需要补看的一项数据。ROAS 反映归因收入与广告支出的比值；利润分析还需成本数据。
