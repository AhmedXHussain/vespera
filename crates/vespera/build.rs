use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.ancestors().nth(2).unwrap().to_path_buf();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".into());
    let mut parts = version
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u16>().unwrap_or(0));
    let a = parts.next().unwrap_or(1);
    let b = parts.next().unwrap_or(0);
    let c = parts.next().unwrap_or(0);
    let csv = format!("{a},{b},{c},0");
    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default();
    let author = std::env::var("VESPERA_AUTHOR").unwrap_or_else(|_| "Vespera Contributors".into());
    let copyright = std::env::var("VESPERA_COPYRIGHT")
        .unwrap_or_else(|_| "Copyright (c) 2026 Vespera Contributors (GPL-3.0-only)".into());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon_main = root.join("assets/vespera.ico");
    let icon_files = root.join("assets/vespera-files.ico");
    let manifest_file = root.join("assets/app.manifest");
    let rc = out.join("version.rc");
    let text = format!(
        "#pragma code_page(65001)\r\n#include <windows.h>\r\n\
         1 ICON \"{}\"\r\n\
         2 ICON \"{}\"\r\n\
         1 24 \"{}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {csv}\r\n\
         PRODUCTVERSION {csv}\r\n\
         FILEOS VOS_NT_WINDOWS32\r\n\
         FILETYPE VFT_APP\r\n\
         BEGIN\r\n\
          BLOCK \"StringFileInfo\"\r\n\
          BEGIN\r\n\
           BLOCK \"040904B0\"\r\n\
           BEGIN\r\n\
            VALUE \"FileDescription\", \"Vespera Desktop Suite\\0\"\r\n\
            VALUE \"ProductName\", \"Vespera\\0\"\r\n\
            VALUE \"ProductVersion\", \"{version}\\0\"\r\n\
            VALUE \"FileVersion\", \"{version}\\0\"\r\n\
            VALUE \"CompanyName\", \"{author}\\0\"\r\n\
            VALUE \"LegalCopyright\", \"{copyright}\\0\"\r\n\
            VALUE \"BuildCommit\", \"{commit}\\0\"\r\n\
            VALUE \"ReleaseChannel\", \"release\\0\"\r\n\
            VALUE \"InternalName\", \"Vespera\\0\"\r\n\
            VALUE \"OriginalFilename\", \"Vespera.exe\\0\"\r\n\
           END\r\n\
          END\r\n\
          BLOCK \"VarFileInfo\"\r\n\
          BEGIN\r\n\
           VALUE \"Translation\", 0x409, 1200\r\n\
          END\r\n\
         END\r\n",
        icon_main.display().to_string().replace('\\', "\\\\"),
        icon_files.display().to_string().replace('\\', "\\\\"),
        manifest_file.display().to_string().replace('\\', "\\\\")
    );
    std::fs::write(&rc, text).unwrap();
    println!("cargo:rerun-if-changed={}", icon_main.display());
    println!("cargo:rerun-if-changed={}", icon_files.display());
    println!("cargo:rerun-if-changed={}", manifest_file.display());
    println!("cargo:rerun-if-env-changed=VESPERA_AUTHOR");
    println!("cargo:rerun-if-env-changed=VESPERA_COPYRIGHT");
    let _ = embed_resource::compile(&rc, embed_resource::NONE);
}
