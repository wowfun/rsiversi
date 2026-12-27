//! A clipboard handle serves the current selection until Desktop drains.
use crate::{error, native_bridge::Bridge};
use base64::{
    engine::general_purpose::{GeneralPurpose, STANDARD},
    write::EncoderStringWriter,
};
use rsi_desktop_bridge::MAX_CLIPBOARD;
use serde_json::Value;
use std::{
    io::{self, Write},
    sync::Arc,
};

pub(super) enum Action {
    Write(String),
    #[cfg(any(target_os = "linux", windows))]
    Paste,
    ReadImage,
}

pub(super) async fn run(owner: &Arc<Bridge>, action: Action) -> Result<Value, String> {
    let bridge = owner.clone();
    owner
        .tasks
        .spawn_blocking(move || {
            let mut slot = bridge.clipboard.lock().expect("clipboard");
            if bridge.stop.is_cancelled() {
                return Err("Desktop is closing".into());
            }
            let clipboard = match &mut *slot {
                Some(clipboard) => clipboard,
                None => slot.insert(arboard::Clipboard::new().map_err(error)?),
            };
            match action {
                Action::Write(text) => clipboard
                    .set_text(text)
                    .map(|()| Value::Null)
                    .map_err(error),
                #[cfg(any(target_os = "linux", windows))]
                Action::Paste => {
                    let text = clipboard.get_text().map_err(error)?;
                    if text.len() > MAX_CLIPBOARD {
                        return Err("Clipboard text exceeds 16 MiB".into());
                    }
                    let mut reply = serde_json::json!({});
                    reply["paste"] = Value::String(text);
                    Ok(reply)
                }
                Action::ReadImage => {
                    let Ok(image) = clipboard.get_image() else {
                        return Ok(Value::Null);
                    };
                    drop(slot);
                    image_reply(&image, MAX_CLIPBOARD)
                }
            }
        })
        .await
        .map_err(error)?
}

// Apply the PNG limit before padding and emit the wire string without an
// intermediate PNG allocation. A failed chunk must also reject the trailer.
struct ClipboardPng {
    remaining: usize,
    text: EncoderStringWriter<'static, GeneralPurpose, String>,
}

impl Write for ClipboardPng {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            self.remaining = 0;
            return Err(io::Error::other("Clipboard image exceeds 16 MiB"));
        }
        self.text.write_all(bytes)?;
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.text.flush()
    }
}

fn image_reply(image: &arboard::ImageData<'_>, limit: usize) -> Result<Value, String> {
    let dimension = |length| {
        u32::try_from(length)
            .ok()
            .filter(|n| (1..=8192).contains(n))
            .ok_or("Clipboard image dimensions exceed bounds")
    };
    let width = dimension(image.width)?;
    let height = dimension(image.height)?;
    let expected = image.width * image.height * 4;
    if expected > 64 * 1024 * 1024 || image.bytes.len() != expected {
        return Err("Clipboard image buffer exceeds bounds or mismatches dimensions".into());
    }
    rsi_counters::observe!(Encoding);
    let mut output = ClipboardPng {
        remaining: limit,
        text: EncoderStringWriter::new(&STANDARD),
    };
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_deflate_compression(png::DeflateCompression::Level(1));
    encoder.set_filter(png::Filter::NoFilter);
    let mut writer = encoder.write_header().map_err(error)?;
    let mut stream = writer.stream_writer().map_err(error)?;
    stream.write_all(&image.bytes).map_err(error)?;
    stream.finish().map_err(error)?;
    writer.finish().map_err(error)?;
    let mut reply = serde_json::json!({"media_type":"image/png", "width":width, "height":height});
    reply["base64"] = Value::String(output.text.into_inner());
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use std::io::Cursor;

    #[test]
    fn partial_clipboard_png_cannot_be_returned_after_a_chunk_exceeds_the_limit() {
        let pixels = (0_u32..64 * 64)
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>();
        let image = arboard::ImageData {
            width: 64,
            height: 64,
            bytes: pixels.into(),
        };
        let reply = image_reply(&image, MAX_CLIPBOARD).unwrap();
        let png = STANDARD.decode(reply["base64"].as_str().unwrap()).unwrap();
        assert!(png.len() > 4096);
        for limit in [4096, png.len() - 16, png.len() - 1] {
            assert!(image_reply(&image, limit).is_err());
        }
    }

    #[test]
    fn clipboard_png_preserves_pixels_and_limits_unpadded_bytes() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 150, 0, 0, 255, 0, 255, 255, 255, 255,
        ];
        let mut image = arboard::ImageData {
            width: 2,
            height: 2,
            bytes: (&rgba[..]).into(),
        };
        let reply = image_reply(&image, MAX_CLIPBOARD).unwrap();
        assert_eq!(reply["media_type"], "image/png");
        assert_eq!(reply["width"], 2);
        assert_eq!(reply["height"], 2);
        let png = STANDARD.decode(reply["base64"].as_str().unwrap()).unwrap();
        assert_eq!(image_reply(&image, png.len()).unwrap(), reply);
        assert!(image_reply(&image, png.len() - 1).is_err());
        assert!(image_reply(&image, png.len() / 2).is_err());
        let mut pixels = [0; 16];
        let header = png::Decoder::new(Cursor::new(png))
            .read_info()
            .unwrap()
            .next_frame(&mut pixels)
            .unwrap();
        assert_eq!((header.width, header.height), (2, 2));
        assert_eq!(pixels, rgba);
        image.width = 0;
        assert!(image_reply(&image, MAX_CLIPBOARD).is_err());
        image.width = 8193;
        assert!(image_reply(&image, MAX_CLIPBOARD).is_err());
        image.width = 1;
        assert!(image_reply(&image, MAX_CLIPBOARD).is_err());
    }
}
