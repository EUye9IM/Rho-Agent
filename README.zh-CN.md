# rho

[![test](https://github.com/EUye9IM/Rho-Agent/actions/workflows/test.yml/badge.svg?branch=master)](https://github.com/EUye9IM/Rho-Agent/actions/workflows/test.yml)

[English](README.md) | **简体中文**

`rho` 是一个跑在终端里的轻量本地 agent。单 crate、单二进制（分发建议使用 musl 静态构建），使用阻塞 I/O + 线程，面向资源受限的 Linux 设备。你在 REPL 里对话，它从兼容 OpenAI Chat Completions 的供应商（默认 DeepSeek）流式返回结果，也可通过配置使用 OpenAI Responses 协议，并能通过内置工具执行命令、读写文件。

## 愿景

rho 要做一个运行在资源受限 Linux 设备上的本地 agent：单二进制、供应商由配置声明、内置 shell 与文件工具；REPL 交互简单可预测，取消后对话历史仍然完整。

实现架构见 [docs/architecture.md](docs/architecture.md)。

## 特性

- **轻** —— 单 crate 单二进制，使用阻塞 I/O + 线程，release 开启 `strip` + LTO + `panic = "abort"`。
- **配置驱动** —— 供应商、模型、思考档位都由数据声明；支持 `openai_chat` 与 `openai_responses`，切换协议只改配置。
- **终端里的 markdown** —— 正文与思考块的行内加粗、斜体、删除线、行内代码、链接与 `$公式$` 渲染为 ANSI，块级公式（`$$...$$`，单行或跨行）整块缩进；另有标题、列表、引用、围栏代码块与分隔线。表格缓冲到整块结束后按列宽对齐输出（CJK 按双宽计算，分隔行决定左/中/右对齐）；图片与 HTML 按原文输出。输出只追加：只有标记已闭合的那部分行会写出，已显示的内容不会被重绘。命令输出与会话提示按原文写出。
- **流式 + 思考可见** —— 正文逐块输出；提示符和输入着色；工具调用单独着色，成功结果绿色、失败红色、打断黄色；`reasoning_content` 以暗淡色实时展示，仅当供应商配置 `compat.echo_reasoning = true` 时随历史回传（内置 DeepSeek 配置打开它：DeepSeek 要求在带 tools 的请求里回传思考内容）。
- **内置工具** —— `bash` 前台执行 `bash -c <命令>`，每次调用启动新的 shell，支持单次超时并按进程组逐级终止；`read` 返回带行号的文本；`write` 新建文件和父目录；`edit` 按顺序做精确替换，并保留文件的 CRLF/LF 风格。
- **只读模式** —— `/readonly on` 对模型隐藏 `write` 与 `edit`，并让 `bash` 在平台沙箱里运行（Linux 用 `bwrap`，macOS 用 `sandbox-exec`）：宿主文件系统与 `/tmp` 不可写，网络保持可用。`/readonly off` 恢复读写工具，`/readonly` 显示当前模式。切换时只检查沙箱程序是否在 `PATH` 中；找不到就报错且不切换状态。
- **可预测的 Ctrl-C** —— 第一次取消当前流式/工具，立即回到提示符（取消标志在逐块之间轮询生效；连接停滞无数据时，后台读取在下一块数据到达或空闲超时后结束），第二次退出；空闲提示符下两次空行 Ctrl-C（2 秒内）同样退出，第一次会在输入行尾显示灰色提示。对话历史在任何时刻都保持协议合法（工具调用必有对应结果）。
- **Tab 补全** —— 补全斜杠命令名以及 `/model`、`/provider`、`/thinking` 的参数，候选来自当前会话状态；以 `@` 开头的 token 补全相对启动目录的文件路径（`@` 会原样发送）；切换供应商或模型后命令候选自动刷新。
- **手动压缩上下文** —— `/compact` 让模型对整段对话产出结构化检查点，system 之后的内容全部换成它；压缩请求原样复用当前历史以便命中前缀缓存，指令文案可配置。
- **新提示符前状态栏** —— 初始提示，以及回合或命令之后的提示前，打一行暗淡状态栏：当前模型、思考档位、最近一次回合的缓存命中率与上下文占用，以及历史中保留的用户输入数。Ctrl-C 与空输入重试不重复打印。
- **单会话可恢复** —— 每次历史回到合法边界就快照到 `$XDG_STATE_HOME/rho/session.json`；`rho -c` 加载并在第一个提示符前重放历史（提示符与输入、暗淡思考、着色工具结果）。
- **严格配置校验** —— 未知字段、悬空引用、缺失必填字段一律硬报错并给出配置路径（TOML 语法错误另带行号），退出码 2。

## 环境要求

- Linux：`x86_64`、`aarch64` 或 `armv7`（建议分发 musl 静态构建）。
- 构建需要较新的 stable Rust 工具链（CI 在 stable 上测试）。
- 需要交互式 TTY：stdin 非 TTY 时以退出码 2 结束。rho 以 REPL 方式运行。

## 安装

安装最新稳定版 musl 产物到 `~/.local/bin`（支持 `x86_64` 与 `aarch64`）：

```sh
curl -fsSL https://raw.githubusercontent.com/EUye9IM/Rho-Agent/master/install.sh | sh
```

安装 nightly（`master` 分支的滚动构建）：

```sh
curl -fsSL https://raw.githubusercontent.com/EUye9IM/Rho-Agent/master/install.sh | sh -s -- --nightly
```

安装脚本会用 GitHub Release API 提供的 digest 校验产物的 SHA-256，再安装二进制。若 `~/.local/bin` 不在 `PATH` 中，请自行加入。下载使用 `curl`，遵循标准代理环境变量。

## 构建

```sh
cargo build --release --locked
./target/release/rho
```

静态 musl 构建：

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl

# aarch64 / armv7 需先安装 target 和对应的 musl 交叉工具链
# （如 musl.cc 的 aarch64-linux-musl-gcc、arm-linux-musleabihf-gcc），再执行同样的命令：
rustup target add aarch64-unknown-linux-musl
cargo build --release --locked --target aarch64-unknown-linux-musl
rustup target add armv7-unknown-linux-musleabihf
cargo build --release --locked --target armv7-unknown-linux-musleabihf
```

## 使用

```sh
export DEEPSEEK_API_KEY=sk-...
rho
rho -c     # 继续上一次会话
```

```
rho> 看看 /var/log 下的磁盘占用
→ bash: du -sh /var/log/* | sort -h
...
```

指定供应商 / 模型 / 思考档位：

```sh
rho --config ./rho.toml --model deepseek/deepseek-v4-pro --thinking low
rho --init           # 生成默认配置文件到 ~/.config/rho/config.toml
```

### 命令行参数

| 参数 | 含义 |
|---|---|
| `--config <path>` | 使用外部配置；它完全替换内置配置。 |
| `--provider <id>` | 初始供应商（覆盖配置默认）。 |
| `--model <id>` | 初始模型（须为 `provider/model` 形式，覆盖配置默认）。 |
| `--thinking <level>` | 初始思考档位（须属于所选模型）。 |
| `-c`、`--continue` | 加载保存的会话并在第一个提示符前重放。文件不存在或内容无法解析时开始新会话；损坏的文件先改名成 `session.json.bad`。与 `--init` 互斥。 |
| `--init` | 把内置配置写到 `--config` 路径或默认路径；目标已存在时报错不覆盖。 |
| `--version`、`-V` | 打印 rho 版本并退出。 |

配置来源优先级：`--config <path>` > 默认路径 `$XDG_CONFIG_HOME/rho/config.toml`（未设置时 `$HOME/.config/rho/config.toml`）> 内置配置。默认路径文件不存在时回退内置配置，存在但解析/校验失败则报错（退出码 2）。`rho --init` 一次性写出完整的内置配置，供你在此基础上增量修改。认证 header 中的 `${VAR}` 从环境变量展开；`HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 与 `NO_PROXY` 控制代理路由。会话工作目录恒为进程启动目录，全程不可修改。

会话文件位于 `$XDG_STATE_HOME/rho/session.json`（未设置时为 `$HOME/.local/state/rho/session.json`）。它保存完整历史（含思考内容与工具输出），每次回合结束按全量快照重写。同一时刻只有一个会话：不带 `-c` 启动即开新会话，第一次写入覆盖旧文件，`/clear` 同样覆盖。

### REPL 命令

| 命令 | 含义 |
|---|---|
| `/model [id]` | 切换模型；不带参数时列出当前供应商的模型并标注当前值。 |
| `/provider [id]` | 切换供应商；不带参数时列出全部供应商（不可用者标注缺失变量）。 |
| `/thinking [level]` | 切换思考档位；模型未声明档位时从 `/help` 中省略该命令。 |
| `/readonly [on\|off]` | 查看或切换只读模式。`on` 隐藏 `write`/`edit` 并用平台沙箱包装 `bash`；`off` 恢复写工具。 |
| `/compact` | 把 system 之后的内容全部换成一条检查点摘要。 |
| `/clear` | 重置为配置的 `prompt.system`（未配置则为空）。 |
| `/help` | 显示帮助。 |
| `/exit` | 退出（Ctrl-D 同样正常退出；提示符下 2 秒内连按两次空行 Ctrl-C 也退出，第一次会显示灰色提示）。 |

切换只影响后续请求，已有历史保持不变。若 `/provider` 切换后当前模型不属于新供应商，模型重置为该供应商声明顺序第一个，thinking 重置为新模型的 `thinking_default`。

只有 `/` 紧贴行首（第 0 列）时该行才按命令解析。行首留一个空格，整行就作为普通消息发给模型（发送前会去掉首尾空白），因此 `/home/user/file` 这类路径可以直接提问。

### 状态栏

每次新的提示符前打一行暗淡状态栏：

```
── #3 · deepseek/deepseek-flash · high · 53% · 12.4k/1M (1.2%)
```

| 字段 | 含义 |
|---|---|
| `#3` | 当前历史中保留的用户输入条数。第一次输入前是 `#0`；`/clear` 与压缩后归零。 |
| `只读` | 只读模式开启时显示。 |
| 模型 | 当前生效的模型；`/model` 切换后在下一个提示符前显示。 |
| 思考档位 | 当前档位；模型未声明档位表时省去该段。 |
| `53%` | 提示缓存命中率：命中的输入 token 占输入 token 的比例。供应商不提供缓存统计时省去该段（例如网关不返回 `usage`）。 |
| `12.4k/1M (1.2%)` | 最近一次回合中最后一次完成的请求所用 token / 模型的 `context_window`。第一次请求完成前、失败/取消且没有用量时，或 `/clear`、`/compact`、切换模型后显示 `上下文 —`。 |

初始提示以及回合、斜杠命令之后都会打印这一行；空输入与 Ctrl-C 的重试不额外增加行。Ctrl-D 与第二次空行 Ctrl-C 退出。token 数超过一千时用 `k`/`M` 压缩。

## 配置

内置配置包含 DeepSeek 与 BigModel（`deepseek/deepseek-flash`、`deepseek/deepseek-v4-pro`、`bigmodel/glm-5.3`、`bigmodel/glm-5.3-flash`）。省略 `default_provider` 与 `default_model` 时，按 `[providers.*]` 的声明顺序选第一个认证变量齐全的供应商，DeepSeek 声明在前。用户配置必须自包含：

```toml
default_provider = "deepseek"
default_model    = "deepseek/deepseek-v4-pro"   # 与 default_provider 冲突时以模型为准
max_tool_steps   = 100
dns              = ["https://223.5.5.5/dns-query"]  # 可选：优先使用的 DoH 解析器

[prompt]
system = "你是 rho，一个本地 AI agent。"  # 省略则请求不含 system 消息
# compact = "..."                                # 检查点指令；省略则用内置文案

[providers.deepseek]
protocol = "openai_chat"                        # openai_chat 或 openai_responses
base_url = "https://api.deepseek.com"

[providers.deepseek.auth]
headers = { Authorization = "Bearer ${DEEPSEEK_API_KEY}" }

[providers.deepseek.compat]
# 该供应商与 OpenAI 标准不一致的线上格式。这里每一项默认都是 OpenAI 行为，
# 内置配置只为 DeepSeek 打开它需要的几项。
echo_reasoning    = true                         # 带 tools 的请求回传 reasoning_content

[models."deepseek/deepseek-v4-pro"]
context_window   = 1000000
thinking_default = "high"
# api_model = "..."  # 可选：覆盖上游 model 字段

[models."deepseek/deepseek-v4-pro".thinking]
off  = { thinking = { type = "disabled" } }
low  = { thinking = { type = "enabled" }, reasoning_effort = "low" }
high = { thinking = { type = "enabled" }, reasoning_effort = "high" }
max  = { thinking = { type = "enabled" }, reasoning_effort = "max" }
```

要点：

- 模型 id 全局唯一且必须带供应商前缀（`deepseek/deepseek-v4-pro`），前缀须对应已声明的供应商；上游 `model` 字段默认取第一个 `/` 之后的部分。
- `protocol` 支持 `openai_chat`（Chat Completions，`/chat/completions`）与 `openai_responses`（Responses，`/responses`）；后者把历史映射为 `input` items。
- 认证 header 中的 `${VAR}` 在选择供应商时逐个展开：变量缺失只让该供应商不可用，不影响其他供应商——除非该供应商是被显式指定的。
- 思考档位的值是 JSON 对象片段，请求时顶层合并进 body；档位名由配置自定义。
- `compat` 按供应商声明与 OpenAI 标准的差异：`echo_reasoning` 把 `reasoning_content` 随历史回传（OpenAI 推理模型不返回思维链，也没这个字段）。省略整段即 OpenAI 标准行为；内置 DeepSeek 配置打开了 `echo_reasoning`。
- `/compact` 把当前历史原样 + 末尾一条 `prompt.compact` 发给模型；不裁剪工具结果、正文或更早的轮次。成功后 system 保留，system 之后全部换成一条检查点消息，下一轮请求即 system + 检查点 + 新的用户问题。失败、空回复或取消都不改动历史。原样复用前缀可以命中供应商的缓存；完整前缀超过窗口时请求失败，用 `/clear` 重开。
- `dns` 是可选的 DoH 端点列表，配置后按声明顺序优先解析，端点全部失败才回退系统解析器；端点主机必须是 IP 字面量（形如 `https://223.5.5.5/dns-query`，IPv6 写成 `https://[2400:3200::1]/dns-query`）。成功结果按应答 TTL 缓存。Android/Termux 没有 `/etc/resolv.conf`，musl 静态构建的域名解析依赖这一项。
- 校验严格：未知字段、悬空引用、缺失必填字段直接拒绝启动（退出码 2，并给出配置路径；TOML 语法错误另带行号）。

## 工具与安全模型

`rho` 内置四个工具。工具名、描述和 JSON Schema 会发给模型；模型用 JSON 参数调用，每个调用都会在对话历史中配一条工具结果。

- **`bash`** 前台执行 `bash -c <命令>`。每次调用启动新的 shell，cwd 和环境变量改动只留在当次调用内。`timeout` 可选（秒，默认 120，最大 300）；`cwd` 指定初始目录（绝对路径或相对 rho 启动目录）。stdout 与 stderr 共用同一个 pipe，只返回末尾 50,000 个 Unicode 字符，丢掉的字符数写在 `[omitted_chars]`。超时或 Ctrl-C 会终止整个进程组：先发 SIGTERM，组内进程全部退出即返回；2 秒后仍在运行的成员发 SIGKILL。命令启动的后台进程会继续运行。
- **`read`** 返回带真实 1-based 行号的文本。每次最多读取 2,000 行、50,000 个正文字符；`offset` 是 0-based，`limit` 最大 2,000。整个文件必须是有效 UTF-8 且不含 NUL。单行超过 50,000 字符会报错，建议改用 `bash` 的 `sed`、`cut` 或 `fold`。
- **`write`** 新建文件，并自动创建缺失的父目录。路径已存在（普通文件、目录或符号链接）时拒绝；内容不能含 NUL；按原样写入，不追加换行，也不转换行尾。
- **`edit`** 按 `edits` 数组顺序做精确字符串替换。默认 `old_text` 必须恰好出现一次；`replace_all: true` 时替换全部匹配。文件上限 10 MiB，必须是有效 UTF-8 且不含 NUL。匹配前把 CRLF 归一化为 LF，写回时按检测到的主要行尾风格恢复。每个 edit 成功后立即写盘；后续 edit 失败时，之前的修改保留。匹配失败时，如果存在足够相似的行，会返回行号和片段。

正常模式下模型发出的每个合法工具调用都会执行。真正的安全边界是运行 `rho` 的用户权限：`bash` 继承完整环境变量，文件工具也能读写该用户可访问的任何路径。请以你愿意让其执行命令的用户身份运行 `rho`，并只在信任的主机上使用。

只读模式用于防误写，不是防泄漏边界：`read` 和沙箱里的 `bash` 仍可读取该用户可读的任何内容（包括密钥），网络也保持可用。`write` 与 `edit` 会从声明的工具列表中移除，若仍被调用则直接拒绝。`bash` 在 Linux 上通过 `bwrap`（`--ro-bind / /`，不给 `/tmp` 挂 tmpfs）运行，在 macOS 上通过 `sandbox-exec`（`(deny file-write*)`，只放行 `/dev/null`）运行。切换只检查程序是否在 `PATH` 中，不验证沙箱能否启动；沙箱启动失败会作为工具错误返回。该模式不跨重启保留。

其他限制：每轮对话最多 `max_tool_steps` 次模型发起的工具调用（默认 100，非法调用同样计数）。输出上限取供应商默认值。HTTP 错误直接展示；历史按原样发送，会话超出模型窗口时上游会失败，此时用 `/clear` 重开。

## 测试

```sh
cargo fmt --all --check
cargo test --all-targets --locked
```

CI 在每次 push 到 `master`、每个目标为 `master` 的 PR、以及每个 `v*` tag 上，用 stable Rust 跑格式检查、clippy 和测试。测试使用本地 mock：协议层用 `TcpListener` 手写本地 SSE mock，REPL/agent loop 用脚本化的 `Ui` 实现驱动真实主循环。`term.rs` 里从信号到记录这一段，以及真实终端交互，由 PTY 集成测试覆盖（openpty 驱动真实二进制，屏幕断言走 vt100 网格）。

## 许可

[MIT](LICENSE)
