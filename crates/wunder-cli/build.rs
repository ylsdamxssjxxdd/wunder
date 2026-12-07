use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    embed_windows_icon();
}

fn embed_windows_icon() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    println!("cargo:rerun-if-env-changed=WUNDER_WIN7_MINGW_BIN");
    println!("cargo:rerun-if-env-changed=WUNDER_WIN7_IA32_MINGW_BIN");
    println!("cargo:rerun-if-env-changed=WUNDER_WIN7_X64_MINGW_BIN");
    println!("cargo:rerun-if-env-changed=WUNDER_WINDOWS_MSVC_BIN");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let icon = manifest_dir
        .join("..")
        .join("..")
        .join("images")
        .join("eva01-head.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if !icon.is_file() {
        println!("cargo:warning=CLI icon not found; exe file icon not embedded");
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("cli-icon.rc");
    let obj_path = out_dir.join("cli-icon.o");
    let icon_path = icon.display().to_string().replace('\\', "/");
    let mut rc = format!("1 ICON \"{icon_path}\"\r\n");
    if target.contains("msvc") {
        let manifest_path = out_dir.join("cli.manifest");
        std::fs::write(&manifest_path, WINDOWS_10_MANIFEST).expect("write CLI manifest");
        rc.push_str(&format!(
            "1 24 \"{}\"\r\n",
            manifest_path.display().to_string().replace('\\', "/")
        ));
    }
    std::fs::write(&rc_path, rc).expect("write CLI icon resource script");

    if target.contains("msvc") {
        compile_msvc_resource(&rc_path, &obj_path, &target);
        println!("cargo:rustc-link-arg={}", obj_path.display());
        return;
    }

    let Some(windres) = find_windres(target.as_str()) else {
        println!("cargo:warning=windres not found; exe file icon not embedded");
        return;
    };
    let format = if target.contains("i686") {
        "pe-i386"
    } else {
        "pe-x86-64"
    };
    let status = Command::new(&windres)
        .arg("-F")
        .arg(format)
        .arg("-i")
        .arg(&rc_path)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("run windres");
    if !status.success() {
        println!("cargo:warning=windres failed; exe file icon not embedded");
        return;
    }
    println!("cargo:rustc-link-arg={}", obj_path.display());
}

fn compile_msvc_resource(rc_path: &Path, obj_path: &Path, target: &str) {
    let (rc_tool, cvtres_tool) = find_msvc_resource_tools().unwrap_or_else(|| {
        panic!(
            "no MSVC resource compiler found for {target}; run from a Visual Studio developer \
             shell or install LLVM (llvm-rc/llvm-cvtres), or set WUNDER_WINDOWS_MSVC_BIN"
        )
    });
    let res_path = obj_path.with_extension("res");
    // llvm-rc treats a leading "/" on Unix as an option prefix, so an absolute
    // .rc path would be rejected as an unknown flag; run it from the file's
    // directory with a bare filename instead.
    let rc_dir = rc_path.parent().unwrap_or_else(|| Path::new("."));
    let rc_file = rc_path.file_name().expect("resource script file name");
    let rc_status = Command::new(&rc_tool)
        .current_dir(rc_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(rc_file)
        .status()
        .unwrap_or_else(|error| panic!("run {}: {error}", rc_tool.display()));
    if !rc_status.success() {
        panic!("{} failed with {rc_status}", rc_tool.display());
    }
    let machine = if target.contains("x86_64") {
        "x64"
    } else if target.contains("i686") {
        "x86"
    } else if target.contains("aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let cvtres_status = Command::new(&cvtres_tool)
        .arg("/nologo")
        .arg(format!("/machine:{machine}"))
        .arg(format!("/out:{}", obj_path.display()))
        .arg(&res_path)
        .status()
        .unwrap_or_else(|error| panic!("run {}: {error}", cvtres_tool.display()));
    if !cvtres_status.success() {
        panic!("{} failed with {cvtres_status}", cvtres_tool.display());
    }
}

fn find_msvc_resource_tools() -> Option<(PathBuf, PathBuf)> {
    let mut candidates = Vec::new();
    if let Some(bin) = std::env::var_os("WUNDER_WINDOWS_MSVC_BIN") {
        let bin = Path::new(&bin);
        candidates.push((bin.join("rc.exe"), bin.join("cvtres.exe")));
    }
    for (rc, cvtres) in [
        ("rc.exe", "cvtres.exe"),
        ("llvm-rc", "llvm-cvtres"),
        ("llvm-rc.exe", "llvm-cvtres.exe"),
    ] {
        candidates.push((PathBuf::from(rc), PathBuf::from(cvtres)));
    }
    candidates
        .into_iter()
        .find(|(rc, cvtres)| tool_spawns(rc) && tool_spawns(cvtres))
}

fn tool_spawns(tool: &Path) -> bool {
    Command::new(tool).arg("--version").output().is_ok()
}

/// Windows 10+ long-path and segment-heap awareness for the console binary.
const WINDOWS_10_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="wunder.cli" version="1.0.0.0"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;

fn find_windres(target: &str) -> Option<PathBuf> {
    let (arch_override, prefix) = if target.contains("i686") {
        ("WUNDER_WIN7_IA32_MINGW_BIN", "i686-w64-mingw32")
    } else {
        ("WUNDER_WIN7_X64_MINGW_BIN", "x86_64-w64-mingw32")
    };
    // 开发机上的 MinGW 直接叫 windres(.exe)，离线交叉的 portable 包只暴露三元组前缀名。
    let names = [
        format!("{prefix}-windres.exe"),
        format!("{prefix}-windres"),
        "windres.exe".to_string(),
        "windres".to_string(),
    ];
    let mut candidates = Vec::new();
    for variable in [arch_override, "WUNDER_WIN7_MINGW_BIN"] {
        if let Some(bin) = std::env::var_os(variable) {
            let bin = Path::new(&bin);
            candidates.extend(names.iter().map(|name| bin.join(name)));
        }
    }
    candidates.extend(names.iter().map(PathBuf::from));

    candidates.into_iter().find(|candidate| {
        Command::new(candidate)
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    })
}
