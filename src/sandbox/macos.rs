//! macOS 只读沙箱：sandbox-exec 拒绝所有文件写入，只放行 `/dev/null`。
//! `allow default` 保持网络可用。

use super::find_in_path;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROFILE: &str = r#"(version 1)
(allow default)
(deny file-write*)
(allow file-write* (literal "/dev/null"))"#;

pub struct Sandbox {
    program: PathBuf,
}

impl Sandbox {
    /// 只按 PATH 查找 sandbox-exec；找不到时报错，不做可运行性探测。
    pub fn locate() -> Result<Self, String> {
        find_in_path("sandbox-exec")
            .map(|program| Self { program })
            .ok_or_else(|| "未找到 sandbox-exec，无法进入只读模式".to_string())
    }

    pub fn name(&self) -> &'static str {
        "sandbox-exec"
    }

    /// 构造只读 bash 命令。宿主文件系统只读，网络保持可用。
    pub fn command(&self, shell_command: &str, _cwd: &Path) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg("-p")
            .arg(PROFILE)
            .arg("bash")
            .arg("-c")
            .arg(shell_command);
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_denies_writes_but_allows_network() {
        let sandbox = Sandbox {
            program: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        let cmd = sandbox.command("echo hi", Path::new("/work"));
        let args: Vec<&str> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();

        assert_eq!(cmd.get_program(), "/usr/bin/sandbox-exec");
        assert_eq!(args[0], "-p");
        assert!(args[1].contains("(allow default)"));
        assert!(args[1].contains("(deny file-write*)"));
        assert!(args[1].contains(r#"(allow file-write* (literal "/dev/null"))"#));
        assert_eq!(&args[2..], ["bash", "-c", "echo hi"]);
    }
}
