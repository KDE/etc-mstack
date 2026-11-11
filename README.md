<!--
  SPDX-License-Identifier: CC0-1.0
  SPDX-FileCopyrightText: 2026 Harald Sitter <sitter@kde.org>
-->

# etc-mstack

Helpers for the KDE Linux `/etc` mount-stack (`.mstack`). Dependency-free Rust
workspace; system plumbing is done by shelling out to `btrfs`, `systemd-mstack`
and `systemd-vpick`.

## Using

This stuff is generally not used by default but run by KDE Linux when necessary.

## Architecture

### etc-mstack (cli/)

Runs in the initrd to prepare the mstack. Mounting the mstack is done by kde-linux-mount-generator.

### etc-mstack-prepare (prepare/)

Gets started by systemd-sysupdate after an update to mark the correct version as origin for the next mstack.
Specifically this ensures that when you have versions 4,5,6 installed and 5,6 are defunct then your origin will be version 4 and you won't potentially end up with the broken etc from 5 or 6.

## Notes

System paths can be overridden for testing via `ETC_MSTACK_SYSROOT`,
`ETC_MSTACK_FACTORY_ETC`, `ETC_MSTACK_OS_RELEASE`, `ETC_MSTACK_INITRD_RELEASE`,
`ETC_MSTACK_BOOTED_OS_RELEASE`.

## Build and test

    cargo build --offline
    cargo test
    reuse lint
