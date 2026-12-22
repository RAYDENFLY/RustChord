fn main() {
    #[cfg(target_os = "windows")]
    {
        // Ensure windres/gcc/cc1 from the active GNU toolchain bin dir take precedence over
        // any conflicting DLLs earlier in PATH.
        if cfg!(target_env = "gnu")
            && let Some(path_var) = std::env::var_os("PATH")
        {
            let paths: Vec<std::path::PathBuf> = std::env::split_paths(&path_var).collect();
            if let Some(windres_dir) = paths
                .iter()
                .find(|dir| dir.join("windres.exe").is_file())
                .cloned()
            {
                let mut new_paths = Vec::with_capacity(paths.len() + 1);
                new_paths.push(windres_dir);
                new_paths.extend(paths);
                if let Ok(joined) = std::env::join_paths(new_paths) {
                    // SAFETY: build.rs is single-threaded before spawning winres.
                    unsafe { std::env::set_var("PATH", joined) };
                }
            }
        }
        println!("cargo:rerun-if-changed=../../assets/icons/rustcord.ico");
        let mut res = winres::WindowsResource::new();
        res.set_icon("../../assets/icons/rustcord.ico");
        res.set("ProductName", "RustCord");
        res.set(
            "FileDescription",
            "RustCord - Native Rust Desktop Music Player",
        );
        res.set(
            "LegalCopyright",
            "Copyright (C) 2026 RustCord Contributors (GPL-3.0)",
        );
        res.set("OriginalFilename", "rustcord.exe");
        res.compile().expect("Failed to compile Windows resources");

        // On GNU targets, winres packs resource.o into libresource.a which ld can
        // drop because no Rust symbol references it. Link resource.o directly into
        // the rustcord binary so the icon and VERSIONINFO are always embedded.
        if cfg!(target_env = "gnu")
            && let Ok(out_dir) = std::env::var("OUT_DIR")
        {
            let res_obj = std::path::PathBuf::from(out_dir).join("resource.o");
            if res_obj.is_file() {
                println!("cargo:rustc-link-arg-bin=rustcord={}", res_obj.display());
            }
        }
    }
}
