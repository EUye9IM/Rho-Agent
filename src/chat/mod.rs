//! 会话状态与 agent 工具循环的编排。
//! 一轮回合的流接收循环与取消判定在 `turn` 子模块；一批 tool_calls 的执行、
//! 结果提交与占位补齐在 `batch` 子模块。供应商/模型/思考档位的切换规则是
//! 配置域纯函数（`config::switch_*_selection`），这里只持有结果并按需重建适配器。
//! 持久化是可选能力（`with_store`）：每次历史回到合法边界写一份全量快照，
//! `-c` 恢复时由 `replace_history` + `replay` 把历史交还给渲染器。

mod batch;
mod turn;

pub use crate::message::ToolStatus;
pub use crate::message::{AssistantMsg, Msg, TokenUsage, ToolCall};

use crate::config::{self, Config, Provider, Selection};
use crate::context;
use crate::prompt::PromptContext;
use crate::provider::{self, ProviderAdapter, StreamEvent};
use crate::render::{self, RenderEvent};
use crate::store;
use crate::term::Cancel;
use crate::tools::ToolRegistry;
use crate::ui::Ui;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

/// 压缩被取消时展示的提示。
const COMPACT_CANCELLED_MSG: &str = "已取消压缩";
/// 没有可压缩的轮次时展示的提示。
const COMPACT_EMPTY_MSG: &str = "历史不足以压缩（可压缩的轮次不足）";
/// 摘要请求没有返回正文时展示的提示。
const COMPACT_EMPTY_RESULT_MSG: &str = "压缩返回空内容，历史未改动";

/// 一次流式请求的启动边界：生产实现起 worker 线程跑真实 HTTP；
/// 测试实现注入预编排事件序列（无网络）。
pub trait StreamLauncher: Send + Sync {
    fn launch(
        &self,
        adapter: Arc<dyn ProviderAdapter>,
        provider: Provider,
        body: Value,
        headers: Vec<(String, String)>,
        cancelled: Arc<AtomicBool>,
    ) -> Receiver<StreamEvent>;
}

/// 生产实现：每轮请求一个工作线程。
struct WorkerLauncher;

impl StreamLauncher for WorkerLauncher {
    fn launch(
        &self,
        adapter: Arc<dyn ProviderAdapter>,
        provider: Provider,
        body: Value,
        headers: Vec<(String, String)>,
        cancelled: Arc<AtomicBool>,
    ) -> Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            provider::stream_request(adapter, provider, body, headers, tx, cancelled);
        });
        rx
    }
}

/// 会话状态：历史 + 当前选择 + 适配器 + 工具注册表。
/// adapter 为 Arc 共享：会话长期持有，每轮 clone 一份按值传给 worker
/// （thread::spawn + detach 取消语义需 'static，不能借引用）；切换供应商时按新
/// protocol/compat 重建，与 selection 保持一致由本类型的方法维护，字段不对外暴露。
/// thinking 唯一真值源是 selection.thinking（switch_* 同步更新）。
/// launcher 与 tools 是测试注入边界：`with_launcher` / `with_tools` 替换，
/// 配置与选择经 `cfg()` / `selection()` 只读访问。
pub struct Session {
    cfg: Config,
    selection: Selection,
    adapter: Arc<dyn ProviderAdapter>,
    launcher: Arc<dyn StreamLauncher>,
    tools: ToolRegistry,
    /// rho 启动目录，用于解析工具的相对路径。
    cwd: PathBuf,
    /// 启动种子：配置 system 与启动期注入的 system 消息；`/clear` 按此重建。
    seed: Vec<Msg>,
    /// 模型可见的会话消息；只由 agent loop 写入，对外只读。
    context: PromptContext,
    /// 最近一次回合最后一次成功请求的用量；提示符前的状态行使用。
    last_usage: Option<TokenUsage>,
    /// 会话文件路径；None 表示纯内存会话（测试与未启用持久化时）。
    store: Option<PathBuf>,
    /// 写盘失败已提示过：同一进程内只提示一次。
    save_failed: bool,
}

/// REPL → agent loop 的内部错误通道。
pub type ChatResult<T> = Result<T, Quit>;

/// 退出请求（REPL 层判定后传入；占位补齐与清理完成后上抛）。
#[derive(Debug)]
pub struct Quit;

/// 一轮回合的终态。
#[derive(Debug)]
pub enum TurnEnd {
    /// 正常完成（最终 assistant 无 tool_calls）
    Done,
    /// 轮内错误（已展示，保留已完成历史，回 REPL）
    Error(String),
    /// 用户取消（占位已补齐，回 REPL）
    Cancelled,
    /// 终端 I/O 失败（REPL 无法继续，exit 1；占位已补齐）
    Fatal(String),
}

impl Session {
    /// thinking 已在 main 层校验并写入 selection.thinking（resolve_thinking，非法 exit 2）。
    /// context 以 cfg.prompt.system 播种（Msg::System；省略则不含配置提供的 system 消息）。
    pub fn new(cfg: Config, selection: Selection, adapter: Arc<dyn ProviderAdapter>) -> Self {
        let seed = cfg
            .prompt
            .system
            .as_deref()
            .map(|text| vec![Msg::system(text)])
            .unwrap_or_default();
        let context = PromptContext::new(&seed);
        Self {
            cfg,
            selection,
            adapter,
            launcher: Arc::new(WorkerLauncher),
            tools: ToolRegistry::builtin(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            seed,
            context,
            last_usage: None,
            store: None,
            save_failed: false,
        }
    }

    /// 只读历史（测试与 REPL 检查用）；写入路径留在 agent loop 内。
    pub fn history(&self) -> &[Msg] {
        self.context.messages()
    }

    /// 当前配置（命令层与补全快照读取）。
    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    /// 当前选择：供应商、模型与思考档位（命令层与补全快照读取）。
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// 启动期追加一条基线 system 消息：立即进入当前上下文，并在 `/clear` 时重新播种。
    /// 只在构造会话后、恢复历史前调用；`hint` 只在插入时展示给用户。
    pub fn with_seed_system(mut self, text: impl Into<String>, hint: Option<String>) -> Self {
        let msg = Msg::System {
            text: text.into(),
            hint,
        };
        self.seed.push(msg.clone());
        self.context.messages.push(msg);
        self
    }

    /// 在界面展示启动种子里所有带 hint 的 system 消息（新会话启动时调用一次）。
    pub fn announce_seed_hints(&self, ui: &mut dyn Ui) {
        emit_system_hints(ui, &self.seed);
    }

    /// 追加一条运行时 system 消息（不进入 `/clear` 的播种）；有 hint 时立即展示。
    pub fn append_system(
        &mut self,
        ui: &mut dyn Ui,
        text: impl Into<String>,
        hint: Option<String>,
    ) {
        let msg = Msg::System {
            text: text.into(),
            hint,
        };
        emit_system_hints(ui, std::slice::from_ref(&msg));
        self.context.messages.push(msg);
    }

    /// 测试注入边界：替换流式请求启动器（生产为每轮起 worker 线程的 `WorkerLauncher`）。
    pub fn with_launcher(mut self, launcher: Arc<dyn StreamLauncher>) -> Self {
        self.launcher = launcher;
        self
    }

    /// 测试注入边界：替换工具注册表（默认为内置 bash / read / write / edit）。
    pub fn with_tools(mut self, tools: ToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    /// 启用会话持久化：此后每次历史回到合法边界就写一次全量快照。
    /// 默认不持有存储，构造会话本身不接触文件系统。
    pub fn with_store(mut self, path: PathBuf) -> Self {
        self.store = Some(path);
        self
    }

    /// 用恢复的会话替换当前历史（`-c` 路径）。
    /// 文件里的 `Msg::System` / `Msg::Summary` 原样保留：会话是自包含的，
    /// 后续压缩语义变更不影响已存下的摘要。
    pub fn replace_history(&mut self, history: Vec<Msg>) {
        self.context = PromptContext::from_messages(history);
        self.last_usage = None;
    }

    /// 把历史重放到终端：`-c` 恢复后进 REPL 之前调用。
    /// `Msg::System` 正文不重放，带 `hint` 的项输出 `SystemHint`；其余按原顺序交给
    /// 渲染器，与当时的屏幕输出走同一条路径。
    pub fn replay(&self, ui: &mut dyn Ui) {
        for msg in self.context.messages() {
            match msg {
                Msg::System { hint, .. } => {
                    if let Some(hint) = hint {
                        emit(ui, RenderEvent::SystemHint(hint.clone()));
                    }
                }
                Msg::Summary(text) => emit(ui, RenderEvent::Summary(text.clone())),
                Msg::User(text) => emit(ui, RenderEvent::UserInput(text.clone())),
                Msg::Assistant(msg) => {
                    if let Some(reasoning) = &msg.reasoning {
                        emit(ui, RenderEvent::ReasoningDelta(reasoning.clone()));
                    }
                    if let Some(text) = &msg.text {
                        emit(ui, RenderEvent::TextDelta(text.clone()));
                    }
                    for call in &msg.tool_calls {
                        emit(
                            ui,
                            RenderEvent::ToolCall {
                                name: call.name.clone(),
                                summary: self.call_summary(call),
                            },
                        );
                    }
                }
                Msg::Tool {
                    name,
                    display,
                    status,
                    ..
                } => emit(
                    ui,
                    RenderEvent::ToolResult {
                        name: name.clone(),
                        display: display.clone(),
                        status: *status,
                    },
                ),
            }
        }
    }

    /// 重放工具调用行的摘要：与实时路径同规则（解析参数后交给工具，失败则用原始参数）。
    fn call_summary(&self, call: &ToolCall) -> String {
        match serde_json::from_str::<Value>(&call.arguments) {
            Ok(args) => self
                .tools
                .get(&call.name)
                .map(|tool| tool.summary(&args))
                .unwrap_or_else(|| args.to_string()),
            Err(_) => call.arguments.clone(),
        }
    }

    /// 写一次全量快照。写盘失败不影响对话：同一进程内只提示一次。
    fn save(&mut self, ui: &mut dyn Ui) {
        let Some(path) = &self.store else { return };
        if let Err(e) = store::save(path, self.context.messages()) {
            if !self.save_failed {
                self.save_failed = true;
                emit(
                    ui,
                    RenderEvent::Notice(format!(
                        "{}\n",
                        render::dim(&format!("[会话未保存：{e}]"))
                    )),
                );
            }
        }
    }

    /// `/clear`：历史重置为启动种子（配置 system 与启动期注入的 system），并立即落盘。
    pub fn clear(&mut self, ui: &mut dyn Ui) {
        self.context.reset(&self.seed);
        emit_system_hints(ui, &self.seed);
        self.last_usage = None;
        self.save(ui);
    }

    /// `/compact`：保留前导 system 块，把其余消息换成一条 `Msg::Summary`。
    ///
    /// 请求使用当前历史原样 + 末尾一条 user 指令，不裁剪消息；这样压缩请求与
    /// 之前的请求共享完整前缀，可命中上游缓存。摘要正文原样使用；
    /// 失败、空回复与取消都不改动历史。
    pub fn compact(&mut self, ui: &mut dyn Ui, cancel: &Cancel) -> ChatResult<()> {
        let Some(plan) = context::plan(self.context.messages()) else {
            emit(ui, RenderEvent::Error(COMPACT_EMPTY_MSG.into()));
            return Ok(());
        };
        let (start, end, dropped) = (plan.start, plan.end, plan.dropped());
        let prompt = self
            .cfg
            .prompt
            .compact
            .as_deref()
            .unwrap_or(context::DEFAULT_COMPACT_PROMPT);

        // 原样复制历史再追加指令：不改动已有消息，保证与之前请求共享前缀。
        let mut request = self.context.messages().to_vec();
        request.push(Msg::User(prompt.to_string()));
        // thinking 传 None：摘要不需要思维链。
        let body = self.adapter.build_body(
            &request,
            &self.selection.model,
            &self.selection.model_id,
            None,
            &self.tools.specs(),
        );

        match self.drive_stream(ui, cancel, body, false, COMPACT_CANCELLED_MSG) {
            turn::StreamOutcome::Final { msg, usage: _ } => {
                let Some(summary) = msg
                    .text
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
                else {
                    emit(ui, RenderEvent::Error(COMPACT_EMPTY_RESULT_MSG.into()));
                    return Ok(());
                };
                let before = crate::render::compact_tokens(context::estimate_tokens(
                    &self.context.messages()[start..end],
                ));
                let after = crate::render::compact_tokens(context::estimate_text(&summary));
                self.context
                    .messages
                    .splice(start..end, [Msg::Summary(summary)]);
                self.last_usage = None;
                emit(
                    ui,
                    RenderEvent::Notice(format!(
                        "已压缩 {dropped} 条消息 → 摘要（约 {before} → {after} tokens）\n"
                    )),
                );
                // 压缩是最贵的一次请求，结果立即落盘：中途退出也不会白做。
                self.save(ui);
                Ok(())
            }
            // 错误与取消已由 drive_stream 渲染。
            turn::StreamOutcome::Error(_) | turn::StreamOutcome::Cancelled => Ok(()),
            turn::StreamOutcome::Quit => Err(Quit),
        }
    }

    fn build_body(&self) -> serde_json::Value {
        let thinking = self
            .selection
            .thinking
            .as_ref()
            .and_then(|level| self.selection.model.thinking.get(level));
        let tools = self.tools.specs();
        self.adapter.build_body(
            self.context.messages(),
            &self.selection.model,
            &self.selection.model_id,
            thinking,
            &tools,
        )
    }

    /// 切换供应商（REPL /provider）：联动重置模型与 thinking，并按新 provider
    /// 重建适配器（compat / protocol 可能不同）。规则在 config::switch_provider_selection。
    pub fn switch_provider(&mut self, id: &str) -> Result<(), String> {
        let selection = config::switch_provider_selection(&self.cfg, &self.selection, id)?;
        let adapter = provider::adapter_for(&selection.provider)?;
        self.selection = selection;
        self.adapter = adapter;
        self.last_usage = None;
        Ok(())
    }

    /// 切换模型（REPL /model）：跨供应商拒绝；thinking 重置。
    /// 规则在 config::switch_model_selection。
    pub fn switch_model(&mut self, id: &str) -> Result<(), String> {
        let selection = config::switch_model_selection(&self.cfg, &self.selection.provider_id, id)?;
        self.selection = selection;
        self.last_usage = None;
        Ok(())
    }

    /// 切换思考档位（REPL /thinking）：无效档位拒绝；更新 selection.thinking。
    /// 规则在 config::switch_thinking_selection。
    pub fn switch_thinking(&mut self, level: &str) -> Result<(), String> {
        let selection = config::switch_thinking_selection(&self.selection, level)?;
        self.selection = selection;
        Ok(())
    }
}

/// 渲染事件转发（agent loop → ui.print）。
fn emit(ui: &mut dyn Ui, ev: RenderEvent) {
    ui.print(&ev);
}

fn emit_system_hints(ui: &mut dyn Ui, messages: &[Msg]) {
    for msg in messages {
        if let Msg::System {
            hint: Some(hint), ..
        } = msg
        {
            emit(ui, RenderEvent::SystemHint(hint.clone()));
        }
    }
}
