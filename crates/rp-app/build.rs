use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/rankpeek.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    // The taskbar and Explorer also need an icon before the first window exists.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("rankpeek.rc");
    let resource = out.join("rankpeek.res");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.replace('.', ",");
    let rc = format!(
        r#"1 ICON "assets/rankpeek.ico"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "RankPeek\0"
            VALUE "ProductName", "RankPeek\0"
            VALUE "ProductVersion", "{version}\0"
            VALUE "FileVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    fs::write(&script, rc).unwrap();
    let status = Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg(&script)
        .status()
        .expect("Windows SDK rc.exe is required (run scripts/env.ps1 first)");
    assert!(status.success(), "compiling RankPeek icon failed");
    println!("cargo:rustc-link-arg-bin=rankpeek={}", resource.display());
}
