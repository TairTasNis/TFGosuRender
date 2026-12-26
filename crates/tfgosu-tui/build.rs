use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(lazer_index)");
    println!("cargo:rerun-if-changed=lazer");
    println!("cargo:rerun-if-env-changed=TFG_LAZER_CLIENT");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let client = env::var_os("TFG_LAZER_CLIENT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("osulazer/current")
        });
    if !client.join("Realm.dll").is_file() {
        println!("cargo:warning=osu!lazer not installed, building without Realm support");
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let build = Command::new("dotnet")
        .args([
            "build",
            "lazer/LazerIndex.csproj",
            "--configuration",
            "Release",
            "--output",
        ])
        .arg(&out)
        .arg(format!(
            "-p:BaseIntermediateOutputPath={}/obj/",
            out.display()
        ))
        .arg(format!("-p:LazerClient={}", client.display()))
        .output();
    match build {
        Ok(output) if output.status.success() => println!("cargo:rustc-cfg=lazer_index"),
        Ok(output) => panic!("LazerIndex: {}", String::from_utf8_lossy(&output.stdout)),
        Err(e) => println!("cargo:warning=Could not build optional lazer reader: {e}"),
    }
}
