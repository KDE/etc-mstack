// SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
// SPDX-FileCopyrightText: 2026 Harald Sitter <sitter@kde.org>

//! `etc-mstack-prepare` — sysupdate notify hook service.
//!
//! After a successful sysupdate run, systemd invokes
//! `io.systemd.SysUpdate.Notify.OnCompletedUpdate` on every varlink socket in
//! /run/systemd/sysupdate/notify/ (systemd commit
//! d36bdc946738d0ac3bf059f9f3ef604820f2d461). This hook runs in the real
//! system (after the initrd), so it copies the currently booted
//! /usr/lib/os-release into /system/etc.mstack.v/origin-for_<version>.os-release,
//! recording which image version the /etc mstack should be based on when the
//! updated image boots (etc-mstack looks that file up via systemd-vpick under
//! /sysroot).
//!
//! The service is socket-activated with the varlink socket on stdin/stdout
//! (see etc-mstack-prepare.socket/.service), so all logging goes to stderr.
//! The varlink server is implemented with the zlink crate: the accepted
//! socket is handed to a `zlink::Server` via a `ReadyListener`, which exits
//! once the connection closes. For manual runs, set TARGET_IMAGE_VERSION in
//! the environment instead of speaking varlink.

use std::env;
use std::fs;
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::process::ExitCode;

use etc_mstack_common::{booted_os_release, mstack_v_dir_in, root_with_default};
use zlink::smol::unix::Stream;
use zlink::{ReadyListener, Server, service};

/// The varlink service. The `service` macro generates the `Service` impl,
/// including introspection and `org.varlink.service.MethodNotFound` handling.
struct NotifyService;

/// Errors of the OnCompletedUpdate method.
#[derive(Debug, zlink::ReplyError, zlink::introspect::ReplyError)]
#[zlink(interface = "io.systemd.SysUpdate.Notify")]
enum HookError {
    /// The call has no (non-empty) "version" parameter.
    MissingVersion,
    /// Recording the origin os-release failed.
    Failed { message: String },
}

#[service(
    interface = "io.systemd.SysUpdate.Notify",
    vendor = "KDE",
    product = "etc-mstack-prepare",
    version = env!("CARGO_PKG_VERSION")
)]
impl NotifyService {
    /// Called by systemd-sysupdate after a successful update; records the
    /// booted os-release as the origin for the updated version.
    async fn on_completed_update(
        &self,
        #[zlink(rename = "component")] _component: Option<String>,
        version: Option<String>,
        #[zlink(rename = "resources")] _resources: Option<serde_json::Value>,
    ) -> Result<(), HookError> {
        let version = version
            .filter(|version| !version.is_empty())
            .ok_or(HookError::MissingVersion)?;
        record(&version).map_err(|message| HookError::Failed { message })
    }
}

/// Copy the booted os-release into the versioned directory as the origin for
/// `version`. Runs in the real system (not the initrd), so paths are below /
/// rather than /sysroot.
fn record(version: &str) -> Result<(), String> {
    let dir = mstack_v_dir_in(&root_with_default("/"));
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dest = dir.join(format!("origin-for_{version}.os-release"));
    let src = booted_os_release();
    fs::copy(&src, &dest)
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dest.display()))?;
    // stderr only: stdout is the varlink socket
    eprintln!("wrote {}", dest.display());
    Ok(())
}

/// Serve varlink calls on the socket-activated stdin until the client hangs
/// up.
async fn serve() -> Result<(), String> {
    let stdin = fs::metadata("/dev/stdin").map_err(|e| format!("/dev/stdin: {e}"))?;
    if !stdin.file_type().is_socket() {
        return Err(
            "stdin is not a varlink socket; for manual runs set TARGET_IMAGE_VERSION".to_string(),
        );
    }
    // Safety: fd 0 is a valid open descriptor whose ownership we take over;
    // the process exits right after serving, nothing else uses or closes it.
    let stream = unsafe { StdUnixStream::from_raw_fd(0) };
    let stream = Stream::try_from(stream).map_err(|e| format!("stdin socket: {e}"))?;
    // systemd Accept=yes hands us the connected socket; ReadyListener yields
    // it exactly once and Server::run exits when the connection closes
    let listener = ReadyListener::new(stream);
    Server::new(listener, NotifyService)
        .run()
        .await
        .map_err(|e| e.to_string())
}

fn run() -> Result<(), String> {
    if let Ok(version) = env::var("TARGET_IMAGE_VERSION") {
        if !version.is_empty() {
            return record(&version);
        }
    }
    smol::block_on(serve())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("etc-mstack-prepare: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zlink::Service;

    #[test]
    fn service_implements_server_traits() {
        fn assert_service<Sock: zlink::connection::Socket>(_: &impl Service<Sock>) {}
        assert_service::<Stream>(&NotifyService);
    }

    #[test]
    fn error_replies_serialize() {
        assert_eq!(
            serde_json::to_value(HookError::MissingVersion).unwrap(),
            serde_json::json!({"error": "io.systemd.SysUpdate.Notify.MissingVersion"})
        );
        assert_eq!(
            serde_json::to_value(HookError::Failed {
                message: "boom".to_string()
            })
            .unwrap(),
            serde_json::json!({
                "error": "io.systemd.SysUpdate.Notify.Failed",
                "parameters": {"message": "boom"}
            })
        );
    }
}
