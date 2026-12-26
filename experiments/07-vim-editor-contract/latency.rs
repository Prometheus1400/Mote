use mote::extensions::host;
use mote::terminal::frontend::composer::*;
use std::time::Instant;
#[tokio::test]
async fn latency() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        format!(
            "return {{ [[{}/plugins/vim/init.lua]] }}",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let vim = host::load_with_home(Some(&init), Vec::new(), None)
        .await
        .unwrap();
    let none = host::load_with_home(None, Vec::new(), None).await.unwrap();
    let ctx = RouteContext::composer();
    for size in [200usize, 10_000, 100_000] {
        let text = "some words here, and more\n".repeat(size / 26 + 1);
        for (label, loaded, setup, keys) in [
            ("no plugin, typing", &none, vec![], vec!["a"]),
            ("insert, typing", &vim, vec![], vec!["a"]),
            ("normal, l h", &vim, vec!["escape"], vec!["l", "h"]),
            ("normal, x", &vim, vec!["escape"], vec!["x"]),
            ("normal, k j", &vim, vec!["escape"], vec!["k", "j"]),
        ] {
            let mut c = Composer::new();
            let mut p = ComposerPresentation::default();
            p.border = false;
            c.load_draft(&text, text.len() / 2);
            c.styled_frame(80, 10, &p);
            for k in setup {
                c.route_key(loaded, &KeyStroke::new(k), &ctx).await;
            }
            let mut times = Vec::new();
            for i in 0..21 {
                let k = KeyStroke::new(keys[i % keys.len()]);
                let t = Instant::now();
                c.route_key(loaded, &k, &ctx).await;
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{size:>7} {label:<20} median {:.2} ms  max {:.2} ms",
                times[10], times[20]
            );
        }
    }
}
