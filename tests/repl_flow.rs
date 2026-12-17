//! REPL 退出语义、斜杠命令与供应商/模型切换规则（无网络、无 TTY）。

use rho::chat::Session;
use rho::commands;
use rho::completion::CompletionProvider;
use rho::config;
use rho::provider;
use rho::render::RenderEvent;
use rho::repl::{self, ReplExit};
use rho::term::Cancel;
use rho::ui::{ReadOutcome, ScriptedUi, Ui};

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// 测试用临时文件序号：仅用于需要验证真实文件加载的测试。
static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn session_from(toml: &str) -> Session {
    let cfg = config::load_str(toml, "<测试配置>").unwrap();
    let selection = config::resolve_selection(&cfg, None, None).unwrap();
    let adapter = provider::adapter_for(&selection.provider).unwrap();
    Session::new(cfg, selection, adapter)
}

/// 保留一个真实文件加载路径的护栏：报错文案带文件路径。
#[test]
fn file_load_error_mentions_path() {
    let path = std::env::temp_dir().join(format!(
        "rho-repl-{}-{}.toml",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, "not valid toml =").unwrap();
    let err = config::load(&Some(path.display().to_string())).unwrap_err();
    let _ = std::fs::remove_file(&path);
    assert!(err.contains(&path.display().to_string()), "error was {err}");
}

fn session() -> Session {
    session_from(
        r#"
[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[models."mock/m"]
context_window = 1000
"#,
    )
}

const TWO_PROVIDERS: &str = r#"
[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[providers.other]
protocol = "openai_chat"
base_url = "http://127.0.0.1:2"

[models."mock/m"]
context_window = 1000
thinking_default = "high"

[models."mock/m".thinking]
low = { thinking = { type = "enabled" } }
high = { thinking = { type = "enabled" } }

[models."mock/n"]
context_window = 1000
thinking_default = "high"

[models."mock/n".thinking]
low = { thinking = { type = "enabled" } }
high = { thinking = { type = "enabled" } }

[models."other/m2"]
context_window = 1000
"#;

#[test]
fn slash_commands_then_exit() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/help".into()),
        ReadOutcome::Line("/model".into()),
        ReadOutcome::Line("/model mock/m".into()),
        ReadOutcome::Line("/provider".into()),
        ReadOutcome::Line("/thinking".into()),
        ReadOutcome::Line("/clear".into()),
        ReadOutcome::Line("/unknown".into()),
        ReadOutcome::Line("   ".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("可用模型"))));
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Error(t) if t.contains("未知命令"))));
}

#[test]
fn prompt_status_reflects_model_and_thinking_switch() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/model mock/n".into()),
        ReadOutcome::Line("/thinking low".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session_from(TWO_PROVIDERS), &cancel).unwrap();

    let statuses: Vec<_> = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::Status(status) => Some(status),
            _ => None,
        })
        .collect();
    assert_eq!(statuses.len(), 3);
    // 初始提示符前：默认模型与 thinking_default。
    assert_eq!(statuses[0].model, "mock/m");
    assert_eq!(statuses[0].thinking.as_deref(), Some("high"));
    // /model 之后的下一次提示符前：新模型。
    assert_eq!(statuses[1].model, "mock/n");
    assert_eq!(statuses[1].thinking.as_deref(), Some("high"));
    // /thinking 之后的下一次提示符前：新档位。
    assert_eq!(statuses[2].model, "mock/n");
    assert_eq!(statuses[2].thinking.as_deref(), Some("low"));
}

#[test]
fn readonly_command_reports_mode_and_validates_arguments() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/readonly".into()),
        ReadOutcome::Line("/readonly maybe".into()),
        ReadOutcome::Line("/readonly off".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();

    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("当前模式：读写"))));
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Error(t) if t.contains("用法：/readonly [on|off]"))));
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("已退出只读模式"))));
    assert!(ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::Status(status) => Some(status),
            _ => None,
        })
        .all(|status| !status.read_only));
}

#[test]
fn readonly_switch_tracks_sandbox_availability() {
    let sandbox_ok = rho::sandbox::Sandbox::locate().is_ok();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/readonly on".into()),
        ReadOutcome::Line("/readonly".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();

    let statuses: Vec<_> = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::Status(status) => Some(status),
            _ => None,
        })
        .collect();
    if sandbox_ok {
        assert!(ui
            .rendered
            .iter()
            .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("已进入只读模式"))));
        assert!(ui
            .rendered
            .iter()
            .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("当前模式：只读"))));
        assert!(ui
            .rendered
            .iter()
            .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("write / edit：不可用"))));
        assert!(!statuses[0].read_only);
        assert!(statuses[1].read_only);
        assert!(statuses[2].read_only);
    } else {
        assert!(ui
            .rendered
            .iter()
            .any(|e| matches!(e, RenderEvent::Error(t) if t.contains("未找到"))));
        assert!(ui
            .rendered
            .iter()
            .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("当前模式：读写"))));
        assert!(statuses.iter().all(|status| !status.read_only));
    }
}

#[test]
fn compact_without_enough_history_reports_error() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/compact".into()),
        ReadOutcome::Line("/compact extra".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Error(t) if t.contains("历史不足以压缩"))));
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Error(t) if t.contains("用法：/compact"))));
}

#[test]
fn leading_space_sends_the_line_as_input() {
    // 命令的 `/` 必须紧贴行首：前导空白让本行按普通输入进一个回合。
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line(" /help".into()),
        ReadOutcome::Line("  /exit".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();
    // 两行都没执行命令：既没有 help 正文，也没有提前退出（否则第二条读不到）。
    assert!(!ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("命令："))));
    // 三行输入各自在提示符前打了一次状态行。
    let prompts = ui
        .rendered
        .iter()
        .filter(|e| matches!(e, RenderEvent::Status(_)))
        .count();
    assert_eq!(prompts, 3);
}

#[test]
fn help_and_model_list_follow_current_provider() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/help".into()),
        ReadOutcome::Line("/model".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session_from(TWO_PROVIDERS), &cancel).unwrap();
    let text: String = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::TextDelta(t) | RenderEvent::Notice(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    // mock/m 声明了思考档位，help 应包含 /thinking。
    assert!(text.contains("/thinking"));
    // 用量只在提示符前的状态行展示，不是命令。
    assert!(!text.contains("/usage"));
    assert!(text.contains("/compact"));
    assert!(text.contains("/readonly"));
    // /model 只列当前 provider 的模型。
    assert!(text.contains("mock/m"));
    assert!(text.contains("mock/n"));
    assert!(!text.contains("other/m2"));
}

#[test]
fn help_hides_thinking_for_model_without_table() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/help".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(&mut ui, session(), &cancel).unwrap();
    let text: String = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::TextDelta(t) | RenderEvent::Notice(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(!text.contains("/thinking"));
}

#[test]
fn provider_switch_same_provider_preserves_model_and_thinking() {
    let mut s = session_from(TWO_PROVIDERS);
    s.switch_model("mock/n").unwrap();
    s.switch_thinking("low").unwrap();
    s.switch_provider("mock").unwrap();
    assert_eq!(s.selection().model_id, "mock/n");
    assert_eq!(s.selection().thinking.as_deref(), Some("low"));

    s.switch_provider("other").unwrap();
    assert_eq!(s.selection().model_id, "other/m2");
    assert_eq!(s.selection().thinking, None);
}

#[test]
fn model_switch_across_provider_is_rejected_before_key_check() {
    let mut s = session_from(
        r#"
[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[providers.other]
protocol = "openai_chat"
base_url = "http://127.0.0.1:2"
[providers.other.auth]
headers = { Authorization = "Bearer ${RHO_MISSING_KEY_FOR_TEST}" }

[models."mock/m"]
context_window = 1000

[models."other/m2"]
context_window = 1000
"#,
    );
    let err = s.switch_model("other/m2").unwrap_err();
    assert!(err.contains("请先 /provider other"), "error was {err}");
}

#[test]
fn implicit_selection_skips_provider_without_models() {
    let mut s = session_from(
        r#"
[providers.empty]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:2"

[models."mock/m"]
context_window = 1000
"#,
    );
    assert_eq!(s.selection().provider_id, "mock");
    assert_eq!(s.selection().model_id, "mock/m");
    s.switch_provider("empty").unwrap_err();
}

#[test]
fn default_model_wins_over_default_provider() {
    let s = session_from(
        r#"
default_provider = "a"
default_model = "mock/m"

[providers.a]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:2"

[models."a/m1"]
context_window = 1000

[models."mock/m"]
context_window = 1000
"#,
    );
    assert_eq!(s.selection().model_id, "mock/m");
    assert_eq!(s.selection().provider_id, "mock");
}

#[test]
fn unavailable_provider_is_marked_in_listing() {
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("/provider".into()),
        ReadOutcome::Line("/exit".into()),
    ]);
    let cancel = Cancel::new();
    repl::run(
        &mut ui,
        session_from(
            r#"
[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[providers.other]
protocol = "openai_chat"
base_url = "http://127.0.0.1:2"
[providers.other.auth]
headers = { Authorization = "Bearer ${RHO_MISSING_KEY_FOR_TEST}" }

[models."mock/m"]
context_window = 1000
"#,
        ),
        &cancel,
    )
    .unwrap();
    let text: String = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::TextDelta(t) | RenderEvent::Notice(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("other"));
    assert!(text.contains("不可用"));
}

struct FatalUi;

impl Ui for FatalUi {
    fn read_line(&mut self, _completer: Arc<dyn CompletionProvider>) -> ReadOutcome {
        ReadOutcome::Eof
    }

    fn print(&mut self, _ev: &RenderEvent) {}

    fn take_fatal(&mut self) -> Option<String> {
        Some("render boom".into())
    }
}

#[test]
fn ui_io_error_maps_to_exit_1() {
    let cancel = Cancel::new();
    match repl::run(&mut FatalUi, session(), &cancel) {
        Err(ReplExit::Fatal(e)) => assert_eq!(e, "render boom"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn eof_exits_normally() {
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![ReadOutcome::Eof]);
    assert!(repl::run(&mut ui, session(), &cancel).is_ok());
}

#[test]
fn single_empty_interrupt_only_arms() {
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Interrupted { line_empty: true },
        ReadOutcome::Line("/help".into()),
    ]);
    assert!(repl::run(&mut ui, session(), &cancel).is_ok());
    // 没退出：/help 确实执行了。
    assert!(!ui.rendered.is_empty());
    // 第一次空行 Ctrl-C 武装，提交行撤销；队列耗尽后的 Eof 也撤销。
    assert_eq!(ui.hints, vec![true, false, false]);
}

#[test]
fn double_empty_interrupt_exits() {
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Interrupted { line_empty: true },
        ReadOutcome::Interrupted { line_empty: true },
        ReadOutcome::Line("/help".into()),
    ]);
    assert!(repl::run(&mut ui, session(), &cancel).is_ok());
    // 第二次空行 Ctrl-C 已退出：后面的 /help 不该被执行。
    assert!(!ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("命令："))));
    // 第一次 Ctrl-C 后的重试不重复打状态行，只有初始那一条。
    assert_eq!(
        ui.rendered
            .iter()
            .filter(|e| matches!(e, RenderEvent::Status(_)))
            .count(),
        1
    );
    assert_eq!(ui.hints, vec![true, false]);
}

#[test]
fn editing_interrupt_disarms_before_exit() {
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Interrupted { line_empty: true },
        // 编辑中（行非空）Ctrl-C：清行并撤销武装，回提示符。
        ReadOutcome::Interrupted { line_empty: false },
        ReadOutcome::Interrupted { line_empty: true },
        ReadOutcome::Line("/help".into()),
    ]);
    assert!(repl::run(&mut ui, session(), &cancel).is_ok());
    // 第三次 Ctrl-C 只是重新武装，不该退出。
    assert!(!ui.rendered.is_empty());
    // 武装 → 编辑中按 Ctrl-C 撤销 → 再次武装 → 提交行撤销 → Eof 撤销。
    assert_eq!(ui.hints, vec![true, false, true, false, false]);
}

#[test]
fn submitted_line_clears_arm() {
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Interrupted { line_empty: true },
        // 空行回车清掉武装。
        ReadOutcome::Line(String::new()),
        ReadOutcome::Interrupted { line_empty: true },
        ReadOutcome::Line("/help".into()),
    ]);
    assert!(repl::run(&mut ui, session(), &cancel).is_ok());
    assert!(!ui.rendered.is_empty());
    // 空行回车也清掉武装，所以第三个 Ctrl-C 只能重新武装。
    assert_eq!(ui.hints, vec![true, false, true, false, false]);
}

#[test]
fn completion_follows_model_switch() {
    let mut session = session_from(
        r#"
[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:1"

[models."mock/a"]
context_window = 1000
thinking_default = "low"

[models."mock/a".thinking]
low = { thinking = { type = "enabled" } }
high = { thinking = { type = "enabled" } }

[models."mock/b"]
context_window = 1000
thinking_default = "medium"

[models."mock/b".thinking]
medium = { thinking = { type = "enabled" } }
"#,
    );

    let first = commands::completion_provider(&session);
    assert_eq!(
        replacements(first.complete("/thinking ", 10)),
        vec!["high", "low"]
    );

    session.switch_model("mock/b").unwrap();
    let second = commands::completion_provider(&session);
    assert_eq!(
        replacements(second.complete("/thinking ", 10)),
        vec!["medium"]
    );
}

fn replacements(completion: rho::completion::Completion) -> Vec<String> {
    completion
        .candidates
        .into_iter()
        .map(|candidate| candidate.replacement)
        .collect()
}
