# 供应商协议对照

rho 通过 `protocol` 声明协议族：`openai_chat`（Chat Completions，`/chat/completions`）与
`openai_responses`（Responses，`/responses`）。请求体按 OpenAI 的标准形状组装，与标准不一致的
上游差异由两处表达：

- `compat`（写在 `[providers.<id>]` 内，如 `compat.echo_reasoning = true`）：非标准的线上字段差异，逐项开关（见下文）。
- `models.<模型名>.thinking`（写在 `[providers.<id>]` 内）：思考档位片段，请求时顶层合并进 body，形状由供应商决定。

内置源是 `src/config/default.toml`（与 `rho --init` 写出的配置文件内容一致），包含 DeepSeek
与 BigModel（`deepseek/deepseek-flash`、`deepseek/deepseek-v4-pro`、`bigmodel/glm-5.3`、
`bigmodel/glm-5.3-flash`）。省略 `default_provider` 与 `default_model` 时，按 `[providers.*]`
的声明顺序选第一个认证变量齐全的供应商，DeepSeek 声明在前。其他 `openai_chat` 供应商同样用
外部配置接入，写法见下文 BigModel 一节。

## 上游文档

| 内容 | 地址 |
|---|---|
| Chat Completions 接口（请求/响应全字段） | https://api-docs.deepseek.com/zh-cn/api/create-chat-completion |
| 思考模式（`thinking`、`reasoning_effort`、`reasoning_content` 的回传规则） | https://api-docs.deepseek.com/zh-cn/guides/thinking_mode |
| 多轮对话拼接 | https://api-docs.deepseek.com/zh-cn/guides/multi_round_chat |
| 上下文硬盘缓存（缓存命中字段） | https://api-docs.deepseek.com/zh-cn/guides/kv_cache |
| Responses API 兼容 | https://api-docs.deepseek.com/zh-cn/guides/responses_api |
| BigModel Chat Completions | https://docs.bigmodel.cn/api-reference/模型-api/对话补全 |
| BigModel 思考模式（交错/保留式思考与 `reasoning_content` 回传） | https://docs.bigmodel.cn/cn/guide/capabilities/thinking-mode |
| BigModel 模型与上下文窗口 | https://docs.bigmodel.cn/cn/guide/start/model-overview |

## Chat Completions：rho 发出的字段

| 字段 | 取值 |
|---|---|
| `model` | `Model.id`，未设置时取模型名（完整模型 id `<provider>/<model>` 中第一个 `/` 之后的部分） |
| `messages` | 历史原样映射：`system` / `user` / `assistant` / `tool`；多条 `Msg::System` 按历史顺序映射为多条 `system` 消息（`hint` 不发送）；assistant 的 `content` 在纯工具调用时为 `null`，`tool_calls` 用 `id` + `type: "function"`；`Msg::Summary`（`/compact` 的检查点）映射为 `system` |
| `stream` | 恒为 `true` |
| `tools` | 内置四个工具的 `ToolSpec` 映射为 `function` 数组，每个请求都带 |
| `stream_options.include_usage` | 恒为 `true` |
| thinking 片段 | 当前档位对应的 JSON 对象浅合并到顶层（如 `thinking` / `reasoning_effort`） |
| `reasoning_content`（assistant 消息内） | `compat.echo_reasoning = true` 且该轮有思考内容时写入 |
| 压缩请求（`/compact`） | 当前历史原样 + 末尾一条 `prompt.compact`（`user`），`tools` 照旧，thinking 片段不发送 |

## 与 OpenAI 标准的差异

| 项目 | OpenAI 标准 | DeepSeek | rho 的处理 |
|---|---|---|---|
| 输出上限字段 | `max_completion_tokens`（可选） | `max_tokens`（可选；不设置时非思考模式默认 8K、思考模式默认 64K，`reasoning_effort = max` 时 128K） | 输出上限取供应商默认值 |
| 思考开关 | `reasoning_effort` 控制强度 | 顶层 `thinking: { type: "enabled" \| "disabled" }`，`reasoning_effort` 控制强度；`thinking.type` 优先于 `reasoning_effort` | 两者都写成 thinking 档位片段，由配置声明 |
| `reasoning_effort` 取值 | `minimal` / `low` / `medium` / `high`（随模型不同） | `minimal` / `low` / `medium` / `high` / `xhigh` / `max` / `ultra`，映射到 low / high / max 三档；默认 `high` | 内置档位提供 `low` / `high` / `max`，档位名可自行增删 |
| 思维链返回 | 推理模型不返回思维链文本，只在 usage 里给 `completion_tokens_details.reasoning_tokens` | 返回 `reasoning_content`，与 `content` 同级 | 流式累积并渲染；Chat Completions 同时接受 `reasoning_content` 与 `reasoning` 两个字段名 |
| 思维链回传 | 无该字段 | 请求带 `tools` 时，历史轮次的 `reasoning_content` 随请求回传并被拼进上下文 | `compat.echo_reasoning = true` 时序列化进 assistant 消息，内置 DeepSeek 打开 |
| 缓存命中统计 | `usage.prompt_tokens_details.cached_tokens` | `usage.prompt_cache_hit_tokens` / `prompt_cache_miss_tokens` | 先读 `prompt_tokens_details.cached_tokens`，回退 `prompt_cache_hit_tokens`；状态栏的命中率取 `命中 / 输入` |
| 流式用量 | `stream_options.include_usage`，usage 在 `choices` 为空的末尾 chunk | 同标准字段；每个块都带 `usage` 字段，除最后一块外均为 `null` | 解析前先判 `choices`，逐块读取非空 usage |
| 采样参数 | `temperature` / `top_p` / `presence_penalty` / `frequency_penalty` 生效 | 思考模式下 `temperature`、`presence_penalty`、`frequency_penalty` 接受但不生效；`top_p` 在 `deepseek-flash` 只在思考模式下生效（取值 0.95–1.0），在 `deepseek-v4-pro` 的思考模式下取固定值（启用工具调用时 0.95） | 请求体不包含这些字段，实际行为由供应商默认值决定 |
| 结束标记 | `data: [DONE]` | 同标准 | `[DONE]` 作为流结束；`finish_reason` 的提交资格在 worker 内判定 |

## compat 开关

声明在供应商下，语义是"该供应商与 OpenAI 标准的差异"。省略即 OpenAI 标准行为；
外部配置完全替换内置配置，不合并。

```toml
[providers.deepseek]
# ...
compat.echo_reasoning = true   # 带 tools 的请求回传 reasoning_content
```

| 开关 | 默认 | 打开后的效果 | 生效位置 |
|---|---|---|---|
| `echo_reasoning` | `false` | assistant 消息带 `reasoning_content` | `provider::openai` 的 `build_body` |

`echo_reasoning` 只作用于 `openai_chat`：`openai_responses` 的适配器不使用该开关。

## 思考档位片段

内置 DeepSeek 配置的四个档位（`off` / `low` / `high` / `max`）对应 `thinking.type` 开关与
`reasoning_effort` 强度：

```toml
[providers.deepseek]
# ...
models."deepseek-v4-pro" = {
    context_window = 1000000,
    thinking_default = "high",
    thinking = {
        off  = { thinking = { type = "disabled" } },
        low  = { thinking = { type = "enabled" }, reasoning_effort = "low" },
        high = { thinking = { type = "enabled" }, reasoning_effort = "high" },
        max  = { thinking = { type = "enabled" }, reasoning_effort = "max" },
    },
}
```

片段与协议强相关：上面的形状是 Chat Completions 的写法，换成 `openai_responses` 时要按该协议的
参数形状重写档位表；给 OpenAI 推理模型使用时只保留 `reasoning_effort`（`thinking` 是 DeepSeek
的私有字段，OpenAI 会按未知参数拒绝）。

## BigModel（智谱 GLM）

同一 `openai_chat` 协议族，内置配置已经包含该供应商，设置了 `BIGMODEL_API_KEY` 后即可用
`/provider bigmodel` 切换。外部配置完全替换内置配置，下面的例子只列供应商与模型，
其他顶层字段按需补齐：

```toml
[providers.bigmodel]
protocol = "openai_chat"
base_url = "https://open.bigmodel.cn/api/paas/v4"
auth.headers = { Authorization = "Bearer ${BIGMODEL_API_KEY}" }
# GLM 的“交错思考 + 工具”要求历史 reasoning_content 随请求回传。
compat.echo_reasoning = true

models."glm-5.3" = {
    context_window = 1000000,
    thinking_default = "high",
    thinking = {
        low  = { thinking = { type = "enabled" }, reasoning_effort = "low" },
        high = { thinking = { type = "enabled" }, reasoning_effort = "high" },
        max  = { thinking = { type = "enabled" }, reasoning_effort = "max" },
    },
}
```

- 模型表的键是模型名，对外模型 id 为 `bigmodel/<模型名>`；本地键名与上游 `model` 字段不同时，
  用模型项的 `id` 覆盖。
- GLM-5.3 与 GLM-5.3-Flash 的上下文窗口是 1M，始终开启思考；档位只配 `low` / `high` / `max`，
  `reasoning_effort` 也只接受这三个值。GLM-5.3-Flash 的模型 id 是 `bigmodel/glm-5.3-flash`，
  档位表与 GLM-5.3 相同。
- 旧模型（如 GLM-4.5-Air，128K 上下文）只用 `thinking.type`，不配 `reasoning_effort`：

  ```toml
  [providers.bigmodel]
  # ...
  models."glm-4.5-air" = {
      context_window = 128000,
      thinking_default = "high",
      thinking = {
          off  = { thinking = { type = "disabled" } },
          high = { thinking = { type = "enabled" } },
      },
  }
  ```

  切换模型只改配置，不需要改代码。
- 流式用量：上游文档里的字段是 `stream_options.chunk_include_usage`；rho 按 OpenAI 标准发
  `stream_options.include_usage`，GLM 默认在最后一个数据块返回 `usage`，缓存命中仍是
  `prompt_tokens_details.cached_tokens`，状态栏可以正常读取。
- `finish_reason` 另外会出现 `sensitive`、`network_error`、`model_context_window_exceeded`，
  当前统一归入 `Other`。

## 状态栏用量的来源

用量只出现在流式响应的 `usage` 字段里；供应商返回 usage 时状态栏显示用量与命中率段。

- Chat Completions：请求恒带 `stream_options.include_usage`；usage 随最后一个 chunk 到达
  （OpenAI 标准是 `choices` 为空的独立 chunk，BigModel 是带 `finish_reason` 的最后一块）。
  状态栏取该请求的 `total_tokens` 与 `context_window` 的比值，命中率取
  `prompt_cache_hit_tokens（或 cached_tokens）/ prompt_tokens`。
- Responses：`response.completed` 的 `response.usage` 提供 `input_tokens` / `output_tokens` /
  `total_tokens`，缓存命中在 `input_tokens_details.cached_tokens`。

## Responses 协议

`openai_responses` 把历史映射为 `input` items：用户/助手文本为 message item，工具调用为
`function_call`（`call_id` 配对 `function_call_output`）。开头的连续 system 块与
`Msg::Summary` 按顺序拼进顶层 `instructions`；对话中途追加的 system 消息按原位置写成
`input` 里的 `{"role":"system","content":...}`，保留时间顺序。流式事件以 `response.completed` / `response.incomplete` /
`response.failed` 结束，不发送 `data: [DONE]`；rho 在适配器里按事件类型判定终态，用量取
`response.completed` 里的 `usage`。
