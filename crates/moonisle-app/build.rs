use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(rd) = fs::read_dir(kits) {
        let mut candidates: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        candidates.sort();
        if let Some(last) = candidates.pop() {
            return Some(last);
        }
    }
    None
}

fn find_windres_exe() -> Option<PathBuf> {
    if Command::new("windres.exe").arg("--version").output().is_ok() {
        return Some(PathBuf::from("windres.exe"));
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=../../assets/macdesk.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let ico_path = manifest_dir.join("..").join("..").join("assets").join("macdesk.ico");
    if !ico_path.exists() {
        println!(
            "cargo:warning=moonisle: icon not found at {}, exe will be built without icon/version resource",
            ico_path.display()
        );
        return;
    }

    let rc_exe = find_rc_exe();
    let windres_exe = if rc_exe.is_none() {
        find_windres_exe()
    } else {
        None
    };
    if rc_exe.is_none() && windres_exe.is_none() {
        println!(
            "cargo:warning=moonisle: neither rc.exe nor windres.exe found, exe will be built without icon/version resource"
        );
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let local_ico = out_dir.join("macdesk.ico");
    let rc_file = out_dir.join("macdesk_icon.rc");
    let res_file = out_dir.join("macdesk_icon.res");
    let obj_file = out_dir.join("macdesk_icon.o");

    if fs::copy(&ico_path, &local_ico).is_err() {
        return;
    }

    let ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.3.0".into());
    let nums: Vec<u16> = ver
        .split('.')
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    let (v0, v1, v2) = (
        nums.first().copied().unwrap_or(1),
        nums.get(1).copied().unwrap_or(3),
        nums.get(2).copied().unwrap_or(0),
    );

    let rc_src = format!(
        r#"1 ICON "macdesk.ico"
1 VERSIONINFO
FILEVERSION {v0},{v1},{v2},0
PRODUCTVERSION {v0},{v1},{v2},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "ProductName", "MoonIsle"
      VALUE "FileDescription", "MoonIsle Native Dynamic Island"
      VALUE "FileVersion", "{ver}"
      VALUE "ProductVersion", "{ver}"
      VALUE "CompanyName", "MoonIsle"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );

    if fs::write(&rc_file, rc_src).is_err() {
        return;
    }
    if let Some(rc) = rc_exe {
        let status = Command::new(rc)
            .current_dir(&out_dir)
            .arg("/nologo")
            .arg("/fo")
            .arg("macdesk_icon.res")
            .arg("macdesk_icon.rc")
            .status();

        if status.is_ok_and(|s| s.success()) && res_file.exists() {
            println!("cargo:rustc-link-arg-bin=moonisle={}", res_file.display());
        }
    } else if let Some(windres) = windres_exe {
        let status = Command::new(windres)
            .current_dir(&out_dir)
            .args(["-O", "coff", "-F", "pe-x86-64", "-i", "macdesk_icon.rc", "-o", "macdesk_icon.o"])
            .status();

        if status.is_ok_and(|s| s.success()) && obj_file.exists() {
            println!("cargo:rustc-link-arg-bin=moonisle={}", obj_file.display());
        } else {
            println!("cargo:warning=moonisle: windres failed to compile icon resource");
        }
    }
}
