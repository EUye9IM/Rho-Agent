# AGENTS.md

本文件写给在此仓库工作的编码 agent。开始改动前先读：

- `docs/architecture.md`：当前实现、模块边界、线程模型、测试分层
- `README.md` / `README.zh-CN.md`：用户可见行为与项目愿景

若代码与文档冲突，先指出冲突并确认，不要默默按其中一方改。

## 项目定位

`rho` 是运行在资源受限 Linux 设备上的本地 agent REPL：

- Rust 2021
- 单 crate、单二进制
- 阻塞 I/O + 线程，**不使用 async runtime**
- 内置配置包含 DeepSeek 与 BigModel，省略 `default_provider` / `default_model` 时按声明顺序选择（DeepSeek 在前）；`protocol` 支持 `openai_chat` 与 `openai_responses`，供应商/模型/thinking 由 TOML 配置驱动
- 内置 `bash` / `read` / `write` / `edit` 四个工具；bash 直接执行命令，带超时和进程组清理
- 分发目标是 Linux musl 静态二进制（x86_64 为主）

## 分支与发布

- 直接在 `master` 上开发并推送；需要分支时从 `master` 开，PR 目标为 `master`。
- CI：PR、`master` 推送与 tag 跑 test/fmt/clippy；`master` 推送与 tag 还构建并发布（nightly / 版本 release）。master 的 required checks 不应包含 `build`。
- 发布节奏（仓库根 `release.toml`：`allow-branch = ["master"]`、`push = false`、`publish = false`、`tag = false`）：
  1. 工作区干净时，在 `master` 上跑 `cargo release <major|minor|patch> --execute`（先去掉 `--execute` 看 dry-run）。它只写 `Cargo.toml` + `Cargo.lock` 并在本地提交，不推送、不发 crates.io、不打 tag。
  2. 推送 `master`；`master` 推送会自动跑 test/fmt/clippy、构建并更新 nightly。
  3. 需要发布版本时，给 `master` 提交创建 tag `vX.Y.Z`（若用 CLI：`git tag -a vX.Y.Z && git push origin vX.Y.Z`）。tag 版本必须等于 `Cargo.toml` 版本，否则 CI 失败。
  4. tag 推送后 CI 跑 test/fmt/clippy、构建 `x86_64-musl` + `aarch64-musl`，并创建/更新 GitHub Release。
- `cargo release` 来自第三方工具 `cargo-release`，不是仓库依赖，需自行安装。
- 未经明确要求，不要：
  - `scp` 或安装新二进制到目标机
  - 替换目标机上的 `/usr/local/bin/rho`
  - 安装/切换 Rust toolchain、系统包、Docker 容器
  - 删除或重建 release/tag

## 常用命令

```sh
cargo fmt --all --check
cargo build --all-targets --locked
cargo test --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
```

格式化使用仓库根目录的 `rustfmt.toml`；格式化后跑 `cargo fmt --all --check`。只改少量文件时也可以 `rustfmt --check <files>`，但提交前以全仓库检查为准。

## musl release 构建

```sh
CC_x86_64_unknown_linux_musl=musl-gcc \
CFLAGS_x86_64_unknown_linux_musl="-march=x86-64 -mtune=generic" \
CXXFLAGS_x86_64_unknown_linux_musl="-march=x86-64 -mtune=generic" \
RUSTFLAGS="-C target-cpu=x86-64" \
cargo build --release --locked --target x86_64-unknown-linux-musl
```

这些 flag 不是可选项：

- 目标机 Intel Celeron J1800 没有 AVX/AVX2。
- 曾经因为没固定基线，CI 的 Ubuntu GCC 把 C 依赖编出无条件 AVX，程序在 HTTPS 路径 SIGILL。
- `-march=x86-64` 会一次关掉 AVX/AVX2/AVX-512/FMA/BMI/AES/SHA 等可选扩展。
- 不要只加 `-mno-avx`；Rust 侧同时要 `-C target-cpu=x86-64`。

发布产物应为 static-pie。发布前至少验证：

```sh
file target/x86_64-unknown-linux-musl/release/rho
qemu-x86_64 -cpu qemu64 ./rho --config <https-config>
```

## 架构约束

模块方向大致为：

```text
main → config
     → repl → commands → chat → provider → sse
            │             ├→ prompt → message
            │             ├→ sandbox
            │             ├→ tools (bash/read/write/edit) → sandbox / term
            │             └→ ui → completion / render
            └→ ui → completion / render

chat 与 provider 共享 message；prompt 持有会话消息，压缩仍由 chat 编排；
provider 不再依赖 chat；provider 只依赖 tools 的 ToolSpec；
sandbox 只提供平台沙箱（Linux bwrap / macOS sandbox-exec），不依赖 chat/tools。
completion 定义补全协议与 `@` 路径候选；commands 生成命令候选，ui 只适配 rustyline。
```

关键规则：

- `render.rs` 只提供纯格式化函数，不直接写终端。
- `ui` 模块（`ui/mod.rs`）负责终端输出；生产实现 `TermUi`，测试用 `ScriptedUi`（`ui/scripted.rs`）。
- 斜杠命令的元数据、解析、执行集中在 `commands.rs`；`repl` 只负责退出语义与把 `CommandEffect` 交给 Ui。命令判定看原始行首字符：`/` 必须紧贴第 0 列，行首留空白就当普通输入发送。
- 补全协议在 `completion.rs`（`CompletionProvider`），`@` 路径候选也在这里按启动目录生成；`repl` 每次 `read_line` 前用 `commands::completion_provider(&session)` 注入命令快照与路径补全的组合。`ui/helper.rs` 只做 rustyline 适配，不持有命令知识。
- 不要在 `render` / `chat` 里直接 `println!`。
- `provider` 每轮请求在工作线程读取 HTTP 流，经 `mpsc` 回主线程；不要引入 tokio/reqwest。
- `message::Msg` 是协议无关的内部消息模型；Chat Completions 字段映射留在 `provider/openai.rs`，Responses 映射留在 `provider/openai_responses.rs`。
- 每个工具在 `src/tools/<tool>.rs` 自己维护 schema、`deny_unknown_fields` 参数结构、语义校验和执行；`src/tools/mod.rs` 只保留 Tool trait、通用结果类型和注册表。各 adapter 只负责把 `ToolSpec` 映射成自己的 wire format，不要复制 schema。
- `ProviderAdapter::parse_chunk` 返回 `ChunkOutcome`；流结束标记与 `finish_reason` 的提交资格判定留在 provider worker。
- 上下文压缩的纯函数在 `context.rs`（切点、token 粗估、内置摘要指令）；`chat::Session::compact` 负责发请求与改写历史。system 保持不动，system 之后的全部消息换成一条 `Msg::Summary`。压缩请求是当前历史原样副本 + 末尾指令，不裁剪消息，以便共享完整前缀；复用 `build_body` + `StreamLauncher` 并以 `render = false` 收流；失败、空回复、取消都不改动历史。压缩是手动命令，触发点只有用户输入。
- 工具循环必须保证历史协议合法：所有 `tool_calls` 都要有对应 `Tool` 消息占位。
- 取消语义、进程组清理的行为以 `docs/architecture.md` 和现有代码为准，不要简化成“杀直接子进程”或“只 drop 连接”。`chat` 只做注册表查找、JSON object 校验、状态控制和历史配对；参数语义与执行归各工具。
- 只读模式由 `/readonly on|off` 切换，`Session.sandbox: Option<Sandbox>` 是状态；进入时只用 PATH 查找沙箱可执行文件，找不到就不改状态。平台实现用条件编译放在 `sandbox/linux.rs` 与 `sandbox/macos.rs`，两个平台各自持有结构体与命令构造，不用 enum；不允许 CLI flag。只读时 `Tool::read_only_safe` 为 false 的 `write`/`edit` 从声明的 `ToolSpec` 中过滤，并在 `dispatch_tool_call` 中硬拒绝；`bash` 通过沙箱运行，网络可用、`/tmp` 不可写。状态行在轮次后显示 `只读`。

## 配置语义

- 配置来源优先级：`--config <path>` > 默认路径 `$XDG_CONFIG_HOME/rho/config.toml`（未设时 `$HOME/.config/rho/config.toml`）> 内置配置。默认路径文件不存在时用内置配置，存在但非法则报错。
- `rho --init` 把内置配置写到 `--config` 路径或默认路径，目标已存在时报错不覆盖（exit 2）。
- 外部配置**完全替换**内置配置，不合并。
- 严格校验：未知字段、悬空引用、缺失必填项都报错；语义错误一次收集全部，TOML 语法/反序列化错误按首个报告。
- `${VAR}` 只用于 header 值展开；缺失变量报错；明文密钥要告警。
- `[prompt]` 集中放提示词：`system` 省略则请求不含 system 消息；`compact` 省略时用 `context::DEFAULT_COMPACT_PROMPT`（与内置 TOML 保持一致，有测试护栏）。两字段都参与严格校验。
- 退出码：`0` 正常退出，`1` REPL 内部错误，`2` 参数/配置/供应商不可用等用法错误。
- 不做隐式供应商分支；`protocol` 显式选择 `openai_chat` / `openai_responses`，同协议族新供应商只加配置，新增协议族才改 adapter。

## 测试要求

改动行为时补对应层测试：

- 纯单元：`sse.rs`、`config`、`tools` 参数校验/截断/文件边界/只读过滤、`sandbox` 平台命令构造（可用时跑真实只读写入拒绝）、`render`、`commands` 命令补全候选、`completion` 路径候选
- 协议映射：`provider::openai`（Chat Completions）与 `provider::openai_responses`（Responses）
- agent loop + 工具：`ScriptedUi` + `StreamLauncher` / `Session::with_tools` 注册表注入
- 上下文压缩：`context` 纯函数（切点、估算）单测；`Session::compact` 用 `RecordingLauncher` 断言请求体与历史改写
- HTTP/SSE：`tests/e2e_mock.rs` 的本地 mock 服务
- REPL：`tests/repl_flow.rs`

约束：

- CI 不调用真实 API；不要提交真实 key。
- 默认测试套件不依赖 TTY；终端行为由 `tests/pty.rs` 用 openpty 起真实二进制驱动
  （屏幕断言走 vt100 网格）。真实终端的手工抽查保留用于布局细节与体感回归。
- 当前测试是可并行的本地 mock，不要引入固定端口或共享临时文件冲突。
- 提交前跑完整 `cargo test --all-targets --locked` 和 clippy。

## 终端/REPL 注意点

- `rustyline` 每次 `readline` 前会清当前行（`\r\x1b[K`）。如果上一段输出没有换行，最后一行会被擦掉。
- REPL 在初始提示、回合或命令之后的新提示前用 `Session::status_line()` 发一条 `RenderEvent::Status`；Ctrl-C 与空输入的重试不重复打印。`Renderer` 负责“收尾当前块 + 补换行 + 输出暗淡行 + 换行”，是唯一的“确保行首”机制。`last_usage` 保存最近一次回合最后一次成功请求的用量，`/clear`、`/compact` 与模型/供应商切换后清空。新增会结束回合的路径时必须让它经过这一层，否则半截输出会被提示符擦掉。
- 流式输出中 `TextDelta` 原样写出；不要在每个 delta 上强制加换行。

## 工具与安全

- 正常模式 `bash` 命令直接执行；安全边界是运行 `rho` 的用户权限，不要把它描述成沙箱。只读模式才通过平台沙箱运行 bash；它只防误写，不限制读取和网络。
- bash 的 stdout/stderr 合并到同一个 pipe，只保留末尾 50,000 个字符；`[omitted_chars]` 记录丢弃字符数。
- 超时和取消都走进程组 SIGTERM →（组内进程全部退出即返回，最多 2s）→ SIGKILL；不要只杀直接子进程。
- `read` / `write` / `edit` 的路径、文本校验和文件上限在工具内部；不要把这些规则漏到 `chat` 或 `render`。
- 新增工具必须实现 `Tool` 并注册到 `ToolRegistry`；写类工具须覆盖 `read_only_safe` 返回 false，不要在 `chat` 里按工具名分支。

## 文档规则

- `docs/` 只放当前实现文档（`docs/architecture.md`、`docs/providers.md`）；不要新增设计文档、功能清单、流程/工作流文档，除非用户明确要求。`docs/providers.md` 记录供应商协议与 OpenAI 标准的差异、`compat` 开关与上游文档地址。
- 文档只描述当前代码的实际行为。用正向陈述；不要用“不支持 / 不使用 / 没有 / 不做”来定义功能。必要的错误条件（非 TTY、超限、非法输入等）可以直接写。
- 不写版本历史、变更记录、里程碑、状态横幅或“已完成 / 待发布”之类的过程信息。
- 产品愿景和定位写在 `README.md` / `README.zh-CN.md`；两份 README 保持同步，并只链接 `docs/architecture.md`。
- 行为或配置语义变化时，同步更新 README、architecture 与（涉及供应商协议时）providers；不要留下指向已删除文档的引用。

## 提交

- 提交信息用英文、祈使句，保持小而聚焦。
- 行为改动同步更新 `README.md`、`README.zh-CN.md` 或 `docs/architecture.md` 中受影响的部分。
- 注释和文档用中文；用户可见文案目前也是中文。
- 提交前检查 `git status`，不要提交 `target/`、临时脚本、测试日志或密钥。
- 不要 force-push `master`。
