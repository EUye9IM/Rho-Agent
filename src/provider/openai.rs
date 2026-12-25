//! OpenAI Chat Completions 适配器：请求体组装、流式 chunk 解析、finish_reason 记录。

use super::common::{default_headers, merge_thinking, model_name};
use super::{ChunkOutcome, FinishReason, ProviderAdapter, StreamEvent, TurnAcc};
use crate::config::{CompatConfig, Model, Provider};
use crate::message::{AssistantMsg, Msg, TokenUsage};
use crate::tools::ToolSpec;
use serde_json::{json, Map, Value};

pub struct OpenAiChatAdapter {
    /// compat 开关在构造时注入：非 OpenAI 标准的上线格式差异全在这里。
    pub compat: CompatConfig,
}

impl OpenAiChatAdapter {
    /// echo_reasoning：`reasoning_content` 随历史回传。
    pub fn new(compat: CompatConfig) -> Self {
        Self { compat }
    }
}

impl ProviderAdapter for OpenAiChatAdapter {
    fn endpoint(&self, p: &Provider) -> String {
        format!("{}/chat/completions", p.base_url.trim_end_matches('/'))
    }

    fn build_body(
        &self,
        hist: &[Msg],
        model: &Model,
        model_id: &str,
        thinking: Option<&Value>,
        tools: &[ToolSpec],
    ) -> Value {
        let messages: Vec<Value> = hist
            .iter()
            .map(|m| match m {
                Msg::System { text, .. } | Msg::Summary(text) => {
                    json!({ "role": "system", "content": text })
                }
                Msg::User(text) => json!({ "role": "user", "content": text }),
                Msg::Assistant(a) => {
                    let AssistantMsg {
                        text,
                        reasoning,
                        tool_calls,
                    } = a;
                    let mut obj = Map::new();
                    obj.insert("role".into(), json!("assistant"));
                    obj.insert(
                        "content".into(),
                        text.as_ref().map(|t| json!(t)).unwrap_or(Value::Null),
                    );
                    if self.compat.echo_reasoning {
                        if let Some(r) = reasoning {
                            obj.insert("reasoning_content".into(), json!(r));
                        }
                    }
                    if !tool_calls.is_empty() {
                        let calls: Vec<Value> = tool_calls
                            .iter()
                            .map(|c| {
                                json!({
                                    "id": c.id,
                                    "type": "function",
                                    "function": {
                                        "name": c.name,
                                        "arguments": c.arguments,
                                    }
                                })
                            })
                            .collect();
                        obj.insert("tool_calls".into(), Value::Array(calls));
                    }
                    Value::Object(obj)
                }
                Msg::Tool {
                    tool_call_id,
                    content,
                    ..
                } => {
                    json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content })
                }
            })
            .collect();

        let tools: Vec<Value> = tools
            .iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.parameters,
                    }
                })
            })
            .collect();
        let mut body = json!({
            "model": model_name(model, model_id),
            "messages": messages,
            "stream": true,
            "tools": tools,
        });
        // 输出上限交给供应商默认值。

        // 流式用量是 OpenAI 标准字段，每个请求都带上，状态栏据此显示用量与命中率。
        body["stream_options"] = json!({ "include_usage": true });
        if let Some(fragment) = thinking {
            merge_thinking(&mut body, fragment);
        }
        body
    }

    fn headers(&self, p: &Provider) -> Vec<(String, String)> {
        default_headers(p)
    }

    fn is_stream_end(&self, payload: &str) -> bool {
        payload.trim() == "[DONE]"
    }

    /// 解析单个 chunk：累积进 acc；有 text/reasoning 增量时返回 Delta。
    /// tool_calls 的组装只进 acc（不产生事件）；请求从不设置 n，choices 实际只有一条。
    fn parse_chunk(&self, chunk: &Value, acc: &mut TurnAcc) -> ChunkOutcome {
        // usage 可能出现在 choices 为空的末尾 chunk，必须在 choices 判空之前读取。
        if let Some(usage) = chunk.get("usage").and_then(parse_usage) {
            acc.usage = Some(usage);
        }
        let Some(choices) = chunk.get("choices").and_then(Value::as_array) else {
            return ChunkOutcome::Continue;
        };
        let mut delta_event = None;

        for (pos, choice) in choices.iter().enumerate() {
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                let text = delta
                    .get("content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let reasoning = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if text.is_some() || reasoning.is_some() {
                    if let Some(t) = &text {
                        acc.text.get_or_insert_with(String::new).push_str(t);
                    }
                    if let Some(r) = &reasoning {
                        acc.reasoning.get_or_insert_with(String::new).push_str(r);
                    }
                    delta_event = Some(StreamEvent::Delta { text, reasoning });
                }

                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for (fallback, call) in calls.iter().enumerate() {
                        let index = call
                            .get("index")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize)
                            .unwrap_or_else(|| pos + fallback);
                        let id = call
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let func = call.get("function");
                        let name = func
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let args_frag = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let slot = acc.tool_calls.entry(index).or_default();
                        if let Some(id) = &id {
                            slot.id = Some(id.clone());
                        }
                        if let Some(name) = &name {
                            slot.name = Some(name.clone());
                        }
                        slot.arguments.push_str(args_frag);
                    }
                }
            }

            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                acc.finish_reason = Some(finish_reason(reason));
            }
        }

        match delta_event {
            Some(StreamEvent::Delta { text, reasoning }) => ChunkOutcome::Delta { text, reasoning },
            _ => ChunkOutcome::Continue,
        }
    }
}

/// Chat Completions usage：prompt/completion/total，兼容 DeepSeek 的缓存命中字段。
fn parse_usage(value: &Value) -> Option<TokenUsage> {
    let input = value.get("prompt_tokens").and_then(Value::as_u64);
    let output = value.get("completion_tokens").and_then(Value::as_u64);
    let total = value.get("total_tokens").and_then(Value::as_u64);
    if input.is_none() && output.is_none() && total.is_none() {
        return None;
    }
    let input = input.unwrap_or(0);
    let output = output.unwrap_or(0);
    let cached_input = value
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .or_else(|| value.get("prompt_cache_hit_tokens").and_then(Value::as_u64));
    Some(TokenUsage {
        input,
        output,
        total: total.unwrap_or_else(|| input.saturating_add(output)),
        cached_input,
    })
}

fn finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "length" => FinishReason::Length,
        "content_filter" => FinishReason::ContentFilter,
        other => FinishReason::Other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用 compat：只改需要覆盖的开关。
    fn compat(echo_reasoning: bool) -> CompatConfig {
        CompatConfig { echo_reasoning }
    }

    fn provider() -> Provider {
        Provider {
            protocol: "openai_chat".into(),
            base_url: "https://api.example.com/".into(),
            auth: Default::default(),
            compat: CompatConfig::default(),
            models: Default::default(),
        }
    }

    #[test]
    fn endpoint_trims_slash() {
        let a = OpenAiChatAdapter::new(compat(false));
        assert_eq!(
            a.endpoint(&provider()),
            "https://api.example.com/chat/completions"
        );
    }

    #[test]
    fn body_omits_output_limit() {
        let a = OpenAiChatAdapter::new(compat(false));
        let model = Model {
            id: None,
            context_window: 1,
            thinking_default: None,
            thinking: Default::default(),
        };
        let body = a.build_body(&[], &model, "p/m", None, &[]);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn body_uses_configured_model_id() {
        let a = OpenAiChatAdapter::new(compat(false));
        let model = Model {
            id: Some("upstream-model".into()),
            context_window: 1,
            thinking_default: None,
            thinking: Default::default(),
        };
        let body = a.build_body(&[], &model, "p/m", None, &[]);
        assert_eq!(body["model"], "upstream-model");
    }

    #[test]
    fn body_maps_messages_and_thinking() {
        let a = OpenAiChatAdapter::new(compat(true));
        let model = Model {
            id: None,
            context_window: 1,
            thinking_default: None,
            thinking: Default::default(),
        };
        let hist = vec![
            Msg::system("s"),
            Msg::User("u".into()),
            Msg::Assistant(AssistantMsg {
                text: Some("t".into()),
                reasoning: Some("r".into()),
                tool_calls: vec![],
            }),
            Msg::Tool {
                tool_call_id: "id".into(),
                name: "bash".into(),
                content: "ok".into(),
                display: Some("ok".into()),
                status: crate::message::ToolStatus::Success,
            },
        ];
        let thinking = json!({ "thinking": { "type": "enabled" } });
        let tools = crate::tools::ToolRegistry::builtin().specs();
        let body = a.build_body(&hist, &model, "p/m", Some(&thinking), &tools);
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["messages"][2]["reasoning_content"], "r");
        assert_eq!(body["tools"][0]["function"]["name"], "bash");
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["required"][0],
            "command"
        );
        assert_eq!(body["stream_options"]["include_usage"], true);
    }

    #[test]
    fn body_keeps_multiple_system_messages_and_drops_hint() {
        let a = OpenAiChatAdapter::new(compat(false));
        let model = Model {
            id: None,
            context_window: 1,
            thinking_default: None,
            thinking: Default::default(),
        };
        let hist = vec![
            Msg::system_with_hint("s1", "hint"),
            Msg::system("s2"),
            Msg::User("u".into()),
            Msg::system("mid"),
        ];
        let body = a.build_body(&hist, &model, "p/m", None, &[]);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "s1");
        assert!(messages[0].get("hint").is_none());
        assert_eq!(messages[1]["content"], "s2");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[3]["content"], "mid");
    }

    #[test]
    fn parses_usage_from_empty_choices_chunk() {
        let a = OpenAiChatAdapter::new(compat(false));
        let mut acc = TurnAcc::default();
        let chunk = json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "total_tokens": 150,
                "prompt_tokens_details": { "cached_tokens": 64 }
            }
        });
        assert!(matches!(
            a.parse_chunk(&chunk, &mut acc),
            ChunkOutcome::Continue
        ));
        assert_eq!(
            acc.usage,
            Some(TokenUsage {
                input: 120,
                output: 30,
                total: 150,
                cached_input: Some(64),
            })
        );
    }

    #[test]
    fn parses_deepseek_cache_usage() {
        assert_eq!(
            parse_usage(&json!({
                "prompt_tokens": 10,
                "completion_tokens": 2,
                "total_tokens": 12,
                "prompt_cache_hit_tokens": 7
            })),
            Some(TokenUsage {
                input: 10,
                output: 2,
                total: 12,
                cached_input: Some(7),
            })
        );
    }

    #[test]
    fn stream_usage_is_always_requested() {
        let a = OpenAiChatAdapter::new(compat(false));
        let model = Model {
            id: None,
            context_window: 1,
            thinking_default: None,
            thinking: Default::default(),
        };
        let body = a.build_body(&[], &model, "p/m", None, &[]);
        assert_eq!(body["stream_options"]["include_usage"], true);
    }

    #[test]
    fn parses_text_and_tool_calls() {
        let a = OpenAiChatAdapter::new(compat(false));
        let mut acc = TurnAcc::default();
        let chunk = json!({
            "choices": [{
                "delta": {
                    "content": "hi",
                    "reasoning_content": "think",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "function": { "name": "bash", "arguments": "{\"command\":" }
                    }]
                }
            }]
        });
        let ev = a.parse_chunk(&chunk, &mut acc);
        assert!(matches!(ev, ChunkOutcome::Delta { .. }));

        let next = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "arguments": "\"ls\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        // tool_calls 片段只累积进 acc，不产生事件。
        assert!(matches!(
            a.parse_chunk(&next, &mut acc),
            ChunkOutcome::Continue
        ));
        assert_eq!(acc.finish_reason, Some(FinishReason::ToolCalls));
        let msg = acc.into_msg();
        assert_eq!(msg.text.as_deref(), Some("hi"));
        assert_eq!(msg.reasoning.as_deref(), Some("think"));
        assert_eq!(msg.tool_calls.len(), 1);
        assert_eq!(msg.tool_calls[0].arguments, "{\"command\":\"ls\"}");
    }
}
