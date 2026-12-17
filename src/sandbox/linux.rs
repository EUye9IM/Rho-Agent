//! Linux 只读沙箱：bwrap 把宿主根以只读方式绑定，不挂载 `/tmp` tmpfs，
//! 也不隔离网络。

use super::find_in_path;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Sandbox {
    program: PathBuf,
}

impl Sandbox {
    /// 只按 PATH 查找 bwrap；找不到时报错，不做可运行性探测。
    pub fn locate() -> Result<Self, String> {
        find_in_path("bwrap")
            .map(|program| Self { program })
            .ok_or_else(|| "未找到 bwrap，无法进入只读模式".to_string())
    }

    pub fn name(&self) -> &'static str {
        "bwrap"
    }

    /// 构造只读 bash 命令。宿主文件系统整体只读，网络保持共享。
    pub fn command(&self, shell_command: &str, cwd: &Path) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg("--ro-bind")
            .arg("/")
            .arg("/")
            .arg("--dev")
            .arg("/dev")
            .arg("--proc")
            .arg("/proc")
            .arg("--die-with-parent")
            .arg("--chdir")
            .arg(cwd)
            .arg("--")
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
    fn command_binds_root_read_only_and_keeps_network_and_tmp_unchanged() {
        let sandbox = Sandbox {
            program: PathBuf::from("/usr/bin/bwrap"),
        };
        let cmd = sandbox.command("echo hi", Path::new("/work"));
        let args: Vec<&str> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();

        assert_eq!(cmd.get_program(), "/usr/bin/bwrap");
        assert_eq!(&args[..4], ["--ro-bind", "/", "/", "--dev"]);
        assert!(args.windows(2).any(|pair| pair == ["--chdir", "/work"]));
        assert_eq!(&args[args.len() - 4..], ["--", "bash", "-c", "echo hi"]);
        assert!(!args.iter().any(|arg| *arg == "--tmpfs"));
        assert!(!args.iter().any(|arg| *arg == "--unshare-net"));
    }
}
