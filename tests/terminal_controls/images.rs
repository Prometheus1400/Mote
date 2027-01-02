//! Images read with the `read` tool, through the real tools, store and
//! request preparation. The model is scripted.

use std::path::Path;

use mote::contracts::{Call, Entry, Image, Message, Outcome, Request};
use serde_json::json;

use super::{Fixture, QueueModel, session_records, turn_ok, within};

fn draw(path: &Path, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
}

fn call(name: &str, args: &serde_json::Value) -> Call {
    Call {
        id: format!("call-{name}"),
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn results(request: &Request) -> Vec<&Outcome> {
    request
        .input
        .iter()
        .filter_map(|message| match message {
            Message::Conversation(Entry::Tool(outcome)) => Some(outcome),
            _ => None,
        })
        .collect()
}

fn only_image(request: &Request) -> &Image {
    let [outcome] = results(request)[..] else {
        panic!("one tool result");
    };
    let [image] = &outcome.images[..] else {
        panic!("one image: {outcome:?}");
    };
    image
}

#[tokio::test]
async fn a_read_image_stays_with_the_conversation_after_the_file_is_gone() {
    let fx = Fixture::new();
    let shot = fx.work.join("my shot.png");
    draw(&shot, 40, 20);
    let bytes = std::fs::read(&shot).unwrap();
    let model = QueueModel::new();
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    model.reply("", vec![call("read", &json!({ "path": shot }))]);
    model.reply("it is red", vec![]);
    turn_ok(&hl, &format!("what is in {}", shot.display())).await;

    let image = only_image(&model.requests()[1]).clone();
    assert_eq!((image.width, image.height), (40, 20));
    assert_eq!(image.data.as_deref(), Some(bytes.as_slice()));
    let saved = &session_records(&fx.store_root, "a.jsonl")[2]["entry"]["outcome"];
    assert_eq!(
        saved["images"],
        json!([{
            "sha256": image.sha256,
            "media_type": "image/png",
            "width": 40,
            "height": 20,
            "bytes": bytes.len(),
        }]),
        "history holds a description, not the file"
    );

    // A fork and a resumed session still send it.
    std::fs::remove_file(&shot).unwrap();
    within(hl.fork(4, None)).await.unwrap();
    model.reply("still red", vec![]);
    turn_ok(&hl, "sure?").await;
    within(hl.shutdown()).await;
    let hl = fx.headless(model.clone(), None);
    within(hl.resume("a")).await.unwrap();
    model.reply("yes", vec![]);
    turn_ok(&hl, "and now?").await;
    for request in &model.requests()[2..] {
        assert_eq!(only_image(request).data.as_deref(), Some(bytes.as_slice()));
    }

    // Without its file the model is told, and the turn goes on.
    std::fs::remove_dir_all(fx.store_root.join("images")).unwrap();
    model.reply("I cannot see it", vec![]);
    turn_ok(&hl, "again").await;
    assert_eq!(only_image(model.requests().last().unwrap()).data, None);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_plugin_around_read_passes_the_image_on_and_a_script_is_told_to_read_directly() {
    let fx = Fixture::new();
    draw(&fx.work.join("a.png"), 4, 4);
    fx.write(
        "plugins/look.lua",
        r#"return { setup = function()
    mote.tools.register({ name = "look", description = "look",
        schema = { type = "object", properties = {} },
        handler = function() return mote.tools.call("read", { path = "a.png" }) end })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./look.lua" }"#);
    let model = QueueModel::new();
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("a")).await.unwrap();
    model.reply("", vec![call("look", &json!({}))]);
    model.reply("seen", vec![]);
    turn_ok(&hl, "look").await;
    assert_eq!(only_image(&model.requests()[1]).width, 4);

    let code = "return (await tools.read({ path: 'a.png' })).content;";
    model.reply("", vec![call("codemode", &json!({ "code": code }))]);
    model.reply("ok", vec![]);
    turn_ok(&hl, "script").await;
    let requests = model.requests();
    let last = *results(requests.last().unwrap()).last().unwrap();
    assert!(last.images.is_empty());
    assert!(last.content.contains("call read directly"), "{last:?}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}
