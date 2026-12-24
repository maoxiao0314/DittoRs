fn hex_nibble(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some(u32::from(b - b'0')),
        b'a'..=b'f' => Some(u32::from(b - b'a' + 10)),
        b'A'..=b'F' => Some(u32::from(b - b'A' + 10)),
        _ => None,
    }
}

/// Convert a complete CSS color literal to packed RRGGBBAA.
pub fn parse(input: &str) -> Option<u32> {
    let input = input.trim();
    if input.len() > 96 {
        return None;
    }
    if let Some(hex) = input.strip_prefix('#') {
        let bytes = hex.as_bytes();
        return match bytes.len() {
            3 | 4 => {
                let mut acc = 0u32;
                for &b in bytes {
                    let n = hex_nibble(b)?;
                    acc = (acc << 8) | (n << 4) | n;
                }
                Some(if bytes.len() == 3 {
                    (acc << 8) | 255
                } else {
                    acc
                })
            }
            6 | 8 => {
                let mut acc = 0u32;
                for &b in bytes {
                    acc = (acc << 4) | hex_nibble(b)?;
                }
                Some(if bytes.len() == 6 {
                    (acc << 8) | 255
                } else {
                    acc
                })
            }
            _ => None,
        };
    }
    if !input.is_ascii() {
        return None;
    }
    let mut buf = [0u8; 96];
    let lower_bytes = &mut buf[..input.len()];
    lower_bytes.copy_from_slice(input.as_bytes());
    lower_bytes.make_ascii_lowercase();
    let lower = std::str::from_utf8(lower_bytes).ok()?;
    let (name, args) = lower.strip_suffix(')')?.split_once('(')?;
    let (parts, alpha) = if args.contains(',') {
        let mut fields = args.split(',').map(str::trim);
        let parts = [fields.next()?, fields.next()?, fields.next()?];
        let alpha = fields.next();
        if fields.next().is_some() {
            return None;
        }
        (parts, alpha)
    } else {
        let (channels, alpha) = args
            .split_once('/')
            .map_or((args, None), |(v, a)| (v, Some(a.trim())));
        let mut fields = channels.split_ascii_whitespace();
        let parts = [fields.next()?, fields.next()?, fields.next()?];
        if fields.next().is_some() {
            return None;
        }
        (parts, alpha)
    };
    let [a, b, c] = parts;
    let alpha = fraction(alpha.unwrap_or("1"), 1.0)?;
    let [r, g, b] = match name {
        "rgb" | "rgba" => [fraction(a, 255.)?, fraction(b, 255.)?, fraction(c, 255.)?],
        "hsl" | "hsla" => {
            let h = a
                .strip_suffix("deg")
                .unwrap_or(a)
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

pub fn hex(value: u32) -> String {
    if value as u8 == 255 {
        format!("#{:06X}", value >> 8)
    } else {
        format!("#{value:08X}")
    }
}

fn css(name: &str, channels: String, alpha: u8) -> String {
    if alpha == 255 {
        format!("{name}({channels})")
    } else {
        let opacity = (f64::from(alpha) / 255. * 1000.).round() / 1000.;
        format!("{name}a({channels}, {opacity})")
    }
}

pub fn rgb(value: u32) -> String {
    let [r, g, b, a] = value.to_be_bytes();
    css("rgb", format!("{r}, {g}, {b}"), a)
}

pub fn hsl(value: u32) -> String {
    let [r, g, b, a] = value.to_be_bytes();
    let [r, g, b] = [r, g, b].map(f64::from);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let lightness = (max + min) / 510.;
    let (hue, saturation) = if delta == 0. {
        (0., 0.)
    } else {
        let sector = if max == r {
            ((g - b) / delta).rem_euclid(6.)
        } else if max == g {
            (b - r) / delta + 2.
        } else {
            (r - g) / delta + 4.
        };
        (sector * 60., delta / (255. - (max + min - 255.).abs()))
    };
    let [h, s, l] = [hue, saturation * 100., lightness * 100.].map(|x| (x * 100.).round() / 100.);
    css("hsl", format!("{h}, {s}%, {l}%"), a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_actions_emit_css_and_round_trip_all_channels() {
        assert_eq!(hex(0x00ff00ff), "#00FF00");
        assert_eq!(hex(0x00000008), "#00000008");
        assert_eq!(rgb(0x0000ffff), "rgb(0, 0, 255)");
        assert_eq!(rgb(0xff000080), "rgba(255, 0, 0, 0.502)");
        assert_eq!(hsl(0x00ff00ff), "hsl(120, 100%, 50%)");
        assert_eq!(hsl(0), "hsla(0, 0%, 0%, 0)");
        for value in (0..=255u8).flat_map(|c| {
            [
                u32::from_be_bytes([c, c, c, c]),
                u32::from_be_bytes([c, 0, 255, c]),
                u32::from_be_bytes([255, c, 1, c]),
                u32::from_be_bytes([0, 255, c, c]),
                u32::from_be_bytes([c, c.wrapping_mul(13), c.wrapping_mul(79), c]),
            ]
        }) {
            for s in [hex(value), rgb(value), hsl(value)] {
                assert_eq!(parse(&s), Some(value), "{s}");
            }
        }
    }

    #[test]
    fn rejects_misplaced_alpha_separators_and_repeated_units() {
        for input in [
            "rgb(1 2 3 /)",
            "rgba(1 / 2 3)",
            "rgb(1 2 3 / / 0.2)",
            "hsl(120degdeg 50% 50%)",
            "rgb(1 2 3 0.2)",
        ] {
            assert_eq!(parse(input), None, "{input}");
        }
        assert_eq!(parse("rgb(255 0 0/50%)"), Some(0xff000080));
    }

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
