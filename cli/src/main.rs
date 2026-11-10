// SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
// SPDX-FileCopyrightText: 2026 Harald Sitter <sitter@kde.org>

//! `etc-mstack` — initrd helper for the KDE Linux /etc mount-stack migration.
//!
//! Only runs in the initrd (i.e. when /etc/initrd-release exists); anywhere
//! else it exits silently with code 1. See etc-mstack-common for what it does.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> String {
    let prog = env::args()
        .next()
        .unwrap_or_else(|| "etc-mstack".to_string());
    format!(
        "Usage:\n\
         \x20 {prog}\n\
         \n\
         Migrates /sysroot/etc into the current IMAGE_VERSION.mstack,\n\
         or forward-snapshots an older mstack version."
    )
}

/// Marker file that only exists in the initrd. Overridable for testing.
fn initrd_release() -> PathBuf {
    PathBuf::from(
        env::var("ETC_MSTACK_INITRD_RELEASE").unwrap_or_else(|_| "/etc/initrd-release".to_string()),
    )
}

fn run() -> Result<(), String> {
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(());
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return Err(format!("unknown option: {arg}\n{}", usage()));
            }
            _ => return Err(usage()),
        }
    }
    etc_mstack_common::process()
}

fn main() -> ExitCode {
    // This only runs in the initrd. Anywhere else: no-op, exit quietly with 1.
    if !initrd_release().exists() {
        return ExitCode::FAILURE;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("etc-mstack: {e}");
            ExitCode::FAILURE
        }
    }
}
