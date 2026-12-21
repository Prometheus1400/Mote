#[test]
fn separate_interpreters() {
    let lua = mlua::Lua::new();
    let n: i32 = lua
        .load("local n: number = 20; n += 1; return n")
        .eval()
        .unwrap();
    let runtime = rquickjs::Runtime::new().unwrap();
    let js = rquickjs::Context::full(&runtime).unwrap();
    let m = js.with(|ctx| ctx.eval::<i32, _>("const n = 2; n * 3").unwrap());
    assert_eq!((n, m), (21, 6));
}
