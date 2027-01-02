use super::*;

#[tokio::test]
async fn store_io_round_trips_raw_bytes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let store: Arc<dyn ByteStore> = Arc::new(crate::store::FileByteStore::new(dir.path()).unwrap());
    let loaded = load(
        None,
        bundled(&[(
            "store-probe",
            r#"
return {
    setup = function()
        mote.extensions.export("probe", {
            has_no_root = function() return mote.store.root() == nil end,
            run = function()
                local dir = assert(mote.store.root())
                local handle = mote.store.io.create_exclusive(dir .. "/sub/data.bin")
                local confirmed = mote.store.io.append(handle, 0, "a\0b\n")
                local stale = mote.store.io.append(handle, 0, "x")
                local bytes = mote.store.io.read_at(handle, 0, 4)
                local listed = mote.store.io.list(dir .. "/sub")
                return {
                    root = dir,
                    confirmed = confirmed,
                    stale_is_nil = stale == nil,
                    len = #bytes,
                    second_byte = string.byte(bytes, 2),
                    listed_name = listed[1].name,
                    listed_len = listed[1].len,
                }
            end,
        })
    end,
}
"#,
        )]),
    )
    .await
    .unwrap();
    let mut services = HostServices::new(
        loaded.host.generation(),
        loaded.host.cancel_token(),
        Arc::new(CharEstimator),
    );
    services.store_io = Some(store);
    let invoke = |export| {
        InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "store-probe",
            export,
            CallbackKind::Export,
            vec![],
        )
    };
    assert_eq!(
        loaded
            .host
            .invoke(invoke("probe.has_no_root"))
            .await
            .unwrap(),
        json!(true)
    );
    let result = loaded
        .host
        .invoke(invoke("probe.run").with_services(services))
        .await
        .unwrap();
    assert_eq!(result["root"], json!(dir.path().canonicalize().unwrap()));
    assert_eq!(result["confirmed"], json!(4));
    assert_eq!(result["stale_is_nil"], json!(true));
    assert_eq!(result["len"], json!(4));
    assert_eq!(result["second_byte"], json!(0));
    assert_eq!(result["listed_name"], json!("data.bin"));
    assert_eq!(result["listed_len"], json!(4));
    assert_eq!(
        std::fs::read(dir.path().join("sub/data.bin")).unwrap(),
        b"a\0b\n"
    );
}
