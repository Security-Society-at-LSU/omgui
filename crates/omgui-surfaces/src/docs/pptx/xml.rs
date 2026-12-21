use crate::docs::ooxml::{XmlResult, xml_reader};
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

const SUPPORTED_CHOICES: &[&str] = &["p14", "p15", "p159", "p16", "a15", "a16", "asvg"];

pub(crate) const UNSUPPORTED: &str = "_unsupported";

pub(crate) const MAX_DEPTH: usize = 512;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn rel_attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.split_once(':').is_some_and(|(_, l)| l == local))
            .map(|(_, v)| v.as_str())
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn num(&self, name: &str) -> Option<f64> {
        self.attr(name)?.trim().parse().ok()
    }

    pub fn percent(&self, name: &str, fallback: f32) -> f32 {
        self.num(name).map_or(fallback, |v| v as f32 / 100_000.0)
    }

    pub fn uint(&self, name: &str) -> Option<u32> {
        self.int(name).map(|v| v.max(0) as u32)
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| matches!(v, "1" | "true" | "on"))
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl DoubleEndedIterator<Item = &'a Node> + Clone + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    pub fn items<'a>(&'a self, list: &'a str, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.child(list).into_iter().flat_map(move |node| node.all(name))
    }

    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }

    pub fn find(&self, name: &str) -> Option<&Node> {
        self.children.iter().find_map(|c| if c.name == name { Some(c) } else { c.find(name) })
    }

    pub fn descendants<'a>(&'a self, name: &'a str, out: &mut Vec<&'a Node>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.descendants(name, out);
        }
    }
}

fn element(e: &BytesStart<'_>) -> XmlResult<Node> {
    let qname = e.name();
    let full: &str = qname.into_inner();
    let name = full.rsplit(':').next().unwrap_or(full).to_owned();
    let mut attrs = Vec::new();
    for attr in e.attributes().with_checks(false) {
        let attr = attr.map_err(|err| err.to_string())?;
        let key = attr.key.into_inner().to_owned();
        let value = attr.normalized_value(XmlVersion::Implicit1_0).map_err(|err| err.to_string())?.into_owned();
        attrs.push((key, value));
    }
    Ok(Node { name, attrs, children: Vec::new(), text: String::new() })
}

fn adopt(parent: &mut Node, node: Node) {
    if node.name != "AlternateContent" {
        parent.children.push(node);
        return;
    }
    for branch in node.children {
        if branch.name == "Choice" {
            let requires = branch.attr("Requires").unwrap_or_default();
            if !requires.split_whitespace().all(|p| SUPPORTED_CHOICES.contains(&p)) {
                parent.children.push(Node {
                    name: UNSUPPORTED.to_owned(),
                    attrs: vec![("requires".to_owned(), requires.to_owned())],
                    ..Node::default()
                });
                continue;
            }
        } else if branch.name != "Fallback" {
            continue;
        }
        parent.children.extend(branch.children);
        break;
    }
}

pub(crate) fn parse(xml: &str) -> XmlResult<Node> {
    let mut reader = xml_reader(xml);
    let mut stack = vec![Node::default()];
    loop {
        let top = stack.last_mut().ok_or("unbalanced XML")?;
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH {
                    return Err(format!("XML nested deeper than {MAX_DEPTH} elements"));
                }
                stack.push(element(&e)?);
            }
            Event::Empty(e) => adopt(top, element(&e)?),
            Event::End(_) => {
                let node = stack.pop().ok_or("unbalanced XML")?;
                adopt(stack.last_mut().ok_or("unbalanced end tag")?, node);
            }
            Event::Text(t) => top.text.push_str(&t.xml10_content()),
            Event::CData(t) => top.text.push_str(&t),
            Event::GeneralRef(r) => match r.resolve_char_ref().map_err(|e| e.to_string())? {
                Some(c) => top.text.push(c),
                None => top.text.push_str(quick_xml::escape::resolve_predefined_entity(&r)
                    .ok_or_else(|| format!("unknown entity &{};", &*r))?),
            },
            Event::Eof => break,
            _ => {}
        }
    }
    let mut document = stack.pop().filter(|_| stack.is_empty()).ok_or("unclosed element at end of XML")?;
    document.children.pop().ok_or_else(|| "no root element".to_owned())
}

#[cfg(test)]
mod tests;
