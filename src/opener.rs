//! Opens a URL with the desktop's default handler (`xdg-open`), safely:
//! no shell, no option injection, detached, and the child is reaped on a helper thread.

use std::process::{Command, Stdio};

use crate::terminal::links::is_safe_uri;

pub fn open_url(uri: &str) -> Result<(), String> {
    if !is_safe_uri(uri) {
        return Err("refusing to open unsafe URI".to_string());
    }
    let mut child = Command::new("xdg-open")
        .arg("--")
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start xdg-open: {e}"))?;
    // Reap the child so it never lingers as a zombie; xdg-open exits quickly.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unsafe_uris_without_spawning() {
        for bad in ["javascript:alert(1)", "ssh://h", "", "https://a\nb", "-https://x"] {
            assert!(open_url(bad).is_err(), "{bad:?}");
        }
    }
}
