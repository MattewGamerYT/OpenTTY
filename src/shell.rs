//! Shell detection: which shell to launch, and which shell is in the foreground.
//!
//! Detection is by program name only (never by running the shell), so it is cheap and safe.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
    /// dash, ash, busybox sh, plain sh, ksh, ...: POSIX-ish shells with basic line editing.
    Posix,
    /// nushell, elvish, xonsh, anything we do not recognise.
    Other,
}

impl ShellKind {
    pub fn name(self) -> &'static str {
        match self {
            ShellKind::Bash => "bash",
            ShellKind::Zsh => "zsh",
            ShellKind::Fish => "fish",
            ShellKind::Posix => "posix",
            ShellKind::Other => "other",
        }
    }

    /// Bytes that wipe the text typed on the current prompt line without running it.
    /// bash, zsh and fish all bind Ctrl-E (end of line) and DEL (backspace) in their default
    /// modes. Plain POSIX shells have no such editing, but Ctrl-U (kill line) is handled by the
    /// terminal driver itself, so it works everywhere as the fallback.
    pub fn erase_typed_line(self, typed_chars: usize) -> Vec<u8> {
        match self {
            ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish => {
                let mut v = Vec::with_capacity(1 + typed_chars);
                v.push(0x05);
                v.extend(std::iter::repeat_n(0x7f, typed_chars));
                v
            }
            ShellKind::Posix | ShellKind::Other => vec![0x15],
        }
    }
}

/// Classifies a program name or path (`/usr/bin/zsh`, `-bash` for a login shell, `bash5`...).
pub fn classify(program: &str) -> ShellKind {
    let base = Path::new(program.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim_start_matches('-'); // login shells show up as "-bash"
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "bash" | "rbash" => ShellKind::Bash,
        "zsh" => ShellKind::Zsh,
        "fish" => ShellKind::Fish,
        "sh" | "dash" | "ash" | "ksh" | "mksh" | "pdksh" | "busybox" | "csh" | "tcsh" => ShellKind::Posix,
        _ => {
            // versioned names such as bash-5.2 or zsh5.9: a shell name followed only by a version
            let versioned = |name: &str| {
                lower
                    .strip_prefix(name)
                    .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-'))
            };
            if versioned("bash") {
                ShellKind::Bash
            } else if versioned("zsh") {
                ShellKind::Zsh
            } else if versioned("fish") {
                ShellKind::Fish
            } else {
                ShellKind::Other
            }
        }
    }
}

/// Login shell of `user` from the text of /etc/passwd.
pub fn login_shell_from_passwd(passwd: &str, user: &str) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut f = line.split(':');
        if f.next()? == user {
            let shell = f.nth(5)?.trim(); // fields: name:pw:uid:gid:gecos:home:shell
            (!shell.is_empty()).then(|| shell.to_string())
        } else {
            None
        }
    })
}

fn usable(path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute() && p.is_file() && !path.contains("nologin") && !path.ends_with("/false")
}

/// Chooses the shell to launch.
///
/// Order: the user's explicit config (handled by the caller), then `$SHELL`, then the account's
/// login shell from /etc/passwd, then /bin/sh. A shell that does not exist is skipped.
pub fn choose_shell(env_shell: Option<&str>, passwd_shell: Option<&str>) -> String {
    for cand in [env_shell, passwd_shell].into_iter().flatten() {
        if usable(cand) {
            return cand.to_string();
        }
    }
    "/bin/sh".to_string()
}

pub fn detect_login_shell() -> String {
    let env_shell = std::env::var("SHELL").ok();
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).ok();
    let passwd_shell = user.and_then(|u| {
        std::fs::read_to_string("/etc/passwd")
            .ok()
            .and_then(|p| login_shell_from_passwd(&p, &u))
    });
    choose_shell(env_shell.as_deref(), passwd_shell.as_deref())
}

/// Name of the foreground process of a terminal, from /proc.
pub fn foreground_program(pgrp: i32) -> Option<String> {
    if pgrp <= 0 {
        return None;
    }
    let comm = std::fs::read_to_string(format!("/proc/{pgrp}/comm")).ok()?;
    let comm = comm.trim();
    (!comm.is_empty()).then(|| comm.to_string())
}

/// Children of `pid` from /proc (all threads), oldest first.
fn children_of(pid: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return out;
    };
    for t in tasks.flatten() {
        if let Ok(txt) = std::fs::read_to_string(t.path().join("children")) {
            out.extend(txt.split_whitespace().filter_map(|c| c.parse::<i32>().ok()));
        }
    }
    out.sort_unstable();
    out
}

/// The program the user is talking to: starting from the terminal's child process, follow the most
/// recently started child at each level. Works where `tcgetpgrp` on the master is unavailable.
/// Depth is bounded so a fork bomb or a cycle can never hang the UI thread.
pub fn deepest_descendant(root: i32) -> i32 {
    let mut cur = root;
    for _ in 0..16 {
        match children_of(cur).last() {
            Some(&c) if c != cur => cur = c,
            _ => break,
        }
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_shells_and_paths() {
        for (p, k) in [
            ("/usr/bin/fish", ShellKind::Fish), ("fish", ShellKind::Fish), ("/bin/bash", ShellKind::Bash),
            ("-bash", ShellKind::Bash), ("/usr/bin/zsh", ShellKind::Zsh), ("zsh-5.9", ShellKind::Zsh),
            ("bash-5.2", ShellKind::Bash), ("/bin/sh", ShellKind::Posix), ("dash", ShellKind::Posix),
            ("/usr/bin/nu", ShellKind::Other), ("", ShellKind::Other), ("/", ShellKind::Other),
            ("FISH", ShellKind::Fish), ("  bash\n", ShellKind::Bash), ("-zsh", ShellKind::Zsh),
        ] {
            assert_eq!(classify(p), k, "{p:?}");
        }
    }

    #[test]
    fn does_not_misclassify_lookalikes() {
        for p in ["bashful", "/usr/bin/fishnet", "zshenv-helper", "bash-completion", "fish_indent", "zsh-autosuggestions"] {
            assert_eq!(classify(p), ShellKind::Other, "{p}");
        }
        assert_eq!(classify("/usr/bin/python3"), ShellKind::Other);
        assert_eq!(classify("vim"), ShellKind::Other);
        assert_eq!(classify("bash-5.2.15"), ShellKind::Bash);
        assert_eq!(classify("zsh5.9"), ShellKind::Zsh);
    }

    #[test]
    fn passwd_parsing() {
        let pw = "root:x:0:0:root:/root:/bin/bash\nmatt:x:1000:1000:Matt,,,:/home/matt:/usr/bin/zsh\nsvc:x:5:5::/nonexistent:/usr/sbin/nologin\nbroken\n:x\n";
        assert_eq!(login_shell_from_passwd(pw, "matt").as_deref(), Some("/usr/bin/zsh"));
        assert_eq!(login_shell_from_passwd(pw, "root").as_deref(), Some("/bin/bash"));
        assert_eq!(login_shell_from_passwd(pw, "nobody"), None);
        assert_eq!(login_shell_from_passwd(pw, "broken"), None);
        assert_eq!(login_shell_from_passwd("a:x:1:1:::\n", "a"), None, "empty shell field");
    }

    #[test]
    fn choose_prefers_env_then_passwd_then_sh_and_skips_missing_or_nologin() {
        // /bin/sh and /bin/ls exist on any Linux box the tests run on
        assert_eq!(choose_shell(Some("/bin/sh"), Some("/bin/ls")), "/bin/sh");
        assert_eq!(choose_shell(None, Some("/bin/ls")), "/bin/ls");
        assert_eq!(choose_shell(Some("/no/such/shell"), Some("/bin/ls")), "/bin/ls");
        assert_eq!(choose_shell(Some("/usr/sbin/nologin"), None), "/bin/sh");
        assert_eq!(choose_shell(Some("relative/bash"), None), "/bin/sh");
        assert_eq!(choose_shell(None, None), "/bin/sh");
        assert_eq!(choose_shell(Some(""), Some("")), "/bin/sh");
    }

    #[test]
    fn erase_sequences_per_shell() {
        for k in [ShellKind::Bash, ShellKind::Zsh, ShellKind::Fish] {
            let e = k.erase_typed_line(3);
            assert_eq!(e, vec![0x05, 0x7f, 0x7f, 0x7f], "{k:?}");
        }
        assert_eq!(ShellKind::Posix.erase_typed_line(5), vec![0x15]);
        assert_eq!(ShellKind::Other.erase_typed_line(0), vec![0x15]);
        assert_eq!(ShellKind::Bash.erase_typed_line(0), vec![0x05]);
    }

    #[test]
    fn deepest_descendant_follows_the_newest_child_chain() {
        use std::process::{Command, Stdio};
        // sh -> sh -> sleep: the deepest descendant of the outer shell is the sleep
        let mut outer = Command::new("/bin/sh")
            .args(["-c", "sh -c 'sleep 5' & wait"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().expect("spawn");
        let pid = outer.id() as i32;
        let mut name = String::new();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            name = foreground_program(deepest_descendant(pid)).unwrap_or_default();
            if name == "sleep" { break; }
        }
        let _ = outer.kill();
        let _ = outer.wait();
        assert_eq!(name, "sleep");
        // a process with no children is its own deepest descendant; a missing pid too
        assert_eq!(deepest_descendant(i32::MAX), i32::MAX);
        assert_eq!(deepest_descendant(0), 0);
    }

    #[test]
    fn foreground_program_reads_proc_and_rejects_bad_pids() {
        assert_eq!(foreground_program(0), None);
        assert_eq!(foreground_program(-5), None);
        assert_eq!(foreground_program(i32::MAX), None);
        let me = std::process::id() as i32;
        assert!(foreground_program(me).is_some(), "own comm must be readable");
    }
}
