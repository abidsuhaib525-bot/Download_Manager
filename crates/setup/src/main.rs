//! mydlm-setup: installer, uninstaller, parity checker and signing helper CLI.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mydlm_setup::install::{installed_complete, registrations_match, RegistryRoots};
use mydlm_setup::layout::{default_install_dir, InstallSource, SETUP_EXE};
use mydlm_setup::parity::parity_report;
use mydlm_setup::sign::{sign_args, verify_args, SignKind};
use mydlm_setup::vm::{harness_steps, steps_json};
use mydlm_setup::{
    install_with, uninstall, uninstall_with, InstallOptions, VERSION,
};

fn usage() -> &'static str {
    "mydlm-setup <command> [options]\n\
     \x20 install   [--source <dir>] [--install-dir <dir>] [--ext-id <id>]... [--allow-overwrite]\n\
     \x20 uninstall [--install-dir <dir>] [--keep-files]\n\
     \x20 verify    [--install-dir <dir>]\n\
     \x20 parity    [--install-dir <dir>] [--json]\n\
     \x20 sign-args --path <file> [--kind exe|dll|driver] [--pfx <file>] [--thumbprint <t>] [--timestamp <url>]\n\
     \x20 verify-args --path <file> [--kind exe|dll|driver]\n\
     \x20 harness   [--json]\n\
     \x20 version"
}

fn schedule_temp_delete(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let cmd = format!("ping -n 2 127.0.0.1 >nul & del /f /q \"{}\"", path.display());
        let _ = Command::new("cmd")
            .args(["/C", &cmd])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn parse_kind(s: &str) -> Result<SignKind, String> {
    match s.to_ascii_lowercase().as_str() {
        "exe" => Ok(SignKind::Exe),
        "dll" => Ok(SignKind::Dll),
        "driver" | "sys" => Ok(SignKind::Driver),
        other => Err(format!("bad --kind: {other}")),
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" || args[0] == "help" {
        println!("{}", usage());
        return Ok(ExitCode::SUCCESS);
    }
    let cmd = args[0].as_str();
    let mut source: Option<PathBuf> = None;
    let mut install_dir: Option<PathBuf> = None;
    let mut ext_ids: Vec<String> = Vec::new();
    let mut allow_overwrite = false;
    let mut keep_files = false;
    let mut json = false;
    let mut path: Option<PathBuf> = None;
    let mut kind = SignKind::Exe;
    let mut pfx: Option<PathBuf> = None;
    let mut thumbprint: Option<String> = None;
    let mut timestamp = "http://timestamp.digicert.com".to_string();
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        let take = |i: &mut usize, name: &str| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("missing value for {name}"))
        };
        match a {
            "--source" => source = Some(PathBuf::from(take(&mut i, a)?)),
            "--install-dir" | "--dest" => install_dir = Some(PathBuf::from(take(&mut i, a)?)),
            "--ext-id" => ext_ids.push(take(&mut i, a)?),
            "--allow-overwrite" => allow_overwrite = true,
            "--keep-files" => keep_files = true,
            "--json" => json = true,
            "--path" => path = Some(PathBuf::from(take(&mut i, a)?)),
            "--kind" => kind = parse_kind(&take(&mut i, a)?)?,
            "--pfx" => pfx = Some(PathBuf::from(take(&mut i, a)?)),
            "--thumbprint" => thumbprint = Some(take(&mut i, a)?),
            "--timestamp" => timestamp = take(&mut i, a)?,
            other => return Err(format!("unknown argument: {other}\n{}", usage())),
        }
        i += 1;
    }

    match cmd {
        "version" | "--version" | "-V" => {
            println!("mydlm-setup {VERSION}");
            Ok(ExitCode::SUCCESS)
        }
        "install" => {
            let src_root = source.unwrap_or_else(exe_dir);
            let dest = install_dir.unwrap_or_else(default_install_dir);
            let src = InstallSource::new(&src_root).with_extension_ids(ext_ids);
            let mut opts = InstallOptions::default();
            opts.allow_overwrite = allow_overwrite;
            let report = install_with(&src, &dest, &RegistryRoots::production(), &opts)
                .map_err(|e| e.to_string())?;
            println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        "uninstall" => {
            let dest = install_dir.unwrap_or_else(default_install_dir);
            // A running exe cannot delete itself on Windows; move it out of the
            // install dir first so the directory can be removed cleanly.
            let mut relocated_self: Option<PathBuf> = None;
            if !keep_files {
                if let Ok(cur) = std::env::current_exe() {
                    let same_dir = cur
                        .parent()
                        .and_then(|p| p.canonicalize().ok())
                        .zip(dest.canonicalize().ok())
                        .map(|(a, b)| a == b)
                        .unwrap_or(false);
                    if same_dir && cur.file_name().and_then(|n| n.to_str()) == Some(SETUP_EXE) {
                        let tmp = std::env::temp_dir().join(format!(
                            "mydlm-setup-uninstalling-{}.exe",
                            std::process::id()
                        ));
                        if std::fs::rename(&cur, &tmp).is_ok() {
                            relocated_self = Some(tmp);
                        }
                    }
                }
            }
            let report = if keep_files {
                uninstall_with(&dest, &RegistryRoots::production(), false)
            } else {
                uninstall(&dest)
            }
            .map_err(|e| e.to_string())?;
            if let Some(tmp) = relocated_self {
                schedule_temp_delete(&tmp);
            }
            println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        "verify" => {
            let dest = install_dir.unwrap_or_else(default_install_dir);
            let roots = RegistryRoots::production();
            let files = installed_complete(&dest);
            let regs = registrations_match(&dest, &roots);
            let ok = files && regs;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": ok,
                        "files": files,
                        "registrations": regs,
                        "installDir": dest.display().to_string(),
                    })
                );
            } else {
                println!(
                    "install_dir={} files={} registrations={} ok={}",
                    dest.display(), files, regs, ok
                );
            }
            Ok(if ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        "parity" => {
            let dest = install_dir.unwrap_or_else(default_install_dir);
            let report = parity_report(&dest, &RegistryRoots::production());
            if json {
                println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
            } else {
                println!("{}", report.to_markdown());
            }
            Ok(if report.passed { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        "sign-args" => {
            let Some(path) = path else {
                return Err("--path is required".into());
            };
            let args = sign_args(&path, kind, pfx.as_deref(), thumbprint.as_deref(), &timestamp);
            println!("{}", serde_json::to_string(&args).map_err(|e| e.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        "verify-args" => {
            let Some(path) = path else {
                return Err("--path is required".into());
            };
            let args = verify_args(&path, kind);
            println!("{}", serde_json::to_string(&args).map_err(|e| e.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
        "harness" => {
            if json {
                println!("{}", steps_json().map_err(|e| e.to_string())?);
            } else {
                for (n, step) in harness_steps().iter().enumerate() {
                    println!("{}. [{}] {}\n   do: {}\n   expect: {}", n + 1, step.id, step.title, step.action, step.expect);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown command: {other}\n{}", usage())),
    }
}

fn main() -> ExitCode {
    let _ = (Path::new(SETUP_EXE), SETUP_EXE);
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("mydlm-setup: {e}");
            ExitCode::from(2)
        }
    }
}
