//! 端到端集成测试：本地 mock SSE 服务驱动真实 HTTP 请求 + 工具循环。

use rho::chat::{Msg, Session, TurnEnd};
use rho::config;
use rho::provider;
use rho::render::RenderEvent;
use rho::repl;
use rho::term::Cancel;
use rho::tools::{BashTool, Tool, ToolContext};
use rho::ui::{ReadOutcome, ScriptedUi};

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf).expect("read request");
        if n == 0 {
            return Vec::new();
        }
        data.extend_from_slice(&buf[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&data[..header_end]).to_ascii_lowercase();
    let content_len = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while data.len() < header_end + content_len {
        let n = stream.read(&mut buf).expect("read body");
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
    }
    data[header_end..(header_end + content_len).min(data.len())].to_vec()
}

/// mock 服务器共享状态：请求体收集、已服务连接计数、停止标志。
#[derive(Default)]
struct ServerShared {
    bodies: Mutex<Vec<String>>,
    served: Mutex<usize>,
    ready: Condvar,
    stop: AtomicBool,
}

impl ServerShared {
    fn push_body(&self, body: Vec<u8>) {
        self.bodies
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&body).into_owned());
    }

    fn finish_connection(&self) {
        let mut served = self.served.lock().unwrap();
        *served += 1;
        drop(served);
        self.ready.notify_all();
    }
}

/// 本地 mock SSE 服务器句柄：可等待已服务连接数、按需读取捕获的请求体；
/// Drop 时停止（accept 轮询线程随后退出，之后连接被拒绝），
/// 请求数不足时测试也能结束服务线程。
struct MockServer {
    base_url: String,
    shared: Arc<ServerShared>,
}

impl MockServer {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 第 i 个请求体（clone）。
    fn body(&self, i: usize) -> String {
        self.shared.bodies.lock().unwrap()[i].clone()
    }

    fn request_count(&self) -> usize {
        self.shared.bodies.lock().unwrap().len()
    }

    /// 有界等待至少 n 个连接服务完成。
    fn wait_served(&self, n: usize, timeout: Duration) -> bool {
        let mut served = self.shared.served.lock().unwrap();
        let deadline = Instant::now() + timeout;
        while *served < n {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .shared
                .ready
                .wait_timeout(served, deadline - now)
                .unwrap();
            served = guard;
        }
        true
    }

    /// 停止服务器：轮询线程在下个间隔退出，后续连接被拒绝。
    fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 等待一个新连接；停止标志置位或 listener 失效时返回 None。
/// listener 保持非阻塞，靠短间隔轮询让 stop 能及时生效。
fn accept_next(listener: &TcpListener, shared: &ServerShared) -> Option<TcpStream> {
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return None;
        }
        match listener.accept() {
            Ok((stream, _)) => return Some(stream),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

/// 读请求、捕获请求体、执行自定义响应、计数并广播。
fn serve_one(stream: &mut TcpStream, shared: &ServerShared, respond: impl FnOnce(&mut TcpStream)) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let body = read_request(stream);
    shared.push_body(body);
    respond(stream);
    shared.finish_connection();
}

fn start_server(responses: Vec<String>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    // macOS 上 accept 出的 socket 会继承 O_NONBLOCK，显式恢复阻塞再读写。
    listener.set_nonblocking(true).unwrap();
    let shared: Arc<ServerShared> = Arc::new(Default::default());
    let thread_shared = shared.clone();
    std::thread::spawn(move || {
        for response in responses {
            let Some(mut stream) = accept_next(&listener, &thread_shared) else {
                return;
            };
            stream.set_nonblocking(false).ok();
            serve_one(&mut stream, &thread_shared, |s| {
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                let _ = s.write_all(response.as_bytes());
                let _ = s.flush();
                let _ = s.shutdown(Shutdown::Both);
            });
        }
    });
    MockServer { base_url, shared }
}

/// 单连接自定义响应（时序类测试用：慢响应头、分片中停顿等）。
fn start_custom(respond: impl Fn(&mut TcpStream) + Send + 'static) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let shared: Arc<ServerShared> = Arc::new(Default::default());
    let thread_shared = shared.clone();
    std::thread::spawn(move || {
        let Some(mut stream) = accept_next(&listener, &thread_shared) else {
            return;
        };
        stream.set_nonblocking(false).ok();
        serve_one(&mut stream, &thread_shared, respond);
    });
    MockServer { base_url, shared }
}

fn sse(value: &Value) -> String {
    format!("data: {value}\n\n")
}

fn responses_tool_call_response(command: &str) -> String {
    let arguments = json!({ "command": command }).to_string();
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "type": "response.output_item.added",
        "output_index": 0,
        "item": {
            "type": "function_call",
            "id": "fc_1",
            "call_id": "call_1",
            "name": "bash",
            "arguments": ""
        }
    })));
    out.push_str(&sse(&json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "fc_1",
        "output_index": 0,
        "delta": arguments
    })));
    out.push_str(&sse(&json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": [{
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "name": "bash",
                "arguments": arguments
            }]
        }
    })));
    out
}

fn responses_text_response(text: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "type": "response.output_text.delta",
        "delta": text
    })));
    out.push_str(&sse(&json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": [{
                "type": "message",
                "content": [{ "type": "output_text", "text": text }]
            }]
        }
    })));
    out
}

fn tool_call_response() -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "function": {
                        "name": "bash",
                        "arguments": "{\"command\":\"echo hi\"}"
                    }
                }]
            }
        }]
    })));
    out.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "tool_calls" }]
    })));
    out.push_str("data: [DONE]\n\n");
    out
}

fn text_response(text: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "choices": [{ "delta": { "content": text } }]
    })));
    out.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "stop" }]
    })));
    out.push_str("data: [DONE]\n\n");
    out
}

/// 带 usage 的文本响应：Chat Completions 把 usage 放在 choices 为空的末尾 chunk。
fn text_response_with_usage(text: &str) -> String {
    let mut out = text_response(text);
    out.insert_str(
        out.len() - "data: [DONE]\n\n".len(),
        &sse(&json!({
            "choices": [],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "total_tokens": 150,
                "prompt_cache_hit_tokens": 96
            }
        })),
    );
    out
}

/// 由 mock 服务器 base_url 组装完整 TOML（测试用，不再落盘）。
fn config_toml_with_protocol(
    base_url: &str,
    top_extra: &str,
    provider_extra: &str,
    protocol: &str,
) -> String {
    format!(
        r#"
{top_extra}
[providers.mock]
protocol = "{protocol}"
base_url = "{base_url}"
models."m" = {{ context_window = 10000 }}
{provider_extra}
"#
    )
}

/// 保留一个真实文件加载路径的护栏：报错文案带文件路径。
#[test]
fn file_load_error_mentions_path() {
    let path = std::env::temp_dir().join(format!("rho-e2e-fileload-{}.toml", std::process::id()));
    std::fs::write(&path, "not valid toml =").unwrap();
    let err = config::load(&Some(path.display().to_string())).unwrap_err();
    let _ = std::fs::remove_file(&path);
    assert!(err.contains(&path.display().to_string()), "error was {err}");
}

/// 按配置文本构建会话（mock 服务器 base_url 注入）。
fn session_for(base_url: &str, top_extra: &str, provider_extra: &str) -> Session {
    session_for_protocol(base_url, top_extra, provider_extra, "openai_chat")
}

fn session_for_protocol(
    base_url: &str,
    top_extra: &str,
    provider_extra: &str,
    protocol: &str,
) -> Session {
    let cfg = config::load_str(
        &config_toml_with_protocol(base_url, top_extra, provider_extra, protocol),
        "<测试配置>",
    )
    .unwrap();
    let selection = config::resolve_selection(&cfg, Some("mock"), None).unwrap();
    let adapter = provider::adapter_for(&selection.provider).unwrap();
    Session::new(cfg, selection, adapter)
}

#[test]
fn full_tool_loop_with_mock_sse() {
    let server = start_server(vec![tool_call_response(), text_response("done")]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
    assert!(server.wait_served(2, Duration::from_secs(5)));

    assert_eq!(session.history().len(), 4);
    assert!(matches!(&session.history()[0], Msg::User(u) if u == "go"));
    match &session.history()[1] {
        Msg::Assistant(a) => {
            assert_eq!(a.tool_calls.len(), 1);
            assert_eq!(a.tool_calls[0].id, "call_1");
            assert_eq!(a.tool_calls[0].name, "bash");
        }
        other => panic!("unexpected {other:?}"),
    }
    match &session.history()[2] {
        Msg::Tool {
            tool_call_id,
            content,
            ..
        } => {
            assert_eq!(tool_call_id, "call_1");
            assert!(content.contains("hi"));
        }
        other => panic!("unexpected {other:?}"),
    }
    match &session.history()[3] {
        Msg::Assistant(a) => assert_eq!(a.text.as_deref(), Some("done")),
        other => panic!("unexpected {other:?}"),
    }

    let rendered = &ui.rendered;
    assert!(rendered.iter().any(|e| matches!(
        e,
        RenderEvent::ToolCall { name, summary }
            if name == "bash" && summary == "echo hi"
    )));
    assert!(rendered.iter().any(|e| matches!(
        e,
        RenderEvent::ToolResult { display: Some(text), .. } if text.contains("hi")
    )));
    assert!(rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::TextDelta(t) if t == "done")));

    let bodies = server.request_count();
    assert_eq!(bodies, 2);
    let second: Value = serde_json::from_str(&server.body(1)).unwrap();
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["tool_calls"][0]["id"], "call_1");
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["tool_call_id"], "call_1");
    assert!(second["tools"].is_array());
    assert_eq!(second["stream"], true);
}

#[test]
fn responses_protocol_full_tool_loop() {
    let server = start_server(vec![
        responses_tool_call_response("echo hi"),
        responses_text_response("done"),
    ]);
    let mut session = session_for_protocol(server.base_url(), "", "", "openai_responses");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
    assert!(server.wait_served(2, Duration::from_secs(5)));

    assert_eq!(session.history().len(), 4);
    match &session.history()[1] {
        Msg::Assistant(a) => {
            assert_eq!(a.tool_calls.len(), 1);
            assert_eq!(a.tool_calls[0].id, "call_1");
            assert_eq!(a.tool_calls[0].name, "bash");
        }
        other => panic!("unexpected {other:?}"),
    }
    match &session.history()[2] {
        Msg::Tool {
            tool_call_id,
            content,
            ..
        } => {
            assert_eq!(tool_call_id, "call_1");
            assert!(content.contains("hi"));
        }
        other => panic!("unexpected {other:?}"),
    }
    match &session.history()[3] {
        Msg::Assistant(a) => assert_eq!(a.text.as_deref(), Some("done")),
        other => panic!("unexpected {other:?}"),
    }

    let second: Value = serde_json::from_str(&server.body(1)).unwrap();
    assert_eq!(second["stream"], true);
    assert!(second.get("max_output_tokens").is_none());
    assert_eq!(second["tools"][0]["name"], "bash");
    assert_eq!(second["input"][0]["role"], "user");
    assert_eq!(second["input"][1]["type"], "function_call");
    assert_eq!(second["input"][1]["call_id"], "call_1");
    assert_eq!(second["input"][2]["type"], "function_call_output");
    assert_eq!(second["input"][2]["call_id"], "call_1");
}

/// 上游“思考”一段时间才回响应头是常态，不能因读超时被当成失败。
/// 回归护栏：ureq 的读超时同时作用于响应头与响应体，却只由 `timeout_read` 一个旋钮控制，
/// 把它调到秒级以下会让正常请求报 “timed out reading response”。
#[test]
fn slow_response_headers_are_not_an_error() {
    let server = start_custom(|stream| {
        // 先“思考” 1.5s 再发响应头。
        std::thread::sleep(Duration::from_millis(1500));
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.write_all(
            sse(&json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]})).as_bytes(),
        );
        let _ = stream.write_all(b"data: [DONE]\n\n");
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Both);
    });

    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done), "end was {end:?}");
}

/// 流中间停顿跨越预期的读粒度时，流必须继续而不是被判失败。
#[test]
fn slow_stream_between_chunks_is_not_an_error() {
    let server = start_custom(|stream| {
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.write_all(sse(&json!({"choices":[{"delta":{"content":"a"}}]})).as_bytes());
        let _ = stream.flush();
        // 超过一秒的空白间隔：worker 应继续读而不是报错。
        std::thread::sleep(Duration::from_millis(1200));
        let _ = stream.write_all(
            sse(&json!({"choices":[{"delta":{"content":"b"},"finish_reason":"stop"}]})).as_bytes(),
        );
        let _ = stream.write_all(b"data: [DONE]\n\n");
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Both);
    });

    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done), "end was {end:?}");
    match session.history().last() {
        Some(Msg::Assistant(a)) => assert_eq!(a.text.as_deref(), Some("ab")),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn config_errors_are_collected() {
    let toml = r#"
default_provider = "missing"
default_model = "noprefix"
[providers.x]
protocol = "openai_chat"
base_url = "http://localhost"
models.bad = {
    id = "",
    context_window = 1,
    thinking_default = "high",
    thinking = {
        low = { thinking = { type = "enabled" } },
    },
}
"#;
    let err = config::load_str(toml, "<测试配置>").unwrap_err();
    assert!(err.contains("default_provider"));
    assert!(err.contains("default_model"));
    assert!(err.contains("thinking_default"));
    assert!(err.contains("providers.x.models.bad.id"));
    assert!(err.contains("必填字段不能为空"));
}

fn run_bash(command: &str, timeout: i64, cancel: &Cancel) -> rho::tools::ToolResult {
    let ctx = ToolContext {
        cwd: Path::new("."),
        cancel,
    };
    BashTool.invoke(json!({"command": command, "timeout": timeout}), &ctx)
}

#[test]
fn bash_captures_stdout_stderr_and_exit_code() {
    let out = run_bash("printf hi; printf err >&2; exit 3", 5, &Cancel::new());
    assert_eq!(out.status, rho::tools::ToolStatus::Failure);
    assert!(out.output.contains("[status] failed"));
    assert!(out.output.contains("[exit_code] 3"));
    assert!(out.output.contains("hi"));
    assert!(out.output.contains("err"));
    assert!(!out.output.contains("[stderr]"));
}

#[test]
fn bash_timeout_terminates_group() {
    let started = Instant::now();
    let out = run_bash("sleep 30", 1, &Cancel::new());
    assert_eq!(out.status, rho::tools::ToolStatus::Failure);
    assert!(out.output.contains("[status] timed_out"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// bash 已退出但后台子进程仍持有管道写端：drain 收尾有界，不等后台进程。
#[test]
fn bash_returns_bounded_when_background_child_holds_pipe() {
    let started = Instant::now();
    // bash 立即退出；后台 sleep 30 继续持有 stdout 写端。
    let out = run_bash("echo hi; sleep 30 &", 5, &Cancel::new());
    assert_eq!(out.status, rho::tools::ToolStatus::Success);
    assert!(out.output.contains("hi"));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "elapsed {:?}",
        started.elapsed()
    );
}

/// 超时清理的是进程组：后台子进程一并终止（否则 drain 管道不关闭，本测试无法收敛）。
#[test]
fn bash_timeout_kills_background_children_too() {
    let started = Instant::now();
    // 前台 sleep 撑过超时；后台 sleep 与之同进程组。
    let out = run_bash("sleep 30 & sleep 30", 1, &Cancel::new());
    assert!(out.output.contains("[status] timed_out"));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "elapsed {:?}",
        started.elapsed()
    );
}

/// 取消路径与超时同样升级终止进程组。
#[test]
fn bash_cancel_terminates_group() {
    let cancel = Cancel::new();
    let injector = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        injector.inject();
    });
    let started = Instant::now();
    let out = run_bash("sleep 30 & sleep 30", 30, &cancel);
    assert_eq!(out.status, rho::tools::ToolStatus::Interrupted);
    assert!(out.output.contains("[status] interrupted"));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "elapsed {:?}",
        started.elapsed()
    );
}

#[test]
fn ctrl_c_during_stream_cancels_and_discards_partial() {
    let first = sse(&json!({
        "choices": [{ "delta": { "content": "partial" } }]
    }));
    let rest = format!(
        "{}{}data: [DONE]\n\n",
        sse(&json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] })),
        sse(&json!({ "choices": [{ "delta": { "content": "late" } }] }))
    );
    // 服务端在首块后停顿 1s 再发剩余，保证取消注入落在流式期间。
    let server = start_custom(move |stream| {
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.write_all(first.as_bytes());
        let _ = stream.flush();
        std::thread::sleep(Duration::from_secs(1));
        let _ = stream.write_all(rest.as_bytes());
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Both);
    });
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let injector = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        injector.inject();
    });
    let mut ui = ScriptedUi::new(vec![]);
    let started = std::time::Instant::now();
    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(2));
    // 未完成的 assistant 响应不进入历史，只保留用户输入。
    assert_eq!(session.history().len(), 1);
    assert!(matches!(&session.history()[0], Msg::User(u) if u == "go"));
}

/// mock 服务器生命周期：stop 后不再接受连接（测试提前失败时也能结束服务线程）。
#[test]
fn mock_server_stop_closes_listener() {
    let server = start_server(vec![text_response("x")]);
    server.stop();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpStream::connect(server.base_url()) {
            Err(_) => break,
            Ok(_) if Instant::now() >= deadline => {
                panic!("server still accepting connections after stop")
            }
            Ok(_) => {}
        }
    }
}

fn two_tool_calls_response() -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "choices": [{
            "delta": {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": "call_a",
                        "function": { "name": "bash", "arguments": "{\"command\":\"echo a\"}" }
                    },
                    {
                        "index": 1,
                        "id": "call_b",
                        "function": { "name": "bash", "arguments": "{\"command\":\"echo b\"}" }
                    }
                ]
            }
        }]
    })));
    out.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "tool_calls" }]
    })));
    out.push_str("data: [DONE]\n\n");
    out
}

#[test]
fn multiple_tool_calls_are_paired_in_order() {
    let server = start_server(vec![two_tool_calls_response(), text_response("ok")]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
    assert_eq!(session.history().len(), 5);
    match (&session.history()[2], &session.history()[3]) {
        (
            Msg::Tool {
                tool_call_id: a,
                content: ca,
                ..
            },
            Msg::Tool {
                tool_call_id: b,
                content: cb,
                ..
            },
        ) => {
            assert_eq!(a, "call_a");
            assert_eq!(b, "call_b");
            assert!(ca.contains('a'));
            assert!(cb.contains('b'));
        }
        other => panic!("unexpected {other:?}"),
    }
    let second: Value = serde_json::from_str(&server.body(1)).unwrap();
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages[2]["tool_call_id"], "call_a");
    assert_eq!(messages[3]["tool_call_id"], "call_b");
}

#[test]
fn max_tool_steps_placeholders_remaining_calls() {
    let server = start_server(vec![two_tool_calls_response()]);
    let mut session = session_for(server.base_url(), "max_tool_steps = 1", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Error(_)));
    assert_eq!(session.history().len(), 4);
    match (&session.history()[2], &session.history()[3]) {
        (
            Msg::Tool {
                tool_call_id: a,
                content: ca,
                ..
            },
            Msg::Tool {
                tool_call_id: b,
                content: cb,
                ..
            },
        ) => {
            assert_eq!(a, "call_a");
            assert_eq!(b, "call_b");
            assert!(ca.contains('a'));
            assert!(cb.contains("上限"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(server.request_count(), 1);
}

fn tool_call_response_with_reasoning() -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "choices": [{
            "delta": {
                "reasoning_content": "think",
                "tool_calls": [{
                    "index": 0,
                    "id": "call_r",
                    "function": { "name": "bash", "arguments": "{\"command\":\"echo hi\"}" }
                }]
            }
        }]
    })));
    out.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "tool_calls" }]
    })));
    out.push_str("data: [DONE]\n\n");
    out
}

#[test]
fn echo_reasoning_is_serialized_on_next_request() {
    let server = start_server(vec![
        tool_call_response_with_reasoning(),
        text_response("ok"),
    ]);
    let mut session = session_for(
        server.base_url(),
        "",
        "[providers.mock.compat]\necho_reasoning = true",
    );
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
    let second: Value = serde_json::from_str(&server.body(1)).unwrap();
    assert_eq!(second["messages"][1]["reasoning_content"], "think");
}

#[test]
fn top_level_error_chunk_is_surfaced() {
    let response = format!(
        "{}{}",
        sse(&json!({ "error": { "message": "boom" } })),
        "data: [DONE]\n\n"
    );
    let server = start_server(vec![response]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    match session.turn(&mut ui, &cancel, "go").unwrap() {
        TurnEnd::Error(e) => assert!(e.contains("boom"), "error was {e}"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn truncated_finish_reason_is_error() {
    let mut response = String::new();
    response.push_str(&sse(
        &json!({ "choices": [{ "delta": { "content": "part" } }] }),
    ));
    response.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "length" }]
    })));
    response.push_str("data: [DONE]\n\n");
    let server = start_server(vec![response]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    match session.turn(&mut ui, &cancel, "go").unwrap() {
        TurnEnd::Error(e) => assert!(e.contains("length"), "error was {e}"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn done_without_trailing_newline_is_accepted() {
    let response = format!(
        "{}{}data: [DONE]",
        sse(&json!({ "choices": [{ "delta": { "content": "ok" } }] })),
        sse(&json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }))
    );
    let server = start_server(vec![response]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
}

fn unknown_tool_response() -> String {
    let mut out = String::new();
    out.push_str(&sse(&json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_x",
                    "function": { "name": "nope", "arguments": "{}" }
                }]
            }
        }]
    })));
    out.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "tool_calls" }]
    })));
    out.push_str("data: [DONE]\n\n");
    out
}

#[test]
fn unknown_tool_result_is_rendered() {
    let server = start_server(vec![unknown_tool_response(), text_response("ok")]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));
    assert!(ui.rendered.iter().any(|e| matches!(
        e,
        RenderEvent::ToolResult { display: Some(text), .. }
            if text.contains("未知工具：nope")
    )));
}

#[test]
fn bash_large_output_is_truncated_once_with_accurate_count() {
    let out = run_bash("yes x | head -c 100000", 10, &Cancel::new());
    assert_eq!(out.status, rho::tools::ToolStatus::Success);
    assert!(out.output.contains("[status] completed"));
    assert!(out.output.contains("[truncated] true"));
    let omitted: usize = out
        .output
        .split("[omitted_chars] ")
        .nth(1)
        .unwrap()
        .split('\n')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(omitted > 49_000, "omitted was {omitted}");
}

#[test]
fn repl_prints_status_before_each_prompt() {
    let server = start_server(vec![text_response("one line")]);
    let session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![
        ReadOutcome::Line("go".into()),
        ReadOutcome::Line("/exit".into()),
    ]);

    repl::run(&mut ui, session, &cancel).unwrap();

    let statuses: Vec<&rho::render::StatusLine> = ui
        .rendered
        .iter()
        .filter_map(|e| match e {
            RenderEvent::Status(status) => Some(status),
            _ => None,
        })
        .collect();
    // 初始提示符前一次，回合结束后的下一次提示符前一次。
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[0].turn, 0);
    assert_eq!(statuses[0].model, "mock/m");
    // mock 没带 usage chunk：用量段显示未知，而不是沿用旧值。
    assert_eq!(statuses[0].usage, None);
    assert_eq!(statuses[1].turn, 1);
    assert_eq!(statuses[1].model, "mock/m");
    assert_eq!(statuses[1].usage, None);

    let text = ui
        .rendered
        .iter()
        .position(|e| matches!(e, RenderEvent::TextDelta(s) if s == "one line"))
        .unwrap();
    let first_status = ui
        .rendered
        .iter()
        .position(|e| matches!(e, RenderEvent::Status(_)))
        .unwrap();
    let second_status = ui
        .rendered
        .iter()
        .enumerate()
        .skip(first_status + 1)
        .find_map(|(i, e)| matches!(e, RenderEvent::Status(_)).then_some(i))
        .unwrap();
    assert!(first_status < text);
    assert!(text < second_status);
}

#[test]
fn status_line_exposes_upstream_usage() {
    let server = start_server(vec![text_response_with_usage("done")]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![ReadOutcome::Line("go".into())]);

    session.turn(&mut ui, &cancel, "go").unwrap();

    let status = session.status_line();
    let usage = status.usage.expect("usage from the final chunk");
    assert_eq!(usage.input, 120);
    assert_eq!(usage.output, 30);
    assert_eq!(usage.total, 150);
    assert_eq!(usage.cached_input, Some(96));
    assert_eq!(status.context_window, 10_000);
}

#[test]
fn reasoning_delta_precedes_text_delta() {
    let mut response = String::new();
    response.push_str(&sse(&json!({
        "choices": [{ "delta": { "reasoning_content": "think" } }]
    })));
    response.push_str(&sse(&json!({
        "choices": [{ "delta": { "content": "answer" } }]
    })));
    response.push_str(&sse(&json!({
        "choices": [{ "delta": {}, "finish_reason": "stop" }]
    })));
    response.push_str("data: [DONE]\n\n");

    let server = start_server(vec![response]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    let end = session.turn(&mut ui, &cancel, "go").unwrap();
    assert!(matches!(end, TurnEnd::Done));

    // 思考→正文的折行由渲染器负责，chat 只按到达顺序发增量事件。
    let reasoning = ui
        .rendered
        .iter()
        .position(|e| matches!(e, RenderEvent::ReasoningDelta(s) if s == "think"))
        .unwrap();
    let text = ui
        .rendered
        .iter()
        .position(|e| matches!(e, RenderEvent::TextDelta(s) if s == "answer"))
        .unwrap();
    assert!(reasoning < text);
}

/// `/compact` 走真实 HTTP：请求体是历史前缀 + 指令，改完历史后下一回合带摘要。
#[test]
fn compact_rewrites_history_and_next_request_carries_summary() {
    let server = start_server(vec![
        text_response("a1"),
        text_response("a2"),
        text_response("a3"),
        text_response("CHECKPOINT"),
        text_response("done"),
    ]);
    let mut session = session_for(server.base_url(), "", "");
    let cancel = Cancel::new();
    let mut ui = ScriptedUi::new(vec![]);

    for input in ["u1", "u2", "u3"] {
        session.turn(&mut ui, &cancel, input).unwrap();
    }
    session.compact(&mut ui, &cancel).unwrap();
    assert!(server.wait_served(4, Duration::from_secs(5)));

    // 压缩请求：完整历史原样 + 末尾指令，tools 仍是四个内置工具。
    let body: Value = serde_json::from_str(&server.body(3)).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 7);
    for (i, expected) in ["u1", "a1", "u2", "a2", "u3", "a3"].iter().enumerate() {
        assert_eq!(messages[i]["content"], *expected);
    }
    assert_eq!(messages[6]["content"], rho::context::DEFAULT_COMPACT_PROMPT);
    assert_eq!(body["tools"].as_array().unwrap().len(), 4);

    // 历史：system 之后全部换成一条摘要（没有 system 时只剩摘要）。
    assert!(matches!(&session.history()[0], Msg::Summary(s) if s == "CHECKPOINT"));
    assert_eq!(session.history().len(), 1);
    assert!(ui
        .rendered
        .iter()
        .any(|e| matches!(e, RenderEvent::Notice(t) if t.contains("已压缩 6 条消息"))));

    // 下一回合的请求体：摘要作为第一条 system 消息，后面直接是新的用户问题。
    session.turn(&mut ui, &cancel, "u4").unwrap();
    assert!(server.wait_served(5, Duration::from_secs(5)));
    let body: Value = serde_json::from_str(&server.body(4)).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "CHECKPOINT");
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[1]["content"], "u4");
    assert!(messages
        .iter()
        .all(|m| m["content"] != Value::String("u1".into())));
}
