use omgui_util_api::error::{Errc, Result, err};

pub struct FrontMatter<'a> {
    pub open: &'a str,
    pub close: &'a str,
    pub crlf: bool,
    pub front: String,
    pub body: &'a str,
}

pub fn split_front_matter(text: &str) -> Result<FrontMatter<'_>> {
    let mut lines = text.split_inclusive('\n').peekable();
    let delimiter = |line: &&str| line.trim_end() == "---";
    let open = lines.next_if(delimiter).ok_or_else(|| err(Errc::Parse, "agent file: the first line must be `---`"))?;
    let mut end = open.len();
    while let Some(line) = lines.next_if(|line| !delimiter(line)) {
        end += line.len();
    }
    let close = lines.next().ok_or_else(|| err(Errc::Parse, "agent file: the frontmatter is not closed by a `---` line"))?;
    let crlf = open.ends_with("\r\n");
    let front = &text[open.len()..end];
    let front = if crlf { front.replace("\r\n", "\n") } else { front.to_owned() };
    Ok(FrontMatter { open, close, crlf, front, body: &text[end + close.len()..] })
}
