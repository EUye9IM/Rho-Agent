//! 补全协议：与终端无关的候选类型和提供者 trait。
//! `ui` 只负责把候选适配到 rustyline；命令语义与命令候选留在 `commands.rs`，
//! `@` 路径候选在这里生成。
//! 提供者由 `repl` 在每次 `read_line` 前按当前会话生成，UI 不持久保存补全状态。

use std::fs;
use std::path::PathBuf;

/// 路径补全最多返回的候选数：大目录一次列出整屏会淹没输入行。
const MAX_PATH_CANDIDATES: usize = 256;

/// 一个补全候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 候选列表中展示的文本（可带当前值标记或说明）。
    pub display: String,
    /// 选中后写回输入行的文本。
    pub replacement: String,
}

/// 一次补全请求的结果：从 `start` 开始替换当前输入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    pub start: usize,
    pub candidates: Vec<Candidate>,
}

impl Completion {
    pub fn none(start: usize) -> Self {
        Self {
            start,
            candidates: Vec::new(),
        }
    }
}

/// 按当前输入行提供补全候选。
pub trait CompletionProvider {
    fn complete(&self, line: &str, pos: usize) -> Completion;
}

/// 没有候选的默认实现：`TermUi` 初始化 helper 时使用。
pub struct NoCompletion;

impl CompletionProvider for NoCompletion {
    fn complete(&self, _line: &str, pos: usize) -> Completion {
        Completion::none(pos)
    }
}

/// `@` 后的路径补全；相对路径以 `base` 为基准。
pub struct PathCompletion {
    base: PathBuf,
}

impl PathCompletion {
    pub fn new(base: PathBuf) -> Self {
        Self { base }
    }

    /// 光标所在 token 以 `@` 开头时返回路径候选，否则返回 `None`。
    /// `@` 只在行首或空白之后触发，`foo@bar` 之类的 token 不当作路径。
    pub fn complete_token(&self, line: &str, pos: usize) -> Option<Completion> {
        let before = line.get(..pos)?;
        let after = line.get(pos..)?;
        // 光标后面还有非空白内容时不补，避免替换范围吃掉行尾。
        if !after.chars().all(char::is_whitespace) {
            return None;
        }

        let token_start = before
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8());
        let path = before[token_start..].strip_prefix('@')?;

        let (dir_part, name_prefix) = match path.rfind('/') {
            Some(i) => (&path[..=i], &path[i + 1..]),
            None => ("", path),
        };
        let dir = if dir_part.is_empty() {
            self.base.clone()
        } else {
            self.base.join(dir_part)
        };

        let show_hidden = name_prefix.starts_with('.');
        let mut candidates = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if !name.starts_with(name_prefix) {
                    continue;
                }
                if !show_hidden && name.starts_with('.') {
                    continue;
                }
                // 换行符之类的控制字符会破坏输入行，直接跳过。
                if name.chars().any(char::is_control) {
                    continue;
                }
                let slash = if entry.path().is_dir() { "/" } else { "" };
                let replacement = format!("@{dir_part}{name}{slash}");
                candidates.push(Candidate {
                    display: replacement.clone(),
                    replacement,
                });
            }
        }
        candidates.sort_by(|a, b| a.replacement.cmp(&b.replacement));
        candidates.truncate(MAX_PATH_CANDIDATES);

        Some(Completion {
            start: token_start,
            candidates,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rho-completion-{}-{}",
                std::process::id(),
                TMP_SEQ.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn replacements(completion: &Completion) -> Vec<&str> {
        completion
            .candidates
            .iter()
            .map(|candidate| candidate.replacement.as_str())
            .collect()
    }

    #[test]
    fn completes_top_level_entries_and_hides_dotfiles() {
        let dir = TempDir::new();
        fs::write(dir.path().join("alpha.txt"), "").unwrap();
        fs::write(dir.path().join("beta.rs"), "").unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join(".hidden"), "").unwrap();
        let completer = PathCompletion::new(dir.path().to_path_buf());

        let all = completer.complete_token("@", 1).unwrap();
        assert_eq!(all.start, 0);
        assert_eq!(replacements(&all), vec!["@alpha.txt", "@beta.rs", "@src/"]);

        let hidden = completer.complete_token("@.", 2).unwrap();
        assert_eq!(replacements(&hidden), vec!["@.hidden"]);
    }

    #[test]
    fn completes_nested_paths_and_keeps_the_at_prefix() {
        let dir = TempDir::new();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "").unwrap();
        fs::write(dir.path().join("src/lib.rs"), "").unwrap();
        let completer = PathCompletion::new(dir.path().to_path_buf());

        let line = "see @src/";
        let nested = completer.complete_token(line, line.len()).unwrap();
        assert_eq!(nested.start, 4);
        assert_eq!(replacements(&nested), vec!["@src/lib.rs", "@src/main.rs"]);

        let line = "see @src/m";
        let filtered = completer.complete_token(line, line.len()).unwrap();
        assert_eq!(filtered.start, 4);
        assert_eq!(replacements(&filtered), vec!["@src/main.rs"]);
    }

    #[test]
    fn completes_absolute_paths_and_preserves_dot_segments() {
        let dir = TempDir::new();
        fs::write(dir.path().join("alpha.txt"), "").unwrap();

        let completer = PathCompletion::new(PathBuf::from("/nonexistent"));
        let line = format!("@{}/al", dir.path().display());
        let absolute = completer.complete_token(&line, line.len()).unwrap();
        assert_eq!(absolute.start, 0);
        assert_eq!(
            replacements(&absolute),
            vec![format!("@{}/alpha.txt", dir.path().display())]
        );

        let relative = PathCompletion::new(dir.path().to_path_buf());
        let line = "@./al";
        let dotted = relative.complete_token(line, line.len()).unwrap();
        assert_eq!(replacements(&dotted), vec!["@./alpha.txt"]);
    }

    #[test]
    fn only_triggers_for_an_at_at_the_token_start() {
        let dir = TempDir::new();
        fs::create_dir(dir.path().join("src")).unwrap();
        let completer = PathCompletion::new(dir.path().to_path_buf());

        assert!(completer.complete_token("mail foo@bar", 12).is_none());
        assert!(completer.complete_token("no at here", 10).is_none());

        let line = "see @sr";
        let completion = completer.complete_token(line, line.len()).unwrap();
        assert_eq!(completion.start, 4);
        assert_eq!(replacements(&completion), vec!["@src/"]);
    }

    #[test]
    fn does_not_complete_when_the_cursor_is_inside_the_line() {
        let dir = TempDir::new();
        let completer = PathCompletion::new(dir.path().to_path_buf());
        assert!(completer.complete_token("@src", 1).is_none());
        assert!(completer.complete_token("@src", 2).is_none());
    }

    #[test]
    fn missing_directory_returns_empty_candidates() {
        let dir = TempDir::new();
        let completer = PathCompletion::new(dir.path().to_path_buf());
        let completion = completer.complete_token("@missing/", 9).unwrap();
        assert!(completion.candidates.is_empty());
    }

    #[test]
    fn caps_the_number_of_candidates() {
        let dir = TempDir::new();
        for i in 0..(MAX_PATH_CANDIDATES + 10) {
            fs::write(dir.path().join(format!("f{i:03}")), "").unwrap();
        }
        let completer = PathCompletion::new(dir.path().to_path_buf());
        let completion = completer.complete_token("@f", 2).unwrap();

        assert_eq!(completion.candidates.len(), MAX_PATH_CANDIDATES);
        assert_eq!(completion.candidates[0].replacement, "@f000");
        assert_eq!(
            completion.candidates[MAX_PATH_CANDIDATES - 1].replacement,
            format!("@f{:03}", MAX_PATH_CANDIDATES - 1)
        );
    }
}
