//! 文本块对齐与差异标记的核心算法。
//!
//! 两种粒度：
//! * [`Granularity::Block`]：整块（段落 / 单元格 / 行）标记；
//! * [`Granularity::Token`]：块内再做词元级对比，只标记真正不同的片段。

use std::ops::Range;

use similar::capture_diff_slices;
use similar::{Algorithm, DiffOp, TextDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 两边完全一致
    Same,
    /// 两边都有，但内容不同
    Modified,
    /// 只有主文件有（副文件缺失）
    OnlyMaster,
    /// 只有副文件有（副文件多出来的）
    OnlySecondary,
}

#[derive(Debug, Clone, Default)]
pub struct BlockChange {
    pub kind: Kind,
    pub master: Option<usize>,
    pub secondary: Option<usize>,
    /// 需要在副文件文本中着色的字符区间（char 索引，左闭右开）
    pub marks: Vec<Range<usize>>,
    /// 主文件中对应的差异字符区间（用于报告）
    pub master_marks: Vec<Range<usize>>,
}

impl Default for Kind {
    fn default() -> Self {
        Kind::Same
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Granularity {
    /// 词元级：只标记块内不同的词/字
    #[default]
    Token,
    /// 块级：整块标记
    Block,
}

impl std::str::FromStr for Granularity {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "token" | "word" | "char" => Ok(Granularity::Token),
            "block" | "line" | "paragraph" | "cell" => Ok(Granularity::Block),
            _ => Err(format!("未知粒度: {s}（可选: token / block）")),
        }
    }
}

/// 以“块”为单位对齐主文件与副文件，返回按副文件顺序（含插入的仅主文件块）排列的变更序列。
pub fn align_blocks(
    master: &[String],
    secondary: &[String],
    gran: Granularity,
) -> Vec<BlockChange> {
    let old: Vec<&str> = master.iter().map(String::as_str).collect();
    let new: Vec<&str> = secondary.iter().map(String::as_str).collect();
    let ops = capture_diff_slices(Algorithm::Patience, &old, &new);

    let mut out: Vec<BlockChange> = Vec::new();
    for op in ops {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                for k in 0..len {
                    out.push(BlockChange {
                        kind: Kind::Same,
                        master: Some(old_index + k),
                        secondary: Some(new_index + k),
                        marks: Vec::new(),
                        master_marks: Vec::new(),
                    });
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for k in 0..old_len {
                    out.push(BlockChange {
                        kind: Kind::OnlyMaster,
                        master: Some(old_index + k),
                        secondary: None,
                        marks: Vec::new(),
                        master_marks: vec![0..char_len(&master[old_index + k])],
                    });
                }
            }
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for k in 0..new_len {
                    out.push(BlockChange {
                        kind: Kind::OnlySecondary,
                        master: None,
                        secondary: Some(new_index + k),
                        marks: vec![0..char_len(&secondary[new_index + k])],
                        master_marks: Vec::new(),
                    });
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let paired = old_len.min(new_len);
                for k in 0..paired {
                    let (m_marks, s_marks) = match gran {
                        Granularity::Block => (
                            vec![0..char_len(&master[old_index + k])],
                            vec![0..char_len(&secondary[new_index + k])],
                        ),
                        Granularity::Token => {
                            diff_marks(&master[old_index + k], &secondary[new_index + k])
                        }
                    };
                    out.push(BlockChange {
                        kind: Kind::Modified,
                        master: Some(old_index + k),
                        secondary: Some(new_index + k),
                        marks: s_marks,
                        master_marks: m_marks,
                    });
                }
                for k in paired..old_len {
                    out.push(BlockChange {
                        kind: Kind::OnlyMaster,
                        master: Some(old_index + k),
                        secondary: None,
                        marks: Vec::new(),
                        master_marks: vec![0..char_len(&master[old_index + k])],
                    });
                }
                for k in paired..new_len {
                    out.push(BlockChange {
                        kind: Kind::OnlySecondary,
                        master: None,
                        secondary: Some(new_index + k),
                        marks: vec![0..char_len(&secondary[new_index + k])],
                        master_marks: Vec::new(),
                    });
                }
            }
        }
    }
    out
}

/// 对两段文本做词元级对比，返回 (主文件差异区间, 副文件差异区间)。
pub fn diff_marks(master: &str, secondary: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let old_tokens = tokenize(master);
    let new_tokens = tokenize(secondary);
    let old_refs: Vec<&str> = old_tokens.iter().map(|t| t.text.as_str()).collect();
    let new_refs: Vec<&str> = new_tokens.iter().map(|t| t.text.as_str()).collect();

    let diff = TextDiff::from_slices(&old_refs, &new_refs);
    let mut master_marks = Vec::new();
    let mut secondary_marks = Vec::new();

    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Equal => {}
            similar::ChangeTag::Delete => {
                if let Some(i) = change.old_index() {
                    let t = &old_tokens[i];
                    master_marks.push(t.start..t.end);
                }
            }
            similar::ChangeTag::Insert => {
                if let Some(i) = change.new_index() {
                    let t = &new_tokens[i];
                    secondary_marks.push(t.start..t.end);
                }
            }
        }
    }

    (merge_ranges(master_marks), merge_ranges(secondary_marks))
}

/// 把文本切分为词元：连续的 ASCII 字母数字/下划线算一个词，CJK 字符单字一个词，空白整体跳过。
struct Token {
    text: String,
    start: usize,
    end: usize,
}

fn tokenize(s: &str) -> Vec<Token> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_alphanumeric() || c == '_' {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
        } else {
            i += 1;
        }
        out.push(Token {
            text: chars[start..i].iter().collect(),
            start,
            end: i,
        });
    }
    out
}

pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

pub fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start <= last.end => {
                if r.end > last.end {
                    last.end = r.end;
                }
            }
            _ => out.push(r),
        }
    }
    out
}

/// 将一个长度为 `len` 的块按差异区间切分为若干段，返回 (起点, 终点, 是否标记)。
pub fn segments(len: usize, marks: &[Range<usize>]) -> Vec<(usize, usize, bool)> {
    let marks = merge_ranges(marks.to_vec());
    let mut out = Vec::new();
    let mut pos = 0;
    for m in marks {
        let start = m.start.min(len);
        let end = m.end.min(len);
        if start > pos {
            out.push((pos, start, false));
        }
        if end > start {
            out.push((start, end, true));
        }
        pos = pos.max(end);
    }
    if pos < len {
        out.push((pos, len, false));
    }
    out
}

/// 取文本的 char 区间切片。
pub fn slice_chars(s: &str, range: Range<usize>) -> &str {
    let start = char_to_byte(s, range.start);
    let end = char_to_byte(s, range.end);
    &s[start..end]
}

pub fn char_to_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    let mut count = 0;
    for (byte_idx, _) in s.char_indices() {
        if count == char_idx {
            return byte_idx;
        }
        count += 1;
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_marks_only_changed_words() {
        let (m, s) = diff_marks("甲方应于2024年1月1日付款", "甲方应于2025年3月1日付款");
        assert!(!s.is_empty());
        let marked = s
            .iter()
            .map(|r| slice_chars("甲方应于2025年3月1日付款", r.clone()))
            .collect::<Vec<_>>();
        assert_eq!(marked.concat(), "20253");
        assert!(!m.is_empty());
    }

    #[test]
    fn ascii_words_are_tokens() {
        let (_, s) = diff_marks("hello world foo", "hello brave world foo");
        assert_eq!(s.len(), 1);
        assert_eq!(slice_chars("hello brave world foo", s[0].clone()), "brave");
    }

    #[test]
    fn alignment_pairs_replacements() {
        let master = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let secondary = vec![
            "a".to_string(),
            "x".to_string(),
            "c".to_string(),
            "d".to_string(),
        ];
        let changes = align_blocks(&master, &secondary, Granularity::Token);
        let kinds: Vec<Kind> = changes.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            vec![Kind::Same, Kind::Modified, Kind::Same, Kind::OnlySecondary]
        );
    }

    #[test]
    fn segments_split_correctly() {
        assert_eq!(
            segments(10, &[2..5, 5..7]),
            vec![(0, 2, false), (2, 7, true), (7, 10, false)]
        );
        assert_eq!(segments(3, &[]), vec![(0, 3, false)]);
    }
}
