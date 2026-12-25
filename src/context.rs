//! 上下文压缩：切点规划与内置摘要指令。
//!
//! 压缩由 `/compact` 手动触发：保留开头的连续 system 块，其余消息换成一条
//! `Msg::Summary`。发给模型的请求是当前历史原样 + 末尾一条 user 指令，不做裁剪；
//! 历史只在摘要成功返回后才改写。

use crate::message::Msg;

/// 内置摘要指令：与 `src/config/default.toml` 的 `[prompt].compact` 保持一致
/// （`tests` 里的 `builtin_prompt_matches_constant` 是这条同步的护栏）。
pub const DEFAULT_COMPACT_PROMPT: &str = r#"你现在作为这个 AI 编程助手的压缩引擎。将上面的对话浓缩成一个结构化检查点，使另一个模型能够在不丢失关键上下文的情况下继续工作。

严格输出下面的 Markdown 结构：保留每个部分，并按顺序排列。使用简洁的项目符号，而不是散文段落。空部分写"(none)"——绝不要删除任何部分。

## 主要请求与意图
- [用户的原始目标和不断演变的目标；在确切措辞很重要时逐字引用]

## 关键技术概念
- [涉及的技术、框架、模式和约定]

## 文件与代码
- [确切路径：为什么重要，关键改动或代码片段]

## 错误与修复
- [错误：如何解决的，以及相关的用户反馈]

## 待办任务
- [已明确请求但尚未完成的工作]

## 当前工作
- [在此检查点时，精确说明正在进行的工作]

## 下一步
- [与最近请求直接一致的单一下一步行动，或"(none)"]

## 关键上下文
- [决策及其理由、约束、用户偏好、未决问题、继续所需的数据]

规则：
- 用简洁的中文工程性语言书写。保留确切的文件路径、命令、错误字符串、标识符、数值、函数签名和语法片段。
- 忠实记录用户反馈和明确指令，尤其是纠正意见。
- 不要提及本次摘要请求，也不要提及上下文已被压缩。
- 只输出检查点文本：不要调用任何工具或采取任何其他操作。
- 如果上面已经包含一个先前的检查点（上一轮的压缩摘要，以系统消息给出），不要逐字照搬：保留仍然成立的事实，丢弃过时信息，把较新的信息合并进同一结构下的单一汇总摘要。"#;

/// 一次压缩的切点：前导 system 块之后的消息全部换成一条摘要。
#[derive(Debug)]
pub struct Plan {
    /// 被替换区间的起点（前导 system 块之后）。
    pub start: usize,
    /// 被替换区间的终点（不含），即历史末尾。
    pub end: usize,
}

impl Plan {
    /// 被替换掉的消息条数。
    pub fn dropped(&self) -> usize {
        self.end - self.start
    }
}

/// 规划一次压缩：前导 system 块之后至少有一条用户消息时，全部换成摘要。
/// 只保留开头连续的 `Msg::System`，中途追加的 system 消息随其余历史一起被替换；
/// `Assistant(tool_calls)` 与 `Tool` 的配对随整段一起替换。
pub fn plan(history: &[Msg]) -> Option<Plan> {
    let start = history
        .iter()
        .take_while(|msg| matches!(msg, Msg::System { .. }))
        .count();
    let end = history.len();
    if end <= start || !history[start..].iter().any(|m| matches!(m, Msg::User(_))) {
        return None;
    }
    Some(Plan { start, end })
}

/// 粗估一段历史的 token 数：ASCII 4 字符 ≈ 1 token，非 ASCII 1 字符 ≈ 1 token，
/// 每条消息再计 4。中文因此偏保守（DeepSeek 实际约 0.6 token/字）。
/// 用于压缩结果提示。
pub fn estimate_tokens(msgs: &[Msg]) -> u64 {
    msgs.iter().map(message_tokens).sum()
}

/// 单段文本的 token 估算（摘要正文的规模提示用）。
pub fn estimate_text(text: &str) -> u64 {
    text_tokens(text)
}

fn message_tokens(msg: &Msg) -> u64 {
    4 + match msg {
        Msg::System { text, .. } | Msg::User(text) | Msg::Summary(text) => text_tokens(text),
        Msg::Assistant(assistant) => {
            assistant.text.as_deref().map_or(0, text_tokens)
                + assistant.reasoning.as_deref().map_or(0, text_tokens)
                + assistant
                    .tool_calls
                    .iter()
                    .map(|call| 4 + text_tokens(&call.name) + text_tokens(&call.arguments))
                    .sum::<u64>()
        }
        Msg::Tool { content, .. } => text_tokens(content),
    }
}

fn text_tokens(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii.div_ceil(4) + wide
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::AssistantMsg;

    fn user(text: &str) -> Msg {
        Msg::User(text.into())
    }

    fn assistant(text: &str) -> Msg {
        Msg::Assistant(AssistantMsg {
            text: Some(text.into()),
            reasoning: None,
            tool_calls: vec![],
        })
    }

    /// 5 轮：每轮 User + Assistant。
    fn five_turns() -> Vec<Msg> {
        let mut history = vec![Msg::system("sys")];
        for i in 1..=5 {
            history.push(user(&format!("u{i}")));
            history.push(assistant(&format!("a{i}")));
        }
        history
    }

    #[test]
    fn plan_keeps_all_leading_system_messages() {
        let mut history = five_turns();
        history.insert(1, Msg::system_with_hint("doc", "hint"));
        let plan = plan(&history).unwrap();
        assert_eq!(plan.start, 2);
        assert_eq!(plan.end, 12);
    }

    #[test]
    fn plan_compacts_mid_history_system_messages() {
        let history = vec![
            Msg::system("sys"),
            user("u1"),
            Msg::system("time"),
            assistant("a1"),
        ];
        let plan = plan(&history).unwrap();
        assert_eq!(plan.start, 1);
        assert_eq!(plan.end, 4);
    }

    #[test]
    fn plan_replaces_everything_after_system() {
        let history = five_turns();
        let plan = plan(&history).unwrap();
        assert_eq!(plan.start, 1);
        assert_eq!(plan.end, 11);
        assert_eq!(plan.dropped(), 10);
    }

    #[test]
    fn plan_without_system_starts_at_zero() {
        let mut history = five_turns();
        history.remove(0);
        let plan = plan(&history).unwrap();
        assert_eq!(plan.start, 0);
        assert_eq!(plan.end, 10);
        assert_eq!(plan.dropped(), 10);
    }

    #[test]
    fn plan_needs_a_user_message_after_system() {
        assert!(plan(&[]).is_none());
        assert!(plan(&[Msg::system("sys")]).is_none());
        assert!(plan(&[Msg::system("sys"), Msg::Summary("old".into())]).is_none());

        let history = vec![Msg::system("sys"), user("u1"), assistant("a1")];
        assert!(plan(&history).is_some());
    }

    #[test]
    fn plan_replaces_a_previous_summary_with_new_turns() {
        let history = vec![
            Msg::system("sys"),
            Msg::Summary("old".into()),
            user("u1"),
            assistant("a1"),
        ];
        let plan = plan(&history).unwrap();
        assert_eq!(plan.start, 1);
        assert_eq!(plan.end, 4);
        assert_eq!(plan.dropped(), 3);
    }

    #[test]
    fn estimate_tokens_is_ascii_and_cjk_aware() {
        assert_eq!(estimate_text(""), 0);
        assert_eq!(estimate_text("abcd"), 1);
        assert_eq!(estimate_text("abcde"), 2); // 向上取整
        assert_eq!(estimate_text("中文"), 2);
        assert_eq!(estimate_text("a中"), 2);
        // 每条消息固定 4 的开销。
        assert_eq!(estimate_tokens(&[user("")]), 4);
        assert_eq!(estimate_tokens(&[]), 0);
    }

    #[test]
    fn builtin_prompt_matches_constant() {
        let cfg = crate::config::load_str(crate::config::BUILTIN_TOML, "<内置>").unwrap();
        assert_eq!(cfg.prompt.compact.as_deref(), Some(DEFAULT_COMPACT_PROMPT));
    }
}
