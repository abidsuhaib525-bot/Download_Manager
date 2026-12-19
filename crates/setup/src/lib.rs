//! MyDLM installer/uninstaller core: layout, install, sign hooks, parity, VM harness.

pub mod extid;
pub mod install;
pub mod layout;
pub mod parity;
pub mod shortcuts;
pub mod sign;
pub mod vm;

pub use install::{
    install, install_with, uninstall, uninstall_with, InstallOptions, InstallReport,
    RegistryRoots, UninstallReport,
};
pub use layout::{expected_files, InstallSource, APP_EXE, ENGINE_EXE, HOST_EXE, SETUP_EXE, VERSION};
pub use parity::{parity_report, ParityItem, ParityReport, ParityStatus};
pub use sign::{sign_args, verify_args, SignKind};
