fn main() {
    // The Mac's sign-in sheet, dictation, page navigation, permission and close guards are small
    // Objective-C files with a plain C interface (src/mac/*.m).
    // They need Apple's SDK, so they build on a Mac only; elsewhere (checking
    // the Mac code from Linux) they're left out and the app wouldn't link.
    let for_mac = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if for_mac && !cfg!(target_os = "macos") {
        println!("cargo:warning=Not building the Mac-only Objective-C parts: they need a Mac.");
    } else if for_mac {
        let mut build = cc::Build::new();
        build
            .file("src/mac/web_auth.m")
            .file("src/mac/dictation.m")
            .file("src/mac/navigation_guard.m")
            .file("src/mac/permission_guard.m")
            .file("src/mac/close_guard.m")
            .flag("-fobjc-arc")
            .flag("-fmodules");
        build.compile("mobius_mac");
        // `@available` calls __isPlatformVersionAtLeast from clang's runtime
        // library, which rustc's link (-nodefaultlibs) leaves out.
        let output = build
            .get_compiler()
            .to_command()
            .arg("--print-runtime-dir")
            .output()
            .expect("failed to ask clang for its runtime directory");
        let runtime_dir = String::from_utf8(output.stdout).expect("clang printed a non-UTF-8 path");
        println!("cargo:rustc-link-search=native={}", runtime_dir.trim());
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
        for framework in ["AppKit", "AuthenticationServices", "AVFoundation", "Speech", "WebKit"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rerun-if-changed=src/mac");
    }

    // The Mac and Linux builds ship Lima from here (scripts/fetch-lima.sh, which
    // Tauri runs before a build). Checking or testing with cargo alone does
    // without it, but not without the folder.
    std::fs::create_dir_all("resources/lima").expect("failed to make resources/lima");

    // The app's own commands, so each can be allowed only where it belongs:
    // the start screen gets the launcher's, the open workspace only its own.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
        "launcher_state",
        "launcher_sign_in",
        "launcher_cancel_sign_in",
        "launcher_open",
        "launcher_refresh",
        "launcher_sign_out",
        "launcher_open_website",
        "launcher_create_local",
        "launcher_resize_local",
        "launcher_local",
        "launcher_wsl",
        "launcher_linux_setup",
        "native_sign_out",
        "native_show_workspace_list",
        "native_start_dictation",
        "native_stop_dictation",
    ])))
    .expect("failed to run tauri-build");
}
