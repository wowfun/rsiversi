//! Parse a complete OSC into display-only typed overrides. No command writes to the PTY.
use rsi_pty_protocol::Appearance;

fn index(value: &str) -> Option<u8> {
    if value.starts_with('+') {
        return None;
    }
    value.parse().ok()
}

fn channel(text: &str) -> Option<u32> {
    if !(1..=4).contains(&text.len()) || text.starts_with('+') {
        return None;
    }
    u32::from_str_radix(text, 16).ok()
}

// XParseColor takes the most significant bits of hash colors. rgb: scales
// each channel across the available intensity range, including one-digit colors.
#[expect(
    clippy::cast_possible_truncation,
    reason = "A validated 4- to 16-bit channel is shifted or scaled into 0..=255."
)]
fn color(value: &str) -> Option<[u8; 3]> {
    let mut rgb = [0; 3];
    if let Some(hex) = value.strip_prefix('#') {
        if !matches!(hex.len(), 3 | 6 | 9 | 12) || !hex.is_ascii() {
            return None;
        }
        let width = hex.len() / 3;
        for (n, dest) in rgb.iter_mut().enumerate() {
            let raw = channel(&hex[n * width..(n + 1) * width])?;
            *dest = ((raw << 8) >> (width * 4)) as u8;
        }
    } else {
        let (name, values) = value.split_once(':')?;
        if !name.eq_ignore_ascii_case("rgb") {
            return None;
        }
        let mut fields = values.split('/');
        let width = fields.clone().next()?.len();
        for dest in &mut rgb {
            let field = fields.next()?;
            if field.len() != width {
                return None;
            }
            let raw = channel(field)?;
            let max = (1 << (width * 4)) - 1;
            *dest = ((raw * 255 + max / 2) / max) as u8;
        }
        if fields.next().is_some() {
            return None;
        }
    }
    Some(rgb)
}

fn special(appearance: &mut Appearance, index: usize) -> &mut Option<[u8; 3]> {
    match index {
        0 => &mut appearance.foreground,
        1 => &mut appearance.background,
        _ => &mut appearance.cursor,
    }
}

/// The entire command must be well-formed before the first override changes.
pub(super) fn apply(state: &mut Appearance, command: &str) -> Option<bool> {
    let (code, data) = command.split_once(';').unwrap_or((command, ""));
    match code {
        "0" | "2" if command.len() > code.len() => {
            if state.title.as_deref().unwrap_or_default() == data {
                return Some(false);
            }
            if !Appearance::valid_title(data) {
                return None;
            }
            state.title = (!data.is_empty()).then(|| data.into());
            Some(true)
        }
        "4" => {
            let mut fields = data.split(';');
            let mut colors = Vec::new();
            while let Some(n) = fields.next() {
                colors.push((index(n)?, color(fields.next()?)?));
            }
            let mut changed = false;
            for (n, rgb) in colors {
                changed |= state.palette.insert(n, rgb) != Some(rgb);
            }
            Some(changed)
        }
        "104" if data.is_empty() => {
            let changed = !state.palette.is_empty();
            state.palette.clear();
            Some(changed)
        }
        "104" => {
            let indices = data.split(';').map(index).collect::<Option<Vec<_>>>()?;
            let mut changed = false;
            for n in indices {
                changed |= state.palette.remove(&n).is_some();
            }
            Some(changed)
        }
        "10" | "11" | "12" => {
            let start = usize::from(code.as_bytes()[1] - b'0');
            let mut colors = [None; 3];
            for (i, value) in data.split(';').enumerate() {
                *colors.get_mut(start + i)? = Some(color(value)?);
            }
            let mut changed = false;
            for (n, value) in colors.into_iter().enumerate() {
                if let Some(rgb) = value {
                    changed |= special(state, n).replace(rgb) != Some(rgb);
                }
            }
            Some(changed)
        }
        "110" | "111" | "112" if data.is_empty() => Some(
            special(state, usize::from(code.as_bytes()[2] - b'0'))
                .take()
                .is_some(),
        ),
        _ => None,
    }
}
