// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared location for the optional companion and the thin CLI.
use std::{env, path::PathBuf};

pub fn root() -> PathBuf {
    env::var_os("QQL_PACKS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("XDG_DATA_HOME")
                .or_else(|| env::var_os("LOCALAPPDATA"))
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."))
                        .join(".local/share")
                })
                .join("qql")
        })
}
