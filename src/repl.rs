//! REPL 循环：读取输入、处理斜杠命令、判定退出与 Ctrl-C 双按窗口。循环本体依赖 Ui trait。

use crate::chat::{Session, TurnEnd};
use crate::commands::{self, CommandEffect};
use crate::render::RenderEvent;
use crate::term::Cancel;
use crate::ui::{ReadOutcome, Ui, CTRL_C_WINDOW};
use std::time::Instant;

/// REPL 层的退出/致命错误（main 据此映射退出码 0/1）。
#[derive(Debug)]
pub enum ReplExit {
    /// /exit、空行 Ctrl-C 双按、Ctrl-D（正常退出，exit 0）
    Quit,
    /// REPL 无法继续的内部错误（exit 1）
    Fatal(String),
}

/// REPL 主循环。
pub fn run(ui: &mut dyn Ui, mut session: Session, cancel: &Cancel) -> Result<(), ReplExit> {
    // 上一次空行 Ctrl-C 的时刻；仅在本窗口内再按一次才退出。
    let mut ctrl_c_armed: Option<Instant> = None;
    // 初始提示、回合或命令之后打状态行；Ctrl-C/空输入重试不重复打。
    let mut status_pending = true;
    loop {
        // 上一轮清理期间记录的 quit：不等下一次输入，立即退出。
        if cancel.is_quit() {
            return Err(ReplExit::Quit);
        }

        if status_pending {
            ui.print(&RenderEvent::Status(session.status_line()));
            check_fatal(ui)?;
        }

        let outcome = ui.read_line(commands::completion_provider(&session));
        check_fatal(ui)?;
        status_pending = false;
        match outcome {
            ReadOutcome::Eof => {
                ui.set_ctrl_c_hint(false);
                return Ok(());
            }
            ReadOutcome::Interrupted { line_empty: false } => {
                // rustyline 已清空编辑行；用户还在输入，撤销武装。
                ctrl_c_armed = None;
                ui.set_ctrl_c_hint(false);
                continue;
            }
            ReadOutcome::Interrupted { line_empty: true } => {
                let now = Instant::now();
                if ctrl_c_armed.is_some_and(|armed| within_window(armed, now)) {
                    ui.set_ctrl_c_hint(false);
                    return Ok(());
                }
                // 第一次：武装并在提示符行尾显示灰提示，等第二次。
                ctrl_c_armed = Some(now);
                ui.set_ctrl_c_hint(true);
                continue;
            }
            ReadOutcome::Line(line) => {
                ctrl_c_armed = None;
                ui.set_ctrl_c_hint(false);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                status_pending = true;
                // 切轮：每条提交的输入（含斜杠命令）都开启新轮。旧轮未消费的 quit 结转到
                // 下一轮，提示符缝隙里误记的单次 cancel 丢弃；双按退出已由循环顶部拦截。
                if cancel.advance_epoch() {
                    return Err(ReplExit::Quit);
                }
                // 命令的 `/` 必须紧贴行首：行首留空白就让整行按普通输入发送，
                // 这样 `/home/x` 这类路径可以直接交给模型。
                if line.starts_with('/') {
                    let result = handle_command(ui, &mut session, cancel, trimmed)?;
                    check_fatal(ui)?;
                    if cancel.is_quit() {
                        return Err(ReplExit::Quit);
                    }
                    match result {
                        CommandResult::Continue => continue,
                        CommandResult::Exit => return Ok(()),
                    }
                }

                let turn = session.turn(ui, cancel, trimmed);
                cancel.clear_cancel();
                check_fatal(ui)?;
                // turn 内部任何返回路径都不应把 pending quit 丢给下一次输入。
                if cancel.is_quit() {
                    return Err(ReplExit::Quit);
                }
                // 状态栏在下一轮提示符前统一输出。
                match turn {
                    Ok(TurnEnd::Fatal(e)) => return Err(ReplExit::Fatal(e)),
                    Ok(_) => {}
                    Err(_) => return Err(ReplExit::Quit),
                }
            }
        }
    }
}

fn check_fatal(ui: &mut dyn Ui) -> Result<(), ReplExit> {
    match ui.take_fatal() {
        Some(e) => Err(ReplExit::Fatal(e)),
        None => Ok(()),
    }
}

/// 两次空行 Ctrl-C 的间隔是否仍在双按窗口内。
fn within_window(armed: Instant, now: Instant) -> bool {
    now.saturating_duration_since(armed) < CTRL_C_WINDOW
}

/// 斜杠命令处理：解析与执行委托给 `commands`，这里只负责把结果转成 UI 输出。
/// 需要流式请求的命令（`/compact`）交给 `Session`，输出由 Session 自己渲染。
fn handle_command(
    ui: &mut dyn Ui,
    session: &mut Session,
    cancel: &Cancel,
    line: &str,
) -> Result<CommandResult, ReplExit> {
    match commands::execute(session, line) {
        Ok(CommandEffect::Exit) => Ok(CommandResult::Exit),
        Ok(CommandEffect::Continue(message)) => {
            text(ui, &message);
            Ok(CommandResult::Continue)
        }
        Ok(CommandEffect::Compact) => {
            let result = session.compact(ui, cancel);
            cancel.clear_cancel();
            result.map_err(|_| ReplExit::Quit)?;
            Ok(CommandResult::Continue)
        }
        Ok(CommandEffect::Clear) => {
            session.clear(ui);
            text(ui, "已清空对话历史");
            Ok(CommandResult::Continue)
        }
        Err(e) => {
            emit_error(ui, e);
            Ok(CommandResult::Continue)
        }
    }
}

/// 命令输出：界面文本，不走 markdown 渲染。
fn text(ui: &mut dyn Ui, message: &str) {
    ui.print(&RenderEvent::Notice(format!("{message}\n")));
}

fn emit_error(ui: &mut dyn Ui, message: impl Into<String>) {
    ui.print(&RenderEvent::Error(message.into()));
}

enum CommandResult {
    Continue,
    Exit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn window_covers_exactly_two_seconds() {
        let armed = Instant::now();
        assert!(within_window(armed, armed));
        assert!(within_window(
            armed,
            armed + CTRL_C_WINDOW - Duration::from_millis(1)
        ));
        assert!(!within_window(armed, armed + CTRL_C_WINDOW));
        assert!(!within_window(armed, armed + Duration::from_secs(30)));
    }
}
