mod app_server;
mod cloud;
mod computer_control;
mod conversation_usage;
mod desktop_launch;
mod extension_install;
mod harness_extensions;
mod harness_settings;
mod kei_failover;
mod kei_import;
mod local_mcp;
mod mcp_server;
mod model_receipts;
mod model_service;
mod project_command;
mod sim_optimizer;
mod team_budget;
mod team_editions;
mod team_estimate;
mod team_impact;
mod team_inbox;
mod team_output;
mod team_planner;
mod team_queue;
mod team_result_diff;
mod team_revision;
mod team_revision_changes;
mod team_service;
mod web_access;
mod web_host;
mod web_launch;
mod web_legacy;
mod workspace_settings;

use cloud::CloudProvider;

use anyhow::{Context, Result};
use aris_core::{
    api_key_status, check_command, clear_api_key, load_features, load_mcp, load_policy_file,
    load_settings, merge_policies, register_builtin_tools, register_learn_tools,
    resolve_api_key_for_backend, save_api_key, save_features, save_mcp, save_settings, strictest,
    AgentEvent, AgentEventContext, AgentLoop, AppConfig, ApprovalPolicy, EventStore,
    ModelOptimizationMode, PermissionMode, Runtime, SandboxMode, Session, TaskRecord, TaskState,
    APPROVAL_HELP, PERMISSION_HELP, SANDBOX_HELP,
};
use aris_fs::{FsService, PathGuard, PathGuardConfig};
use aris_llm::{DeepSeekClient, LlmBackend};
use aris_plugin::{install_plugin_from_path, register_plugin_tools_with_weights, PluginRegistry};
use aris_skill::{register_skill_tools_with_weights, SkillCatalog};
use aris_tools::ToolRegistry;
use aris_tui::{run_tui, TuiOptions};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, shells};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(
    name = "aris",
    about = "ARIS — agent harness for hosted and local models (TUI + CLI + Web + Desktop)",
    long_about = "\
ARIS is a general-purpose multi-agent harness with KEI model profiles and shared artifact handoffs.

  aris                 interactive TUI (default)
  aris \"fix bugs\"     TUI and auto-send prompt
  aris exec <prompt>   one-shot / CI run  (alias: e)
  aris exec-resume     resume session non-interactively
  aris project create <dir>    create or register a project
  aris project open <dir>      open its latest chat in the TUI
  aris project budget          view or adjust this project's shared budget
  aris project balance         view KEI balances (--refresh to query KEI)
  aris chat [message]          continue this project's chat (--new to start another)
  aris usage --session <ID>    inspect local session usage (or --team <ID>)
  aris usage --project         project usage by conversation, agent and model
  aris resume --last   continue last session
  aris doctor          local diagnostics
  aris login           save API key
  aris web             serve the local Harness web app
  aris app             open the native Windows desktop app
  aris computer        configure isolated browser tools or open a JSON session

Inside the TUI, type /help for formatted slash-command help.
Global flags: -m/--model, -s/--sandbox, -a/--ask-for-approval, -c/--config-override,
  --add-dir, -C/--cd, --yolo, --enable/--disable, --search, --permissions, --workspace,
  --permissions, --workspace
"
)]
struct Cli {
    #[arg(long, global = true)]
    workspace: Option<PathBuf>,

    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Override model for this invocation (e.g. deepseek-v4-flash)
    #[arg(short = 'm', long, global = true)]
    model: Option<String>,

    /// OpenAI-compatible backend preset (deepseek|ollama|llama_cpp|vllm|sglang|litellm|localai|tgi|mlx_lm|lm_studio)
    #[arg(long, global = true)]
    backend: Option<String>,

    /// Force model optimization branch: auto|small|standard|off
    #[arg(long = "model-optimization", global = true)]
    model_optimization: Option<String>,

    /// Explicit model parameter count in billions (overrides model-id inference)
    #[arg(long = "model-size-b", global = true)]
    model_size_b: Option<f32>,

    /// Override permission mode for this invocation (read-only|auto|full-access)
    #[arg(long, global = true)]
    permissions: Option<String>,

    /// Sandbox mode: read-only | workspace-write | danger-full-access
    #[arg(short = 's', long, global = true)]
    sandbox: Option<String>,

    /// Approval policy: never | on-request | untrusted
    #[arg(short = 'a', long = "ask-for-approval", global = true)]
    ask_for_approval: Option<String>,

    /// Override config key=value (repeatable). Known keys: model, backend, thinking, permissions
    #[arg(short = 'c', long = "config-override", global = true)]
    config_override: Vec<String>,

    /// Extra writable/readable dirs (repeatable)
    #[arg(long = "add-dir", global = true)]
    add_dir: Vec<PathBuf>,

    /// Change working directory before boot
    #[arg(short = 'C', long = "cd", global = true)]
    cd: Option<PathBuf>,

    /// Bypass approvals and use danger-full-access sandbox
    #[arg(long, global = true)]
    yolo: bool,

    /// Alias of --yolo
    #[arg(long = "dangerously-bypass-approvals-and-sandbox", global = true)]
    dangerously_bypass: bool,

    /// Enable feature flag(s) for this invocation
    #[arg(long, global = true)]
    enable: Vec<String>,

    /// Disable feature flag(s) for this invocation
    #[arg(long, global = true)]
    disable: Vec<String>,

    /// Enable live web search for this session
    #[arg(long, global = true)]
    search: bool,

    /// Optional prompt when no subcommand — opens TUI and auto-sends
    #[arg(value_name = "PROMPT")]
    prompt: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug, Clone)]
enum Commands {
    /// Create, list or open a project, manage its shared budget and view KEI balances
    Project {
        #[command(subcommand)]
        action: project_command::ProjectCmd,
    },
    /// Manage the current project's long-term notes without starting a model
    Memory {
        #[command(subcommand)]
        action: project_command::MemoryCmd,
    },
    /// Continue this project's chat (interactive without a message)
    Chat {
        message: Option<String>,
        /// Start a separate conversation in this project
        #[arg(long, conflicts_with = "session")]
        new: bool,
        /// Continue a particular project chat by id, unique prefix or title
        #[arg(long)]
        session: Option<String>,
        /// Emit NDJSON for a non-interactive message
        #[arg(long, requires = "message")]
        json: bool,
    },
    /// 查看会话、单轮对话或团队用量。默认只读当前项目的本地回执和缓存价目表
    Usage(conversation_usage::Args),
    /// Show provider-reported prompt cache use in this workspace
    CacheStats {
        /// Report only this session
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect the requested and returned model identifiers for each provider receipt
    Receipts {
        #[arg(long)]
        session: Option<String>,
        /// Include each HTTP attempt, including rejected routes and cancellations
        #[arg(long)]
        attempts: bool,
        /// Select the exact turn, including all its HTTP attempts
        #[arg(long)]
        turn: Option<String>,
        /// Show only confirmed assigned/requested or requested/reported differences
        #[arg(long)]
        mismatched: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect the latest post-task workflow review and its history.
    Reviewer {
        #[arg(long, group = "subject")]
        team: Option<String>,
        #[arg(long, group = "subject")]
        task: Option<String>,
        #[arg(long, group = "subject")]
        session: Option<String>,
    },
    /// Create, execute and inspect multi-agent workflows
    Team {
        #[command(subcommand)]
        action: TeamCmd,
    },
    /// Discover the exact model IDs currently available through KEI
    Models,
    /// 查看 KEI 线路状态，设置备用顺序或手动解除冷却
    Failover(kei_failover::Args),
    /// Isolated browser contexts and page mice shared with web and desktop (opt-in)
    Computer {
        #[command(subcommand)]
        action: ComputerCmd,
    },
    /// Serve the local Harness web app with real sessions, skills and plugins
    Web {
        #[arg(long, default_value_t = 8770)]
        port: u16,
        /// Override frontend assets (default: installed share/aris/web, then ./web/dist)
        #[arg(long)]
        assets: Option<PathBuf>,
        /// Print the URL without automatically opening a browser window
        #[arg(long)]
        no_open: bool,
    },

    /// Interactive TUI (default) — boots even without API key
    Tui {
        #[arg(long)]
        session: Option<String>,
    },
    /// One-shot headless task
    Headless {
        prompt: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// Run a one-shot task (same as headless)
    #[command(visible_alias = "e")]
    Exec {
        prompt: String,
        #[arg(long)]
        session: Option<String>,
        /// Require a nonempty local output at this workspace-relative path. Repeat for multiple files.
        #[arg(long = "require-file", value_name = "PATH")]
        require_file: Vec<String>,
        /// Emit NDJSON agent events on stdout
        #[arg(long)]
        json: bool,
        /// Write the final assistant message to this file
        #[arg(long)]
        last_message_file: Option<PathBuf>,
    },
    /// Resume a ARIS session non-interactively
    #[command(name = "exec-resume", allow_missing_positional = true)]
    ExecResume {
        /// Session id (or unique prefix)
        id: Option<String>,
        /// Resume the most recent session
        #[arg(long)]
        last: bool,
        /// Prompt to send after resume
        prompt: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        last_message_file: Option<PathBuf>,
    },
    /// Fork a session and open it in the TUI
    Fork {
        /// Session id (or unique prefix / name)
        id: Option<String>,
        /// Fork the most recent active session
        #[arg(long)]
        last: bool,
    },
    /// Archive a session
    Archive { session: String },
    /// Unarchive a session
    Unarchive { session: String },
    /// Delete a session
    Delete {
        session: String,
        #[arg(long)]
        force: bool,
    },
    /// Persist the active LLM API key (alias of `config set-api-key`)
    Login {
        /// API key value (or omit to read from stdin)
        key: Option<String>,
    },
    /// Clear stored API key
    Logout,
    /// Manage MCP server registry
    Mcp {
        #[command(subcommand)]
        action: McpCmd,
    },
    /// Manage feature flags
    Features {
        #[command(subcommand)]
        action: FeaturesCmd,
    },
    /// Print diagnostic report (paths, credentials, features, mcp, …)
    Doctor,
    /// Print shell completion script
    Completion {
        /// Shell: bash, zsh, fish, or powershell
        shell: String,
    },
    /// Review working tree / commit via a headless agent turn
    Review {
        /// Focus on uncommitted changes (default when no scope flags)
        #[arg(long)]
        uncommitted: bool,
        /// Diff against this base ref (e.g. main)
        #[arg(long)]
        base: Option<String>,
        /// Review a specific commit SHA
        #[arg(long)]
        commit: Option<String>,
        /// Optional extra review instructions
        prompt: Option<String>,
    },
    /// How to update aris (no self-update binary)
    Update,
    /// Run a shell command (stdout/stderr printed; PathGuard does not wrap OS exec)
    Sandbox {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Manage local, auditable ARIS task artifacts.
    Cloud {
        #[command(subcommand)]
        action: Option<CloudCmd>,
    },
    /// JSON-RPC 2.0 app-server over stdio or TCP.
    #[command(name = "app-server")]
    AppServer {
        #[arg(long)]
        listen: Option<String>,
    },
    /// Long-running remote-control compatible supervisor.
    #[command(name = "remote-control")]
    RemoteControl {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Open the native Windows desktop app with real Harness sessions and tools
    App {
        /// Prefer this port (default: reuse 8770 for this workspace or select a free port)
        #[arg(long)]
        port: Option<u16>,
        /// Override frontend assets
        #[arg(long)]
        assets: Option<PathBuf>,
        /// Open and close a real native window, reporting whether the page loaded
        #[arg(long, hide = true)]
        smoke_test: bool,
    },
    /// Run the durable scheduler until Ctrl+C.
    Daemon {
        /// Status output interval in seconds.
        #[arg(long, default_value_t = 5)]
        interval: u64,
        /// Emit one JSON status object per interval.
        #[arg(long)]
        json: bool,
    },
    /// Read durable protocol events from the local event log.
    Events {
        /// Return events with sequence greater than this value.
        #[arg(long, default_value_t = 0)]
        after: u64,
        /// Maximum number of events to print.
        #[arg(long, default_value_t = 500)]
        limit: usize,
        /// Emit one JSON array instead of pretty text.
        #[arg(long)]
        json: bool,
        /// Keep waiting for new events until Ctrl+C.
        #[arg(long)]
        follow: bool,
        /// Long-poll interval used by --follow.
        #[arg(long, default_value_t = 30_000)]
        wait_ms: u64,
    },
    /// Run aris as an MCP server over stdio
    #[command(name = "mcp-server")]
    McpServer,
    /// Apply a local cloud artifact through PathGuard.
    Apply {
        /// Artifact id, stored artifact JSON path, or raw patch path.
        artifact: Option<String>,
        /// Validate and show the plan without writing files.
        #[arg(long)]
        dry_run: bool,
        /// Emit a machine-readable JSON result.
        #[arg(long)]
        json: bool,
        /// Optional TCP app-server address used to fetch the artifact.
        #[arg(long, env = "ARIS_APP_SERVER")]
        server: Option<String>,
    },
    /// Check execpolicy rule files
    Execpolicy {
        #[command(subcommand)]
        action: ExecpolicyCmd,
    },
    /// Debug helpers (models list, prompt projection)
    Debug {
        #[command(subcommand)]
        action: DebugCmd,
    },
    /// Configure credentials and show status
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Resume a saved interactive session in the TUI
    Resume {
        /// Session id (or unique prefix)
        id: Option<String>,
        /// Resume the most recent session
        #[arg(long)]
        last: bool,
        /// List sessions instead of opening the TUI
        #[arg(long)]
        all: bool,
    },
    Plugin {
        #[command(subcommand)]
        action: PluginCmd,
    },
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
    /// List or inspect persisted sessions
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
    /// Inspect and resume durable long-running tasks.
    Task {
        #[command(subcommand)]
        action: TaskCmd,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum TeamCmd {
    /// Ask the admin to answer or orchestrate work, then wait for the result
    #[command(
        after_help = "新建团队时可设置上限。--id 和 --last 沿用已有预算，修改请用 aris team budget <团队ID>。"
    )]
    Admin {
        message: String,
        /// Continue an existing team, preserving its configured roles
        #[arg(long, group = "existing_team", conflicts_with = "team_limits")]
        id: Option<String>,
        /// Continue the team most recently addressed in this project
        #[arg(long, group = "existing_team", conflicts_with_all = ["id", "team_limits"])]
        last: bool,
        /// Pin the admin to a configured KEI model profile
        #[arg(long)]
        profile: Option<String>,
        /// Use only the roles already configured for this team
        #[arg(long, requires = "existing_team")]
        existing_roles_only: bool,
        #[command(flatten)]
        budget: team_budget::LimitFlags,
        #[arg(long, value_enum)]
        output: Option<team_output::Format>,
    },
    /// Plan a team from a natural-language goal using a configured KEI model
    Plan {
        goal: String,
        #[arg(long)]
        profile: Option<String>,
        /// Execute the generated team and wait for its result
        #[arg(long)]
        run: bool,
        #[arg(long, value_enum, requires = "run")]
        output: Option<team_output::Format>,
    },
    /// Create a workflow from a JSON specification
    #[command(after_help = "预算可通过文件里的 budget 对象或命令行指定，二者选一。")]
    Create {
        file: PathBuf,
        #[command(flatten)]
        budget: team_budget::LimitFlags,
    },
    /// 查看或替换团队的累计请求、Token 和预估费用上限
    Budget(team_budget::Args),
    /// 预览或恢复失败的泳道，保留已完成的成果和原会话
    Recover(team_service::recovery::Args),
    /// 查看泳道恢复历史，按批次核对重试用量和 KEI 费用
    RecoveryHistory(team_service::recovery_history::Args),
    /// 评价角色交付与临时协助，查看本项目分工经验、搭档和协助者记录
    Feedback(team_service::feedback::Args),
    /// 在创建任务前查看哪些 KEI 模型可用美元预算
    Prices {
        /// 匿名刷新 KEI 公开价。默认仅读取本地缓存
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    List,
    /// 查看团队 JSON、选模记录或协作分担记录
    Get {
        id: String,
        /// 只读查看各角色的选模依据和派工时的线路负载
        #[arg(long)]
        choices: bool,
        /// 只读查看动态分担建议、实际邀请与开工交付耗时
        #[arg(long, conflicts_with = "choices")]
        assists: bool,
        /// 以 JSON 输出分担记录
        #[arg(long, requires = "assists")]
        json: bool,
    },
    /// 预览成果变更影响的角色、重跑顺序和版本号
    Impact {
        id: String,
        /// 输出完整 JSON，包含各角色的会话、运行记录和变更依据
        #[arg(long)]
        json: bool,
    },
    /// 找出项目记忆变更后需要更新或核对的团队交付
    #[command(after_help = "查看收到这条记忆的历史回答，请运行 aris memory impact <MEMORY_ID>")]
    MemoryImpact {
        /// 用 aris memory list 或 aris memory history 查看完整记忆 ID
        #[arg(value_name = "MEMORY_ID")]
        id: String,
        /// 输出包含团队、角色、文件和引用版本的 JSON
        #[arg(long)]
        json: bool,
    },
    /// 对比接收会话读到的原稿与原作者的当前交付
    #[command(
        after_help = "在 aris memory impact <MEMORY_ID> --via-results 中查看接收会话、轮次和成果编号。只核对本地记录，不派工。"
    )]
    ResultDiff {
        /// 读取成果的会话
        session_id: String,
        /// 读取成果的轮次
        turn_id: String,
        /// 原稿的 result_id
        result_id: String,
        /// 输出完整原稿、可用的当前稿与重读记录
        #[arg(long)]
        json: bool,
    },
    /// 从交付作者查找本项目内读过这份成果的会话，区分当前稿和历史稿
    #[command(after_help = "用 aris team get <TEAM_ID> 查看角色 ID。只读本地记录，不启动任务。")]
    ResultReaders {
        team_id: String,
        agent_id: String,
        /// 包含发布版本和每个会话最近一次读取的定位信息
        #[arg(long)]
        json: bool,
    },
    /// 按原稿和发布轮次汇总作者的跨团队协商，包括已采纳和已结束的讨论
    ResultEditions(team_editions::Args),
    /// 按已采纳的意见生成原作者修订清单，预览后加 --send 执行
    ReviseEdition(team_revision::Args),
    /// 核对一次修订的派工底稿、交付版本和每条意见对应的原文位置
    RevisionChanges(team_revision_changes::Args),
    /// 按原作者预览一轮交付核对清单，查看派工进度或确认发送
    ReviewFixes {
        team_id: String,
        review_id: String,
        /// 确认预览编号。省略时只读取本地复盘
        #[arg(long, value_name = "PREVIEW_ID", requires = "item")]
        send: Option<String>,
        /// 选择原清单中的待核对编号，多选可重复传入
        #[arg(long, value_name = "ITEM_ID", requires = "send")]
        item: Vec<String>,
    },
    /// 查看当前项目有哪些跨团队问题待答复或待确认
    ResultInbox(team_inbox::List),
    /// 给当前这条待办加优先标记或设定提醒，不启动任何角色
    ResultReminder(team_inbox::Change),
    /// 查看一个角色的跨团队成果协商和双方原文，不启动任务
    ResultThreads {
        team_id: String,
        agent_id: String,
        /// 只看指定待办，需同时给出收件箱中的末条消息
        #[arg(long, requires = "message_id")]
        tunnel_id: Option<String>,
        /// 待答复或确认的末条消息，变化后需重新打开收件箱
        #[arg(long, requires = "tunnel_id")]
        message_id: Option<String>,
        /// 输出完整的协商记录、交付和消息 ID
        #[arg(long)]
        json: bool,
    },
    /// 按上次交付用量预估受影响角色的 KEI 费用，不启动任务
    Estimate {
        /// 团队 ID。跨团队可使用 --memory、--inbox 或 --accepted
        #[arg(
            value_name = "TEAM_ID",
            required_unless_present_any = ["memory", "inbox", "accepted"],
            conflicts_with_all = ["memory", "inbox", "accepted"]
        )]
        id: Option<String>,
        /// 按这条记忆影响的各团队完整更新计划汇总
        #[arg(long, value_name = "MEMORY_ID", conflicts_with_all = ["inbox", "accepted"])]
        memory: Option<String>,
        /// 跨记忆汇总待审中心所有可直接更新的团队，每个团队只计一次
        #[arg(long, group = "estimate_batch")]
        inbox: bool,
        /// 仅预估已采纳交付建议涉及的团队，包含团队全部待更新角色
        #[arg(long, group = "estimate_batch")]
        accepted: bool,
        /// 在 --inbox 或 --accepted 中选择团队，可重复，按计划顺序列出
        #[arg(
            long,
            value_name = "TEAM_ID",
            requires = "estimate_batch",
            conflicts_with_all = ["id", "memory"]
        )]
        team: Vec<String>,
        /// 使用已配置的 KEI Key 核对上次用量日志，按额度折算美元
        #[arg(long)]
        with_billing: bool,
        #[arg(long)]
        json: bool,
    },
    /// 选择待审中心、已采纳建议或单条记忆预估中的团队，按队列并发更新并等待结果
    Queue(team_queue::Args),
    /// 检查原队列的待办，传入续办计划并选择团队后才派发
    QueueResume(team_queue::resume::Args),
    /// 查看当前项目最近一次更新队列，也可按 ID 查询历史结果
    QueueStatus {
        /// 查看指定批次，省略时显示最近一次队列
        #[arg(long, value_name = "QUEUE_ID")]
        id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 按时间从新到旧列出本项目已收尾批次、团队和预估上界
    QueueHistory {
        #[arg(long)]
        json: bool,
    },
    /// 对比已收尾队列的启动预估和实际用量。默认只查本地回执
    QueueUsage {
        /// 指定 queue-history 中的批次，省略时查看最近一次队列
        #[arg(long, value_name = "QUEUE_ID", value_parser = team_queue::queue_id)]
        id: Option<String>,
        /// 使用已配置的 KEI Key 核对本批请求的近期用量日志
        #[arg(long)]
        with_billing: bool,
        #[arg(long)]
        json: bool,
    },
    /// 汇总指定记忆版本的已采纳交付建议、跨批次进度和用量，默认只查本机
    ReviewUsage(team_queue::review_usage::Args),
    /// 停止指定队列的后续派发，已开工的团队继续收尾
    QueueStop {
        #[arg(value_name = "QUEUE_ID")]
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// 按预览重跑受影响的角色，等待团队交付
    RefreshAffected {
        id: String,
        /// 使用 aris team impact 返回的完整版本号
        #[arg(long, value_parser = team_impact::parse_revision)]
        revision: String,
        #[arg(long, value_enum)]
        output: Option<team_output::Format>,
    },
    /// Execute pending stages and wait for a terminal result
    Run {
        id: String,
        #[arg(long, value_enum)]
        output: Option<team_output::Format>,
    },
    /// Continue the team conversation, or one agent and its dependent stages
    Message {
        id: String,
        message: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, value_enum)]
        output: Option<team_output::Format>,
    },
    Checkpoint {
        id: String,
        label: String,
    },
    Restore {
        id: String,
        checkpoint_id: String,
    },
    Handoff {
        id: String,
        from: String,
        to: String,
        instruction: String,
        #[arg(long, value_enum)]
        output: Option<team_output::Format>,
    },
}

impl TeamCmd {
    fn inspection_only(&self) -> bool {
        match self {
            Self::Budget(_)
            | Self::Prices { .. }
            | Self::Impact { .. }
            | Self::MemoryImpact { .. }
            | Self::ResultDiff { .. }
            | Self::ResultReaders { .. }
            | Self::ResultEditions(_)
            | Self::RevisionChanges(_)
            | Self::ResultInbox(_)
            | Self::ResultReminder(_)
            | Self::ResultThreads { .. }
            | Self::Estimate { .. }
            | Self::QueueStatus { .. }
            | Self::QueueHistory { .. }
            | Self::QueueUsage { .. }
            | Self::ReviewUsage(_)
            | Self::RecoveryHistory(_)
            | Self::Feedback(_)
            | Self::Get { choices: true, .. }
            | Self::Get { assists: true, .. }
            | Self::QueueStop { .. } => true,
            Self::QueueResume(args) => args.preview_only(),
            Self::ReviseEdition(args) => args.preview_only(),
            Self::ReviewFixes { send, .. } => send.is_none(),
            Self::Recover(args) => args.apply.is_none(),
            _ => false,
        }
    }
}

#[derive(Subcommand, Debug, Clone)]
enum CloudCmd {
    /// List imported artifacts.
    List {
        #[arg(long)]
        json: bool,
        /// Optional TCP app-server address (for example 127.0.0.1:4567).
        #[arg(long, env = "ARIS_APP_SERVER")]
        server: Option<String>,
    },
    /// Show one artifact, including its patch and integrity digest.
    Show {
        id: String,
        #[arg(long)]
        json: bool,
        /// Optional TCP app-server address (for example 127.0.0.1:4567).
        #[arg(long, env = "ARIS_APP_SERVER")]
        server: Option<String>,
    },
    /// Import a raw SEARCH/REPLACE patch or artifact JSON document.
    Import {
        path: PathBuf,
        #[arg(long)]
        json: bool,
        /// Optional TCP app-server address (for example 127.0.0.1:4567).
        #[arg(long, env = "ARIS_APP_SERVER")]
        server: Option<String>,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum ConfigCmd {
    /// Show whether an API key is configured (masked)
    Status,
    /// Persist the active LLM API key under ~/.aris/credentials.env
    SetApiKey {
        /// API key value (or omit to read from stdin)
        key: Option<String>,
    },
    /// Remove stored API key
    ClearApiKey,
    /// Show or set permission mode (read-only|auto|full-access)
    Permissions { mode: Option<String> },
    /// Show or set default model
    Model { name: Option<String> },
    /// Show or set authorized security-research prompt mode (on|off).
    SecurityResearch { mode: Option<String> },
}

#[derive(Subcommand, Debug, Clone)]
enum SessionCmd {
    /// List sessions (omit archived unless --all)
    List {
        #[arg(long)]
        all: bool,
        /// List the global session archive, including legacy and team sessions
        #[arg(long)]
        all_projects: bool,
    },
    Show {
        id: String,
    },
    Archive {
        session: String,
    },
    Unarchive {
        session: String,
    },
    Delete {
        session: String,
        #[arg(long)]
        force: bool,
    },
    Rename {
        id: String,
        name: String,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum TaskCmd {
    /// List durable tasks (terminal tasks are hidden unless --all).
    List {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show one task and its execution attempts.
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Resume a queued, paused, or failed task.
    Resume {
        id: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        last_message_file: Option<PathBuf>,
    },
    /// Pause a task before its next run.
    Pause { id: String },
    /// Add or clear a declarative completion verification criterion.
    Verify {
        id: String,
        criterion: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Cancel a task that has not reached a terminal state.
    Cancel { id: String },
}

#[derive(Subcommand, Debug, Clone)]
enum McpCmd {
    /// List configured MCP servers
    List,
    /// Connect to enabled local stdio servers and list their native tool names
    Tools,
    /// Add a stdio MCP server: aris mcp add <name> -- <cmd> [args...]
    Add {
        name: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Add an HTTP MCP server
    AddHttp { name: String, url: String },
    /// Remove an MCP server by name
    Remove { name: String },
}

#[derive(Subcommand, Debug, Clone)]
enum FeaturesCmd {
    /// List feature flags
    List,
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum PluginCmd {
    List,
    /// Install or update a GitHub, HTTPS archive, or local plugin
    Install {
        source: String,
        #[arg(long = "ref")]
        revision: Option<String>,
    },
    Add {
        path: PathBuf,
    },
    Reload,
    /// Manage plugin marketplace sources
    Marketplace {
        #[command(subcommand)]
        action: MarketplaceCmd,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum MarketplaceCmd {
    /// Add a marketplace source (git URL or path)
    Add { source: String },
    /// List configured marketplaces
    List,
    /// Remove a marketplace by name
    Remove { name: String },
}

#[derive(Subcommand, Debug, Clone)]
enum ExecpolicyCmd {
    /// Evaluate a command against rule files
    Check {
        /// Rule file path(s) (toml or json)
        #[arg(long)]
        rules: Vec<PathBuf>,
        /// Pretty-print JSON result
        #[arg(long)]
        pretty: bool,
        /// Command tokens to check
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum DebugCmd {
    /// Print known LLM model ids as JSON
    Models,
    /// Print OpenAI-compatible local backend presets as JSON
    Backends,
    /// Explain the active <70B optimization branch
    #[command(name = "model-profile")]
    ModelProfile,
    /// Build system prompt + derive_messages for an empty session
    #[command(name = "prompt-input")]
    PromptInput { prompt: Option<String> },
}

#[derive(Subcommand, Debug, Clone)]
enum SkillCmd {
    List,
    /// Install or update skills from GitHub, an HTTPS archive, or a local directory
    Install {
        source: String,
        #[arg(long = "ref")]
        revision: Option<String>,
    },
    Load {
        name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct MarketplacesFile {
    #[serde(default)]
    marketplaces: Vec<MarketplaceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MarketplaceEntry {
    name: String,
    source: String,
}

struct Boot {
    runtime: Arc<Runtime>,
    skills: Arc<SkillCatalog>,
    plugins: Arc<PluginRegistry>,
}

async fn cloud_provider(outer_home: &Path, server: Option<&str>) -> Result<Box<dyn CloudProvider>> {
    if let Some(server) = server {
        Ok(Box::new(cloud::RemoteCloudProvider::connect(server).await?))
    } else {
        Ok(Box::new(cloud::LocalCloudProvider::new(
            outer_home.to_path_buf(),
        )))
    }
}

fn main() -> Result<()> {
    let result = cli_main();
    if desktop_entry_point() {
        if let Err(error) = &result {
            aris_desktop::show_error(&format!("{error:#}"));
        }
    }
    result
}

#[derive(Subcommand, Debug, Clone)]
enum ComputerCmd {
    /// Show browser runtime availability, enabled state and model-facing tools
    Status,
    /// Persistently enable isolated browser tools
    Enable,
    /// Disable browser tools and close this runtime's browser contexts
    Disable,
    /// Open an HTTP(S) URL in a temporary browser context and save DOM text and PNG
    Observe { url: String },
    /// Keep isolated browser contexts alive; read JSON actions from stdin, emit JSON results
    ///
    /// Start with {"action":"open","agent_id":"researcher","url":"https://example.com"}.
    /// Then {"action":"observe","agent_id":"researcher"} or a click with x/y viewport coordinates.
    /// Use {"action":"list"} for contexts and {"action":"tabs","agent_id":"researcher"} for pages.
    /// Each agent_id owns separate cookies, pages and a page mouse. EOF or Ctrl+C closes them all.
    Session,
}

fn desktop_entry_point() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .is_some_and(|name| name.eq_ignore_ascii_case("aris-desktop"))
}

fn cli_main() -> Result<()> {
    local_mcp::capture_launch_profile();
    load_dotenv_files();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse()?))
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();

    // Parse outside the async dispatcher so Clap's temporary command builders
    // do not share its large poll stack frame on the Windows main thread.
    let mut arguments: Vec<_> = std::env::args_os().collect();
    if desktop_entry_point() {
        arguments.insert(1, "app".into());
    }
    let cli = match Cli::try_parse_from(arguments) {
        Ok(cli) => cli,
        Err(error) if desktop_entry_point() => {
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                aris_desktop::show_message(&error.to_string());
                return Ok(());
            }
            return Err(error.into());
        }
        Err(error) => error.exit(),
    };
    if let Some(ref cd) = cli.cd {
        std::env::set_current_dir(cd)
            .map_err(|e| anyhow::anyhow!("failed to cd to {}: {e}", cd.display()))?;
    }
    if let Some(Commands::Completion { ref shell }) = cli.command {
        return print_completion(shell);
    }
    run(cli)
}

fn print_completion(shell: &str) -> Result<()> {
    let mut cmd = Cli::command();
    let mut out = std::io::stdout();
    match shell.to_lowercase().as_str() {
        "bash" => generate(shells::Bash, &mut cmd, "aris", &mut out),
        "zsh" => generate(shells::Zsh, &mut cmd, "aris", &mut out),
        "fish" => generate(shells::Fish, &mut cmd, "aris", &mut out),
        "powershell" | "pwsh" => generate(shells::PowerShell, &mut cmd, "aris", &mut out),
        other => anyhow::bail!("unsupported shell `{other}` (expected bash|zsh|fish|powershell)"),
    }
    Ok(())
}

#[tokio::main]
async fn run(cli: Cli) -> Result<()> {
    let workspace = cli
        .workspace
        .clone()
        .unwrap_or_else(|| std::env::current_dir().expect("cwd"));
    let config_path = cli.config.clone();

    match cli.command.clone() {
        Some(Commands::Project { action }) => {
            project_command::run(&cli, &workspace, action).await?;
        }
        Some(Commands::Memory { action }) => {
            project_command::memory(&cli, &workspace, action)?;
        }
        Some(Commands::Chat {
            message,
            new,
            session,
            json,
        }) => {
            project_command::chat(&cli, &workspace, message, new, session.as_deref(), json).await?;
        }
        Some(Commands::Usage(args)) => {
            let runtime = inspect_runtime(workspace, &cli).await?;
            args.run(runtime).await?;
        }
        Some(Commands::Receipts {
            session,
            attempts,
            turn,
            mismatched,
            json,
        }) => {
            let config = load_app_config(&workspace, config_path.as_ref())?;
            let home = config.resolve_outer_home()?;
            let detailed = attempts || turn.is_some() || mismatched;
            let mut rows = if detailed {
                aris_core::model_usage::attempts(
                    &home,
                    &workspace,
                    session.as_deref(),
                    turn.as_deref(),
                )?
            } else {
                aris_core::model_usage::receipts(&home, &workspace, session.as_deref())?
            };
            if mismatched {
                rows.retain(model_receipts::mismatch);
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else if rows.is_empty() {
                println!("当前项目没有匹配的模型回执。");
            } else if detailed {
                model_receipts::write_attempts(std::io::stdout().lock(), &rows)?;
            } else {
                model_receipts::write_summary(std::io::stdout().lock(), &rows)?;
            }
        }
        Some(Commands::CacheStats { session, json }) => {
            let config = load_app_config(&workspace, config_path.as_ref())?;
            let stats = aris_core::model_usage::cache_stats(
                &config.resolve_outer_home()?,
                &workspace,
                session.as_deref(),
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else if stats.is_empty() {
                println!("当前范围还没有模型用量回执。");
            } else {
                for row in stats {
                    let count = |tokens: Option<u64>| {
                        tokens
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "未报告".into())
                    };
                    let rate = row
                        .cache_hit_rate
                        .map(|r| {
                            format!(
                                "{:.1}%（{} / {} 已计量输入 token）",
                                r * 100.0,
                                row.measured_cache_read_tokens,
                                row.measured_input_tokens
                            )
                        })
                        .unwrap_or_else(|| "未报告".into());
                    println!("{} ({})  输入 {}  缓存读取 {}  缓存写入 {}  命中率 {}  可计算 {}/{} 份模型回执",
                        row.model, serde_json::to_value(row.protocol)?.as_str().unwrap_or_default(),
                        count(row.input_tokens), count(row.cache_read_tokens), count(row.cache_write_tokens), rate, row.measured_requests, row.requests);
                }
            }
        }
        Some(Commands::Reviewer {
            team,
            task,
            session,
        }) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            let subject = team
                .as_deref()
                .map(|id| ("team", id))
                .or_else(|| task.as_deref().map(|id| ("task", id)))
                .or_else(|| session.as_deref().map(|id| ("session", id)));
            let result = aris_core::workflow_reviewer::get(
                &boot.runtime,
                subject.map(|s| s.0),
                subject.map(|s| s.1),
            )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some(Commands::Models) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            let result = team_service::dispatch(boot.runtime, "kei/models", &serde_json::json!({}))
                .await
                .unwrap()?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some(Commands::Failover(args)) => {
            let config = load_app_config(&workspace, config_path.as_ref())?;
            kei_failover::run(&config.resolve_outer_home()?, &config.kei, args)?;
        }
        Some(Commands::Team { action }) => {
            let runtime = if action.inspection_only() {
                let runtime = inspect_runtime(workspace, &cli).await?;
                if !matches!(
                    &action,
                    TeamCmd::Budget(_)
                        | TeamCmd::Prices { .. }
                        | TeamCmd::QueueStatus { .. }
                        | TeamCmd::QueueHistory { .. }
                        | TeamCmd::QueueUsage { .. }
                        | TeamCmd::ReviewUsage(_)
                        | TeamCmd::RecoveryHistory(_)
                        | TeamCmd::Feedback(_)
                        | TeamCmd::QueueStop { .. }
                ) {
                    anyhow::ensure!(
                        !runtime.tasks.inspection_incomplete(),
                        "任务日志无法读取，暂时无法核对团队交付。请检查本地任务日志后重试。"
                    );
                }
                runtime
            } else {
                let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
                apply_cli_overrides(&boot.runtime, &cli)?;
                boot.runtime
            };
            run_team_command(runtime, action).await?;
        }
        Some(Commands::Computer { action }) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            computer_control::run(boot.runtime, action).await?;
        }
        Some(Commands::Web {
            port,
            assets,
            no_open,
        }) => {
            let interactive = std::io::IsTerminal::is_terminal(&std::io::stdin())
                && std::io::IsTerminal::is_terminal(&std::io::stdout());
            let Some(listener) =
                web_launch::prepare(port, &workspace, interactive, !no_open, || {
                    // Reuse needs no new Runtime or local assets. A new/replacement
                    // service must validate before stopping the existing service.
                    anyhow::ensure!(
                        !workspace.exists() || workspace.is_dir(),
                        "工作区路径必须是目录：{}",
                        workspace.display()
                    );
                    load_app_config(&workspace, config_path.as_ref())?;
                    web_host::validate_frontend_assets(assets.as_deref())
                })
                .await?
            else {
                return Ok(());
            };
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            web_host::serve_harness(boot.runtime, listener, assets, interactive && !no_open)
                .await?;
        }
        None => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            let has_key = llm_ready(&boot.runtime);
            let opts = TuiOptions {
                model: boot.runtime.llm.config().model.clone(),
                cwd: workspace.display().to_string(),
                show_thinking: boot.runtime.config.tui.show_thinking,
                sidebar: boot.runtime.config.tui.sidebar,
                skill_names: boot.skills.list().into_iter().map(|s| s.name).collect(),
                plugin_names: plugin_ids(&boot.plugins),
                session_id: None,
                has_api_key: has_key,
                initial_prompt: cli.prompt.clone(),
            };
            run_tui(boot.runtime, opts).await?;
        }
        Some(Commands::Tui { session }) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            let has_key = llm_ready(&boot.runtime);
            let opts = TuiOptions {
                model: boot.runtime.llm.config().model.clone(),
                cwd: workspace.display().to_string(),
                show_thinking: boot.runtime.config.tui.show_thinking,
                sidebar: boot.runtime.config.tui.sidebar,
                skill_names: boot.skills.list().into_iter().map(|s| s.name).collect(),
                plugin_names: plugin_ids(&boot.plugins),
                session_id: session,
                has_api_key: has_key,
                initial_prompt: cli.prompt.clone(),
            };
            run_tui(boot.runtime, opts).await?;
        }
        Some(Commands::Headless { prompt, session }) => {
            let boot = boot_foreground(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            require_api_key(&boot.runtime)?;
            run_headless(boot.runtime, prompt, session, false, None, None, vec![]).await?;
        }
        Some(Commands::Exec {
            prompt,
            session,
            json,
            last_message_file,
            require_file,
        }) => {
            let boot = boot_foreground(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            require_api_key(&boot.runtime)?;
            run_headless(
                boot.runtime,
                prompt,
                session,
                json,
                last_message_file,
                None,
                require_file,
            )
            .await?;
        }
        Some(Commands::ExecResume {
            id,
            last,
            prompt,
            json,
            last_message_file,
        }) => {
            let boot = boot_foreground(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            require_api_key(&boot.runtime)?;
            let session_id = boot
                .runtime
                .project_chat_id(if last { None } else { id.as_deref() })?
                .context("no chats in this project. Start with: aris chat")?;
            run_headless(
                boot.runtime,
                prompt,
                Some(session_id),
                json,
                last_message_file,
                None,
                vec![],
            )
            .await?;
        }
        Some(Commands::Fork { id, last }) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            let store = &boot.runtime.sessions;
            let source_id = boot
                .runtime
                .project_chat_id(if last { None } else { id.as_deref() })?
                .context("no chats in this project. Start with: aris chat")?;
            let forked = store.resolve(&source_id)?.read().fork_clone();
            let session = store.insert(forked);
            let session_id = session.read().id.clone();
            eprintln!("forked {source_id} → {session_id}");
            let has_key = llm_ready(&boot.runtime);
            let opts = TuiOptions {
                model: boot.runtime.llm.config().model.clone(),
                cwd: workspace.display().to_string(),
                show_thinking: boot.runtime.config.tui.show_thinking,
                sidebar: boot.runtime.config.tui.sidebar,
                skill_names: boot.skills.list().into_iter().map(|s| s.name).collect(),
                plugin_names: plugin_ids(&boot.plugins),
                session_id: Some(session_id),
                has_api_key: has_key,
                initial_prompt: None,
            };
            run_tui(boot.runtime, opts).await?;
        }
        Some(Commands::Archive { session }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            boot.runtime.sessions.set_archived(&session, true)?;
            println!("archived {session}");
        }
        Some(Commands::Unarchive { session }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            boot.runtime.sessions.set_archived(&session, false)?;
            println!("unarchived {session}");
        }
        Some(Commands::Delete { session, force }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            delete_session(&boot.runtime.sessions, &session, force)?;
        }
        Some(Commands::Login { key }) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            set_api_key_interactive(&outer_home, key)?;
        }
        Some(Commands::Logout) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            clear_api_key(&outer_home)?;
            println!("cleared API key");
            println!("{}", api_key_status(&outer_home));
        }
        Some(Commands::Mcp { action }) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            let mut mcp = aris_core::mcp::read_mcp(&outer_home)?;
            match action {
                McpCmd::List => {
                    println!("{}", mcp.list_summary(true));
                }
                McpCmd::Tools => local_mcp::describe(&outer_home).await?,
                McpCmd::Add { name, command } => {
                    local_mcp::require_launch_profile(&outer_home)?;
                    let mut parts = command.into_iter();
                    let cmd = parts.next().ok_or_else(|| {
                        anyhow::anyhow!("usage: aris mcp add <name> -- <cmd> [args...]")
                    })?;
                    let args: Vec<String> = parts.collect();
                    mcp.add_stdio(&name, cmd, args);
                    let path = save_mcp(&outer_home, &mcp)?;
                    println!("added MCP server `{name}` → {}", path.display());
                }
                McpCmd::AddHttp { name, url } => {
                    mcp.add_http(&name, &url);
                    let path = save_mcp(&outer_home, &mcp)?;
                    println!("added MCP HTTP server `{name}` → {}", path.display());
                }
                McpCmd::Remove { name } => {
                    if !mcp.remove(&name) {
                        anyhow::bail!("MCP server not found: {name}");
                    }
                    let path = save_mcp(&outer_home, &mcp)?;
                    println!("removed MCP server `{name}` → {}", path.display());
                }
            }
        }
        Some(Commands::Features { action }) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            let mut features = load_features(&outer_home);
            match action {
                FeaturesCmd::List => {
                    for (name, enabled) in features.list() {
                        let state = if enabled { "on" } else { "off" };
                        println!("  [{state}] {name}");
                    }
                }
                FeaturesCmd::Enable { name } => {
                    features.set(&name, true);
                    let path = save_features(&outer_home, &features)?;
                    println!("enabled `{name}` → {}", path.display());
                }
                FeaturesCmd::Disable { name } => {
                    features.set(&name, false);
                    let path = save_features(&outer_home, &features)?;
                    println!("disabled `{name}` → {}", path.display());
                }
            }
        }
        Some(Commands::Doctor) => {
            let (config, outer_home, workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            print_doctor_report(&workspace, &config, &outer_home, &workspace_outer)?;
        }
        Some(Commands::Completion { .. }) => {
            unreachable!("completion is handled before runtime startup")
        }
        Some(Commands::Review {
            uncommitted,
            base,
            commit,
            prompt,
        }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            require_api_key(&boot.runtime)?;
            let review_prompt = build_review_prompt(
                uncommitted,
                base.as_deref(),
                commit.as_deref(),
                prompt.as_deref(),
            );
            run_headless(boot.runtime, review_prompt, None, false, None, None, vec![]).await?;
        }
        Some(Commands::Update) => {
            println!("aris does not self-update.");
            println!("From your source checkout, run:");
            println!("  git pull");
            println!("  python scripts/install_aris.py");
            println!("This updates both the installed command and its Harness web assets.");
        }
        Some(Commands::Sandbox { command }) => {
            let (_config, _outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            eprintln!(
                "note: sandbox CLI exec uses the OS process; PathGuard still applies to agent fs/edit tools, not raw OS exec"
            );
            run_sandbox_command(&workspace, &command)?;
        }
        Some(Commands::Cloud { action }) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            match action {
                None => {
                    println!(
                        "aris cloud manages local artifacts; use: aris cloud list|show|import"
                    );
                }
                Some(CloudCmd::List { json, server }) => {
                    let provider = cloud_provider(&outer_home, server.as_deref()).await?;
                    let artifacts = provider.list().await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&artifacts)?);
                    } else if artifacts.is_empty() {
                        println!("(no cloud artifacts)");
                    } else {
                        for artifact in artifacts {
                            println!(
                                "{}\t{}\t{}",
                                artifact.id,
                                artifact.created_at,
                                artifact.source.replace(['\r', '\n'], " ")
                            );
                        }
                    }
                }
                Some(CloudCmd::Show { id, json, server }) => {
                    let provider = cloud_provider(&outer_home, server.as_deref()).await?;
                    let artifact = provider.load(&workspace, &id).await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&artifact)?);
                    } else {
                        println!("id: {}", artifact.id);
                        println!("created_at: {}", artifact.created_at);
                        println!("source: {}", artifact.source);
                        println!("workspace: {}", artifact.workspace);
                        println!("sha256: {}", artifact.sha256);
                        println!("patch:\n{}", artifact.patch);
                    }
                }
                Some(CloudCmd::Import { path, json, server }) => {
                    let remote = server.is_some();
                    let provider = cloud_provider(&outer_home, server.as_deref()).await?;
                    let artifact = provider.import(&workspace, &path).await;
                    match artifact {
                        Ok(artifact) => {
                            if !remote {
                                let _ = cloud::record_event_at(
                                    &outer_home,
                                    "cloud.artifact.imported",
                                    serde_json::json!({
                                        "artifact_id": artifact.id,
                                        "sha256": artifact.sha256,
                                        "source": artifact.source,
                                        "workspace": artifact.workspace,
                                    }),
                                );
                            }
                            if json {
                                println!("{}", serde_json::to_string_pretty(&artifact)?);
                            } else {
                                if remote {
                                    println!("imported {} via app-server", artifact.id);
                                } else {
                                    println!(
                                        "imported {} → {}",
                                        artifact.id,
                                        cloud::artifact_path(&outer_home, &artifact.id)?.display()
                                    );
                                }
                                println!("sha256: {}", artifact.sha256);
                            }
                        }
                        Err(err) => {
                            if !remote {
                                let _ = cloud::record_event_at(
                                    &outer_home,
                                    "cloud.artifact.rejected",
                                    serde_json::json!({
                                        "source": path.display().to_string(),
                                        "workspace": workspace.display().to_string(),
                                        "error": err.to_string(),
                                    }),
                                );
                            }
                            return Err(err);
                        }
                    }
                }
            }
        }
        Some(Commands::AppServer { listen }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            app_server::run_app_server(boot.runtime, listen).await?;
        }
        Some(Commands::RemoteControl { args }) => {
            let mut interval = 5_u64;
            let mut json = false;
            let mut iter = args.into_iter();
            while let Some(arg) = iter.next() {
                if arg == "--json" {
                    json = true;
                } else if let Some(value) = arg.strip_prefix("--interval=") {
                    interval = value.parse().unwrap_or(5);
                } else if arg == "--interval" {
                    interval = iter
                        .next()
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(5);
                }
            }
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            run_daemon(boot.runtime, interval, json).await?;
        }
        Some(Commands::App {
            port,
            assets,
            smoke_test,
        }) => {
            desktop_launch::launch(
                &cli,
                &workspace,
                config_path.as_ref(),
                port,
                assets,
                smoke_test,
            )
            .await?;
        }
        Some(Commands::Daemon { interval, json }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            run_daemon(boot.runtime, interval, json).await?;
        }
        Some(Commands::Events {
            after,
            limit,
            json,
            follow,
            wait_ms,
        }) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            if follow {
                run_event_follow(boot.runtime, after, limit, json, wait_ms).await?;
            } else {
                let events = read_events_after(&boot.runtime, after, limit)?;
                print_events(&events, json)?;
            }
        }
        Some(Commands::McpServer) => {
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            mcp_server::run_mcp_server(boot.runtime).await?;
        }
        Some(Commands::Apply {
            artifact,
            dry_run,
            json,
            server,
        }) => {
            let Some(artifact) = artifact else {
                println!("usage: aris apply <artifact-id-or-path> [--dry-run] [--json]");
                return Ok(());
            };
            let boot = boot_full(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            let provider = cloud_provider(&boot.runtime.outer_home, server.as_deref()).await?;
            let outcome = cloud::apply_artifact_with_provider(
                &boot.runtime,
                provider.as_ref(),
                &artifact,
                dry_run,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
            } else if dry_run {
                println!("validated {} (dry-run)", outcome.artifact_id);
                println!("files: {}  hunks: {}", outcome.files.len(), outcome.hunks);
                for operation in outcome.operations {
                    println!("  {operation}");
                }
            } else {
                println!("applied {}", outcome.artifact_id);
                if let Some(report) = outcome.report {
                    println!("{report}");
                }
            }
        }
        Some(Commands::Execpolicy { action }) => match action {
            ExecpolicyCmd::Check {
                rules,
                pretty,
                command,
            } => {
                let joined = command.join(" ");
                let mut policies = Vec::new();
                let mut per_file = Vec::new();
                for path in &rules {
                    let policy = load_policy_file(path)?;
                    let result = check_command(&policy, &joined);
                    per_file.push(serde_json::json!({
                        "file": path.display().to_string(),
                        "decision": result.decision,
                        "matched_rule": result.matched_rule,
                        "reason": result.reason,
                    }));
                    policies.push(policy);
                }
                let merged = merge_policies(&policies);
                let merged_result = check_command(&merged, &joined);
                let decision = if per_file.is_empty() {
                    merged_result.decision
                } else {
                    let results: Vec<_> =
                        policies.iter().map(|p| check_command(p, &joined)).collect();
                    strictest(&results)
                };
                let out = serde_json::json!({
                    "command": joined,
                    "decision": decision,
                    "merged": {
                        "decision": merged_result.decision,
                        "matched_rule": merged_result.matched_rule,
                        "reason": merged_result.reason,
                    },
                    "files": per_file,
                });
                if pretty {
                    println!("{}", serde_json::to_string_pretty(&out)?);
                } else {
                    println!("{out}");
                }
            }
        },
        Some(Commands::Debug { action }) => match action {
            DebugCmd::Models => {
                let models = [
                    "deepseek-v4-pro",
                    "deepseek-v4-flash",
                    "deepseek-chat",
                    "deepseek-reasoner",
                    "qwen2.5:14b",
                    "llama-3.1-8b-instruct",
                    "mistral-7b-instruct",
                ];
                println!("{}", serde_json::to_string(&models)?);
            }
            DebugCmd::Backends => {
                let backends: Vec<_> = LlmBackend::ALL
                    .into_iter()
                    .map(|backend| {
                        serde_json::json!({
                            "id": backend.id(),
                            "label": backend.label(),
                            "default_base_url": backend.default_base_url(),
                            "requires_api_key": backend.requires_api_key(),
                            "local": backend.is_local(),
                            "tool_calling_template_dependent": backend.tool_calling_is_template_dependent(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&backends)?);
            }
            DebugCmd::ModelProfile => {
                let boot = boot_full(&workspace, config_path.as_ref()).await?;
                apply_cli_overrides(&boot.runtime, &cli)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&boot.runtime.model_profile())?
                );
            }
            DebugCmd::PromptInput { prompt } => {
                let boot = boot_full(&workspace, config_path.as_ref()).await?;
                apply_cli_overrides(&boot.runtime, &cli)?;
                boot.runtime.sync_model_optimization();
                let system = boot.runtime.prompt.read().render();
                let mut session = Session::new();
                if let Some(p) = prompt {
                    if !p.trim().is_empty() {
                        session.append(aris_core::SessionEvent::UserMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            text: p,
                            at: chrono::Utc::now(),
                        });
                    }
                }
                let messages = session.derive_messages(&system);
                println!("{}", serde_json::to_string_pretty(&messages)?);
            }
        },
        Some(Commands::Resume { id, last, all }) => {
            let boot = boot_tui(&workspace, config_path.as_ref(), &cli).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            if all {
                for (id, title, _) in boot.runtime.project_chats(true)?.into_iter().rev() {
                    println!("{id}\t{title}");
                }
                return Ok(());
            }
            let session_id =
                boot.runtime
                    .project_chat_id(if last { None } else { id.as_deref() })?;
            let Some(session_id) = session_id else {
                anyhow::bail!("no sessions to resume. Start with: aris");
            };
            let has_key = llm_ready(&boot.runtime);
            let opts = TuiOptions {
                model: boot.runtime.llm.config().model.clone(),
                cwd: workspace.display().to_string(),
                show_thinking: boot.runtime.config.tui.show_thinking,
                sidebar: boot.runtime.config.tui.sidebar,
                skill_names: boot.skills.list().into_iter().map(|s| s.name).collect(),
                plugin_names: plugin_ids(&boot.plugins),
                session_id: Some(session_id),
                has_api_key: has_key,
                initial_prompt: None,
            };
            run_tui(boot.runtime, opts).await?;
        }
        Some(Commands::Config { action }) => {
            let (_config, outer_home, _workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            match action {
                ConfigCmd::Status => {
                    let settings = load_settings(&outer_home);
                    println!("{}", api_key_status(&outer_home));
                    println!(
                        "credentials file: {}",
                        outer_home.join("credentials.env").display()
                    );
                    println!("permissions: {}", settings.permissions.label());
                    println!(
                        "security research mode: {}",
                        if settings.security_research_mode {
                            "on"
                        } else {
                            "off"
                        }
                    );
                    if let Some(m) = settings.model {
                        println!("model: {m}");
                    }
                }
                ConfigCmd::SetApiKey { key } => {
                    set_api_key_interactive(&outer_home, key)?;
                }
                ConfigCmd::ClearApiKey => {
                    clear_api_key(&outer_home)?;
                    println!("cleared API key");
                    println!("{}", api_key_status(&outer_home));
                }
                ConfigCmd::Permissions { mode } => {
                    let mut settings = load_settings(&outer_home);
                    match mode {
                        None => {
                            println!(
                                "permissions: {} — {}",
                                settings.permissions.label(),
                                settings.permissions.description()
                            );
                            print!("{PERMISSION_HELP}");
                        }
                        Some(m) => {
                            let Some(p) = PermissionMode::parse(&m) else {
                                anyhow::bail!("unknown mode `{m}`\n{PERMISSION_HELP}");
                            };
                            settings.permissions = p;
                            let path = save_settings(&outer_home, &settings)?;
                            println!(
                                "permissions → {} ({})\nsaved {}",
                                p.label(),
                                p.description(),
                                path.display()
                            );
                        }
                    }
                }
                ConfigCmd::Model { name } => {
                    let mut settings = load_settings(&outer_home);
                    match name {
                        None => match settings.model {
                            Some(m) => println!("model: {m}"),
                            None => println!("model: (default from config.toml)"),
                        },
                        Some(m) => {
                            settings.model = Some(m.clone());
                            let path = save_settings(&outer_home, &settings)?;
                            println!("model → {m}\nsaved {}", path.display());
                        }
                    }
                }
                ConfigCmd::SecurityResearch { mode } => {
                    let mut settings = load_settings(&outer_home);
                    match mode {
                        None => println!(
                            "security research mode: {}",
                            if settings.security_research_mode {
                                "on"
                            } else {
                                "off"
                            }
                        ),
                        Some(value) => {
                            let enabled = match value.trim().to_ascii_lowercase().as_str() {
                                "on" | "true" | "yes" | "1" | "enable" | "enabled" => true,
                                "off" | "false" | "no" | "0" | "disable" | "disabled" => false,
                                _ => anyhow::bail!(
                                    "unknown security research mode `{value}` (expected on|off)"
                                ),
                            };
                            settings.security_research_mode = enabled;
                            let path = save_settings(&outer_home, &settings)?;
                            println!(
                                "security research mode → {}\nsaved {}",
                                if enabled { "on" } else { "off" },
                                path.display()
                            );
                        }
                    }
                }
            }
        }
        Some(Commands::Plugin { action }) => {
            let (config, outer_home, workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            let tools = Arc::new(ToolRegistry::new());
            let skills = Arc::new(SkillCatalog::new(outer_home.join("meta")));
            let bundled = workspace.join("outer/bundled-skills");
            skills.discover(
                &workspace,
                &outer_home,
                if bundled.exists() {
                    Some(bundled.as_path())
                } else {
                    None
                },
            );
            let plugins = Arc::new(PluginRegistry::new(tools.clone(), outer_home.join("meta")));
            plugins.attach_skills(skills.clone());
            let roots = plugin_roots(&outer_home, &workspace_outer, &workspace);
            seed_example_plugin(&workspace, &outer_home.join("plugins"))?;
            plugins.discover_and_load(&roots);
            let _ = &config;
            match action {
                PluginCmd::Install { source, revision } => {
                    let installed = extension_install::install(
                        &source,
                        extension_install::Kind::Plugin,
                        revision.as_deref(),
                        &outer_home,
                        &workspace,
                        plugins,
                        skills,
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&installed)?);
                }
                PluginCmd::List => {
                    println!("{}", serde_json::to_string_pretty(&plugins.list())?);
                }
                PluginCmd::Add { path } => {
                    let dest = outer_home.join("plugins");
                    let id = plugins.install_from_path(&path, &dest)?;
                    println!("installed {id}");
                }
                PluginCmd::Reload => {
                    plugins.reload_all(&roots);
                    println!("reloaded");
                    println!("{}", serde_json::to_string_pretty(&plugins.list())?);
                }
                PluginCmd::Marketplace { action } => {
                    handle_marketplace(&outer_home, action)?;
                }
            }
        }
        Some(Commands::Skill { action }) => {
            let (_config, outer_home, workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            let skills = Arc::new(SkillCatalog::new(outer_home.join("meta")));
            let bundled = workspace.join("outer/bundled-skills");
            skills.discover(
                &workspace,
                &outer_home,
                if bundled.exists() {
                    Some(bundled.as_path())
                } else {
                    None
                },
            );
            let tools = Arc::new(ToolRegistry::new());
            let plugins = Arc::new(PluginRegistry::new(tools, outer_home.join("meta")));
            plugins.attach_skills(skills.clone());
            let roots = plugin_roots(&outer_home, &workspace_outer, &workspace);
            seed_example_plugin(&workspace, &outer_home.join("plugins"))?;
            plugins.discover_and_load(&roots);
            match action {
                SkillCmd::Install { source, revision } => {
                    let installed = extension_install::install(
                        &source,
                        extension_install::Kind::Skill,
                        revision.as_deref(),
                        &outer_home,
                        &workspace,
                        plugins,
                        skills,
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&installed)?);
                }
                SkillCmd::List => {
                    println!("{}", serde_json::to_string_pretty(&skills.list())?);
                }
                SkillCmd::Load { name } => {
                    let Some(rec) = skills.get(&name) else {
                        anyhow::bail!("skill not found: {name}");
                    };
                    if name == aris_skill::scientific_workflow::NAME {
                        std::io::stdout().lock().write_all(rec.body.as_bytes())?;
                    } else {
                        println!("{}", rec.body);
                    }
                }
            }
        }
        Some(Commands::Session { action }) => {
            let (_config, outer_home, workspace_outer) =
                load_paths(&workspace, config_path.as_ref())?;
            let store = aris_core::SessionStore::with_dir(outer_home.join("sessions"));
            match action {
                SessionCmd::List { all, all_projects } => {
                    let rows = if all_projects {
                        store.list_summaries(all)
                    } else {
                        let teams = aris_core::harness::TeamStore::open(
                            workspace_outer.join("teams"),
                            workspace.clone(),
                        )?;
                        aris_core::projects::list_chats(&store, &teams, &workspace, all)?
                    };
                    for (id, name, archived) in rows.into_iter().rev() {
                        let flag = if archived { " [archived]" } else { "" };
                        println!("{id}\t{name}{flag}");
                    }
                }
                SessionCmd::Show { id } => {
                    let session = store.resolve(&id)?;
                    for line in session.read().transcript_lines() {
                        println!("{line}");
                    }
                }
                SessionCmd::Archive { session } => {
                    store.set_archived(&session, true)?;
                    println!("archived {session}");
                }
                SessionCmd::Unarchive { session } => {
                    store.set_archived(&session, false)?;
                    println!("unarchived {session}");
                }
                SessionCmd::Delete { session, force } => {
                    delete_session(&store, &session, force)?;
                }
                SessionCmd::Rename { id, name } => {
                    store.rename(&id, &name)?;
                    println!("renamed {id} → {name}");
                }
            }
        }
        Some(Commands::Task { action }) => {
            let boot = boot_foreground(&workspace, config_path.as_ref()).await?;
            apply_cli_overrides(&boot.runtime, &cli)?;
            match action {
                TaskCmd::List { all, json } => {
                    let mut tasks = boot.runtime.tasks.tasks();
                    if !all {
                        tasks.retain(|task| {
                            !matches!(task.state, TaskState::Completed | TaskState::Cancelled)
                        });
                    }
                    if json {
                        println!("{}", serde_json::to_string_pretty(&tasks)?);
                    } else if tasks.is_empty() {
                        println!("(no tasks)");
                    } else {
                        for task in tasks {
                            println!(
                                "{}\t{:?}\t{}",
                                task.id,
                                task.state,
                                task.goal.outcome.replace(['\r', '\n'], " ")
                            );
                        }
                    }
                }
                TaskCmd::Show { id, json } => {
                    let task = resolve_task(&boot.runtime, &id)?;
                    let runs = boot
                        .runtime
                        .tasks
                        .runs()
                        .into_iter()
                        .filter(|run| run.task_id == task.id)
                        .collect::<Vec<_>>();
                    let checkpoint = boot.runtime.tasks.latest_checkpoint(&task.id);
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "task": task,
                                "runs": runs,
                                "latest_checkpoint": checkpoint,
                            }))?
                        );
                    } else {
                        println!("id: {}", task.id);
                        println!("state: {:?}", task.state);
                        println!("goal: {}", task.goal.outcome);
                        println!(
                            "session: {}",
                            task.session_id.as_deref().unwrap_or("(none)")
                        );
                        println!("runs: {}", runs.len());
                        if let Some(run) = runs.last() {
                            println!(
                                "latest run: {} attempt={} state={:?}",
                                run.id, run.attempt, run.state
                            );
                        }
                        if let Some(checkpoint) = checkpoint {
                            println!(
                                "checkpoint: {} step={} event_sequence={}",
                                checkpoint.id, checkpoint.step_index, checkpoint.event_sequence
                            );
                        }
                    }
                }
                TaskCmd::Resume {
                    id,
                    prompt,
                    json,
                    last_message_file,
                } => {
                    let task = resolve_task(&boot.runtime, &id)?;
                    if matches!(task.state, TaskState::Completed | TaskState::Cancelled) {
                        anyhow::bail!("task {} is terminal ({:?})", task.id, task.state);
                    }
                    if matches!(task.state, TaskState::Running | TaskState::WaitingApproval)
                        || (task.state == TaskState::WaitingEvent
                            && boot
                                .runtime
                                .tasks
                                .latest_run_for_task(&task.id)
                                .is_some_and(|r| r.worker_id.is_some()))
                    {
                        anyhow::bail!("task {} is already active ({:?})", task.id, task.state);
                    }
                    let session_id = task
                        .session_id
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("task {} has no session", task.id))?;
                    let runtime = boot.runtime;
                    let session = runtime.sessions.get_or_load(&session_id)?;
                    let prompt = session
                        .read()
                        .task_resume_prompt(prompt.as_deref(), &task.goal.outcome)?
                        .to_owned();
                    if session.read().goal_paused {
                        session.write().goal_paused = false;
                        runtime.sessions.persist_now(&session);
                    }
                    require_api_key(&runtime)?;
                    run_headless(
                        runtime,
                        prompt,
                        Some(session_id),
                        json,
                        last_message_file,
                        Some(task.id),
                        vec![],
                    )
                    .await?;
                }
                TaskCmd::Pause { id } => {
                    let task = resolve_task(&boot.runtime, &id)?;
                    if matches!(
                        task.state,
                        TaskState::Queued
                            | TaskState::Running
                            | TaskState::WaitingApproval
                            | TaskState::WaitingEvent
                    ) {
                        let _ = boot.runtime.pause_active_task(&task.id);
                        boot.runtime
                            .tasks
                            .transition_task(&task.id, TaskState::Paused)?;
                    }
                    println!("paused {}", task.id);
                }
                TaskCmd::Verify {
                    id,
                    criterion,
                    clear,
                } => {
                    let task = resolve_task(&boot.runtime, &id)?;
                    if matches!(task.state, TaskState::Completed | TaskState::Cancelled) {
                        anyhow::bail!("terminal tasks cannot change verification criteria");
                    }
                    if clear {
                        boot.runtime
                            .tasks
                            .update_task(&task.id, |task| task.goal.verification.clear())?;
                    } else {
                        let criterion = criterion
                            .filter(|value| !value.trim().is_empty())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "provide a criterion or use --clear (e.g. file_exists:dist/app)"
                                )
                            })?;
                        boot.runtime.tasks.update_task(&task.id, |task| {
                            if !task
                                .goal
                                .verification
                                .iter()
                                .any(|value| value == &criterion)
                            {
                                task.goal.verification.push(criterion.clone());
                            }
                        })?;
                    }
                    let updated = boot.runtime.tasks.task(&task.id).expect("task remains");
                    println!(
                        "verification criteria for {}: {}",
                        task.id,
                        updated.goal.verification.len()
                    );
                }
                TaskCmd::Cancel { id } => {
                    let task = resolve_task(&boot.runtime, &id)?;
                    if !matches!(task.state, TaskState::Completed | TaskState::Cancelled) {
                        let cancelled = boot.runtime.cancel_task(&task.id)?;
                        if let Some(run) = boot.runtime.tasks.latest_run_for_task(&task.id) {
                            aris_core::workflow_reviewer::wait_for_revision(
                                &boot.runtime,
                                "task",
                                &task.id,
                                &run.id,
                            )
                            .await?;
                        } else {
                            let revision = format!("start/{}", cancelled.updated_at.to_rfc3339());
                            aris_core::workflow_reviewer::wait_for_revision(
                                &boot.runtime,
                                "task",
                                &task.id,
                                &revision,
                            )
                            .await?;
                        }
                    }
                    println!("cancelled {}", task.id);
                }
            }
        }
    }

    Ok(())
}

// Reports and ledger controls must not recover work, connect to MCP servers
// or persist command-line overrides.
async fn inspect_runtime(workspace: PathBuf, cli: &Cli) -> Result<Arc<Runtime>> {
    let config = load_app_config(&workspace, cli.config.as_ref())?;
    let runtime =
        tokio::task::spawn_blocking(move || Runtime::open_for_inspection(config, workspace))
            .await??;
    apply_overrides(&runtime, cli, true)?;
    Ok(runtime)
}

fn apply_cli_overrides(runtime: &Runtime, cli: &Cli) -> Result<()> {
    apply_overrides(runtime, cli, false)
}

fn apply_overrides(runtime: &Runtime, cli: &Cli, inspection: bool) -> Result<()> {
    // The ordinary setters persist these settings and refresh the tool registry.
    // An inspection only uses process-local overrides.
    let sandbox = |mode: SandboxMode| {
        if inspection {
            let mut settings = runtime.settings.write();
            settings.sandbox = mode;
            settings.permissions = mode.to_permission();
            *runtime.permissions.write() = settings.permissions;
            Ok(())
        } else {
            runtime.set_sandbox(mode)
        }
    };
    let approval = |policy| {
        if inspection {
            runtime.settings.write().approval = policy;
            Ok(())
        } else {
            runtime.set_approval(policy)
        }
    };
    for ov in &cli.config_override {
        let Some((k, v)) = ov.split_once('=') else {
            anyhow::bail!("invalid --config-override `{ov}` (expected key=value)");
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "model" => {
                runtime.set_model(val.to_string());
                runtime.settings.write().model = Some(val.to_string());
            }
            "backend" => {
                let backend: LlmBackend = val.parse().map_err(anyhow::Error::msg)?;
                runtime.set_backend(backend);
            }
            "thinking" => {
                let on = matches!(val.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
                runtime.llm.set_thinking(on);
                runtime.settings.write().thinking = Some(on);
            }
            "permissions" => {
                let Some(mode) = PermissionMode::parse(val) else {
                    anyhow::bail!("unknown permissions `{val}`\n{PERMISSION_HELP}");
                };
                *runtime.permissions.write() = mode;
                runtime.settings.write().permissions = mode;
            }
            other => {
                anyhow::bail!(
                    "unknown config key `{other}` (known: model, backend, thinking, permissions)"
                )
            }
        }
    }

    if let Some(m) = &cli.model {
        runtime.set_model(m.clone());
        runtime.settings.write().model = Some(m.clone());
    }
    if let Some(backend) = &cli.backend {
        runtime.set_backend(backend.parse().map_err(anyhow::Error::msg)?);
    }
    if let Some(mode) = &cli.model_optimization {
        let mode: ModelOptimizationMode = mode.parse().map_err(anyhow::Error::msg)?;
        std::env::set_var("ARIS_MODEL_OPTIMIZATION", mode.label());
    }
    if let Some(size) = cli.model_size_b {
        if !size.is_finite() || size <= 0.0 {
            anyhow::bail!("--model-size-b must be a positive finite number");
        }
        std::env::set_var("ARIS_MODEL_SIZE_B", size.to_string());
    }
    if cli.model_optimization.is_some() || cli.model_size_b.is_some() {
        runtime.sync_model_optimization();
    }
    if let Some(p) = &cli.permissions {
        let Some(mode) = PermissionMode::parse(p) else {
            anyhow::bail!("unknown mode `{p}`\n{PERMISSION_HELP}");
        };
        *runtime.permissions.write() = mode;
        runtime.settings.write().permissions = mode;
    }
    if let Some(s) = &cli.sandbox {
        let Some(mode) = SandboxMode::parse(s) else {
            anyhow::bail!("unknown sandbox `{s}`\n{SANDBOX_HELP}");
        };
        sandbox(mode)?;
    }
    if let Some(a) = &cli.ask_for_approval {
        let Some(policy) = ApprovalPolicy::parse(a) else {
            anyhow::bail!("unknown approval `{a}`\n{APPROVAL_HELP}");
        };
        approval(policy)?;
    }

    if !cli.add_dir.is_empty() {
        let mut s = runtime.settings.write();
        for d in &cli.add_dir {
            let p = d.display().to_string();
            if !s.add_dirs.iter().any(|x| x == &p) {
                s.add_dirs.push(p);
            }
        }
    }

    {
        let mut features = runtime.features.write();
        for name in &cli.enable {
            features.set(name, true);
        }
        for name in &cli.disable {
            features.set(name, false);
        }
    }

    if cli.search {
        runtime.settings.write().web_search_live = true;
        runtime.features.write().set("web_search", true);
    }

    if cli.yolo || cli.dangerously_bypass {
        sandbox(SandboxMode::DangerFullAccess)?;
        approval(ApprovalPolicy::Never)?;
    }

    Ok(())
}

fn marketplaces_path(outer_home: &Path) -> PathBuf {
    outer_home.join("marketplaces.toml")
}

fn load_marketplaces(outer_home: &Path) -> MarketplacesFile {
    std::fs::read_to_string(marketplaces_path(outer_home))
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_marketplaces(outer_home: &Path, file: &MarketplacesFile) -> Result<PathBuf> {
    std::fs::create_dir_all(outer_home)?;
    let path = marketplaces_path(outer_home);
    let text = toml::to_string_pretty(file)?;
    std::fs::write(&path, text)?;
    Ok(path)
}

fn marketplace_name_from_source(source: &str) -> String {
    let trimmed = source.trim_end_matches('/').trim_end_matches(".git");
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("marketplace")
        .to_string()
}

fn handle_marketplace(outer_home: &Path, action: MarketplaceCmd) -> Result<()> {
    let mut file = load_marketplaces(outer_home);
    match action {
        MarketplaceCmd::Add { source } => {
            let name = marketplace_name_from_source(&source);
            if file.marketplaces.iter().any(|m| m.name == name) {
                anyhow::bail!("marketplace `{name}` already exists");
            }
            file.marketplaces.push(MarketplaceEntry {
                name: name.clone(),
                source: source.clone(),
            });
            let path = save_marketplaces(outer_home, &file)?;
            println!("added marketplace `{name}` ({source}) → {}", path.display());
        }
        MarketplaceCmd::List => {
            if file.marketplaces.is_empty() {
                println!("(no marketplaces)");
            } else {
                for m in &file.marketplaces {
                    println!("{}\t{}", m.name, m.source);
                }
            }
        }
        MarketplaceCmd::Remove { name } => {
            let before = file.marketplaces.len();
            file.marketplaces.retain(|m| m.name != name);
            if file.marketplaces.len() == before {
                anyhow::bail!("marketplace not found: {name}");
            }
            let path = save_marketplaces(outer_home, &file)?;
            println!("removed marketplace `{name}` → {}", path.display());
        }
    }
    Ok(())
}

fn require_api_key(runtime: &Runtime) -> Result<()> {
    let config = runtime.llm.config();
    if !runtime.llm.is_ready() {
        anyhow::bail!(
            "no usable LLM endpoint configured for {}. Run: aris login  (or configure a local fallback in [llm.fallbacks])\n{}",
            config.backend.label(),
            api_key_status(&runtime.outer_home)
        );
    }
    Ok(())
}

fn llm_ready(runtime: &Runtime) -> bool {
    runtime.llm.is_ready()
}

fn set_api_key_interactive(outer_home: &Path, key: Option<String>) -> Result<()> {
    let key = match key {
        Some(k) => k,
        None => {
            eprint!("paste LLM API key: ");
            let mut buf = String::new();
            std::io::stdin().read_line(&mut buf)?;
            buf.trim().to_string()
        }
    };
    let path = save_api_key(outer_home, &key)?;
    println!("saved API key → {}", path.display());
    println!("{}", api_key_status(outer_home));
    Ok(())
}

fn delete_session(store: &aris_core::SessionStore, session: &str, force: bool) -> Result<()> {
    if !force {
        anyhow::bail!("refusing to delete `{session}` without --force");
    }
    let id = store.resolve(session)?.read().id.clone();
    store.delete(&id)?;
    println!("deleted {id}");
    Ok(())
}

fn resolve_task(runtime: &Runtime, query: &str) -> Result<TaskRecord> {
    let tasks = runtime.tasks.tasks();
    if let Some(task) = tasks.iter().find(|task| task.id == query) {
        return Ok(task.clone());
    }
    let matches: Vec<_> = tasks
        .iter()
        .filter(|task| task.id.starts_with(query))
        .collect();
    match matches.as_slice() {
        [task] => Ok((*task).clone()),
        [] => anyhow::bail!("task not found: {query}"),
        _ => anyhow::bail!("task prefix is ambiguous: {query}"),
    }
}

fn build_review_prompt(
    uncommitted: bool,
    base: Option<&str>,
    commit: Option<&str>,
    extra: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(sha) = commit {
        parts.push(format!(
            "Review commit {sha}: summarize the change, flag risks, and suggest fixes. Use git show/diff tools."
        ));
    } else if let Some(b) = base {
        parts.push(format!(
            "Review the diff against base `{b}`: summarize changes, flag risks, and suggest fixes. Use git status/diff tools."
        ));
    } else if uncommitted || (base.is_none() && commit.is_none()) {
        parts.push(
            "Review the current working tree: summarize uncommitted changes, flag risks, and suggest fixes. Use tools to inspect git status/diff."
                .into(),
        );
    }
    if let Some(p) = extra {
        if !p.trim().is_empty() {
            parts.push(format!("[review] {p}"));
        }
    }
    parts.join("\n")
}

fn print_doctor_report(
    workspace: &Path,
    config: &AppConfig,
    outer_home: &Path,
    workspace_outer: &Path,
) -> Result<()> {
    println!("aris doctor");
    println!("===============");
    println!("workspace:        {}", workspace.display());
    println!("outer_home:       {}", outer_home.display());
    println!("workspace_outer:  {}", workspace_outer.display());
    println!(
        "credentials:      {}",
        outer_home.join("credentials.env").display()
    );
    println!("api key:          {}", api_key_status(outer_home));

    let settings = load_settings(outer_home);
    println!(
        "permissions:      {} — {}",
        settings.permissions.label(),
        settings.permissions.description()
    );
    match &settings.model {
        Some(m) => println!("model (settings): {m}"),
        None => println!("model (settings): (default) {}", config.llm.model),
    }
    let effective_llm = config.to_llm_config(String::new());
    let backend = effective_llm.backend;
    println!(
        "llm backend:       {} ({})",
        backend.label(),
        effective_llm.base_url
    );
    println!("llm fallbacks:     {}", effective_llm.fallbacks.len());
    let profile = aris_core::ModelProfile::for_model(
        settings
            .model
            .as_deref()
            .unwrap_or(effective_llm.model.as_str()),
        &config.llm.optimization,
    );
    println!("model optimization: {}", profile.summary());
    if let Some(t) = settings.thinking {
        println!("thinking:         {t}");
    }

    let features = load_features(outer_home);
    println!("features:");
    for (name, enabled) in features.list() {
        let state = if enabled { "on" } else { "off" };
        println!("  [{state}] {name}");
    }

    let mcp = load_mcp(outer_home);
    println!("{}", mcp.list_summary(false));

    let store = aris_core::SessionStore::with_dir(outer_home.join("sessions"));
    let active = store.list_summaries(false).len();
    let all = store.list_summaries(true).len();
    println!("sessions:         {active} active / {all} total");

    let git = StdCommand::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(workspace)
        .output();
    match git {
        Ok(o) if o.status.success() => {
            let branch = String::from_utf8_lossy(&o.stdout).trim().to_string();
            println!("git branch:       {branch}");
        }
        _ => println!("git branch:       (not a git repo or git unavailable)"),
    }

    let rustc = StdCommand::new("rustc").arg("--version").output();
    match rustc {
        Ok(o) if o.status.success() => {
            println!(
                "rustc:            {}",
                String::from_utf8_lossy(&o.stdout).trim()
            );
        }
        _ => println!("rustc:            (unavailable)"),
    }

    Ok(())
}

fn run_sandbox_command(cwd: &Path, command: &[String]) -> Result<()> {
    if command.is_empty() {
        anyhow::bail!("sandbox requires a command");
    }
    // Prefer a foreground OS process so stdout/stderr stream immediately.
    // BgTerminals remains available for in-agent background jobs.
    let (prog, args) = command.split_first().expect("non-empty");
    let output = StdCommand::new(prog).args(args).current_dir(cwd).output()?;
    let mut stdout = std::io::stdout();
    stdout.write_all(&output.stdout)?;
    let mut stderr = std::io::stderr();
    stderr.write_all(&output.stderr)?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(1);
        anyhow::bail!("sandbox command exited with status {code}");
    }
    Ok(())
}

fn load_dotenv_files() {
    let _ = dotenvy::dotenv();
    if let Ok(cwd) = std::env::current_dir() {
        let _ = dotenvy::from_path(cwd.join(".env"));
    }
    if let Some(home) = dirs::home_dir() {
        let _ = dotenvy::from_path(home.join(".aris").join("credentials.env"));
        let _ = dotenvy::from_path(home.join(".aris").join(".env"));
    }
}

fn load_app_config(workspace: &Path, config_path: Option<&PathBuf>) -> Result<AppConfig> {
    if let Some(path) = config_path {
        AppConfig::load(path)
    } else {
        AppConfig::load_default(workspace)
    }
}

fn load_paths(
    workspace: &Path,
    config_path: Option<&PathBuf>,
) -> Result<(AppConfig, PathBuf, PathBuf)> {
    let config = load_app_config(workspace, config_path)?;
    let outer_home = config.resolve_outer_home()?;
    let workspace_outer = workspace.join(&config.paths.workspace_outer);
    std::fs::create_dir_all(outer_home.join("plugins"))?;
    std::fs::create_dir_all(outer_home.join("skills"))?;
    std::fs::create_dir_all(outer_home.join("meta"))?;
    Ok((config, outer_home, workspace_outer))
}

fn plugin_roots(outer_home: &Path, workspace_outer: &Path, workspace: &Path) -> Vec<PathBuf> {
    vec![
        outer_home.join("plugins"),
        workspace_outer.join("plugins"),
        workspace.join("outer/plugins"),
    ]
}

fn plugin_ids(plugins: &PluginRegistry) -> Vec<String> {
    plugins
        .list()
        .into_iter()
        .filter_map(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .collect()
}

async fn run_daemon(runtime: Arc<Runtime>, interval: u64, json: bool) -> Result<()> {
    let cadence = std::time::Duration::from_secs(interval.max(1));
    let mut ticker = tokio::time::interval(cadence);
    eprintln!(
        "aris daemon running (poll={}s, scheduler enabled={}); press Ctrl+C to stop",
        interval.max(1),
        runtime.scheduler.snapshot().enabled
    );
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let snapshot = runtime.scheduler.snapshot();
                if json {
                    println!("{}", serde_json::to_string(&snapshot)?);
                } else {
                    println!(
                        "scheduler started={} active={} ticks={} scheduled={} retries={} recovered={} errors={}",
                        snapshot.started,
                        snapshot.active_runs,
                        snapshot.tick_count,
                        snapshot.scheduled_runs,
                        snapshot.retry_promotions,
                        snapshot.recovered_runs,
                        snapshot.errors,
                    );
                }
                std::io::stdout().flush()?;
            }
            result = &mut ctrl_c => {
                result?;
                break;
            }
        }
    }
    runtime.stop_scheduler_and_wait().await;
    Ok(())
}

fn read_events_after(
    runtime: &Runtime,
    sequence: u64,
    limit: usize,
) -> Result<Vec<aris_core::EventEnvelope>> {
    let limit = limit.clamp(1, 5000);
    runtime.events.read_after_limit(sequence, limit)
}

fn print_events(events: &[aris_core::EventEnvelope], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(events)?);
    } else {
        for event in events {
            println!(
                "#{:>6} {} source={:?} task={} run={}",
                event.sequence,
                event.event_type,
                event.source,
                event.task_id.as_deref().unwrap_or("-"),
                event.run_id.as_deref().unwrap_or("-")
            );
        }
    }
    std::io::stdout().flush()?;
    Ok(())
}

async fn run_event_follow(
    runtime: Arc<Runtime>,
    after: u64,
    limit: usize,
    json: bool,
    wait_ms: u64,
) -> Result<()> {
    let mut sequence = after;
    let wait = std::time::Duration::from_millis(wait_ms.clamp(50, 120_000));
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    eprintln!("following events after sequence {sequence}; press Ctrl+C to stop");
    loop {
        let events = read_events_after(&runtime, sequence, limit)?;
        if !events.is_empty() {
            sequence = events
                .last()
                .map(|event| event.sequence)
                .unwrap_or(sequence);
            print_events(&events, json)?;
            continue;
        }
        let notified = runtime.event_notify.notified();
        tokio::select! {
            result = &mut ctrl_c => {
                result?;
                break;
            }
            _ = notified => {}
            _ = tokio::time::sleep(wait) => {}
        }
    }
    runtime.stop_scheduler_and_wait().await;
    Ok(())
}

async fn boot_full(workspace: &Path, config_path: Option<&PathBuf>) -> Result<Boot> {
    let (config, outer_home, workspace_outer) = load_paths(workspace, config_path)?;
    boot_from_config(workspace, config, outer_home, workspace_outer, None).await
}

async fn boot_foreground(workspace: &Path, config_path: Option<&PathBuf>) -> Result<Boot> {
    let (mut config, outer_home, workspace_outer) = load_paths(workspace, config_path)?;
    // A one-shot command owns its requested turn. Leave queue dispatch to
    // long-lived hosts so the scheduler cannot race a manual resume here.
    config.agent.scheduler_enabled = false;
    boot_from_config(workspace, config, outer_home, workspace_outer, None).await
}

async fn boot_tui(workspace: &Path, config_path: Option<&PathBuf>, cli: &Cli) -> Result<Boot> {
    let (config, outer_home, workspace_outer) = load_paths(workspace, config_path)?;
    let _ = cli;
    boot_from_config(workspace, config, outer_home, workspace_outer, None).await
}

async fn boot_from_config(
    workspace: &Path,
    config: AppConfig,
    outer_home: PathBuf,
    workspace_outer: PathBuf,
    owner: Option<&Runtime>,
) -> Result<Boot> {
    // Optional at boot — empty key is OK; configure later via CLI/TUI.
    let llm_config = config.to_llm_config(String::new());
    let effective_backend = load_settings(&outer_home)
        .backend
        .unwrap_or(llm_config.backend);
    let api_key = resolve_api_key_for_backend(&outer_home, effective_backend);
    let llm = DeepSeekClient::new(aris_llm::LlmConfig {
        api_key,
        ..llm_config
    })?;

    let guard = PathGuard::new(PathGuardConfig {
        workspace_root: workspace.to_path_buf(),
        outer_home: outer_home.clone(),
        workspace_outer: workspace_outer.clone(),
        deny_core_writes: config.guard.deny_core_writes,
        deny_patterns: config.guard.deny_patterns.clone(),
    })?;
    let fs = Arc::new(FsService::new(guard));

    let tools = Arc::new(ToolRegistry::new());
    register_builtin_tools(&tools, fs);

    let runtime = if let Some(owner) = owner {
        Runtime::bootstrap_project(config, workspace.to_path_buf(), llm, tools.clone(), owner)?
    } else {
        Runtime::bootstrap(config, workspace.to_path_buf(), llm, tools.clone())?
    };
    register_learn_tools(&tools, runtime.learn.clone());

    let skills = Arc::new(SkillCatalog::new(runtime.outer_home.join("meta")));
    let bundled = workspace.join("outer/bundled-skills");
    skills.discover(
        workspace,
        &runtime.outer_home,
        if bundled.exists() {
            Some(bundled.as_path())
        } else {
            None
        },
    );
    let learning = runtime.learn.clone();
    let weights: aris_skill::LearnWeightProvider = Arc::new(move || learning.weights());
    register_skill_tools_with_weights(&tools, skills.clone(), weights.clone());
    runtime.attach_skills(skills.clone());

    let plugins = Arc::new(PluginRegistry::new(
        tools.clone(),
        runtime.outer_home.join("meta"),
    ));
    plugins.attach_skills(skills.clone());
    let roots = plugin_roots(&runtime.outer_home, &runtime.workspace_outer, workspace);
    seed_example_plugin(workspace, &runtime.outer_home.join("plugins"))?;
    plugins.discover_and_load(&roots);
    plugins.start_hot_reload();
    register_plugin_tools_with_weights(&tools, plugins.clone(), weights);
    runtime.attach_plugins(plugins.clone());

    let skill_names: Vec<String> = skills.list().into_iter().map(|s| s.name).collect();
    let pids = plugin_ids(&plugins);
    runtime.ctm.ensure_channels(&skill_names, &pids);

    {
        let weights = runtime.learn.weights();
        let ranked_skills = aris_skill::rank_skills(
            &skills,
            "general coding agent skills plugins architecture",
            &weights,
            runtime.config.agent.skill_prompt_topk,
        );
        let ranked_plugins = aris_plugin::rank_plugins(
            &plugins,
            "general utility plugin tools",
            &weights,
            runtime.config.agent.plugin_prompt_topk,
        );
        let mut prompt = runtime.prompt.write();
        prompt.set_section("skills", aris_skill::prompt_topk_section(&ranked_skills));
        prompt.set_section("plugins", aris_plugin::prompt_topk_section(&ranked_plugins));
        prompt.set_section("learn", runtime.learn.prompt_section("bootstrap"));
    }

    match local_mcp::discover(&runtime.outer_home, tools).await {
        Ok(reports) => {
            for (server, result) in reports {
                if let Err(error) = result {
                    tracing::warn!(%server, %error, "Local MCP server unavailable");
                }
            }
        }
        Err(error) => tracing::warn!(%error, "Could not load local MCP configuration"),
    }
    runtime.start_scheduler();

    Ok(Boot {
        runtime,
        skills,
        plugins,
    })
}

fn seed_example_plugin(workspace: &Path, dest_root: &Path) -> Result<()> {
    let state = aris_skill::activation::ActivationStore::new(
        dest_root
            .parent()
            .ok_or_else(|| anyhow::anyhow!("plugin root has no parent"))?
            .join("meta/plugins-disabled.json"),
    );
    if state.disabled()?.contains("echo") {
        return Ok(());
    }
    let src = workspace.join("outer/plugins/echo-plugin");
    let dest = dest_root.join("echo");
    if !src.exists() {
        return Ok(());
    }
    let needs_seed = !dest.exists() || !dest.join("skills").exists();
    if needs_seed {
        let _ = install_plugin_from_path(&src, dest_root)?;
    }
    Ok(())
}

async fn run_headless(
    runtime: Arc<Runtime>,
    prompt: String,
    session_id: Option<String>,
    json: bool,
    last_message_file: Option<PathBuf>,
    task_id: Option<String>,
    required_files: Vec<String>,
) -> Result<()> {
    let session = if let Some(id) = session_id {
        runtime.sessions.get_or_load(&id)?
    } else {
        runtime.sessions.create()
    };
    if !json {
        eprintln!("session={}", session.read().id);
    }
    let event_runtime = runtime.clone();
    let computer = runtime.computer.clone();
    let agent = AgentLoop::new(runtime).with_required_files(required_files)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let requested_task_id = task_id.clone();
    let before_turn = event_runtime.events.latest_sequence();
    let handle = if let Some(task_id) = task_id {
        agent.run_task(task_id, session.clone(), prompt, tx).await?
    } else {
        agent.run_turn(session.clone(), prompt, tx).await?
    };
    let mut stream_error = None;
    let mut received_done = false;
    let mut protocol_context = AgentEventContext::for_session(session.read().id.clone());
    protocol_context.task_id = requested_task_id.clone();
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::TurnStarted(turn_id) = &ev {
            protocol_context.turn_id = Some(turn_id.clone());
            // Another process may already have started a different run for the
            // same session/task. Use the native turn id, not "latest".
            let launch = event_runtime
                .events
                .read_after(before_turn)?
                .into_iter()
                .find(|event| {
                    event.event_type == "turn.started"
                        && event.turn_id.as_ref() == Some(turn_id)
                        && event.payload["session_id"].as_str()
                            == protocol_context.session_id.as_deref()
                        && requested_task_id
                            .as_ref()
                            .is_none_or(|id| event.task_id.as_ref() == Some(id))
                });
            if let Some(launch) = launch {
                protocol_context.task_id = launch.task_id;
                protocol_context.run_id = launch.run_id;
            }
            if let Some(task_id) = protocol_context.task_id.as_deref() {
                if json {
                    event_runtime.register_agent_handle(task_id.to_string(), handle.clone());
                }
            }
        }
        if let AgentEvent::Error(error) = &ev {
            stream_error = Some(error.clone());
        }
        received_done = matches!(ev, AgentEvent::Done);
        if json {
            let envelope = ev.to_protocol_event(&protocol_context);
            let envelope = match event_runtime.record_event(envelope) {
                Ok(persisted) => persisted,
                Err(err) => {
                    eprintln!("failed to persist JSON event: {err}");
                    ev.to_protocol_event(&protocol_context)
                }
            };
            emit_ndjson(&envelope);
            if received_done {
                break;
            }
            continue;
        }
        match ev {
            AgentEvent::TextDelta(t) => print!("{t}"),
            AgentEvent::ThoughtTick { t, note } => eprintln!("[ctm:{t}] {note}"),
            AgentEvent::ToolStarted { name, .. } => eprintln!("\n[tool] {name}"),
            AgentEvent::ToolFinished {
                name, ok, preview, ..
            } => eprintln!("[tool:{name}] ok={ok} {preview}"),
            AgentEvent::Done => break,
            _ => {}
        }
    }
    if json {
        if let Some(task_id) = protocol_context.task_id.as_deref() {
            event_runtime.clear_agent_handle(task_id);
        }
    }
    computer.shutdown().await;
    if let (Some(task), Some(run)) = (requested_task_id, protocol_context.run_id.as_deref()) {
        aris_core::workflow_reviewer::wait_for_revision(&event_runtime, "task", &task, run).await?;
    } else if let Some(turn) = &protocol_context.turn_id {
        let id = session.read().id.clone();
        aris_core::workflow_reviewer::wait_for_revision(&event_runtime, "chat", &id, turn).await?;
    }
    if !json {
        println!();
    }
    if let Some(path) = last_message_file {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let session = session.read();
        let last_message = headless_final_message(&session, protocol_context.turn_id.as_deref());
        std::fs::write(&path, last_message.unwrap_or_default())?;
        if !json {
            eprintln!("wrote last message → {}", path.display());
        }
    }
    if !received_done {
        anyhow::bail!("Agent event stream closed before completion");
    }
    if let Some(run) = protocol_context
        .run_id
        .as_deref()
        .and_then(|id| event_runtime.tasks.run(id))
    {
        if run.state == aris_protocol::RunState::Completed {
            return Ok(());
        }
        if run.state == aris_protocol::RunState::WaitingEvent {
            let session = session.read();
            if let Some(checkpoint) = &session.pending_mcp {
                anyhow::bail!(
                    "Waiting for input: {}\nContinue with: aris exec-resume {} \"<your reply>\"",
                    checkpoint.question_for_user(),
                    session.id
                );
            }
        }
        anyhow::bail!(
            "{}",
            stream_error
                .unwrap_or_else(|| format!("Run {} ended in state {:?}", run.id, run.state))
        );
    }
    if let Some(reason) = stream_error {
        anyhow::bail!("{reason}");
    }
    anyhow::bail!("No recorded run outcome for this turn")
}

/// Streamed deltas include work in progress, and may be dropped by a busy UI.
/// The assembled response in this turn's final step is the file contract.
fn headless_final_message<'a>(session: &'a Session, turn: Option<&str>) -> Option<&'a str> {
    use aris_core::SessionEvent;
    let turn = turn?;
    let start = session
        .events
        .iter()
        .rposition(|e| matches!(e,SessionEvent::TurnStart{id,..} if id==turn))?;
    let mut message = None;
    for event in &session.events[start + 1..] {
        match event {
            SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. } => break,
            SessionEvent::StepStart { .. } | SessionEvent::ToolCall { .. } => message = None,
            SessionEvent::AssistantMessage { text, .. } => message = Some(text.as_str()),
            _ => {}
        }
    }
    message
}

async fn run_team_command(runtime: Arc<Runtime>, command: TeamCmd) -> Result<()> {
    use anyhow::Context;
    use serde_json::json;
    let preview = matches!(&command, TeamCmd::Impact { json: false, .. });
    let memory_preview = matches!(&command, TeamCmd::MemoryImpact { json: false, .. });
    let result_diff = matches!(&command, TeamCmd::ResultDiff { json: false, .. });
    let result_readers = matches!(&command, TeamCmd::ResultReaders { json: false, .. });
    let threads = match &command {
        TeamCmd::ResultThreads {
            tunnel_id,
            message_id,
            ..
        } => Some((tunnel_id.clone(), message_id.clone())),
        _ => None,
    };
    let text_threads = matches!(&command, TeamCmd::ResultThreads { json: false, .. });
    let output = match &command {
        TeamCmd::Recover(args) => args.output,
        TeamCmd::ReviseEdition(args) => args.output,
        TeamCmd::Admin { output, .. }
        | TeamCmd::Run { output, .. }
        | TeamCmd::RefreshAffected { output, .. }
        | TeamCmd::Message { output, .. }
        | TeamCmd::Plan { output, .. }
        | TeamCmd::Handoff { output, .. } => *output,
        _ => None,
    };
    let text =
        team_output::text_requested(output, std::io::IsTerminal::is_terminal(&std::io::stdout()));
    let (method, params, wait) = match command {
        TeamCmd::Admin {
            message,
            id,
            last,
            profile,
            existing_roles_only,
            budget,
            ..
        } => {
            let id = if last {
                Some(project_command::last_team(&runtime)?)
            } else {
                id
            };
            (
                "teams/admin",
                budget.attach(json!({"message":message,"id":id,"profile_id":profile,"allow_new_roles":!existing_roles_only}))?,
                true,
            )
        }
        TeamCmd::Plan {
            goal, profile, run, ..
        } => ("teams/plan", json!({"goal":goal,"profile_id":profile}), run),
        TeamCmd::Create { file, budget } => (
            "teams/create",
            budget.attach(serde_json::from_slice(&std::fs::read(file)?)?)?,
            false,
        ),
        TeamCmd::Budget(args) => return args.run(runtime).await,
        TeamCmd::RecoveryHistory(args) => return args.run(runtime).await,
        TeamCmd::Feedback(args) => return args.run(&runtime),
        TeamCmd::Recover(args) => {
            let Some(params) = args.prepare(&runtime, text)? else {
                return Ok(());
            };
            ("teams/recover", params, true)
        }
        TeamCmd::Prices { refresh, json } => {
            return team_planner::budget_prices(runtime, refresh, json).await
        }
        TeamCmd::List => ("teams/list", json!({}), false),
        TeamCmd::Get {
            id,
            assists: true,
            json,
            ..
        } => {
            let team = runtime.teams.inspection(&runtime, &id)?;
            println!("{}", team_output::assists::render(&team, json)?);
            return Ok(());
        }
        TeamCmd::Get {
            id, choices: true, ..
        } => {
            let team = runtime.teams.inspection(&runtime, &id)?;
            println!("{}", team_output::render_choices(&team));
            return Ok(());
        }
        TeamCmd::Get { id, .. } => ("teams/get", json!({"id":id}), false),
        TeamCmd::Impact { id, .. } => ("teams/impact", json!({"id":id}), false),
        TeamCmd::MemoryImpact { id, .. } => ("teams/memoryImpact", json!({"id":id}), false),
        TeamCmd::ResultEditions(args) => return team_editions::run(runtime, args).await,
        TeamCmd::RevisionChanges(args) => return team_revision_changes::run(runtime, args).await,
        TeamCmd::ReviewFixes {
            team_id,
            review_id,
            send,
            item,
        } => {
            let mut params =
                json!({"workspace":runtime.workspace_root,"team_id":team_id,"review_id":review_id});
            if let Some(preview) = send {
                params["preview_id"] = json!(preview);
                params["items"] = json!(item);
                ("teams/applyReviewFixes", params, true)
            } else {
                ("teams/reviewFixes", params, false)
            }
        }
        TeamCmd::ReviseEdition(args) => {
            let (params, send) = args.params(&runtime)?;
            if !send {
                let report = team_service::dispatch(runtime, "teams/previewRevision", &params)
                    .await
                    .unwrap()?;
                team_revision::print_preview(&report, text)?;
                return Ok(());
            }
            ("teams/reviseEdition", params, true)
        }
        TeamCmd::ResultInbox(args) => return team_inbox::list(runtime, args).await,
        TeamCmd::ResultReminder(args) => return team_inbox::change(runtime, args).await,
        TeamCmd::ResultThreads {
            team_id, agent_id, ..
        }
        | TeamCmd::ResultReaders {
            team_id, agent_id, ..
        } => {
            let team = runtime.teams.inspection(&runtime, &team_id)?;
            let mut matches = aris_core::harness::admin_workers(&team).filter(|a| a.id == agent_id);
            let role = matches.next().context("请指定当前团队的工作角色 ID")?;
            anyhow::ensure!(matches.next().is_none(), "角色 ID 不唯一，请核对团队记录");
            let mut target = json!({"workspace":runtime.workspace_root,
                "team_id":team_id,"agent_id":agent_id,"session_id":role.session_id});
            if let Some((tunnel, message)) = threads {
                if tunnel.is_some() || message.is_some() {
                    target["tunnel_id"] = json!(tunnel);
                    target["message_id"] = json!(message);
                }
                ("teams/resultThreads", target, false)
            } else {
                target["run_id"] = json!(role.run_id.as_deref().context("角色尚无交付记录")?);
                ("teams/resultReaders", target, false)
            }
        }
        TeamCmd::ResultDiff {
            session_id,
            turn_id,
            result_id,
            ..
        } => (
            "teams/compareResult",
            json!({"session_id":session_id,"turn_id":turn_id,"result_id":result_id}),
            false,
        ),
        TeamCmd::Estimate {
            id,
            memory,
            inbox,
            accepted,
            team,
            with_billing,
            json,
        } => {
            if accepted {
                return team_estimate::show_accepted(runtime, team, with_billing, json).await;
            }
            return team_estimate::show(runtime, id, memory, inbox, team, with_billing, json).await;
        }
        TeamCmd::Queue(args) => return team_queue::run(runtime, args).await,
        TeamCmd::QueueResume(args) => return team_queue::resume::run(runtime, args).await,
        TeamCmd::QueueStatus { id, json } => {
            return team_queue::show_status(runtime, id, json).await;
        }
        TeamCmd::QueueHistory { json } => {
            return team_queue::history::show(runtime, json).await;
        }
        TeamCmd::QueueUsage {
            id,
            with_billing,
            json,
        } => {
            return team_queue::usage::show(runtime, id, with_billing, json).await;
        }
        TeamCmd::ReviewUsage(args) => return args.run(runtime).await,
        TeamCmd::QueueStop { id, json } => {
            return team_queue::show(Some(&team_queue::stop(runtime, id).await?), json);
        }
        TeamCmd::RefreshAffected { id, revision, .. } => (
            "teams/refreshAffected",
            json!({"id":id,"revision":revision}),
            true,
        ),
        TeamCmd::Run { id, .. } => ("teams/run", json!({"id":id}), true),
        TeamCmd::Message {
            id, message, agent, ..
        } => (
            "teams/message",
            json!({"id":id,"agent_id":agent,"message":message,"cascade":true}),
            true,
        ),
        TeamCmd::Checkpoint { id, label } => {
            ("teams/checkpoint", json!({"id":id,"label":label}), false)
        }
        TeamCmd::Restore { id, checkpoint_id } => (
            "teams/restore",
            json!({"id":id,"checkpoint_id":checkpoint_id}),
            false,
        ),
        TeamCmd::Handoff {
            id,
            from,
            to,
            instruction,
            ..
        } => (
            "teams/handoff",
            json!({"id":id,"from":from,"to":to,"instruction":instruction}),
            true,
        ),
    };
    let round_start = if wait && text {
        params
            .get("id")
            .unwrap_or(&params["team_id"])
            .as_str()
            .map(|id| runtime.teams.get(id).map(|team| team.events.len()))
            .transpose()?
            .unwrap_or(0)
    } else {
        0
    };
    let mut result = team_service::dispatch(runtime.clone(), method, &params)
        .await
        .unwrap()?;
    if preview {
        let report =
            serde_json::from_value(result["impact"].take()).context("无法读取团队影响预览")?;
        println!("{}", team_impact::render(&report));
        return Ok(());
    }
    if memory_preview {
        let report = serde_json::from_value(result).context("无法读取记忆变更影响的交付")?;
        println!("{}", team_impact::render_memory(&report));
        return Ok(());
    }
    if result_diff {
        println!("{}", team_result_diff::render(&result)?);
        return Ok(());
    }
    if result_readers {
        println!("{}", team_result_diff::render_readers(&result)?);
        return Ok(());
    }
    if text_threads {
        println!("{}", team_result_diff::render_threads(&result)?);
        return Ok(());
    }
    if !wait {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if method == "teams/applyReviewFixes" {
        // Reuse the controller wait, cancellation and output paths. Keep the
        // web receipt small and avoid returning the full team via the RPC.
        let id = result["team_id"].as_str().context("修订回执缺少团队编号")?;
        result = json!({"team":runtime.teams.get(id)?});
    }
    let id = result["team"]["id"]
        .as_str()
        .context("team id missing from response")?
        .to_owned();
    if method == "teams/plan" {
        result = json!({"team":runtime.teams.start_all(runtime.clone(), &id)?});
    }
    let request_id = (method == "teams/admin")
        .then(|| result["team"]["admin"]["request_id"].as_str())
        .flatten()
        .map(str::to_owned);
    let mut interrupted = false;
    let mut event_cursor = result["team"]["events"].as_array().map_or(0, Vec::len);
    loop {
        let team = runtime.teams.get(&id)?;
        for event in team.events.iter().skip(event_cursor) {
            eprintln!(
                "{} [{}] {}",
                event.at,
                event.agent_id.as_deref().unwrap_or("team"),
                event.message
            );
        }
        event_cursor = team.events.len();
        if !matches!(team.status.as_str(), "planning" | "running" | "cancelling") {
            runtime.teams.wait_for_controller(&id).await?;
            aris_core::workflow_reviewer::wait_for_team(&runtime, &team).await?;
            runtime.computer.shutdown().await;
            if text {
                println!(
                    "{}",
                    team_output::render(&team, round_start, request_id.as_deref(), |role| {
                        aris_core::synthesis::current_worker_delivery(&runtime, &team, role)
                    })?
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&json!({"team":team}))?);
            }
            if team.status == "waiting_input" {
                anyhow::bail!(
                    "Team is waiting for input. Continue with aris team message {id} --agent <role-id> \"<reply>\""
                );
            }
            anyhow::ensure!(
                team.status == "completed"
                    || (method == "teams/admin"
                        && team.status == "idle"
                        && team
                            .admin
                            .as_ref()
                            .is_some_and(|admin| admin.phase == "answered")),
                "team finished with status {}",
                team.status
            );
            return Ok(());
        }
        tokio::select! {
            _=tokio::time::sleep(std::time::Duration::from_millis(200))=>{},
            _=tokio::signal::ctrl_c(), if !interrupted => { runtime.teams.cancel(&id)?; interrupted=true; }
        }
    }
}

fn emit_ndjson(event: &aris_protocol::EventEnvelope) {
    match serde_json::to_string(event) {
        Ok(value) => println!("{value}"),
        Err(err) => eprintln!("failed to encode JSON event: {err}"),
    }
}
