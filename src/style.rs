//! ANSI 样式常量：终端颜色固定，不随环境开关。
//!
//! 只提供转义序列；何时开关、重置后如何恢复基础样式由 `render` 与 `markdown`
//! 决定。`*_OFF` 只关闭对应属性，`RESET` 关闭全部属性。

/// 关闭全部样式属性。
pub(crate) const RESET: &str = "\x1b[0m";
/// 暗淡色。
pub(crate) const DIM: &str = "\x1b[2m";
/// 加粗。
pub(crate) const BOLD: &str = "\x1b[1m";
/// 关闭加粗（SGR 22 同时关闭暗淡色）。
pub(crate) const BOLD_OFF: &str = "\x1b[22m";
/// 斜体。
pub(crate) const ITALIC: &str = "\x1b[3m";
/// 关闭斜体。
pub(crate) const ITALIC_OFF: &str = "\x1b[23m";
/// 删除线。
pub(crate) const STRIKE: &str = "\x1b[9m";
/// 关闭删除线。
pub(crate) const STRIKE_OFF: &str = "\x1b[29m";
/// 青色前景（输入行、行内代码）。
pub(crate) const CYAN: &str = "\x1b[36m";
/// 恢复默认前景色（保留加粗、暗淡等属性）。
pub(crate) const CYAN_OFF: &str = "\x1b[39m";
/// 粗体青色（提示符、标题）。
pub(crate) const BOLD_CYAN: &str = "\x1b[1;36m";
/// 品红色前景（工具调用行）。
pub(crate) const MAGENTA: &str = "\x1b[35m";
/// 绿色前景（成功结果）。
pub(crate) const GREEN: &str = "\x1b[32m";
/// 红色前景（失败结果）。
pub(crate) const RED: &str = "\x1b[31m";
/// 黄色前景（打断结果）。
pub(crate) const YELLOW: &str = "\x1b[33m";
