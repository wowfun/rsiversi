use super::*;
use rsi_pty_protocol::Appearance;

#[test]
fn palette_and_title_updates_are_atomic_at_every_utf8_and_terminator_boundary() {
    let input = concat!(
        "a\x1b]0;old\x07",
        "\u{9d}2;Shell 界🚀\u{9c}",
        "\x1b]4;0;#f00;255;RGB:ffff/0000/8888;12;#abc123456\x1b\\",
        "\x1b]10;#112233;rgb:0/f/0;#ffff0000aaaa\x07b"
    );
    for cut in 0..=input.len() {
        let mut filter = filter::Filter::default();
        let bytes = input.as_bytes();
        let mut visible = filter.feed(&bytes[..cut]).into_owned();
        visible.push_str(&filter.feed(&bytes[cut..]));
        assert_eq!(visible, "ab", "cut {cut}");
        let appearance = filter.appearance.as_ref().unwrap();
        assert_eq!(appearance.title.as_deref(), Some("Shell 界🚀"));
        assert_eq!(appearance.palette[&0], [240, 0, 0]);
        assert_eq!(appearance.palette[&255], [255, 0, 136]);
        assert_eq!(appearance.palette[&12], [0xab, 0x12, 0x45]);
        assert_eq!(appearance.foreground, Some([17, 34, 51]));
        assert_eq!(appearance.background, Some([0, 255, 0]));
        assert_eq!(appearance.cursor, Some([255, 0, 170]));
        assert!(filter.feed(b"\x1b]104;0;12\x07\x1b]110\x07").is_empty());
        let appearance = filter.appearance.as_ref().unwrap();
        assert_eq!(appearance.palette.len(), 1);
        assert_eq!(appearance.foreground, None);
        assert!(
            filter
                .feed(b"\x1b]104\x07\x1b]111;\x07\x1b]112\x07\x1b]2;\x07")
                .is_empty()
        );
        assert_eq!(filter.appearance, Some(Appearance::default()));
    }
}

#[test]
fn only_a_different_valid_title_or_an_explicit_empty_value_updates_followers() {
    let mut filter = filter::Filter::default();
    assert!(filter.feed(b"\x1b]2;title\x07").is_empty());
    assert!(filter.changed);
    for ignored in [
        "\x1b]0;title\x07",
        "\x1b]2\x07",
        "\x1b]0\x07",
        &format!("\x1b]2;{}\x07", "x".repeat(121)),
    ] {
        assert!(filter.feed(ignored.as_bytes()).is_empty());
        assert!(!filter.changed);
        assert_eq!(
            filter.appearance.as_ref().unwrap().title.as_deref(),
            Some("title")
        );
    }
    assert!(filter.feed(b"\x1b]0;\x07").is_empty());
    assert!(filter.changed);
    assert_eq!(filter.appearance.unwrap().title, None);
}

#[test]
fn clipboard_hyperlink_color_query_invalid_utf8_and_unterminated_commands_never_change_state() {
    let mut filter = filter::Filter::default();
    for bytes in [
        b"\x1b]52;c;ZWNoBw==\x07".as_slice(),
        b"\x1b]8;;https://invalid.test\x1b\\",
        b"\x1b]10;?\x07",
        b"\x1b]4;1;#001122;2;?\x07",
        b"\x1b]4;256;#fff\x07",
        b"\x1b]4;+1;#fff\x07",
        b"\x1b]10;rgb:+1/ff/00\x07",
        b"\x1b]10;#ffzzff\x07",
        b"\x1b]10;#abcdef;rgb:f/ff/0\x07",
        b"\x1b]12;#fff;#fff\x07",
        b"\x1b]11;red\x07",
        b"\x1b]0;x\xf0\x9f\x1b\\",
        b"\x1b]2;hidden\x1b[32mtext\x07",
        b"\x1b]2;line\nbreak\x07",
        b"\x1b]2;discarded\x18",
        b"\x1b]2;discarded\x1a",
        b"\x1b]2;\x1b\x07",
        b"\x1b]0;\xc2\x80\x07",
        b"\x1b]0;incomplete",
    ] {
        for byte in bytes {
            assert!(filter.feed(&[*byte]).is_empty());
            assert!(!filter.changed);
            assert!(filter.appearance.is_none());
        }
    }
    assert_eq!(filter.feed(b"\x18visible"), "visible");
    for length in [121, 8193] {
        let oversized = format!("\x1b]2;{}\x07", "x".repeat(length));
        assert!(filter.feed(oversized.as_bytes()).is_empty());
        assert!(filter.appearance.is_none());
    }
}

#[tokio::test]
async fn zero_byte_changes_reach_every_follower_and_reattach_without_replaying_text() {
    let (scope, term, _) = fixture();
    let second = term.attach().unwrap();
    let mut output = scope.output("pty".into(), "writer".into(), 1, 0, false);
    let cursor = output.next().await.unwrap().unwrap().next_cursor;
    let initial = term.read(&second.id, 1, 0, false).await.unwrap();
    let mut pending = output.next();
    assert!(futures_util::poll!(&mut pending).is_pending());
    term.feed(b"\x1b]2;Shell\x07\x1b]11;#123456\x07").unwrap();
    let update = tokio::time::timeout(Duration::from_secs(1), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(update.cursor, cursor);
    assert_eq!(update.next_cursor, cursor);
    assert!(update.text.is_empty());
    assert_eq!(
        update.appearance.as_ref().unwrap().title.as_deref(),
        Some("Shell")
    );
    let other = term
        .read(&second.id, 1, initial.next_cursor, true)
        .await
        .unwrap();
    assert_eq!(other.appearance, update.appearance);
    term.feed(b"\x1b]2;Shell\x07\x1b]52;c;ignored\x07visible")
        .unwrap();
    let visible = output.next().await.unwrap().unwrap();
    assert_eq!(visible.text, "visible");
    assert!(visible.appearance.is_none());
    drop(output);
    let mut resumed = scope.output("pty".into(), "writer".into(), 1, visible.next_cursor, true);
    let fresh = resumed.next().await.unwrap().unwrap();
    assert_eq!(fresh.appearance, update.appearance);
    assert!(fresh.text.is_empty());
    term.feed(b"\x1b]2;\x07\x1b]111\x07").unwrap();
    let cleared = resumed.next().await.unwrap().unwrap();
    assert_eq!(cleared.appearance, Some(Appearance::default()));
    scope.retire().await.unwrap();
}
