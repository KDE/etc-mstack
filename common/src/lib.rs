// SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
// SPDX-FileCopyrightText: 2026 Harald Sitter <sitter@kde.org>

//! Helpers shared by the `etc-mstack` and `etc-mstack-prepare` binaries:
//! resolving paths below a configurable root and locating the booted
//! os-release. Everything specific to the initrd migration process lives in
//! the `etc-mstack` binary itself.
//!
//! System locations can be overridden for testing via the environment:
//! ETC_MSTACK_SYSROOT (default /sysroot for etc-mstack which runs in the
//! initrd, / for etc-mstack-prepare which runs in the real system),
//! ETC_MSTACK_BOOTED_OS_RELEASE (default /usr/lib/os-release).

use std::env;
use std::path::{Path, PathBuf};

/// The root system paths are resolved against: ETC_MSTACK_SYSROOT if set,
/// otherwise `default` ("/sysroot" for tools running in the initrd, "/" for
/// tools running in the real system).
pub fn root_with_default(default: &str) -> PathBuf {
    PathBuf::from(env::var("ETC_MSTACK_SYSROOT").unwrap_or_else(|_| default.to_string()))
}

/// The versioned mstack directory below `root` (`<root>/system/etc.mstack.v`).
pub fn mstack_v_dir_in(root: &Path) -> PathBuf {
    root.join("system/etc.mstack.v")
}

/// The currently booted image's os-release. Overridable for testing.
pub fn booted_os_release() -> PathBuf {
    PathBuf::from(
        env::var("ETC_MSTACK_BOOTED_OS_RELEASE")
            .unwrap_or_else(|_| "/usr/lib/os-release".to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mstack_v_dir_paths() {
        assert_eq!(
            mstack_v_dir_in(Path::new("/")),
            PathBuf::from("/system/etc.mstack.v")
        );
        assert_eq!(
            mstack_v_dir_in(Path::new("/sysroot")),
            PathBuf::from("/sysroot/system/etc.mstack.v")
        );
    }
}
