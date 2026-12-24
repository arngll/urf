// SPDX-License-Identifier: ISC

use std::path::Path;

use tempfile::TempDir;
use testkit::process::env_path;

use interop::packetd::{ChildGuard, spawn, write_file};

pub struct Direwolf {
    child: ChildGuard,
    _root: TempDir,
}

impl Direwolf {
    pub fn start(dir: &Path, config: &str) -> Self {
        let root = tempfile::Builder::new().prefix("direwolf-").tempdir_in("/tmp").unwrap();
        let config = write_file(root.path(), "direwolf.conf", config);
        let child = spawn(
            &env_path("DIREWOLF_BIN"),
            &["-c", config.to_str().unwrap(), "-t", "0", "-d", "c"],
            &dir.join("direwolf.log"),
        );
        Self { child, _root: root }
    }

    pub fn printed(&self) -> String {
        self.child.output_so_far()
    }

    pub fn log(&self) -> String {
        logged(&self.child)
    }
}

pub fn logged(child: &ChildGuard) -> String {
    format!("{}.log:\n{}", child.name(), child.tail())
}
