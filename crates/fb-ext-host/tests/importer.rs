use std::path::Path;

use fb_ext_api::PluginManifest;
use fb_ext_host::{
    Host, HostConfig, HostError, MAX_IMPORT_BYTES, READ_FILE_BUFFER_TOO_SMALL, READ_FILE_DENIED,
    READ_FILE_ERROR,
};

fn manifest(permissions: &[&str], importers: bool) -> PluginManifest {
    let mut value = serde_json::json!({
        "id": "com.example.import",
        "name": "Import",
        "version": "0.1.0",
        "api_version": "0.1.0",
        "permissions": permissions,
        "entry": "plugin.wasm"
    });
    if importers {
        value["importers"] = serde_json::json!([{
            "id": "com.example.import.flac",
            "title": "FLAC",
            "extensions": ["flac"]
        }]);
    }
    serde_json::from_value(value).unwrap()
}

fn host() -> Host {
    Host::new(HostConfig::default()).unwrap()
}

fn echo_import_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"
        (module
          (memory (export "memory") 1)
          (func (export "fb_alloc") (param i32) (result i32) i32.const 1024)
          (func (export "fb_import") (param $ptr i32) (param $len i32) (result i64)
            (i64.or
              (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
              (i64.extend_i32_u (local.get $len)))))
    "#,
    )
    .unwrap()
}

#[test]
fn import_roundtrips_json_through_guest_memory() {
    let path = Path::new("/music/example.flac");
    let mut invocation = host()
        .load(&manifest(&["read_files"], true), &echo_import_wasm())
        .unwrap();

    let output = invocation.import(path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(parsed["path"], "/music/example.flac");
}

#[test]
fn import_requires_declaration_and_permission() {
    let path = Path::new("/music/example.flac");
    let mut invocation = host()
        .load(&manifest(&[], false), &echo_import_wasm())
        .unwrap();
    assert!(matches!(
        invocation.import(path),
        Err(HostError::ImporterNotDeclared)
    ));

    // The manifest layer rejects importers without read_files before loading.
    assert!(matches!(
        host().load(&manifest(&[], true), &echo_import_wasm()),
        Err(HostError::Manifest(_))
    ));
}

#[test]
fn import_rejects_oversized_and_out_of_bounds_output() {
    let oversized = wat::parse_str(format!(
        r#"
        (module
          (memory (export "memory") 1)
          (func (export "fb_alloc") (param i32) (result i32) i32.const 1024)
          (func (export "fb_import") (param i32 i32) (result i64)
            (i64.or
              (i64.shl (i64.extend_i32_u (i32.const 1024)) (i64.const 32))
              (i64.extend_i32_u (i32.const {})))))
    "#,
        MAX_IMPORT_BYTES + 1
    ))
    .unwrap();
    let mut invocation = host()
        .load(&manifest(&["read_files"], true), &oversized)
        .unwrap();
    assert!(matches!(
        invocation.import(Path::new("/music/example.flac")),
        Err(HostError::ImportTooLarge { .. })
    ));

    let out_of_bounds = wat::parse_str(
        r#"
        (module
          (memory (export "memory") 1)
          (func (export "fb_alloc") (param i32) (result i32) i32.const 1024)
          (func (export "fb_import") (param i32 i32) (result i64)
            (i64.or
              (i64.shl (i64.extend_i32_u (i32.const 65000)) (i64.const 32))
              (i64.extend_i32_u (i32.const 2000)))))
    "#,
    )
    .unwrap();
    let mut invocation = host()
        .load(&manifest(&["read_files"], true), &out_of_bounds)
        .unwrap();
    assert!(matches!(
        invocation.import(Path::new("/music/example.flac")),
        Err(HostError::InvalidGuestRange { .. })
    ));
}

/// Importer that reads `path` and returns the raw `host.read_file` code as JSON.
fn read_file_wat(path: &Path, cap: usize) -> Vec<u8> {
    let path = path.to_string_lossy();
    let escaped: String = path
        .as_bytes()
        .iter()
        .map(|byte| format!("\\{byte:02x}"))
        .collect();
    let len = path.len();
    wat::parse_str(format!(
        r#"
        (module
          (import "host" "read_file"
            (func $read (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "{escaped}")
          (global $code (mut i32) (i32.const 0))
          (func (export "fb_alloc") (param i32) (result i32) i32.const 32768)
          (func (export "fb_import") (param i32 i32) (result i64)
            (global.set $code
              (call $read (i32.const 0) (i32.const {len}) (i32.const 4096) (i32.const {cap})))
            (i32.store8 (i32.const 60000) (i32.const 48))
            (i64.or (i64.shl (i64.const 60000) (i64.const 32)) (i64.const 1)))
          (func (export "code") (result i32) (global.get $code))
          (func (export "direct") (result i32)
            (call $read (i32.const 0) (i32.const {len}) (i32.const 4096) (i32.const {cap})))
          (func (export "first_byte") (result i32) (i32.load8_u (i32.const 4096))))
    "#
    ))
    .unwrap()
}

/// Result code of reading `target` while importing `picked`.
fn read_during_import(picked: &Path, target: &Path, cap: usize) -> i32 {
    let mut invocation = host()
        .load(
            &manifest(&["read_files"], true),
            &read_file_wat(target, cap),
        )
        .unwrap();
    invocation.import(picked).unwrap();
    invocation.call_i32("code").unwrap()
}

#[test]
fn guest_reads_only_the_imported_directory() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("lists");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join("list.csv");
    std::fs::write(&file, b"hello").unwrap();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, b"secret").unwrap();

    let mut invocation = host()
        .load(
            &manifest(&["read_files"], true),
            &read_file_wat(&file, 8192),
        )
        .unwrap();
    assert_eq!(
        invocation.call_i32("direct").unwrap(),
        READ_FILE_DENIED,
        "no import is running"
    );
    invocation.import(&file).unwrap();
    assert_eq!(invocation.call_i32("code").unwrap(), 5);
    assert_eq!(invocation.call_i32("first_byte").unwrap(), i32::from(b'h'));
    assert_eq!(invocation.call_i32("direct").unwrap(), READ_FILE_DENIED);

    assert_eq!(
        read_during_import(&file, &file, 1),
        READ_FILE_BUFFER_TOO_SMALL
    );
    assert_eq!(
        read_during_import(&file, &folder.join("missing"), 8192),
        READ_FILE_ERROR
    );
    assert_eq!(read_during_import(&file, &secret, 8192), READ_FILE_DENIED);
    let dotted = folder.join("..").join("secret.txt");
    assert_eq!(read_during_import(&file, &dotted, 8192), READ_FILE_DENIED);
    #[cfg(unix)]
    {
        let link = folder.join("link");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert_eq!(read_during_import(&file, &link, 8192), READ_FILE_DENIED);
    }

    // Without `read_files` the host function returns the denial code.
    let mut invocation = host()
        .load(&manifest(&[], false), &read_file_wat(&file, 8192))
        .unwrap();
    assert_eq!(invocation.call_i32("direct").unwrap(), READ_FILE_DENIED);
}

#[test]
fn host_calls_trap_once_the_time_budget_is_spent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("list.csv");
    std::fs::write(&file, b"hello").unwrap();
    let host = Host::new(HostConfig {
        call_timeout: std::time::Duration::ZERO,
        ..HostConfig::default()
    })
    .unwrap();
    let mut invocation = host
        .load(
            &manifest(&["read_files"], true),
            &read_file_wat(&file, 8192),
        )
        .unwrap();
    let error = invocation.import(&file).unwrap_err();
    assert!(format!("{error:?}").contains("time limit"), "{error:?}");
}
