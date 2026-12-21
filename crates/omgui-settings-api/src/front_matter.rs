use omgui_util_api::error::{Errc, Result, fail};

pub struct FrontMatter<'a> {
    pub open: &'a str,
    pub close: &'a str,
    pub crlf: bool,
    pub front: String,
    pub body: &'a str,
}

pub fn split_front_matter(text: &str) -> Result<FrontMatter<'_>> {
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next().filter(|l| l.trim_end() == "---") else {
        return fail(Errc::Parse, "agent file: the first line must be `---`");
    };
    let mut offset = open.len();
    for close in lines {
        if close.trim_end() == "---" {
            let crlf = open.ends_with("\r\n");
            let front = &text[open.len()..offset];
            let front = if crlf { front.replace("\r\n", "\n") } else { front.to_owned() };
            return Ok(FrontMatter { open, close, crlf, front, body: &text[offset + close.len()..] });
        }
        offset += close.len();
    }
    fail(Errc::Parse, "agent file: the frontmatter is not closed by a `---` line")
}
