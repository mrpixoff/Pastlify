//! LaunchAgent management for "Start at login".
//!
//! NOTE(AI): A LaunchAgent (not a LoginItem) is used deliberately: it works
//! for unsigned/ad-hoc-signed local apps, has no App Store restrictions, and
//! starts the exact binary path.  `launchctl` is only asked to reload the job
//! on a best-effort basis; the plist itself is the source of truth.

use crate::storage::Store;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

pub const LABEL: &str = "com.mrpixoff.pastlify";

pub fn plist_path() -> PathBuf {
    Store::autostart_plist_path()
}

pub fn is_enabled() -> bool {
    plist_path().exists()
}

pub fn set_enabled(enabled: bool) -> std::io::Result<()> {
    let path = plist_path();
    if enabled {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let exe = std::env::current_exe()?;
        let content = render_plist(&exe.to_string_lossy());
        fs::write(&path, content)?;
        // Best effort: make the agent active immediately for the current login.
        let _ = Command::new("/bin/launchctl")
            .args(["bootstrap", &format!("gui/{}", user_id()), &path.to_string_lossy()])
            .status();
    } else {
        if path.exists() {
            let _ = Command::new("/bin/launchctl")
                .args(["bootout", &format!("gui/{}", user_id()), &path.to_string_lossy()])
                .status();
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn user_id() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

pub fn render_plist(program: &str) -> String {
    // Escape XML so a path containing `&` or quotes cannot corrupt the plist.
    let escaped = escape_xml(program);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    )
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_is_valid_xml_shape() {
        let plist = render_plist("/Applications/Pastlify.app/Contents/MacOS/pastlify");
        assert!(plist.starts_with("<?xml version=\"1.0\""));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<true/>"));
        assert!(plist.contains("com.mrpixoff.pastlify"));
        assert!(plist.ends_with("</plist>\n"));
    }

    #[test]
    fn label_matches_stable_bundle_id() {
        assert_eq!(LABEL, "com.mrpixoff.pastlify");
        assert_eq!(
            plist_path().file_name().unwrap().to_string_lossy(),
            "com.mrpixoff.pastlify.plist"
        );
    }

    #[test]
    fn xml_is_escaped() {
        let plist = render_plist("/tmp/A&B <x>/binary");
        assert!(plist.contains("/tmp/A&amp;B &lt;x&gt;/binary"));
        assert!(!plist.contains("A&B"));
    }
}
