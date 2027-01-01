# MVP-028 逐项验收记录

共同候选记录更新至 2027-01-01 UTC。初版证据基线为 [a177d6e23568][baseline]。本表按产品契约列出 24 项结果。测试源码给出可运行入口，公开结果链接到报告或回执，各自保留实际运行的提交、环境和限制。[该提交的公开 CI][main-ci] 通过。各版 Linux CI 下载件的成绩列在对应行。正式发行标签、附件校验和及同一发行提交的完整验收和下载复测仍待 [#28][i28]。

“组件通过”和“局部通过”均按行内所列用例判定。最后一列保留 12 月 2 日下载件 `5415c933` 的实测范围；后续下载件与原库试验的实测范围见下方共同候选记录。真人盲评、原始规模负载以及正式标签的下载重装仍待完成。[历史包][frozen] · [共同下载件 95e746a9][dec4-pkg] · [验收门槛][docs-spec-09-md] · [MVP-028 原始验收][docs-spec-issues-mvp-028-md]

| 原始需求与验收判据 | 计划事项 | 回归用例 | 公开运行或基准 | 结论与缺项 | 5415c933 下载件实测与剩余判据 |
| --- | --- | --- | --- | --- | --- |
| [REQ-01][docs-spec-01-md-l17] 新项目与 KISS。新名称、新仓库、Rust 核心；只迁移需要的能力；只保留一种正式存储后端。 | [#1][i1] [#26][i26] | [CLI][tests-cli-rs] | [后端选型][docs-benchmarks-storage-decision-md] | 局部通过。Rust 核心和唯一正式后端可核对，下载的 Linux 候选包已验证干净安装及 487 个依赖的许可清单。[安装记录][pkg] | 下载包已通过干净环境的 Pi 单宿主演练、升级和回滚。原规模后端验收见 [#65][scale-now]。[共同包][frozen] |
| [REQ-02][docs-spec-01-md-l18] 按需求助。consult 可带一句短 hint，也可省略；不要求调用方输出上下文包；不自动逐轮注入记忆。 | [#10][i10] [#16][i16] [#27][i27] [#181][i181] | [无 hint][no-hint] · [短 hint][short-hint] | [原生 consult][docs-benchmarks-results-mvp016-readme-md] | 局部通过。已有可选 hint 的真实调用；10 组意图已有 Direct 和 Consult 结果，54 份回答待真人盲评。[实测][pairs] [冻结集准入回执][quality-preflight] | 四宿主各跑一次无 hint 和一次短 hint。Codex 首轮用了短 hint，其余三宿主首轮未给 hint。第二轮交换设置。受控本地响应只验证了传递与持久化。10 组意图的回答质量及调用方开销待 [#27][i27]。[宿主回执][host-routes] |
| [REQ-03][docs-spec-01-md-l19] 调用现场。准确绑定会话、子 Agent、分支和事件截止点；同 cwd 多 Agent 不串线；历史覆盖范围可检查。 | [#7][i7] [#11][i11] [#12][i12] [#13][i13] [#14][i14] [#15][i15] [#16][i16] [#21][i21] [#179][i179] | [身份与分支][tests-adapter-context-rs] | [采集与 SIGKILL][docs-plan-progress-md-l206-l217] | 局部通过。原文与截止点有回归，[Codex][codex-host]、[Hermes][hermes-host]、[pi][pi-host] 有实接记录。Claude 单宿主实接验证了身份、截止点和重开后的原文回执，SDK 分支来源另有独立核对。[实接][claude] · [分支][fork] [四宿主当前轮原文][turn-proof] | 四宿主当前轮已独立复读原文范围。原生宿主回放核对了调用截止点；已记录的 Claude 恢复和分支用例验证原始谱系及分支隔离。[当前轮与宿主回放][host-routes] · [受控用例][release-now] |
| [REQ-04][docs-spec-01-md-l20] 四工具兼容。Claude Code、Codex、Hermes、pi 各自同时提供 CallerAdapter 与 AgentRunner；任一单独安装可使用，组合可配置。 | [#11][i11] [#12][i12] [#13][i13] [#14][i14] [#15][i15] [#16][i16] [#18][i18] [#26][i26] [#27][i27] [#179][i179] | [路由契约][tests-support-adapter-matrix-rs] | [原生宿主样本][docs-benchmarks-results-mvp016-readme-md] | 局部通过。四个原生单宿主、四条交叉路径和 16 个契约单元已通过。八条原生路径用了确定性本地响应。Claude 单宿主另有认证模型实测。真实回答质量仍待 #27。[宿主矩阵][hosts] · [Claude][claude] [四宿主轻量采集][turn-proof] | 四份安装指南、四个单宿主、四条交叉调用及四个终端会话已通过。16 种调用组合另有同源 CI 契约测试。真实模型质量见 [#27][i27]。[指南][guides] · [路线及边界][host-routes] |
| [REQ-05][docs-spec-01-md-l21] 原始历史。持续采集可访问的用户消息、可见回复、工具记录；保存多轮压缩和分支的原始依据；增量、去重、可恢复。 | [#7][i7] [#12][i12] [#13][i13] [#14][i14] [#15][i15] [#17][i17] [#179][i179] | [原文、分支、恢复][tests-capture-rs] | [采集与重放][docs-plan-progress-md-l206-l217] | 局部通过。已记录增量与真实进程中断。Claude 原生 TUI 采集和 SDK 分支恢复均有独立记录，认证单宿主还验证了重开后的原文与回执。[采集][hosts] · [分支][fork] · [实接][claude] [当前轮 UTF-8 范围复读][turn-proof] | 在共同包上，原文范围回归核对了丢失响应后的授权重放、UTF-8 字节边界、原回执和读取时的权限。另以录制的 Claude 样本验证恢复、压缩和分支隔离。[#189 实测][range-replay] · [同源 CI][source-ci] · [范围测试][range-fixture] · [Claude 用例][lineage-fixture] · [受控回执][release-now] |
| [REQ-06][docs-spec-01-md-l22] 渐进调研。外部 Agent/workflow 自主读取历史与代码，按需搜索，可委派子孙任务；整棵任务树共享预算。 | [#11][i11] [#16][i16] [#18][i18] [#20][i20] [#27][i27] [#181][i181] | [共享预算][tests-adapter-budget-rs] | [调研与委派记录][docs-benchmarks-results-mvp016-readme-md] | 局部通过。已核对 54 份原生回执。27 次 Consult 仅向调用方交付公开结果，外部调研合计 947,691 token。历史回执只记录外部总量。调研内容与覆盖率待真人评分。[逐项开销][caller-boundary] | 受控 Codex 委派用例核对了子孙任务的共同来源和预算。冻结真实任务的调用方及外部模型用量仍待 [#27][i27]。[委派用例][delegate-fixture] · [实测回执][release-now] |
| [REQ-07][docs-spec-01-md-l23] 来源与权威。原文、用户确认、用户 taste、代理建议、Auto-Grill 产物、推断均有来源；不能伪造人的认可。 | [#5][i5] [#17][i17] [#18][i18] [#19][i19] [#20][i20] [#25][i25] [#27][i27] [#180][i180] [#181][i181] | [授权与来源][tests-domain-rs] | [三种策略和 PTY 确认][docs-benchmarks-results-mvp019-readme-md] | 局部通过。已验证来源、确认和采纳分离。#27 待在冻结样本中证明全体零越权和零伪造。 | Pi 演练中，采纳的记忆带原文范围，authority 为 `delegated_approved`，approval 为空。冻结任务的全部来源、审批、范围及撤回仍待 [#27][i27]。[采纳断言][adopt-fixture] · [九步回执][release-now] |
| [REQ-08][docs-spec-01-md-l24] 可配置模型处理。提取、embedding、reranker、调研模型可分别配置；无向量服务时基础检索仍可用；没有额外付费 API 的强依赖。 | [#9][i9] [#10][i10] [#17][i17] | [混合与降级][tests-support-daemon-retrieval-rs] | [无 Akasha 模型 profile 的提取][docs-benchmarks-results-mvp017-readme-md] | 组件通过。独立 provider 配置和无向量时的基础检索有回归，单 pi 实测有原始读回。 | 在 GB10 实际服务上，三个公开合成输入分别取得文本、4,096 维 embedding 和含两个结果的排序响应。另一个本地受控用例更换维度后观察到新索引代次。关闭向量与排序端点后，限定范围的查询以关键词模式返回结果，覆盖标记为 `incomplete`。[GB10 回执][guides] · [检索用例][offline-vector-fixture] · [回放结果][release-now] |
| [REQ-09][docs-spec-01-md-l25] Auto-Grill。支持一个或多个可配置 runner 进行需求探索与复核；保留分歧、证据和停止条件，不要求固定两家模型。 | [#18][i18] [#19][i19] [#180][i180] | [讨论与恢复][tests-support-daemon-grill-rs] | [单 pi 及 pi/Codex 混合样本][docs-benchmarks-results-mvp018-readme-md] | 组件通过。`e2a30da8` 上，操作员未投票，Pi 主代理用 Grok 4.7 采纳专家的 JSON 方案并提交委托决定 179。[候选包验收][calibration-closure] 更早的 `8fb2b3d` 讨论留下两份未决提案。[讨论记录][grill-decision] 随后使用合成输入补测，决定 174 的 JSON 实现通过原有字段和新增字段两项检查。[初版实现][calibration-actions] [无人值守原始判据][original-grill] 显式设计问题与用户原话分别送达三个角色的原生 Pi 测试使用了本地固定响应。[宿主工具回执][workflow-trials] | RC2（`cf018d04`）上，Pi 主代理用 Grok 4.7 采纳 Grill 建议（修订 154），再按用户纠正写入修订 190。后续任务在预算内通过两份输入。共同包 `5415c933` 已用受控响应验证角色分歧及原讨论的保留。该包的真实模型工作流与跨宿主预算仍待 [#180][i180]。[RC2 真实选择][rc2-workflow] · [共同包受控回放][release-now] |
| [REQ-10][docs-spec-01-md-l26] Review 与校准。支持全人工、按策略、自动运行；人工纠正与 taste 能更新后续行为；不要求每条记忆人工审阅。 | [#5][i5] [#18][i18] [#19][i19] [#20][i20] [#22][i22] [#23][i23] [#180][i180] | [策略与确认][tests-support-daemon-review-rs] | [真实 CLI、合成操作员][docs-benchmarks-results-mvp019-readme-md] | 组件通过。三种审查模式已有测试。Pi 主代理按给定的原文指针读取普通对话中的纠正并修订决定。另一会话经三次受控压缩后，用 CLI 检索并实现表格 TSV、应用 JSON，通过四项消费者检查。独立用例显式指定项目，验证修订只改变其中一个项目。[校准、作用域与开销][calibration-closure] 后续跨宿主实测中，Codex 搜到修订但未应用，五项行为检查通过三项。[原始失败][grill-codex] 后来的真实 Codex 会话采用修订 316，五项均通过，但实际用了 52,918 token，预算为 40,000。Pi 的修订 147→184 使用了 14,263 token，三次压缩后的任务超出 60,000 token 预算。[行为与预算][workflow-trials] | RC2 的 Pi 经三次原生压缩后通过两份输入，用量为 28,644 / 60,000 token。独立 Pi→Codex 用例取回修订 122，截止时为 3/5、40,108 / 40,000 token。共同包通过了恢复后纠正选择的受控回放。真实模型跨宿主行为和预算仍待 [#180][i180]。[RC2 分项结果][rc2-workflow] · [共同包用例][release-now] |
| [REQ-11][docs-spec-01-md-l27] 持久历史。记忆修订、提交、历史状态、差异、实际返回 receipt 跨重启保留；可高效查看过去状态。 | [#6][i6] [#7][i7] [#10][i10] [#16][i16] [#19][i19] [#20][i20] [#21][i21] [#25][i25] [#27][i27] | [as-of 与回执][tests-support-domain-history-rs] | [域与存储运行记录][docs-plan-progress-md-l218-l226] | 局部通过。重启可取回历史和原始返回，#27 待核对冻结任务中旧版本、撤回和回执使用，规模分页另见 #65。 | 共同包的中立归档往返和两次冷读核对了历史，受控 patch 保留了旧回执与原文字节。100,000 次历史编辑及规模读回仍待 [#65][i65]，冻结质量用例中的旧回执与修订仍待 [#27][i27]。[归档][migration] · [版本过滤用例][editor-history-fixture] · [回放][release-now] |
| [REQ-12][docs-spec-01-md-l28] 外部编辑。外部 Agent 使用受控 patch 接口修正记忆；expected\_revision 防止覆盖并发修改；回滚产生新版本。 | [#20][i20] [#22][i22] [#180][i180] | [受控 patch 与回滚][tests-support-daemon-editor-rs] | [Editor 接口及原生执行][docs-benchmarks-editor-acceptance-md] | 组件通过。已验证并发冲突、审计、撤回及追加新版本的回滚。发行端到端复核待 #28。 | 七个 Grill/Editor 示例经过实跑，五个独立事件库均能读出 patch。受控回放验证批量修改原子性及并发冲突。另一次 CLI 回滚以 r7 恢复 r2 的 draft，r6 仍可读，幂等重试返回同一回执。[示例][guides] · [批量及并发用例][editor-conflict-fixture] · [回放及回滚][release-now] |
| [REQ-13][docs-spec-01-md-l29] 运行反馈。测试、运行事件与人工纠正可以创建调查；关联 receipt 和执行产物；暴露不直接等于因果。 | [#21][i21] [#22][i22] | [失败调查][tests-support-daemon-incident-rs] | [实际 Codex 调查][docs-benchmarks-incident-acceptance-md] | 组件通过。真实失败关联执行记录与 recall，调查可给出有证据的操作或转人工。 | 共同包的九步 Pi 演练关联了召回回执、代码改动及实际 GCC 输出。调查读取两条失败的编译日志，记录为证据不足。调查模型使用受控响应。[演练断言][incident-fixture] · [共同包回执][release-now] |
| [REQ-14][docs-spec-01-md-l30] 通知扩展。统一 Notifier，持久 outbox、去重、重试；可用的本地通知输出与 stdio 插件接入。 | [#23][i23] | [outbox、重试与 ack][tests-support-daemon-notifier-rs] | [本地与 stdio 验收][docs-benchmarks-results-mvp023-final-readme-md] | 组件通过。独立投递、确认、重启与插件失败均有历史回执。 | 共同包的 Pi 演练把两次故障关联到同一事件。本地和 stdio 通知均送达。stdio 瞬时失败后第二次领取成功。重复确认返回相同结果。[通知断言][notification-fixture] · [共同包回执][release-now] |
| [REQ-15][docs-spec-01-md-l31] 配置热重载。校验、原子应用、版本号、失败保留旧配置；定义进行中任务语义及少数需重启项。 | [#2][i2] [#9][i9] [#19][i19] [#22][i22] [#23][i23] [#26][i26] | [热重载契约][tests-config-rs] | [在途与新任务的策略][docs-benchmarks-results-mvp019-readme-md] | 局部通过。运行中任务沿用旧代、新任务采用新代。Linux 候选包升级和回滚保留了排队任务、129 份原文和 30 个既有提交。[升级回执][pkg] | Pi 演练在提取请求运行时热改配置。旧任务沿用第 1 代人工审查，新任务采用第 2 代自动审查。共同包冷开 K5 后，三次只读配置查询均达到 10.00 秒 IPC 截止时间，第四次在 4.16 秒读到生效配置。响应性修复待 [#193][i193]。[热重载断言][reload-fixture] · [演练回执][release-now] · [K5 对照][scale-now] |
| [REQ-16][docs-spec-01-md-l32] 本地长超时。本地 provider 请求及本地 runner 默认 timeout 1700 秒；外层不得无意截短；排队、执行、取消语义明确。 | [#2][i2] [#9][i9] [#16][i16] [#24][i24] [#26][i26] [#27][i27] [#65][i65] | [Runner 剩余预算][tests-support-runner-bridge-deadlines-rs] | [生产 provider 墙钟][docs-providers-acceptance-md] | 局部通过。69b007e 下载件上，provider 在 1605.170 秒成功，超时对照在 1700.001 秒返回 PROVIDER_TIMEOUT，原生 Pi 经 1605 秒静默后成功。Claude 有单独长测。满载与最终发行身份待核对。[候选包实测][integrated-clocks] · [Claude][wall] | 本地 Pi Runner 在 1,605 秒后收到首次答复。provider 的慢请求成功，超时对照返回 PROVIDER_TIMEOUT。规模满载仍待 [#65][i65]。[共同包墙钟][frozen] |
| [REQ-17][docs-spec-01-md-l33] CLI 与本地通信。CLI + daemon + 私有 IPC；MVP 核心不依赖 MCP 或 TCP 服务；调研轨迹不回灌主 Agent。 | [#8][i8] [#11][i11] [#12][i12] [#13][i13] [#14][i14] [#15][i15] [#26][i26] [#179][i179] [#180][i180] | [私有 socket、CLI][tests-daemon-rs] | [安装版 IPC 及跨 UID][docs-plan-progress-md-l186-l205] | 局部通过。私有 IPC、Linux 下载件的 Pi 流程及 Claude 单宿主已实测。27 次 Consult 工具回复共 39,666 个 UTF-8 字节，均只含公开结果。正式发行包待 #28。[调用方开销][caller-boundary] · [候选包][pkg] · [Claude][claude] | 下载 CLI 和原生宿主通过私有 IPC 取得公开回执。冻结真实模型任务的调用方与外部开销仍待 [#27][i27]。[安装][guides] · [宿主实测][host-routes] |
| [REQ-18][docs-spec-01-md-l34] 磁盘存储。不采用 SQLite 作为正式运行后端；先验证现代磁盘检索引擎；完整版本和数据不以缓存为唯一副本。 | [#3][i3] [#4][i4] [#10][i10] [#24][i24] [#65][i65] [#178][i178] | [权威存储][tests-storage-rs] | [存储候选与历史 oracle][docs-benchmarks-storage-evidence-matrix-md] | 局部通过。8fb2b3d 下载件写入 192 份原文，旧包读回全部原文及 302 个规范化片段。四次小库对照中，8 KiB 值日志阈值每次节省 17.22 MB 权威存储，历史点读 P95 从 446–484 增至 819–849 微秒。原库完整索引和冷开仍待 #65。[跨版本回读][merged-storage] · [空间与延迟对照][threshold-tradeoff] | 共同包先在较早的封存点复读四条原文，当时词法及向量水位为 22,528、14,336。随后独立冷开 K5（k0005），验证该点的四条原文及修订、已中断作业和空队列，两项水位与 RC2 的 K5 读数一致。完整已发布索引的独立物理读回仍待 [#65][i65]。[早期封存点][frozen] · [K5 复读][scale-now] |
| [REQ-19][docs-spec-01-md-l35] 资源与并发。daemon 存储组默认 512MiB 目标、最高 2GiB 配置档；100 客户端、50GB 可检索数据验收；不足时磁盘/排队/背压。 | [#3][i3] [#8][i8] [#24][i24] [#65][i65] [#178][i178] | [资源控制][tests-support-daemon-resources-rs] | [生产默认值与小规模对照][docs-benchmarks-results-mvp024-native-memory-readme-md] | 局部通过。候选包在小库建索引时从 2 GiB 降到 512 MiB，原任务成功，新请求得到可重试的背压。30 分钟小库对照中，成功原文写入的 P95 为 15.414 秒，该条从接收到首次领取耗时 15.105 秒。713632d 和 8fb2b3d 下载件在 320/400 MiB 小库均完成 33,063 行词法索引，两条预期命中和一次跨范围未命中均符合预期。50 GB 原库的 100 客户端持续负载、延迟及积压仍待 #65。[低预算回归][low-budget] · [合入包复测][merged-storage] · [四轮写入明细][queue-ranks] · [预算与恢复][installed-recovery] 早期 8,192 行对照记录了写入与内存的取舍。[历史对照][bulk-prefix] 最终 65,536 个来源的成对测试中，吞吐量提高至 3.75 倍。每逻辑字节的进程写入从 9.02 减至 4.45 字节，峰值进程 RSS 从 355 MB 增至 379 MB。两组都通过六项索引覆盖核对和八项冷开查询。[完整对照][bulk-final] | RC2 k0005 冷读为 1,359,617 行词法、999,963 个向量，仍差 10,205,098 行和 37 个向量。共同包通过两项自有 cgroup 检查。[资源检查][guides] 完整发布、三档内存与三段 100 客户端计时待 [#65][i65]。[规模回执][scale-now] |
| [REQ-20][docs-spec-01-md-l36] 检索一致性。修订和派生任务原子登记；索引有进度；撤回版本不再错误返回；新修订可等待或查增量。 | [#3][i3] [#10][i10] [#17][i17] [#20][i20] [#24][i24] [#27][i27] [#65][i65] [#178][i178] [#180][i180] | [撤回和版本过滤][tests-support-retrieval-regressions-rs] | [队列重放及索引重建][docs-benchmarks-results-mvp017-readme-md] | 局部通过。小库的已发布词法和向量索引分别受损时，查询均返回 INDEX_IO。显式重建分别恢复了索引和限定范围的查询。65,536 个来源的中断库在最终批量版上只需一次嵌入调用，索引作业用时 5.15 秒，通过冷开及完整审计。规模并发与冻结评测仍待 #65 和 #27。[小库恢复][installed-recovery] · [中断库恢复][bulk-final] | RC2 与共同包对 K5 的两次独立冷读均得到词法水位 2,840,576、向量水位 2,807,808。小库受控用例另验证 patch 后的旧搜索版本被过滤，旧回执和原文仍可读。原规模完整发布及冻结任务中的撤回仍待 [#65][i65] 和 [#27][i27]。[K5][scale-now] · [小库用例][editor-history-fixture] · [回放结果][release-now] |
| [REQ-21][docs-spec-01-md-l37] 恢复与备份。持久确认、崩溃恢复、备份还原、磁盘满受控失败；不得静默丢失已确认写入。 | [#3][i3] [#4][i4] [#6][i6] [#7][i7] [#8][i8] [#17][i17] [#23][i23] [#24][i24] [#25][i25] [#65][i65] [#178][i178] | [崩溃和备份][tests-storage-rs] | [备份、恢复及故障结果][docs-storage-validation-md] | 局部通过。恢复、已确认写入和还原有单组件证据。#65 待在规定规模、冷开及故障矩阵验证。 | 共同包在数据、搜索和投递三种低盘场景通过检查。[低盘回执][guides] 它还恢复了 RC2 停滞的完整归档导入并完成冷读。[归档恢复][migration] 完整原库的磁盘满、崩溃、所有已确认写入及规定负载仍待 [#65][i65]。 |
| [REQ-22][docs-spec-01-md-l38] 迁移与退出。mempal 数据只读导入、幂等、来源与导入报告；中立格式导出，不强制继承旧实现。 | [#25][i25] [#26][i26] | [只读、幂等、增量][tests-support-mempal-incremental-rs] | [旧数据转换][docs-benchmarks-results-mvp025-mempal-final-readme-md] · [中立导入][neutral-import] | 局部通过。ed0ad0ee 下载件只读转换 29 张表、3,525,645 行，逐表摘要匹配，幂等重跑后归档与源库摘要均保持一致。688ab304 下载件另完成小库跨版本重放和中立备份恢复。最终发行附件仍待复测。[全源迁移][full-migration] · [跨版本重放][release-candidate] | 共同包从只读 Mempal 原库重新转换并幂等重跑。同一原库按历史转换时钟重放，五个文件逐字节匹配 #191 的输入。完整导入、重复导入、两份相同的导出和两次冷读保留 27,511 次提交及 1,687,022 个修订。发行附件待复测。[迁移][release-now] · [原生往返][migration] |
| [REQ-23][docs-spec-01-md-l39] 证据与评测。需求—Issue—测试—提交可追踪；必要运行数据不塞回主上下文；使用真实任务评测。 | [#1][i1] [#2][i2] [#3][i3] [#10][i10] [#11][i11] [#21][i21] [#22][i22] [#24][i24] [#27][i27] [#65][i65] [#181][i181] [#182][i182] | [冻结集合校验][scripts-check-reference-py] | [参考集和勘误][docs-evaluation-reference-v1-errata-1-readme-md] | 局部通过。已冻结 60 项和 10 组混淆意图。27 组的主调用方分别使用 98,312（Direct）与 67,556（Consult）token，54 份匿名回答待盲评。另 33 项原始输入返回权限拒绝，#65 仍需规模数据。[成对结果][pairs] · [逐项开销][caller-boundary] 60 个原始任务在两个分支共产生 120 份准入回执，没有产生新的模型答复。[冻结清单与结论][quality-preflight] | 共同候选源码的原生观察器重放 60 项、120 臂。每臂 27 项准入，33 项权限拒绝，V02 另缺前置。零外部模型调用。新成对答案、成本和 54 份历史答案的真人盲评仍待 [#27][i27]。[共同源码及 CI][frozen-inputs] |
| [REQ-24][docs-spec-01-md-l40] 可安装 MVP。安装、首次配置、四宿主连接、日常操作和恢复文档完整；最终验收以可运行产品及证据为准。 | [#1][i1] [#26][i26] [#182][i182] | [安装实物与 UID][scripts-check-daemon-command-py] | [本机安装版控制][docs-plan-progress-md-l186-l205] | 局部通过。Linux 首装及四宿主指南已有候选包回执。8fb2b3d 下载件完成升级、程序和配置回滚、失败存储保留与卸载后历史回读。#26 等待 #65 原规模实测，#28 等待正式发行附件重装。[安装记录][pkg] · [四宿主][release-candidate] · [升级与回滚][merged-install] | 共同包的干净 Pi 演练、四宿主安装指南和升级回滚已通过。[四宿主][guides] [#26][i26] 待原规模验收，[#28][i28] 待正式发行附件重装和持久数据读回。 |

## Issue 与合入提交

下表把每行的计划事项接到实际合入的 PR 和不可变提交。一个事项有多个 PR 时列出实现和独立验收所需的主要合入点。下表记录初版基线的祖先。[#12 已关闭][claude-close]。后续实测按对应候选包的提交和回执核对。

| 计划事项 | 已合入的 PR 与提交 |
| --- | --- |
| [#1][i1] | [PR 29][p29] [9c60f50][c29] |
| [#2][i2] | [PR 30][p30] [349431a][c30] |
| [#3][i3] | [PR 31][p31] [13065fc][c31] |
| [#4][i4] | [PR 32][p32] [95ff8f5][c32] |
| [#5][i5] | [PR 33][p33] [9b9f483][c33] |
| [#6][i6] | [PR 34][p34] [42035bd][c34] |
| [#7][i7] | [PR 35][p35] [960320a][c35] |
| [#8][i8] | [PR 36][p36] [a3d278d][c36] |
| [#9][i9] | [PR 37][p37] [a09d9d6][c37] |
| [#10][i10] | [PR 38][p38] [d566101][c38] · [PR 39][p39] [dc8e27c][c39] |
| [#11][i11] | [PR 40][p40] [19efca1][c40] |
| [#12][i12] | [PR 41][p41] [f98131c][c41] |
| [#13][i13] | [PR 42][p42] [d49be08][c42] |
| [#14][i14] | [PR 43][p43] [24eda5a][c43] |
| [#15][i15] | [PR 44][p44] [c43c087][c44] |
| [#16][i16] | [PR 45][p45] [bbce316][c45] |
| [#17][i17] | [PR 46][p46] [d64051e][c46] |
| [#18][i18] | [PR 47][p47] [2da9a2e][c47] |
| [#19][i19] | [PR 48][p48] [4609349][c48] |
| [#20][i20] | [PR 49][p49] [dc2134f][c49] |
| [#21][i21] | [PR 52][p52] [94b22af][c52] |
| [#22][i22] | [PR 53][p53] [554796b][c53] · [PR 69][p69] [2512229][c69] |
| [#23][i23] | [PR 54][p54] [6eb77a1][c54] · [PR 55][p55] [37d4d77][c55] |
| [#24][i24] | [PR 56][p56] [c059fda][c56] · [PR 63][p63] [8e14ee6][c63] · [PR 64][p64] [0a09888][c64] |
| [#25][i25] | [PR 57][p57] [3b6bf74][c57] · [PR 58][p58] [b37c613][c58] · [PR 59][p59] [31d4c61][c59] · [PR 60][p60] [fe30c78][c60] · [PR 61][p61] [235c409][c61] · [PR 62][p62] [a500d53][c62] · [PR 68][p68] [9f2ba15][c68] |
| [#65][i65] | [PR 66][p66] [9253a8b][c66] · [PR 67][p67] [b71b18d][c67] · [PR 70][p70] [63acf39][c70] · [PR 71][p71] [96e2b5f][c71] · [PR 72][p72] [c51f97b][c72] · [PR 73][p73] [1c6eed5][c73] · [PR 74][p74] [bf15768][c74] · [PR 75][p75] [a177d6e][c75] |
| [#26][i26] [#27][i27] [#28][i28] | 本基线无已验收的发行、参考模型终评或安装复测产物。 |

Pi 1.4.0 候选包演练在隔离存储和确定性本地协议响应下串联九步流程，包含真实软件编译、调查、重试和恢复。688ab304 下载件重跑了九步流程、四种独立宿主及四条交叉路径。[同包回执][release-candidate] · [单宿主九步回执](../benchmarks/results/mvp028-pi-rehearsal/README.md)

## 共同候选与历史验收范围

Linux 候选 `31e4e0bd` 的制品 `18353612022` 通过 16 次冷查询。Claude 终端初始化首次失败，补入同一提交的两个只读 Python 文件后，完整复测通过 16 项生命周期检查、16 条宿主路径、16 种调用组合和 9 个指南示例。升级、Linux 演练及两项实际计时测试通过。60 项冻结题中有 27 对可执行，33 对缺少登记输入。Grill 脚本覆盖了纠正与压缩后恢复。上述检查使用本地响应，真实模型用量和真人盲评仍待验证。[制品、哈希及各项结果][dec31-pkg]

该制品在同一块 SSD 上以 100 个客户端分别运行 512 MiB、1 GiB 和 2 GiB 三档，每档 1,800 秒，均未通过。关库后独立核对了全部 34,936 份已确认原文。另有 108 次写入未收到确认，其中 26 次已提交，82 次未找到载荷。512 MiB 档在区间内完成 17,947 次原文写入，低于 18,000 次的下限，写入 P95 为 7.637 秒。突发请求虽已核对，观测器却在外层作用域检查了属于下层的内存限制。三档均缺少完整的同步资源采样，发行仍受阻。[规模、突发及观测缺口][dec31-scale] · [临时文件回收][space-receipts]

`ad3bb9ec` 在修改历史后的原库完成同步并发布两个索引水位。Linux 下载件 `95e746a9` 在原始 50 GB 索引的 16 次冷查询中均把预期修订排在首位。该包还通过了安装回滚、真实时钟与原始数据库迁移。60 项冻结题的离线准入仍为 27 对可执行、33 对因权限拒绝，V02 另缺前序输入。54 份历史答复待真人盲评。[下载件及哈希][dec4-pkg] · [同步][dec4-sync] · [冷查询][dec4-cold] · [安装和时钟][dec4-install] · [迁移][dec4-migration] · [冻结题][dec4-inputs]

随后在同一 50 GB 库、2 GiB 档和两个作业槽上，各用 100 客户端测试一分钟。`b178e51` 和 `bcd3f17` 分别完成 50 和 72 次限时写入，要求为 600 次。写入 P95 分别为 97.27 和 103.72 秒，要求为 5 秒。每版各测一次，保留操作系统文件缓存。排空后逐项核对了两版全部 110 和 132 份写入回执。验收要求在 512 MiB 和 2 GiB 档各跑满 30 分钟。当时另计划测量 1 GiB 档。[成对试验][dec4-pair] · [发行待办](todo.md)

本地构建 `9c70d70` 在原库序号 1,899 上核对了同一组 100 条历史记录。2 GiB 档首次分页为 3,885 页，同进程重复读取均为 97 页。512 MiB 档的一次冷重开遇到 10 秒 IPC 超时。另一个冷进程在相同期限内用 7.224 秒完成。两次结果均保留。[历史分页与重试][dec4-hist]

在 `95e746a9` 上，四个宿主使用受控本地响应完成 16 次运行，其中 4 次为跨宿主调用。五次原文读取均逐字节匹配。该版 CI 覆盖 16 种 Caller × Runner 配对。[宿主与原文结果][dec4-hosts]

在本地构建 `40c65d1` 上，Pi 记录的纠正条件和假设可以由 Codex 读回。Grill 分组修复 `994ece8` 允许一次改正同题决定。合成测试覆盖了整组修订冲突、旧库读取、幂等重放和作用域检索。RC2 `cf018d04` 有真实模型运行记录。共同候选仍须验证无人值守决策、对后来用户反馈的纠正，以及在预算内通过跨宿主的五项行为检查。[条件与假设][dec4-correction] · [分组修复与验证][dec4-group] · [真实模型结果][rc2-workflow]

12 月 3 日的 Linux 候选包 `100e950a` 与产品合并提交 `33aa5d14` 同树。制品 15758131011 通过四宿主共 16 项本地观测、五次原文读取、升级回滚、Pi 单宿主九步演练与两个墙钟测试。先前候选包 `92bf98d5` 的 K5 冷开在 3.57 秒内返回配置与 daemon 状态，#193 已关闭。[共同包及哈希][current] · [宿主实测][current-hosts] · [安装、墙钟与 GB10][current-guides] · [配置冷读][current-cold] · [发行待办](todo.md)

在原始 50 GB 库上，修复前的 `92bf98d5` 曾连续读取 49.71 TB，未提交标量索引。`100e950a` 从 K6 续建并发布。独立冷开确认词法 11,564,715 行和 1,000,000 个向量均位于序号 23,209,885，四条原文读回一致。原生历史分页在序号 1,899 返回全部 100 个预期成员。随后，八个分区的 100,000 次编辑经两个原生进程逐项读回。编辑后同步在 512 MiB 档出现 IPC 握手超时，由 [#197][i197] 跟踪。[旧包读放大][current-scale] · [同包发布与分页读回][published-index] · [十万次历史编辑][verified-history]

12 月 3 日下载件 `ad3bb9ec` 与合并提交 `874e56cf` 同树。在 512/640 MiB 档，编辑后的同步耗时 24.193 秒，期间三次状态请求都成功。冷启动后读回成功任务，词法和向量水位均为 23,246,426。独立 Lance 读回核对了 16 条新修订，16 条旧修订和 16 次错误作用域查询均未命中。三类索引各覆盖全部 47,088 个现行片段。普通服务的首个冷搜索触发 OOM，计划的 16 条查询中只有 1 条发起，尚无已核验的终态。三档百客户端负载及其余恢复检查仍待完成。[同步与水位][tail-sync] · [物理读回][tail-proof] · [冷搜索问题][i199]

在 `100e950a` 的 60 道冻结题上，120 次离线准入得到 27 对可运行、33 对因缺少原始授权数据被拒，V02 另缺前置记录。历史 Consult 的预期状态命中为 0/27，54 份匿名答复仍待真人盲评。[逐题准入][current-quality]

在 `100e950a` 上，原始 SQLite 的 29 张表、3,525,645 行核对通过。同目录重跑保留了原回执和五个文件。两次独立原生导入、一次重复导入与两次导出保留了 27,511 个提交和 1,687,022 条修订。两次独立冷启动均读回原文与待审状态。另按 RC2 时钟重放，历史回执与五个文件逐字节相同。官方 Linux 作业中的十项产品回归分别在工作区与已安装的发行程序上通过。[迁移及回归验收][current-migration]

A5 进程退出前的采样为 500,573 行词法记录和 313,195 个向量。12 月 2 日独立冷开读到 500,621 行和 313,259 个向量，队列已空，四条原文与预期一致。原 WAL 及冷开后的作业都记录了 `INDEX_INTERRUPTED`。冻结评测的两臂各有 27 项准入和 33 项缺少获准输入，V02 另缺前置记录。仍无真人评审员为 54 份匿名答复评分。[A5 冷开与封存 WAL][a5-status] · [原样本准入记录][quality-preflight]

下列旧包结果保留原始范围和时间。#178 的批量索引与 #179 的四宿主原文采集已完成各自的工程验收。#184、#185 和 #186 均已合入；其中 [#185 的 PR 检查][workflow-ci] 与 [主线合并][workflow-merge] 分别对应 `8bea927` 和 `a399753`。[#178][i178] · [#179][i179]

- 四宿主运行结果已公开。冻结评测中 27 组均未命中预期 Consult 状态，其余 33 个任务已用原始输入逐一复查，得到 33 个权限拒绝，V02 另缺一个前置条件。尚缺这些任务当时获准的审阅输入。保留全部 60 项和 10 组意图对照，待真人盲评 54 份匿名答案。正式包另行验证 C02、H04 和 C03 的权限回归。[正式包回归][scope-regressions]。安全、覆盖率至少 90%、实质无关至多 10% 和调用开销均按冻结规则计分。依赖 Daybreak 的测试暂缓。[来源与权限读回](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-6987978368) · [宿主矩阵][hosts] · [冻结实测][pairs] · [原始范围][docs-plan-todo-md-l1632-l1654]
- 两次墙钟记录的路径不同。生产 daemon/provider 对 1605 秒延迟在 1605.030 秒成功，超时对照在 1700.001 秒失败。真实 pi 1.4.0 Runner 使用受控本地端点，1605 秒延迟在 1612.327485 秒成功，另有超时清理对照。69b007e 下载件又完成两条路径的独立重测，实测时间、原生进程和产物 SHA 见[候选包回执][integrated-clocks]。正式发行提交仍需逐项核对。[provider 原始结果][docs-providers-acceptance-md] · [pi Runner 长测][docs-benchmarks-results-mvp016-readme-md]
- 规模与恢复。[#65][i65] 承接 [#24][i24]。保留已公开的存储试验、受控内存与生产前缀成绩。全部 2,791 个批次的原文输入摘要与写入回执已对齐，共 50,001,003,051 字节。写入器正常退出，控制器在退出内存核验失败后终止，七个后续阶段均未执行。随后逐文件核对了停库的 9,045 份文件，正式包使用 512 MiB 配置打开完整原库，四条抽查原文均与源摘要一致。[全量输入及退出记录][full-input]。首次索引前，停库文件占用约为原文输入的 2.194 倍。11 月 25 日接受的全量索引目标序列为 23,119,806，次日控制器以状态 1 退出，最后持久记录仍为运行中。[磁盘占用](../benchmarks/production-scale.md#full-import-and-disk-use) · [接受与退出时刻][first-index-exit] · [停机后读回][first-index-state]。12 月 1 日 06:24 UTC，8fb2b3d 下载件续跑目标序列 23,152,769，已观测到词法 305,645 / 11,564,715 行、向量 125,182 / 1,000,000 行。[续跑回执][resumed-index]。该次续跑留下的验收项包括完整索引及独立物理读回、100,000 次历史编辑、三段 100 客户端负载（低、高档每段至少 30 分钟）、512/640、1024/1280、2048/2048 MiB 三档资源采样、吞吐与延迟、积压、降预算、冷开、磁盘满、崩溃恢复和正确性。[原始负载与门槛][docs-spec-08-md-l136-l154] · [生产样本范围][docs-benchmarks-production-scale-md]
- 发行。Linux 下载件已完成干净首装、升级、回滚、卸载、恢复和 Pi 九步演练。Debian 12 已用 `2df37ab3` 下载件核验 CLI 错误输出及三个低磁盘场景，#115 已关闭。`688ab304` 下载件已核对 28 页指南、144 个链接目标和 65 个代码块，并完成四个独立宿主及四条跨宿主路径的验证。[归档指南][archive-guide] · [同包验收][release-candidate]。8fb2b3d 下载件的安装路径和回滚见 REQ-24。#26 等待 #65 原规模验收。[Debian 12 回执][debian-abi] · [整合构建][linux-integrated]。#28 待同一发行提交通过完整矩阵、发布不可变标签与校验和，再从正式下载件重测。[候选包][pkg] · [九步演练](../benchmarks/results/mvp028-pi-rehearsal/README.md) · [发行要求][docs-spec-09-md-l64-l78]

## 已关闭事项复核

初版核对时原计划 28 项中 24 项已标为 COMPLETED。17 项的 GitHub 关闭记录列有 PR，另外 7 项（[#1][i1], [#2][i2], [#6][i6], [#7][i7], [#10][i10], [#20][i20], [#25][i25]）已按上表人工核对合入提交。额外关闭的 [#50][i50] 是测试监督修正，见 [PR 51][p51] [6319cb5][c51]。原计划目前有 25 项标为 COMPLETED。[#141][low-budget]、[#144][native-prune] 和 [#146][merged-storage] 的分项回归均已关闭。8fb2b3d 下载件在 64 个受测目录上共打开 128 次，清除 64 个过期孤立文件并保留 64 个新文件。剩余四个验收事项为 [#26][i26]、[#27][i27]、[#28][i28] 和 [#65][i65]。分项缺陷和当前状态见[开放事项](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues?q=is%3Aissue+is%3Aopen)。

[#24][i24] 于 2026-11-11 07:31 UTC 随 [PR 64][p64] 关闭，该 PR 交付软件准入和 worker 预留。08:28 UTC 创建的 [#65][i65] 保留了未满足的生产内存、规模及恢复门槛。[#12][i12] 在 [PR 41][p41] 合入后保持开放，直至 Claude 单宿主通过原生端到端验收，已于 11 月 18 日关闭。[关闭依据][claude]后续关闭以每个原始判据、实际测试环境和可读取回执为依据，分项合入应更新对应行并保留未通过项。

[docs-spec-09-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/09.md
[docs-spec-issues-mvp-028-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/issues/MVP-028.md
[docs-plan-issues-index-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/plan/issues-index.md
[main-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/44018016951
[baseline]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a177d6e23568b627ec9eef593d88289bc8634041
[i28]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28
[docs-spec-01-md-l17]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L17
[i1]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/1
[i26]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26
[tests-cli-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/cli.rs
[docs-benchmarks-storage-decision-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/storage-decision.md
[docs-spec-01-md-l18]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L18
[i10]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/10
[i16]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/16
[i27]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27
[docs-benchmarks-results-mvp016-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp016/README.md
[docs-spec-01-md-l19]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L19
[i7]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/7
[i11]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/11
[i12]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/12
[i13]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/13
[i14]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/14
[i15]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/15
[i21]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/21
[tests-adapter-context-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/adapter_context.rs
[docs-plan-progress-md-l206-l217]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/plan/progress.md#L206-L217
[docs-spec-01-md-l20]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L20
[i18]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/18
[tests-support-adapter-matrix-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/adapter_matrix.rs
[docs-spec-01-md-l21]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L21
[i17]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/17
[tests-capture-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/capture.rs
[docs-spec-01-md-l22]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L22
[i20]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/20
[tests-adapter-budget-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/adapter_budget.rs
[docs-spec-01-md-l23]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L23
[i5]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/5
[i19]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/19
[i25]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/25
[tests-domain-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/domain.rs
[docs-benchmarks-results-mvp019-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp019/README.md
[docs-spec-01-md-l24]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L24
[i9]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/9
[tests-support-daemon-retrieval-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_retrieval.rs
[docs-benchmarks-results-mvp017-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp017/README.md
[docs-spec-01-md-l25]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L25
[tests-support-daemon-grill-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_grill.rs
[docs-benchmarks-results-mvp018-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp018/README.md
[docs-spec-01-md-l26]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L26
[i22]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/22
[i23]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/23
[tests-support-daemon-review-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_review.rs
[docs-spec-01-md-l27]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L27
[i6]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/6
[tests-support-domain-history-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/domain_history.rs
[docs-plan-progress-md-l218-l226]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/plan/progress.md#L218-L226
[docs-spec-01-md-l28]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L28
[tests-support-daemon-editor-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_editor.rs
[docs-benchmarks-editor-acceptance-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/editor-acceptance.md
[docs-spec-01-md-l29]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L29
[tests-support-daemon-incident-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_incident.rs
[docs-benchmarks-incident-acceptance-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/incident-acceptance.md
[docs-spec-01-md-l30]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L30
[tests-support-daemon-notifier-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_notifier.rs
[docs-benchmarks-results-mvp023-final-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp023-final/README.md
[docs-spec-01-md-l31]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L31
[i2]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/2
[tests-config-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/config.rs
[docs-spec-01-md-l32]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L32
[i24]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/24
[i65]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65
[tests-support-runner-bridge-deadlines-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/runner_bridge_deadlines.rs
[docs-providers-acceptance-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/providers-acceptance.md
[docs-spec-01-md-l33]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L33
[i8]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/8
[tests-daemon-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/daemon.rs
[docs-plan-progress-md-l186-l205]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/plan/progress.md#L186-L205
[docs-spec-01-md-l34]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L34
[i3]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/3
[i4]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/4
[tests-storage-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/storage.rs
[docs-benchmarks-storage-evidence-matrix-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/storage-evidence-matrix.md
[docs-spec-01-md-l35]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L35
[tests-support-daemon-resources-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_resources.rs
[docs-benchmarks-results-mvp024-native-memory-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp024-native-memory/README.md
[docs-spec-01-md-l36]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L36
[tests-support-retrieval-regressions-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/retrieval_regressions.rs
[docs-spec-01-md-l37]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L37
[docs-storage-validation-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/storage-validation.md
[docs-spec-01-md-l38]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L38
[tests-support-mempal-incremental-rs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/mempal_incremental.rs
[docs-benchmarks-results-mvp025-mempal-final-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp025-mempal-final/README.md
[docs-spec-01-md-l39]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L39
[scripts-check-reference-py]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/scripts/check_reference.py
[docs-evaluation-reference-v1-errata-1-readme-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/evaluation/reference-v1-errata-1/README.md
[docs-spec-01-md-l40]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/01.md#L40
[scripts-check-daemon-command-py]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/scripts/check_daemon_command.py
[p29]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/29
[c29]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/9c60f50022a4d5b29338e8603e08153037926856
[p30]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/30
[c30]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/349431a350e9e4ae3364b126c4d2a7133dd37d22
[p31]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/31
[c31]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/13065fc84be7725a154dd1e2d6d82e0cee36bc8e
[p32]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/32
[c32]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/95ff8f5e15305a0b6520b772069bd4c28f978ae1
[p33]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/33
[c33]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/9b9f4837dd05b9ab91ea00d6614d7480279e7e92
[p34]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/34
[c34]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/42035bdb56a0ea8b76cc6f895042d151ad8c54dd
[p35]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/35
[c35]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/960320a5af2d8530d9b5f93cda1a93c82405fc66
[p36]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/36
[c36]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a3d278d9f3968d8ce6eacea79d946b0ed880e2ad
[p37]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/37
[c37]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a09d9d691840278e2905aa39808dabd01126c663
[p38]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/38
[c38]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/d5661016c3bfb057f4b01799035ef84c45d8450c
[p39]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/39
[c39]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/dc8e27cd4329dcbc41cdf37cf63a4eafcee548c2
[p40]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/40
[c40]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/19efca183484d71ee3a0dc6cdeb2f6b293a4cd1a
[p41]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/41
[c41]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/f98131cf71ce498e5708d517ea3a5ea2031efbc9
[p42]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/42
[c42]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/d49be08e90ff0af9520679471065c1a83434111a
[p43]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/43
[c43]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/24eda5a9bee2166777a77c71d29ed4cbca96e6cf
[p44]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/44
[c44]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/c43c087ab375c08b6a3195508e4e229070474f03
[p45]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/45
[c45]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/bbce3165c6a0aed91bd1ff4d5810724d0afae968
[p46]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/46
[c46]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/d64051e2b550bec90b06fd5b20b32f9430570bf0
[p47]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/47
[c47]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/2da9a2ec302b42d6b210210737a27e2dee4728a9
[p48]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/48
[c48]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/460934961009ff41ae1b3def573e81dda4fa7d0e
[p49]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/49
[c49]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/dc2134f92f0a99ded36df71d8284bf9046dd282d
[p52]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/52
[c52]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/94b22af5dcd367499b013cbdcbe1508eb8123aa1
[p53]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/53
[c53]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/554796bbfbd1be2b11e27e8a1c3798b661c89548
[p69]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/69
[c69]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/2512229320e7fab90cc2a587cf7643e71569eda1
[p54]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/54
[c54]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/6eb77a1345a5f46f245497ceae1e77f70b68b2bb
[p55]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/55
[c55]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/37d4d77ec4517d9a35eff7eb85704de6a656d739
[p56]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/56
[c56]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/c059fda030e1c7f5d4ec922f793088450c6bc4f0
[p63]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/63
[c63]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/8e14ee61c63b4dafe486e98ce5ca1f251f213001
[p64]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/64
[c64]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/0a098882b08a7f197c0483b81c1ffd9f1d81ef39
[p57]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/57
[c57]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/3b6bf74d57b275e154195571700d64406832c2d3
[p58]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/58
[c58]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/b37c6134d98bcce0a3d5b973e95564f62e92d48e
[p59]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/59
[c59]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/31d4c61ecf6672ae52e3b84bbd00b630bceed3f8
[p60]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/60
[c60]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/fe30c78169fbf87bfa47cf06912b7c64d3a418b3
[p61]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/61
[c61]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/235c409e8c79766cef84da193d7f6b8338157d58
[p62]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/62
[c62]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a500d531b7a02c575a593a1cbad37b93dcf8cb0a
[p68]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/68
[c68]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/9f2ba152529a796383204a8a98dd89a5c6af6616
[p66]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/66
[c66]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/9253a8b799421db3893e0e67dd2cfb55ca8c4b79
[p67]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/67
[c67]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/b71b18d9b959c4b2214405da812570ff1d39d772
[p70]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/70
[c70]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/63acf39d2138bc582ee746b6eefede970fd3f8cc
[p71]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/71
[c71]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/96e2b5f07f1dea0289f82d88bc89b43c754d4fc1
[p72]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/72
[c72]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/c51f97b1b0eb36d3e6d3b254cf1b8eebc04c57c2
[p73]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/73
[c73]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/1c6eed5d35569cd3f7427853fd0f0a0a47ac6275
[p74]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/74
[c74]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/bf1576828c2797f28f702370857b8bbc523e515e
[p75]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/75
[c75]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a177d6e23568b627ec9eef593d88289bc8634041
[docs-plan-todo-md-l1632-l1654]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/plan/todo.md#L1632-L1654
[docs-spec-08-md-l136-l154]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/08.md#L136-L154
[docs-benchmarks-production-scale-md]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/production-scale.md
[docs-spec-09-md-l64-l78]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/spec/09.md#L64-L78
[i50]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/50
[p51]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/51
[c51]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/6319cb54d6ea37f07ef2d5648dde5a1da629b20e
[no-hint]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_codex.rs#L130
[short-hint]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/tests/support/daemon_pi.rs#L56
[codex-host]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/adapters/codex-0.164.0/README.md
[hermes-host]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/adapters/hermes-0.22.5/README.md
[pi-host]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/adapters/pi-1.4.0/README.md
[neutral-import]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/docs/benchmarks/results/mvp025-neutral-import-final/README.md

[claude]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/12#issuecomment-6986770692
[fork]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/102
[hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/98
[wall]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/94
[pkg]: ../benchmarks/results/mvp026-linux-package/README.md
[pairs]: ../benchmarks/results/mvp027/terminal-pairs-r2.json.gz

[caller-boundary]: ../benchmarks/results/mvp027/caller-boundary-r1.json
[integrated-clocks]: ../benchmarks/results/mvp028-pi-rehearsal/integrated-wall-clock-r1.json
[installed-recovery]: ../benchmarks/results/mvp024-storage-pressure/installed-recovery-69b007e.json
[debian-abi]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/115#issuecomment-6994234461
[queue-ranks]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-6994285222
[linux-integrated]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/44417496377

[scope-regressions]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-6996836860
[full-input]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7168165199
[archive-guide]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-6996163976
[release-candidate]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-6997255557
[claude-close]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/12#issuecomment-6986786754
[merged-storage]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/146#issuecomment-7211709830
[threshold-tradeoff]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7211133424
[low-budget]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/141#issuecomment-7210245655
[full-migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-6996205438
[merged-install]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7211715962
[first-index-state]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7210387622
[resumed-index]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7302834890
[native-prune]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/145#issuecomment-7211283316
[first-index-exit]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7210256229
[calibration-closure]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7305986771
[grill-decision]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7304454795
[calibration-actions]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7305388679

[i178]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178
[i179]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/179
[i180]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180
[i181]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181
[i182]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182
[historic-todo]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/41eabef8e7fde1fe350508e2f782a9e8c10eb909/docs/plan/todo.md
[turn-proof]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/179#issuecomment-7337950133
[quality-preflight]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7337420671
[bulk-prefix]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178#issuecomment-7336689941
[a5-status]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7338986169
[original-grill]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153
[grill-codex]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7314042743
[bulk-final]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178#issuecomment-7341098246
[workflow-trials]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7341041432
[workflow-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46849913990
[workflow-merge]: https://github.com/RyderFreeman4Logos/akasha-otsuge/commit/a3997537acb634dce1ed39eb09d0c4bd6a778077

[frozen]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7353916778
[artifact]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46926679031/artifacts/15636321955
[frozen-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46934051012
[rc2-workflow]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[frozen-inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7353485267
[scale-now]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7354854101
[guides]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7354855745
[host-routes]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7354857560
[migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/191#issuecomment-7353873455
[range-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/189#issuecomment-7355624615
[release-now]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7354944000
[source-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46926679031/job/143623382027
[i193]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193
[range-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/5415c93301d4374f5dc56e69e67b9aff56af9291/tests/support/daemon_retrieval.rs#L341-L562
[lineage-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/eaea16aaedb489385b2a404a3225294572641e4d/tests/support/daemon_claude.rs#L224-L246
[delegate-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/eaea16aaedb489385b2a404a3225294572641e4d/tests/support/daemon_codex.rs#L658
[offline-vector-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/eaea16aaedb489385b2a404a3225294572641e4d/tests/support/daemon_retrieval.rs#L738-L842
[editor-history-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/eaea16aaedb489385b2a404a3225294572641e4d/tests/support/daemon_editor.rs#L482-L610
[editor-conflict-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/eaea16aaedb489385b2a404a3225294572641e4d/tests/support/daemon_editor.rs#L933-L1011
[adopt-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/5415c93301d4374f5dc56e69e67b9aff56af9291/tests/fixtures/pi/1.4.0/check_release_rehearsal.py#L280-L300
[incident-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/5415c93301d4374f5dc56e69e67b9aff56af9291/tests/fixtures/pi/1.4.0/check_release_rehearsal.py#L313-L427
[notification-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/5415c93301d4374f5dc56e69e67b9aff56af9291/tests/fixtures/pi/1.4.0/check_release_rehearsal.py#L430-L499
[reload-fixture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/5415c93301d4374f5dc56e69e67b9aff56af9291/tests/fixtures/pi/1.4.0/check_release_rehearsal.py#L210-L249
[current]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7387792004
[current-hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7389742303
[current-guides]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7388577530
[current-scale]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7384989374
[current-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193#issuecomment-7384741188
[current-quality]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7387909962
[current-migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7390082719
[published-index]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7389847028
[verified-history]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7390415660
[i197]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197
[tail-sync]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197#issuecomment-7392850168
[tail-proof]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/198#issuecomment-7393043443
[i199]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/199
[dec31-pkg]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-8264240580
[dec31-scale]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-8266255871
[space-receipts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/221#issuecomment-8268705893
[dec4-pkg]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7395136459
[dec4-sync]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197#issuecomment-7395125736
[dec4-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/199#issuecomment-7395120948
[dec4-install]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7395658020
[dec4-migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7398111206
[dec4-inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7395053070
[dec4-pair]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7404739606
[dec4-hist]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7405078192
[dec4-hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7395324501
[dec4-correction]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7402000545
[dec4-group]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/215
