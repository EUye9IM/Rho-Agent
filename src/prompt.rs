//! 模型可见的会话消息。启动种子（配置 system、项目说明）与 `/clear` 重新播种；
//! 压缩由 `chat` 负责，保留前导 system 块并改写其余消息。
//! 这里不负责发请求、渲染或落盘。

use crate::message::Msg;

/// 会话消息容器。开头是零条或多条 `Msg::System`；`/clear` 用种子重建。
pub struct PromptContext {
    pub(crate) messages: Vec<Msg>,
}

impl PromptContext {
    pub fn new(seed: &[Msg]) -> Self {
        Self {
            messages: seed.to_vec(),
        }
    }

    pub fn from_messages(messages: Vec<Msg>) -> Self {
        Self { messages }
    }

    pub fn messages(&self) -> &[Msg] {
        &self.messages
    }

    /// `/clear`：只保留传入的启动种子（通常是配置 system 与已加载的项目说明）。
    pub fn reset(&mut self, seed: &[Msg]) {
        self.messages = seed.to_vec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_seeds_all_system_messages_in_order() {
        let seed = vec![Msg::system("sys1"), Msg::system("sys2")];
        let context = PromptContext::new(&seed);
        assert!(matches!(
            context.messages(),
            [Msg::System { text: a, .. }, Msg::System { text: b, .. }] if a == "sys1" && b == "sys2"
        ));
    }

    #[test]
    fn new_with_empty_seed_has_no_messages() {
        let context = PromptContext::new(&[]);
        assert!(context.messages().is_empty());
    }

    #[test]
    fn reset_replaces_history_and_reseeds_system() {
        let mut context = PromptContext::from_messages(vec![Msg::User("hi".into())]);
        let seed = vec![Msg::system_with_hint("new", "hint")];
        context.reset(&seed);
        assert!(matches!(
            context.messages(),
            [Msg::System { text, hint: Some(hint) }] if text == "new" && hint == "hint"
        ));
        context.reset(&[]);
        assert!(context.messages().is_empty());
    }

    #[test]
    fn from_messages_preserves_order() {
        let context =
            PromptContext::from_messages(vec![Msg::User("u".into()), Msg::Summary("s".into())]);
        assert!(matches!(&context.messages()[0], Msg::User(u) if u == "u"));
        assert!(matches!(&context.messages()[1], Msg::Summary(s) if s == "s"));
    }
}
