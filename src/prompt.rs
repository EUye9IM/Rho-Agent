//! 模型可见的会话消息。system 由创建或 `/clear` 播种；压缩由 `chat` 负责，
//! 直接改写 system 之后的消息。这里不负责发请求、渲染或落盘。

use crate::message::Msg;

/// 会话消息容器。第一条通常是 `Msg::System`；`/clear` 会按当前配置重新播种。
pub struct PromptContext {
    pub(crate) messages: Vec<Msg>,
}

impl PromptContext {
    pub fn new(system: Option<&str>) -> Self {
        Self {
            messages: seeded(system),
        }
    }

    pub fn from_messages(messages: Vec<Msg>) -> Self {
        Self { messages }
    }

    pub fn messages(&self) -> &[Msg] {
        &self.messages
    }

    /// `/clear`：只保留按当前配置重新播种的 system 消息。
    pub fn reset(&mut self, system: Option<&str>) {
        self.messages = seeded(system);
    }
}

fn seeded(system: Option<&str>) -> Vec<Msg> {
    system
        .map(|text| vec![Msg::System(text.to_string())])
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_seeds_the_system_message() {
        let context = PromptContext::new(Some("sys"));
        assert!(matches!(context.messages(), [Msg::System(s)] if s == "sys"));
    }

    #[test]
    fn reset_replaces_history_and_reseeds_system() {
        let mut context = PromptContext::from_messages(vec![Msg::User("hi".into())]);
        context.reset(Some("new"));
        assert!(matches!(context.messages(), [Msg::System(s)] if s == "new"));
        context.reset(None);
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
