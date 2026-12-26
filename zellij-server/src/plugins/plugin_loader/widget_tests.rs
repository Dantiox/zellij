use super::{Engine, Linker, Module, PluginLoader, Store, WasiCtx};

// Observe the guest's actual preopens and environment count. Never read or log
// environment values. The WASI preview1 prestat stores its name length at +4.
const PROBE: &str = r#"
(module
  (import "wasi_snapshot_preview1" "environ_sizes_get" (func $env (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_prestat_get" (func $stat (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_prestat_dir_name" (func $name (param i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "path_open"
    (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 64) "marker")
  ;; Open the marker relative to the cache preopen with FD_READ rights.
  ;; The iovec at 32 points to one byte at 48. Store the byte count at 40.
  (func (export "read_marker") (param $fd i32) (result i32)
    (if (call $open (local.get $fd) (i32.const 0) (i32.const 64) (i32.const 6)
        (i32.const 0) (i64.const 2) (i64.const 0) (i32.const 0) (i32.const 24)) (then unreachable))
    (i32.store (i32.const 32) (i32.const 48))
    (i32.store (i32.const 36) (i32.const 1))
    (if (call $read (i32.load (i32.const 24)) (i32.const 32) (i32.const 1) (i32.const 40))
        (then unreachable))
    (i32.load8_u (i32.const 48)))
  (func (export "count") (result i32)
    (if (call $env (i32.const 0) (i32.const 4)) (then unreachable))
    (i32.load (i32.const 0)))
  (func (export "preopen") (param $fd i32) (result i32)
    (if (call $stat (local.get $fd) (i32.const 0)) (then (return (i32.const -1))))
    (if (call $name (local.get $fd) (i32.const 8) (i32.load (i32.const 4))) (then unreachable))
    (i32.load (i32.const 4))))
"#;

#[test]
fn widget_preopens_only_cache_and_inherits_no_environment() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let [host, data, cache, tmp] = ["host", "data", "cache", "tmp"].map(|n| root.path().join(n));
    for path in [&host, &data, &cache, &tmp] {
        std::fs::create_dir(path)?;
    }

    std::fs::write(cache.join("marker"), b"K")?;
    let engine = Engine::default();
    let module = Module::new(&engine, PROBE)?;
    let mut linker = Linker::new(&engine);
    wasmi_wasi::add_to_linker(&mut linker, |ctx: &mut WasiCtx| ctx)?;
    for (file, expected) in [
        ("zjstatus-minute.wasm", &["/cache"][..]),
        ("ordinary.wasm", &["/host", "/data", "/cache", "/tmp"][..]),
    ] {
        let url = format!("file:/example/zellij/plugins/{file}");
        let ctx = PluginLoader::create_wasi_ctx(
            &host,
            &data,
            &cache,
            &tmp,
            &url,
            1,
            Default::default(),
            Default::default(),
        )?;
        let mut store = Store::new(&engine, ctx);
        let guest = linker.instantiate_and_start(&mut store, &module)?;
        let count = guest.get_typed_func::<(), i32>(&store, "count")?;
        let env_count = count.call(&mut store, ())?;
        if file == "ordinary.wasm" {
            assert!(
                env_count > 0,
                "control guest should inherit the test environment"
            );
        } else {
            assert_eq!(env_count, 0);
        }
        let preopen = guest.get_typed_func::<i32, i32>(&store, "preopen")?;
        let marker = guest.get_typed_func::<i32, i32>(&store, "read_marker")?;
        let memory = guest
            .get_memory(&store, "memory")
            .expect("probe exports memory");
        for (fd, name) in (3..).zip(expected) {
            let len = preopen.call(&mut store, fd)?;
            assert_eq!(usize::try_from(len)?, name.len());
            assert_eq!(&memory.data(&store)[8..8 + name.len()], name.as_bytes());
            if *name == "/cache" {
                assert_eq!(marker.call(&mut store, fd)?, i32::from(b'K'));
            }
        }
        assert_eq!(
            preopen.call(&mut store, 3 + i32::try_from(expected.len())?)?,
            -1
        );
    }
    Ok(())
}
