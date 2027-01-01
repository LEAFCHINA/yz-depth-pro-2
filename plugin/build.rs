#[cfg(windows)]
mod win_pipl {
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    // Effect constants -- must match plugin/src/lib.rs identically.
    const DISPLAY_NAME: &str = "YZ Depth pro2";
    const MATCH_NAME: &str = "YZ_DepthPro2";
    const CATEGORY: &str = "YZ Tools";
    const ENTRY_SYMBOL: &str = "EffectMain";

    const fn pack_ae_version(major: u32, minor: u32, bug: u32, stage: u32, build: u32) -> u32 {
        (major << 19) | (minor << 15) | (bug << 11) | (stage << 9) | build
    }

    // Version 0.1.3 Release build 1 packed as:
    // major (7b) << 19 | minor (4b) << 15 | bug (4b) << 11 | stage (2b, 3=Release) << 9 | build (9b)
    const EFFECT_VERSION: u32 = pack_ae_version(0, 1, 3, 3, 1);
    const SPEC_MAJOR: u16 = 13;
    const SPEC_MINOR: u16 = 29;

    // Must match GLOBAL_SETUP in src/lib.rs:
    // PF_OutFlag_I_DO_DIALOG (32) | PF_OutFlag_DISPLAY_ERROR_MESSAGE (256) | PF_OutFlag_DEEP_COLOR_AWARE (33554432)
    // NOTE: PF_OutFlag_SEND_DO_DIALOG (128) is intentionally OMITTED so the dialog never auto-opens on apply.
    const OUT_FLAGS: u32 = 0x0000_0020 | 0x0000_0100 | 0x0200_0000;
    // PF_OutFlag2_SUPPORTS_SMART_RENDER (1024) | PF_OutFlag2_FLOAT_COLOR_AWARE (4096)
    // PF_OutFlag2_SUPPORTS_THREADED_RENDERING (0x0800_0000) is intentionally UNSET (0).
    const OUT_FLAGS2: u32 = 0x0000_0400 | 0x0000_1000;

    fn push_rev4(out: &mut Vec<u8>, code: [u8; 4]) {
        out.extend_from_slice(&[code[3], code[2], code[1], code[0]]);
    }

    fn push_prop(out: &mut Vec<u8>, key: [u8; 4], data: &[u8]) {
        push_rev4(out, *b"8BIM");
        push_rev4(out, key);
        out.extend_from_slice(&0u32.to_le_bytes()); // id
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        let pad = (4 - (data.len() % 4)) % 4;
        out.resize(out.len() + pad, 0);
    }

    fn pascal(s: &str) -> Vec<u8> {
        assert!(s.len() <= 255);
        let mut v = Vec::with_capacity(1 + s.len());
        v.push(s.len() as u8);
        v.extend_from_slice(s.as_bytes());
        v
    }

    fn c_str(s: &str) -> Vec<u8> {
        let mut v = Vec::with_capacity(s.len() + 1);
        v.extend_from_slice(s.as_bytes());
        v.push(0);
        v
    }

    fn build_windows_pipl() -> Vec<u8> {
        assert!(MATCH_NAME.len() <= 31, "AE match name must be <= 31 bytes");
        let mut kind = Vec::with_capacity(4);
        push_rev4(&mut kind, *b"eFKT");

        let mut svr = Vec::with_capacity(4);
        svr.extend_from_slice(&SPEC_MAJOR.to_le_bytes());
        svr.extend_from_slice(&SPEC_MINOR.to_le_bytes());

        let props: [([u8; 4], Vec<u8>); 9] = [
            (*b"kind", kind),
            (*b"name", pascal(DISPLAY_NAME)),
            (*b"catg", pascal(CATEGORY)),
            (*b"8664", c_str(ENTRY_SYMBOL)),
            (*b"eMNA", pascal(MATCH_NAME)),
            (*b"eVER", EFFECT_VERSION.to_le_bytes().to_vec()),
            (*b"eSVR", svr),
            (*b"eGLO", OUT_FLAGS.to_le_bytes().to_vec()),
            (*b"eGL2", OUT_FLAGS2.to_le_bytes().to_vec()),
        ];

        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&[0u8, 0u8]); // 2 reserved bytes in Windows PiPL
        out.extend_from_slice(&0u32.to_le_bytes()); // PiPL version
        out.extend_from_slice(&(props.len() as u32).to_le_bytes());
        for (key, data) in props {
            push_prop(&mut out, key, &data);
        }
        out
    }

    pub fn emit() {
        if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
            return;
        }
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR set"));
        let pipl_path = out_dir.join("depth_pro_2.pipl");
        let rc_path = out_dir.join("depth_pro_2.rc");

        fs::write(&pipl_path, build_windows_pipl()).expect("write pipl binary");
        let pipl_rc = pipl_path.to_string_lossy().replace('\\', "/");
        let rc = format!(
            r#"16000 PiPL "{pipl_rc}"

1 VERSIONINFO
FILEVERSION 0,1,3,1
PRODUCTVERSION 0,1,3,1
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x2L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "YZ Tools"
            VALUE "FileDescription", "YZ Depth pro2 effect plug-in for BAE and compatible hosts"
            VALUE "FileVersion", "0.1.3.1"
            VALUE "InternalName", "YZDepthPro2"
            VALUE "LegalCopyright", "MIT License (plug-in code); Apple Research Model License (BYO weights)"
            VALUE "OriginalFilename", "YZDepthPro2.aex"
            VALUE "ProductName", "YZ Depth pro2"
            VALUE "ProductVersion", "0.1.3.1"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
        );
        fs::write(&rc_path, rc).expect("write rc file");
        embed_resource::compile_for_cdylib(&rc_path, embed_resource::NONE)
            .manifest_required()
            .expect("compile Windows PiPL resource");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    win_pipl::emit();
}
