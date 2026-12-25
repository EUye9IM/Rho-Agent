//! 启动期发现并读取 AGENTS.md：从启动目录向上直到最近的 git 根（含），
//! 外层目录先于内层目录。没有 `.git` 时只检查启动目录。

use std::fs;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "AGENTS.md";
/// 所有 AGENTS.md 合计字节上限。
pub const MAX_TOTAL_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsDoc {
    pub path: PathBuf,
    pub text: String,
}

impl AgentsDoc {
    /// 插入会话的 system 正文：带来源路径，模型能区分不同目录的说明。
    pub fn system_text(&self) -> String {
        format!(
            "# AGENTS.md：{}\n\n{}",
            self.path.display(),
            self.text.trim_end()
        )
    }

    /// 插入会话时在界面展示的提示。
    pub fn hint(&self) -> String {
        format!("已加载 AGENTS.md：{}", self.path.display())
    }
}

/// 需要检查的目录，按外层到内层排列。
fn search_dirs(cwd: &Path) -> Vec<PathBuf> {
    let chain: Vec<&Path> = cwd.ancestors().collect();
    let boundary = chain
        .iter()
        .position(|dir| dir.join(".git").exists())
        .unwrap_or(0);
    let mut dirs: Vec<PathBuf> = chain[..=boundary].iter().map(|p| p.to_path_buf()).collect();
    dirs.reverse();
    dirs
}

/// 读取启动目录下的 AGENTS.md。文件不存在或内容为空时跳过；读取失败、
/// 非 UTF-8、超过总大小上限时返回错误（启动阶段按用法错误处理）。
pub fn load(cwd: &Path) -> Result<Vec<AgentsDoc>, String> {
    let mut docs = Vec::new();
    let mut total_bytes = 0usize;
    for dir in search_dirs(cwd) {
        let path = dir.join(FILE_NAME);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("读取 {FILE_NAME} 失败（{}）：{e}", path.display())),
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("{FILE_NAME} 不是有效 UTF-8：{}", path.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        total_bytes += text.len();
        if total_bytes > MAX_TOTAL_BYTES {
            return Err(format!("{FILE_NAME} 总大小超过 {MAX_TOTAL_BYTES} 字节上限"));
        }
        docs.push(AgentsDoc { path, text });
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rho-agents-{}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst),
            name
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = temp_dir("missing");
        assert_eq!(load(&dir).unwrap(), vec![]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_cwd_and_parent_up_to_git_root_outer_first() {
        let root = temp_dir("root");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(FILE_NAME), "root doc").unwrap();
        let sub = root.join("a").join("b");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join("a").join(FILE_NAME), "middle doc").unwrap();
        fs::write(sub.join(FILE_NAME), "sub doc").unwrap();

        let docs = load(&sub).unwrap();
        let texts: Vec<&str> = docs.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(texts, ["root doc", "middle doc", "sub doc"]);
        assert_eq!(docs[0].path, root.join(FILE_NAME));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stops_at_git_root_and_ignores_parent_outside_repo() {
        let outer = temp_dir("outer");
        fs::write(outer.join(FILE_NAME), "outside").unwrap();
        let repo = outer.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(FILE_NAME), "inside").unwrap();
        let sub = repo.join("src");
        fs::create_dir_all(&sub).unwrap();

        let docs = load(&sub).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].text, "inside");

        let _ = fs::remove_dir_all(&outer);
    }

    #[test]
    fn no_git_only_reads_cwd() {
        let parent = temp_dir("nogit-parent");
        fs::write(parent.join(FILE_NAME), "parent").unwrap();
        let cwd = parent.join("child");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join(FILE_NAME), "child").unwrap();

        let docs = load(&cwd).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].text, "child");

        let _ = fs::remove_dir_all(&parent);
    }

    #[test]
    fn empty_file_is_skipped() {
        let dir = temp_dir("empty");
        fs::write(dir.join(FILE_NAME), "  \n").unwrap();
        assert_eq!(load(&dir).unwrap(), vec![]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_utf8_file_is_an_error() {
        let dir = temp_dir("nonutf8");
        fs::write(dir.join(FILE_NAME), [0xff, 0xfe]).unwrap();
        let err = load(&dir).unwrap_err();
        assert!(err.contains("不是有效 UTF-8"), "error was {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_text_includes_path_and_trimmed_content() {
        let doc = AgentsDoc {
            path: PathBuf::from("/repo/AGENTS.md"),
            text: "规则\n".into(),
        };
        assert_eq!(doc.system_text(), "# AGENTS.md：/repo/AGENTS.md\n\n规则");
        assert_eq!(doc.hint(), "已加载 AGENTS.md：/repo/AGENTS.md");
    }
}
