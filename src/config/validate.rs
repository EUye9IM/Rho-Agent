//! 配置严格校验：悬空引用、前缀对应、必填字段；一次收集并报告全部错误。

use super::{find_model, find_provider, parse_dns_endpoint, Config, Protocol};

/// 单条校验错误。语义错误只到字段路径级；TOML 语法错误才带行号。
#[derive(Debug)]
pub struct ValidationError {
    pub path: String, // 如 providers.deepseek.protocol
    pub message: String,
}

fn err(path: impl Into<String>, message: impl Into<String>) -> ValidationError {
    ValidationError {
        path: path.into(),
        message: message.into(),
    }
}

/// 收集全部校验错误（不首个即停）：
/// - 未知字段、悬空引用、缺失必填字段一律硬报错
/// - 模型按供应商分表声明，模型名非空；default_model 须对应已声明的 `<provider>/<model>`
/// - thinking 档位名在同一模型内唯一
/// - providers 的 protocol 值须属已知协议族
pub fn validate(cfg: &Config) -> Result<(), Vec<ValidationError>> {
    let mut errs = Vec::new();

    if let Some(p) = &cfg.default_provider {
        if find_provider(cfg, p).is_none() {
            errs.push(err(
                "default_provider",
                format!("悬空引用：未声明的供应商 `{p}`"),
            ));
        }
    }
    if let Some(m) = &cfg.default_model {
        if find_model(cfg, m).is_none() {
            errs.push(err(
                "default_model",
                format!("悬空引用：未声明的模型 `{m}`"),
            ));
        }
    }

    for (id, provider) in &cfg.providers {
        let path = format!("providers.{id}");
        if provider.protocol.trim().is_empty() {
            errs.push(err(format!("{path}.protocol"), "必填字段不能为空"));
        } else if Protocol::parse(&provider.protocol).is_none() {
            errs.push(err(
                format!("{path}.protocol"),
                format!(
                    "未知协议族 `{}`（支持 openai_chat、openai_responses）",
                    provider.protocol
                ),
            ));
        }
        if provider.base_url.trim().is_empty() {
            errs.push(err(format!("{path}.base_url"), "必填字段不能为空"));
        } else if !provider.base_url.starts_with("http://")
            && !provider.base_url.starts_with("https://")
        {
            errs.push(err(
                format!("{path}.base_url"),
                "必须是以 http:// 或 https:// 开头的 URL",
            ));
        }
        for (header, value) in &provider.auth.headers {
            if header.trim().is_empty() {
                errs.push(err(format!("{path}.auth.headers"), "header 名不能为空"));
            }
            if value.trim().is_empty() {
                errs.push(err(
                    format!("{path}.auth.headers.{header}"),
                    "header 值不能为空",
                ));
            }
        }
        for (model_name, model) in &provider.models {
            let path = format!("{path}.models.{model_name}");
            if model_name.trim().is_empty() {
                errs.push(err(&path, "模型名不能为空"));
            }
            if let Some(id) = &model.id {
                if id.trim().is_empty() {
                    errs.push(err(format!("{path}.id"), "必填字段不能为空"));
                }
            }
            if model.context_window == 0 {
                errs.push(err(format!("{path}.context_window"), "必须大于 0"));
            }
            if let Some(default) = &model.thinking_default {
                if !model.thinking.contains_key(default) {
                    errs.push(err(
                        format!("{path}.thinking_default"),
                        format!("档位 `{default}` 未在 thinking 表中声明"),
                    ));
                }
            }
            for (level, fragment) in &model.thinking {
                if level.trim().is_empty() {
                    errs.push(err(format!("{path}.thinking"), "档位名不能为空"));
                }
                if !fragment.is_object() {
                    errs.push(err(
                        format!("{path}.thinking.{level}"),
                        "思考档位必须是 JSON 对象（请求时顶层合并）",
                    ));
                }
            }
        }
    }

    if let Some(steps) = cfg.max_tool_steps {
        if steps == 0 {
            errs.push(err("max_tool_steps", "必须大于 0"));
        }
    }
    if let Some(prompt) = &cfg.prompt.compact {
        if prompt.trim().is_empty() {
            errs.push(err("prompt.compact", "必填字段不能为空"));
        }
    }
    for (i, endpoint) in cfg.dns.iter().enumerate() {
        if let Err(e) = parse_dns_endpoint(endpoint) {
            errs.push(err(format!("dns.{i}"), e));
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}
