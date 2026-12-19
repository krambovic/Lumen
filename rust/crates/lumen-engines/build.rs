use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if !cfg!(windows) || std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let helper = "../../../windows/scripts/stage_lumen_cores.py";
    println!("cargo:rerun-if-changed={helper}");
    println!("cargo:rerun-if-env-changed=LUMEN_BUILD_VERSION");
    println!("cargo:rerun-if-env-changed=LUMEN_PYTHON");
    for path in [
        "xray.exe",
        "wintun.dll",
        "sing-box-extended/sing-box.exe",
        "sing-box-extended/libcronet.dll",
    ] {
        println!("cargo:rerun-if-changed=../../../windows/core/{path}");
    }
    let python = std::env::var_os("LUMEN_PYTHON").unwrap_or_else(|| "python".into());
    let result = Command::new(python)
        .args(["-I", helper])
        .output()
        .or_else(|_| Command::new("py").args(["-3", "-I", helper]).output());
    let Ok(output) = result else {
        println!("cargo:warning=Python unavailable, using original core executables");
        return;
    };
    if !output.status.success() {
        println!(
            "cargo:warning=Using original core executables: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return;
    }
    let profile = std::env::var("PROFILE").unwrap();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((name, hashes)) = line.split_once(' ') else {
            continue;
        };
        let (key, dll) = match name {
            "sing-box" => ("SINGBOX", "libcronet.dll"),
            "Xray" => ("XRAY", "wintun.dll"),
            _ => continue,
        };
        if hashes.split(',').count() == 3
            && hashes
                .split(',')
                .all(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            println!("cargo:rustc-env=LUMEN_{key}_WORKER={hashes}");
            for file in ["Lumen.exe", dll] {
                println!("cargo:rerun-if-changed=../../target/{profile}/lumen-cores/{name}/{file}");
            }
        } else {
            println!("cargo:warning=Using original core: {line}");
        }
    }
}
