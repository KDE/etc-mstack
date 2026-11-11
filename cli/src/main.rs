// SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
// SPDX-FileCopyrightText: 2026 Harald Sitter <sitter@kde.org>

//! `etc-mstack` — initrd helper for the KDE Linux /etc mount-stack (`.mstack`)
//! migration process.
//!
//! Only runs in the initrd (i.e. when /etc/initrd-release exists); anywhere
//! else it exits silently with code 1. If no mstacks are available in the
//! versioned directory, /sysroot/etc is snapshotted to /sysroot/.etc.$EPOCH,
//! the current IMAGE_VERSION.mstack is built as a btrfs subvolume, mounted
//! temporarily via `systemd-mstack --mount`, and the differing files of
//! /sysroot/etc are copied into it (the original files are kept); otherwise
//! the origin mstack (the version recorded by `etc-mstack-prepare` in the
//! origin-for file for the current version, or the latest available one when
//! that is missing) is forward-snapshotted to the current IMAGE_VERSION.mstack.
//! If anything fails after the current mstack was created it is thrown away
//! again, so no half-composed mstacks linger. Afterwards the current
//! IMAGE_VERSION is written to /sysroot/var/lib/kde-linux/last-image-version.
//! systemd-vpick resolves versioned entries in the versioned directory.
//!
//! System locations can be overridden for testing via the environment:
//! ETC_MSTACK_SYSROOT (default /sysroot), ETC_MSTACK_FACTORY_ETC (default
//! /sysusr/usr/share/factory/etc), ETC_MSTACK_OS_RELEASE (default
//! /usr/lib/os-release), ETC_MSTACK_INITRD_RELEASE (default
//! /etc/initrd-release).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

use etc_mstack_common::{mstack_v_dir_in, root_with_default};

/// Default target of the `layer@0` symlink (the factory /etc).
const DEFAULT_FACTORY_ETC: &str = "/sysusr/usr/share/factory/etc";

const MSTACK_SUFFIX: &str = ".mstack";

/// Marker files that must never be copied into a stack during migration.
const NEVER_COPY: [&str; 2] = [".etc-factory.json", ".updated"];

fn sysroot() -> PathBuf {
    root_with_default("/sysroot")
}

fn sysroot_etc() -> PathBuf {
    sysroot().join("etc")
}

fn mstack_v_dir() -> PathBuf {
    mstack_v_dir_in(&sysroot())
}

fn last_image_version_file() -> PathBuf {
    sysroot().join("var/lib/kde-linux/last-image-version")
}

fn factory_etc() -> String {
    env::var("ETC_MSTACK_FACTORY_ETC").unwrap_or_else(|_| DEFAULT_FACTORY_ETC.to_string())
}

fn path_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| format!("non-UTF-8 path {path:?}"))
}

/// Make sure the stack directory, a `layer@0` and the `rw/` layer exist.
fn ensure_setup(stack: &Path) -> Result<(), String> {
    fs::create_dir_all(stack).map_err(|e| format!("{}: {e}", stack.display()))?;
    let has_layer = fs::read_dir(stack)
        .map_err(|e| format!("{}: {e}", stack.display()))?
        .filter_map(|entry| entry.ok())
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("layer@"))
        });
    if !has_layer {
        let link = stack.join("layer@0");
        std::os::unix::fs::symlink(factory_etc(), &link)
            .map_err(|e| format!("{}: {e}", link.display()))?;
    }
    fs::create_dir_all(stack.join("rw")).map_err(|e| format!("{}: {e}", stack.display()))?;
    Ok(())
}

fn run_cmd(program: &str, args: &[String]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("failed to execute {program}: {e}"))?;
    if !status.success() {
        return Err(format!("{program} exited with {status}"));
    }
    Ok(())
}

fn parse_image_version(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let value = line
            .strip_prefix("IMAGE_VERSION=")?
            .trim()
            .trim_matches('"');
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// Current IMAGE_VERSION from os-release.
fn image_version() -> Result<String, String> {
    let primary = env::var("ETC_MSTACK_OS_RELEASE").map(PathBuf::from);
    let candidates = [
        primary.unwrap_or_else(|_| PathBuf::from("/usr/lib/os-release")),
        PathBuf::from("/etc/os-release"),
    ];
    for candidate in candidates {
        if let Ok(content) = fs::read_to_string(&candidate) {
            if let Some(version) = parse_image_version(&content) {
                return Ok(version);
            }
        }
    }
    Err("no IMAGE_VERSION found in os-release".to_string())
}

fn stack_dir_for(version: &str) -> PathBuf {
    mstack_v_dir().join(format!("etc_{version}{MSTACK_SUFFIX}"))
}

/// Parse the output of `systemd-vpick --print=version`: just the version.
fn parse_vpick_version(output: &str) -> Option<String> {
    let version = output.trim();
    (!version.is_empty()).then(|| version.to_string())
}

/// Latest mstack version in the versioned directory, resolved via
/// `systemd-vpick --suffix .mstack --print=version`. None when there are no
/// stacks.
fn vpick_latest_version() -> Result<Option<String>, String> {
    let output = Command::new("systemd-vpick")
        .arg(format!("--suffix={MSTACK_SUFFIX}"))
        .arg("--print=version")
        .arg(mstack_v_dir())
        .output()
        .map_err(|e| format!("failed to execute systemd-vpick: {e}"))?;
    if !output.status.success() {
        // no matching version / missing directory: no stacks available
        return Ok(None);
    }
    let stdout = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    Ok(parse_vpick_version(&stdout))
}

/// Origin version for `target` as recorded by etc-mstack-prepare: the
/// IMAGE_VERSION inside the origin-for file, located via
/// `systemd-vpick --print=path --basename=origin-for -V <target> --suffix=.os-release`.
/// None when there is no origin-for file for `target`.
fn origin_for_version(target: &str) -> Result<Option<String>, String> {
    let output = Command::new("systemd-vpick")
        .arg("--print=path")
        .arg("--basename=origin-for")
        .arg("-V")
        .arg(target)
        .arg("--suffix=.os-release")
        .arg(mstack_v_dir())
        .output()
        .map_err(|e| format!("failed to execute systemd-vpick: {e}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    let path = stdout.trim().trim_end_matches('/');
    if path.is_empty() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)
        .map_err(|e| format!("failed to read origin-for file {path}: {e}"))?;
    Ok(parse_image_version(&content))
}

/// Make sure `stack` exists as a btrfs subvolume. An existing stack is always
/// assumed to be a subvolume already.
fn ensure_subvolume(stack: &Path) -> Result<(), String> {
    if let Some(parent) = stack.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    if stack.exists() {
        return Ok(());
    }
    run_cmd(
        "btrfs",
        &[
            "subvolume".to_string(),
            "create".to_string(),
            path_string(stack)?,
        ],
    )
}

fn sha256(path: &Path) -> Result<String, String> {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("failed to execute sha256sum: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "sha256sum {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    Ok(stdout.split_whitespace().next().unwrap_or("").to_string())
}

fn remove_path(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Copy every file of `dir` (a subtree of `src_root`) that is missing or
/// differs (sha256) in the mounted stack at `mnt` into the stack. The original
/// files in the source are kept. Marker files in NEVER_COPY are never copied.
fn sync_into_stack(src_root: &Path, dir: &Path, mnt: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let rel = path.strip_prefix(src_root).map_err(|e| e.to_string())?;
        let dst = mnt.join(rel);
        let file_type = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;

        if file_type.is_dir() {
            sync_into_stack(src_root, &path, mnt)?;
            continue;
        }

        // file names are always assumed to be UTF-8
        let name = entry.file_name().to_string_lossy().into_owned();
        if NEVER_COPY.contains(&name.as_str()) {
            continue;
        }

        if file_type.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let same = fs::read_link(&dst).map(|t| t == target).unwrap_or(false);
            if !same {
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                if fs::symlink_metadata(&dst).is_ok() {
                    remove_path(&dst)?;
                }
                std::os::unix::fs::symlink(&target, &dst)
                    .map_err(|e| format!("{} -> {}: {e}", dst.display(), target.display()))?;
            }
            continue;
        }

        if !file_type.is_file() {
            return Err(format!("unsupported file type: {}", path.display()));
        }

        let same = match fs::symlink_metadata(&dst) {
            Ok(meta) if meta.is_file() => sha256(&path)? == sha256(&dst)?,
            Ok(_) => {
                remove_path(&dst)?;
                false
            }
            Err(_) => false,
        };
        if !same {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            fs::copy(&path, &dst)
                .map_err(|e| format!("copy {} -> {}: {e}", path.display(), dst.display()))?;
        }
    }
    Ok(())
}

/// Run `f`; if it fails, throw away the (possibly half-composed) mstack at
/// `stack` so no half-composed mstacks linger, and return the original error.
fn or_discard<T>(stack: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match f() {
        Ok(value) => Ok(value),
        Err(e) => {
            let discard = path_string(stack).and_then(|stack| {
                run_cmd(
                    "btrfs",
                    &["subvolume".to_string(), "delete".to_string(), stack],
                )
            });
            match discard {
                Ok(()) => Err(format!("{e}; discarded half-composed {}", stack.display())),
                Err(d) => Err(format!(
                    "{e}; additionally failed to discard {}: {d}",
                    stack.display()
                )),
            }
        }
    }
}

/// Migration: no mstacks available. Snapshot /sysroot/etc aside, build the
/// current IMAGE_VERSION.mstack as a btrfs subvolume, mount it temporarily and
/// copy the differing files of /sysroot/etc into it (originals are kept). If
/// anything fails after the stack was created it is thrown away again.
fn migrate(version: &str) -> Result<(), String> {
    let etc = sysroot_etc();
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let snapshot = sysroot().join(format!(".etc.{epoch}"));
    run_cmd(
        "btrfs",
        &[
            "subvolume".to_string(),
            "snapshot".to_string(),
            path_string(&etc)?,
            path_string(&snapshot)?,
        ],
    )?;

    let stack = stack_dir_for(version);
    ensure_subvolume(&stack)?;
    or_discard(&stack, || {
        ensure_setup(&stack)?;

        let tmp = env::temp_dir().join(format!("etc-mstack-migrate-{}", process::id()));
        run_cmd(
            "systemd-mstack",
            &[
                "--mount".to_string(),
                "--mkdir".to_string(),
                path_string(&stack)?,
                path_string(&tmp)?,
            ],
        )?;

        let result = sync_into_stack(&etc, &etc, &tmp);
        let umount = run_cmd(
            "systemd-mstack",
            &["--umount".to_string(), path_string(&tmp)?],
        );
        let _ = fs::remove_dir_all(&tmp);
        result?;
        umount
    })?;
    println!("migrated {} into {}", etc.display(), stack.display());
    Ok(())
}

/// Forwarding snapshot: mstacks are available. Snapshot the origin mstack
/// (the version recorded in the origin-for file for the current version, or
/// the latest one found via systemd-vpick when that is missing) to the
/// current IMAGE_VERSION.mstack.
fn forward(version: &str, latest: Option<&str>) -> Result<(), String> {
    let current = stack_dir_for(version);

    let origin: Option<String> = match origin_for_version(version)? {
        Some(origin) => Some(origin),
        None => {
            eprintln!(
                "etc-mstack: warning: no origin-for file for version {version}, using the latest mstack version available"
            );
            latest
                .filter(|latest| *latest != version)
                .map(str::to_string)
        }
    };
    let Some(origin) = origin else {
        println!("no origin-for file and no older mstack versions: nothing to do");
        return Ok(());
    };

    let origin_stack = stack_dir_for(&origin);
    if !origin_stack.exists() {
        return Err(format!(
            "origin stack {} does not exist (origin-for says {origin})",
            origin_stack.display()
        ));
    }
    if current.exists() {
        // stacks are always btrfs subvolumes; never overwrite an existing one
        println!("{} already exists, not overwriting", current.display());
        return Ok(());
    }
    or_discard(&current, || {
        run_cmd(
            "btrfs",
            &[
                "subvolume".to_string(),
                "snapshot".to_string(),
                path_string(&origin_stack)?,
                path_string(&current)?,
            ],
        )?;
        ensure_setup(&current)?;
        Ok(())
    })?;
    println!(
        "forwarded snapshot {} -> {}",
        origin_stack.display(),
        current.display()
    );
    Ok(())
}

/// Write the current image version as the last-image-version marker, no
/// matter which path (migration, forwarding, no-op) was taken.
fn write_last_image_version(version: &str) -> Result<(), String> {
    let file = last_image_version_file();
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(&file, format!("{version}\n")).map_err(|e| format!("{}: {e}", file.display()))?;
    println!("wrote {version} to {}", file.display());
    Ok(())
}

fn process() -> Result<(), String> {
    let version = image_version()?;
    let latest = vpick_latest_version()?;
    if latest.is_some() {
        forward(&version, latest.as_deref())?;
    } else {
        migrate(&version)?;
    }
    write_last_image_version(&version)
}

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
    process()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpick_version_parsing() {
        assert_eq!(parse_vpick_version("10\n"), Some("10".to_string()));
        assert_eq!(
            parse_vpick_version("202611030604"),
            Some("202611030604".to_string())
        );
        assert_eq!(parse_vpick_version("\n"), None);
        assert_eq!(parse_vpick_version(""), None);
    }

    #[test]
    fn image_version_parsing() {
        assert_eq!(
            parse_image_version("NAME=\"KDE Linux\"\nIMAGE_VERSION=\"202611030604\"\n"),
            Some("202611030604".to_string())
        );
        assert_eq!(
            parse_image_version("IMAGE_VERSION=123\n"),
            Some("123".to_string())
        );
        assert_eq!(parse_image_version("NAME=x\n"), None);
        assert_eq!(parse_image_version("IMAGE_VERSION=\"\"\n"), None);
    }
}
