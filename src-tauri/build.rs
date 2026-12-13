fn main() {
    // Tauri's build step generates the capability/ACL manifests and the Windows
    // resources for the desktop shell. The headless `ajelix-run` build links
    // none of that, and `tauri-build` is not even an enabled dependency there
    // (see the `desktop` feature), so calling it unconditionally made the
    // console binary impossible to build at all.
    #[cfg(feature = "desktop")]
    tauri_build::build();
}
