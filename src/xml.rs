//! 极简 XML 树：保留元素名、属性名（含前缀）、文本、CDATA、注释与处理指令，
//! 读写两端都不做任何命名空间改写，适合直接编辑 OOXML 部件。

use std::fmt::Write as _;

use anyhow::{Context, Result};
use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Debug, Clone)]
pub struct Element {
    /// 带前缀的限定名，如 `w:p`
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum Node {
    Element(Element),
    Text(String),
    Comment(String),
    CData(String),
    PI(String),
}

impl Element {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn attr(mut self, k: &str, v: impl Into<String>) -> Self {
        self.attrs.push((k.to_string(), v.into()));
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        if let Some(slot) = self.attrs.iter_mut().find(|(k, _)| k == key) {
            slot.1 = value;
        } else {
            self.attrs.push((key.to_string(), value));
        }
    }

    pub fn is(&self, name: &str) -> bool {
        self.name == name
    }

    /// 去掉前缀后的本地名，如 `w:p` -> `p`
    pub fn local_name(&self) -> &str {
        match self.name.rsplit_once(':') {
            Some((_, local)) => local,
            None => &self.name,
        }
    }

    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    /// 直接子元素的文本拼接（不递归）
    pub fn direct_text(&self) -> String {
        let mut out = String::new();
        for c in &self.children {
            if let Node::Text(t) = c {
                out.push_str(t);
            }
        }
        out
    }

    pub fn set_text(&mut self, text: &str) {
        self.children.clear();
        self.children.push(Node::Text(text.to_string()));
    }
}

/// 解析一个 XML 部件。
pub fn parse(data: &[u8]) -> Result<Element> {
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(false);
    reader.config_mut().expand_empty_elements = true;

    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut buf = Vec::new();

    loop {
        let event = reader
            .read_event_into(&mut buf)
            .context("XML 解析失败（格式错误）")?;
        match event {
            Event::Start(e) => {
                let mut el = Element::new(String::from_utf8_lossy(e.name().as_ref()).into_owned());
                for attr in e.attributes().with_checks(false) {
                    let attr = attr.context("XML 属性解析失败")?;
                    let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .context("XML 属性值解码失败")?
                        .into_owned();
                    el.attrs.push((key, value));
                }
                stack.push(el);
            }
            Event::End(_) => {
                let el = stack.pop().context("XML 结构不平衡")?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(Node::Element(el)),
                    None => {
                        root.get_or_insert(el);
                    }
                }
            }
            Event::Empty(e) => {
                // expand_empty_elements 已关闭该分支，这里兜底
                let mut el = Element::new(String::from_utf8_lossy(e.name().as_ref()).into_owned());
                for attr in e.attributes().with_checks(false) {
                    let attr = attr?;
                    el.attrs.push((
                        String::from_utf8_lossy(attr.key.as_ref()).into_owned(),
                        attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                            .into_owned(),
                    ));
                }
                match stack.last_mut() {
                    Some(parent) => parent.children.push(Node::Element(el)),
                    None => {
                        root.get_or_insert(el);
                    }
                }
            }
            Event::Text(e) => {
                let text = e.decode().context("XML 文本解码失败")?.into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(text));
                }
            }
            Event::GeneralRef(e) => {
                let text = resolve_ref(&e);
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(text));
                }
            }
            Event::CData(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::CData(
                        String::from_utf8_lossy(e.as_ref()).into_owned(),
                    ));
                }
            }
            Event::Comment(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Comment(
                        String::from_utf8_lossy(e.as_ref()).into_owned(),
                    ));
                }
            }
            Event::PI(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent
                        .children
                        .push(Node::PI(String::from_utf8_lossy(e.as_ref()).into_owned()));
                }
            }
            Event::Decl(_) | Event::DocType(_) => {}
            Event::Eof => break,
        }
        buf.clear();
    }

    root.context("XML 中没有根元素")
}

fn resolve_ref(e: &quick_xml::events::BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = e.resolve_char_ref() {
        return ch.to_string();
    }
    let Ok(name) = e.decode() else {
        return String::new();
    };
    match name.as_ref() {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        other => format!("&{other};"),
    }
}

/// 序列化为带 XML 声明的字节流。
pub fn to_bytes(root: &Element) -> Vec<u8> {
    let mut out = String::with_capacity(4096);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n");
    write_element(root, &mut out);
    out.into_bytes()
}

fn write_element(el: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        escape_attr(v, out);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for child in &el.children {
        match child {
            Node::Element(e) => write_element(e, out),
            Node::Text(t) => escape_text(t, out),
            Node::Comment(c) => {
                let _ = write!(out, "<!--{c}-->");
            }
            Node::CData(c) => {
                let _ = write!(out, "<![CDATA[{c}]]>");
            }
            Node::PI(p) => {
                let _ = write!(out, "<?{p}?>");
            }
        }
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push('>');
}

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_preserves_prefixes_and_text() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://x"><w:body><w:p w:rsidR="00AB"><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> hi &amp; 你好 </w:t></w:r></w:p></w:body></w:document>"#;
        let root = parse(xml.as_bytes()).unwrap();
        assert_eq!(root.name, "w:document");
        let body = root.child_elements().next().unwrap();
        assert_eq!(body.name, "w:body");
        let p = body.child_elements().next().unwrap();
        assert_eq!(p.get("w:rsidR"), Some("00AB"));

        let out = String::from_utf8(to_bytes(&root)).unwrap();
        assert!(out.contains(r#"w:rsidR="00AB""#));
        assert!(out.contains("hi &amp; 你好"));
        assert!(out.contains(r#"xml:space="preserve""#));
        // 重新解析应当等价
        let again = parse(out.as_bytes()).unwrap();
        assert_eq!(again.name, "w:document");
    }

    #[test]
    fn escapes_special_chars() {
        let mut el = Element::new("w:t");
        el.set_text("a<b>&c");
        let out = String::from_utf8(to_bytes(&el)).unwrap();
        assert!(out.contains("a&lt;b&gt;&amp;c"));
    }

    #[test]
    fn char_refs_are_resolved() {
        let root = parse(b"<a>&#65;&#x4F60;&amp;&lt;</a>").unwrap();
        assert_eq!(root.direct_text(), "A你&<");
    }
}
