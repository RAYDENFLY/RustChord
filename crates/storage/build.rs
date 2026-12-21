use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "gnu" {
        return;
    }

    let dll_path = Path::new(r"C:\Windows\System32\winsqlite3.dll");
    if !dll_path.exists() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let def_path = out_dir.join("winsqlite3.def");
    let lib_path = out_dir.join("libwinsqlite3.a");

    if !lib_path.exists() {
        let bytes = fs::read(dll_path).expect("read winsqlite3.dll");
        let exports = parse_pe64_exports(&bytes);
        let mut def = String::from("LIBRARY winsqlite3.dll\nEXPORTS\n");
        for sym in exports {
            def.push_str(&format!("    {sym}\n"));
        }
        fs::write(&def_path, def).expect("write winsqlite3.def");

        let status = Command::new("dlltool")
            .args([
                "-d",
                def_path.to_str().unwrap(),
                "-l",
                lib_path.to_str().unwrap(),
            ])
            .status()
            .expect("run dlltool");
        assert!(
            status.success(),
            "dlltool failed generating libwinsqlite3.a"
        );
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn parse_pe64_exports(b: &[u8]) -> Vec<String> {
    let pe_off = read_u32(b, 0x3C) as usize;
    let num_sections = read_u16(b, pe_off + 6) as usize;
    let opt_size = read_u16(b, pe_off + 20) as usize;
    let opt_off = pe_off + 24;
    let export_rva = read_u32(b, opt_off + 112); // PE32+ DataDirectory[0]
    let sec_off = opt_off + opt_size;

    let rva_to_off = |rva: u32| -> Option<usize> {
        for i in 0..num_sections {
            let s = sec_off + i * 40;
            let v_size = read_u32(b, s + 8);
            let v_addr = read_u32(b, s + 12);
            let raw_ptr = read_u32(b, s + 20);
            if rva >= v_addr && rva < v_addr + v_size.max(read_u32(b, s + 16)) {
                return Some((raw_ptr + (rva - v_addr)) as usize);
            }
        }
        None
    };

    let exp_off = rva_to_off(export_rva).expect("export table");
    let num_names = read_u32(b, exp_off + 24) as usize;
    let names_rva = read_u32(b, exp_off + 32);
    let names_off = rva_to_off(names_rva).expect("names table");

    let mut out = Vec::with_capacity(num_names);
    for i in 0..num_names {
        let name_rva = read_u32(b, names_off + i * 4);
        if let Some(mut p) = rva_to_off(name_rva) {
            let start = p;
            while p < b.len() && b[p] != 0 {
                p += 1;
            }
            if let Ok(s) = std::str::from_utf8(&b[start..p]) {
                out.push(s.to_string());
            }
        }
    }
    out
}
