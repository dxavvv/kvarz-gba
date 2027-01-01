//! On Windows adds an icon, a description and a manifest to the .exe file. Does nothing on other systems.

/// `consoleAllocationPolicy = detached` (Windows 11 24H2+): after a double click the system does not create
/// a console window at all, while a start from a terminal still uses it. Older versions of Windows ignore
/// this field; there `console.rs` closes the console.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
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
      <consoleAllocationPolicy xmlns="http://schemas.microsoft.com/SMI/2024/WindowsSettings">detached</consoleAllocationPolicy>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/kvarz.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resources = winresource::WindowsResource::new();
    resources
        .set_icon("assets/kvarz.ico")
        .set_manifest(MANIFEST)
        .set("ProductName", "Kvarz")
        .set("FileDescription", "Kvarz - Game Boy Advance emulator")
        .set("LegalCopyright", "Copyright (C) 2026 dxavvv, GPL-3.0-only");
    if let Err(e) = resources.compile() {
        println!("cargo:warning=could not embed the Windows resources: {e}");
    }
}
