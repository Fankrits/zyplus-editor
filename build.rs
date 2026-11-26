//! Embeds the Zyplus icon (resource ID 1, loaded by GPUI's Windows backend)
//! and PE version metadata into the Windows executable.
//!
//! No-op on non-Windows hosts and non-Windows targets.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/app-icons/icon.ico");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows::embed_resources();
    }
}

#[cfg(windows)]
mod windows {
    use std::path::Path;

    pub(super) fn embed_resources() {
        let version =
            std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION must be set by Cargo");
        let packed_version = pack_version(
            &std::env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_default(),
            &std::env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_default(),
            &std::env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_default(),
        );

        let manifest_dir =
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by Cargo");
        let cargo_toml = std::fs::read_to_string(Path::new(&manifest_dir).join("Cargo.toml"))
            .expect("failed to read Cargo.toml for copyright metadata");
        let copyright = parse_bundle_copyright(&cargo_toml)
            .expect("missing [package.metadata.bundle].copyright in Cargo.toml");

        let mut res = winresource::WindowsResource::new();
        // GPUI loads resource ID 1 (`PCWSTR(1 as _)`) for the window/taskbar icon.
        res.set_icon_with_id("assets/app-icons/icon.ico", "1");
        res.set("ProductName", "Zyplus");
        res.set("FileDescription", "Zyplus");
        res.set("CompanyName", "Fankrits");
        res.set("OriginalFilename", "Zyplus.exe");
        res.set("InternalName", "Zyplus");
        res.set("LegalCopyright", &copyright);
        res.set("FileVersion", &version);
        res.set("ProductVersion", &version);
        res.set_version_info(winresource::VersionInfo::FILEVERSION, packed_version);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed_version);
        res.compile()
            .expect("failed to compile Windows icon and version resources");
    }

    fn pack_version(major: &str, minor: &str, patch: &str) -> u64 {
        let major: u64 = major.parse().unwrap_or(0) & 0xFFFF;
        let minor: u64 = minor.parse().unwrap_or(0) & 0xFFFF;
        let patch: u64 = patch.parse().unwrap_or(0) & 0xFFFF;
        (major << 48) | (minor << 32) | (patch << 16)
    }

    /// Reads `copyright = "..."` from `[package.metadata.bundle]` in `Cargo.toml`.
    fn parse_bundle_copyright(cargo_toml: &str) -> Option<String> {
        let mut in_bundle = false;
        for line in cargo_toml.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
                let header = trimmed.split('#').next().unwrap_or("").trim();
                in_bundle = header == "[package.metadata.bundle]";
                continue;
            }
            if !in_bundle {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("copyright") {
                let rest = rest.trim_start();
                if let Some(rest) = rest.strip_prefix('=') {
                    let rest = rest.trim_start();
                    if let Some(after_open) = rest.strip_prefix('"') {
                        if let Some((value, _)) = after_open.split_once('"') {
                            return Some(value.to_string());
                        }
                    }
                }
            }
        }
        None
    }
}
