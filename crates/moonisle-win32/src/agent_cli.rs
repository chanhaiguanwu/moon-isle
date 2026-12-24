use anyhow::{anyhow, Result};
use moonisle_core::config::{AgentCliConfig, AgentCliItem};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};

const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

struct KnownAgentSpec {
    id: &'static str,
    name: &'static str,
    stem: &'static str,
    accent: &'static str,
}

const KNOWN_AGENTS: &[KnownAgentSpec] = &[
    KnownAgentSpec {
        id: "opencode",
        name: "OpenCode",
        stem: "opencode",
        accent: "#30D158",
    },
    KnownAgentSpec {
        id: "codex",
        name: "Codex",
        stem: "codex",
        accent: "#5AA9FF",
    },
    KnownAgentSpec {
        id: "claude",
        name: "Claude Code",
        stem: "claude",
        accent: "#FF9F0A",
    },
    KnownAgentSpec {
        id: "gemini",
        name: "Gemini CLI",
        stem: "gemini",
        accent: "#BF5AF2",
    },
    KnownAgentSpec {
        id: "aider",
        name: "Aider",
        stem: "aider",
        accent: "#FF375F",
    },
];

#[derive(Debug, Clone, Default)]
pub struct DetectedTerminals {
    pub wt: Option<PathBuf>,
    pub pwsh: Option<PathBuf>,
    pub powershell: Option<PathBuf>,
}

fn extra_probe_dirs(stem: &str) -> Vec<PathBuf> {
    let mut dirs_out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        dirs_out.push(home.join("scoop").join("shims"));
        dirs_out.push(home.join(".local").join("bin"));
        dirs_out.push(home.join(".cargo").join("bin"));
        dirs_out.push(home.join("go").join("bin"));
        if stem == "opencode" {
            dirs_out.push(home.join(".opencode").join("bin"));
        } else if stem == "claude" {
            dirs_out.push(home.join(".claude").join("local"));
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs_out.push(PathBuf::from(appdata).join("npm"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let lp = PathBuf::from(local);
        dirs_out.push(lp.join("Microsoft").join("WinGet").join("Links"));
        dirs_out.push(lp.join("Microsoft").join("WindowsApps"));
        dirs_out.push(lp.join("Programs").join(stem));
    }
    dirs_out
}

fn find_executable(stem: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    let exts = ["exe", "cmd", "bat", "ps1"];
    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for d in extra_dirs {
        if !search_dirs.iter().any(|x| x == d) {
            search_dirs.push(d.clone());
        }
    }
    for ext in exts {
        for dir in &search_dirs {
            let cand = dir.join(format!("{stem}.{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn detect_terminals() -> DetectedTerminals {
    let extra = extra_probe_dirs("wt");
    let wt = find_executable("wt", &extra);
    let pwsh = find_executable(
        "pwsh",
        &[PathBuf::from(r"C:\Program Files\PowerShell\7")],
    );
    let powershell = find_executable(
        "powershell",
        &[PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0")],
    );
    DetectedTerminals {
        wt,
        pwsh,
        powershell,
    }
}

pub fn scan_agent_clis(existing: &[AgentCliItem]) -> Vec<AgentCliItem> {
    let mut out: Vec<AgentCliItem> = Vec::new();
    for spec in KNOWN_AGENTS {
        let extra = extra_probe_dirs(spec.stem);
        let found = find_executable(spec.stem, &extra);
        let prev = existing.iter().find(|i| i.id == spec.id);
        let (command, detected) = if let Some(path) = found {
            (path.to_string_lossy().into_owned(), true)
        } else if let Some(p) = prev {
            let ok = !p.command.is_empty() && Path::new(&p.command).is_file();
            (p.command.clone(), ok)
        } else {
            (String::new(), false)
        };
        out.push(AgentCliItem {
            id: spec.id.into(),
            name: prev
                .map(|p| if p.name.is_empty() { spec.name.into() } else { p.name.clone() })
                .unwrap_or_else(|| spec.name.into()),
            command,
            args: prev.map(|p| p.args.clone()).unwrap_or_default(),
            workdir: prev.map(|p| p.workdir.clone()).unwrap_or_default(),
            enabled: prev.map(|p| p.enabled).unwrap_or(detected),
            detected,
            accent: prev
                .map(|p| if p.accent.is_empty() { spec.accent.into() } else { p.accent.clone() })
                .unwrap_or_else(|| spec.accent.into()),
        });
    }
    // Preserve any user-defined custom CLI entries
    for item in existing {
        if !KNOWN_AGENTS.iter().any(|s| s.id == item.id) {
            let mut copy = item.clone();
            copy.detected = !copy.command.is_empty() && Path::new(&copy.command).is_file();
            out.push(copy);
        }
    }
    out
}

fn split_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quote = !in_quote,
            c if c.is_whitespace() && !in_quote => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

pub fn build_launch_command(
    item: &AgentCliItem,
    terminal_pref: &str,
    default_workdir: &str,
    keep_open: bool,
    terms: &DetectedTerminals,
) -> (String, Vec<String>, PathBuf) {
    let workdir = [item.workdir.as_str(), default_workdir]
        .into_iter()
        .find(|s| !s.trim().is_empty() && Path::new(s.trim()).is_dir())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));

    let cmd_str = item.command.trim();
    let ext = Path::new(cmd_str)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let extra_args = split_args(&item.args);
    let shell_exe = terms
        .pwsh
        .as_ref()
        .or(terms.powershell.as_ref())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "powershell.exe".into());

    let use_wt = matches!(terminal_pref, "auto" | "wt") && terms.wt.is_some();
    if use_wt {
        let wt_exe = terms.wt.as_ref().unwrap().to_string_lossy().into_owned();
        let mut args = vec![
            "-d".into(),
            workdir.to_string_lossy().into_owned(),
            "--title".into(),
            item.name.clone(),
        ];
        match ext.as_str() {
            "ps1" => {
                args.push(shell_exe);
                args.push("-NoLogo".into());
                if keep_open {
                    args.push("-NoExit".into());
                }
                args.push("-ExecutionPolicy".into());
                args.push("Bypass".into());
                args.push("-File".into());
                args.push(cmd_str.into());
                args.extend(extra_args);
            }
            "cmd" | "bat" => {
                args.push("cmd.exe".into());
                args.push(if keep_open { "/k".into() } else { "/c".into() });
                args.push(cmd_str.into());
                args.extend(extra_args);
            }
            _ => {
                if keep_open {
                    args.push(shell_exe);
                    args.push("-NoLogo".into());
                    args.push("-NoExit".into());
                    args.push("-Command".into());
                    let joined = if extra_args.is_empty() {
                        format!("& '{}'", cmd_str.replace('\'', "''"))
                    } else {
                        format!(
                            "& '{}' {}",
                            cmd_str.replace('\'', "''"),
                            extra_args.join(" ")
                        )
                    };
                    args.push(joined);
                } else {
                    args.push(cmd_str.into());
                    args.extend(extra_args);
                }
            }
        }
        return (wt_exe, args, workdir);
    }

    if terminal_pref == "pwsh" || ext == "ps1" {
        let mut args = vec!["-NoLogo".into()];
        if keep_open {
            args.push("-NoExit".into());
        }
        if ext == "ps1" {
            args.push("-ExecutionPolicy".into());
            args.push("Bypass".into());
            args.push("-File".into());
            args.push(cmd_str.into());
            args.extend(extra_args);
        } else {
            args.push("-Command".into());
            let joined = if extra_args.is_empty() {
                format!("& '{}'", cmd_str.replace('\'', "''"))
            } else {
                format!(
                    "& '{}' {}",
                    cmd_str.replace('\'', "''"),
                    extra_args.join(" ")
                )
            };
            args.push(joined);
        }
        return (shell_exe, args, workdir);
    }

    let mut args = vec![if keep_open { "/k".into() } else { "/c".into() }, cmd_str.into()];
    args.extend(extra_args);
    ("cmd.exe".into(), args, workdir)
}

pub fn launch_agent_cli(item: &AgentCliItem, cfg: &AgentCliConfig) -> Result<()> {
    if item.command.trim().is_empty() {
        return Err(anyhow!("未配置 {} 的启动路径，请先点击扫描", item.name));
    }
    let terms = detect_terminals();
    let (program, args, workdir) = build_launch_command(
        item,
        &cfg.terminal,
        &cfg.default_workdir,
        cfg.keep_open,
        &terms,
    );
    let mut cmd = Command::new(&program);
    cmd.args(&args).current_dir(&workdir);
    if !program.to_ascii_lowercase().ends_with("wt.exe") {
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| anyhow!("启动 {} 失败: {e}", item.name))
}

pub fn pick_folder_dialog(title: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        dialog.SetOptions(opts).ok()?;
        let wtitle = crate::util::to_wide(title);
        let _ = dialog.SetTitle(PCWSTR(wtitle.as_ptr()));
        dialog.Show(None).ok()?;
        let result = dialog.GetResult().ok()?;
        let ptr = result.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const _));
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_terms() -> DetectedTerminals {
        DetectedTerminals {
            wt: Some(PathBuf::from(r"C:\wt\wt.exe")),
            pwsh: Some(PathBuf::from(r"C:\pwsh\pwsh.exe")),
            powershell: Some(PathBuf::from(r"C:\ps\powershell.exe")),
        }
    }

    #[test]
    fn builds_wt_launch_command_for_exe_cmd_and_ps1() {
        let terms = fake_terms();
        let exe_item = AgentCliItem {
            id: "opencode".into(),
            name: "OpenCode".into(),
            command: r"C:\scoop\shims\opencode.exe".into(),
            args: "--model gpt-5".into(),
            ..Default::default()
        };
        let (prog, args, _) = build_launch_command(&exe_item, "auto", "", false, &terms);
        assert_eq!(prog, r"C:\wt\wt.exe");
        assert!(args.contains(&r"C:\scoop\shims\opencode.exe".to_string()));
        assert!(args.contains(&"--model".to_string()));

        let ps1_item = AgentCliItem {
            id: "claude".into(),
            name: "Claude Code".into(),
            command: r"C:\npm\claude.ps1".into(),
            ..Default::default()
        };
        let (prog, args, _) = build_launch_command(&ps1_item, "auto", "", true, &terms);
        assert_eq!(prog, r"C:\wt\wt.exe");
        assert!(args.contains(&"-File".to_string()));
        assert!(args.contains(&"-NoExit".to_string()));
        assert!(args.contains(&r"C:\npm\claude.ps1".to_string()));

        let cmd_item = AgentCliItem {
            id: "codex".into(),
            name: "Codex".into(),
            command: r"C:\npm\codex.cmd".into(),
            ..Default::default()
        };
        let (prog, args, _) = build_launch_command(&cmd_item, "wt", "", false, &terms);
        assert_eq!(prog, r"C:\wt\wt.exe");
        assert!(args.contains(&"cmd.exe".to_string()));
        assert!(args.contains(&"/c".to_string()));
    }

    #[test]
    fn builds_fallback_pwsh_command_without_wt() {
        let terms = DetectedTerminals {
            wt: None,
            pwsh: Some(PathBuf::from(r"C:\pwsh\pwsh.exe")),
            powershell: None,
        };
        let item = AgentCliItem {
            id: "codex".into(),
            name: "Codex".into(),
            command: r"C:\npm\codex.ps1".into(),
            ..Default::default()
        };
        let (prog, args, _) = build_launch_command(&item, "auto", "", false, &terms);
        assert_eq!(prog, r"C:\pwsh\pwsh.exe");
        assert!(args.contains(&"-ExecutionPolicy".to_string()));
        assert!(args.contains(&"Bypass".to_string()));
    }
}
