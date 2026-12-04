//! Just enough XML for ONVIF answers: elements by local name (whatever
//! namespace prefix the camera uses), their attributes and text.

/// One element: its start tag (for attributes) and what is between the tags.
#[derive(Clone, Copy, Debug)]
pub struct Element<'a> {
    pub start: &'a str,
    pub inner: &'a str,
}

impl<'a> Element<'a> {
    /// An attribute's value, e.g. `token` of `<trt:Profiles token="p1">`.
    pub fn attr(&self, name: &str) -> Option<String> {
        let mut rest = self.start;
        while let Some(i) = rest.find(name) {
            let before = rest[..i].chars().last();
            let after = &rest[i + name.len()..];
            if matches!(before, Some(c) if c.is_whitespace() || c == ':')
                && let Some(after) = after.trim_start().strip_prefix('=')
            {
                let after = after.trim_start();
                let quote = after.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let v = &after[1..];
                    return v.find(quote).map(|end| unescape(&v[..end]));
                }
            }
            rest = &rest[i + name.len()..];
        }
        None
    }

    /// The text inside, trimmed and unescaped.
    pub fn text(&self) -> String {
        unescape(self.inner.trim())
    }
}

/// The local name of a tag name: `tt:Uri` → `Uri`.
fn local(qname: &str) -> &str {
    qname.rsplit(':').next().unwrap_or(qname)
}

/// All elements with this local name, outermost first (not nested ones
/// inside a match).
pub fn elements<'a>(xml: &'a str, name: &str) -> Vec<Element<'a>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(off) = xml[pos..].find('<') {
        let start = pos + off;
        let rest = &xml[start + 1..];
        if rest.starts_with(['/', '?', '!']) {
            pos = start + 1;
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        let qname = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let after_start = start + 1 + end + 1;
        if local(qname) != name {
            pos = start + 1;
            continue;
        }
        let start_tag = &xml[start..after_start];
        if tag.ends_with('/') {
            out.push(Element { start: start_tag, inner: "" });
            pos = after_start;
            continue;
        }
        // Find the matching end tag (same qualified name, counting nesting).
        let (open, close) = (format!("<{qname}"), format!("</{qname}"));
        let (mut depth, mut i) = (1usize, after_start);
        let mut inner_end = None;
        while depth > 0 {
            let next_open = xml[i..].find(&open).map(|o| i + o);
            let Some(next_close) = xml[i..].find(&close).map(|c| i + c) else { break };
            match next_open {
                Some(o) if o < next_close && xml[o + open.len()..].starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') => {
                    let self_closing = xml[o..].find('>').is_some_and(|e| xml[o..o + e].ends_with('/'));
                    if !self_closing {
                        depth += 1;
                    }
                    i = o + open.len();
                }
                _ => {
                    depth -= 1;
                    if depth == 0 {
                        inner_end = Some(next_close);
                    }
                    i = next_close + close.len();
                }
            }
        }
        let Some(inner_end) = inner_end else { break };
        out.push(Element { start: start_tag, inner: &xml[after_start..inner_end] });
        pos = xml[inner_end..].find('>').map_or(xml.len(), |e| inner_end + e + 1);
    }
    out
}

/// The text of the first element with this local name.
pub fn text(xml: &str, name: &str) -> Option<String> {
    elements(xml, name).first().map(Element::text)
}

pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_elements_whatever_the_prefix() {
        let x = r#"<s:Body><trt:Profiles token="a" fixed="true"><tt:Name>Main</tt:Name>
            <tt:Resolution><tt:Width>1920</tt:Width><tt:Height>1080</tt:Height></tt:Resolution></trt:Profiles>
            <trt:Profiles token='b'><tt:Name>Sub &amp; small</tt:Name><tt:Empty/></trt:Profiles></s:Body>"#;
        let p = elements(x, "Profiles");
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].attr("token").as_deref(), Some("a"));
        assert_eq!(p[1].attr("token").as_deref(), Some("b"));
        assert_eq!(text(p[0].inner, "Width").as_deref(), Some("1920"));
        assert_eq!(text(p[1].inner, "Name").as_deref(), Some("Sub & small"));
        assert_eq!(text(p[1].inner, "Empty").as_deref(), Some(""));
        assert_eq!(text(x, "Missing"), None);
    }

    #[test]
    fn nested_elements_of_the_same_name() {
        let x = "<a:X><a:X>inner</a:X>tail</a:X><b:X/>";
        let e = elements(x, "X");
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].inner, "<a:X>inner</a:X>tail");
        assert_eq!(e[1].inner, "");
    }

    #[test]
    fn attribute_names_must_match_whole() {
        assert!(elements(r#"<p:Profiles token="yes">"#, "Profiles").is_empty()); // no end tag
        let x = r#"<p:Profiles xtoken="no" token="yes"></p:Profiles>"#;
        assert_eq!(elements(x, "Profiles")[0].attr("token").as_deref(), Some("yes"));
    }
}
