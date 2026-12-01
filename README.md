# akasha-otsuge

A local, traceable memory system for coding agents, written in Rust.

Claude Code、Codex、Hermes Agent 和 pi 可以从原始记录找回以前的决定、当时的依据，以及用户后来改了什么。

**grillme（无人值守的 Auto-Grill）** 用于委托尚未定案的设计问题。你可以选用宿主支持的前沿模型。提问、提案和复核可以使用同一 CLI 的隔离会话，也可以分给不同的 CLI。讨论有共享预算，可以续接。启用自动策略后，主 Agent 可以依据原文选定方案。记录注明这项工作决定由 Agent 受托作出（`delegated_approved`），并保留假设、适用条件和反对理由。[从本轮请求发起讨论](docs/grill.md#start-from-the-current-request) · [记录工作决定](docs/grill.md#record-an-agents-working-decision)

如果结果偏离你的偏好，直接在会话里说明要改什么、适用于哪里。主 Agent 可以从本轮调用取得纠正原文，更新已有决定。后续会话按主题和项目范围查找当前修订。[纠正操作](docs/editor.md#apply-a-correction-from-the-current-conversation) · [在后续任务中使用修订](docs/editor.md#use-the-corrected-decision-in-later-work)

在一个合成案例中，Grok 4.7 先选了 JSON。模拟用户随后要求运营表格用带 `key/value` 表头的 TSV，应用客户端继续用 JSON。测试提供了已采集的纠正原文引用，主 Agent 据此修订了决定。另一段会话历史经过三次受控压缩后，主 Agent 检索到例外并写了代码。原有指标和新增可选指标在两个调用方的四项测试均通过。后续的 Pi 实测只给了自然语言纠正，主 Agent 自行找到原文并写入新修订，最终回复超出了预设 token 预算。[下游实测](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7305986771) · [本轮原文与用量](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/167#issuecomment-7312060251)

Linux 用户可查阅[二进制包安装、升级与卸载](docs/linux-install.md)，并在其中选择自己的宿主 CLI。

**当前处于 MVP 验收阶段。** Linux 候选包已验证四种宿主独立运行和代表性的跨宿主调用。模型质量、50 GB 规模及最终发布仍在验收。CLI 名称为 `akasha-otsuge`，对应规格中的 `mem`。[当前进度](docs/plan/todo.md) · [原始 28 项计划](docs/plan/issues-index.md) · [规格快照](docs/spec/README.md) · [daemon 与管理 CLI](docs/daemon.md)

构建与验证见 [开发说明](docs/development.md)。配置库的版本切换、资源准备与时间预算见 [配置契约](docs/configuration.md)。

权威存储库提供原子修订、持久幂等回执和独立备份恢复，并区分可信输入、机器候选和精确版本的人审。[存储说明](docs/storage.md) · [来源与采纳规则](docs/domain.md)

[中立归档](docs/neutral-archive.md)支持已停止库的导出、空库导入及重复导入，保留 JSON、原始 blob、修订关系和回执。[mempal 只读迁移](docs/mempal-migration.md)将 schema21/fork28 快照转成原文、未验证候选和保留全部字段的证据，支持转换中断恢复。[增量历史](docs/neutral-archive.md#incremental-histories)

[历史与召回回执](docs/history.md)提供跨重启的 as-of 状态、固定时点分页和实际输出字节归档，并在 CLI/IPC 读取时复核当前权限。

[采集与恢复协议](docs/capture.md)保存原始字节、规范化事件和分支/压缩关系，提供有界离线 reconcile 组件命令及可查询的缺失状态。

[模型调用](docs/providers.md)通过持久 job 调用独立的 text、embedding 和 reranker 配置，记录分层时间预算；具体兼容性和长测证据见 [#9](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/9)。

[磁盘检索与渐进原文读取](docs/retrieval.md)提供中英文关键词、向量混合召回、重排和实际回执，并明确索引进度、来源范围及降级状态。

[异步候选提取](docs/extraction.md)支持配置的文本模型或已有 CLI 认证，保留原文引用、条件和候选权限，并提供持久恢复与索引重建。

[审核队列与人工校准](docs/review.md)提供独立 review 状态、精确版本的确认/修改/否决，以及三种生效策略和 scope 内的 taste 优先规则。

[外部 Memory Editor](docs/editor.md)使用配置的 Runner 调查证据，提交范围受限的版本补丁，并保留原文、修订审计和旧召回回执。

[执行结果与命令 wrapper](docs/outcomes.md)关联 run、召回回执、未提交工作区、产物及完整日志，区分曝光、报告和因果证据。

[失败与维护调查](docs/incidents.md)对显式信号去重并计算优先级，通过已有 Runner 读取证据，按授权修订指定版本或保留 review。

[通知收件箱与 stdio 插件](docs/notifications.md)提供持久投递、退避重试、分页、独立 ack、事件合并和优先级升级；附可运行的文件插件，投递遵循当前渠道配置与读取权限。

[宿主公共契约](docs/adapters.md)定义持久调用绑定、受限上下文读取、Runner 终态与共享预算。[固定参考集及勘误](docs/evaluation/reference-v1-errata-1/README.md)保存 60 项任务与模型质量评测规则。

公开仓库按用户要求采用 [Apache-2.0](LICENSE)。[来源与许可证核查](docs/provenance.md)记录迁移边界。
