//! Phase 8E Markdown streaming and highlighting foundation checks.

use mote::terminal::frontend::render::markdown::{
    MarkdownStream, MarkdownStyle, TextStyle, render, render_with_stats,
};
use mote::terminal::frontend::styled::{Attributes, StyledLine, Token, to_plain_lines, tokens};

fn feed_every_boundary(source: &str, width: usize, style: &MarkdownStyle) -> Vec<StyledLine> {
    let mut stream = MarkdownStream::new(style.clone());
    let mut committed = Vec::new();
    for end in 1..=source.len() {
        if !source.is_char_boundary(end) {
            continue;
        }
        let update = stream.update(&source[..end], width);
        committed.extend(update.committed);
        if source[..end].ends_with('\n') {
            // At complete-line boundaries the preview, including a
            // deliberately hidden partial closing fence, must match
            // rendering that prefix from scratch.
            let mut combined = committed.clone();
            combined.extend(update.live);
            assert_eq!(
                combined,
                render(&source[..end], width, style),
                "live preview diverged at line boundary {end} width {width} source {source:?}"
            );
        }
    }
    committed.extend(stream.finish(source, width));
    committed
}

fn plain_has(lines: &[StyledLine], needle: &str) -> bool {
    to_plain_lines(lines)
        .iter()
        .any(|line| line.contains(needle))
}

fn separated(mut lines: Vec<StyledLine>) -> Vec<StyledLine> {
    let mut out = vec![StyledLine::new(Vec::new())];
    out.append(&mut lines);
    out
}

#[test]
fn streamed_render_matches_full_render_across_boundaries_and_widths() {
    let style = MarkdownStyle::default();
    let corpus = [
        "A plain paragraph that wraps over several terminal columns.\n",
        "A plain paragraph without a final newline",
        "# Heading one\n\n## Heading two with **bold**\n\nBody after headings.\n",
        "- first item with *emphasis*\n- second item\n  continuation line\n\nAfter the list.\n",
        "1. ordered one\n2. ordered two\n\nAfter ordered.\n",
        "> quoted first line\n> quoted second **bold**\n>\n> quoted second paragraph\n\nAfter quote.\n",
        "    indented code\n    second line\n\nAfter indented.\n",
        "```rust\nfn main() {\n    let value = \"hi\";\n    println!(\"{value}\");\n}\n```\nAfter fence.\n",
        "~~~python\ndef f():\n    return 1\n~~~\n",
        "```unknownlang\n<<< not highlighted\n```\n",
        "```rust\r\nfn main() {\r\n}\r\n```\r\n",
        "| Name | Value |\n| :--- | ---: |\n| alpha | 12 |\n| a much longer cell | 3 |\n\nAfter table.\n",
        "---\n\nAfter rule.\n",
        "<div>raw html</div>\n\nAfter html.\n",
        "<script>\na\n\nb\n</script>\nAfter script.\n",
        "<!-- comment\nwith a blank line\n\nand second part -->\nAfter comment.\n",
        "A [link](https://example.test) and ![alt](image.png) and `inline code`.\n",
        "line one  \nline two\nline three\n",
        "Unicode 😀👨‍👩‍👧‍👦 你好 **世界** and a very-long-token-without-spaces.\n",
        "Setext heading\n==============\n\nBody after setext.\n",
    ];
    for source in corpus {
        for width in [4, 18, 72] {
            let full = render(source, width, &style);
            let streamed = feed_every_boundary(source, width, &style);
            assert_eq!(
                full, streamed,
                "streamed output diverged from full render for width {width} source {source:?}"
            );
        }
    }
}

#[test]
fn committed_blocks_are_parsed_once_while_live_tail_is_reparsed() {
    let style = MarkdownStyle::default();
    let source = concat!(
        "BLOCK_ONE is long enough to need wrapping at narrow widths when streaming.\n\n",
        "BLOCK_TWO is another paragraph with **styled** words and some more length.\n\n",
        "BLOCK_THREE closes the reply with a final paragraph.\n",
    );
    let mut stream = MarkdownStream::new(style.clone());
    let mut committed = Vec::new();
    for end in 1..=source.len() {
        if !source.is_char_boundary(end) {
            continue;
        }
        let update = stream.update(&source[..end], 32);
        committed.extend(update.committed);
    }
    committed.extend(stream.finish(source, 32));
    let stats = stream.stats();
    let (full, full_stats) = render_with_stats(source, 32, &style);
    eprintln!(
        "[markdown-stream] committed_blocks source_bytes={} stats={stats:?} full_stats={full_stats:?}",
        source.len()
    );

    assert_eq!(committed, full);
    assert_eq!(full_stats.parser_calls, 1);
    assert_eq!(full_stats.parser_bytes, source.len());
    assert!(stats.parser_calls <= 4, "stable blocks reparsed: {stats:?}");
    assert!(
        stats.parser_bytes <= source.len(),
        "committed parse bytes should cover each block once: {stats:?}"
    );
    // The unfinished preview necessarily re-renders as it grows.
    assert!(stats.live_parser_calls > 1);
    assert!(stats.live_parser_bytes > source.len());
    for marker in ["BLOCK_ONE", "BLOCK_TWO", "BLOCK_THREE"] {
        assert_eq!(
            to_plain_lines(&committed)
                .iter()
                .filter(|line| line.contains(marker))
                .count(),
            1,
            "{marker} should be committed exactly once"
        );
    }
}

#[test]
fn long_stream_keeps_stable_work_linear_and_live_work_bounded() {
    const PARAGRAPHS: usize = 1000;
    const WIDTH: usize = 72;
    let style = MarkdownStyle::default();
    let mut stream = MarkdownStream::new(style.clone());
    let mut source = String::new();
    let mut committed = Vec::new();
    let mut expected_stable_bytes = 0usize;
    let mut max_update_live_bytes = 0usize;
    for index in 0..PARAGRAPHS {
        let added_start = source.len();
        if index > 0 {
            source.push('\n');
        }
        let block = format!("Paragraph {index:04}: deterministic short streaming line.\n");
        expected_stable_bytes += block.len();
        source.push_str(&block);
        let added_bytes = source.len() - added_start;
        let before = stream.stats();
        let update = stream.update(&source, WIDTH);
        let after = stream.stats();
        let live_bytes = after
            .live_parser_bytes
            .saturating_sub(before.live_parser_bytes);
        max_update_live_bytes = max_update_live_bytes.max(live_bytes);
        assert!(
            live_bytes <= added_bytes,
            "update {index} parsed {live_bytes} live bytes for {added_bytes} input bytes"
        );
        committed.extend(update.committed);
        let live = render(&block, WIDTH, &style);
        let expected_live = if index == 0 { live } else { separated(live) };
        assert_eq!(
            update.live, expected_live,
            "live preview diverged at paragraph {index}"
        );
    }
    committed.extend(stream.finish(&source, WIDTH));
    let stats = stream.stats();
    let (full, full_stats) = render_with_stats(&source, WIDTH, &style);
    eprintln!(
        "[markdown-stream] long_stream paragraphs={PARAGRAPHS} source_bytes={} stats={stats:?} full_stats={full_stats:?} max_update_live_bytes={max_update_live_bytes}",
        source.len()
    );

    assert_eq!(committed, full);
    assert_eq!(stats.parser_calls, PARAGRAPHS);
    assert_eq!(stats.parser_bytes, expected_stable_bytes);
    assert!(stats.parser_bytes <= source.len());
    assert!(stats.live_parser_bytes <= source.len());
    assert!(stats.total_parser_bytes() <= 2 * source.len());
    assert!(max_update_live_bytes <= source.len());
}

#[test]
fn line_streamed_code_fence_keeps_state_and_hides_closer() {
    let style = MarkdownStyle::default();
    let mut stream = MarkdownStream::new(style.clone());
    let mut committed = Vec::new();

    let opening = "```rust\n";
    let update = stream.update(opening, 40);
    assert!(update.committed.is_empty());
    assert!(update.live.is_empty());

    let with_fn = "```rust\nfn main() {\n";
    let update = stream.update(with_fn, 40);
    assert_eq!(update.committed.len(), 1);
    assert!(
        update.committed[0]
            .spans
            .iter()
            .any(|span| span.token == Token::new(tokens::SYNTAX_KEYWORD)),
        "fn should carry a syntax keyword token"
    );
    let first_line = update.committed.clone();
    committed.extend(update.committed);

    let with_string = "```rust\nfn main() {\n    let value = \"hi\";\n";
    let update = stream.update(with_string, 40);
    assert_eq!(update.committed.len(), 1);
    assert!(
        update.committed[0]
            .spans
            .iter()
            .any(|span| span.token == Token::new(tokens::SYNTAX_STRING)),
        "string literal should keep the string token after prior lines"
    );
    assert!(!update.committed[0].plain_text().contains('\u{1b}'));
    committed.extend(update.committed);

    let with_partial_close = "```rust\nfn main() {\n    let value = \"hi\";\n```";
    let update = stream.update(with_partial_close, 40);
    assert!(update.committed.is_empty());
    assert!(
        update.live.is_empty(),
        "a possible closing fence must not flash as code"
    );
    assert!(stream.finish(with_partial_close, 40).is_empty());

    let source = format!("{with_string}```\n");
    let full = render(&source, 40, &style);
    let mut complete = MarkdownStream::new(style.clone());
    let mut rebuilt = Vec::new();
    for prefix_len in [
        opening.len(),
        with_fn.len(),
        with_string.len(),
        source.len(),
    ] {
        rebuilt.extend(complete.update(&source[..prefix_len], 40).committed);
    }
    rebuilt.extend(complete.finish(&source, 40));
    assert_eq!(rebuilt, full);
    let stats = complete.stats();
    assert_eq!(
        stats.parser_calls, 0,
        "line-streamed fence needs no Markdown reparse"
    );
    assert_eq!(stats.live_parser_calls, 0);
    assert_eq!(committed, full[..first_line.len() + 1].to_vec());

    let indented = "  ```rust\nfn main() {\n}\n  ```\n";
    let mut held = MarkdownStream::new(style.clone());
    let prefix1 = "  ```rust\n";
    let p1 = held.update(prefix1, 40);
    assert!(p1.committed.is_empty());
    let prefix2 = "  ```rust\nfn main() {\n";
    let p2 = held.update(prefix2, 40);
    assert!(
        p2.committed.is_empty(),
        "fence that may change indentation/layout is held whole"
    );
    assert!(!p2.live.is_empty());
    let mut final_lines = Vec::new();
    final_lines.extend(held.update(indented, 40).committed);
    final_lines.extend(held.finish(indented, 40));
    assert_eq!(final_lines, render(indented, 40, &style));
}

#[test]
fn resize_reflows_only_the_live_tail() {
    let style = MarkdownStyle::default();
    let first = "First paragraph stays committed. ";
    let tail = "Second open paragraph with enough words to wrap differently.";
    let source = format!("{first}\n\n{tail}");
    let mut stream = MarkdownStream::new(style.clone());
    let update = stream.update(&source, 80);
    let committed = update.committed;
    assert_eq!(committed, render(&format!("{first}\n"), 80, &style));
    let mut initial = committed.clone();
    initial.extend(update.live.clone());
    assert_eq!(initial, render(&source, 80, &style));
    assert_eq!(update.live, separated(render(tail, 80, &style)));

    let committed_copy = committed.clone();
    let live20 = stream.live(&source, 20);
    assert_eq!(live20, separated(render(tail, 20, &style)));
    assert_ne!(live20, update.live);
    assert_eq!(
        committed, committed_copy,
        "resize must not rewrite scrollback"
    );

    let finished = stream.finish(&source, 20);
    assert_eq!(finished, separated(render(tail, 20, &style)));
    assert!(stream.finish(&source, 20).is_empty());
    assert!(
        stream.stats().parser_bytes < source.len(),
        "finish alone must not reparse already committed blocks"
    );
}

#[test]
fn retry_and_truncation_start_fresh_geometry() {
    let style = MarkdownStyle::default();
    let mut stream = MarkdownStream::new(style.clone());
    let old = "old paragraph that was shown\n\nold unfinished tail";
    let first = stream.update(old, 40);
    assert_eq!(
        first.committed,
        render("old paragraph that was shown\n", 40, &style)
    );
    assert_eq!(
        stream.committed_offset(),
        "old paragraph that was shown\n".len()
    );
    assert!(!first.live.is_empty());

    stream.reset();
    assert_eq!(stream.committed_offset(), 0);
    assert!(!stream.diverged());
    let fresh = "fresh start\n\nfresh tail";
    let update = stream.update(fresh, 40);
    assert_eq!(update.committed, render("fresh start\n", 40, &style));
    assert_eq!(update.live, separated(render("fresh tail", 40, &style)));
    assert!(!plain_has(&update.committed, "old"));
    assert!(!plain_has(&update.live, "old"));
    let tail = stream.finish(fresh, 40);
    assert!(!plain_has(&tail, "old"));
    assert_eq!(tail, separated(render("fresh tail", 40, &style)));
    assert_eq!(stream.committed_offset(), fresh.len());

    // Before any rows are emitted an implicit replacement can start fresh:
    // there is no scrollback to duplicate.
    let mut truncated = MarkdownStream::new(style.clone());
    let old_unfinished = "a much longer unfinished reply";
    let before = truncated.update(old_unfinished, 40);
    assert!(before.committed.is_empty());
    assert!(!before.live.is_empty());
    let shorter = "new";
    let update = truncated.update(shorter, 40);
    assert!(update.committed.is_empty());
    assert_eq!(update.live, render(shorter, 40, &style));
    assert_eq!(truncated.finish(shorter, 40), render(shorter, 40, &style));
}

#[test]
fn truncation_and_changed_prefix_after_commit_freeze_without_reprinting() {
    let style = MarkdownStyle::default();
    let old = "committed paragraph\n\nlive tail";
    let mut stream = MarkdownStream::new(style.clone());
    let first = stream.update(old, 40);
    assert!(!first.committed.is_empty());
    let committed_offset = stream.committed_offset();
    assert_eq!(committed_offset, "committed paragraph\n".len());
    assert!(!stream.diverged());

    let shorter = "committed";
    assert!(stream.live(shorter, 40).is_empty());
    assert!(!stream.diverged());
    let truncated = stream.update(shorter, 40);
    assert!(stream.diverged());
    assert!(truncated.committed.is_empty());
    assert!(truncated.live.is_empty());
    assert_eq!(stream.committed_offset(), committed_offset);
    assert!(stream.live(shorter, 40).is_empty());
    assert!(stream.finish(shorter, 40).is_empty());
    assert_eq!(stream.committed_offset(), committed_offset);

    // Only an explicit retry reset clears the frozen committed position.
    stream.reset();
    assert_eq!(stream.committed_offset(), 0);
    assert!(!stream.diverged());
    let fresh = "fresh";
    assert_eq!(stream.update(fresh, 40).live, render(fresh, 40, &style));

    // Finish is equally safe when truncation is first observed there.
    let mut finished = MarkdownStream::new(style.clone());
    let _ = finished.update("committed\n\ntail", 40);
    assert_ne!(finished.committed_offset(), 0);
    assert!(finished.finish("committed", 40).is_empty());
    assert!(finished.diverged());
    assert_eq!(finished.committed_offset(), "committed\n".len());

    // A same-length changed Unicode prefix is caught by the bounded anchor.
    let mut prefixed = MarkdownStream::new(style);
    let original = "éx\n\ntail";
    let _ = prefixed.update(original, 40);
    let changed = "éy\n\ntail";
    assert_eq!(changed.len(), original.len());
    assert!(prefixed.update(changed, 40).committed.is_empty());
    assert!(prefixed.diverged());
}

#[test]
fn changed_unicode_prefix_cannot_create_an_interior_byte_offset() {
    let style = MarkdownStyle::default();
    let old = format!("{}\n\n{}", "a".repeat(300), "c".repeat(300));
    let mut stream = MarkdownStream::new(style.clone());
    let first = stream.update(&old, 40);
    assert!(!first.committed.is_empty());
    let scanned = old.find(&"c".repeat(300)).expect("tail start");
    let committed_offset = stream.committed_offset();
    assert_eq!(committed_offset, 301);
    assert_eq!(scanned, 302);

    // Keep both bounded anchors identical while changing bytes in the
    // middle and placing a two-byte character across the old scan offset.
    let mut changed = String::new();
    changed.push_str(&"a".repeat(256));
    changed.push_str(&"b".repeat(45));
    changed.push('é');
    changed.push_str(&"d".repeat(43));
    changed.push_str(&"c".repeat(256));
    assert_eq!(changed.len(), old.len());
    assert_eq!(changed.as_bytes()[..256], old.as_bytes()[..256]);
    assert_eq!(changed.as_bytes()[346..], old.as_bytes()[346..]);
    assert!(!changed.is_char_boundary(scanned));
    assert!(stream.live(&changed, 40).is_empty());
    assert!(!stream.diverged());

    let update = stream.update(&changed, 40);
    assert!(stream.diverged());
    assert!(update.committed.is_empty());
    assert!(update.live.is_empty());
    assert_eq!(stream.committed_offset(), committed_offset);
    assert!(stream.live(&changed, 40).is_empty());
    assert!(stream.finish(&changed, 40).is_empty());
    assert_eq!(stream.committed_offset(), committed_offset);
}

#[test]
fn accepted_suffix_flushes_once_and_repeated_updates_are_idempotent() {
    let style = MarkdownStyle::default();
    let source = "accepted paragraph\n\nsecond paragraph\n\nlast unclosed line";
    let mut stream = MarkdownStream::new(style.clone());
    let update = stream.update(source, 60);
    assert!(plain_has(&update.committed, "accepted paragraph"));
    assert!(plain_has(&update.committed, "second paragraph"));
    assert!(!plain_has(&update.committed, "last unclosed line"));
    let repeated = stream.update(source, 60);
    assert!(repeated.committed.is_empty());
    assert_eq!(repeated.live, update.live);

    let tail = stream.finish(source, 60);
    assert_eq!(tail, separated(render("last unclosed line", 60, &style)));
    assert!(stream.finish(source, 60).is_empty());
    assert!(stream.update(source, 60).committed.is_empty());
}

#[test]
fn tables_lists_and_quotes_stay_live_until_container_closes() {
    let style = MarkdownStyle::default();
    let mut table_stream = MarkdownStream::new(style.clone());
    let table_lines = [
        "| Name | Value |\n",
        "| --- | ---: |\n",
        "| alpha | 12 |\n",
        "| a longer row | 345 |\n",
    ];
    let mut table_source = String::new();
    for line in table_lines {
        table_source.push_str(line);
        let update = table_stream.update(&table_source, 60);
        assert!(
            update.committed.is_empty(),
            "table must stay live until its enclosing block closes"
        );
        assert!(!update.live.is_empty());
    }
    table_source.push('\n');
    let closed = table_stream.update(&table_source, 60);
    assert_eq!(closed.committed, render(&table_source, 60, &style));
    assert!(table_stream.finish(&table_source, 60).is_empty());

    let mut list_stream = MarkdownStream::new(style.clone());
    let list_source = "- first item\n\n  continued in the same item\n\nAfter list.\n";
    for end in [13usize, 14, 42, 43] {
        let prefix = &list_source[..end];
        let update = list_stream.update(prefix, 50);
        assert!(
            update.committed.is_empty(),
            "list item/continuation must stay live at {end}"
        );
    }
    let update = list_stream.update(list_source, 50);
    assert!(!update.committed.is_empty());
    assert!(plain_has(&update.committed, "continued in the same item"));
    let mut rebuilt = update.committed;
    rebuilt.extend(list_stream.finish(list_source, 50));
    assert_eq!(rebuilt, render(list_source, 50, &style));

    let mut quote_stream = MarkdownStream::new(style.clone());
    let quote_source = "> first quote line\n>\n> second paragraph\n\nAfter quote.\n";
    for (index, end) in [19usize, 20, 37, 38].into_iter().enumerate() {
        let prefix = &quote_source[..end];
        let update = quote_stream.update(prefix, 50);
        assert!(
            update.committed.is_empty(),
            "quote stays live through its blank separator (step {index}, end {end})"
        );
    }
    let update = quote_stream.update(quote_source, 50);
    let mut rebuilt = update.committed;
    rebuilt.extend(quote_stream.finish(quote_source, 50));
    assert_eq!(rebuilt, render(quote_source, 50, &style));
}

#[test]
fn semantic_styles_flow_through_inline_tokens_and_live_theme_changes() {
    let style = MarkdownStyle::default();
    let rendered = render(
        "# Title\n\n**bold** *italic* `code` [label](https://example.test)\n",
        80,
        &style,
    );
    let all_spans: Vec<_> = rendered.iter().flat_map(|line| &line.spans).collect();
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::MARKDOWN_HEADING))
    );
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::MESSAGE_ASSISTANT))
    );
    assert!(all_spans.iter().any(|span| span.attributes.bold));
    assert!(all_spans.iter().any(|span| span.attributes.italic));
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::MARKDOWN_INLINE_CODE))
    );
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::MARKDOWN_LINK))
    );
    assert!(all_spans.iter().any(|span| span.attributes.underline));
    for span in all_spans {
        assert!(
            !span.text.contains('\u{1b}'),
            "semantic spans must not carry ANSI"
        );
    }

    let mut stream = MarkdownStream::new(style.clone());
    let source = "## Heading\n\nlive paragraph that changes theme";
    let update = stream.update(source, 40);
    let expected_committed = update.committed.clone();
    let committed = update.committed;
    assert!(
        committed
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| { span.token == Token::new(tokens::MARKDOWN_HEADING) })
    );

    let mut themed = style.clone();
    themed.body =
        TextStyle::new(Token::new("custom.live.body")).with_attributes(Attributes::underline());
    stream.set_style(themed);
    let live = stream.live(source, 40);
    let live_spans: Vec<_> = live.iter().flat_map(|line| &line.spans).collect();
    assert!(!live_spans.is_empty());
    assert!(
        live_spans
            .iter()
            .all(|span| span.token == Token::new("custom.live.body"))
    );
    assert!(live_spans.iter().all(|span| span.attributes.underline));
    assert_eq!(
        committed, expected_committed,
        "committed spans stay as emitted"
    );
    let tail = stream.finish(source, 40);
    assert!(
        tail.iter()
            .flat_map(|line| &line.spans)
            .all(|span| span.token == Token::new("custom.live.body"))
    );
}

#[test]
fn syntax_state_plain_fallback_and_wide_graphemes() {
    let style = MarkdownStyle::default();
    let source = "```rust\n/* open comment\nstill comment */\nlet x = 1;\n```\n";
    let rendered = render(source, 60, &style);
    let lines = to_plain_lines(&rendered);
    assert!(lines.iter().any(|line| line.contains("open comment")));
    assert!(lines.iter().any(|line| line.contains("still comment")));
    let comment_line = rendered
        .iter()
        .find(|line| line.plain_text().contains("still comment"))
        .expect("comment line");
    assert!(
        comment_line
            .spans
            .iter()
            .any(|span| span.token == Token::new(tokens::SYNTAX_COMMENT)),
        "multiline comment state must carry to later lines"
    );

    let unknown = render("```unknownlang\n<<< plain fallback\n```\n", 40, &style);
    assert!(plain_has(&unknown, "plain fallback"));
    assert!(
        unknown
            .iter()
            .flat_map(|line| &line.spans)
            .all(|span| { span.token == Token::new(tokens::MARKDOWN_CODE) })
    );

    let plain_text = render("```text\nno syntax loading needed\n```\n", 40, &style);
    assert!(
        plain_text
            .iter()
            .flat_map(|line| &line.spans)
            .all(|span| { span.token == Token::new(tokens::MARKDOWN_CODE) })
    );

    let emoji_source = "**😀👨‍👩‍👧‍👦 bold text wraps** `code`";
    for width in [5, 9] {
        let full = render(emoji_source, width, &style);
        assert_eq!(feed_every_boundary(emoji_source, width, &style), full);
        let plain = to_plain_lines(&full).join("");
        assert!(plain.contains("😀👨‍👩‍👧‍👦"));
        assert!(plain.contains("bold"));
        assert!(
            full.iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.attributes.bold && span.text.contains("bold"))
        );
    }
}

#[test]
fn acceptance_detects_same_length_middle_edit_hidden_from_anchors() {
    let style = MarkdownStyle::default();
    let old = format!(
        "{}X{}\n\n{}",
        "A".repeat(300),
        "B".repeat(300),
        "t".repeat(300)
    );
    let changed = format!(
        "{}Y{}\n\n{}",
        "A".repeat(300),
        "B".repeat(300),
        "t".repeat(300)
    );
    assert_eq!(changed.len(), old.len());
    assert_eq!(changed.as_bytes()[..256], old.as_bytes()[..256]);
    assert_eq!(
        changed.as_bytes()[old.len() - 256..],
        old.as_bytes()[old.len() - 256..]
    );

    let mut stream = MarkdownStream::new(style);
    let first = stream.update(&old, 40);
    assert!(!first.committed.is_empty());
    let committed_offset = stream.committed_offset();
    assert_eq!(committed_offset, 602);
    assert!(!stream.diverged());

    // The bounded anchors and all stored offsets still match; the
    // committed-prefix check at acceptance is what catches the edit.
    let finished = stream.finish(&changed, 40);
    assert!(finished.is_empty());
    assert!(stream.diverged());
    assert_eq!(stream.committed_offset(), committed_offset);
}

#[test]
fn acceptance_reprocesses_hidden_edit_after_the_committed_prefix() {
    let style = MarkdownStyle::default();
    let old_tail = format!("{}X{}", "B".repeat(150), "B".repeat(149));
    let new_tail = format!("{}Y{}", "B".repeat(150), "B".repeat(149));
    let old = format!("{}\n\n{old_tail}\n", "A".repeat(600));
    let changed = format!("{}\n\n{new_tail}\n", "A".repeat(600));
    assert_eq!(changed.len(), old.len());

    let mut stream = MarkdownStream::new(style.clone());
    let mut committed = stream.update(&old, 2000).committed;
    assert_ne!(stream.committed_offset(), 0);
    assert!(!stream.diverged());

    let tail = stream.finish(&changed, 2000);
    committed.extend(tail);
    assert!(!stream.diverged());
    assert_eq!(committed, render(&changed, 2000, &style));
    assert!(
        to_plain_lines(&committed)
            .iter()
            .any(|line| line.contains('Y'))
    );
    assert!(
        !to_plain_lines(&committed)
            .iter()
            .any(|line| line.contains('X'))
    );
}

#[test]
fn fenced_code_tabs_expand_before_highlighting_and_wrap_without_wasted_rows() {
    let style = MarkdownStyle::default();
    let source = "```rust\n\tlet value = 1;\n\t\tif value > 0 {\n\t\t\tprint();\n\t\t}\n```\n";
    let rendered = render(source, 80, &style);
    let lines = to_plain_lines(&rendered);
    assert!(lines.iter().all(|line| !line.contains('\t')));
    assert!(lines.iter().any(|line| line == "      let value = 1;"));
    assert!(lines.iter().any(|line| line == "          if value > 0 {"));
    assert!(
        rendered
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.token == Token::new(tokens::SYNTAX_KEYWORD)
                && span.text.contains("let")),
        "syntax spans survive tab expansion"
    );
    assert_eq!(feed_every_boundary(source, 80, &style), rendered);

    let family = "👨‍👩‍👧‍👦";
    let emoji_source = format!("```text\n{family}\tX\n```\n");
    let rendered = render(&emoji_source, 80, &style);
    assert_eq!(
        to_plain_lines(&rendered),
        vec![format!("  {family}  X")],
        "tab stops use the ZWJ grapheme's display width"
    );
    assert_eq!(feed_every_boundary(&emoji_source, 80, &style), rendered);

    let long_source = format!("```text\nL80-{}\n```\n", "c".repeat(76));
    let rendered = render(&long_source, 80, &style);
    assert_eq!(
        to_plain_lines(&rendered),
        vec![
            format!("  L80-{}", "c".repeat(74)),
            format!("  {}", "c".repeat(2)),
        ],
        "overlong code must fill rows rather than leave L80- alone"
    );
    assert_eq!(feed_every_boundary(&long_source, 80, &style), rendered);
}

#[test]
fn fenced_diff_and_patch_use_existing_diff_semantic_tokens() {
    let style = MarkdownStyle::default();
    let source = "```diff\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old line\n+new line\n context\n```\n";
    let rendered = render(source, 80, &style);

    let removed = rendered
        .iter()
        .find(|line| line.plain_text().trim() == "-old line")
        .expect("removed diff line");
    assert!(
        removed.spans.iter().any(|span| {
            span.token == Token::new(tokens::DIFF_REMOVED)
                && span.background == Some(Token::new(tokens::DIFF_REMOVED_BACKGROUND))
                && span.text.contains("-old line")
        }),
        "removed diff line should carry removal foreground/background tokens: {removed:?}"
    );
    let added = rendered
        .iter()
        .find(|line| line.plain_text().trim() == "+new line")
        .expect("added diff line");
    assert!(
        added.spans.iter().any(|span| {
            span.token == Token::new(tokens::DIFF_ADDED)
                && span.background == Some(Token::new(tokens::DIFF_ADDED_BACKGROUND))
                && span.text.contains("+new line")
        }),
        "added diff line should carry addition foreground/background tokens: {added:?}"
    );
    let context = rendered
        .iter()
        .find(|line| line.plain_text().trim() == "context")
        .expect("context diff line");
    assert!(
        context.spans.iter().all(|span| {
            span.token == Token::new(tokens::MARKDOWN_CODE) && span.background.is_none()
        }),
        "context line stays plain code styling: {context:?}"
    );
    assert_eq!(feed_every_boundary(source, 80, &style), rendered);

    let patch = render("```patch\n-old\n+new\n```\n", 80, &style);
    assert!(
        patch
            .iter()
            .flat_map(|line| &line.spans)
            .any(
                |span| span.token == Token::new(tokens::DIFF_REMOVED) && span.text.contains("-old")
            )
    );
    assert!(
        patch
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.token == Token::new(tokens::DIFF_ADDED) && span.text.contains("+new"))
    );
}

#[test]
fn strikethrough_and_task_lists_use_existing_style_semantics() {
    let style = MarkdownStyle::default();
    let strike_source = "before ~~strike~~ after\n";
    let rendered = render(strike_source, 80, &style);
    assert_eq!(to_plain_lines(&rendered), vec!["before strike after"]);
    let strike = rendered
        .iter()
        .flat_map(|line| &line.spans)
        .find(|span| span.text == "strike")
        .expect("strike span");
    assert_eq!(strike.attributes, Attributes::dim());
    assert_eq!(feed_every_boundary(strike_source, 80, &style), rendered);

    let task_source = "- [ ] open\n- [x] done\n";
    let rendered = render(task_source, 80, &style);
    assert_eq!(
        to_plain_lines(&rendered),
        vec!["• [ ] open", "• [x] done"],
        "task items retain the conventional visible checkbox fallback"
    );
    assert_eq!(feed_every_boundary(task_source, 80, &style), rendered);
}
