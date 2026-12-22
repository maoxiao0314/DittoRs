/// Convert a complete CSS color literal to packed RRGGBBAA.
pub fn parse(input: &str) -> Option<u32> {
    let input = input.trim();
    if input.len() > 96 {
        return None;
    }
    if let Some(hex) = input.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = match hex.len() {
            3 | 4 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            6 | 8 => hex.into(),
            _ => return None,
        };
        let bits = u32::from_str_radix(&value, 16).ok()?;
        return Some(if value.len() == 6 {
            (bits << 8) | 255
        } else {
            bits
        });
    }
    let lower = input.to_ascii_lowercase();
    let (name, args) = lower.strip_suffix(')')?.split_once('(')?;
    let parts: Vec<_> = if args.contains(',') {
        args.split(',').map(str::trim).collect()
    } else {
        args.split_ascii_whitespace()
            .filter(|s| *s != "/")
            .collect()
    };
    let [a, b, c, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let alpha = match rest {
        [] => 1.0,
        [s] => fraction(s, 1.0)?,
        _ => return None,
    };
    let [r, g, b] = match name {
        "rgb" | "rgba" => [fraction(a, 255.)?, fraction(b, 255.)?, fraction(c, 255.)?],
        "hsl" | "hsla" => {
            let h = a
                .trim_end_matches("deg")
                .parse::<f32>()
                .ok()?
                .rem_euclid(360.)
                / 30.;
            if !h.is_finite() || !b.ends_with('%') || !c.ends_with('%') {
                return None;
            }
            let l = fraction(c, 100.)?;
            let chroma = fraction(b, 100.)? * l.min(1. - l);
            [0., 8., 4.].map(|n| {
                let k = (n + h) % 12.;
                l - chroma * (k - 3.).min(9. - k).clamp(-1., 1.)
            })
        }
        _ => return None,
    };
    Some(u32::from_be_bytes(
        [r, g, b, alpha].map(|v| (v * 255.).round() as u8),
    ))
}

fn fraction(s: &str, max: f32) -> Option<f32> {
    let (s, max) = s.strip_suffix('%').map_or((s, max), |s| (s, 100.));
    let value = s.parse::<f32>().ok()? / max;
    (0.0..=1.0).contains(&value).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_hex_rgb_hsl_and_alpha_recognize_whole_literals() {
        for input in [
            "#0f0",
            "#00FF00ff",
            " RGB(0, 255, 0) ",
            "hsl(-240deg 100% 50%)",
        ] {
            assert_eq!(parse(input), Some(0x00ff00ff), "{input}");
        }
        assert_eq!(parse("rgb(100% 0 0 / 50%)"), Some(0xff000080));
        assert_eq!(parse("hsla(240, 100%, 50%, 0.5)"), Some(0x0000ff80));
        assert_eq!(parse("#fac8"), Some(0xffaacc88));
        for input in [
            "#not",
            "note #abc",
            "#fe",
            "rgb(1,256,0)",
            "hsl(NaN 1% 2%)",
            "ignored(0,0,0)",
        ] {
            assert_eq!(parse(input), None);
        }
    }
}
