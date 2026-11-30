//! 颜色 / 标记样式定义。

use std::fmt;
use std::str::FromStr;

/// 颜色名到各格式所需颜色值的映射。
#[derive(Debug, Clone)]
pub struct ColorSpec {
    /// 规范名称，如 "red"
    pub name: &'static str,
    /// RGB（0-255）
    pub rgb: (u8, u8, u8),
    /// 6 位十六进制，如 "FF0000"
    pub hex: String,
    /// Word 的 w:highlight 取值
    pub word_highlight: &'static str,
}

const PALETTE: &[(&str, (u8, u8, u8), &str)] = &[
    ("red", (0xFF, 0x00, 0x00), "red"),
    ("green", (0x00, 0xB0, 0x3A), "green"),
    ("blue", (0x00, 0x5C, 0xE0), "blue"),
    ("yellow", (0xE6, 0xB8, 0x00), "yellow"),
    ("orange", (0xFF, 0x8C, 0x00), "yellow"),
    ("purple", (0x80, 0x00, 0xC0), "magenta"),
    ("magenta", (0xC0, 0x00, 0xA0), "magenta"),
    ("cyan", (0x00, 0x99, 0xCC), "cyan"),
    ("gray", (0x59, 0x59, 0x59), "darkGray"),
    ("grey", (0x59, 0x59, 0x59), "darkGray"),
];

impl ColorSpec {
    pub fn parse(name: &str) -> Result<Self, String> {
        let key = name.trim().to_ascii_lowercase();
        let key = match key.as_str() {
            "darkred" => "red",
            "darkgreen" => "green",
            "darkblue" => "blue",
            other => other,
        };
        PALETTE
            .iter()
            .find(|(n, _, _)| *n == key)
            .map(|(n, rgb, hl)| ColorSpec {
                name: n,
                rgb: *rgb,
                hex: format!("{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2),
                word_highlight: hl,
            })
            .ok_or_else(|| {
                format!("未知颜色: {name}（可选: red, green, blue, yellow, orange, purple, magenta, cyan, gray）")
            })
    }

    /// xlsx 使用的 ARGB 字符串（不透明）。
    pub fn argb(&self) -> String {
        format!("FF{}", self.hex)
    }

    /// 同色系的浅色填充（向白色混合 88%），用于单元格底色。
    pub fn tint_hex(&self) -> String {
        fn mix(c: u8) -> u8 {
            (c as u16 + (255 - c as u16) * 88 / 100) as u8
        }
        format!(
            "{:02X}{:02X}{:02X}",
            mix(self.rgb.0),
            mix(self.rgb.1),
            mix(self.rgb.2)
        )
    }

    pub fn tint_argb(&self) -> String {
        format!("FF{}", self.tint_hex())
    }

    /// PDF 颜色分量（0.0-1.0），偏浅以便不遮挡原文。
    pub fn pdf_rgb(&self) -> [f32; 3] {
        fn mix(c: u8) -> f32 {
            let c = c as f32 / 255.0;
            c + (1.0 - c) * 0.25
        }
        [mix(self.rgb.0), mix(self.rgb.1), mix(self.rgb.2)]
    }

    pub fn bold_pdf_rgb(&self) -> [f32; 3] {
        [
            self.rgb.0 as f32 / 255.0,
            self.rgb.1 as f32 / 255.0,
            self.rgb.2 as f32 / 255.0,
        ]
    }
}

impl fmt::Display for ColorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.hex)
    }
}

/// 标记方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StyleKind {
    /// 只加高亮底纹
    Highlight,
    /// 只改字体颜色
    Font,
    /// 两者都加
    #[default]
    Both,
}

impl StyleKind {
    pub fn use_highlight(self) -> bool {
        matches!(self, StyleKind::Highlight | StyleKind::Both)
    }

    pub fn use_font(self) -> bool {
        matches!(self, StyleKind::Font | StyleKind::Both)
    }
}

impl FromStr for StyleKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "highlight" | "bg" | "background" => Ok(StyleKind::Highlight),
            "font" | "text" | "color" => Ok(StyleKind::Font),
            "both" | "all" => Ok(StyleKind::Both),
            _ => Err(format!("未知样式: {s}（可选: highlight / font / both）")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_colors() {
        let red = ColorSpec::parse("Red").unwrap();
        assert_eq!(red.hex, "FF0000");
        assert_eq!(red.argb(), "FFFF0000");
        assert_eq!(red.word_highlight, "red");
        assert!(ColorSpec::parse("chartreuse").is_err());
    }

    #[test]
    fn tint_is_lighter() {
        let red = ColorSpec::parse("red").unwrap();
        assert_eq!(red.tint_hex(), "FFE0E0");
    }
}
