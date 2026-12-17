//! 只读模式的平台沙箱：Linux 用 bwrap，macOS 用 sandbox-exec。
//! 沙箱允许网络，宿主文件系统只读；`/dev/null` 在 macOS 单独放行。
//! 仅按 PATH 查找可执行文件，不做启动预检。

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
pub use linux::Sandbox;
#[cfg(target_os = "macos")]
pub use macos::Sandbox;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("只读模式仅支持 Linux 与 macOS");

/// 按 PATH 查找可执行文件；只做存在性检查，不验证沙箱是否能启动。
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn sandbox_allows_reads_and_denies_writes_when_available() {
        let Ok(sandbox) = Sandbox::locate() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "rho-sandbox-test-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("input.txt"), "hello\n").unwrap();
        let tmp_target = std::path::PathBuf::from("/tmp").join(format!(
            "rho-sandbox-test-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::SeqCst)
        ));
        let script = format!(
            "cat input.txt && echo READ || echo READ_FAIL; echo x > out.txt && echo OUT_WROTE || echo OUT_DENIED; echo y > {} && echo TMP_WROTE || echo TMP_DENIED",
            tmp_target.display()
        );

        let mut cmd = sandbox.command(&script, &dir);
        cmd.current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = fs::remove_file(&tmp_target);
        let _ = fs::remove_dir_all(&dir);

        assert!(out.status.success(), "sandbox command failed: {stderr}");
        assert!(stdout.contains("hello"), "stdout was {stdout}");
        assert!(stdout.contains("READ"), "stdout was {stdout}");
        assert!(
            stdout.contains("OUT_DENIED"),
            "workdir write was not denied: {stdout}"
        );
        assert!(
            stdout.contains("TMP_DENIED"),
            "tmp write was not denied: {stdout}"
        );
        assert!(!stdout.contains("OUT_WROTE"), "stdout was {stdout}");
        assert!(!stdout.contains("TMP_WROTE"), "stdout was {stdout}");
    }
}
