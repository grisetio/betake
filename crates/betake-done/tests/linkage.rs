#[cfg(test)]
mod linkage_suite {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const STORE_LOADER: &str =
        "/nix/store/f8q4w2hbjvwy7qqwpnvbf5f4qwyww6cp-glibc-2.42-67/lib/ld-linux-aarch64.so.1";
    const ALLOWED_LINUX: [&str; 4] = [
        "libc.so.6",
        "libm.so.6",
        "libgcc_s.so.1",
        "ld-linux-aarch64.so.1",
    ];
    const FAKE_TOOL: &str = "#!/bin/sh
for binary; do :; done
case \"$*\" in
*--program-headers*) cat \"$binary.headers\" ;;
*--dynamic*) cat \"$binary.dynamic\" ;;
*) cat \"$binary.otool\" ;;
esac
";

    static SCRATCHES: AtomicUsize = AtomicUsize::new(0);

    fn dynamic_section(libraries: &[&str]) -> String {
        let mut lines = vec![
            String::new(),
            format!(
                "Dynamic section at offset 0x5a3d88 contains {} entries:",
                libraries.len() + 2
            ),
            "  Tag        Type                         Name/Value".to_owned(),
        ];
        lines.extend(libraries.iter().map(|library| {
            format!(" 0x0000000000000001 (NEEDED)             Shared library: [{library}]")
        }));
        lines.extend([
            " 0x000000000000000c (INIT)               0x5e040".to_owned(),
            " 0x0000000000000000 (NULL)               0x0".to_owned(),
            String::new(),
        ]);
        lines.join("\n")
    }

    fn program_headers(interpreter: Option<&str>) -> String {
        let mut lines = vec![
        String::new(),
        "Elf file type is DYN (Position-Independent Executable file)".to_owned(),
        "Entry point 0x5e100".to_owned(),
        "There are 10 program headers, starting at offset 64".to_owned(),
        String::new(),
        "Program Headers:".to_owned(),
        "  Type           Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align".to_owned(),
        "  PHDR           0x000040 0x0000000000000040 0x0000000000000040 0x000230 0x000230 R   0x8".to_owned(),
    ];
        if let Some(interpreter) = interpreter {
            lines.extend([
            "  INTERP         0x000270 0x0000000000000270 0x0000000000000270 0x000051 0x000051 R   0x1".to_owned(),
            format!("      [Requesting program interpreter: {interpreter}]"),
        ]);
        }
        lines.extend([
        "  LOAD           0x000000 0x0000000000000000 0x0000000000000000 0x05d2c8 0x05d2c8 R   0x10000".to_owned(),
        String::new(),
    ]);
        lines.join("\n")
    }

    fn load_commands(libraries: &[&str]) -> String {
        let mut lines =
            vec!["/nix/store/0000000000000000000000000000000-betake-0.1.0/bin/betake:".to_owned()];
        lines.extend(libraries.iter().map(|library| {
            format!("\t{library} (compatibility version 1.0.0, current version 1351.0.0)")
        }));
        lines.push(String::new());
        lines.join("\n")
    }

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let number = SCRATCHES.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "betake-done-linkage-{}-{number}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let tool = root.join("fake-tool");
            fs::write(&tool, FAKE_TOOL).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(root.join("betake"), b"").unwrap();
            Self { root }
        }

        fn binary(&self) -> String {
            self.root.join("betake").display().to_string()
        }

        fn write(&self, suffix: &str, content: &str) {
            fs::write(format!("{}.{suffix}", self.binary()), content).unwrap();
        }

        fn elf(&self, libraries: &[&str], interpreter: Option<&str>) {
            self.write("dynamic", &dynamic_section(libraries));
            self.write("headers", &program_headers(interpreter));
        }

        fn macho(&self, libraries: &[&str]) {
            self.write("otool", &load_commands(libraries));
        }

        fn check(&self, arguments: &[&str], allowed: &[&str]) -> (i32, String) {
            let listing = self.root.join("allowed-libraries");
            fs::write(
                &listing,
                allowed
                    .iter()
                    .map(|entry| format!("{entry}\n"))
                    .collect::<String>(),
            )
            .unwrap();
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../nix/check-linkage");
            let tool = self.root.join("fake-tool");
            let output = Command::new("bash")
                .arg(script)
                .arg(arguments[0])
                .arg(&listing)
                .args(&arguments[1..])
                .env("READELF", &tool)
                .env("OTOOL", &tool)
                .output()
                .unwrap();
            (
                output.status.code().unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            )
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn an_elf_binary_within_the_list_and_on_the_approved_loader_passes() {
        let scratch = Scratch::new();
        scratch.elf(&ALLOWED_LINUX, Some(STORE_LOADER));
        assert_eq!(
            (0, String::new()),
            scratch.check(&["elf", STORE_LOADER, &scratch.binary()], &ALLOWED_LINUX)
        );
    }

    #[test]
    fn an_elf_binary_that_needs_another_library_names_it() {
        let scratch = Scratch::new();
        scratch.elf(&["libc.so.6", "libssl.so.3"], Some(STORE_LOADER));
        assert_eq!(
            (
                1,
                "betake links libssl.so.3, which nix/dynamic-libraries.nix does not allow\n"
                    .to_owned()
            ),
            scratch.check(&["elf", STORE_LOADER, &scratch.binary()], &ALLOWED_LINUX)
        );
    }

    #[test]
    fn a_program_interpreter_other_than_the_approved_loader_is_refused() {
        let scratch = Scratch::new();
        scratch.elf(&["libc.so.6"], Some("/lib/ld-linux-aarch64.so.1"));
        assert_eq!(
            (
                1,
                format!(
                    "betake has the program interpreter /lib/ld-linux-aarch64.so.1, and the approved loader is {STORE_LOADER}\n"
                )
            ),
            scratch.check(&["elf", STORE_LOADER, &scratch.binary()], &ALLOWED_LINUX)
        );
    }

    #[test]
    fn a_dynamic_binary_without_a_program_interpreter_is_refused() {
        let scratch = Scratch::new();
        scratch.elf(&["libc.so.6"], None);
        assert_eq!(
            (
                1,
                format!(
                    "betake has the program interpreter none, and the approved loader is {STORE_LOADER}\n"
                )
            ),
            scratch.check(&["elf", STORE_LOADER, &scratch.binary()], &ALLOWED_LINUX)
        );
    }

    #[test]
    fn a_static_binary_without_a_program_interpreter_passes() {
        let scratch = Scratch::new();
        scratch.elf(&[], None);
        assert_eq!(
            (0, String::new()),
            scratch.check(&["elf", "", &scratch.binary()], &[])
        );
    }

    #[test]
    fn a_static_binary_with_a_program_interpreter_is_refused() {
        let scratch = Scratch::new();
        scratch.elf(&[], Some(STORE_LOADER));
        assert_eq!(
            (
                1,
                format!(
                    "betake has the program interpreter {STORE_LOADER}, and a static binary must have none\n"
                )
            ),
            scratch.check(&["elf", "", &scratch.binary()], &[])
        );
    }

    #[test]
    fn a_macho_library_path_with_spaces_is_compared_whole() {
        let scratch = Scratch::new();
        scratch.macho(&["/usr/lib/libSystem.B.dylib", "@rpath/Other Library.dylib"]);
        assert_eq!(
            (0, String::new()),
            scratch.check(
                &["macho", &scratch.binary()],
                &["/usr/lib/libSystem.B.dylib", "@rpath/Other Library.dylib"]
            )
        );
        assert_eq!(
        (
            1,
            "betake links @rpath/Other Library.dylib, which nix/dynamic-libraries.nix does not allow\n".to_owned()
        ),
        scratch.check(
            &["macho", &scratch.binary()],
            &["/usr/lib/libSystem.B.dylib", "@rpath/Other", "Library.dylib"]
        )
    );
    }

    #[test]
    fn a_macho_library_path_with_a_leading_space_is_not_trimmed() {
        let scratch = Scratch::new();
        scratch.macho(&[" /usr/lib/libSystem.B.dylib"]);
        assert_eq!(
        (
            1,
            "betake links  /usr/lib/libSystem.B.dylib, which nix/dynamic-libraries.nix does not allow\n".to_owned()
        ),
        scratch.check(&["macho", &scratch.binary()], &["/usr/lib/libSystem.B.dylib"])
    );
    }
}
